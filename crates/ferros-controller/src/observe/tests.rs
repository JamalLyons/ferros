//! Unit tests for cross-stop frame delta diffing, fallback conditions, LRU eviction,
//! and pinned expressions.

use ferros_core::session::{FrameKey, FrameScopeId};
use ferros_core::symbols::ImageId;
use ferros_core::types::{Address, ThreadId};
use ferros_core::values::Path;

use super::diff::{FieldCapture, VariableCapture, VariableKey, summary_variant_prefix};
use super::{DeltaFallback, DeltaOutcome, Observer};
use crate::inspect::{RenderedValue, ValueOrigin};

fn frame(thread: u64, cfa: u64, scope_die: u64) -> FrameKey
{
    FrameKey {
        thread: ThreadId::new(thread),
        cfa: Address::new(cfa),
        scope: FrameScopeId::Dwarf {
            image_id: ImageId::new(1),
            scope_die_offset: scope_die,
            inline_depth: 0,
        },
    }
}

fn scalar(name: &str, die: u64, text: &str) -> VariableCapture
{
    VariableCapture {
        key: VariableKey {
            name: name.to_owned(),
            image_id: ImageId::new(1),
            die_offset: die,
        },
        rendered: RenderedValue {
            name: name.to_owned(),
            type_name: Some("i64".to_owned()),
            text: text.to_owned(),
            unavailable: None,
            origin: ValueOrigin::Local { address: None },
            children: None,
        },
        variant_prefix: summary_variant_prefix(text),
        fields: None,
    }
}

fn composite(name: &str, die: u64, summary: &str, fields: Vec<(&str, &str)>) -> VariableCapture
{
    VariableCapture {
        key: VariableKey {
            name: name.to_owned(),
            image_id: ImageId::new(1),
            die_offset: die,
        },
        rendered: RenderedValue {
            name: name.to_owned(),
            type_name: Some("State".to_owned()),
            text: summary.to_owned(),
            unavailable: None,
            origin: ValueOrigin::Local { address: None },
            children: None,
        },
        variant_prefix: summary_variant_prefix(summary),
        fields: Some(
            fields
                .into_iter()
                .map(|(fname, fval)| FieldCapture {
                    name: fname.to_owned(),
                    summary: fval.to_owned(),
                    children: None,
                })
                .collect(),
        ),
    }
}

#[test]
fn first_stop_then_scalar_delta_lists_changed_and_same()
{
    let mut obs = Observer::new();
    let key = frame(1, 0x1000, 0x42);

    let first = obs.compute_outcome(
        ThreadId::new(1),
        Some(key.clone()),
        1,
        Some("/src/main.rs".to_owned()),
        &[scalar("acc", 1, "10"), scalar("limit", 2, "100")],
        None,
        false,
    );
    assert!(matches!(
        first,
        DeltaOutcome::Full {
            reason: DeltaFallback::FirstStop,
            ..
        }
    ));

    let second = obs.compute_outcome(
        ThreadId::new(1),
        Some(key),
        2,
        Some("/src/main.rs".to_owned()),
        &[scalar("acc", 1, "13"), scalar("limit", 2, "100")],
        None,
        false,
    );
    let DeltaOutcome::Delta(delta) = second else {
        panic!("expected delta, got {second:?}");
    };
    assert_eq!(delta.base, 1);
    assert!(delta.same_file);
    assert_eq!(delta.changed.len(), 1);
    assert_eq!(delta.changed[0].path, "acc");
    assert_eq!(delta.changed[0].old, "10");
    assert_eq!(delta.changed[0].new, "13");
    assert_eq!(delta.same, vec!["limit"]);
    assert_eq!(delta.new, []);
    assert_eq!(delta.gone, Vec::<String>::new());
}

#[test]
fn depth1_field_diff_reports_only_changed_field_and_falls_back_on_variant_change()
{
    let mut obs = Observer::new();
    let key = frame(1, 0x1000, 0x42);
    let _ = obs.compute_outcome(
        ThreadId::new(1),
        Some(key.clone()),
        1,
        None,
        &[
            composite(
                "state",
                1,
                "State { count: 1, ok: true }",
                vec![("count", "1"), ("ok", "true")],
            ),
            composite("msg", 2, "Msg::Move { x: 1 }", vec![("x", "1")]),
        ],
        None,
        false,
    );

    let second = obs.compute_outcome(
        ThreadId::new(1),
        Some(key),
        2,
        None,
        &[
            composite(
                "state",
                1,
                "State { count: 2, ok: true }",
                vec![("count", "2"), ("ok", "true")],
            ),
            composite("msg", 2, "Msg::Resize { x: 1 }", vec![("x", "1")]),
        ],
        None,
        false,
    );
    let DeltaOutcome::Delta(delta) = second else {
        panic!("expected delta, got {second:?}");
    };
    assert_eq!(delta.changed.len(), 2);
    assert_eq!(delta.changed[0].path, "state.count");
    assert_eq!(delta.changed[0].old, "1");
    assert_eq!(delta.changed[0].new, "2");
    // Variant changed (`Msg::Move` -> `Msg::Resize`), so falls back to parent `msg`.
    assert_eq!(delta.changed[1].path, "msg");
    assert_eq!(delta.changed[1].old, "Msg::Move { x: 1 }");
    assert_eq!(delta.changed[1].new, "Msg::Resize { x: 1 }");
}

#[test]
fn shadowing_disambiguates_distinct_dies_and_leaves_unshadowed_bare()
{
    let mut obs = Observer::new();
    let key = frame(1, 0x1000, 0x42);
    let _ = obs.compute_outcome(
        ThreadId::new(1),
        Some(key.clone()),
        1,
        None,
        &[scalar("x", 10, "1"), scalar("y", 30, "9")],
        None,
        false,
    );

    // Inner `let x = 2` enters scope with a different DIE offset.
    let second = obs.compute_outcome(
        ThreadId::new(1),
        Some(key.clone()),
        2,
        None,
        &[scalar("x", 10, "1"), scalar("x", 20, "2"), scalar("y", 30, "9")],
        None,
        false,
    );
    let DeltaOutcome::Delta(delta) = second else {
        panic!("expected delta, got {second:?}");
    };
    assert_eq!(delta.changed, []);
    assert_eq!(delta.same, vec!["x#1", "y"]);
    assert_eq!(delta.new.len(), 1);
    assert_eq!(delta.new[0].name, "x#2");
    assert_eq!(delta.new[0].text, "2");

    // Inner `x` leaves scope.
    let third = obs.compute_outcome(
        ThreadId::new(1),
        Some(key),
        3,
        None,
        &[scalar("x", 10, "1"), scalar("y", 30, "9")],
        None,
        false,
    );
    let DeltaOutcome::Delta(delta) = third else {
        panic!("expected delta, got {third:?}");
    };
    assert_eq!(delta.same, vec!["x#1", "y"]);
    assert_eq!(delta.gone, vec!["x#2"]);
}

#[test]
fn fallback_reasons_cover_cfa_full_and_base_mismatch()
{
    let mut obs = Observer::with_capacity(2);
    obs.on_start();
    let f1 = frame(1, 0x1000, 1);

    let r = obs.compute_outcome(ThreadId::new(1), None, 1, None, &[scalar("a", 1, "1")], None, false);
    assert!(matches!(
        r,
        DeltaOutcome::Full {
            reason: DeltaFallback::MissingCfa,
            ..
        }
    ));

    let r = obs.compute_outcome(
        ThreadId::new(1),
        Some(f1.clone()),
        2,
        None,
        &[scalar("a", 1, "1")],
        None,
        false,
    );
    assert!(matches!(
        r,
        DeltaOutcome::Full {
            reason: DeltaFallback::FirstStop,
            ..
        }
    ));

    let r = obs.compute_outcome(
        ThreadId::new(1),
        Some(f1.clone()),
        3,
        None,
        &[scalar("a", 1, "2")],
        None,
        true,
    );
    assert!(matches!(
        r,
        DeltaOutcome::Full {
            reason: DeltaFallback::ExplicitFull,
            ..
        }
    ));

    let r = obs.compute_outcome(
        ThreadId::new(1),
        Some(f1.clone()),
        4,
        None,
        &[scalar("a", 1, "3")],
        Some(99),
        false,
    );
    assert!(matches!(
        r,
        DeltaOutcome::Full {
            reason: DeltaFallback::BaseMismatch,
            ..
        }
    ));

    obs.mark_mutated();
    let r = obs.compute_outcome(ThreadId::new(1), Some(f1), 5, None, &[scalar("a", 1, "4")], None, false);
    assert!(matches!(
        r,
        DeltaOutcome::Full {
            reason: DeltaFallback::BaseMismatch,
            ..
        }
    ));
}

#[test]
fn fallback_reasons_cover_lru_eviction_thread_switch_and_restart()
{
    let mut obs = Observer::with_capacity(2);
    obs.on_start();
    let f1 = frame(1, 0x1000, 1);
    let f2 = frame(1, 0x2000, 2);
    let f3 = frame(1, 0x3000, 3);

    let _ = obs.compute_outcome(ThreadId::new(1), Some(f1.clone()), 1, None, &[], None, false);
    let _ = obs.compute_outcome(ThreadId::new(1), Some(f2), 2, None, &[], None, false);
    let _ = obs.compute_outcome(ThreadId::new(1), Some(f3), 3, None, &[], None, false);
    let r = obs.compute_outcome(ThreadId::new(1), Some(f1), 4, None, &[], None, false);
    assert!(matches!(
        r,
        DeltaOutcome::Full {
            reason: DeltaFallback::FirstStop,
            ..
        }
    ));

    let t2 = frame(2, 0x4000, 1);
    let r = obs.compute_outcome(ThreadId::new(2), Some(t2), 5, None, &[], None, false);
    assert!(matches!(
        r,
        DeltaOutcome::Full {
            reason: DeltaFallback::ThreadSwitched,
            ..
        }
    ));

    obs.on_start();
    let r = obs.compute_outcome(ThreadId::new(1), Some(frame(1, 0x1000, 1)), 1, None, &[], None, false);
    assert!(matches!(
        r,
        DeltaOutcome::Full {
            reason: DeltaFallback::Restarted,
            ..
        }
    ));
}

#[test]
fn pins_are_idempotent_and_removable_by_id_or_path()
{
    let mut obs = Observer::new();
    let p1 = obs.add_pin(Path::parse("point.x").unwrap());
    let p1_dup = obs.add_pin(Path::parse(" point.x ").unwrap());
    assert_eq!(p1, p1_dup);
    let p2 = obs.add_pin(Path::parse("items[0]").unwrap());
    assert_eq!(obs.pins().len(), 2);

    let removed = obs.remove_pin_by_id(p1.id).unwrap();
    assert_eq!(removed.id, p1.id);
    let removed2 = obs.remove_pin_by_path("items[0]").unwrap();
    assert_eq!(removed2.id, p2.id);
    assert_eq!(obs.pins(), []);
    assert!(obs.remove_pin_by_id(p1.id).is_err());
}
