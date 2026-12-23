#!/bin/sh
# RUSTC_WORKSPACE_WRAPPER: add stable text outputs to real compilations of workspace members
rustc="$1"; shift
case " $* " in *" --crate-name ___ "*|*" -vV "*|*"--print"*) exec "$rustc" "$@";; esac
exec "$rustc" "$@" ${C2_EMIT:+--emit=$C2_EMIT}
