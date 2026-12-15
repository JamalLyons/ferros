//! dx-demo: a small program for the ferros DX walkthrough (tools/dx-walkthrough).
//!
//! Every interesting line carries a `// BP-<NAME>` marker; find one with
//! `rg -n 'BP-<NAME>' tools/dx-walkthrough/demo` instead of hard-coding line numbers.
//! Each section prints a `[dx-demo] path: <name>` line so a run without a debugger
//! shows which paths ran. Flags and exit codes: tools/dx-walkthrough/demo/README.md.

use std::collections::HashMap;
use std::ffi::{CString, c_char, c_int, c_void};
use std::hint::black_box;
use std::path::PathBuf;
use std::time::Duration;

const RTLD_NOW: c_int = 2;

unsafe extern "C" {
    // libSystem: always linked on macOS.
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn isatty(fd: c_int) -> c_int;
    // libdx_shared.dylib (libs/shared.rs), linked by build.rs.
    fn dx_shared_checksum(ptr: *const u8, len: usize) -> u64;
}

#[derive(Debug, Clone)]
struct Inventory
{
    owner: String,
    slots: u32,
    weight: f64,
    active: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode
{
    Default,
    Panic,
    CaughtPanic,
    Loop(u64),
    Ansi,
    Echo,
}

/// A static for `globals` and `print BANNER`.
static BANNER: &str = "dx-demo";

const EXIT_USAGE: i32 = 2;
const EXIT_PLUGIN: i32 = 3;

fn usage() -> !
{
    eprintln!("usage: dx-demo [--panic | --caught-panic | --loop <SECS> | --ansi | --echo]");
    std::process::exit(EXIT_USAGE);
}

fn parse_args() -> Mode
{
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        [] => Mode::Default,
        ["--panic"] => Mode::Panic,
        ["--caught-panic"] => Mode::CaughtPanic,
        ["--loop", secs] => Mode::Loop(secs.parse().unwrap_or_else(|_| usage())),
        ["--ansi"] => Mode::Ansi,
        ["--echo"] => Mode::Echo,
        _ => usage(),
    }
}

/// Inlined into every caller even at opt-level 0: a stop here is an inlined frame.
#[inline(always)]
fn scale(value: u64, factor: u64) -> u64
{
    let scaled = value * factor; // BP-INLINE: inside an #[inline(always)] helper
    scaled + 1
}

/// A plain call to step into.
#[inline(never)]
fn describe(inventory: &Inventory) -> String
{
    let label = format!("{} ({} slots)", inventory.owner, inventory.slots); // BP-STEP-IN: step lands here
    label
}

/// Sums `numbers` on four scoped threads. `next` over the call, or `finish` out of this
/// function, has to let the workers run to return.
#[inline(never)]
fn parallel_sum(numbers: &[u64]) -> u64
{
    let chunk = numbers.len().div_ceil(4); // BP-SCOPE-ENTER: `finish` from here returns over the joins
    let total: u64 = std::thread::scope(|scope| {
        let handles: Vec<_> = numbers
            .chunks(chunk)
            .enumerate()
            .map(|(worker, part)| {
                std::thread::Builder::new()
                    .name(format!("dx-worker-{worker}"))
                    .spawn_scoped(scope, move || {
                        let partial: u64 = part.iter().sum(); // BP-WORKER: runs on each scoped worker thread
                        std::thread::sleep(Duration::from_millis(20 * worker as u64));
                        partial
                    })
                    .expect("spawn worker")
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("worker panicked"))
            .sum()
    });
    total
}

/// Loop body for hit-count conditions, value conditions and logpoints.
#[inline(never)]
fn accumulate(step: u32, running: &mut u64) -> u64
{
    *running += u64::from(step) * 2; // BP-HITS: hit-count and value conditions (`step`, `*running`)
    let snapshot = *running; // BP-LOG: logpoint, e.g. "step={step} running={*running}"
    snapshot
}

/// Where the `dlopen` path looks for `libdx_plugin.dylib`, in order: `$DX_PLUGIN`, next to
/// the executable, then the path build.rs baked in.
fn plugin_candidates() -> Vec<PathBuf>
{
    let mut candidates = Vec::new();
    if let Some(path) = std::env::var_os("DX_PLUGIN") {
        candidates.push(PathBuf::from(path));
    }
    if let Some(dir) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(PathBuf::from)) {
        candidates.push(dir.join("libdx_plugin.dylib"));
    }
    candidates.push(PathBuf::from(env!("DX_PLUGIN_BUILD_PATH")));
    candidates
}

/// `dlopen` the plugin and call `dx_plugin_transform(input)`.
fn call_plugin(input: u64) -> u64
{
    let path = plugin_candidates().into_iter().find(|path| path.exists()).unwrap_or_else(|| {
        eprintln!("[dx-demo] libdx_plugin.dylib not found (set DX_PLUGIN=<path>)");
        std::process::exit(EXIT_PLUGIN);
    });
    let c_path = CString::new(path.to_string_lossy().into_owned()).expect("path has no NUL");
    println!("[dx-demo] dlopen {}", path.display());
    // SAFETY: `c_path` is a NUL-terminated path.
    let handle = unsafe { dlopen(c_path.as_ptr(), RTLD_NOW) }; // BP-PLUGIN-LOAD: before dlopen; plugin breakpoints still pending
    if handle.is_null() {
        // SAFETY: dlerror returns a NUL-terminated message after a failed dlopen.
        let message = unsafe { std::ffi::CStr::from_ptr(dlerror()) };
        eprintln!("[dx-demo] dlopen failed: {}", message.to_string_lossy());
        std::process::exit(EXIT_PLUGIN);
    }
    let symbol = CString::new("dx_plugin_transform").expect("symbol has no NUL");
    // SAFETY: `handle` is a live dlopen handle and `symbol` is NUL-terminated.
    let raw = unsafe { dlsym(handle, symbol.as_ptr()) };
    if raw.is_null() {
        eprintln!("[dx-demo] dlsym(dx_plugin_transform) failed");
        std::process::exit(EXIT_PLUGIN);
    }
    // SAFETY: `dx_plugin_transform` is `extern "C" fn(u64) -> u64` (libs/plugin.rs).
    let transform: extern "C" fn(u64) -> u64 = unsafe { std::mem::transmute(raw) };
    let result = transform(input); // BP-PLUGIN-CALL: the plugin is loaded; plugin breakpoints are resolved
    result
}

#[inline(never)]
fn explode(reason: &str) -> !
{
    panic!("dx-demo panic: {reason}"); // BP-PANIC: `catch panic` / the "Rust panic" filter stops here first
}

/// `--loop SECS`: print the pid, then a line on stdout and stderr every second.
fn run_loop(secs: u64)
{
    println!("[dx-demo] pid={}", std::process::id());
    let mut history: Vec<u64> = Vec::new();
    for tick in 0..secs {
        history.push(tick * 10); // BP-TICK: set while running, or after attaching
        let total: u64 = history.iter().sum();
        println!("[dx-demo] tick {tick} total={total}");
        eprintln!("[dx-demo] tick {tick} (stderr)");
        std::thread::sleep(Duration::from_secs(1));
    }
    println!("[dx-demo] path: loop done");
}

/// `--ansi`: colored and styled output, plus escapes the Output pane must strip.
fn run_ansi()
{
    println!("[dx-demo] ansi \x1b[31mred\x1b[0m \x1b[32mgreen\x1b[0m \x1b[34mblue\x1b[0m \x1b[95mbright-magenta\x1b[0m");
    println!("[dx-demo] ansi \x1b[1mbold\x1b[0m \x1b[2mdim\x1b[0m \x1b[3mitalic\x1b[0m \x1b[4munderline\x1b[0m");
    println!("[dx-demo] ansi dropped \x1b[38;2;255;0;0mrgb\x1b[0m \x1b[38;5;208m256\x1b[0m \x1b[41mbackground\x1b[0m \x1b[5mblink\x1b[0m");
    println!("[dx-demo] ansi stripped \x1b[2J\x1b[Hclear \x1b]0;title\x07title \x1b]8;;https://example.com\x1b\\link\x1b]8;;\x1b\\ bell\x07");
    eprintln!("[dx-demo] ansi \x1b[33mstderr yellow\x1b[0m");
    println!("[dx-demo] ansi progress 10%\r50%\r100%");
    println!("[dx-demo] ansi done"); // BP-ANSI: every ansi line is in Output
}

/// `--echo`: say whether stdin is a terminal, then echo each line read until end of file.
fn run_echo()
{
    // SAFETY: isatty only reads the descriptor table.
    let tty = unsafe { isatty(0) } == 1;
    println!("[dx-demo] echo stdin tty={tty}");
    println!("[dx-demo] echo type a line (Ctrl-D ends)");
    let mut lines = 0_u32;
    for line in std::io::stdin().lines() {
        let Ok(line) = line else { break };
        lines += 1;
        println!("[dx-demo] echo {lines}: {line}"); // BP-ECHO: after each line read
    }
    println!("[dx-demo] echo done lines={lines}");
}

fn main()
{
    let mode = parse_args(); // BP-MAIN: first statement of main, where `break dx_demo::main` stops
    println!("[{BANNER}] start mode={mode:?}");
    if let Mode::Loop(secs) = mode {
        run_loop(secs);
        return;
    }
    if mode == Mode::Ansi {
        run_ansi();
        return;
    }
    if mode == Mode::Echo {
        run_echo();
        return;
    }

    // Values to inspect: a struct, a Vec, a HashMap, a String and a nested Option.
    let inventory = Inventory {
        owner: String::from("ferros"),
        slots: 12,
        weight: 3.5,
        active: true,
    };
    let numbers: Vec<u64> = (1..=16).collect();
    let mut stock: HashMap<&str, u32> = HashMap::new();
    stock.insert("bolts", 40);
    stock.insert("nuts", 7);
    stock.insert("gears", 3);
    let maybe: Option<Vec<&str>> = Some(vec!["a", "b"]);
    let maybe_len = maybe.as_ref().map_or(0, Vec::len); // BP-VALUES: inventory, numbers, stock, maybe are all live
    println!(
        "[dx-demo] path: values ({} {} {maybe_len})",
        inventory.weight, inventory.active
    );

    let label = describe(&inventory); // BP-STEP-CALL: `step` enters describe, `next` steps over it
    println!("[dx-demo] path: step {label}");

    let boosted = scale(black_box(u64::from(inventory.slots)), 3); // BP-INLINE-CALL: the call site of the inlined helper
    println!("[dx-demo] path: inline {boosted}");

    let mut running = 0_u64;
    for step in 0..10 {
        accumulate(step, &mut running);
    }
    println!("[dx-demo] path: hits running={running}");

    // A closure passed to std's Iterator::map: `step` here enters it.
    #[rustfmt::skip]
    let doubled: Vec<u64> = numbers.iter().map(|v| { // BP-CLOSURE-CALL: `step` stops inside the closure
        v * 2 // BP-CLOSURE-BODY: the closure's body
    }).collect();
    let mut counter = 0_u64; // BP-COUNTER-INIT: `counter` is assigned here; set a watchpoint on it from the next line
    for value in doubled.iter().take(3) {
        counter += value; // BP-COUNTER: the write a watchpoint on `counter` stops after
    }
    println!("[dx-demo] path: closure counter={counter}");

    let total = parallel_sum(&numbers); // BP-SCOPE-CALL: `next` over std::thread::scope workers
    println!("[dx-demo] path: scope total={total}"); // BP-AFTER-SCOPE

    let bytes = inventory.owner.as_bytes();
    // SAFETY: `bytes` is a live slice.
    let checksum = unsafe { dx_shared_checksum(bytes.as_ptr(), bytes.len()) }; // BP-SHARED-CALL: step into the linked library
    println!("[dx-demo] path: shared checksum={checksum}");

    let transformed = call_plugin(black_box(14));
    println!("[dx-demo] path: plugin transformed={transformed}");

    match mode {
        Mode::Panic => explode("--panic"),
        Mode::CaughtPanic => {
            let caught = std::panic::catch_unwind(|| explode("--caught-panic"));
            println!("[dx-demo] path: caught panic ok={}", caught.is_err());
        }
        Mode::Default | Mode::Loop(_) | Mode::Ansi | Mode::Echo => {}
    }
    println!("[dx-demo] done stock={} numbers={}", stock.len(), numbers.len()); // BP-END
}
