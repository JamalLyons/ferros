#!/bin/sh
# Tests for scripts/test-affected.sh. A copy of the script runs in a throwaway git
# repository with a stub `just` that logs its arguments, so nothing is built. The last
# cases check the script's area lists against this checkout's integration tests.
# Usage: just test-scripts
#        sh scripts/tests/test-affected.sh

# check takes its condition as eval text, expanded when it runs.
# shellcheck disable=SC2016,SC2034
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
real_root=$(CDPATH='' cd -- "$script_dir/../.." && pwd)
script=$real_root/scripts/test-affected.sh
work=$(mktemp -d "${TMPDIR:-/tmp}/test-affected-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM
failures=0 cases=0

# A hook or a caller may export these; they would point git at the real repository.
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE || true
GIT_CONFIG_GLOBAL=/dev/null
GIT_CONFIG_NOSYSTEM=1
export GIT_CONFIG_GLOBAL GIT_CONFIG_NOSYSTEM

repo=$work/repo
mkdir -p "$work/bin" "$repo/scripts"
cat >"$work/bin/just" <<'STUB'
#!/bin/sh
printf '%s' "$1" >>"$JUST_LOG"
shift
for arg; do printf ' <%s>' "$arg" >>"$JUST_LOG"; done
echo >>"$JUST_LOG"
exit "${STUB_JUST_STATUS:-0}"
STUB
chmod +x "$work/bin/just"
JUST_LOG=$work/just.log
PATH="$work/bin:$PATH"
export JUST_LOG PATH

g() { git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false "$@"; }
g init -q -b trunk
cp "$script" "$repo/scripts/"
mkdir -p "$repo/crates/ferros/src/tui" "$repo/crates/ferros-core/src/session"
echo a >"$repo/crates/ferros/src/tui/mod.rs"
echo a >"$repo/crates/ferros-core/src/session/mod.rs"
g add -A
g commit -qm base
g checkout -qb work

# run ARGS...: sets $out (stdout and stderr), $rc, $unit, $integration and $log (just calls).
run() {
    : >"$JUST_LOG"
    rc=0
    out=$(sh "$repo/scripts/test-affected.sh" "$@" 2>&1) || rc=$?
    unit=$(printf '%s\n' "$out" | sed -n 's/^unit: //p')
    integration=$(printf '%s\n' "$out" | sed -n 's/^integration: //p')
    log=$(cat "$JUST_LOG")
}

# plan PATH...: the plan when only those paths are new or edited.
plan() {
    reset
    for path; do
        mkdir -p "$repo/$(dirname "$path")"
        echo edit >>"$repo/$path"
    done
    run --plan
}

reset() {
    g reset -q --hard trunk
    g clean -qfd
}

check() {
    cases=$((cases + 1))
    if eval "$2"; then
        :
    else
        failures=$((failures + 1))
        printf 'FAIL %s: %s\n--- output (rc=%s)\n%s\n--- just log\n%s\n---\n' "$1" "$2" "$rc" "$out" "$log" >&2
    fi
}

tui='(binary(native) & test(/^(tui)::/))'
native=crates/ferros-tests/tests/native

# ---- Mapping ----

plan crates/ferros/src/tui/driver.rs
check "TUI source runs the TUI area and the CLI's unit tests" \
    '[ "$rc" = 0 ] && [ "$unit" = "package(=ferros)" ] && [ "$integration" = "$tui" ]'

check "a scoped source change names the lints it leaves out" 'case $out in *"just check-boundary"*) ;; *) false ;; esac'

for path in crates/ferros-core/src/session/mod.rs crates/ferros-core/src/values/mod.rs crates/ferros-macos/src/lib.rs \
    crates/ferros-controller/src/lib.rs crates/ferros-tests/src/harness/mod.rs crates/ferros-tests/fixtures/hello.rs \
    crates/ferros-tests/build.rs crates/ferros/Cargo.toml Cargo.lock JustFile .config/nextest.toml \
    scripts/cargo-test-runner.sh tools/ferros-dev/run.sh "$native/main.rs" brand/new.path "crates/ferros-tests/src/é.rs"; do
    plan "$path"
    check "full suites for $path" '[ "$unit" = all ] && [ "$integration" = all ]'
done
plan crates/ferros/src/tui/mod.rs unmapped.txt
check "one unmapped path makes the plan full and is named" \
    '[ "$unit" = all ] && [ "$integration" = all ] && case $out in *"full suites: unmapped.txt"*) ;; *) false ;; esac'

plan crates/ferros/src/dap/mod.rs
check "DAP source" 'case $integration in *"^(dap|"*) [ "$unit" = "package(=ferros)" ] ;; *) false ;; esac'
plan crates/ferros/src/rpc/mod.rs
check "RPC source" 'case $integration in *"|cli_rpc|"*) [ "$unit" = "package(=ferros)" ] ;; *) false ;; esac'
plan crates/ferros/src/repl/mod.rs
check "REPL source excludes only engine areas" \
    'case $integration in "(binary(native) & not test(/^(async_futures|"*) [ "$unit" = "package(=ferros)" ] ;; *) false ;; esac'
plan crates/ferros-protocol/src/stop.rs
check "protocol source reaches its dependents and the portable tests" \
    '[ "$unit" = "rdeps(=ferros-protocol)" ] && case $integration in *"| binary(portable)") ;; *) false ;; esac'
plan crates/ferros-core/src/async_rt/mod.rs
check "async runtime source" \
    '[ "$unit" = "rdeps(=ferros-core)" ] && case $integration in *async_tokio*tui::async_tasks*) ;; *) false ;; esac'
plan crates/ferros-lints/tests/core_layers.rs
check "lints run no integration test" '[ "$unit" = "package(=ferros-lints)" ] && [ "$integration" = none ] && case $out in *check-boundary*) false ;; esac'

plan $native/stepping.rs
check "an edited area runs alone" \
    '[ "$unit" = none ] && [ "$integration" = "(binary(native) & test(/^(stepping)::/))" ]'
plan $native/single_step/helpers.rs
check "an area directory runs as one area" '[ "$integration" = "(binary(native) & test(/^(single_step)::/))" ]'
plan $native/tui/launcher.rs
check "a TUI area file runs its module" '[ "$integration" = "(binary(native) & test(/^(tui::launcher)::/))" ]'
plan $native/tui/mod.rs
check "the TUI helpers run every TUI area" '[ "$integration" = "$tui" ]'
plan $native/stepping.rs $native/smoke.rs crates/ferros/src/tui/mod.rs crates/ferros/src/tui/new.rs
check "selections are united without repeats" \
    '[ "$unit" = "package(=ferros)" ] && [ "$integration" = "(binary(native) & test(/^(smoke)::/)) | (binary(native) & test(/^(stepping)::/)) | $tui" ]'

plan docs/guide/error-codes.md
check "docs run the doc tests" \
    '[ "$unit" = "package(=ferros-lints) | package(=ferros)" ] && [ "$integration" = "(binary(portable) & test(/^error_code_page::/))" ]'
plan crates/ferros-core/CLAUDE.md
check "a crate's CLAUDE.md counts as a doc" \
    '[ "$unit" = "package(=ferros-lints) | package(=ferros)" ] && [ "$integration" = none ]'
plan changelog.d/1.added.md
check "a changelog fragment runs nothing" '[ "$rc" = 0 ] && [ "$unit" = none ] && [ "$integration" = none ]'
plan scripts/tests/new.sh
check "shell scripts point at test-scripts" \
    '[ "$unit" = none ] && case $out in *"just test-scripts"*) ;; *) false ;; esac'

# ---- Which paths count as changed ----

reset
run --plan
check "no changes, nothing to run" '[ "$rc" = 0 ] && [ "$unit" = none ] && [ "$integration" = none ]'
echo b >>"$repo/crates/ferros/src/tui/mod.rs"
g commit -qam "tui edit"
run --plan
check "a committed change counts" '[ "$integration" = "$tui" ]'
run --plan HEAD
check "BASE replaces the default" '[ "$integration" = none ]'
run --plan no-such-ref
check "an unknown BASE fails" '[ "$rc" = 2 ]'
run --unknown
check "an unknown option fails" '[ "$rc" = 2 ] && [ -z "$log" ]'
reset
echo b >>"$repo/crates/ferros/src/tui/mod.rs"
g add -A
g show HEAD:crates/ferros/src/tui/mod.rs >"$repo/crates/ferros/src/tui/mod.rs"
run --plan
check "a change only in the index counts" '[ "$integration" = "$tui" ]'
reset
g mv crates/ferros-core/src/session/mod.rs crates/ferros/src/tui/moved.rs
run --plan
check "a move counts its old path" '[ "$unit" = all ] && [ "$integration" = all ]'
reset
g update-ref refs/remotes/origin/trunk "$(echo b >>"$repo/crates/ferros-core/src/session/mod.rs" && g commit -qam upstream && g rev-parse HEAD)"
run --plan
check "the newer of trunk and origin/trunk is the base" '[ "$integration" = none ]'
g update-ref -d refs/remotes/origin/trunk

# ---- Running ----

reset
run
check "nothing selected, nothing run" '[ "$rc" = 0 ] && [ -z "$log" ]'
echo b >>"$repo/crates/ferros/src/tui/mod.rs"
run
check "filtersets reach just as one argument" '[ "$log" = "test <package(=ferros)>
test-integration <$tui>" ]'
STUB_JUST_STATUS=7
export STUB_JUST_STATUS
run
check "a failing run fails the command" '[ "$rc" = 7 ]'
unset STUB_JUST_STATUS
echo b >"$repo/unmapped"
run
check "a full plan passes no filter" '[ "$log" = "test
test-integration" ]'

# ---- The area lists match this checkout ----

lists=$(sed -n '/^[a-z_]*_areas=/p' "$script")
eval "$lists"
# shellcheck disable=SC2154 # the lists come from the eval above
all_areas="$engine_only_areas|$dap_areas|$rpc_areas|$async_areas"
real_native=$real_root/$native
rc=0 log=""
for area in $(printf '%s\n' "$all_areas" | tr '|' ' '); do
    out=$area
    check "listed area $area exists" '[ -f "$real_native/$area.rs" ] || [ -d "$real_native/$area" ]'
done

# sources AREA: its files.
sources() { find "$real_native/$1" "$real_native/$1.rs" -name '*.rs' 2>/dev/null || true; }
uses() { # uses AREA PATTERN
    # shellcheck disable=SC2046 # repository paths have no spaces
    grep -qE "$2" $(sources "$1") /dev/null
}
listed() { case "|$2|" in *"|$1|"*) ;; *) false ;; esac }
# shellcheck disable=SC2013 # one module name per line, no spaces
for area in $(sed -n 's/^mod \([a-z0-9_]*\);$/\1/p' "$real_native/main.rs"); do
    out=$area
    [ "$area" != tui ] || continue
    # The three ferros-tests modules that start `ferros`, whichever helper an area imports.
    if listed "$area" "$engine_only_areas"; then
        check "$area starts no ferros binary (else drop it from engine_only_areas)" \
            '! uses "$area" "transcript|dap_client|tui_screen|ferros_bin|FERROS_BIN"'
    fi
    if uses "$area" "DapClient"; then
        check "$area speaks DAP, so dap_areas lists it" 'listed "$area" "$dap_areas"'
    fi
    if uses "$area" "JsonSession|\"rpc\""; then
        check "$area uses the request loop, so rpc_areas lists it" 'listed "$area" "$rpc_areas"'
    fi
    if uses "$area" "async_tasks|async_backtrace|bt --async"; then
        check "$area inspects async tasks, so async_areas lists it" 'listed "$area" "$async_areas"'
    fi
done

if [ "$failures" -ne 0 ]; then
    echo "test-affected: $failures of $cases checks failed" >&2
    exit 1
fi
echo "test-affected: $cases checks passed"
