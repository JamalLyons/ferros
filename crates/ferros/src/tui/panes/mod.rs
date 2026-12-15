//! The TUI's panes, each implementing [`super::pane::Pane`], one module each, and the
//! Variables pane's Statics section (`statics`).

pub mod breakpoints;
pub mod console;
pub mod disasm;
pub mod images;
pub mod memory;
pub mod output;
pub mod registers;
pub mod source;
pub mod stack;
pub mod statics;
pub mod threads;
pub mod variables;
pub mod watch;
