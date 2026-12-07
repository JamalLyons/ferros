//! Fixture exercising uncaught and caught Rust panics for break-on-panic tests (#591).
//!
//! Modes (first CLI argument, ignoring `--ferros-test-id=...`):
//! - default / `--formatted`: uncaught `panic!("boom {}", 7)` (marker `formatted_panic`)
//! - `--static`: uncaught `panic!("plain panic")` (marker `static_panic`)
//! - `--owned`: uncaught `std::panic::panic_any(String::from("owned message"))` (marker `owned_panic`)
//! - `--non-string`: uncaught `std::panic::panic_any(42_u64)` (marker `non_string_panic`)
//! - `--caught`: `catch_unwind` around `panic!("caught {}", 7)` (marker `caught_panic`),
//!   prints `after catch: err=true` (marker `after_catch`), exits 0
//! - `--caught-twice`: two sequential `catch_unwind` panics (`first 1`, `second 2`),
//!   prints `after both`, exits 0
//! - `--after-breakpoint`: runs `before_panic` (marker `before_panic`), then triggers
//!   `panic!("boom {}", 7)` (marker `formatted_panic`)

#[inline(never)]
fn trigger_formatted(value: i32)
{
    let value = std::hint::black_box(value);
    panic!("boom {value}"); // BREAK: formatted_panic
}

#[inline(never)]
fn trigger_static()
{
    panic!("plain panic"); // BREAK: static_panic
}

#[inline(never)]
fn trigger_owned()
{
    let text = String::from("owned message");
    std::panic::panic_any(text); // BREAK: owned_panic
}

#[inline(never)]
fn trigger_non_string()
{
    let payload = std::hint::black_box(42_u64);
    std::panic::panic_any(payload); // BREAK: non_string_panic
}

#[inline(never)]
fn trigger_caught(value: i32)
{
    let value = std::hint::black_box(value);
    panic!("caught {value}"); // BREAK: caught_panic
}

#[inline(never)]
fn trigger_numbered(label: &str, number: i32)
{
    let number = std::hint::black_box(number);
    panic!("{label} {number}"); // BREAK: numbered_panic
}

#[inline(never)]
fn before_panic(value: i32) -> i32
{
    let doubled = std::hint::black_box(value) * 2; // BREAK: before_panic
    std::hint::black_box(doubled) / 2
}

fn main()
{
    // Silence default panic output on stderr so test output stays clean.
    std::panic::set_hook(Box::new(|_| {}));

    let mode = std::env::args()
        .skip(1)
        .find(|arg| !arg.starts_with("--ferros-test-id="))
        .unwrap_or_else(|| "--formatted".to_owned());

    match mode.as_str() {
        "--formatted" => trigger_formatted(7),
        "--static" => trigger_static(),
        "--owned" => trigger_owned(),
        "--non-string" => trigger_non_string(),
        "--caught" => {
            let result = std::panic::catch_unwind(|| trigger_caught(7));
            let err = std::hint::black_box(result.is_err()); // BREAK: after_catch
            println!("after catch: err={err}");
        }
        "--caught-twice" => {
            let first = std::panic::catch_unwind(|| trigger_numbered("first", 1));
            let second = std::panic::catch_unwind(|| trigger_numbered("second", 2));
            assert!(first.is_err() && second.is_err());
            println!("after both");
        }
        "--after-breakpoint" => {
            let value = before_panic(7);
            trigger_formatted(value); // BREAK: call_formatted
        }
        other => panic!("unknown mode: {other}"),
    }
}
