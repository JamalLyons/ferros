---
part-of: 1295
---
Dev builds optimize `ferros-core` and `ferros-macos` (`opt-level = 1`) and the DWARF and tokenizer crates (`opt-level = 3`), and `just test` no longer starts a shell per test: one edit-and-test loop costs about a quarter less CPU. Fixture binaries are unchanged. To step through unoptimized engine code, build with `--config 'profile.dev.package.ferros-core.opt-level=0'`.
