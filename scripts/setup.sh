#!/bin/bash
# Build the whole evaluation from nothing in $EV (default ~/carnage-eval). Needs network, Homebrew's rustup,
# just, cargo-nextest and jq. Nothing outside $EV is written. Settings, all optional:
#   CARNAGE_REV, FERROS_REV   commits to test (default: the ones in REPORT.md)
#   EVAL_NIGHTLY, EVAL_STABLE toolchains; carnage-driver needs a nightly it supports
. "$(dirname "${BASH_SOURCE[0]}")/env.sh"; set -euo pipefail
CARNAGE_REV=${CARNAGE_REV:-8207be1f7b45e2743bd27f6e0025cc847ce4974f}
FERROS_REV=${FERROS_REV:-d6bdcc51e1e61e99914f38825d0f622e13d0be50}
A=$(dirname "$H")
for t in /opt/homebrew/opt/rustup/bin/rustup /opt/homebrew/bin/just /opt/homebrew/bin/cargo-nextest jq; do command -v "$t" >/dev/null || { echo "setup: missing $t"; exit 2; }; done
[ ! -e "$EV/ws" ] || { echo "setup: $EV is already set up; remove it or set EV to a new folder"; exit 2; }
mkdir -p "$EV"/{logs,results,ws,tgt,build,root/bin,root/drv/bin,root-nightly} "$CARGO_HOME" "$RUSTUP_HOME"
touch "$EV/.metadata_never_index"
git clone -q https://github.com/stefanpenner/carnage "$EV/carnage" & c=$!
git clone -q https://github.com/JamalLyons/ferros "$EV/ferros"; wait $c
git -C "$EV/carnage" checkout -q "$CARNAGE_REV"; git -C "$EV/ferros" checkout -q "$FERROS_REV"

# One rustup call at a time: two at once corrupt a new RUSTUP_HOME.
rustup=/opt/homebrew/opt/rustup/bin/rustup
$rustup toolchain install "$EVAL_STABLE" --profile minimal -c clippy,llvm-tools --no-self-update
$rustup default "$EVAL_STABLE"
$rustup toolchain install "$EVAL_NIGHTLY" --profile minimal -c rustc-dev,llvm-tools,rustc-codegen-cranelift --no-self-update

( usetc "$EVAL_STABLE"; cd "$EV/carnage"; cargo install --path crates/carnage --root "$EV/root" --target-dir "$EV/build/carnage" --locked ) > "$EV/logs/install-carnage.log" 2>&1 & a=$!
( usetc "$EVAL_NIGHTLY"; L=$(rustc --print sysroot)/lib; cd "$EV/carnage"
  RUSTFLAGS="-L $L -C link-arg=-Wl,-rpath,$L" cargo install --path crates/carnage-driver --root "$EV/root/drv" --target-dir "$EV/build/driver" --locked
  cargo install --path crates/carnage --root "$EV/root-nightly" --target-dir "$EV/build/carnage-nightly" --locked --bin carnage ) > "$EV/logs/install-nightly.log" 2>&1 & b=$!
wait $a || { tail -20 "$EV/logs/install-carnage.log"; exit 1; }
wait $b || { tail -20 "$EV/logs/install-nightly.log"; exit 1; }

# Three Ferros trees: fc for cargo, fs for carnage on stable, fn for carnage with the nightly driver.
# Each has a branch `stock` and a branch `workaround` (patches/ferros-workaround-a.patch on top).
for d in fc fs fn; do
    git clone -q "$EV/ferros" "$EV/ws/$d"; cd "$EV/ws/$d"
    git checkout -q -B stock "$FERROS_REV"; git checkout -q -b workaround
    if git apply --check "$A/patches/ferros-workaround-a.patch" 2>/dev/null; then
        git apply "$A/patches/ferros-workaround-a.patch"
        git -c user.name=eval -c user.email=eval@localhost commit -qam 'scratch workaround A'
    else echo "setup: workaround A does not apply to this Ferros; the workaround branch equals stock"; fi
done
# `just test-affected` reads this coverage map; for another Ferros commit, record one with `just test-affected-map`.
if [ "$FERROS_REV" = d6bdcc51e1e61e99914f38825d0f622e13d0be50 ]; then
    m=$EV/ws/fc/.git/ferros/test-affected; mkdir -p "$m"
    gzip -dc "$A/results/test-affected-d6bdcc51.regions.gz" > "$m/$FERROS_REV.regions"
fi
echo "setup: warming cargo's target dirs"; python3 "$H/warm.py"
echo "setup: done in $EV"
