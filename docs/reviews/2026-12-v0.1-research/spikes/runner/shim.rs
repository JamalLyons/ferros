// Stand-in for a `ferros launch` that accepts `PROGRAM ARGS...` the way every Cargo runner is called.
// FERROS_SHIM_ARGS holds newline-separated options for `ferros launch`.
use std::os::unix::process::CommandExt;
fn main() {
    let mut a = std::env::args_os().skip(1);
    let program = a.next().expect("program");
    let opts = std::env::var("FERROS_SHIM_ARGS").unwrap_or_default();
    let mut c = std::process::Command::new("ferros");
    c.arg("launch").args(opts.split('\n').filter(|s| !s.is_empty())).arg(program).arg("--").args(a);
    panic!("{}", c.exec());
}
