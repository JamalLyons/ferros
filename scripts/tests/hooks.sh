#!/bin/sh
# Tests for the Claude Code hooks in scripts/hooks. Each case feeds a hook the JSON Claude
# Code sends, in a throwaway git repository. The rustfmt cases need python3 and nightly
# rustfmt (`just setup`) and are skipped without them.
# Usage: just test-scripts
#        sh scripts/tests/hooks.sh

# check takes its condition as eval text, expanded when it runs.
# shellcheck disable=SC2016
set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
hooks="$script_dir/../hooks"
CLAUDE_PROJECT_DIR=$(CDPATH='' cd -- "$script_dir/../.." && pwd)
export CLAUDE_PROJECT_DIR
work=$(mktemp -d "${TMPDIR:-/tmp}/hooks-test.XXXXXXXX")
trap 'rm -rf "$work"' EXIT INT TERM
failures=0 cases=0

check() {
    cases=$((cases + 1))
    if eval "$2"; then
        :
    else
        failures=$((failures + 1))
        printf 'FAIL %s: %s\n' "$1" "$2" >&2
    fi
}

# ---- session-env.sh ----

env_file="$work/env"
CLAUDE_ENV_FILE="$env_file" sh "$hooks/session-env.sh"
CLAUDE_ENV_FILE="$env_file" sh "$hooks/session-env.sh"
check "a resumed session adds the line once" '[ "$(wc -l <"$env_file")" -eq 1 ]'
check "sh accepts the line" 'sh -eu "$env_file"'
if command -v zsh >/dev/null 2>&1; then
    check "zsh passes an unmatched glob through" \
        '[ "$(zsh -fc ". $env_file; echo --include=*.nope")" = "--include=*.nope" ]'
fi
check "no env file is not an error" '(unset CLAUDE_ENV_FILE; sh "$hooks/session-env.sh")'

# ---- rustfmt-edited.sh ----

if command -v python3 >/dev/null 2>&1 && rustup which --toolchain nightly rustfmt >/dev/null 2>&1; then
    repo="$work/repo"
    mkdir "$repo"
    clean='fn f() -> u8
{
    1
}'
    ugly='fn f()->u8{1}'
    printf '%s\n' "$clean" >"$repo/clean.rs"
    printf '%s\n' "$ugly" >"$repo/unreached.rs"
    git -C "$repo" init -q
    git -C "$repo" add .
    git -C "$repo" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false commit -qm init

    # bash_changed FILE...: what Claude Code sends after a Bash call that changed FILEs.
    bash_changed() {
        list=
        for name in "$@"; do list="$list${list:+,}\"$repo/$name\""; done
        printf '{"tool_name":"Bash","tool_input":{"command":"x"},"tool_response":{"bashEditDiff":{"changedFiles":[%s]}}}' \
            "$list" | sh "$hooks/rustfmt-edited.sh"
    }

    printf '%s\n' "$ugly" >"$repo/clean.rs"
    printf '%s\n' "$ugly" >"$repo/new file.rs"
    printf 'fn g()->u8{2}\n' >"$repo/unreached.rs"
    bash_changed clean.rs "new file.rs" unreached.rs gone.rs
    check "a Bash edit is formatted" '[ "$(cat "$repo/clean.rs")" = "$clean" ]'
    check "a new file is formatted" '[ "$(cat "$repo/new file.rs")" = "$clean" ]'
    check "a file cargo fmt never reached is left alone" '[ "$(cat "$repo/unreached.rs")" = "fn g()->u8{2}" ]'

    printf '%s\n' "$ugly" >"$repo/clean.rs"
    printf '{"tool_name":"Edit","tool_input":{"file_path":"%s"},"tool_response":"ok"}' "$repo/clean.rs" |
        sh "$hooks/rustfmt-edited.sh"
    check "an Edit is formatted" '[ "$(cat "$repo/clean.rs")" = "$clean" ]'

    printf 'fn f( {\n' >"$repo/clean.rs"
    bash_changed clean.rs
    check "a file that does not parse is left alone" '[ "$(cat "$repo/clean.rs")" = "fn f( {" ]'
    check "input that is not JSON is ignored" 'echo "not json .rs" | sh "$hooks/rustfmt-edited.sh"'
else
    echo "hooks: rustfmt cases skipped (need python3 and nightly rustfmt)"
fi

if [ "$failures" -ne 0 ]; then
    echo "hooks: $failures of $cases checks failed" >&2
    exit 1
fi
echo "hooks: $cases checks passed"
