use std::sync::mpsc;
use std::time::Duration;
use tokio_lost_sender::run_sync;

fn run_with_timeout(jobs: Vec<u64>, idle_workers: usize) -> u64 {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let total = run_sync(jobs, idle_workers);
        let _ = tx.send(total);
    });
    rx.recv_timeout(Duration::from_secs(2))
        .expect("pipeline hung (timed out after 2s)")
}

#[test]
fn pipeline_completes_with_expected_sum() {
    assert_eq!(run_with_timeout(vec![10, 20, 30, 40], 12), 200);
}

#[test]
fn empty_job_list_completes() {
    assert_eq!(run_with_timeout(vec![], 4), 0);
}
