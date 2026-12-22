# Async preview announcement

For [#1071](https://github.com/JamalLyons/ferros/issues/1071). **Status: Jamal approved this exact text on 2026-12-22; not posted yet.** Jamal does the posting. Any change to the text needs a new approval.

Async shipped in `0.1.0-beta.2`. This is the second announcement, after the 0.1 beta launch ([#1064](https://github.com/JamalLyons/ferros/issues/1064)). The release workflow already posted the beta.2 notes to Discord.

## X

Attach [`assets/async-clip.mp4`](../../assets/async-clip.mp4).

Post 1:

> Ferros can now debug async Rust.
>
> Press n on an .await and you land on the next line of the same task, even if Tokio wakes it on another thread.
>
> It also lists every live task and the .await each one is stuck on.

Post 2:

> No console-subscriber, no tokio_unstable, no code changes. Ferros reads the tasks from the stopped program's memory.
>
> It's a beta: Tokio 1.x only, Apple Silicon Macs only.
>
> brew install jamallyons/tap/ferros
> https://ferros.jamallyons.com/docs/async/

## Discord

> **Async debugging is in the beta**
>
> Since 0.1.0-beta.2, Ferros can debug Tokio programs:
>
> - `tasks` lists the live tasks, and `bt --async <id>` shows the chain of `.await`s one is waiting on
> - `next`, `step` and `finish` follow a task across an `.await`, even when it wakes on another thread
> - it works at the prompt, in the terminal UI (`4`, then `a`), and in editors through `ferros dap`
>
> What it can't do yet: find tasks from executors other than Tokio 1.x, show Tokio task names, or step a task that is parked.
>
> Guide: https://ferros.jamallyons.com/docs/async/
> If it gets one of your programs wrong, please open an issue with the output of `ferros report`.

## What backs each claim

Tests are under `crates/ferros-tests/tests/native/`.

| Claim | Test |
| --- | --- |
| `next` over a pending `.await` stops on the next line of the same task | `async_stepping.rs`: `next_over_pending_await_stops_on_next_line`, `concurrent_tasks_do_not_hijack_step_continuation` |
| Even when it wakes on another thread | `async_stepping.rs`: `next_over_pending_await_follows_work_stealing_thread` |
| `step` and `finish` too | `async_stepping.rs`: `step_into_over_pending_await_follows_work_stealing_thread`, `finish_over_pending_await_follows_work_stealing_thread` |
| Lists live tasks and where each waits, on stable Tokio | `async_tokio.rs`: `multi_thread_runtime_tasks`, `current_thread_runtime_tasks`, `local_set_tasks` |
| No `tokio_unstable` needed | `async_tokio_unstable.rs`: `stable_tokio_tasks_have_no_spawn_location` |
| `tasks` and `bt --async <id>` at the prompt | `cli.rs` |
| Terminal UI, stepping included | `tui/async_tasks.rs` |
| Editors, stepping included | `dap_async.rs` for `ferros dap`; tried by hand in VS Code only, in [#1086](https://github.com/JamalLyons/ferros/issues/1086) |
| The limits | [Known issues](../guide/known-issues.md#async-debugging) |
