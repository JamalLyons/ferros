#!/bin/sh
# Watches unreleased Rust toolchains for changes in how Ferros prints values, about six weeks
# before they reach a stable release (#1387). `.github/workflows/values-watch.yml` runs it
# every night; both commands also work locally.
#
# Usage: scripts/values-watch.sh run DIR TOOLCHAIN...
#            Runs `just test-values` with the pinned toolchain, then with each TOOLCHAIN, and
#            writes DIR/report.md, and DIR/status: `changed` or `same`, with ` partial` after it
#            when a toolchain could not be tested. A test that also fails with the
#            pinned toolchain is left out: the toolchain did not break it. Exits 1 when a
#            toolchain could not be tested (such as one that does not install, or a fixture that
#            does not build).
#        scripts/values-watch.sh issue DIR
#            Writes the report to the open issue labelled `values-watch`. With none open, opens
#            one when the status is `changed`. A partial report never replaces an open issue's
#            text, which may list what the untested toolchain broke. Never closes an issue.
#            Needs `gh` with permission to write issues.
#
# RUN_URL, when set, is linked from the report.

# The report is Markdown: its backticks are text.
# shellcheck disable=SC2016,SC2129
set -eu

label=values-watch
title='Printed values change with an upcoming Rust release'
usage() {
    echo "usage: scripts/values-watch.sh run DIR TOOLCHAIN... | issue DIR" >&2
    exit 2
}

# Names of the tests that failed every attempt, from nextest's JUnit report: <failure>, or
# <error> for one that leaked a process. A test that passed on a retry has <flakyFailure>.
failed_tests() {
    awk '
        /<testcase / { name = $0; sub(/.*<testcase name="/, "", name); sub(/".*/, "", name) }
        /<(failure|error)[ >]/ { print name }
    ' "$1" | sort -u
}

# test_values TOOLCHAIN: writes DIR/TOOLCHAIN.failed. Returns 1 when the tests did not run.
test_values() {
    junit=${CARGO_TARGET_DIR:-target}/nextest/ci/junit.xml
    rm -f "$junit"
    status=0
    NEXTEST_PROFILE=ci NEXTEST_RETRIES=2 just test-values "$1" || status=$?
    # Nextest exits 100 when tests ran and some failed. The recipe exits 86 when a process
    # outlived the tests, whatever nextest found; that is a result only if a test failed.
    case $status in
        0 | 100) ;;
        86) [ -f "$junit" ] && [ -n "$(failed_tests "$junit")" ] || {
            echo "values-watch: just test-values $1 leaked a process, and no test failed" >&2
            return 1
        } ;;
        *)
            echo "values-watch: just test-values $1 exited $status" >&2
            return 1
            ;;
    esac
    [ -f "$junit" ] || {
        echo "values-watch: just test-values $1 wrote no $junit" >&2
        return 1
    }
    failed_tests "$junit" >"$dir/$1.failed"
}

run() {
    mkdir -p "$dir"
    rm -f "$dir/report.md" "$dir/status"
    test_values pinned || exit 1
    changed='' untested=''
    {
        echo "Whether Ferros still prints standard library values from programs built with Rust"
        echo "toolchains that are not stable yet. Fix a change listed here before that release."
    } >"$dir/report.md"
    for toolchain; do
        printf '\n## %s\n\n' "$toolchain" >>"$dir/report.md"
        if ! test_values "$toolchain"; then
            untested="$untested $toolchain"
            echo "Not tested: \`just test-values $toolchain\` did not finish. See the run's log." >>"$dir/report.md"
            continue
        fi
        release=$("$(rustup which --toolchain "$toolchain" rustc)" -V)
        printf '`%s`: ' "$release" >>"$dir/report.md"
        comm -13 "$dir/pinned.failed" "$dir/$toolchain.failed" >"$dir/$toolchain.new"
        if [ -s "$dir/$toolchain.new" ]; then
            changed="$changed $toolchain"
            printf 'these tests fail, and pass with the pinned toolchain.\n\n' >>"$dir/report.md"
            sed 's/.*/- `&`/' "$dir/$toolchain.new" >>"$dir/report.md"
            printf '\nReproduce: `just test-values %s`\n' "$toolchain" >>"$dir/report.md"
        else
            echo 'no change.' >>"$dir/report.md"
        fi
    done
    {
        printf '\n---\n'
        [ -z "${RUN_URL:-}" ] || printf '[Latest run](%s). ' "$RUN_URL"
        echo "\`scripts/values-watch.sh\` rewrites this text every night: put notes in comments, and"
        echo "close the issue when every toolchain shows no change."
    } >>"$dir/report.md"
    [ -n "$changed" ] && status=changed || status=same
    echo "$status${untested:+ partial}" >"$dir/status"
    cat "$dir/report.md"
    [ -z "$untested" ]
}

issue() {
    status=$(cat "$dir/status")
    number=$(gh issue list --label "$label" --state open --limit 1 --json number --jq '.[].number')
    if [ -n "$number" ] && [ "${status#* }" = partial ]; then
        echo "values-watch: a toolchain was not tested; leaving #$number as it is"
    elif [ -n "$number" ]; then
        gh issue edit "$number" --body-file "$dir/report.md"
    elif [ "${status%% *}" = changed ]; then
        gh label create "$label" --force --color d93f0b \
            --description "Opened by the nightly check of upcoming Rust toolchains"
        gh issue create --title "$title" --label "$label" --label bug --body-file "$dir/report.md"
    else
        echo "values-watch: no change, and no open issue"
    fi
}

[ "$#" -ge 2 ] || usage
command=$1 dir=$2
shift 2
case $command in
    run)
        [ "$#" -ge 1 ] || usage
        run "$@"
        ;;
    issue)
        [ "$#" -eq 0 ] || usage
        issue
        ;;
    *) usage ;;
esac
