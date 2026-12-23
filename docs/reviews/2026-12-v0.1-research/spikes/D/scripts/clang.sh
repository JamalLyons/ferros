#!/bin/sh
D=$HOME/ferros-v01-research/scratch/d
exec /opt/homebrew/opt/llvm@22/bin/clang --target=aarch64-linux-gnu --sysroot=$D/sysroot -B$D/sysroot/usr/lib/gcc/aarch64-linux-gnu/13 -L$D/sysroot/usr/lib/gcc/aarch64-linux-gnu/13 -fuse-ld=/opt/homebrew/opt/lld@22/bin/ld.lld -Wl,--build-id=sha1 "$@"
