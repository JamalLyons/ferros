#!/usr/bin/env sh
# Agent adapter for Claude Code. The harness calls it two ways:
#
#   claude.sh version                     print the agent's version
#   claude.sh run WORKSPACE PROMPT_FILE   run the agent in WORKSPACE on the
#                                         prompt; write its transcript
#                                         (stream-json) to stdout
#   claude.sh metrics TRANSCRIPT          print one JSON object of metrics
#
# Environment: EVAL_MODEL (default sonnet), EVAL_EFFORT (optional),
# CLAUDE_BIN (default claude). Only project settings load
# (--setting-sources project), so skills in ~/.claude/skills and user
# CLAUDE.md files stay out of both arms; the workspace's .claude/skills is
# the only skill source the arms differ in.

set -eu

bin=${CLAUDE_BIN:-claude}

case ${1:-} in
version)
    "$bin" --version
    ;;
run)
    ws=$2
    prompt=$(cat -- "$3")
    cd -- "$ws"
    set -- -p "$prompt" --output-format stream-json --verbose \
        --model "${EVAL_MODEL:-sonnet}" \
        --no-session-persistence \
        --setting-sources project \
        --strict-mcp-config \
        --dangerously-skip-permissions
    if [ -n "${EVAL_EFFORT:-}" ]; then
        set -- "$@" --effort "$EVAL_EFFORT"
    fi
    exec "$bin" "$@" </dev/null
    ;;
metrics)
    # Lines that are not JSON (a crash message) are skipped.
    jq -R 'fromjson? // empty' -- "$2" | jq -s '
        def tool_uses: [.[] | select(.type == "assistant") | .message.content[]? | select(.type == "tool_use")];
        (map(select(.type == "system" and .subtype == "init")) | first) as $init
        | (map(select(.type == "result")) | last) as $result
        | tool_uses as $tools
        | {
            skills_visible: (if $init == null then null else (($init.skills // []) | index("ferros-debug") != null) end),
            model: $init.model,
            agent_version: $init.claude_code_version,
            turns: $result.num_turns,
            tool_calls: ($tools | length),
            ferros_calls: ($tools | map(select(.name == "Bash" and ((.input.command // "") | test("(^|[^A-Za-z0-9_./-])ferros([^A-Za-z0-9_-]|$)")))) | length),
            skill_loaded: ($tools | map(select(.name == "Skill" and ((.input.skill // "") | test("ferros-debug")))) | length > 0),
            cost_usd: $result.total_cost_usd,
            agent_duration_ms: $result.duration_ms,
            result: ($result.subtype // "missing"),
            is_error: (if $result == null then true else ($result.is_error == true) end)
          }'
    ;;
*)
    echo "usage: claude.sh version | run WORKSPACE PROMPT_FILE | metrics TRANSCRIPT" >&2
    exit 2
    ;;
esac
