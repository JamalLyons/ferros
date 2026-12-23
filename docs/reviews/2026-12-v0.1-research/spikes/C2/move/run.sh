#!/bin/bash
# rebuild fixture with stable 1.100.0, emit nightly facts, score
export PATH=/opt/homebrew/opt/rustup/bin:$PATH
TC=${TC:-1.100.0}
rustc +$TC --edition 2024 -g -Csplit-debuginfo=packed --emit=link,mir,llvm-ir -Awarnings cases.rs
../nightly.sh out/nightly cases.rs moved.rs
for m in "" --caller; do echo "== $m"; python3 ../score.py out/nightly/cases-*.json ./cases $m; done
