# Linux arm64 spike (throwaway)

Not for merging. Findings: `../../reports/D-platforms.md`.

- `linux-spike.patch`: applies to `7128e489` with `git apply`. Adds `crates/ferros-linux`, the remote split, and a 36-line `ferros-core` change (`ObjectFormat::listed_symbols`).
- `debuggee/main.rs` (Linux) and `debuggee/demo_mac.rs` (macOS): one program, scenario picked by the first argument: `threads`, `values`, `panic`, `signal`, `segv`, `fork`, `command`, `exec`, `loop`, or none.
- `scripts/`: as used, with absolute paths to `~/ferros-v01-research/scratch/d` and the VM `ferros-v01-linux`.
  - `f.sh <build> <scenario> <ferros command>...` runs one session in the VM.
  - `threads.sh` repeats the thread scenario 20 times; `attach.sh` and `trap9.sh` cover attach and killing Ferros.
  - `push.sh` copies a file into the VM through an HTTP server on 192.168.64.1:8791, which must be running in `scratch/d/serve`.

Build (the first `cargo` on this Mac's PATH is Homebrew's, which has no Linux targets):

```sh
export PATH=~/.rustup/toolchains/1.100.0-aarch64-apple-darwin/bin:$PATH
cargo zigbuild -j3 --target aarch64-unknown-linux-gnu.2.39 -p ferros -p ferros-linux
```

Remote, from macOS, with `ferros-server` listening on the VM (`listen.sh`):

```sh
FERROS_REMOTE="nc <vm ip> 9000" \
FERROS_REMOTE_PATHS="/remote/dir=/local/dir,/usr/lib=/local/sysroot/usr/lib" \
ferros launch --no-tui -c 'break main.rs:42' -c continue -c locals /local/dir/demo -- values
```

The connection has no authentication. Use it only on a private VM network.
