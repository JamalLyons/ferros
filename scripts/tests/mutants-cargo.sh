#!/bin/sh
# Tests for scripts/mutants-cargo.sh with a fake cargo that records its arguments and
# fails the stage named by FAKE_FAIL. No real cargo, nextest or codesign runs: FERROS_BIN
# is preset so stage 2 builds nothing, and FERROS_MUTANTS_DEV is unset.
# Usage: just test-scripts
#        sh scripts/tests/mutants-cargo.sh

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
wrapper="$script_dir/../mutants-cargo.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/mutants-cargo-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
failures=0 cases=0

cat >"$work/cargo" <<'EOF'
#!/bin/sh
printf '%s|skip=%s|bin=%s\n' "$*" "${FERROS_RUNNER_SKIP:-}" "${FERROS_BIN:-}" >>"$FAKE_CALLS"
case "$*" in
    *"-E not ("*) [ "${FAKE_FAIL:-}" = 2 ] && exit 100 ;;
    *"-E "*) [ "${FAKE_FAIL:-}" = 1 ] && exit 100 ;;
esac
exit 0
EOF
chmod +x "$work/cargo"

# run NAME FAIL ARGS...: run the wrapper; sets $status, $calls (file) and $log (file).
run() {
    name=$1 fail=$2
    shift 2
    calls="$work/$name.calls" log="$work/$name.log"
    : >"$calls"
    : >"$log"
    status=0
    env -u FERROS_MUTANTS_DEV -u FERROS_RUNNER_SKIP FERROS_MUTANTS_CARGO="$work/cargo" FAKE_CALLS="$calls" \
        FAKE_FAIL="$fail" FERROS_MUTANTS_LOG="$log" FERROS_BIN=/signed/ferros \
        sh "$wrapper" "$@" 2>/dev/null || status=$?
}

check() {
    cases=$((cases + 1))
    if [ "$2" != "$3" ]; then
        failures=$((failures + 1))
        printf 'FAIL %s\n  expected: %s\n  actual:   %s\n' "$1" "$2" "$3" >&2
    fi
}

stages() { tr '\n' ' ' <"$log" | sed 's/ $//'; }

run passthrough 0 build --quiet
check "non-test command passes through" "build --quiet|skip=|bin=/signed/ferros" "$(cat "$calls")"
check "non-test command logs no stage" "" "$(stages)"

run norun 0 nextest run --no-run --workspace
check "build phase passes through" "nextest run --no-run --workspace|skip=|bin=/signed/ferros" "$(cat "$calls")"

run unit_fail 1 nextest run --verbose --workspace
check "unit failure stops after stage 1" "stage 1" "$(stages)"
check "unit failure exit status" 100 "$status"
check "stage 1 skips the runner's signature checks" "skip=1" "$(sed -n '1s/.*|\(skip=[^|]*\)|.*/\1/p' "$calls")"
check "stage 1 runs only the fast tests" 1 "$(grep -c -- '-E not package(ferros-tests) | not kind(test) | binary(backend_mock) | binary(unwind_eh_frame) --verbose --workspace' "$calls")"

run native_fail 2 nextest run --workspace -- --exact name
check "unit pass runs stage 2" "stage 1 stage 2" "$(stages)"
check "native failure exit status" 100 "$status"
check "stage 2 runs the rest, test arguments last" \
    "nextest run --no-tests=pass -E not (not package(ferros-tests) | not kind(test) | binary(backend_mock) | binary(unwind_eh_frame)) --workspace -- --exact name|skip=|bin=/signed/ferros" \
    "$(sed -n 2p "$calls")"

run pass 0 nextest run --workspace
check "both stages pass" 0 "$status"

if [ "$failures" -ne 0 ]; then
    echo "mutants-cargo tests: $failures of $cases failed" >&2
    exit 1
fi
echo "mutants-cargo tests: $cases passed"
