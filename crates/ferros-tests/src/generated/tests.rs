use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::{Value, json};

use super::baseline::{Baseline, Row, Verdict, fingerprint, judge};
use super::compare::{Comparison, Counts, Record, Stop, Wrong, compare, records};
use super::compiler_errors::{CompilerErrors, line_for};
use super::program::{FUNCTIONS, LEVELS, Program, SUITE_SEED, Stage, generate};
use crate::generated::command::pinned_toolchain;
use crate::script::Line;

const TRUTH: &str = "@0 p0=7 ; v00=Pt { x: 1, y: 2 } ; v01=[3, 4]\n9\n";

/// A program with one stage, which does not print `v00`.
fn program() -> Program
{
    Program {
        source: String::new(),
        stages: vec![Stage {
            tag: 0,
            line: 12,
            hidden: vec!["v00".to_owned()],
        }],
    }
}

fn variable(name: &str, value: &str) -> Value
{
    json!({"name": name, "available": !value.starts_with("<unavailable"), "value": value})
}

/// A run of [`program`] that stops at its line and in `emit`, with these variables each time.
fn run(variables: &[(&str, &str)]) -> Vec<Line>
{
    let locals: Vec<Value> = variables.iter().map(|(name, value)| variable(name, value)).collect();
    let response =
        |command: &str, kind: &str, data: Value| json!({"kind": "response", "command": command, "type": kind, "data": data});
    let stop = |id: u32, function: &str| {
        let data = json!({"reason": "breakpoint", "breakpoint_id": id, "location": {"function": function}});
        response("continue", "stop", data)
    };
    [
        response("break", "breakpoint", json!({"id": 1})),
        response("break", "breakpoint", json!({"id": 2})),
        stop(2, "generated::f0"),
        response("locals", "locals", json!({"variables": locals})),
        response("up", "frame_selected", json!({"frame": {"function": "generated::main"}})),
        response("locals", "locals", json!({"variables": [variable("p0", "99")]})),
        stop(1, "generated::emit"),
        response("locals", "locals", json!({"variables": [variable("tag", "0")]})),
        response("up", "frame_selected", json!({"frame": {"function": "generated::f0"}})),
        response("locals", "locals", json!({"variables": locals})),
        json!({"kind": "event", "event": "output", "data": {"stream": "stdout", "text": "@0 p0=7 ; v01=[3, 4]\n9\n"}}),
        response("continue", "stop", json!({"reason": "exited", "exit_code": 0})),
        json!({"kind": "error", "error": {"code": "not_attached", "message": "skipped 4 commands"}}),
    ]
    .into_iter()
    .map(|value| Line {
        at: Duration::ZERO,
        value,
    })
    .collect()
}

fn check(variables: &[(&str, &str)]) -> Comparison
{
    compare(&run(variables), &program(), &records(TRUTH).unwrap()).unwrap()
}

const RIGHT: &[(&str, &str)] = &[
    ("p0", "7"),
    ("v00", "generated::Pt { x: 1, y: 2 }"),
    ("v01", "[3, 4] (len: 2, capacity: 4)"),
    ("text", "\"\""),
];

fn row(counts: Counts) -> Row
{
    Row {
        seed: 0,
        functions: 1,
        source: "abc".to_owned(),
        level: "2".to_owned(),
        counts,
    }
}

fn baseline(counts: Counts) -> Baseline
{
    Baseline {
        release: "1.100".to_owned(),
        rows: vec![row(counts)],
    }
}

#[test]
fn the_right_values_in_both_frames_are_read()
{
    let expected = Counts {
        read: 6,
        ..Counts::default()
    };
    assert_eq!(
        check(RIGHT),
        Comparison {
            counts: expected,
            wrong: Vec::new()
        }
    );
}

#[test]
fn a_wrong_value_fails_wherever_it_is_shown()
{
    for (name, shown) in [
        ("p0", "8"),
        ("p0", "<unknown variant: 0x7>"),
        ("v00", "generated::Pt { x: 1, y: 3 }"),
        ("v01", "[3, 5] (len: 2, capacity: 4)"),
        ("v01", "[3, 4] (len: 3, capacity: 4)"),
    ] {
        let variables: Vec<(&str, &str)> = RIGHT
            .iter()
            .map(|&(other, value)| (other, if other == name { shown } else { value }))
            .collect();
        let comparison = check(&variables);
        let stops: Vec<Stop> = comparison.wrong.iter().map(|wrong| wrong.stop).collect();
        assert_eq!(
            stops,
            [Stop { line: Some(12), hit: 1 }, Stop { line: None, hit: 1 }],
            "{name} = {shown}"
        );
        // Whatever the counts and the compiler are.
        for release in ["1.100.1", "1.101.0"] {
            let verdict = judge(
                &comparison,
                &row(comparison.counts),
                release,
                &baseline(comparison.counts),
                &CompilerErrors::load().unwrap(),
            );
            assert_eq!(verdict.wrong.len(), 2, "{name} = {shown}");
            assert!(verdict.failure().unwrap().contains(&format!("{name} is ")));
        }
    }
}

#[test]
fn a_second_variable_of_the_same_name_is_checked_too()
{
    let mut variables = RIGHT.to_vec();
    variables.push(("p0", "<unavailable: optimized out>"));
    assert_eq!(check(&variables).wrong, []);
    variables.push(("p0", "8"));
    assert_eq!(check(&variables).wrong.len(), 2);
}

#[test]
fn unavailable_and_missing_variables_are_counted_apart()
{
    let comparison = check(&[("p0", "<unavailable: optimized out>"), RIGHT[1]]);
    let counts = Counts {
        read: 2,
        unavailable: 2,
        missing: 2,
        moved: 0,
    };
    assert_eq!(
        comparison,
        Comparison {
            counts,
            wrong: Vec::new()
        }
    );
}

fn judged(counts: Counts, release: &str, recorded: Counts) -> Verdict
{
    let comparison = Comparison {
        counts,
        wrong: Vec::new(),
    };
    let errors = CompilerErrors::default();
    judge(&comparison, &row(counts), release, &baseline(recorded), &errors)
}

const RECORDED: Counts = Counts {
    read: 10,
    unavailable: 5,
    missing: 3,
    moved: 1,
};

#[test]
fn counts_worse_than_recorded_fail()
{
    assert_eq!(judged(RECORDED, "1.100.1", RECORDED).failure(), None);
    for worse in [
        // One variable went from read to unavailable, then to missing.
        Counts {
            read: 9,
            unavailable: 6,
            ..RECORDED
        },
        Counts {
            read: 9,
            missing: 4,
            ..RECORDED
        },
        Counts { moved: 2, ..RECORDED },
        // New stops do not make up for it.
        Counts {
            read: 12,
            unavailable: 6,
            ..RECORDED
        },
    ] {
        let verdict = judged(worse, "1.100.1", RECORDED);
        assert!(verdict.failure().is_some() && verdict.notes.is_empty(), "{worse:?}");
        // Another compiler moves other variables.
        assert_eq!(judged(worse, "1.101.0-beta.2", RECORDED).failure(), None);
    }
}

/// A breakpoint that no longer stops takes unavailable and missing variables with it, which
/// must not look like an improvement.
#[test]
fn a_lost_stop_fails_and_is_never_better_than_recorded()
{
    for lost in [
        Counts { read: 8, ..RECORDED },
        Counts {
            unavailable: 4,
            ..RECORDED
        },
        Counts { missing: 2, ..RECORDED },
        Counts {
            read: 8,
            unavailable: 4,
            missing: 2,
            moved: 0,
        },
    ] {
        let verdict = judged(lost, "1.100.1", RECORDED);
        assert!(verdict.failure().unwrap().contains("readings: "), "{lost:?}");
        assert_eq!(verdict.notes, Vec::<String>::new(), "{lost:?}");
    }
    // Unavailable variables that are read now are an improvement.
    let better = Counts {
        read: 11,
        unavailable: 4,
        ..RECORDED
    };
    let verdict = judged(better, "1.100.1", RECORDED);
    assert_eq!(verdict.failure(), None);
    assert!(verdict.notes[0].contains("--bless"));
}

#[test]
fn a_changed_generator_needs_a_new_baseline()
{
    let mut current = row(Counts::default());
    "abd".clone_into(&mut current.source);
    let (recorded, errors) = (baseline(Counts::default()), CompilerErrors::default());
    let verdict = judge(&Comparison::default(), &current, "1.100.1", &recorded, &errors);
    assert!(verdict.failure().unwrap().contains("--bless"));
}

const KNOWN: &str = "# a comment\nrustc 1.100\n0 23 81 line9#2 v11 register [1, 2]\n0 1 81 line9#2 v11 store *\n";

fn known_wrong() -> Wrong
{
    Wrong {
        function: "generated::f8".to_owned(),
        tag: 81,
        variable: "v11".to_owned(),
        shown: "[1, 2]".to_owned(),
        truth: "[3]".to_owned(),
        stop: Stop { line: Some(9), hit: 2 },
    }
}

fn judge_wrong(wrong: Vec<Wrong>, level: &str, release: &str) -> Verdict
{
    let comparison = Comparison {
        counts: Counts::default(),
        wrong,
    };
    let current = Row {
        functions: FUNCTIONS,
        level: level.to_owned(),
        ..row(Counts::default())
    };
    let recorded = Baseline {
        release: "1.100".to_owned(),
        rows: Vec::new(),
    };
    judge(
        &comparison,
        &current,
        release,
        &recorded,
        &CompilerErrors::parse(KNOWN).unwrap(),
    )
}

/// Only the same value of the same variable, at the same stop, in the same program, built by the
/// same compiler, is excused.
#[test]
fn a_known_compiler_error_excuses_nothing_else()
{
    assert_eq!(judge_wrong(vec![known_wrong()], "2", "1.100.1").failure(), None);
    for other in [
        Wrong {
            shown: "[1, 3]".to_owned(),
            ..known_wrong()
        },
        Wrong {
            stop: Stop { line: Some(9), hit: 1 },
            ..known_wrong()
        },
        Wrong {
            stop: Stop { line: None, hit: 2 },
            ..known_wrong()
        },
        Wrong {
            function: "generated::f7".to_owned(),
            ..known_wrong()
        },
        Wrong {
            tag: 80,
            ..known_wrong()
        },
        Wrong {
            variable: "v01".to_owned(),
            ..known_wrong()
        },
    ] {
        let verdict = judge_wrong(vec![known_wrong(), other.clone()], "2", "1.100.1");
        assert_eq!(verdict.wrong, [other]);
    }
    // Another level, another compiler.
    assert_eq!(judge_wrong(vec![known_wrong()], "s", "1.100.1").wrong.len(), 1);
    assert_eq!(judge_wrong(vec![known_wrong()], "2", "1.101.0").wrong.len(), 1);
    // An unstable value: any value, at the same stop.
    let garbage = Wrong {
        shown: "[9]".to_owned(),
        ..known_wrong()
    };
    assert_eq!(judge_wrong(vec![garbage], "1", "1.100.1").failure(), None);
}

/// Left in the file, it would excuse a later bug.
#[test]
fn a_known_error_that_no_longer_occurs_fails()
{
    let verdict = judge_wrong(Vec::new(), "3", "1.100.1");
    assert_eq!(verdict.unused, ["v11 at line9#2, tag 81"]);
    assert!(verdict.failure().unwrap().contains("remove it from compiler_errors.txt"));
    // A random value can be the right one: a note.
    let unstable = judge_wrong(Vec::new(), "1", "1.100.1");
    assert_eq!(unstable.failure(), None);
    assert!(unstable.notes[0].contains("v11 at line9#2, tag 81"), "{:?}", unstable.notes);
    // Not at a level the line does not name, and only a note for another compiler.
    assert_eq!(judge_wrong(Vec::new(), "s", "1.100.1").failure(), None);
    let other = judge_wrong(Vec::new(), "3", "1.101.0");
    assert_eq!(other.failure(), None);
    assert!(other.notes[0].starts_with("1 of the 1 known"), "{:?}", other.notes);
}

/// `just generated-check` prints the line to add, all but the kind.
#[test]
fn the_printed_line_of_a_wrong_value_is_one_the_file_takes()
{
    let current = Row {
        functions: FUNCTIONS,
        ..row(Counts::default())
    };
    let line = line_for(&known_wrong(), &current);
    assert!(CompilerErrors::parse(&format!("rustc 1.100\n{line}\n")).is_err());
    let errors = CompilerErrors::parse(&format!("rustc 1.100\n{}\n", line.replace('?', "loop"))).unwrap();
    assert!(errors.known[0].explains(&known_wrong()));
}

#[test]
fn a_run_that_shows_nothing_is_an_error()
{
    let truth = records(TRUTH).unwrap();
    // The program never ended, or ended before its last `emit`.
    for cut in [11, 6] {
        let mut lines = run(RIGHT);
        lines.remove(cut);
        assert!(compare(&lines, &program(), &truth).is_err(), "without line {cut}");
    }
    let mut lines = run(RIGHT);
    lines[3].value = json!({"kind": "error", "command": "locals", "error": {"code": "internal", "message": "no"}});
    assert!(compare(&lines, &program(), &truth).unwrap_err().contains("internal"));
    // It printed something else than the truth build.
    let other = records("@0 p0=8 ; v00=Pt { x: 1, y: 2 } ; v01=[3, 4]\n").unwrap();
    assert!(compare(&run(RIGHT), &program(), &other).is_err());
}

#[test]
fn records_split_the_printed_line()
{
    let values = BTreeMap::from([("p0".to_owned(), "7".to_owned()), ("v".to_owned(), "\"s=1\"".to_owned())]);
    assert_eq!(records("@31 p0=7 ; v=\"s=1\"\n55\n").unwrap(), [Record { tag: 31, values }]);
    assert!(records("@31\n").is_err());
}

/// The same seed gives the same bytes, and the baseline is for these programs, every level of
/// them, and the pinned compiler.
#[test]
fn the_baseline_is_for_the_programs_the_generator_writes()
{
    assert_eq!(generate(SUITE_SEED, FUNCTIONS), generate(SUITE_SEED, FUNCTIONS));
    let baseline = Baseline::load().unwrap();
    assert!(pinned_toolchain().unwrap().starts_with(&format!("{}.", baseline.release)));
    assert!(baseline.rows.iter().any(|row| row.seed == SUITE_SEED));
    let errors = CompilerErrors::load().unwrap();
    assert_eq!(
        errors.release, baseline.release,
        "check the known errors again for the new compiler"
    );
    assert_eq!(FUNCTIONS, baseline.rows[0].functions);
    for row in &baseline.rows {
        let program = generate(row.seed, row.functions);
        assert_eq!(row.source, fingerprint(&program), "seed {}", row.seed);
        assert!(LEVELS.iter().all(|level| baseline.row(row.seed, level).is_some()));
    }
}

/// The optimizer may drop a variable the program never prints, so the check needs some.
#[test]
fn hidden_variables_are_computed_and_not_printed()
{
    let program = generate(SUITE_SEED, FUNCTIONS);
    let source: Vec<&str> = program.source.lines().collect();
    let mut hidden = 0;
    for stage in &program.stages {
        let at = usize::try_from(stage.line).unwrap() - 1;
        let (printed, truth) = (source[at], source[at + 1]);
        assert!(printed.contains("cfg(not(truth))") && truth.contains("cfg(truth)"));
        assert!(source[at + 2].contains(&format!("emit({}, ", stage.tag)));
        for name in &stage.hidden {
            let name = format!("{name}={{:?}}");
            assert!(!printed.contains(&name) && truth.contains(&name), "{name} in {printed}");
            hidden += 1;
        }
    }
    assert!(
        hidden > program.stages.len(),
        "{hidden} hidden in {} stages",
        program.stages.len()
    );
}
