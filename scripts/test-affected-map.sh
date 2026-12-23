#!/bin/sh
# Record which tests reach which engine function, for `just test-affected`.
# Usage: just test-affected-map [OUT]
#
# Builds the workspace a second time with `-C instrument-coverage` (in target/coverage-map, so
# the usual build is untouched), runs every test of `just test` and `just test-integration`
# with a coverage profile of its own, and writes the areas that reached each function to
# <git common dir>/ferros/test-affected/<commit>.map, which every worktree of this repository
# reads (OUT names another file). Run it on trunk with nothing uncommitted: a map serves the
# branches that contain its commit. On an M4 it takes about 2.5 minutes from nothing and 1 with
# an earlier build to reuse; maps older than the 5 newest are removed.
#
# Each test's profile folder is its nextest name with `/:` as `+=`; `%` would start an LLVM pattern.
# Profiles are written through a memory mapping (`%c`), so a process that a signal kills still
# leaves one; that needs the counters on their own pages, hence the link arguments. Fixtures are
# not instrumented: the tests check their machine code.
#
# Needs jq, and llvm-profdata and llvm-cov at least as new as rustc's LLVM: from this
# toolchain's `llvm-tools` component, or any installed toolchain that has it
# (`rustup component add llvm-tools`).
#
# Map format, tab separated, after a first line `test-affected map 1`:
#   fn <path> <function> <area>,<area>...
# with one line for each function of the engine crates; the last field is empty when no test
# reached it. scripts/test-affected-engine.sh defines an area.
set -eu

repo=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$repo"
[ "$(uname -s)" = Darwin ] || { echo "test-affected-map: needs macOS, where the integration tests run" >&2 && exit 2; }
[ -z "$(git status --porcelain -- crates Cargo.toml Cargo.lock)" ] ||
    { echo "test-affected-map: commit or drop the changes under crates/ first; a map belongs to a commit" >&2 && exit 2; }
commit=$(git rev-parse HEAD)
maps=$(CDPATH='' cd -- "$(git rev-parse --git-common-dir)" && pwd -P)/ferros/test-affected
out=${1:-$maps/$commit.map}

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
rm -rf "$raw" "$work/areas"
mkdir "$raw" "$work/areas"

cat >"$work/rustc" <<'WRAPPER'
#!/bin/sh
rustc=$1 name="" previous=""
shift
for arg; do
    [ "$previous" != --crate-name ] || name=$arg
    previous=$arg
done
case "$name" in
    ferros_fixture* | build_script_*) ;;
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
# ferros-lints reads sources and reaches no engine code.
just test 'not package(=ferros-lints)'
# Before `just test-integration` builds ferros with other features over the same path.
{
    cargo nextest list --cargo-quiet --workspace --exclude ferros-tests --exclude ferros-fixtures --all-features \
        --list-type binaries-only --message-format json 2>/dev/null
} | jq -r '."rust-binaries"[] | "\(."binary-id")\t\(."binary-path")"' >"$work/listed"
just test-integration
cargo nextest list --cargo-quiet -p ferros-tests --list-type binaries-only --message-format json 2>/dev/null |
    jq -r '."rust-binaries"[] | "\(."binary-id")\t\(."binary-path")"' >>"$work/listed"
cut -f 2 "$work/listed" >"$work/binaries"
printf '%s\n' "$CARGO_TARGET_DIR/debug/ferros-signed" "$CARGO_TARGET_DIR/debug/ferros-mcp" >>"$work/binaries"

# ---- Profiles to functions ----

echo "test-affected-map: reading $(find "$raw" -mindepth 1 -maxdepth 1 | wc -l | tr -d ' ') profiles"
# One test per call: `<area>\t<mangled name>` for each function it ran. A crate's hash in a
# mangled name (`Cs<hash>_`) differs between builds of the same source, so it is dropped.
cat >"$work/functions" <<'FUNCTIONS'
#!/bin/sh
set -eu
dir=$1 llvm=$2 areas=$3
id=$(printf '%s' "${dir##*/}" | tr '+=' '/:')
binary=${id%%@*} test=${id#*@}
area=$binary
if [ "$binary" = ferros-tests::native ]; then
    area=native:${test%%::*}
    case "$test" in tui::*::*) area=${test#tui::} && area=native:tui::${area%%::*} ;; esac
fi
"$llvm/llvm-profdata" merge -sparse "$dir"/*.profraw -o "$dir/merged"
"$llvm/llvm-profdata" show --all-functions --counts "$dir/merged" | awk -v area="$area" '
    /^  [^ ].*:$/ { name = substr($0, 3, length($0) - 3); next }
    name != "" && /(Function count|Block counts): .*[1-9]/ {
        sub(/^.*[:;]/, "", name)
        gsub(/Cs[0-9A-Za-z]+_/, "C_", name)
        print area "\t" name
        name = ""
    }
' >"$areas/$(printf '%s' "${dir##*/}" | cksum | tr ' ' '-')"
FUNCTIONS
cat >"$work/spans" <<'SPANS'
#!/bin/sh
# Writes `<mangled name>\t<path>\t<first line>` for each function a binary was built from.
set -eu
if ! "$1/llvm-cov" export "$2" -instr-profile "$3" --skip-expansions >"$5.json" 2>"$5.err"; then
    # A test binary with no instrumented code (a CLI test that only starts ferros).
    grep -q 'no coverage data found' "$5.err" && rm "$5.json" "$5.err" && exit 0
    cat "$5.err" >&2
    exit 1
fi
jq -r --arg repo "$4/" '
    .data[0].functions[] | .name as $name | .filenames as $files | .regions | group_by(.[5])[]
    | $files[.[0][5]] as $file | select($file | startswith($repo))
    | [$name, ($file | ltrimstr($repo)), (map(.[0]) | min)] | @tsv' "$5.json" |
    awk -F '\t' -v OFS='\t' '{ sub(/^.*[:;]/, "", $1); gsub(/Cs[0-9A-Za-z]+_/, "C_", $1); print }' >"$5.spans"
rm "$5.json" "$5.err"
SPANS
chmod +x "$work/functions" "$work/spans"
find "$raw" -mindepth 1 -maxdepth 1 -type d -print0 |
    xargs -0 -P 8 -I '{}' "$work/functions" '{}' "$llvm" "$work/areas"
find "$raw" -name merged >"$work/merged.txt"
"$llvm/llvm-profdata" merge -sparse -f "$work/merged.txt" -o "$work/all"
sort -u "$work/binaries" | tr '\n' '\0' |
    xargs -0 -P 4 -I '{}' sh -c '"$1" "$2" "$3" "$4" "$5" "$6/$(basename "$3")"' _ \
        "$work/spans" "$llvm" '{}' "$work/all" "$repo" "$work/areas"

# ---- Write the map ----

{
    git ls-files 'crates/ferros-core/src/*.rs' 'crates/ferros-macos/src/*.rs' 'crates/ferros-controller/src/*.rs' \
        'crates/ferros-sdk/src/*.rs' 'crates/ferros-utils/src/*.rs' | while IFS= read -r path; do
        awk -f scripts/rust-lines.awk "$path" | awk -v OFS='\t' -v path="$path" '{ print "line", path, NR, $0 }'
    done
    cat "$work/areas"/*.spans | sort -u | sed 's/^/span	/'
    find "$work/areas" -type f ! -name '*.spans' -exec cat {} + | sort -u | sed 's/^/ran	/'
} | awk -F '\t' -v OFS='\t' '
    # line <path> <number> <class> <function>
    $1 == "line" { if ($4 ~ /^[FMRVC]$/) { at[$2, $3] = $5; known[$2 OFS $5] = "" } next }
    # span <mangled> <path> <line>
    $1 == "span" { if (($3, $4) in at) { n = ++spans[$2]; place[$2, n] = $3 OFS at[$3, $4] } next }
    # ran <area> <mangled>
    {
        for (i = 1; i <= spans[$3]; i++) {
            fn = place[$3, i]
            if (!((fn, $2) in done)) {
                done[fn, $2] = 1
                known[fn] = known[fn] (known[fn] == "" ? "" : ",") $2
            }
        }
    }
    END { for (fn in known) print "fn", fn, known[fn] }
' | LC_ALL=C sort >"$work/map"

reached=$(awk -F '\t' '$4 != "" { n++ } END { print n + 0 }' "$work/map")
total=$(wc -l <"$work/map" | tr -d ' ')
unknown=$(cut -f 4 "$work/map" | tr ',' '\n' | sort -u | grep -v '^native:' | sed '/^$/d' |
    awk -F '\t' 'FILENAME == ARGV[1] { listed[$1] = 1; next } !($1 in listed)' "$work/listed" -)
[ -z "$unknown" ] || { echo "test-affected-map: not a test binary: $unknown" >&2 && exit 1; }
# A broken recording would make test-affected skip tests, so refuse one that saw too little.
[ "$((reached * 100))" -ge "$((total * 80))" ] ||
    { echo "test-affected-map: tests reached only $reached of $total functions; not writing a map" >&2 && exit 1; }
mkdir -p "$(dirname -- "$out")"
{ echo "test-affected map 1" && cat "$work/map"; } >"$out.$$"
mv -f "$out.$$" "$out"
rm -rf "$raw" "$work/areas"
if [ -z "${1:-}" ]; then
    find "$maps" -name '*.map' -exec stat -f '%m %N' {} + | sort -rn | sed -n '6,$s/^[0-9]* //p' |
        while IFS= read -r old; do rm -f -- "$old"; done
fi
echo "test-affected-map: $reached of $total engine functions reached by a test"
echo "wrote $out"
