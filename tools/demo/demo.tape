# Ferros TUI demo: debug `shipyard` (tools/demo) at 120x34.
#
# Render with `just demo`, never `vhs` on this file directly: `tools/demo/scripts/fill-lines.sh`
# first replaces each `{{LINE:<file>:<marker>}}` with the line of the `// <marker>` comment in
# `<file>`, so this tape names no line numbers. `just demo` writes the filled tape, the GIF,
# the webm and the screen text to target/demo/ and checks the final TUI screen against
# tools/demo/demo.golden.txt.
#
# Steps wait on the screen (`Wait+Screen /.../`), never on time; the `Sleep`s only pace the
# recording for a viewer.

Output target/demo/demo.gif
Output target/demo/demo.webm
Output target/demo/demo.txt

Require ferros

Set Shell bash
Set Columns 120
Set Rows 34
Set FontSize 16
Set Padding 16
# The website's terminal theme; keep it the same as capture/screens/common.tape.
Set Theme { "name": "bore", "background": "#0e1113", "foreground": "#d5dadd", "cursor": "#eef0f1", "selection": "#353c43", "black": "#1a1e22", "red": "#e69a8d", "green": "#b7cf9c", "yellow": "#d9c08a", "blue": "#92b4d3", "magenta": "#e8844a", "cyan": "#9cc4c4", "white": "#d5dadd", "brightBlack": "#8b959e", "brightRed": "#e69a8d", "brightGreen": "#b7cf9c", "brightYellow": "#d9c08a", "brightBlue": "#92b4d3", "brightMagenta": "#e8844a", "brightCyan": "#9cc4c4", "brightWhite": "#eef0f1" }
Set TypingSpeed 35ms
Set WaitTimeout 60s

# Run from the workspace root. Build and sign off camera (no-ops after `just demo` did it).
Hide
Type "export PS1='$ ' PATH=$PWD/target/debug:$PATH FERROS_HISTORY=$PWD/target/demo/history && unset NO_COLOR FERROS_ASCII"
Enter
Type "cargo build -q -p ferros && just sign-debugger >/dev/null && cargo build -q --manifest-path tools/demo/Cargo.toml && cd tools/demo && clear"
Enter
Wait /^\$ *$/
Show

# 0-3 s: it starts at once and stops at entry.
Type "ferros launch --tui target/debug/shipyard -- orders.csv"
Sleep 300ms
Enter
Wait+Screen /STOPPED +at entry/
Sleep 1.5s

# Breakpoints: the parallel batch in main, a logpoint on every order total, and one in the
# tax plugin, pending until `dlopen` loads it.
Type ":b main.rs:{{LINE:src/main.rs:parallel batch}}"
Enter
Sleep 400ms
Type `:b pricing.rs:{{LINE:src/pricing.rs:order total}} log "order {order.id} total={total}"`
Enter
Sleep 400ms
Type ":b shipyard_tax::rate_for"
Enter
Wait+Screen /pending/
Sleep 2s
Type "c"
Wait+Screen /STOPPED +breakpoint 1 /
Sleep 1.5s

# Step into the `#[inline(always)]` apply_discount on one order: Stack marks the inlined
# frame. The breakpoint goes first, so other workers on that line do not stop the step.
# Finish back out to price_order, the inlined call's caller.
Type ":b pricing.rs:{{LINE:src/pricing.rs:apply discount}} if order.id == 1003"
Enter
Sleep 400ms
Type "c"
Wait+Screen /STOPPED +breakpoint 4 /
Sleep 1.5s
Type ":d 4"
Enter
Sleep 300ms
Type "s"
Wait+Screen /STOPPED +step .*apply_discount/
Sleep 2.5s
Type "f"
Wait+Screen /STOPPED +step .*price_order/
Sleep 1.5s

# Continue: the batch finishes with the logpoints streaming into Output, the plugin loads,
# its breakpoint resolves, and the stop is inside it.
Type "6"
Sleep 500ms
Type "c"
Wait+Screen /STOPPED +breakpoint 3 /
Sleep 2.5s

# A conditional breakpoint in a rayon worker on the bad order; the logpoint goes.
Type "5"
Sleep 300ms
Type ":d 2"
Enter
Sleep 300ms
Type ":b price_order if order.id == 1042"
Enter
Sleep 400ms
Type "c"
Wait+Screen /STOPPED +breakpoint 5 /
Sleep 1s
Type "4"
Sleep 1.5s

# Rust-aware values: open the third item through `order: &Order` down to its quantity.
Type ":expand order.items[2].qty"
Enter
Wait+Screen /qty +-3/
Sleep 3s

# Catch panics, continue, and land on the failed assert.
Type "5"
Sleep 300ms
Type "P"
Wait+Screen /catch panic: on/
Sleep 1s
Type "c"
Wait+Screen /STOPPED +panic/
Sleep 1s
Type "3"
Sleep 3s

# Quit: confirm killing the program; the shell comes back clean.
Type "q"
Wait+Screen /y quits/
Sleep 800ms
Type "y"
Wait /^\$ *$/
Sleep 2s
