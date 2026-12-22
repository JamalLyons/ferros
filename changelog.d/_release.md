---
title: Correct lines after a rebuild, and stops that show more
---
Ferros now shows the right lines and files after you rebuild, and interrupting a running program puts you on a thread you can inspect. A stop can answer with the values, locals and frames you were going to ask for next, and collections, Tokio tasks and logpoints can be summarized inside the debugger.

### Highlights

- **Right source after a rebuild:** a rebuild that only moved lines could show the previous build's line numbers, and two builds of the same code, such as two git worktrees, could show each other's paths. Both came from the debug-info cache and are fixed.
- **Interrupt and watchpoints:** interrupting a running program selects a thread, with your code on its stack when there is one, so `bt` and `locals` work right away. `continue` with a hardware watchpoint or breakpoint set no longer rarely stops as a stray step.
- **Stops that show more:** `continue`, `next`, `step` and `finish` take `--show operands,locals,bt:<n>` to print the stopped line's values, locals and your own frames with the stop, `--delta` to print only what changed since the last stop, and `--view agent` for a compact record. `pin <path>` keeps a value in delta stops, and `bt --user` hides library frames.
- **Questions about many values:** `query orders | where .id == 3` filters, maps and counts a collection, `tasks --chains` groups Tokio tasks waiting at the same `.await`, and logpoints with `collect` report a summary at the next stop instead of a line per hit.
- **Coding agents:** `ferros-mcp` adds `query`, `tasks` and `expand_value` tools and returns compact JSON, and the `ferros-debug` skill has recipes for all of the above.
- **Faster typing in the terminal UI:** pasted and fast-typed text appears at once.

**Changed default:** `expand_value` returns 16 children when you don't pass `count` (it was 4,096). Pass `count` for more, up to 4,096.
