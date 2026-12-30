//! Logical breakpoints with several sites: rollback on failure, detach and re-arm.

use ferros_core::backend::mock::{MockBackend, MockCallKind, MockState, MockStop};
use ferros_core::backend::{BackendError, LaunchSpec, ResumeRequest, StopEvent};
use ferros_core::objfile::mock::MockObjectFormat;
use ferros_core::{BreakpointLocation, LogicalBreakpointId, Session, SessionState, arch};

use crate::backend_mock::helpers::*;

fn multi_site_session() -> (MultiSiteImage, MockBackend, Session, LogicalBreakpointId)
{
    let (image, mock) = MultiSiteImage::new();
    let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
    session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");
    let id = session
        .set_breakpoint(BreakpointLocation::Function("multi".into()))
        .expect("multi-site breakpoint");
    assert_eq!(
        session.breakpoints()[0]
            .sites
            .iter()
            .map(|site| site.address)
            .collect::<Vec<_>>(),
        vec![BREAKPOINT, SECOND_SITE]
    );
    (image, mock, session, id)
}

fn write_error() -> BackendError
{
    BackendError::Os {
        code: 5,
        message: "injected trap write failure".into(),
    }
}

fn assert_failed_logical_release_rolls_back(delete: bool)
{
    // Issue #107: both removal and disabling, including the shared-disabled-entry path.
    for shared in [false, true] {
        let (_image, mock, mut session, id) = multi_site_session();
        if shared {
            let other = session.set_breakpoint(BreakpointLocation::Function("multi".into())).unwrap();
            session.disable_breakpoint(other).unwrap();
        }
        let before = session.address_traps();
        let logical_before = session.breakpoints().to_vec();
        mock.fail_on_nth(MockCallKind::WriteMemory, 2, write_error());
        let result = if delete {
            session.delete_breakpoint(id)
        } else {
            session.disable_breakpoint(id)
        };
        assert!(matches!(result, Err(ferros_core::DebuggerError::Backend(error)) if error == write_error()));
        assert_eq!(session.breakpoints(), logical_before);
        let after = session.address_traps();
        assert_eq!(after.len(), before.len());
        for (actual, expected) in after.iter().zip(before) {
            assert_eq!(actual.id, expected.id);
            assert_eq!(actual.address, expected.address);
            assert_eq!(actual.enabled, expected.enabled);
            assert_eq!(actual.state, expected.state);
            assert_eq!(actual.requested_at, expected.requested_at);
            assert_eq!(actual.resolved_at, expected.resolved_at);
            assert_eq!(actual.hit_count, expected.hit_count);
            assert_eq!(
                mock.peek_memory(actual.address, 4),
                Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec())
            );
        }
    }
}

#[test]
fn failed_logical_delete_restores_every_site_and_table_entry()
{
    assert_failed_logical_release_rolls_back(true);
}

#[test]
fn failed_logical_disable_restores_every_site_and_table_entry()
{
    assert_failed_logical_release_rolls_back(false);
}

#[test]
fn successful_detach_preserves_source_breakpoint_intent()
{
    let (_image, mock, mut session, id) = multi_site_session();
    let disabled = session.set_breakpoint(BreakpointLocation::Function("multi".into())).unwrap();
    session.disable_breakpoint(disabled).unwrap();
    session.detach().unwrap();
    assert_eq!(session.state(), SessionState::NotStarted);
    assert_eq!(session.breakpoints()[0].id, id);
    assert!(session.breakpoints()[0].enabled);
    assert!(!session.breakpoints()[1].enabled);
    assert!(
        session
            .breakpoints()
            .iter()
            .all(|bp| bp.sites.is_empty() && bp.pending.is_some())
    );
    session.launch(&LaunchSpec::new("/bin/prog")).unwrap();
    assert_eq!(session.breakpoints()[0].sites.len(), 2);
    assert!(session.address_traps().iter().all(|bp| bp.enabled));
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
}

#[test]
fn retried_detach_after_a_backend_failure_keeps_source_breakpoint_intent()
{
    use ferros_core::backend::BackendError;

    let (_image, mock, mut session, id) = multi_site_session();
    let explicit = session.set_breakpoint(BreakpointLocation::Function("multi".into())).unwrap();
    mock.fail_next(
        MockCallKind::Detach,
        BackendError::Os {
            code: 1,
            message: "detach refused".into(),
        },
    );
    session.detach().expect_err("injected detach error");
    assert_eq!(session.state(), SessionState::Stopped);
    assert!(session.breakpoints().iter().all(|bp| !bp.enabled), "every trap is out");
    // Disabled explicitly between the attempts: stays disabled.
    session.disable_breakpoint(explicit).unwrap();
    session.detach().expect("retry detach");
    let enabled: Vec<_> = session.breakpoints().iter().map(|bp| (bp.id, bp.enabled)).collect();
    assert_eq!(enabled, [(id, true), (explicit, false)]);
    session.launch(&LaunchSpec::new("/bin/prog")).unwrap();
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
}

#[test]
fn failed_detach_restore_disables_every_owner_of_restored_sites()
{
    let (_image, mock, mut session, _) = multi_site_session();
    session.set_breakpoint(BreakpointLocation::Address(BREAKPOINT)).unwrap();
    let unaffected = session.set_breakpoint(BreakpointLocation::Address(SECOND_SITE)).unwrap();
    mock.fail_on_nth(MockCallKind::WriteMemory, 2, write_error());
    session.detach().expect_err("second restore fails");
    assert_eq!(session.state(), SessionState::Stopped);
    assert_eq!(mock.state(), MockState::Stopped);
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(vec![0x1F; 4]));
    assert_eq!(mock.peek_memory(SECOND_SITE, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
    for breakpoint in session.breakpoints() {
        assert_eq!(breakpoint.enabled, breakpoint.id == unaffected);
    }
    assert!(!session.address_traps()[0].enabled);
    assert!(session.address_traps()[1].enabled);
}

#[test]
fn failed_logical_release_rollback_reports_unarmed_owners_disabled()
{
    for delete in [false, true] {
        let (_image, mock, mut session, id) = multi_site_session();
        mock.fail_on_nth(MockCallKind::WriteMemory, 2, write_error());
        mock.fail_next(
            MockCallKind::WriteMemory,
            BackendError::PermissionDenied("rollback refused".into()),
        );
        let result = if delete {
            session.delete_breakpoint(id)
        } else {
            session.disable_breakpoint(id)
        };
        assert!(matches!(result, Err(ferros_core::DebuggerError::Backend(error)) if error == write_error()));
        assert!(!session.breakpoints()[0].enabled);
        assert_eq!(session.address_traps().len(), 2);
        assert!(!session.address_traps()[0].enabled);
        assert!(session.address_traps()[1].enabled);
        assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(vec![0x1F; 4]));
        assert_eq!(mock.peek_memory(SECOND_SITE, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
        session.delete_breakpoint(id).expect("delete remaining armed site");
        assert_eq!(session.breakpoints(), []);
        assert!(session.address_traps().is_empty());
        assert_eq!(mock.peek_memory(SECOND_SITE, 4), Ok(vec![0x1F; 4]));
    }
}

#[test]
fn failed_resume_rearm_disables_every_logical_owner()
{
    // Issue #134: the re-arm after a failed `backend.resume` in `start_plan`.
    let (_image, mock, mut session, _) = multi_site_session();
    session.set_breakpoint(BreakpointLocation::Address(BREAKPOINT)).unwrap();
    let unaffected = session.set_breakpoint(BreakpointLocation::Address(SECOND_SITE)).unwrap();
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: BREAKPOINT,
        })
        .set_pc(THREAD, BREAKPOINT),
    );
    session.resume().unwrap();
    session.wait(None).unwrap();
    mock.fail_next(MockCallKind::Resume, BackendError::PermissionDenied("resume refused".into()));
    // First write restores the original instruction; the second is the re-arm.
    mock.fail_on_nth(MockCallKind::WriteMemory, 2, write_error());
    let result = session.step_instruction(THREAD);
    assert!(matches!(result, Err(ferros_core::DebuggerError::Backend(error)) if error == write_error()));
    assert_eq!(session.state(), SessionState::Stopped);
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(vec![0x1F; 4]));
    assert!(!session.address_traps()[0].enabled);
    for breakpoint in session.breakpoints() {
        assert_eq!(breakpoint.enabled, breakpoint.id == unaffected);
    }
}

#[test]
fn failed_step_rearm_disables_every_logical_owner()
{
    let (_image, mock, mut session, _) = multi_site_session();
    session.set_breakpoint(BreakpointLocation::Address(BREAKPOINT)).unwrap();
    let unaffected = session.set_breakpoint(BreakpointLocation::Address(SECOND_SITE)).unwrap();
    mock.script(
        MockStop::new(StopEvent::Breakpoint {
            thread: THREAD,
            pc: BREAKPOINT,
        })
        .set_pc(THREAD, BREAKPOINT),
    );
    session.resume().unwrap();
    session.wait(None).unwrap();
    mock.script(
        MockStop::new(StopEvent::SingleStep { thread: THREAD })
            .set_pc(THREAD, BREAKPOINT + 4)
            .expect_resume(ResumeRequest::step(THREAD)),
    );
    session.step_instruction(THREAD).unwrap();
    mock.fail_next(MockCallKind::WriteMemory, write_error());
    session.wait(None).expect_err("rearm fails");
    assert_eq!(session.state(), SessionState::Stopped);
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(vec![0x1F; 4]));
    assert!(!session.address_traps()[0].enabled);
    for breakpoint in session.breakpoints() {
        assert_eq!(breakpoint.enabled, breakpoint.id == unaffected);
    }
    // Re-enabling a partially armed owner recovers all of its sites.
    let id = session.breakpoints()[0].id;
    session.enable_breakpoint(id).unwrap();
    assert!(session.breakpoints()[0].enabled);
    assert!(session.address_traps().iter().all(|bp| bp.enabled));
    assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
}

/// Issue #617: re-enabling a breakpoint (via `enable_breakpoint` or
/// `enable_logical_breakpoint` -> `insert_sites`) at a site pending line-step cleanup
/// claims the site so the next `retry_line_cleanup` does not disable it and it still
/// traps.
#[test]
fn reenabling_breakpoint_at_pending_line_cleanup_site_keeps_it_armed()
{
    for logical in [false, true] {
        let mock = returning_to_breakpoint();
        let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");

        let (raw_id, logical_id) = if logical {
            let lid = session
                .set_breakpoint(BreakpointLocation::Address(BREAKPOINT))
                .expect("set logical breakpoint");
            session.disable_breakpoint(lid).expect("disable logical breakpoint");
            (None, Some(lid))
        } else {
            let rid = session
                .set_breakpoint(ferros_core::BreakpointLocation::Address(BREAKPOINT))
                .expect("add breakpoint");
            session.disable_breakpoint(rid).expect("disable breakpoint");
            (Some(rid), None)
        };

        // Start a step-out whose return trap temporarily arms BREAKPOINT (either
        // re-enabling the disabled raw breakpoint or planting a temporary trap), then
        // fail the cleanup write so the site remains pending line-step cleanup.
        step_out_to_breakpoint(&mock, &mut session);
        mock.fail_next(MockCallKind::WriteMemory, write_error());
        let cleanup_err = session.wait(None).expect_err("line cleanup write fails");
        assert!(matches!(cleanup_err, ferros_core::DebuggerError::Backend(error) if error == write_error()));
        assert_eq!(session.state(), SessionState::Stopped);

        // User re-enables the breakpoint while line-step cleanup is still pending.
        if let Some(lid) = logical_id {
            session.enable_breakpoint(lid).expect("re-enable logical breakpoint");
        } else if let Some(rid) = raw_id {
            session.enable_breakpoint(rid).expect("re-enable breakpoint");
        }

        // Resuming runs `retry_line_cleanup`: because the site was claimed, cleanup must
        // leave the trap armed and enabled so the program traps when it reaches BREAKPOINT
        // again. It starts there, so it is stepped over the trap first.
        mock.script(
            MockStop::new(StopEvent::SingleStep { thread: THREAD })
                .set_pc(THREAD, BREAKPOINT + 4)
                .expect_resume(ResumeRequest::step(THREAD)),
        );
        mock.script(
            MockStop::new(StopEvent::Breakpoint {
                thread: THREAD,
                pc: BREAKPOINT,
            })
            .set_pc(THREAD, BREAKPOINT),
        );
        session.resume().expect("resume runs retry_line_cleanup");
        assert_eq!(
            mock.peek_memory(BREAKPOINT, 4),
            Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()),
            "retry_line_cleanup disarmed the re-enabled breakpoint (logical={logical})"
        );
        assert!(
            session.address_traps()[0].enabled,
            "retry_line_cleanup disabled the re-enabled breakpoint in store (logical={logical})"
        );
        if logical {
            assert!(
                session.breakpoints()[0].enabled,
                "retry_line_cleanup disabled the re-enabled logical breakpoint"
            );
        }
        assert_eq!(
            session.wait(None).expect("wait for breakpoint"),
            Some(StopEvent::Breakpoint {
                thread: THREAD,
                pc: BREAKPOINT,
            })
        );
    }
}

/// Issue #617: when `insert_sites` fails on a later site and rolling back an earlier
/// inserted or re-enabled site also fails, a warning is logged and `BreakpointStore`
/// stays consistent with target memory.
#[test]
fn failed_insert_sites_rollback_logs_warning_and_keeps_store_consistent()
{
    use std::sync::{Arc, Mutex};

    use tracing_subscriber::filter::LevelFilter;
    use tracing_subscriber::fmt::MakeWriter;
    use tracing_subscriber::util::SubscriberInitExt as _;

    #[derive(Clone, Default)]
    struct BufferWriter(Arc<Mutex<Vec<u8>>>);

    struct BufferGuard(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for BufferGuard
    {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize>
        {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()>
        {
            Ok(())
        }
    }

    impl<'a> MakeWriter<'a> for BufferWriter
    {
        type Writer = BufferGuard;

        fn make_writer(&'a self) -> Self::Writer
        {
            BufferGuard(Arc::clone(&self.0))
        }
    }

    // Sub-case 1: newly added site fails to roll back (`remove_breakpoint` fails).
    {
        let (_image, mock) = MultiSiteImage::new();
        let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        session.launch(&LaunchSpec::new("/bin/prog")).expect("launch");

        let buf = BufferWriter::default();
        let _subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(LevelFilter::WARN)
            .with_writer(buf.clone())
            .finish()
            .set_default();

        // 1st WriteMemory inserts BREAKPOINT; 2nd fails on SECOND_SITE; 3rd fails rollback.
        mock.fail_on_nth(MockCallKind::WriteMemory, 2, write_error());
        mock.fail_next(
            MockCallKind::WriteMemory,
            BackendError::PermissionDenied("rollback refused".into()),
        );
        let result = session.set_breakpoint(BreakpointLocation::Function("multi".into()));
        assert!(matches!(result, Err(ferros_core::DebuggerError::Backend(error)) if error == write_error()));

        assert_eq!(session.breakpoints(), []);
        assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
        assert_eq!(mock.peek_memory(SECOND_SITE, 4), Ok(vec![0x1F; 4]));
        let bps = session.address_traps();
        assert_eq!(bps.len(), 1);
        assert_eq!(bps[0].address, BREAKPOINT);
        assert!(bps[0].enabled);

        let log = String::from_utf8(buf.0.lock().unwrap().clone()).expect("utf8 log");
        assert!(
            log.contains("could not roll back inserted breakpoint") && log.contains("rollback refused"),
            "expected rollback warning, got: {log}"
        );

        // Because the store still tracks the armed entry and its original bytes, adopting
        // and deleting it later cleanly restores memory.
        let adopted = session
            .set_breakpoint(BreakpointLocation::Address(BREAKPOINT))
            .expect("adopt leftover armed breakpoint");
        session.delete_breakpoint(adopted).expect("remove leftover armed breakpoint");
        assert!(session.address_traps().is_empty());
        assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(vec![0x1F; 4]));
    }

    // Sub-case 2: re-enabled site fails to roll back (`disable_breakpoint` fails).
    {
        let (_image, mock, mut session, id) = multi_site_session();
        // Keep a second logical owner so disabling leaves both entries disabled in the store.
        let other = session
            .set_breakpoint(BreakpointLocation::Function("multi".into()))
            .expect("shared logical breakpoint");
        session.disable_breakpoint(other).expect("disable other");
        session.disable_breakpoint(id).expect("disable multi");
        assert_eq!(session.address_traps().len(), 2);
        assert!(session.address_traps().iter().all(|bp| !bp.enabled));

        let buf = BufferWriter::default();
        let _subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(LevelFilter::WARN)
            .with_writer(buf.clone())
            .finish()
            .set_default();

        // 1st WriteMemory re-enables BREAKPOINT; 2nd fails on SECOND_SITE; 3rd fails rollback.
        mock.fail_on_nth(MockCallKind::WriteMemory, 2, write_error());
        mock.fail_next(
            MockCallKind::WriteMemory,
            BackendError::PermissionDenied("rollback refused".into()),
        );
        let result = session.enable_breakpoint(id);
        assert!(matches!(result, Err(ferros_core::DebuggerError::Backend(error)) if error == write_error()));

        assert!(!session.breakpoints()[0].enabled);
        assert_eq!(mock.peek_memory(BREAKPOINT, 4), Ok(arch::Arm64::TRAP_INSTRUCTION.to_vec()));
        assert_eq!(mock.peek_memory(SECOND_SITE, 4), Ok(vec![0x1F; 4]));
        let bps = session.address_traps();
        assert_eq!(bps.len(), 2);
        assert!(bps[0].enabled, "armed site stays enabled in store");
        assert!(!bps[1].enabled, "unarmed site stays disabled in store");

        let log = String::from_utf8(buf.0.lock().unwrap().clone()).expect("utf8 log");
        assert!(
            log.contains("could not roll back re-enabled breakpoint") && log.contains("rollback refused"),
            "expected rollback warning, got: {log}"
        );
    }
}
