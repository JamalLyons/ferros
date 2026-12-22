//! Jobs and what they cost.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Lint,
    Build,
    Link,
}

impl Class {
    fn slots(self) -> u32 {
        match self {
            Class::Lint => 1,
            Class::Build => 2,
            Class::Link => 8,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Job {
    pub id: u32,
    pub class: Class,
    pub duration: u64,
    /// How many attempts fail before one succeeds.
    pub failures: u32,
    pub attempt: u32,
}

impl Job {
    pub const MAX_ATTEMPTS: u32 = 4;

    pub fn new(id: u32, class: Class, duration: u64, failures: u32) -> Self {
        Self { id, class, duration, failures, attempt: 0 }
    }

    /// Slots this job runs with. From the third attempt on a job runs alone
    /// on half its slots, to rule out trouble between its own processes.
    pub fn cost(&self) -> u32 {
        let slots = self.class.slots();
        if self.attempt >= 2 { (slots / 2).max(1) } else { slots }
    }

    /// Time the current attempt takes; a failing attempt stops early.
    pub fn runtime(&self) -> u64 {
        if self.will_fail() { self.duration / 2 + 1 } else { self.duration }
    }

    pub fn will_fail(&self) -> bool {
        self.attempt < self.failures
    }
}
