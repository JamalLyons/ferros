#!/bin/sh
# Tests for scripts/dwarfdump.sh. Each case lays out fake fixture builds in a throwaway
# CARGO_TARGET_DIR and replaces `xcrun` with a stub that prints its arguments, so it needs
# no fixture build and no Xcode. Needs cargo, jq and rustup (for the --toolchain cases).
# Usage: just test-scripts
#        sh scripts/tests/dwarfdump.sh

# check takes its condition as eval text, expanded when it runs.
# shellcheck disable=SC2016
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
dump="$script_dir/../dwarfdump.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/dwarfdump-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
failures=0 cases=0

mkdir -p "$work/bin"
printf '#!/bin/sh\nshift\nprintf "%%s\\n" "$@"\n' >"$work/bin/xcrun"
chmod +x "$work/bin/xcrun"
PATH="$work/bin:$PATH"
CARGO_TARGET_DIR="$work/target"
export PATH CARGO_TARGET_DIR
unset FERROS_FIXTURE_TOOLCHAIN || true
t=$CARGO_TARGET_DIR/debug

# binary PATH [CRATE] [PRODUCER]: a fake binary with a dSYM whose DWARF file is named
# CRATE and holds the PRODUCER string.
binary() {
    mkdir -p "$(dirname "$1")" "$1.dSYM/Contents/Resources/DWARF"
    : >"$1"
    printf 'xx%sxx' "${3:-}" >"$1.dSYM/Contents/Resources/DWARF/${2:-$(basename "$1")}"
}

# run ARGS...: sets $out (stdout and stderr) and $rc.
run() {
    rc=0
    out=$(sh "$dump" "$@" 2>&1) || rc=$?
}

check() {
    cases=$((cases + 1))
    if eval "$2"; then
        :
    else
        failures=$((failures + 1))
        printf 'FAIL %s: %s\n--- output (rc=%s)\n%s\n---\n' "$1" "$2" "$rc" "$out" >&2
    fi
}

dwarf() { printf '%s' "$1.dSYM/Contents/Resources/DWARF/${2:-$(basename "$1")}"; }

out_old=$t/build/ferros-tests/aaaa/out
out_new=$t/build/ferros-tests-bbbb/out
binary "$t/ferros-fixture-values_basic" ferros_fixture_values_basic
binary "$out_old/ferros-fixture-shared_lib"
binary "$out_old/shared_lib/libshared_lib.dylib"
binary "$out_old/ferros-fixture-values_packed"
sleep 1
binary "$out_new/ferros-fixture-values_packed"

run values_basic --debug-line
check "cargo bin fixture" '[ "$rc" = 0 ] && [ "$out" = "$(printf "%s\n%s" --debug-line "$(dwarf "$t/ferros-fixture-values_basic" ferros_fixture_values_basic)")" ]'

run ferros-fixture-values_basic
check "prefixed name" '[ "$rc" = 0 ] && [ "$out" = "$(dwarf "$t/ferros-fixture-values_basic" ferros_fixture_values_basic)" ]'

run shared_lib --debug-line
check "shared_lib dumps binary and library" '[ "$rc" = 0 ] && [ "$out" = "$(printf "%s\n%s\n%s" --debug-line "$(dwarf "$out_old/ferros-fixture-shared_lib")" "$(dwarf "$out_old/shared_lib/libshared_lib.dylib")")" ]'

run libshared_lib
check "library by name" '[ "$rc" = 0 ] && [ "$out" = "$(dwarf "$out_old/shared_lib/libshared_lib.dylib")" ]'

run values_packed
check "newest build.rs output wins" '[ "$rc" = 0 ] && [ "$out" = "$(dwarf "$out_new/ferros-fixture-values_packed")" ]'

run "$t/ferros-fixture-values_basic.dSYM"
check "dSYM path" '[ "$rc" = 0 ] && [ "$out" = "$(dwarf "$t/ferros-fixture-values_basic" ferros_fixture_values_basic)" ]'

run missing
check "unbuilt fixture names the nextest build" '[ "$rc" = 1 ] && case $out in *"cargo nextest run -p ferros-tests --no-run"*) true ;; *) false ;; esac'

run
check "no target is a usage error" '[ "$rc" = 2 ]'

# --toolchain: pick the keyed build whose DWARF names the toolchain's rustc release.
pinned=$(sed -n 's/^channel = "\(.*\)"$/\1/p' "$script_dir/../../rust-toolchain.toml")
if release=$(rustup run "$pinned" rustc -V 2>/dev/null | sed -n 's/^rustc \([^ ]* ([^)]*)\).*/\1/p') && [ -n "$release" ]; then
    other=$CARGO_TARGET_DIR/fixture-toolchains/1.0.0-1111/ferros-fixture-values_basic
    match=$CARGO_TARGET_DIR/fixture-toolchains/$pinned-2222/ferros-fixture-values_basic
    binary "$other" "" "clang LLVM (rustc version 1.0.0 (000000000 2015-05-15))"
    binary "$match" "" "clang LLVM (rustc version $release)"
    touch "$other"

    run --toolchain "$pinned" values_basic
    check "--toolchain picks the matching release" '[ "$rc" = 0 ] && [ "$out" = "$(dwarf "$match")" ]'

    rc=0
    out=$(FERROS_FIXTURE_TOOLCHAIN=$pinned sh "$dump" values_basic 2>&1) || rc=$?
    check "FERROS_FIXTURE_TOOLCHAIN" '[ "$rc" = 0 ] && [ "$out" = "$(dwarf "$match")" ]'

    rm -rf "$match" "$match.dSYM"
    run --toolchain "$pinned" values_basic
    check "--toolchain without a matching build" '[ "$rc" = 1 ] && case $out in *"sh scripts/value-fixtures.sh $pinned"*) true ;; *) false ;; esac'
else
    echo "dwarfdump tests: toolchain $pinned not installed; skipping --toolchain cases" >&2
fi

run --toolchain ferros-no-such-toolchain values_basic
check "unknown toolchain" '[ "$rc" = 1 ] && case $out in *"not installed"*) true ;; *) false ;; esac'

if [ "$failures" -ne 0 ]; then
    echo "dwarfdump tests: $failures of $cases failed" >&2
    exit 1
fi
echo "dwarfdump tests: $cases passed"
