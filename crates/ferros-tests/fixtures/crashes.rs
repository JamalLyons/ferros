//! Crash fixture program: ways a Rust program crashes without `unsafe` code of its own.
//!
//! - `--overflow`: `recurse` calls itself on the main thread until its stack is used up.
//! - `--overflow-thread`: the same on a thread the program starts.
//! - `--abort`: the program ends itself with `SIGABRT`.
//!
//! The crashes that need `unsafe` code are in the `soft_faults` fixture's C source.
//!
//! Functions:
//! - `main`
//! - `recurse`
//!
//! Markers:
//! - `recurse`

#[inline(never)]
fn recurse(depth: u64) -> u64
{
    if std::hint::black_box(depth) == u64::MAX {
        return 0;
    }
    std::hint::black_box(recurse(depth + 1)) + 1 // BREAK: recurse
}

fn main()
{
    match std::env::args().nth(1).as_deref() {
        Some("--overflow") => println!("{}", recurse(0)),
        Some("--overflow-thread") => {
            let worker = std::thread::Builder::new().name("deep".to_owned()).spawn(|| recurse(0));
            println!("{:?}", worker.expect("start a thread").join());
        }
        Some("--abort") => std::process::abort(),
        _ => println!("usage: --overflow | --overflow-thread | --abort"),
    }
}
