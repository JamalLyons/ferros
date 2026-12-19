#!/bin/sh
# Tests for scripts/docs-drift.sh. Each case scans a throwaway tree (DOCS_DRIFT_ROOT)
# and replaces `gh` with a stub that logs its arguments, so it needs no network and
# no GitHub login.
# Usage: just test-scripts
#        sh scripts/tests/docs-drift.sh

# check takes its condition as eval text, expanded when it runs.
# shellcheck disable=SC2016
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
drift="$script_dir/../docs-drift.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/docs-drift-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
failures=0 cases=0

# gh stub: `auth status` follows $GH_AUTH (ok by default), `repo view` names a
# repository, `issue view N` prints one row, and every call is logged.
mkdir -p "$work/bin"
cat >"$work/bin/gh" <<'EOF'
#!/bin/sh
printf '%s\n' "$*" >>"$GH_LOG"
case "$1 $2" in
  "auth status") [ "${GH_AUTH:-ok}" = ok ] ;;
  "repo view") echo owner/repo ;;
  "issue view") printf '%s\tOPEN\t-\t-\tissue %s\n' "$3" "$3" ;;
  *) exit 1 ;;
esac
EOF
chmod +x "$work/bin/gh"
GH_LOG=$work/gh.log
PATH="$work/bin:$PATH"
DOCS_DRIFT_ROOT=$work/repo
export PATH GH_LOG DOCS_DRIFT_ROOT
unset DOCS_DRIFT_WATCH GH_AUTH || true

r=$DOCS_DRIFT_ROOT
mkdir -p "$r/docs/guide" "$r/docs/reviews" "$r/crates/ferros/src"
printf '[workspace]\nmembers = ["crates/ferros"]\n' >"$r/Cargo.toml"
printf '# Readme\nSee #2101 and https://github.com/o/r/issues/2102.\n' >"$r/README.md"
printf -- '---\ntitle: Guide\n---\nTracked in #3101, see issues/3102.\nRun with sudo to attach.\nThe hybrid MIR engine is Phase 1.5.\n' >"$r/docs/guide/tui.mdx"
printf 'Old review cites #4101.\n' >"$r/docs/reviews/old.md"
printf 'fn main() {} // #5101\n' >"$r/crates/ferros/src/main.rs"

# run: sets $out (stdout and stderr) and $rc, with a fresh gh log.
run() {
    : >"$GH_LOG"
    rc=0
    out=$(sh "$drift" 2>&1) || rc=$?
}

check() {
    cases=$((cases + 1))
    if eval "$2"; then
        :
    else
        failures=$((failures + 1))
        printf 'FAIL %s: %s\n--- output (rc=%s)\n%s\n--- gh log\n%s\n---\n' "$1" "$2" "$rc" "$out" "$(cat "$GH_LOG")" >&2
    fi
}

has() { case $out in *"$1"*) true ;; *) false ;; esac }
# section NAME: the lines after the "== NAME ==" heading, up to the next blank line.
section() { printf '%s\n' "$out" | awk -v h="== $1 ==" '$0 == h { on = 1; next } on && $0 == "" { exit } on'; }
asked() { grep -q -x "issue view $1 .*" "$GH_LOG"; }

run
check "exits 0" '[ "$rc" = 0 ]'
check "lists mdx guidance files" 'section "current guidance files" | grep -q -x "docs/guide/tui.mdx	current"'
check "marks reviews historical" 'section "current guidance files" | grep -q -x "docs/reviews/old.md	historical-or-note"'
check "cites issues in mdx" 'section "issue numbers cited by current docs" | grep -q "3101 3102"'
check "cites issues in md" 'section "issue numbers cited by current docs" | grep -q "2101 2102"'
check "skips historical reviews" '! section "issue numbers cited by current docs" | grep -q 4101'
check "skips Rust comments" '! section "issue numbers cited by current docs" | grep -q 5101'
check "flags sudo in mdx" 'section "stale-pattern hits" | grep -q "docs/guide/tui.mdx:5:Run with sudo"'
check "drops Phase 1 patterns" '! section "stale-pattern hits" | grep -q "hybrid MIR"'
check "checks cited issues with gh" 'asked 2101 && asked 3102'
check "no hardcoded watch list" '! asked 26 && ! asked 210'

DOCS_DRIFT_WATCH="7001 7002" run
check "DOCS_DRIFT_WATCH adds issues" '[ "$rc" = 0 ] && asked 7001 && asked 7002'

GH_AUTH=no run
check "unauthenticated gh is evidence, not failure" '[ "$rc" = 0 ] && has "gh: not authenticated" && ! grep -q "^issue view" "$GH_LOG"'

if [ "$failures" -ne 0 ]; then
    echo "docs-drift tests: $failures of $cases failed" >&2
    exit 1
fi
echo "docs-drift tests: $cases passed"
