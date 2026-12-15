//! File gates shared by controlled native stepping tests and fixtures.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// A unique directory containing fixture gates and acknowledgements.
#[derive(Debug)]
pub struct ControlDir(PathBuf);

impl Default for ControlDir
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl ControlDir
{
    /// Create an empty directory for one scenario.
    ///
    /// # Panics
    /// Panics if creating the directory fails.
    #[must_use]
    pub fn new() -> Self
    {
        Self(crate::scratch::create_dir("ferros-step"))
    }

    /// Create an empty directory with every gate in `gates` already open, for a fixture
    /// that should pass those gates without waiting for the test.
    ///
    /// # Panics
    /// Panics if creating the directory or a gate fails.
    #[must_use]
    pub fn with_open(gates: &[&str]) -> Self
    {
        let control = Self::new();
        for gate in gates {
            control.release(gate);
        }
        control
    }

    /// The `gate=<directory>` argument of fixtures that take their gates that way.
    #[must_use]
    pub fn gate_arg(&self) -> String
    {
        format!("gate={}", self.0.display())
    }

    /// Path passed to the fixture.
    #[must_use]
    pub fn path(&self) -> &Path
    {
        &self.0
    }

    /// Open a gate or ask the fixture for an acknowledgement.
    ///
    /// # Panics
    /// Panics if writing the gate fails.
    pub fn release(&self, name: &str)
    {
        std::fs::write(self.0.join(name), b"go").expect("write gate");
    }

    /// Wait with a bounded deadline for a fixture acknowledgement.
    ///
    /// # Panics
    /// Panics if the acknowledgement does not arrive within ten seconds.
    pub fn wait(&self, name: &str)
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.0.join(name).exists() {
            assert!(Instant::now() < deadline, "missing fixture acknowledgement: {name}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Read an acknowledged result.
    ///
    /// # Panics
    /// Panics if reading the acknowledgement fails.
    #[must_use]
    pub fn read(&self, name: &str) -> String
    {
        std::fs::read_to_string(self.0.join(name)).expect("read acknowledgement")
    }
}

impl Drop for ControlDir
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
