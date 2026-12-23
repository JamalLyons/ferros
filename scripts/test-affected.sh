#!/bin/sh
# Run only the tests that the changes since BASE can affect: committed, staged, unstaged and
# untracked paths, mapped to nextest filtersets by the table in `map_path`. A path the table
# does not list runs both full suites. This is the inner loop; `just check` stays full.
# Usage: just test-affected [BASE]
#        sh scripts/test-affected.sh [--plan] [BASE]
#
#   --plan  print the filtersets and run nothing
#   BASE    diff against the merge base with BASE (default: the newer of the merge bases
#           with `trunk` and `origin/trunk`)
#
# To add a row, prefer too many tests to too few: a missing area hides a failure until
# `just check`. scripts/tests/test-affected.sh checks the area lists against
# crates/ferros-tests/tests/native.

set -eu

# ---- Area lists: modules of crates/ferros-tests/tests/native, `|`-separated ----

# Areas that never start the `ferros` binary, so no change to the CLI reaches them.
engine_only_areas="async_futures|async_stepping|breakpoints|code_writes|debuginfo"
engine_only_areas="$engine_only_areas|disassemble|error_codes|exit_watcher|fixture_staging|fixtures"
engine_only_areas="$engine_only_areas|live_breakpoints|macos_crate|memory_reads|no_debug_info"
engine_only_areas="$engine_only_areas|non_local_exits|process_group|process_list|replay|sdk"
engine_only_areas="$engine_only_areas|signal_tracing|single_step|smoke|stdio_pty|symbols|symbols_index"
engine_only_areas="$engine_only_areas|threads_stops|types|universal_images|values_query"

# Areas that speak DAP to `ferros dap`.
dap_areas="dap|dap_async|dap_breakpoints|dap_inspect|dap_panics|dap_zed|dlopen_breakpoints|harness|lifecycle|threads_names"

# Areas that use `ferros rpc`, the interactive JSON-lines loop, or its error lines.
rpc_areas="backtrace|cargo_targets|cli|cli_json|cli_rpc|error_remedies|harness|lifecycle|mcp|setup|stop_at_main"
rpc_areas="$rpc_areas|values_maps|values_tree"

# Areas that list async tasks or walk async call chains.
async_areas="async_futures|async_stepping|async_tokio|async_tokio_unstable|cli|cli_rpc|dap_async|token_budget"

# ---- Filterset builders ----

# Each selection is empty (no tests), `all`, or a nextest filterset. `|` is nextest's union.
unit="" integration=""

add() { # add CURRENT NEW: print the union, without repeating a term
    case "$1" in
        all) echo all ;;
        "") echo "$2" ;;
        *)
            if [ "$2" = all ]; then
                echo all
            else
                case " | $1 | " in
                    *" | $2 | "*) echo "$1" ;;
                    *) echo "$1 | $2" ;;
                esac
            fi
            ;;
    esac
}
units() { unit=$(add "$unit" "$1"); }
integrations() { integration=$(add "$integration" "$1"); }
areas() { integrations "(binary(native) & test(/^($1)::/))"; }
cli_areas() { integrations "(binary(native) & not test(/^($engine_only_areas)::/))"; }
everything() { unit=all integration=all; }

# ---- The table: first match wins ----

map_path() {
    case "$1" in crates/*.rs) rust=1 ;; esac
    case "$1" in
        # Editor and agent files, release notes, CI: no Cargo test reads them.
        vendor/* | .agents/* | .claude/* | .cursor/* | .github/* | changelog.d/* | CHANGELOG.md) ;;
        # Shell scripts that no Cargo test runs; scripts/tests covers them.
        scripts/tests/* | scripts/test-affected.sh | scripts/score-pr.sh | scripts/changelog.sh | scripts/docs-drift.sh)
            shell=1
            ;;

        # Docs: link and structure lints, the generated pages, the error-code page.
        docs/* | website/* | AGENTS.md | CLAUDE.md | CONTRIBUTING.md | README.md | ROADMAP.md | \
            crates/*/AGENTS.md | crates/*/CLAUDE.md | crates/ferros-tests/README.md)
            units "package(=ferros-lints)"
            units "package(=ferros)"
            case "$1" in
                docs/guide/error-codes.md) integrations "(binary(portable) & test(/^error_code_page::/))" ;;
            esac
            ;;

        # The CLI crate, one row per front end. The REPL's commands also serve the TUI and RPC.
        crates/ferros/src/tui/*) units "package(=ferros)" && areas tui ;;
        crates/ferros/src/dap/*) units "package(=ferros)" && areas "$dap_areas" ;;
        crates/ferros/src/rpc/*) units "package(=ferros)" && areas "$rpc_areas" ;;
        crates/ferros/src/*) units "package(=ferros)" && cli_areas ;;
        crates/ferros/tests/*) units "package(=ferros)" ;;

        crates/ferros-mcp/src/*) units "package(=ferros-mcp)" && areas mcp ;;
        crates/ferros-lints/src/* | crates/ferros-lints/tests/*) units "package(=ferros-lints)" ;;
        crates/ferros-mir/src/*) units "package(=ferros-mir)" ;;
        crates/ferros-protocol/src/dap/*) units "rdeps(=ferros-protocol)" && areas "$dap_areas" ;;
        crates/ferros-protocol/src/*)
            units "rdeps(=ferros-protocol)"
            cli_areas
            areas error_codes
            integrations "binary(portable)"
            ;;

        # The engine: only the async runtime reader is narrow enough to scope.
        crates/ferros-core/src/async_rt/*)
            units "rdeps(=ferros-core)"
            areas "$async_areas"
            areas "tui::async_tasks"
            ;;

        # Integration tests: the edited area. A helper shared between areas runs its users.
        crates/ferros-tests/tests/native/main.rs) everything ;;
        crates/ferros-tests/tests/native/tui/mod.rs) areas tui ;;
        crates/ferros-tests/tests/native/tui/*.rs)
            area=${1#crates/ferros-tests/tests/native/tui/}
            native_area "tui::${area%.rs}"
            ;;
        crates/ferros-tests/tests/native/lifecycle/mod.rs) areas "lifecycle|cli_rpc|dap|dap_zed" ;;
        crates/ferros-tests/tests/native/*)
            area=${1#crates/ferros-tests/tests/native/}
            area=${area%%/*}
            native_area "${area%.rs}"
            ;;
        crates/ferros-tests/tests/portable/*) integrations "binary(portable)" ;;
        crates/ferros-tests/tests/exceptions.rs) integrations "binary(exceptions)" ;;
        crates/ferros-tests/tests/images.rs) integrations "binary(images)" ;;
        crates/ferros-tests/tests/replay_common/* | crates/ferros-tests/traces/*)
            integrations "binary(portable)"
            areas replay
            ;;
        crates/ferros-tests/golden/values/*) areas "values|values_.*" ;;
        crates/ferros-tests/golden/cli/* | crates/ferros-tests/golden/cli_json/* | \
            crates/ferros-tests/golden/dap/* | crates/ferros-tests/golden/token_budget/*)
            area=${1#crates/ferros-tests/golden/}
            areas "${area%%/*}"
            ;;

        # Everything else runs both suites: ferros-core/src/session and the rest of the
        # engine, ferros-macos, ferros-controller, ferros-sdk, ferros-utils, the harness and
        # fixtures, Cargo files, the JustFile, and any path nobody has mapped.
        *) everything ;;
    esac
}

# native_area NAME: that area, or everything when the name is not a plain module name.
native_area() {
    case "$1" in
        *[!a-z0-9_:]*) everything ;;
        *) areas "$1" ;;
    esac
}

# ---- Changed paths ----

plan_only=0 base=""
for arg; do
    case "$arg" in
        --plan) plan_only=1 ;;
        -*) echo "test-affected: unknown option $arg" >&2 && exit 2 ;;
        *) base=$arg ;;
    esac
done

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
cd "$script_dir/.."

if [ -n "$base" ]; then
    merge_base=$(git merge-base "$base" HEAD) || {
        echo "test-affected: no merge base between $base and HEAD" >&2
        exit 2
    }
else
    # A worktree's local `trunk` is often behind origin's, or the other way round.
    merge_base=""
    for ref in refs/heads/trunk refs/remotes/origin/trunk; do
        candidate=$(git merge-base "$ref" HEAD 2>/dev/null) || continue
        if [ -z "$merge_base" ] || git merge-base --is-ancestor "$merge_base" "$candidate"; then
            merge_base=$candidate
        fi
    done
    [ -n "$merge_base" ] || {
        echo "test-affected: no merge base with trunk or origin/trunk; pass a BASE" >&2
        exit 2
    }
fi

# --no-renames lists both the old and the new path of a moved file. The three listings are
# separate commands so that a failing one stops the script instead of shrinking the plan.
changed=$(git diff --name-only --no-renames "$merge_base" --)
staged=$(git diff --cached --name-only --no-renames "$merge_base" --)
untracked=$(git ls-files --others --exclude-standard)
paths=$(printf '%s\n' "$changed" "$staged" "$untracked" | sed '/^$/d' | LC_ALL=C sort -u)

shell=0 rust=0 full_path=""
while IFS= read -r path; do
    [ -n "$path" ] || continue
    map_path "$path"
    if [ "$unit" = all ] && [ "$integration" = all ]; then
        full_path=$path
        break
    fi
done <<PATHS
$paths
PATHS

# ---- Plan and run ----

count=$(printf '%s\n' "$paths" | sed '/^$/d' | wc -l | tr -d ' ')
echo "test-affected: $count changed path(s) since $(git rev-parse --short "$merge_base")"
[ -z "$full_path" ] || echo "full suites: $full_path"
echo "unit: ${unit:-none}"
echo "integration: ${integration:-none}"
[ "$shell" = 0 ] || echo "note: shell scripts changed; run \`just test-scripts\`"
# ferros-lints scans every crate's sources; it is a gate of its own, not part of this loop.
case "$rust$unit" in
    0* | 1all | *ferros-lints*) ;;
    *) echo "note: boundary and file-map lints are not included; \`just check-boundary\` runs them" ;;
esac
[ "$plan_only" = 0 ] || exit 0

case "$unit" in
    "") ;;
    all) just test ;;
    *) just test "$unit" ;;
esac
case "$integration" in
    "") ;;
    all) just test-integration ;;
    *) just test-integration "$integration" ;;
esac
