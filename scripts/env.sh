# shellcheck shell=bash
# Isolated environment for every eval command. Source it from bash.
# EV is the work directory (default ~/carnage-eval); H is the folder these scripts are in.
export EV=${EV:-$HOME/carnage-eval}
export H; H=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
export EVAL_STABLE=${EVAL_STABLE:-1.100.0} EVAL_NIGHTLY=${EVAL_NIGHTLY:-nightly-2026-12-22}
# The cargo home must be named .cargo: three Ferros tests look for that name.
export CARGO_HOME=$EV/home/.cargo RUSTUP_HOME=$EV/rustup-home RUSTUP_AUTO_INSTALL=0
export CARNAGE_CACHE_DIR=$EV/carnage-cache FERROS_DEV_CACHE=$EV/ferros-dev-cache
unset RUSTUP_TOOLCHAIN RUSTFLAGS CARGO_TARGET_DIR RUSTC_WRAPPER
# usetc NAME: put a toolchain's real bin dir first in PATH (no rustup proxy cost, like Ferros's just recipes)
usetc() { export RUSTUP_TOOLCHAIN=$1; export PATH=$RUSTUP_HOME/toolchains/$1-aarch64-apple-darwin/bin:$EV/root/bin:/opt/homebrew/opt/rustup/bin:/opt/homebrew/bin:/usr/bin:/bin:/usr/sbin:/sbin; }
