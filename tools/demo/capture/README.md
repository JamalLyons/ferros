# Website recordings

Every debugger session the website shows was recorded here, from a release build of the version the site names. Nothing in the results is edited by hand: to change what the site shows, change the program, the tape or the script and record again.

| Recording | Program | Written to |
| --- | --- | --- |
| Landing page player | [`shipyard`](../README.md) | `website/src/data/recordings/shipyard.json` |
| Landing page async chart | [`dispatch`](dispatch/src/main.rs), four Tokio tasks on three workers | `website/src/data/recordings/dispatch.json` |
| What an agent receives | `shipyard`, through `ferros-mcp` | `website/src/data/recordings/agent.json` |
| Terminal captures | `shipyard`, `dispatch`, and the program on the walkthrough page | `docs/guide/images/*.webp` |

## Record again

This is part of the release PR ([Releasing](../../../CONTRIBUTING.md#releasing)), before the version is published. Set the version in the root `Cargo.toml` and `Cargo.lock`, and `release` in `website/src/data/site.ts`. Then build that version and record with it first on `PATH`:

```sh
sh scripts/permits.sh cargo build --release --locked -p ferros -p ferros-mcp
just sign-debugger target/release/ferros
target/release/ferros --version                       # the new version
cargo build --manifest-path tools/demo/Cargo.toml
cargo build --manifest-path tools/demo/capture/dispatch/Cargo.toml
# `capture.mjs` takes names (shipyard dispatch agent); `screens.sh` needs `brew install vhs webp`.
PATH="$PWD/target/release:$PATH" node tools/demo/capture/capture.mjs
PATH="$PWD/target/release:$PATH" sh tools/demo/capture/screens.sh
```

To record the published version again later, use the one from Homebrew: leave out the `PATH` part.

`capture.mjs` refuses to run if `ferros --version` is not the release the site names, and refuses to write a file that holds a home path or a memory address. `FERROS_BIN` and `FERROS_MCP_BIN` point it at other binaries.

Look at the captures before committing them. A screen can show a path that belongs to your machine, and the alt text in `docs/guide/` and on the landing page describes what each one shows.

## How the player's data is made

`capture.mjs` treats the session as a graph. Starting from the first stop, it launches the program again for each of `next`, `step` and `continue`, replays the way there, presses that one, and notes where ferros stops. Two stops are the same when the reason, the line and every value in the frame match. So each button in the player leads where the real debugger went.

Trimmed, because it differs on every run or machine: memory addresses, thread numbers, the directory in front of a file name, module paths and default parameters in type names, the hidden iterator of a `for` loop, and the random order of `HashMap` entries (sorted by key). A long value that can be opened is recorded as its parts.

The agent recording keeps type names and program output as they are. It drops null fields, thread ids, program counters, addresses, child handles, the directory in front of a file name and the hidden iterator.

The `dispatch` run depends on Tokio's scheduler, so its path differs each time. Record until tasks change workers, which is what the chart shows.
