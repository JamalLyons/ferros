#!/bin/sh
# Tests for scripts/values-watch.sh with stub `just`, `rustup` and `gh`: no toolchain, no
# network, any OS.
# Usage: just test-scripts
#        sh scripts/tests/values-watch.sh

# check takes its condition as eval text, expanded when it runs.
# shellcheck disable=SC2016,SC2034
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
watch="$script_dir/../values-watch.sh"
work=$(mktemp -d "${TMPDIR:-/tmp}/values-watch-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
failures=0 cases=0
mkdir "$work/bin" "$work/tests"

# `just test-values TC`: tests/TC lists the tests that fail, a line `~name` one that passes on
# a retry, `!name` one that leaks a process, and a line `exit N` a run that never got to the tests.
cat >"$work/bin/just" <<'STUB'
#!/bin/sh
[ "$1" = test-values ] && [ "$NEXTEST_PROFILE" = ci ] || exit 64
list=$WORK/tests/$2
if grep -q '^exit ' "$list"; then exit "$(sed -n 's/^exit //p' "$list")"; fi
mkdir -p "$CARGO_TARGET_DIR/nextest/ci"
{
    echo '<testsuite name="ferros-tests::native">'
    echo '    <testcase name="values::passes" classname="ferros-tests::native" time="0.1">'
    echo '    </testcase>'
    while read -r name; do
        case $name in '~'*) tag=flakyFailure name=${name#'~'} ;; '!'*) tag=error name=${name#'!'} ;; *) tag=failure ;; esac
        echo "    <testcase name=\"$name\" classname=\"ferros-tests::native\" time=\"0.1\">"
        echo "        <$tag type=\"test failure\">panicked &lt;failure&gt;</$tag>"
        echo '    </testcase>'
    done <"$list"
    echo '</testsuite>'
} >"$CARGO_TARGET_DIR/nextest/ci/junit.xml"
# The recipe's leak watcher replaces nextest's status.
! grep -q '^!' "$list" || exit 86
! grep -qv '^~' "$list" || exit 100
STUB
printf '#!/bin/sh\necho "$WORK/bin/rustc-$3"\n' >"$work/bin/rustup"
for toolchain in beta nightly; do
    printf '#!/bin/sh\necho "rustc 1.0.0-%s"\n' "$toolchain" >"$work/bin/rustc-$toolchain"
done
# Logs each call; `gh issue list` prints the open issue's number from $WORK/open.
cat >"$work/bin/gh" <<'STUB'
#!/bin/sh
echo "$*" >>"$WORK/gh.log"
if [ "$1 $2" = 'issue list' ]; then cat "$WORK/open"; fi
STUB
chmod +x "$work/bin"/*
PATH="$work/bin:$PATH" WORK=$work CARGO_TARGET_DIR=$work/target RUN_URL=https://example.test/run
export PATH WORK CARGO_TARGET_DIR RUN_URL
dir=$work/out

# scenario PINNED BETA NIGHTLY OPEN_ISSUE: the `just` lists and open issue, then both commands.
scenario() {
    printf %s "$1" >"$work/tests/pinned"
    printf %s "$2" >"$work/tests/beta"
    printf %s "$3" >"$work/tests/nightly"
    printf %s "$4" >"$work/open"
    : >"$work/gh.log"
    rm -rf "$dir"
    code=0
    sh "$watch" run "$dir" beta nightly >"$work/log" 2>&1 || code=$?
    [ ! -f "$dir/status" ] || sh "$watch" issue "$dir" >>"$work/log" 2>&1
}

check() {
    cases=$((cases + 1))
    if ! eval "$2"; then
        failures=$((failures + 1))
        echo "FAIL: $1" >&2
        sed 's/^/    /' "$work/log" "$work/gh.log" >&2
    fi
}
nl='
'

scenario '' '' '' ''
check 'no change is a success' '[ $code = 0 ] && [ "$(cat "$dir/status")" = same ]'
check 'no change opens no issue' '! grep -q "issue create" "$work/gh.log"'

scenario "a::old$nl" "a::old${nl}b::new$nl~c::flaky$nl" "a::old$nl" ''
check 'a change is reported, not a failed run' '[ $code = 0 ] && [ "$(cat "$dir/status")" = changed ]'
check 'the report names the new failure and the release' \
    'grep -qF -- "- \`b::new\`" "$dir/report.md" && grep -qF "rustc 1.0.0-beta" "$dir/report.md"'
check 'a test the pinned toolchain fails too is left out' '! grep -q a::old "$dir/report.md"'
check 'a test that passed on a retry is left out' '! grep -q c::flaky "$dir/report.md"'
check 'an unchanged toolchain says so' 'grep -q "rustc 1.0.0-nightly.*no change" "$dir/report.md"'
check 'the report links the run' 'grep -qF "$RUN_URL" "$dir/report.md"'
check 'a change opens one labelled issue' \
    '[ "$(grep -c "issue create.*--label values-watch" "$work/gh.log")" = 1 ]'

scenario '' "b::new$nl" '' 7
check 'a change updates the open issue' 'grep -q "^issue edit 7 " "$work/gh.log"'
check 'a change opens no second issue' '! grep -q "issue create" "$work/gh.log"'

scenario '' "!d::leaks$nl" '' ''
check 'a test that starts to leak is a change' \
    '[ $code = 0 ] && grep -qF -- "- \`d::leaks\`" "$dir/report.md" && grep -q "issue create" "$work/gh.log"'

scenario '' '' '' 7
check 'an open issue learns that nothing differs any more' 'grep -q "^issue edit 7 " "$work/gh.log"'

scenario '' 'exit 1' '' 7
check 'a toolchain that did not run fails the job' '[ $code = 1 ]'
check 'and leaves the open issue alone' '! grep -q "issue edit" "$work/gh.log"'

scenario '' 'exit 1' "b::new$nl" ''
check 'the other toolchain is still reported' \
    '[ $code = 1 ] && grep -q "issue create" "$work/gh.log" && grep -q "Not tested" "$dir/report.md"'

scenario '' 'exit 1' "b::new$nl" 7
check 'a partial report does not replace the open issue' '! grep -q "issue edit\|issue create" "$work/gh.log"'

scenario 'exit 1' "b::new$nl" '' ''
check 'without the pinned run there is no report' '[ $code = 1 ] && [ ! -f "$dir/status" ]'

if [ "$failures" -gt 0 ]; then
    echo "values-watch: $failures of $cases checks failed" >&2
    exit 1
fi
echo "values-watch: $cases checks passed"
