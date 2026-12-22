---
title: Walkthrough
description: A complete debugging session on macOS arm64, from a small example through breakpoints, conditions, stepping, values, logpoints, and stopping on a panic.
---

This page walks through a complete debugging session. You build a small Rust program, stop it at a breakpoint, step through it, and read its variables.

You need a Mac with Apple Silicon, the Xcode command-line tools, Developer Mode enabled (`DevToolsSecurity -status` checks it), and a signed `ferros` on your `PATH`. `brew install jamallyons/tap/ferros` installs one; `ferros report` confirms it can debug. [Install and build](/docs/installation/) covers setup. You do not need `sudo`.

The commands work from any directory. From a Ferros clone without an installed copy, write `cargo run -p ferros --` wherever a command starts with `ferros`; Cargo signs Ferros with the debugger entitlement before it runs ([Signing and permissions](/docs/signing/)).

## Build a small example project

This creates a small standalone project in a temporary directory. Keep this shell open:
the later commands use the `FERROS_DEMO` variable.

Cargo's default `dev` profile already works. On macOS it leaves the debug information in the
build's object files (`split-debuginfo = "unpacked"`). The first time Ferros debugs the
program, it links them into a `.dSYM` with `dsymutil` and keeps that in its cache
(`~/.cache/ferros/debuginfo`), so later sessions start fast.

The `split-debuginfo = "packed"` line below is optional. It makes Cargo write the `.dSYM`
bundle next to the executable itself, which skips that first `dsymutil` run and keeps working
after `cargo clean` removes the object files or when you copy the binary elsewhere.
[Object files and DWARF](/docs/object-files/#where-ferros-finds-debug-information) has the
search order.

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

## Try it in the terminal UI

Start with the interactive screen. On a terminal, `ferros launch` opens the full-screen
[terminal UI](/docs/tui/):

```sh
ferros launch "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

The program starts paused at its entry, before any of its code runs. Then:

1. Type `:break ferros_walkthrough::main` and press `Enter`. The `:` line takes any
   `(ferros)` command.
2. Press `c` to continue. The Source pane shows `main.rs` stopped on line 8.
3. Press `n` to step over line 8, then `s` to step into `add_one`. The Stack pane now
   shows `add_one` above `main`, and Variables shows `value: u64 = 40`.

   ![The terminal UI after step 3: Source is on line 3 inside add_one, Variables shows value 40, and Stack lists add_one above main.](./images/tui-walkthrough.webp)

4. Press `f` to finish `add_one` and return to `main`, then `c` to run to the end. The
   Output pane shows `result: 41`.
5. Press `q` to quit.

`?` lists every key. The rest of this page runs the same commands from batch files
instead, so the output can be shown here and checked line by line. Every command in them
works on the TUI's `:` line and at the `(ferros)` prompt.

## Launch, break, inspect and step

Instead of typing commands one at a time, put them in a batch file. They are the same
commands you would type at the `(ferros)` prompt. The breakpoint uses the full path
`ferros_walkthrough::main`, because a short name like `main` can match functions in
more than one crate.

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
ferros launch --batch "$FERROS_DEMO/session.ferros" \
  "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

Here is what happens, command by command:

| Command | What it does |
| --- | --- |
| *(start)* | The program is launched and paused before any of its code runs. |
| `break ferros_walkthrough::main` | Sets a breakpoint just after `main`'s prologue. |
| `continue` | Runs to the breakpoint, on line 8. |
| `bt` | Prints the call stack. |
| `next` (`n`) | Moves to line 9 without entering any function calls. |
| `step` (`s`) | Enters `add_one` and stops at its first line, line 3. |
| `bt` | The stack now shows `add_one` above `main`. |
| `finish` | Runs until `add_one` returns, and stops back in `main` right after the call. |
| `next` | Moves to the `println!` on line 10. |
| `continue` | Runs to the end. The program prints its two lines and exits. |
| `quit` | Ends the debugger. |

The output should look like this, with paths shortened and most runtime frames left out:

```ferros
launched process 71927
(ferros) break ferros_walkthrough::main
breakpoint 1 at 0x10044cc50: ferros_walkthrough::main at .../src/main.rs:8
(ferros) continue
stopped: breakpoint 1 at 0x10044cc50 (thread 3331)
  ferros_walkthrough::main at .../src/main.rs:8
  8      let seed = std::hint::black_box(40);
(ferros) bt
#0 0x000000010044cc50 * in ferros_walkthrough::main at .../src/main.rs:8
#1 0x000000010044d9a4 in <fn() as core::ops::function::FnOnce<()>>::call_once at .../function.rs:250
...
(ferros) next
stopped: step at 0x10044cc6c (thread 3331)
  ferros_walkthrough::main at .../src/main.rs:9
  9      let result = add_one(seed);
(ferros) step
stopped: step at 0x10044d0cc (thread 3331)
  ferros_walkthrough::add_one at .../src/main.rs:3
  3      let result = std::hint::black_box(value + 1);
(ferros) bt
#0 0x000000010044d0cc * in ferros_walkthrough::add_one at .../src/main.rs:3
#1 0x000000010044cc70 in ferros_walkthrough::main at .../src/main.rs:9
...
(ferros) finish
stopped: step at 0x10044cc70 (thread 3331)
  ferros_walkthrough::main at .../src/main.rs:9
  9      let result = add_one(seed);
(ferros) next
stopped: step at 0x10044cc7c (thread 3331)
  ferros_walkthrough::main at .../src/main.rs:10
  10      println!("result: {result}");
(ferros) continue
result: 41
hello 4 two 20 36 -1
process exited with status 0
(ferros) quit
```

Every stop prints a `stopped:` line, then the function and `file:line`, then the source
line itself. Addresses, process and thread IDs, and the runtime frames at the bottom of
the stack differ between machines and builds. The source lines (8, 9, 3 and 10) should
match.

A few other commands are worth knowing at this point:

- `break main.rs:9` sets a breakpoint on a source line instead of a function.
- `breakpoints` lists breakpoints, and `disable <id>`, `enable <id>` and `delete <id>`
  manage them. [Breakpoints](/docs/breakpoints/) also covers conditions, logpoints and
  stopping on a panic.
- `stepi` (`si`) executes a single machine instruction.

While `next` or `finish` runs over a call, the program's other threads run too, so a
call that waits on another thread still returns. [Stepping](/docs/stepping/) explains
the details.

To try it interactively, leave out `--batch`. On a terminal that opens the
[terminal UI](/docs/tui/), where you type the same commands after `:`; add `--no-tui`
to get the `(ferros)` prompt and type them there.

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
ferros launch --batch "$FERROS_DEMO/values.ferros" \
  "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

The breakpoint is hit twice: first in the call from line 9, then, after the program
prints `result: 41`, in the call from line 17. `locals` lists the arguments and local
variables of the selected frame, one per line as `<name>: <type> = <value>`. In
`add_one` there is only one:

```ferros
(ferros) locals
value: u64 = 3
```

`up` moves to the calling function and prints it the way `backtrace` would, with `*`
marking the selected frame. `frame` prints the selected frame again, and `frame <n>`
jumps to frame `n`:

```ferros
(ferros) up
#1 0x0000000104640edc * in ferros_walkthrough::main at .../src/main.rs:17
```

Now `locals` shows `main`'s variables, each formatted according to its Rust type:

```ferros
seed: u64 = 40
result: u64 = 41
point: ferros_walkthrough::Point = ferros_walkthrough::Point { x: 3, y: -4 } #1
pair: (u64, &str) = (40, "two") #2
numbers: alloc::vec::Vec<i32, alloc::alloc::Global> = [10, 20, 30] (len: 3, capacity: 3) #3
ages: std::collections::hash::map::HashMap<&str, i32, std::hash::random::RandomState, alloc::alloc::Global> = {"ada": 36} #4
boxed: alloc::boxed::Box<i32, alloc::alloc::Global> = -1 #5
```

A value with fields or elements ends in `#<handle>`, which `expand_value` takes to list
them a page at a time (see [Inspecting values](/docs/values/#expand_value)).

`print <path>` shows a single value, or a value inside one:

```ferros
(ferros) print point.x
point.x: i32 = 3
(ferros) print pair.0
pair.0: u64 = 40
(ferros) print numbers[1]
numbers[1]: i32 = 20
(ferros) print ages["ada"]
ages["ada"]: i32 = 36
(ferros) print *boxed
*boxed: i32 = -1
```

That covers a struct field, a tuple field, a `Vec` element, a `HashMap` value looked up
by key, and the value inside a `Box`.

If no local variable has the name you give, `print` looks for a static in the program
instead. `globals <filter>` lists every static whose full name contains the filter, with
its address:

```ferros
(ferros) print GREETING
GREETING (static ferros_walkthrough::GREETING): &str = "hello"
(ferros) globals ferros_walkthrough
ferros_walkthrough::GREETING: &str = "hello" @ 0x000000010468c308
```

`down` moves back into `add_one`, where `print value` shows the argument again. The last
`continue` lets the program finish: it prints `hello 4 two 20 36 -1` and exits with
status 0.

Any stop, `continue` or step resets which frame is selected. Ferros selects the frame of
the function named in the stop line, which here is frame 0. In optimized builds this can
differ; [Inspecting values](/docs/values/) explains why.

`help print` lists the full path syntax, including enum variant fields, indexes written
as `0x10` or `1_000`, and `char` and `bool` map keys.

A path can also look through a pointer or wrapper to the value inside: `Rc`, `Arc`,
`Weak`, `Pin`, cells and `Cow`.

`print` cannot call functions or evaluate arithmetic. When Ferros
cannot read a value, it prints the reason instead, such as `<unavailable: optimized out>`
for a variable the compiler did not keep at the current point in the code.

## Print values without stopping

A logpoint is a breakpoint that prints a message each time it is hit, then lets the
program keep running. Add `log "<message>"` to `break`. Each `{path}` in the message is
replaced by the value `print <path>` would show:

```sh
cat > "$FERROS_DEMO/logs.ferros" <<'COMMANDS'
break ferros_walkthrough::add_one log "add_one({value})"
continue
breakpoints
quit
COMMANDS
ferros launch --batch "$FERROS_DEMO/logs.ferros" \
  "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

`continue` runs to the end without stopping. Each hit prints a `log <id>:` line,
mixed in with the program's own output in the order they happen:

```ferros
(ferros) break ferros_walkthrough::add_one log "add_one({value})"
breakpoint 1 at 0x1006e6d68: ferros_walkthrough::add_one at .../src/main.rs:3 (log "add_one({value})")
(ferros) continue
log 1: add_one(40)
result: 41
log 1: add_one(3)
hello 4 two 20 36 -1
process exited with status 0
(ferros) breakpoints
1 ferros_walkthrough::add_one enabled hits=2 log "add_one({value})"
  pending: the program is not running
```

`breakpoints` shows the logpoint was hit twice. Write `{{` and `}}` for literal braces.
`condition 1 clear log` turns it back into a breakpoint that stops, and logpoints combine
with `if` and `hits` conditions; [Breakpoints](/docs/breakpoints/) covers both.

With `--json`, each message is a `log` event instead of a text line, between the
program's `output` events:

```sh
ferros launch --json \
  -c 'break ferros_walkthrough::add_one log "add_one({value})"' -c continue -c quit \
  "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

```json
{"version":1,"kind":"event","event":"log","data":{"breakpoint_id":1,"thread_id":6659,"text":"add_one(40)","dropped_before":0}}
{"version":1,"kind":"event","event":"output","data":{"stream":"stdout","text":"result: 41\n"}}
{"version":1,"kind":"event","event":"log","data":{"breakpoint_id":1,"thread_id":6659,"text":"add_one(3)","dropped_before":0}}
```

`text` is the message after substitution. [Command reference](/docs/cli/) describes the
other events.

## Stop on a panic

`catch panic` makes the program stop as soon as a Rust panic begins, before it unwinds,
so you can read the stack and values at the point of failure. Add a second binary to the
example project that panics, and build it:

```sh
mkdir -p "$FERROS_DEMO/src/bin"
cat > "$FERROS_DEMO/src/bin/panics.rs" <<'RUST'
fn checked_div(total: u32, parts: u32) -> u32 {
    if parts == 0 {
        panic!("cannot split {total} into zero parts");
    }
    total / parts
}

fn main() {
    let parts = std::hint::black_box(0);
    println!("{}", checked_div(12, parts));
}
RUST
cargo build --manifest-path "$FERROS_DEMO/Cargo.toml"
cat > "$FERROS_DEMO/panic.ferros" <<'COMMANDS'
catch panic
continue
locals
up
locals
continue
quit
COMMANDS
ferros launch --batch "$FERROS_DEMO/panic.ferros" \
  "$FERROS_DEMO/target/debug/panics"
```

No breakpoint is set. `continue` runs until the panic starts, and the program's own panic
message is printed just before the stop:

```ferros
(ferros) catch panic
catch panic: on
(ferros) continue

thread 'main' (13491542) panicked at src/bin/panics.rs:3:9:
cannot split 12 into zero parts
note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
stopped: panic at .../src/bin/panics.rs:3 (thread 4099)
  3          panic!("cannot split {total} into zero parts");
(ferros) locals
total: u32 = 12
parts: u32 = 0
(ferros) up
#6 0x00000001042b0afc * in panics::main at .../src/bin/panics.rs:10
(ferros) locals
parts: u32 = 0
(ferros) continue
process exited with status 101
```

The stop line names the `panic!` call, and Ferros selects that frame, so `locals` shows
the arguments that led to the panic. `bt` would show the standard library's panic
machinery in frames 0 to 4 above it. The last `continue` lets the panic run its course,
and the program exits with status 101.

`catch panic` also stops on panics that `catch_unwind` would recover from. `catch panic
off` turns it off, `catch` on its own shows the current setting, and the setting stays on
when you relaunch the program.

## Break in a library that loads later

Breakpoints also work in Rust shared libraries, both those the program links and those
it loads at runtime with `dlopen`. This example is a separate project: a program that `dlopen`s a
small plugin library and calls one function in it:

```sh
FERROS_PLUGIN=$(mktemp -d -t ferros-plugin)
mkdir -p "$FERROS_PLUGIN/app/src" "$FERROS_PLUGIN/plugin/src"
cat > "$FERROS_PLUGIN/Cargo.toml" <<'TOML'
[workspace]
members = ["app", "plugin"]
resolver = "3"

[profile.dev]
debug = 2
split-debuginfo = "packed"
TOML
cat > "$FERROS_PLUGIN/plugin/Cargo.toml" <<'TOML'
[package]
name = "ferros_plugin"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]
path = "src/plugin.rs"
TOML
cat > "$FERROS_PLUGIN/plugin/src/plugin.rs" <<'RUST'
#[unsafe(no_mangle)]
pub extern "C" fn plugin_double(value: u64) -> u64 {
    let doubled = std::hint::black_box(value * 2);
    doubled
}
RUST
cat > "$FERROS_PLUGIN/app/Cargo.toml" <<'TOML'
[package]
name = "ferros_app"
version = "0.1.0"
edition = "2024"
TOML
cat > "$FERROS_PLUGIN/app/src/main.rs" <<'RUST'
use std::ffi::{CString, c_char, c_int, c_void};

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

fn main() {
    let exe = std::env::current_exe().unwrap();
    let path = exe.with_file_name("libferros_plugin.dylib");
    let path = CString::new(path.to_str().unwrap()).unwrap();
    let name = CString::new("plugin_double").unwrap();
    let double: extern "C" fn(u64) -> u64 = unsafe {
        let handle = dlopen(path.as_ptr(), 2);
        assert!(!handle.is_null(), "dlopen failed");
        std::mem::transmute(dlsym(handle, name.as_ptr()))
    };
    println!("plugin: {}", double(21));
}
RUST
cargo build --manifest-path "$FERROS_PLUGIN/Cargo.toml"
cat > "$FERROS_PLUGIN/session.ferros" <<'COMMANDS'
break plugin.rs:3
breakpoints
continue
breakpoints
locals
continue
quit
COMMANDS
ferros launch --batch "$FERROS_PLUGIN/session.ferros" \
  "$FERROS_PLUGIN/target/debug/ferros_app"
```

When the program stops at entry, the plugin is not loaded yet, so no loaded image has a
`plugin.rs`. Instead of failing, the breakpoint is added as pending, with the reason:

```ferros
(ferros) break plugin.rs:3
breakpoint 1 at plugin.rs:3 (pending: no source file matching `plugin.rs` has line information in the loaded images; it may resolve when a library loads)
(ferros) breakpoints
1 plugin.rs:3 enabled hits=0
  pending: no source file matching `plugin.rs` has line information in the loaded images; it may resolve when a library loads
```

When `dlopen` maps the library, Ferros resolves the breakpoint against it without
stopping, and `continue` runs on to the breakpoint. `breakpoints` now shows the resolved
location and the library it is in:

```ferros
(ferros) continue
stopped: breakpoint 1 at 0x1043d48ec (thread 6659)
  plugin_double at .../plugin/src/plugin.rs:3
  3      let doubled = std::hint::black_box(value * 2);
(ferros) breakpoints
1 plugin.rs:3 enabled hits=1
  0x1043d48ec: plugin_double at .../plugin/src/plugin.rs:3 in libferros_plugin.dylib
(ferros) locals
value: u64 = 21
```

`break plugin_double`, the function form, works the same way. A library the program
links, rather than `dlopen`s, behaves alike: at the entry stop the loader has not mapped
it yet, so a breakpoint in it is pending until it is. The library finds its debug
information as the main program does: a `.dSYM` next to it, which
`split-debuginfo = "packed"` gives, or one Ferros links with `dsymutil` from the
library's object files and caches, as with Cargo's default `unpacked` setting.

## Break only on some hits

A breakpoint does not have to stop every time it is reached. `hits <op> <n>` stops only on
certain hit counts, and `if <condition>` stops only when a value matches. Here `add_one` is
called twice, so `hits == 2` skips the first call and stops on the second:

```sh
cat > "$FERROS_DEMO/hits.ferros" <<'COMMANDS'
break ferros_walkthrough::add_one hits == 2
continue
locals
breakpoints
continue
quit
COMMANDS
ferros launch --batch "$FERROS_DEMO/hits.ferros" \
  "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

```ferros
(ferros) break ferros_walkthrough::add_one hits == 2
breakpoint 1 at 0x104e02d68: ferros_walkthrough::add_one at .../src/main.rs:3 (if hits == 2)
(ferros) continue
result: 41
stopped: breakpoint 1 at 0x104e02d68 (thread 3843)
  ferros_walkthrough::add_one at .../src/main.rs:3
  3      let result = std::hint::black_box(value + 1);
(ferros) locals
value: u64 = 3
(ferros) breakpoints
1 ferros_walkthrough::add_one enabled hits=2 if hits == 2
  0x104e02d68: ferros_walkthrough::add_one at .../src/main.rs:3
(ferros) continue
hello 4 two 20 36 -1
process exited with status 0
(ferros) quit
```

The first call, from line 9, is counted but does not stop. By the second stop, `breakpoints`
shows `hits=2`. The second call, from line 17, has `value` equal to 3, so `locals` shows
that. Every hit is counted, whether or not it stops.

A value condition compares a path like the ones `print` accepts with a literal. Here it
skips the call from line 9, where `value` is 40, and stops in the call from line 17:

```sh
cat > "$FERROS_DEMO/value.ferros" <<'COMMANDS'
break ferros_walkthrough::add_one if value == 3
continue
locals
continue
quit
COMMANDS
ferros launch --batch "$FERROS_DEMO/value.ferros" \
  "$FERROS_DEMO/target/debug/ferros_walkthrough"
```

```ferros
(ferros) break ferros_walkthrough::add_one if value == 3
breakpoint 1 at 0x104bbad68: ferros_walkthrough::add_one at .../src/main.rs:3 (if value == 3)
(ferros) continue
result: 41
stopped: breakpoint 1 at 0x104bbad68 (thread 6915)
  ferros_walkthrough::add_one at .../src/main.rs:3
  3      let result = std::hint::black_box(value + 1);
(ferros) locals
value: u64 = 3
(ferros) continue
hello 4 two 20 36 -1
process exited with status 0
(ferros) quit
```

The two values are compared with `==`, `!=`, `<`, `<=`, `>` or `>=`. Function calls and
arithmetic are not supported in conditions.

Besides `==`, `hits` accepts `>= <n>` (stop on that hit and every later one) and `% <n>` (stop
on every nth hit). The hit condition is checked first, then the value condition.

Add a condition after the breakpoint exists with `condition <id>`. `condition <id> hits % 2`
sets the hit condition, `condition <id> if value == 3` sets the value condition, and
`condition <id> clear if` or `condition <id> clear hit` removes one of them. Changing a
condition keeps the current hit count. [Breakpoints](/docs/breakpoints/) lists every form,
and the logpoint form, which prints a message instead of stopping.

## Next steps

- [Breakpoints](/docs/breakpoints/): conditions, logpoints and stopping on a panic.
- [Stepping](/docs/stepping/): what each stepping command does, and what other threads do meanwhile.
- [Editor setup](/docs/editors/): debug the same program from VS Code, Zed or Neovim.
- [Command reference](/docs/cli/): every command and flag.
