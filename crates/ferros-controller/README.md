# ferros-controller

The handle Ferros front ends use instead of a debugging session: a worker thread owns
`ferros_core::Session`, serves typed requests (launch, attach, resume, step, interrupt,
breakpoint edits, inspection) and publishes stops, exits and captured output as events.

Depends on `ferros-core` only and, like it, holds no OS-specific code, no object-file
format knowledge and no `unsafe`. The crate docs (`src/lib.rs`) describe the policy;
[`AGENTS.md`](AGENTS.md) maps the files.
