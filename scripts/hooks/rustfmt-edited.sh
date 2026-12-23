#!/bin/sh
# Claude Code PostToolUse hook: format the .rs files the tool call just changed.
#
# Input: hook JSON on stdin. Edit and Write name one file in `tool_input.file_path`; Bash
# lists the files a command changed in `tool_response.bashEditDiff.changedFiles` (best
# effort: absent when Claude Code did not record the change, and then nothing is formatted).
#
# Uses nightly rustfmt (rustfmt.toml has unstable options), the same toolchain lookup as
# `just fmt`. Skips a file whose committed version is not rustfmt-clean: `cargo fmt` never
# reaches it (a module declared by a macro, an agent-eval case), so formatting it would bury
# the edit in unrelated changes. Reads through stdin so rustfmt does not descend into `mod`
# files. Never fails the tool call; does nothing when a tool it needs is missing.

input=$(cat) || exit 0
# Most Bash calls touch no Rust: leave before starting python3.
case "$input" in
    *.rs*) ;;
    *) exit 0 ;;
esac

command -v python3 >/dev/null 2>&1 || exit 0
files=$(printf '%s' "$input" | python3 -I -c '
import json, sys
try:
    call = json.load(sys.stdin)
    response = call.get("tool_response")
    diff = response.get("bashEditDiff") if isinstance(response, dict) else None
    paths = [(call.get("tool_input") or {}).get("file_path")] + ((diff or {}).get("changedFiles") or [])
    print("\n".join(p for p in paths if isinstance(p, str) and p.endswith(".rs")))
except Exception:
    pass
' 2>/dev/null) || exit 0
[ -n "$files" ] || exit 0

command -v rustup >/dev/null 2>&1 || exit 0
rustfmt=$(rustup which --toolchain nightly rustfmt 2>/dev/null) || exit 0
[ -x "$rustfmt" ] || exit 0

root=${CLAUDE_PROJECT_DIR:-$(CDPATH='' cd -- "$(dirname -- "$0")/../.." && pwd)}
work=$(mktemp -d "${TMPDIR:-/tmp}/rustfmt-edited.XXXXXXXX") || exit 0
trap 'rm -rf "$work"' EXIT INT TERM

# format IN OUT: fails when IN does not parse (half-finished edit, conflict markers).
# --config-path so rustfmt.toml applies even to files outside the repo.
format() {
    "$rustfmt" --edition 2024 --config-path "$root" <"$1" >"$2" 2>/dev/null && [ -s "$2" ]
}

printf '%s\n' "$files" | while IFS= read -r file; do
    [ -f "$file" ] || continue
    if git -C "$(dirname "$file")" show "HEAD:./$(basename "$file")" >"$work/head" 2>/dev/null; then
        format "$work/head" "$work/head.fmt" || continue
        cmp -s "$work/head" "$work/head.fmt" || continue
    fi
    format "$file" "$work/new" || continue
    cmp -s "$file" "$work/new" || cat "$work/new" >"$file"
done
exit 0
