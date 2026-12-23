#!/bin/sh
# Tests for scripts/test-affected.sh and scripts/test-affected-engine.sh. A copy of the scripts runs in a throwaway git
# repository with a stub `just` that logs its arguments, so nothing is built. The last
# cases check the script's area lists against this checkout's integration tests.
# Usage: just test-scripts
#        sh scripts/tests/test-affected.sh

# check takes its condition as eval text, expanded when it runs.
# shellcheck disable=SC2016,SC2034
set -eu
unset FERROS_TEST_AFFECTED_MAP FERROS_TEST_AFFECTED_MAX_DRIFT || true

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
cp "$script" "$real_root/scripts/test-affected-engine.sh" "$real_root/scripts/rust-lines.awk" \
    "$real_root/scripts/rust-uses.awk" "$repo/scripts/"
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

for path in crates/ferros-macos/ferros.entitlements crates/ferros-core/benches/micro/main.rs crates/ferros-tests/src/harness/mod.rs crates/ferros-tests/fixtures/hello.rs \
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

# ---- Engine changes: the recorded map ----

for path in core/src/session/mod.rs macos/src/new.rs controller/src/lib.rs sdk/src/lib.rs utils/src/lib.rs; do
    plan "crates/ferros-$path"
    check "no map: full suites for ferros-$path" \
        '[ "$unit" = all ] && [ "$integration" = all ] && case $out in *"just test-affected-map"*) ;; *) false ;; esac'
done

reset
engine=crates/ferros-core/src/engine.rs
cat >"$repo/$engine" <<'RUST'
//! Docs.
use std::fmt::Write;

use crate::a::Thing;

/// A limit.
const LIMIT: usize = 4;

#[derive(Debug)]
pub struct Engine
{
    thing: Thing,
}

pub trait Port
{
    fn open(&self);
    fn close(&self) {}
}

impl Engine
{
    pub fn step(&self) -> usize
    {
        // Comment.
        LIMIT
    }

    pub const fn width() -> usize
    {
        8
    }

    fn read(
        &self,
        at: usize,
    ) -> Thing
    {
        Thing::at(at)
    }

    fn idle(&self)
    {
        self.read(0);
    }
}

impl Port for Engine
{
    fn open(&self)
    {
        self.step();
    }
}

impl Drop for Engine
{
    fn drop(&mut self)
    {
        self.idle();
    }
}

#[cfg(test)]
mod tests
{
    #[test]
    fn steps()
    {
        assert_eq!(1, 1);
    }
}
RUST
mkdir -p "$repo/$native"
echo a >"$repo/$native/stepping.rs"
g add -A
g commit -qm engine
g branch -qf trunk HEAD
maps=$repo/.git/ferros/test-affected
mkdir -p "$maps"
map=$maps/$(g rev-parse HEAD).map
{
    echo "test-affected map 1"
    printf 'fn\t%s\t%s\t%s\n' "$engine" step native:stepping,native:tui::run_control,ferros-core \
        "$engine" width ferros-core "$engine" read native:values,ferros-tests::portable "$engine" idle "" \
        "$engine" open native:dap,ferros::bin/ferros "$engine" close "" "$engine" drop native:lifecycle
} >"$map"

# engine SED: the plan after that edit of the engine file.
engine() {
    reset
    sed "$1" "$repo/$engine" >"$work/edited.rs"
    cp "$work/edited.rs" "$repo/$engine"
    run --plan
}
full() { [ "$unit" = all ] && [ "$integration" = all ]; }
nothing() { [ "$rc" = 0 ] && [ "$unit" = none ] && [ "$integration" = none ]; }
native_only() { [ "$integration" = "(binary(native) & test(/^($1)::/))" ]; }
file_areas='dap|lifecycle|stepping|tui::run_control|values'

engine 's/        LIMIT/        LIMIT + 1/'
check "an edited function selects the areas that reach it" \
    '[ "$unit" = "binary_id(=ferros-core)" ] && native_only "stepping|tui::run_control"'
engine 's/        at: usize,/        at: u32,/'
check "a multi-line signature belongs to its function" \
    '[ "$unit" = none ] && [ "$integration" = "binary_id(=ferros-tests::portable) | (binary(native) & test(/^(values)::/))" ]'
engine 's/self.read(0)/self.read(1)/'
check "a function no test reaches selects nothing" nothing
engine 's/^\/\/! Docs/\/\/! More docs/'
check "a comment outside a function selects nothing" nothing
engine 's/assert_eq!(1, 1)/assert_eq!(2, 2)/'
check "a unit test runs its crate" '[ "$unit" = "binary_id(=ferros-core)" ] && [ "$integration" = none ]'

engine 's/usize = 4/usize = 5/'
check "an edited constant runs everything" full
engine 's/^    thing: Thing,/    thing: Box<Thing>,/'
check "an edited field runs everything" full
engine 's/^        8$/        9/'
check "an edited const fn runs everything" full
engine 's/^pub struct/#[repr(C)]\
pub struct/'
check "a new attribute on an old item runs everything" full
engine 's/^#\[derive(Debug)\]/#[derive(Clone)]/'
check "a trait an old type no longer derives runs everything" 'full && case $out in *"no longer derives Debug"*) ;; *) false ;; esac'
engine '/^#\[derive(Debug)\]/d'
check "a removed derive runs everything" full
engine 's/^#\[derive(Debug)\]/#[derive(Clone, Debug)]/'
check "a new derive selects nothing by itself" nothing
engine 's/^    fn open(&self)$/    fn close(\&self) {}\
\
    fn open(\&self)/'
check "a new override of a trait method runs everything" full
engine '/^impl Drop/,/^}/d'
check "a removed Drop impl runs everything" full
engine 's/^        LIMIT/    LIMIT\
  }/'
check "a file rustfmt would not write runs everything" full
engine 's/crate::a::Thing/crate::b::Thing/'
check "an import that changes a used name selects the whole file" \
    '[ "$unit" = "binary_id(=ferros-core) | binary_id(=ferros::bin/ferros)" ] && case $integration in *"^($file_areas)::"*) ;; *) false ;; esac'
engine 's/^use std::fmt::Write;/use std::fmt::{Read, Write};/'
check "an import nothing old uses selects nothing" nothing

engine 's/^    thing: Thing,/    thing: Thing,\
    count: usize,/'
check "a new field selects nothing by itself" nothing
engine 's/^const LIMIT/const OTHER: usize = 1;\
const LIMIT/'
check "a new constant selects nothing by itself" nothing
engine 's/^    fn idle(&self)$/    fn helper(\&self)\
    {\
    }\
\
    fn idle(\&self)/'
check "a new private function selects nothing by itself" nothing
engine 's/^    fn idle(&self)$/    pub fn helper(\&self)\
    {\
    }\
\
    fn idle(\&self)/'
check "a new public function selects the whole file" 'case $integration in *"$file_areas"*) ;; *) false ;; esac'
engine 's/^    fn open(&self);/    fn open(\&self);\
    fn flush(\&self) {}/; s/^impl Drop/impl Clone for Engine\
{\
    fn clone(\&self) -> Self\
    {\
        todo!()\
    }\
}\
\
impl Drop/'
check "a new trait method and a new trait impl select nothing by themselves" nothing

reset
rm "$repo/$engine"
run --plan
check "a removed engine file with a trait impl runs everything" full
reset
echo b >>"$repo/$native/stepping.rs"
g commit -qam "stepping edit"
g branch -qf trunk HEAD
engine 's/        Thing::at(at)/        Thing::new(at)/'
check "an area edited since the map was recorded is added" \
    'case $integration in *"^(stepping|values)::"*) ;; *) false ;; esac'

sed '/	step	/d' "$map" >"$work/smaller"
cp "$map" "$work/map"
cp "$work/smaller" "$map"
engine 's/        LIMIT/        LIMIT + 1/'
check "a function the map does not know runs everything" 'full && case $out in *"step is not in the map"*) ;; *) false ;; esac'
echo "test-affected map 2" >"$map"
run --plan
check "a map in another format runs everything" full
cp "$work/map" "$map"

# --missed: cargo is a stub that lists one selected test.
cat >"$work/bin/cargo" <<'STUB'
#!/bin/sh
echo '{"rust-suites":{"x":{"binary-id":"ferros-tests::native","testcases":{"stepping::one":{"filter-match":{"status":"matches"}},"dap::two":{"filter-match":{"status":"mismatch"}}}}}}'
STUB
chmod +x "$work/bin/cargo"
cat >"$work/failed.log" <<'LOG'
        FAIL [   0.157s] ( 580/1147) ferros-tests::native stepping::one
     TIMEOUT [ 150.001s] ( 581/1147) ferros-tests::native dap::two
        FAIL [   0.157s] (   1/9) ferros-lints::platform_boundary core
LOG
engine 's/        LIMIT/        LIMIT + 1/'
run --missed "$work/failed.log"
check "a failed test outside the plan is named" \
    '[ "$rc" = 0 ] && [ "$out" = "test-affected would have skipped this failing test: ferros-tests::native dap::two" ]'
: >"$work/empty.log"
run --missed "$work/empty.log"
check "a log without failures names nothing and runs nothing" '[ "$rc" = 0 ] && [ -z "$out$log" ]'
engine 's/usize = 4/usize = 5/'
run --missed "$work/failed.log"
check "a full plan misses nothing" '[ "$rc" = 0 ] && [ -z "$out" ]'
rm "$work/bin/cargo"

i=0
while [ $((i += 1)) -le 3 ]; do
    reset
    echo "// $i" >>"$repo/$engine"
    g commit -qam "drift $i"
    g branch -qf trunk HEAD
done
engine 's/        LIMIT/        LIMIT + 1/'
check "a map a few merges old is used" '[ "$unit" != all ]'
FERROS_TEST_AFFECTED_MAX_DRIFT=2
export FERROS_TEST_AFFECTED_MAX_DRIFT
run --plan
check "an outdated map runs everything" 'full && case $out in *"3 merges old"*) ;; *) false ;; esac'
unset FERROS_TEST_AFFECTED_MAX_DRIFT
mv "$map" "$maps/0123456789012345678901234567890123456789.map"
run --plan
check "a map of another history runs everything" full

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
all_areas="$engine_only_areas|$dap_areas|$rpc_areas"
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
done

if [ "$failures" -ne 0 ]; then
    echo "test-affected: $failures of $cases checks failed" >&2
    exit 1
fi
echo "test-affected: $cases checks passed"
