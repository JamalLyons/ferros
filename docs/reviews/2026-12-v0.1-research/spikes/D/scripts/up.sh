#!/bin/sh
. $HOME/ferros-v01-research/scratch/d/env.sh; cd $HOME/.t3/worktrees/ferros/t3-bd0e184d-f4f244c39a243ba9
cargo zigbuild --target $T -p ferros > /tmp/d-build.log 2>&1 || { /usr/bin/grep -E "^error" -A12 /tmp/d-build.log | head -60; exit 1; }
/opt/homebrew/opt/llvm@22/bin/llvm-strip --strip-debug -o /tmp/ferros-linux target/aarch64-unknown-linux-gnu/debug/ferros 2>/dev/null || cp target/aarch64-unknown-linux-gnu/debug/ferros /tmp/ferros-linux
$HOME/ferros-v01-research/scratch/d/push.sh /tmp/ferros-linux /home/admin/w/ferros && echo pushed
