//! The event loop: starts waiting jobs when slots are free and handles each
//! attempt as it ends.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, VecDeque};

use crate::job::Job;
use crate::pool::Pool;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub events: u64,
    pub succeeded: u32,
    pub gave_up: u32,
    pub in_use: u32,
}

pub struct Farm {
    pool: Pool,
    waiting: VecDeque<Job>,
    running: HashMap<u32, Job>,
    /// `(end time, job id)` of every running attempt, soonest first.
    ends: BinaryHeap<Reverse<(u64, u32)>>,
    now: u64,
}

impl Farm {
    pub fn new(slots: u32) -> Self {
        Self {
            pool: Pool::new(slots),
            waiting: VecDeque::new(),
            running: HashMap::new(),
            ends: BinaryHeap::new(),
            now: 0,
        }
    }

    pub fn submit(&mut self, job: Job) {
        self.waiting.push_back(job);
    }

    /// Starts jobs in order until the next one does not fit.
    fn start_waiting(&mut self) {
        while let Some(job) = self.waiting.front() {
            if !self.pool.try_acquire(job.cost()) {
                break;
            }
            let job = self.waiting.pop_front().expect("front exists");
            self.ends.push(Reverse((self.now + job.runtime(), job.id)));
            self.running.insert(job.id, job);
        }
    }

    pub fn run(&mut self) -> Report {
        let mut report = Report { events: 0, succeeded: 0, gave_up: 0, in_use: 0 };
        self.start_waiting();
        while let Some(Reverse((time, id))) = self.ends.pop() {
            self.now = time;
            report.events += 1;
            let job = self.running.remove(&id).expect("job is running");
            if job.will_fail() {
                self.retry(job, &mut report);
            } else {
                self.pool.release(job.cost());
                report.succeeded += 1;
            }
            self.start_waiting();
        }
        report.in_use = self.pool.in_use();
        report
    }

    /// Queues the next attempt of a failed job at the front, or gives up.
    fn retry(&mut self, mut job: Job, report: &mut Report) {
        job.attempt += 1;
        self.pool.release(job.cost());
        if job.attempt < Job::MAX_ATTEMPTS {
            self.waiting.push_front(job);
        } else {
            report.gave_up += 1;
        }
    }
}
