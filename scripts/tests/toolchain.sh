#!/bin/sh
# Tests for scripts/toolchain.sh and the justfile lines that export its choice (#1511): with a
# fake Homebrew `cargo` and `rustc` first in PATH, recipes must run the toolchain
# rust-toolchain.toml pins, and so must the programs they start. Stub `rustup` answers
# `rustup which` from a fake toolchains folder. The `just` cases run only where `just` is
# installed (not on CI's build-linux job); the script cases run everywhere.
# Usage: just test-scripts
#        sh scripts/tests/toolchain.sh

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/ferros-toolchain-test.XXXXXX")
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
mkdir -p "$repo/scripts" "$work/brew" "$work/rustup" "$work/tools" "$work/toolchains"
cp -- "$script_dir/../toolchain.sh" "$script_dir/../permits.sh" "$repo/scripts/"
cp -- "$script_dir/../../JustFile" "$repo/"
cat >"$repo/rust-toolchain.toml" <<'EOF'
[toolchain]
channel = "1.100.0"
components = ["clippy"]
EOF

# A cargo that says who it is, which RUSTUP_TOOLCHAIN it got and which rustc it starts by name.
stub() { # stub DIR NAME
    mkdir -p "$1"
    # shellcheck disable=SC2016 # expanded by the stub
    printf '#!/bin/sh\n[ "${1:-}" != --version ] || { echo "cargo %s"; exit 0; }\necho "cargo=%s toolchain=${RUSTUP_TOOLCHAIN:-} rustc=$(rustc)"\n' "$2" "$2" >"$1/cargo"
    printf '#!/bin/sh\necho %s\n' "$2" >"$1/rustc"
    chmod +x "$1/cargo" "$1/rustc"
}
stub "$work/brew" brew
stub "$work/toolchains/1.100.0/bin" 1.100.0
stub "$work/toolchains/nightly/bin" nightly
cat >"$work/rustup/rustup" <<'EOF'
#!/bin/sh
echo "$*" >>"$FAKE_RUSTUP_LOG"
if [ "$1 $2" = "which --toolchain" ] && [ -x "$FAKE_TOOLCHAINS/$3/bin/$4" ]; then
    echo "$FAKE_TOOLCHAINS/$3/bin/$4"
    exit 0
fi
echo "error: toolchain '$3' is not installed" >&2
exit 1
EOF
chmod +x "$work/rustup/rustup"
# The system tools the scripts use, without whatever else shares their folder (a real rustup).
for tool in sh env sed dirname cat uname mkdir; do
    ln -s "$(command -v "$tool")" "$work/tools/$tool"
done
has_just=0
if just=$(command -v just 2>/dev/null); then
    ln -s "$just" "$work/tools/just"
    has_just=1
fi
FAKE_TOOLCHAINS="$work/toolchains"
FAKE_RUSTUP_LOG="$work/rustup.log"
export FAKE_TOOLCHAINS FAKE_RUSTUP_LOG
unset CI FERROS_TOOLCHAIN FERROS_TOOLCHAIN_NOTED RUSTUP_TOOLCHAIN
: >"$FAKE_RUSTUP_LOG"
with_rustup="$work/brew:$work/rustup:$work/tools"
no_rustup="$work/brew:$work/tools"

# run PATH [VAR=VALUE...]: `just build`'s cargo line, or the script's choice without just;
# stderr goes to $work/err.
run() {
    path=$1
    shift
    if [ "$has_just" = 1 ]; then
        (cd "$repo" && env PATH="$path" FERROS_PERMITS=0 "$@" just build 2>"$work/err") | sed -n 's/^cargo=/cargo=/p'
    else
        chosen=$(env PATH="$path" "$@" sh "$repo/scripts/toolchain.sh" path 2>"$work/err")
        name=$(env PATH="$path" "$@" sh "$repo/scripts/toolchain.sh" name)
        env PATH="$chosen" RUSTUP_TOOLCHAIN="$name" cargo build
    fi
}
notice() { sed -n 's/^toolchain: //p' "$work/err"; }

check "the pinned toolchain runs, and its rustc for what cargo starts" \
    "cargo=1.100.0 toolchain=1.100.0 rustc=1.100.0" "$(run "$with_rustup")"
check "no line for the pinned toolchain" "" "$(notice)"

out=$(run "$with_rustup" FERROS_TOOLCHAIN=nightly)
check "FERROS_TOOLCHAIN picks another" "cargo=nightly toolchain=nightly rustc=nightly" "$out"
check "and says so" \
    "FERROS_TOOLCHAIN=nightly: using $work/toolchains/nightly/bin/cargo, not the pinned Rust 1.100.0" "$(notice)"

check "without rustup the cargo in PATH runs" "cargo=brew toolchain= rustc=brew" "$(run "$no_rustup")"
check "and says so" \
    "no rustup, so not the pinned Rust 1.100.0; using $work/brew/cargo (cargo brew) from PATH" "$(notice)"

mv "$work/toolchains/1.100.0" "$work/away"
check "a missing pinned toolchain leaves the cargo in PATH" "cargo=brew toolchain= rustc=brew" "$(run "$with_rustup")"
check "and says so" \
    "the pinned Rust 1.100.0 is not installed (just install-rust); using $work/brew/cargo (cargo brew) from PATH" \
    "$(notice)"
run "$with_rustup" FERROS_TOOLCHAIN=beta >/dev/null
check "a missing FERROS_TOOLCHAIN says so" \
    "FERROS_TOOLCHAIN=beta is not installed (rustup toolchain install beta); using $work/brew/cargo (cargo brew) from PATH" \
    "$(notice)"
mv "$work/away" "$work/toolchains/1.100.0"

: >"$FAKE_RUSTUP_LOG"
check "CI changes nothing" "cargo=brew toolchain= rustc=brew" "$(run "$with_rustup" CI=true)"
check "and says nothing" "" "$(notice)"
check "CI keeps its RUSTUP_TOOLCHAIN" "cargo=brew toolchain=stable rustc=brew" \
    "$(run "$with_rustup" CI=true RUSTUP_TOOLCHAIN=stable)"
check "CI asks rustup nothing" "" "$(cat "$FAKE_RUSTUP_LOG")"

run "$with_rustup" >/dev/null
run "$with_rustup" FERROS_TOOLCHAIN=missing >/dev/null
check "rustup is asked for the toolchains" "which --toolchain 1.100.0 cargo
which --toolchain missing cargo" "$(sort -u "$FAKE_RUSTUP_LOG")"
check "and never told to install one" "" "$(grep -v '^which --toolchain ' "$FAKE_RUSTUP_LOG" || true)"

# Recipes that ask for nightly still get it, and its rustc and rustfmt.
if [ "$has_just" = 1 ]; then
    mkdir -p "$repo/fuzz"
    printf '#!/bin/sh\n' >"$work/brew/cargo-fuzz"
    # shellcheck disable=SC2016 # expanded by the stub
    printf '#!/bin/sh\necho "fmt toolchain=$RUSTUP_TOOLCHAIN rustc=$(rustc)"\n' >"$work/toolchains/nightly/bin/cargo-fmt"
    chmod +x "$work/brew/cargo-fuzz" "$work/toolchains/nightly/bin/cargo-fmt"
    recipe() { (cd "$repo" && PATH="$with_rustup" just "$@" 2>&1) | tail -n 1; }
    check "fuzz runs on nightly" "cargo=nightly toolchain=nightly rustc=nightly" "$(recipe fuzz dap_frame)"
    check "fmt runs on nightly" "fmt toolchain=nightly rustc=nightly" "$(recipe fmt)"
    check "fmt-check runs on nightly" "fmt toolchain=nightly rustc=nightly" "$(recipe fmt-check)"
fi

# A nested `just` adds the folder once and stays quiet.
bin="$work/toolchains/1.100.0/bin"
once=$(PATH="$with_rustup" sh "$repo/scripts/toolchain.sh" path)
check "the folder goes first" "$bin:$with_rustup" "$once"
check "a second run does not add it again" "$once" "$(PATH="$once" sh "$repo/scripts/toolchain.sh" path)"
check "a nested run says nothing" "" \
    "$(PATH="$with_rustup" FERROS_TOOLCHAIN=nightly FERROS_TOOLCHAIN_NOTED=1 sh "$repo/scripts/toolchain.sh" path 2>&1 >/dev/null)"
check "the version comes from rust-toolchain.toml" "1.100.0" \
    "$(PATH="$with_rustup" sh "$repo/scripts/toolchain.sh" name)"

status=0
sh "$repo/scripts/toolchain.sh" 2>/dev/null || status=$?
check "no mode is a usage error" 2 "$status"

[ "$has_just" = 1 ] || echo "toolchain: just not found; tested scripts/toolchain.sh without the justfile"
if [ "$failures" -ne 0 ]; then
    echo "toolchain: $failures failure(s) in $cases case(s)" >&2
    exit 1
fi
echo "toolchain: $cases case(s) ok"
