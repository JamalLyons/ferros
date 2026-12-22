//! The recorded workload.

use crate::job::{Class, Job};

struct Rng(u64);

impl Rng {
    fn next(&mut self, bound: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 9) % bound
    }
}

pub fn generate(jobs: u32, seed: u64) -> Vec<Job> {
    let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    (0..jobs)
        .map(|id| {
            let (class, duration) = match rng.next(100) {
                0..=54 => (Class::Lint, 2 + rng.next(8)),
                55..=94 => (Class::Build, 10 + rng.next(60)),
                _ => (Class::Link, 40 + rng.next(90)),
            };
            let failures = match rng.next(1_000) {
                0..=899 => 0,
                900..=993 => 1,
                994..=998 => 2,
                _ => 5,
            };
            Job { id, class, duration, failures, attempt: 0 }
        })
        .collect()
}
