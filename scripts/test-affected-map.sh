#!/bin/sh
# Record which tests entered which regions of the code, for `just test-affected`.
# Usage: just test-affected-map [OUT]
#
# Builds the workspace a second time with `-C instrument-coverage` (in target/coverage-map, so
# the usual build is untouched), runs every test of `just test` and `just test-integration`
# with a coverage profile of its own, and has ferros-test-affected write, for each region, the
# tests that entered it to <git common dir>/ferros/test-affected/<commit>.regions, which every
# worktree of this repository reads (OUT names another file). Run it on trunk with nothing
# uncommitted under crates/: a map serves the branches that contain its commit. A choice reads
# the 3 closest maps, so recording a commit twice adds the paths a test takes only sometimes.
# On an M4 it takes about 3 minutes from nothing and 1.5 with an earlier build to reuse; maps
# older than the 5 newest are removed. `just warm-seed` runs it when the code has changed.
#
# Each test's profile folder is its nextest name with `/:` as `+=`; `%` would start an LLVM pattern.
# Profiles are written through a memory mapping (`%c`), so a process that a signal kills still
# leaves one; that needs the counters on their own pages, hence the link arguments. Fixtures are
# not instrumented: the tests check their machine code.
#
# Needs jq, and llvm-profdata and llvm-cov at least as new as rustc's LLVM: from this
# toolchain's `llvm-tools` component, or any installed toolchain that has it
# (`rustup component add llvm-tools`). The map's format is in
# crates/ferros-test-affected/src/map.rs.
set -eu

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$repo"
[ "$(uname -s)" = Darwin ] || { echo "test-affected-map: needs macOS, where the integration tests run" >&2 && exit 2; }
[ -z "$(git status --porcelain -- crates Cargo.toml Cargo.lock)" ] ||
    { echo "test-affected-map: commit or drop the changes under crates/ first; a map belongs to a commit" >&2 && exit 2; }
commit=$(git rev-parse HEAD)
maps=$(CDPATH='' cd -- "$(git rev-parse --git-common-dir)" && pwd -P)/ferros/test-affected
out=$maps/$commit.regions
[ ! -e "$out" ] || out=$maps/$commit.again.regions
out=${1:-$out}

# ---- LLVM tools ----

llvm=""
# The newest toolchain's last: a newer llvm-profdata reads older profiles, not the reverse.
for dir in "${RUSTUP_HOME:-$HOME/.rustup}"/toolchains/nightly*/lib/rustlib/*/bin "$(rustc --print sysroot)"/lib/rustlib/*/bin; do
    [ ! -x "$dir/llvm-cov" ] || llvm=$dir
done
[ -n "$llvm" ] || { echo "test-affected-map: no llvm-cov; run \`rustup component add llvm-tools\`" >&2 && exit 2; }

# ---- Instrumented build ----

work=$repo/target/coverage-map
raw=$work/raw
mkdir -p "$work"
rm -rf "$raw"
mkdir "$raw"

cat >"$work/rustc" <<'WRAPPER'
#!/bin/sh
rustc=$1 name="" previous=""
shift
for arg; do
    [ "$previous" != --crate-name ] || name=$arg
    previous=$arg
done
case "$name" in
    ferros_fixture* | ferros_test_affected | build_script_*) ;;
    ferros* | native | portable | exceptions | images | clean | entitlement_warning | find_logs | no_command | report | tui_needs_terminal)
        set -- "$@" -C instrument-coverage
        for section in cnts bits data; do
            set -- "$@" -C "link-arg=-Wl,-sectalign,__DATA,__llvm_prf_$section,0x4000"
        done
        ;;
esac
exec "$rustc" "$@"
WRAPPER
cat >"$work/runner" <<RUNNER
#!/bin/sh
LLVM_PROFILE_FILE=/dev/null
[ -z "\${NEXTEST_TEST_NAME:-}" ] ||
    LLVM_PROFILE_FILE="$raw/\$(printf '%s@%s' "\$NEXTEST_BINARY_ID" "\$NEXTEST_TEST_NAME" | tr '/:' '+=')/%c%p-%m.profraw"
export LLVM_PROFILE_FILE
exec "$repo/scripts/cargo-test-runner.sh" "\$@"
RUNNER
chmod +x "$work/rustc" "$work/runner"

unset FERROS_BIN FERROS_MCP_BIN || true
# Not named `target`: the TUI shortens source paths against the nearest folder of that name.
CARGO_TARGET_DIR=$work/build
RUSTC_WORKSPACE_WRAPPER=$work/rustc
CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER=$work/runner
LLVM_PROFILE_FILE=/dev/null
NEXTEST_PROFILE=quiet
export CARGO_TARGET_DIR RUSTC_WORKSPACE_WRAPPER CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER LLVM_PROFILE_FILE NEXTEST_PROFILE

echo "test-affected-map: building and testing $(git rev-parse --short HEAD) with coverage"
# `list SELECTION...`: `<binary id> <path>` of each test binary.
list() {
    cargo nextest list --cargo-quiet "$@" --list-type binaries-only --message-format json 2>/dev/null |
        jq -r '."rust-binaries"[] | "\(."binary-id")\t\(."binary-path")"'
}
# ferros-lints and ferros-test-affected reach no other crate's code.
just test 'not package(=ferros-lints) & not package(=ferros-test-affected)'
list --workspace --exclude ferros-tests --exclude ferros-fixtures --all-features >"$work/binaries"
# `just test-integration` builds ferros with other features over the same path.
cp "$CARGO_TARGET_DIR/debug/ferros" "$work/ferros-all-features"
just test-integration
list -p ferros-tests >>"$work/binaries"
# Programs that tests start; the tool refuses profiles of one that is not listed.
printf '*\t%s\n' "$work/ferros-all-features" "$CARGO_TARGET_DIR/debug/ferros-signed" "$CARGO_TARGET_DIR/debug/ferros-mcp" >>"$work/binaries"

# ---- Write the map ----

echo "test-affected-map: reading $(find "$raw" -mindepth 1 -maxdepth 1 | wc -l | tr -d ' ') profiles"
unset CARGO_TARGET_DIR RUSTC_WORKSPACE_WRAPPER CARGO_TARGET_AARCH64_APPLE_DARWIN_RUNNER LLVM_PROFILE_FILE
sh scripts/ferros-test-affected.sh record "$raw" "$llvm" "$work/binaries" "$out"
rm -rf "$raw"
if [ -z "${1:-}" ]; then
    find "$maps" -name '*.regions' -exec stat -f '%m %N' {} + | sort -rn | sed -n '6,$s/^[0-9]* //p' |
        while IFS= read -r old; do rm -f -- "$old"; done
fi
echo "wrote $out"
