//! Runs three children one after the other, then raises SIGURG and SIGWINCH at itself.
//!
//! With `--count`, counts the SIGCHLD, SIGURG and SIGWINCH its handlers get and prints them
//! at the end. `one_child` runs a child on one line (marker `spawn_child`), then does plain
//! arithmetic on the next two (markers `after_child` and `arithmetic`). Marker
//! `raise_signals` is where it raises the two.
#[cfg(target_os = "macos")]
fn main()
{
    use ferros_fixtures::diagnostics;
    let count = std::env::args().any(|arg| arg == "--count");
    if count {
        diagnostics::count_harmless_signals().expect("install handlers");
    }
    println!("ready");
    for _ in 0..2 {
        run_child();
    }
    std::hint::black_box(one_child(std::hint::black_box(20)));
    diagnostics::raise_sigurg_and_sigwinch().expect("raise signals"); // BREAK: raise_signals
    if count {
        let [child, urgent, window] = diagnostics::harmless_signals();
        println!("handled: SIGCHLD {child}, SIGURG {urgent}, SIGWINCH {window}");
    }
    println!("done");
}

#[cfg(target_os = "macos")]
#[inline(never)]
fn one_child(seed: u64) -> u64
{
    run_child(); // BREAK: spawn_child
    let doubled = std::hint::black_box(seed * 2); // BREAK: after_child
    std::hint::black_box(doubled + 1) // BREAK: arithmetic
}

#[cfg(target_os = "macos")]
#[inline(never)]
fn run_child()
{
    let status = std::process::Command::new("/usr/bin/true").status().expect("run a child");
    assert!(status.success());
}

#[cfg(not(target_os = "macos"))]
fn main() {}
