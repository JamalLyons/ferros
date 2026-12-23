#!/bin/sh
# Claude Code SessionStart hook: shell settings for every Bash tool call of the session.
#
# Claude Code runs the lines in $CLAUDE_ENV_FILE before each command. In zsh an unquoted
# glob that matches nothing (`grep --include=*.rs`) aborts the whole command; `no_nomatch`
# passes it through unchanged, as sh and bash do. Other shells skip the line.

[ -n "${CLAUDE_ENV_FILE:-}" ] || exit 0
# Expanded by the shell that runs the line, not here.
# shellcheck disable=SC2016
line='[ -z "${ZSH_VERSION:-}" ] || setopt no_nomatch'
# SessionStart also fires on resume, clear and compact.
grep -qxF "$line" "$CLAUDE_ENV_FILE" 2>/dev/null || printf '%s\n' "$line" >>"$CLAUDE_ENV_FILE"
exit 0
