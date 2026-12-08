#!/bin/sh
# Tests for scripts/mutants-cargo.sh with a fake cargo that records its arguments and
# fails the stage named by FAKE_FAIL. No real cargo, nextest, codesign or ferros-dev runs:
# FERROS_BIN is preset so nothing is built, and FERROS_MUTANTS_REAP=0.
# Usage: just test-scripts
#        sh scripts/tests/mutants-cargo.sh

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
wrapper="$script_dir/../mutants-cargo.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/mutants-cargo-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
failures=0 cases=0
fast='not package(ferros-tests) or binary(backend_mock) or binary(unwind_eh_frame)'

cat >"$work/cargo" <<'EOF'
#!/bin/sh
printf '%s|bin=%s\n' "$*" "${FERROS_BIN:-}" >>"$FAKE_CALLS"
case "$*" in
    *"-E not ("*) [ "${FAKE_FAIL:-}" = native ] && exit 100 ;;
    *"-E "*) [ "${FAKE_FAIL:-}" = fast ] && exit 100 ;;
esac
exit 0
EOF
chmod +x "$work/cargo"

# run NAME FAIL ARGS...: run the wrapper; sets $status and $calls (file of cargo calls).
run() {
    name=$1 fail=$2
    shift 2
    calls="$work/$name.calls"
    : >"$calls"
    status=0
    FERROS_MUTANTS_CARGO="$work/cargo" FERROS_MUTANTS_REAP=0 FAKE_CALLS="$calls" FAKE_FAIL="$fail" \
        FERROS_BIN=/signed/ferros sh "$wrapper" "$@" >/dev/null 2>&1 || status=$?
}

check() {
    cases=$((cases + 1))
    if [ "$2" != "$3" ]; then
        failures=$((failures + 1))
        printf 'FAIL %s\n  expected: %s\n  actual:   %s\n' "$1" "$2" "$3" >&2
    fi
}

run passthrough "" build --quiet
check "non-test command passes through" "build --quiet|bin=/signed/ferros" "$(cat "$calls")"

run norun "" nextest run --no-run --workspace
check "build phase passes through" "nextest run --no-run --workspace|bin=/signed/ferros" "$(cat "$calls")"

run fast_fail fast nextest run --workspace
check "fast failure runs one stage" 1 "$(wc -l <"$calls" | tr -d ' ')"
check "fast failure exit status" 100 "$status"

run native_fail native nextest run --workspace -- --exact name
check "fast stage, filter before test arguments" \
    "nextest run --no-tests=pass -E $fast --workspace -- --exact name|bin=/signed/ferros" "$(sed -n 1p "$calls")"
check "native stage runs the complement" \
    "nextest run --no-tests=pass -E not ($fast) --workspace -- --exact name|bin=/signed/ferros" "$(sed -n 2p "$calls")"
check "native failure exit status" 100 "$status"

run pass "" nextest run --workspace
check "both stages pass" 0 "$status"

if [ "$failures" -ne 0 ]; then
    echo "mutants-cargo tests: $failures of $cases failed" >&2
    exit 1
fi
echo "mutants-cargo tests: $cases passed"
