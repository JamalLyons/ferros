# Ferros blog topics

Target cadence: one post every two weeks. Every post starts as a `draft: true` file in
`website/src/content/blog/`, gets verified against the code and docs, and is rewritten and approved
by Jamal before `draft: false` is merged to `trunk`.

## Deep dive #1 (drafted)

- **Mach exception ports:** `mach-exception-ports.md` — Debugging Rust on a Mac without LLDB using
  Mach exception ports, `posix_spawn`, `task_for_pid`, and `PT_ATTACHEXC`. Source:
  `docs/guide/processes.mdx` and `crates/ferros-macos/`.

## Planned topics

1. **DWARF values:** Reading Rust structs, niche-optimized enums, collections, smart pointers, and
   trait objects directly from target memory and DWARF without executing code in the debuggee.
2. **Unwinding:** Walking arm64 stacks across Mach-O compact unwind (`__unwind_info`), `.eh_frame`,
   signal trampolines (`_sigtramp`), and inlined frames.
3. **Inlined stepping:** Source-line `next`, `step`, and `finish` across inlined calls, serial
   breakpoint step-over, and non-local exits (`longjmp`, unwinder resumes).
4. **Why a debugger needs an entitlement:** `task_for_pid`, `com.apple.security.cs.debugger`,
   Developer Tools Access, Hardened Runtime, and `ferros launch --resign`.
5. **DAP:** Building a hand-written Debug Adapter Protocol server (`ferros dap`) over `Controller`
   for VS Code, Zed, and `nvim-dap`.
6. **Agents and `--json`:** Designing a debugger for coding agents — one-JSON-object-per-line
   output, `ferros rpc`, stable error codes with `detail.remedy` hints, and the `ferros-debug`
   skill.

## Release posts

Every release post credits everyone who contributed code, tests, docs, or bug reports since the
previous release. Populate the `contributors` frontmatter array (name and optional URL) so the
post page renders the Contributors section consistently.
