//! Terminal-check fixture program.
//!
//! Prints whether each standard descriptor is a terminal (`stdin terminal: true`, and the
//! same for stdout and stderr) and whether the process has a controlling terminal
//! (`controlling terminal: true` when `/dev/tty` opens), then reads one line from stdin and
//! prints `read: <line>` without its newline, or `read: <eof>` at end of file.
//!
//! Functions:
//! - `main`
//!
//! Markers:
//! - `checked`

use std::io::{BufRead as _, IsTerminal as _};

fn main()
{
    println!("stdin terminal: {}", std::io::stdin().is_terminal());
    println!("stdout terminal: {}", std::io::stdout().is_terminal());
    eprintln!("stderr terminal: {}", std::io::stderr().is_terminal());
    let controlling = std::fs::OpenOptions::new().read(true).open("/dev/tty").is_ok();
    println!("controlling terminal: {controlling}"); // BREAK: checked
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) => println!("read: <eof>"),
        Ok(_) => println!("read: {}", line.trim_end_matches(['\r', '\n'])),
        Err(error) => println!("read: <error {error}>"),
    }
}
