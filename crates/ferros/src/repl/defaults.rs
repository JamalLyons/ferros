//! The settings a session starts with.

use ferros_controller::{FormatOptions, StepFilter};

use crate::source_map::SourceMaps;

/// A session's starting settings, which `step-filter`, `catch` and `handle` change later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionDefaults
{
    /// Which callees `step` runs over.
    pub step_filter: StepFilter,
    /// Whether a panic stops the program (`catch panic`).
    pub catch_panic: bool,
    /// Signals to pass on without a stop (`true`) or stop for (`false`); any other keeps
    /// the platform's default (`handle`).
    pub signals: Vec<(i32, bool)>,
    /// The depth and width limits of rendered values.
    pub format: FormatOptions,
    /// Where source files are whose paths the build replaced.
    pub source_maps: SourceMaps,
}
