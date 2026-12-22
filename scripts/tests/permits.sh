#!/bin/sh
# Tests for scripts/permits.sh, in a copy of the repository layout whose `ferros-dev` is a fake.
# Usage: just test-scripts
#        sh scripts/tests/permits.sh

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/ferros-permits-test.XXXXXX")
trap 'rm -rf -- "$work"' EXIT INT TERM
work=$(CDPATH='' cd -- "$work" && pwd -P)
failures=0 cases=0

check() { # check NAME EXPECTED ACTUAL
    cases=$((cases + 1))
    if [ "$2" != "$3" ]; then
        printf 'FAIL: %s\n  expected: %s\n  actual:   %s\n' "$1" "$2" "$3" >&2
        failures=$((failures + 1))
    fi
}

repo="$work/a repo"
mkdir -p "$repo/scripts" "$repo/tools/ferros-dev" "$work/bin"
cp -- "$script_dir/../permits.sh" "$repo/scripts/"
cat >"$repo/tools/ferros-dev/run.sh" <<'EOF'
printf '%s\n' "$*" >>"$FAKE_LOG"
[ -z "${FAKE_FAIL:-}" ] || exit 1
echo "export CARGO_MAKEFLAGS='-j --jobserver-auth=fifo:/x'"
echo "export NEXTEST_TEST_THREADS=3"
EOF
# The pool exists only on macOS; the rest of the script is the same everywhere.
# shellcheck disable=SC2016 # expanded by the fake
printf '#!/bin/sh\necho "${FAKE_OS:-Darwin}"\n' >"$work/bin/uname"
chmod +x "$work/bin/uname"
PATH="$work/bin:$PATH"
FAKE_LOG="$work/log"
export PATH FAKE_LOG
unset CI FERROS_PERMITS CARGO_MAKEFLAGS NEXTEST_TEST_THREADS
: >"$FAKE_LOG"

# shellcheck disable=SC2016 # expanded by the command that runs
show='echo "$$ ${CARGO_MAKEFLAGS:-none} ${NEXTEST_TEST_THREADS:-none} $1"'
permits() { sh "$repo/scripts/permits.sh" "$@"; }

out=$(permits sh -c "$show" sh "two  words")
pid=${out%% *}
check "variables and arguments reach the command" "-j --jobserver-auth=fifo:/x 3 two  words" "${out#* }"
check "the registered client is the command itself" \
    "jobserver ensure --client $pid --worktree $repo" "$(cat "$FAKE_LOG")"

status=0
permits sh -c 'exit 7' || status=$?
check "the command's exit status" 7 "$status"

out=$(FAKE_FAIL=1 permits sh -c "$show" sh x 2>"$work/err")
check "runs without the pool when it fails" "none none x" "${out#* }"
check "and says so" "permits: running without the shared compile permits" "$(cat "$work/err")"

: >"$FAKE_LOG"
check "off in CI" "none none x" "$(CI=true permits sh -c "$show" sh x | cut -d' ' -f2-)"
check "off on request" "none none x" "$(FERROS_PERMITS=0 permits sh -c "$show" sh x | cut -d' ' -f2-)"
check "off on Linux" "none none x" "$(FAKE_OS=Linux permits sh -c "$show" sh x | cut -d' ' -f2-)"
check "no pool was asked for" "" "$(cat "$FAKE_LOG")"

status=0
permits 2>/dev/null || status=$?
check "no command is a usage error" 2 "$status"

if [ "$failures" -ne 0 ]; then
    echo "permits: $failures failure(s) in $cases case(s)" >&2
    exit 1
fi
echo "permits: $cases case(s) ok"
