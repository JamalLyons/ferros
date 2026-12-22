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
# CLAUDE_BIN (default claude), EVAL_MCP_CONFIG (an MCP config file to load),
# EVAL_HIDE_MCP_TOOLS (ferros MCP tools to leave out, comma-separated),
# EVAL_MASK_KEEP (keep only this many of the latest ferros results in context,
# through mask-proxy.py). Only project settings load
# (--setting-sources project), so skills in ~/.claude/skills and user
# CLAUDE.md files stay out of both arms; the workspace's .claude/skills is
# the only skill source the arms differ in.

set -eu

bin=${CLAUDE_BIN:-claude}
here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)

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
    if [ -n "${EVAL_MCP_CONFIG:-}" ]; then
        set -- "$@" --mcp-config "$EVAL_MCP_CONFIG"
    fi
    if [ -n "${EVAL_HIDE_MCP_TOOLS:-}" ]; then
        set -- "$@" --disallowedTools \
            "$(printf '%s' "$EVAL_HIDE_MCP_TOOLS" | sed 's/[^,]*/mcp__ferros__&/g')"
    fi
    # A run started from inside another Claude Code session must not inherit
    # that session's effort.
    unset CLAUDE_EFFORT
    if [ -n "${EVAL_MASK_KEEP:-}" ]; then
        exec python3 "$here/mask-proxy.py" --keep "$EVAL_MASK_KEEP" -- "$bin" "$@" </dev/null
    fi
    exec "$bin" "$@" </dev/null
    ;;
metrics)
    # Lines that are not JSON (a crash message) are skipped.
    jq -R 'fromjson? // empty' -- "$2" | jq -s '
        def is_ferros_bash:
            .name == "Bash" and ((.input.command // "") | test("(^|[^A-Za-z0-9_./-])ferros([^A-Za-z0-9_-]|$)"));
        def is_ferros_mcp:
            (.name // "") | startswith("mcp__ferros__");
        def is_ferros_tool:
            is_ferros_bash or is_ferros_mcp;
        def is_mcp_tool:
            (.name // "") | startswith("mcp__");
        def tool_uses:
            [.[] | select(.type == "assistant") | .message.content[]? | select(.type == "tool_use")];
        def tool_results:
            [.[] | select(.type == "user")
             | .tool_use_result as $outer
             | .message.content[]? | select(.type == "tool_result")
             | {block: ., outer: $outer}];
        def content_bytes:
            if . == null then 0
            elif type == "string" then utf8bytelength
            elif type == "array" then
                (map(
                    if type == "object" and .type == "text" and (.text | type == "string") then
                        (.text | utf8bytelength)
                    else
                        (tojson | utf8bytelength)
                    end
                ) | add // 0)
            else
                (tojson | utf8bytelength)
            end;
        def result_bytes:
            (.content | content_bytes)
            + (if .structuredContent != null then (.structuredContent | tojson | utf8bytelength) else 0 end)
            + (if .structured_content != null then (.structured_content | tojson | utf8bytelength) else 0 end);
        def mcp_result_kind:
            .block as $b
            | .outer as $o
            | ($b.content) as $c
            | (
                ($b.structuredContent != null)
                or ($b.structured_content != null)
                or (($c | type) == "object" and ($c.structuredContent != null or $c.structured_content != null))
                or (($c | type) == "array" and any($c[]; type == "object" and (.type == "structuredContent" or .type == "structured_content" or .structuredContent != null or .structured_content != null)))
                or (
                    ($o | type) == "object"
                    and ($o.structuredContent != null or $o.structured_content != null)
                    and (($c | type) == "array")
                    and ([$c[] | select(type == "object" and .type == "text")] | length) >= 2
                )
              ) as $has_structured
            | (
                (($c | type) == "string" and ($c | length) > 0)
                or (($c | type) == "array" and any($c[]; type == "object" and .type == "text" and (.text | type == "string") and (.text | length) > 0))
                or (($c | type) == "object" and (.text | type == "string") and (.text | length) > 0)
              ) as $has_text
            | if $has_text and $has_structured then "both"
              elif $has_structured then "structuredContent"
              elif $has_text then "text"
              else "none"
              end;
        # What the agent asked ferros for, whether or not the call succeeded.
        def ferros_request:
            if .name == "Bash" then (.input.command // "")
            else (.name | ltrimstr("mcp__ferros__")) + " " + (.input | tojson) end;
        def features:
            [.[] | ferros_request] | join("\n")
            | [ (if test("--show|\"show\":\\s*\\[|--view[ =]agent|\"view\":\\s*\"agent\"") then "bundle" else empty end),
                (if test("--delta|\"delta\":\\s*true") then "delta" else empty end),
                (if test("(^|[^a-z_])pin [a-z*(]|\"command\":\\s*\"pin\"|\"method\":\\s*\"pin\"") then "pin" else empty end),
                (if test("(^|[^a-z_])query [a-z*(]|(^|\n)query \\{|\"method\":\\s*\"query\"") then "query" else empty end),
                (if test("(^|[^a-z_])tasks --chains|(^|\n)tasks \\{|\"chains\":\\s*true") then "tasks" else empty end),
                (if test("log [^\n]* collect|\"collect\":\\s*true") then "collect" else empty end) ];
        def combine_mcp_kinds:
            map(select(. != "none")) | unique
            | if length == 0 then "none"
              elif index("both") != null then "both"
              elif length > 1 then "both"
              else .[0]
              end;
        (map(select(.type == "system" and .subtype == "init")) | first) as $init
        | (map(select(.type == "result")) | last) as $result
        | tool_uses as $tools
        | tool_results as $results
        | ($tools | map(select(is_ferros_tool) | .id | select(type == "string")) | INDEX(.)) as $ferros_ids
        | ($tools | map(select(is_mcp_tool) | .id | select(type == "string")) | INDEX(.)) as $mcp_ids
        | ($results | map(select((.block.tool_use_id | type == "string") and ($ferros_ids[.block.tool_use_id] != null)) | .block | result_bytes) | add // 0) as $ferros_obs_bytes
        | ($results | map(select((.block.tool_use_id | type == "string") and ($mcp_ids[.block.tool_use_id] != null)) | mcp_result_kind) | combine_mcp_kinds) as $mcp_result_format
        | ([.[] | select(.type == "assistant" and .message.usage != null)
            | .message.usage
            | (.input_tokens // 0) + (.cache_creation_input_tokens // 0) + (.cache_read_input_tokens // 0)]
           | if length == 0 then null else max end) as $max_context
        | {
            skills_visible: (if $init == null then null else (($init.skills // []) | index("ferros-debug") != null) end),
            mcp_visible: (if $init == null then null else
                any(($init.mcp_servers // [])[]; .name == "ferros" and .status != "failed") end),
            model: $init.model,
            agent_version: $init.claude_code_version,
            turns: $result.num_turns,
            tool_calls: ($tools | length),
            ferros_calls: ($tools | map(select(is_ferros_tool)) | length),
            features: ($tools | map(select(is_ferros_tool)) | features),
            skill_loaded: ($tools | map(select(.name == "Skill" and ((.input.skill // "") | test("ferros-debug")))) | length > 0),
            input_tokens: (if $result.usage == null then null else ($result.usage.input_tokens // 0) end),
            cache_creation_input_tokens: (if $result.usage == null then null else ($result.usage.cache_creation_input_tokens // 0) end),
            cache_read_input_tokens: (if $result.usage == null then null else ($result.usage.cache_read_input_tokens // 0) end),
            output_tokens: (if $result.usage == null then null else ($result.usage.output_tokens // 0) end),
            max_context: $max_context,
            ferros_obs_bytes: $ferros_obs_bytes,
            ferros_obs_tokens: (($ferros_obs_bytes + 3) / 4 | floor),
            mcp_result_format: $mcp_result_format,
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
