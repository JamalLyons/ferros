use std::mem::DropGuard;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use std::{panic, thread};

use super::debuggee::CaptureDir;
use super::launch::{LaunchWatchdog, permission_guidance};
use super::log::EventRing;
use super::process::{KILL_SETTLE, pids_with_tag, tagged_pids, unique_tag};
use super::tracking::ProcessCleanup;
use super::{DEBUGGER_ENTITLEMENT, run};

/// A long-running stand-in for a half-launched fixture: a shell with the tag in its argument
/// list, blocked reading a pipe that the returned `Child` holds open. It uses no CPU.
fn spawn_tagged(tag: &str) -> DropGuard<Child, impl FnOnce(Child) + use<>>
{
    let child = Command::new("/bin/sh")
        .args(["-c", "read -r _", "ferros-stand-in"])
        .arg(tag)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn /bin/sh");
    DropGuard::new(child, |mut child| {
        let _ = child.kill();
        let _ = child.wait();
    })
}

/// The deadline of a test here, counted from when its body is ready for it.
const DEADLINE: Duration = Duration::from_millis(100);

#[test]
fn deadline_joins_capture_readers()
{
    let tag = unique_tag();
    let dir = CaptureDir::create(&tag).expect("create capture");
    let path = dir.path.clone();
    let (buffers_tx, buffers_rx) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let result = panic::catch_unwind(|| {
        run(move |t| {
            let entry = t.shared.track(tag, ProcessCleanup::Tagged, Some(dir));
            let buffers = entry.start_readers().expect("start readers");
            for buffer in &buffers {
                assert_eq!(Arc::strong_count(&buffer.bytes), 2, "reader must be live before timeout");
            }
            buffers_tx.send(buffers).expect("send buffers");
            t.expire_in(DEADLINE);
            let _ = released.recv();
            drop(entry);
        });
    });

    assert!(result.is_err(), "a body that outlives its deadline must fail");
    for buffer in buffers_rx.try_recv().expect("receive buffers") {
        assert_eq!(Arc::strong_count(&buffer.bytes), 1, "reader kept polling after timeout");
    }
    assert!(!path.exists(), "the controller must remove the capture directory");
    drop(release);
}

#[test]
fn deadline_uses_one_settle_window_for_all_tags()
{
    let (children_tx, children_rx) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let result = panic::catch_unwind(|| {
        run(move |t| {
            let tags = [t.tag(), t.tag(), t.tag()];
            // Keep the Child handles outside the harness. Each killed process will
            // remain a zombie for the entire settle window unless this test reaps it: that
            // window is what the test measures, so it cannot wait less.
            let children = tags.each_ref().map(|tag| spawn_tagged(tag.as_str()));
            children_tx.send((children, Instant::now())).expect("send children");
            t.expire_in(DEADLINE);
            let _ = released.recv();
            drop(tags);
        });
    });
    let (children, ready) = children_rx.try_recv().expect("receive children");
    let elapsed = ready.elapsed();

    assert!(result.is_err(), "a body that outlives its deadline must fail");
    for mut child in children {
        let status = child.try_wait().expect("try_wait").expect("tagged child was not killed");
        assert!(!status.success(), "tagged child should have been killed");
    }
    drop(release);
    assert!(
        elapsed < DEADLINE + KILL_SETTLE + Duration::from_secs(2),
        "timeout cleanup took {elapsed:?} including the {DEADLINE:?} deadline"
    );
}

#[test]
fn stalled_launch_watchdog_reports_and_kills_the_tagged_process()
{
    let tag = unique_tag();
    let mut child = spawn_tagged(&tag);
    let (stalled_tx, stalled_rx) = mpsc::channel();

    let watchdog = LaunchWatchdog::arm(tag.clone(), Duration::from_millis(200), move || {
        let _ = stalled_tx.send(());
    });

    stalled_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the watchdog never reported the stall");
    // No controller is involved here: the watchdog itself must end the process.
    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = child.try_wait().expect("try_wait") {
            break status;
        }
        assert!(Instant::now() < deadline, "the watchdog did not kill the tagged process");
        thread::sleep(Duration::from_millis(20));
    };
    assert!(!status.success(), "the tagged process should have been killed, got {status}");
    assert!(watchdog.disarm(), "disarm() must report that the launch stalled");
    assert_eq!(tagged_pids(&tag), Vec::<u32>::new());
}

#[test]
fn concurrent_tag_searches_do_not_list_each_other()
{
    // Nothing carries this tag, so every search must come back empty even while other
    // threads search for the same tag (the watchdog does exactly that during a sweep).
    let tag = unique_tag();
    let searchers: Vec<_> = (0..4)
        .map(|_| {
            let tag = tag.clone();
            thread::spawn(move || (0..10).flat_map(|_| tagged_pids(&tag)).collect::<Vec<u32>>())
        })
        .collect();
    for searcher in searchers {
        assert_eq!(searcher.join().expect("searcher thread"), Vec::<u32>::new());
    }
}

#[test]
fn pids_with_tag_matches_only_command_lines_that_contain_the_tag()
{
    let ps_output = "    1 /sbin/launchd\n  412 /tmp/ferros-fixture-hello --ferros-test-id=7-0-1\n 5021 /usr/bin/yes \
                     --ferros-test-id=7-1-2\n  733 (yes)\n";
    assert_eq!(pids_with_tag(ps_output, "--ferros-test-id=7-0-1"), vec![412]);
    assert_eq!(pids_with_tag(ps_output, "--ferros-test-id=7-"), vec![412, 5021]);
    assert_eq!(pids_with_tag(ps_output, "--ferros-test-id=9"), Vec::<u32>::new());
}

#[test]
fn disarmed_watchdog_stays_quiet()
{
    let tag = unique_tag();
    let mut child = spawn_tagged(&tag);
    let (stalled_tx, stalled_rx) = mpsc::channel();

    let watchdog = LaunchWatchdog::arm(tag, Duration::from_millis(300), move || {
        let _ = stalled_tx.send(());
    });
    assert!(!watchdog.disarm(), "disarm() before the deadline must not report a stall");

    thread::sleep(Duration::from_millis(600));
    assert!(stalled_rx.try_recv().is_err(), "a disarmed watchdog reported a stall");
    assert!(
        child.try_wait().expect("try_wait").is_none(),
        "a disarmed watchdog killed the process"
    );
}

#[test]
fn permission_guidance_keeps_all_detail_lines()
{
    let detail = "task_for_pid() failed with KERN_FAILURE\n\nRetry with a signed debugger.";
    let message = permission_guidance(detail);
    assert!(message.ends_with(detail));
    assert!(message.contains(DEBUGGER_ENTITLEMENT));
}

#[test]
fn event_ring_keeps_only_the_most_recent_events()
{
    let ring = EventRing::with_capacity(3);
    assert!(ring.format_dump().is_none(), "empty ring must format as None");

    {
        let _guard = ring.install_default();
        for i in 1..=5 {
            tracing::debug!("event-{i}");
        }
    }

    let dump = ring.format_dump().expect("ring recorded events");
    assert!(
        dump.starts_with("--- last 3 engine events (2 earlier events dropped) ---\n"),
        "{dump}"
    );
    assert!(!dump.contains("event-1"), "{dump}");
    assert!(!dump.contains("event-2"), "{dump}");
    assert!(dump.contains("event-3"), "{dump}");
    assert!(dump.contains("event-4"), "{dump}");
    assert!(dump.contains("event-5"), "{dump}");
    assert!(dump.ends_with("--- end engine events ---"), "{dump}");
}

#[test]
fn event_ring_is_isolated_per_thread()
{
    let ring_a = EventRing::with_capacity(10);
    let ring_b = EventRing::with_capacity(10);
    let a = ring_a.clone();
    let b = ring_b.clone();

    let ta = thread::spawn(move || {
        let _guard = a.install_default();
        for i in 0..5 {
            tracing::info!("alpha-{i}");
        }
    });
    let tb = thread::spawn(move || {
        let _guard = b.install_default();
        for i in 0..5 {
            tracing::info!("beta-{i}");
        }
    });
    ta.join().expect("thread a");
    tb.join().expect("thread b");

    let dump_a = ring_a.format_dump().expect("ring a");
    let dump_b = ring_b.format_dump().expect("ring b");
    assert!(dump_a.contains("alpha-0") && !dump_a.contains("beta-"), "{dump_a}");
    assert!(dump_b.contains("beta-0") && !dump_b.contains("alpha-"), "{dump_b}");
}
