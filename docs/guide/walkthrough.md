---
title: Walkthrough
description: A complete debugging session on macOS arm64, from a small example through breakpoints, stepping, and values.
---

Run this from the Ferros repository root on macOS arm64, with the repository's
Rust toolchain and Xcode command-line tools available. Cargo's configured runner
ad-hoc signs Ferros with its debugger entitlement; no sudo is needed. Developer
Tools access must already be enabled (see [Signing and permissions](/docs/signing/)).

`cargo run` below works because that runner signs a private copy and executes
the copy. The copy is not `target/debug/ferros`. Any rebuild, including
`cargo run -p ferros`, replaces `target/debug/ferros` with a binary whose
signature has no `com.apple.security.cs.debugger` entitlement. Starting that
file directly fails with `task_for_pid() failed with KERN_FAILURE`.

Editor configs start a binary by path, so install a signed release build and
point them at that path. A later debug rebuild does not replace it:

```sh
just install
# default: ~/.cargo/bin/ferros
# override: just install /other/path/ferros
# or: FERROS_INSTALL_PATH=/other/path/ferros just install
```

To run the debug build directly instead, sign it again after each rebuild:

```sh
just sign-debugger target/debug/ferros
```

## Build a small example project

Create a standalone project in a fresh temporary directory. Packed debug information
keeps its dSYM next to the executable so Ferros can find source lines and unwind data.
Keep this shell open: the following commands use `FERROS_DEMO`.

```sh
FERROS_DEMO=$(mktemp -d -t ferros-walkthrough)
mkdir -p "$FERROS_DEMO/src"
cat > "$FERROS_DEMO/Cargo.toml" <<'TOML'
[package]
name = "ferros_walkthrough"
version = "0.1.0"
edition = "2024"

[profile.dev]
debug = 2
split-debuginfo = "packed"
TOML
cat > "$FERROS_DEMO/src/main.rs" <<'RUST'
#[inline(never)]
fn add_one(value: u64) -> u64 {
    let result = std::hint::black_box(value + 1);
    result
}

fn main() {
    let seed = std::hint::black_box(40);
    let result = add_one(seed);
    println!("result: {result}");
    let point = Point { x: 3, y: -4 };
    let pair = (seed, "two");
    let numbers = vec![10, 20, 30];
    let mut ages = std::collections::HashMap::new();
    ages.insert("ada", 36);
    let boxed = Box::new(point.x + point.y);
    let count = add_one(numbers.len() as u64);
    println!("{GREETING} {count} {} {} {} {}", pair.1, numbers[1], ages["ada"], *boxed);
}

struct Point {
    x: i32,
    y: i32,
}

static GREETING: &str = "hello";
RUST
cargo build --manifest-path "$FERROS_DEMO/Cargo.toml"
```

## Launch, break, inspect and step

Write the commands to a batch file. They are the same commands accepted at the
interactive `(ferros)` prompt. A fully qualified function name avoids accidentally
matching a different project's `main`.

```sh
cat > "$FERROS_DEMO/session.ferros" <<'COMMANDS'
break ferros_walkthrough::main
continue
bt
next
step
bt
finish
next
continue
quit
COMMANDS
cargo run -p ferros -- launch --batch "$FERROS_DEMO/session.ferros" \
  "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

The session starts suspended at the executable's entry. `break` resolves `main`
after its prologue; `continue` reaches its first statement (line 8). `bt` prints
the current stack. `next` (`n`) reaches the call on line 9 without entering helpers.
`step` (`s`) enters `add_one` after its prologue, at line 3. The second `bt` shows
`add_one` above `main`. `finish` returns to `main` at the instruction following the
call. `next` reaches the print on line 10. `continue` prints `result: 41`, then the
second line, `hello 4 two 20 36 -1`, and reports `process exited with status 0`. `quit`
ends the debugger.

Every breakpoint and step stop prints the function and `file:line` it stopped at, and
the source line itself, below the `stopped:` line.

Addresses, process/thread IDs, runtime frame names and stack lengths vary by build
and OS. Source lines 8, 9, 3 and 10 identify the expected source stops. Backtraces
can include runtime frames with unknown names. `break main.rs:9` is an alternative
source-line breakpoint; `breakpoints`, `disable <id>`, `enable <id>` and
`delete <id>` inspect or manage it. `stepi` (`si`) executes one machine instruction.

`stepi` and the instruction steps inside `next`, `step` and `finish` run the
selected thread alone. While `next` (or `step`) runs over a call, and while `finish`
runs back to the caller, every other thread runs too, as in lldb and gdb, so a call
that waits on another thread (a join, a thread pool such as rayon, a channel) returns.
Only the selected thread returning to its own frame ends the step: another thread
passing the same return address is stepped past it silently. A user breakpoint,
signal or other exception of any thread ends the current step and is reported; a
process exit is reported as an exit. A `next` on a line that never ends
(`loop {}`) keeps stepping; Ctrl-C interrupts it. A peer that still holds an
undelivered signal stays suspended, so the signal is not discarded. An embedder
that needs every other thread frozen for the whole step calls
`Session::set_scheduler_locking(true)` (not yet a REPL command); a call that
waits on a frozen thread then blocks until interrupted. `finish` distinguishes
recursive frames by their stack pointer, even when their return addresses are
identical.

For an interactive session, omit `--batch` and type the same commands at the prompt.

## Inspect values

The second half of `main` builds values to look at, then calls `add_one` again on line 17.
This batch stops in that second call and reads values from both frames:

```sh
cat > "$FERROS_DEMO/values.ferros" <<'COMMANDS'
break ferros_walkthrough::add_one
continue
continue
locals
up
frame
locals
print point
print point.x
print pair.0
print numbers[1]
print ages["ada"]
print *boxed
print GREETING
globals ferros_walkthrough
down
print value
continue
quit
COMMANDS
cargo run -p ferros -- launch --batch "$FERROS_DEMO/values.ferros" \
  "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

The first `continue` stops in the call from line 9 and the second in the call from
line 17, after `result: 41` is printed. `locals` lists the selected frame's arguments and
locals as `<name>: <type> = <value>`; in `add_one` that is `value: u64 = 3`.

`up` selects the caller and prints it like one `backtrace` line, with `*` marking the
selected frame: `#1 ... * in ferros_walkthrough::main at .../src/main.rs:17`. `frame`
prints the selected frame again, and `frame <n>` selects frame `n`. `locals` now shows
`main`'s variables, formatted by type:

```text
seed: u64 = 40
result: u64 = 41
point: ferros_walkthrough::Point = ferros_walkthrough::Point { x: 3, y: -4 }
pair: (u64, &str) = (40, "two")
numbers: alloc::vec::Vec<i32, alloc::alloc::Global> = [10, 20, 30] (len: 3, capacity: 3)
ages: std::collections::hash::map::HashMap<&str, i32, std::hash::random::RandomState, alloc::alloc::Global> = {"ada": 36}
boxed: alloc::boxed::Box<i32, alloc::alloc::Global> = -1
```

`print <path>` shows one value, or a value inside one: `print point.x` a field
(`point.x: i32 = 3`), `print pair.0` a tuple field (`pair.0: u64 = 40`), `print numbers[1]`
an element (`numbers[1]: i32 = 20`), `print ages["ada"]` a map value by key
(`ages["ada"]: i32 = 36`), and `print *boxed` the value a `Box` holds (`*boxed: i32 = -1`). A name that is no local falls back to the main
executable's statics: `print GREETING` prints
`GREETING (static ferros_walkthrough::GREETING): &str = "hello"`. `globals <filter>` lists
the statics whose qualified name contains the filter, with their runtime addresses.

`down` returns to `add_one`, where `print value` shows the argument again. Any stop,
`continue` or step resets the selection. A stop selects the frame of the function its banner
names: frame 0 here. In optimized code (`opt-level = 1` or more), frame 0 at a stop is often
a callee inlined into that function, such as `core::hint::black_box` or an iterator's
`next`. `backtrace` still lists it, marked `[inlined]`, and the `*` sits on the banner's
function, the frame `locals` and `print` read. `down` selects the inlined callee. The last `continue` prints
`hello 4 two 20 36 -1` and the exit status.

`help print` lists the full path syntax: enum variant fields, indexes written as `0x10`
or `1_000`, `char` and `bool` map keys, dereferencing `Rc`, `Arc`, `Weak`, `Pin`, cells and
`Cow`, and parentheses as in `(*name).field`. Function calls and operators are not
supported. A value Ferros cannot read prints its reason, such as
`<unavailable: optimized out>` for a variable the compiler did not keep at this PC.
