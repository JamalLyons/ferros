//! A fixed-size window over the most recent latency samples.

pub struct Window {
    buf: Vec<f64>,
    head: usize,
    len: usize,
}

impl Window {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "capacity must be positive");
        Self { buf: vec![0.0; capacity], head: 0, len: 0 }
    }

    /// Adds a sample, dropping the oldest one once the window is full.
    pub fn push(&mut self, sample: f64) {
        let cap = self.buf.len();
        if self.len < cap {
            self.len += 1;
        } else {
            self.head = (self.head + 1) % cap;
        }
        let idx = (self.head + self.len) % cap;
        self.buf[idx] = sample;
    }

    /// The samples in the window, oldest first.
    pub fn samples(&self) -> Vec<f64> {
        (0..self.len).map(|i| self.buf[(self.head + i) % self.buf.len()]).collect()
    }

    pub fn mean(&self) -> Option<f64> {
        if self.len == 0 {
            return None;
        }
        Some(self.samples().iter().sum::<f64>() / self.len as f64)
    }
}
