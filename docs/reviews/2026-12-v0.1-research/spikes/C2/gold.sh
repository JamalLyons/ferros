#!/bin/bash
# gold.sh CRATE : nightly facts for every workspace member of corpus/CRATE, in a private target dir
export PATH=/opt/homebrew/opt/rustup/bin:$PATH; C=~/ferros-v01-research/spikes/C2; r=$1
cd ~/ferros-v01-research/corpus/$r; rm -rf $C/out/$r/gold; mkdir -p $C/out/$r
export RUSTUP_TOOLCHAIN=nightly-2026-12-22 CARGO_TARGET_DIR=$C/targets/$r-gold
t0=$(date +%s); cargo check -q --workspace -j4 2>/dev/null; t1=$(date +%s)   # deps + plain baseline
touch $(find . -name lib.rs -o -name main.rs | /usr/bin/grep -v target); 
/usr/bin/time -p cargo check -q --workspace -j4 2>&1 | /usr/bin/grep real | sed "s/^/$r plain recheck of members: /"
FACTS_TIME=1 FACTS_OUT=$C/out/$r/gold RUSTC_WORKSPACE_WRAPPER=$C/facts-nightly/target/release/facts-nightly /usr/bin/time -p cargo check --workspace -j4 2>&1 | /usr/bin/grep -E '^facts|real|^error' 
echo "$r cold check incl. deps $((t1-t0)) s; sidecar $(du -sh $C/out/$r/gold | cut -f1)"
