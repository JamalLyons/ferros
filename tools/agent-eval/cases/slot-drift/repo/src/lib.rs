//! Simulates a build farm: jobs take slots from a shared pool, may fail and
//! are retried, and give their slots back.

pub mod farm;
pub mod job;
pub mod pool;
pub mod workload;

pub use farm::{Farm, Report};

/// Runs `jobs` generated jobs to completion.
pub fn simulate(jobs: u32, slots: u32, seed: u64) -> Report {
    let mut farm = Farm::new(slots);
    for job in workload::generate(jobs, seed) {
        farm.submit(job);
    }
    farm.run()
}
