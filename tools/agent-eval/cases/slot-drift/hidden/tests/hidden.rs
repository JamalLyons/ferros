use slot_drift::job::{Class, Job};
use slot_drift::{Farm, simulate};

fn job(class: Class, failures: u32) -> Job {
    Job { id: 1, class, duration: 10, failures, attempt: 0 }
}

#[test]
fn recorded_workload_returns_every_slot() {
    let report = simulate(9_000, 96, 7);
    assert_eq!(report.in_use, 0);
    assert_eq!((report.events, report.succeeded, report.gave_up), (9_909, 8_992, 8));
}

#[test]
fn every_number_of_failures_returns_every_slot() {
    for class in [Class::Lint, Class::Build, Class::Link] {
        for failures in 0..6 {
            let mut farm = Farm::new(16);
            farm.submit(job(class, failures));
            let report = farm.run();
            assert_eq!(report.in_use, 0, "{class:?} failing {failures} times");
            assert_eq!(report.succeeded, u32::from(failures < Job::MAX_ATTEMPTS));
        }
    }
}

#[test]
fn late_attempts_still_run_on_half_the_slots() {
    let costs: Vec<u32> =
        (0..4).map(|attempt| Job { attempt, ..job(Class::Link, 0) }.cost()).collect();
    assert_eq!(costs, [8, 8, 4, 4]);
}
