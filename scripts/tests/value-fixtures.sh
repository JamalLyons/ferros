#!/bin/sh
# Tests for scripts/value-fixtures.sh. A copy of the script runs in a throwaway workspace
# with stub `uname`, `rustup`, `rustc` and `cc`, so it needs no toolchain and runs on any OS.
# Usage: just test-scripts
#        sh scripts/tests/value-fixtures.sh

# check takes its condition as eval text, expanded when it runs.
# shellcheck disable=SC2016,SC2034
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/value-fixtures-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
failures=0 cases=0

fixtures=$work/ws/crates/ferros-tests/fixtures
mkdir -p "$work/bin" "$work/ws/scripts" "$fixtures/asm" "$fixtures/c"
cp "$script_dir/../value-fixtures.sh" "$work/ws/scripts/"
for name in values_basic values_misc values_packed hello; do
    echo "// $name" >"$fixtures/$name.rs"
done
echo asm >"$fixtures/asm/values_misc.s"
echo c >"$fixtures/c/values_registers.c"

cat >"$work/bin/uname" <<'STUB'
#!/bin/sh
[ "$1" = -s ] && echo "${STUB_OS:-Darwin}" || echo arm64
STUB
# `rustup which --toolchain TC rustc`: only toolchains named 1.* are installed.
cat >"$work/bin/rustup" <<'STUB'
#!/bin/sh
case $3 in 1.*) echo "$STUBS/rustc-$3" ;; *) exit 1 ;; esac
STUB
# Both compilers copy their source to `-o`; rustc also logs the crate and can fail one.
cat >"$work/bin/cc" <<'STUB'
#!/bin/sh
for arg; do
    case $arg in *.s | *.c) source=$arg ;; esac
    out=$arg
done
cp "$source" "$out"
STUB
for release in 1.84 1.92 1.97; do
    cat >"$work/bin/rustc-$release" <<STUB
#!/bin/sh
if [ "\$1" = -vV ]; then printf 'rustc $release.0\nrelease: $release.0\n'; exit; fi
for arg; do
    case \$arg in *.rs) source=\$arg ;; esac
    out=\$arg
done
echo "$release \$*" >>"\$STUBS/log"
sleep "\${STUB_SLEEP:-0}"
case \$source in *"\${STUB_FAIL:-nothing}"*) echo "cannot compile \$source"; exit 1 ;; esac
mkdir -p "\$(dirname "\$out")"
cp "\$source" "\$out"
STUB
done
chmod +x "$work/bin"/*
STUBS=$work/bin
PATH="$work/bin:$PATH"
CARGO_TARGET_DIR=$work/target
export STUBS PATH CARGO_TARGET_DIR
root=$(mkdir -p "$work/target" && cd "$work/target" && pwd -P)/fixture-toolchains

# run ARGS...: sets $out (stdout), $err (stderr), $rc and $compiled (rustc runs).
run() {
    : >"$work/bin/log"
    rc=0
    out=$(sh "$work/ws/scripts/value-fixtures.sh" "$@" 2>"$work/err") || rc=$?
    err=$(cat "$work/err")
    compiled=$(grep -c . "$work/bin/log") || true
}

check() {
    cases=$((cases + 1))
    if eval "$2"; then
        :
    else
        failures=$((failures + 1))
        printf 'FAIL %s: %s\n--- rc=%s compiled=%s\n%s\n%s\n---\n' "$1" "$2" "$rc" "$compiled" "$out" "$err" >&2
    fi
}

run 1.92
first=$out
check "prints a directory keyed by release" '[ "$rc" = 0 ] && case $out in "$root"/1.92.0-????????????????) true ;; *) false ;; esac'
check "builds the value fixtures only" '[ -f "$out/ferros-fixture-values_basic" ] && [ -f "$out/ferros-fixture-values_misc" ] && [ ! -e "$out/ferros-fixture-values_packed" ] && [ ! -e "$out/ferros-fixture-hello" ]'
check "records the release" '[ "$(cat "$out/rustc-release")" = 1.92.0 ]'
check "links each native object into its own fixture" 'grep -q "crate-name=ferros_fixture_values_basic .*link-arg=.*/values_basic.o" "$work/bin/log" && ! grep -q "crate-name=ferros_fixture_values_basic .*values_misc.o" "$work/bin/log"'

touch -t 200001010000 "$out/rustc-release"
run 1.92
check "unchanged inputs reuse the build" '[ "$rc" = 0 ] && [ "$out" = "$first" ] && [ "$compiled" = 0 ]'
check "reuse refreshes the stamp" '[ -n "$(find "$out/rustc-release" -newer "$fixtures/hello.rs")" ]'

run 1.97
check "another toolchain gets its own directory" '[ "$rc" = 0 ] && [ "$out" != "$first" ] && [ -f "$first/rustc-release" ]'

echo "// edited" >>"$fixtures/values_misc.rs"
run 1.92
edited=$out
check "an edited fixture source builds anew" '[ "$rc" = 0 ] && [ "$out" != "$first" ] && [ "$compiled" -gt 0 ]'
echo "// edited" >>"$fixtures/c/values_registers.c"
run 1.92
check "an edited native source builds anew" '[ "$rc" = 0 ] && [ "$out" != "$edited" ] && [ "$compiled" -gt 0 ]'

echo "// broken" >>"$fixtures/values_basic.rs"
before=$(ls -A "$root")
STUB_FAIL=values_basic
export STUB_FAIL
run 1.92
unset STUB_FAIL
check "a failed build prints the compiler output and no directory" '[ "$rc" = 1 ] && [ -z "$out" ] && case $err in *"cannot compile"*"failed to build: values_basic") true ;; *) false ;; esac'
check "a failed build leaves nothing behind" '[ "$(ls -A "$root")" = "$before" ]'

# Terminated while the fixtures compile (the first log line is the dispatch2 stand-in).
: >"$work/bin/log"
STUB_SLEEP=1 sh "$work/ws/scripts/value-fixtures.sh" 1.92 >/dev/null 2>&1 &
pid=$!
tries=0
until [ "$(grep -c . "$work/bin/log")" -ge 3 ] || [ "$tries" -ge 100 ]; do
    sleep 0.1
    tries=$((tries + 1))
done
kill -TERM "$pid"
rc=0
wait "$pid" || rc=$?
sleep 1.5 # a compiler that outlived the script would have written its output by now
check "an interrupted build leaves nothing behind" '[ "$rc" = 143 ] && [ "$(ls -A "$root")" = "$before" ]'

run 1.84
check "a toolchain without edition 2024 is refused" '[ "$rc" = 1 ] && case $err in *"1.85 or newer"*) true ;; *) false ;; esac'
run nightly
check "a missing toolchain names the install command" '[ "$rc" = 1 ] && case $err in *"rustup toolchain install nightly"*) true ;; *) false ;; esac'
run
check "no toolchain is a usage error" '[ "$rc" = 2 ]'
STUB_OS=Linux
export STUB_OS
run 1.92
check "other hosts are refused" '[ "$rc" = 1 ] && [ -z "$out" ]'

if [ "$failures" -ne 0 ]; then
    echo "value-fixtures tests: $failures of $cases failed" >&2
    exit 1
fi
echo "value-fixtures tests: $cases passed"
