---
title: Roadmap
description: What Ferros has shipped and what the milestone list still has ahead.
sidebar:
  order: 6
slug: 2026-12-03/docs/roadmap
---

The checklist is [`ROADMAP.md`](https://github.com/JamalLyons/ferros/blob/trunk/ROADMAP.md), last updated 2026-11-30. This page is that file's status and order. Items there are ticked once a test exercises them.

## Status

Phase 1, epic [#26](https://github.com/JamalLyons/ferros/issues/26), closed on 2026-11-24. Phase 1.5, [#210](https://github.com/JamalLyons/ferros/issues/210), closed on 2026-11-26. Phase 2, inspecting values ([#380](https://github.com/JamalLyons/ferros/issues/380)), has shipped `frame` / `up` / `down`, `locals`, `print <path>`, `globals`, the type layer, and the pretty-printers.

The owner walkthrough ([#40](https://github.com/JamalLyons/ferros/issues/40)) has not landed. It does not block later phases. Hardware breakpoints, watchpoints, and x86-64 macOS are not done. Linux and Windows backends are not crates yet.

## Order

Recorded in [#41](https://github.com/JamalLyons/ferros/issues/41):

1. Phase 1 ([#26](https://github.com/JamalLyons/ferros/issues/26)) — done. Closed 2026-11-24.
2. Phase 1.5 ([#210](https://github.com/JamalLyons/ferros/issues/210)) — done. Closed 2026-11-26.
3. Phase 2 ([#380](https://github.com/JamalLyons/ferros/issues/380)) — value inspection. Shipped.
4. Phase 3 ([#362](https://github.com/JamalLyons/ferros/issues/362)) — session controller, JSON CLI, and a Debug Adapter Protocol server. Next.
5. Phase 4 — async debugging. Depends on Phase 2.

MIR debugging, borrow visualization, and breakpoints that do not patch code are further out. A breakpoint today is a software `BRK`. `ferros-mir` is empty. The engine does not draw borrows.

## What the tests cover

The roadmap's verified list, shortened:

* Process control: launch suspended, attach by pid, resume, detach, interrupt, kill.
* Stops from the Mach exception loop.
* Software breakpoints, including source breakpoints by `file:line` and function name, and source step over, into, and out.
* Unwinding with compact unwind and DWARF CFI, including inlined frames.
* Symbols, line tables, dSYM bundles, and loader-reported images.
* The REPL, including `locals`, `print`, and `globals`.
* The platform boundary: `ferros-core` forbids `unsafe` and has no OS dependency.

The per-item boxes, including what is explicitly not done, stay in `ROADMAP.md`.
