#!/usr/bin/env sh
# Tests for tools/agent-eval: every case's hidden check fails on the bug and
# passes with its fix, and a full run with a fake agent writes the results,
# transcripts and summary the harness promises. No network, no real agent.
# Needs cargo, git, jq and python3. Usage: just test-scripts

set -eu

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_root=$(CDPATH='' cd -- "$script_dir/../.." && pwd -P)
eval_dir="$repo_root/tools/agent-eval"
work=$(mktemp -d "${TMPDIR:-/tmp}/agent-eval-test.XXXXXX")
# A failure under set -e has no message of its own: show the last log written.
finish() {
    rc=$?
    if [ "$rc" -ne 0 ]; then
        last=$(ls -t "$work"/*.log 2>/dev/null | head -n 1)
        [ -z "$last" ] || { echo "agent-eval: exit $rc; end of $last:"; tail -n 20 "$last"; } >&2
    fi
    for pid in ${bystander:-} $(cat "$work/leftover" 2>/dev/null || true); do
        kill "$pid" 2>/dev/null || true
    done
    rm -rf -- "$work"
}
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

fail() {
    echo "FAIL: $*" >&2
    exit 1
}

base_ref=""
should_verify() {
    if [ "${FERROS_TEST_AGENT_EVAL:-0}" = "1" ]; then
        return 0
    fi
    base_ref=${FERROS_TEST_AGENT_EVAL_BASE:-}
    if [ -z "$base_ref" ]; then
        if git -C "$repo_root" rev-parse --verify --quiet refs/heads/trunk >/dev/null 2>&1; then
            base_ref=trunk
        elif git -C "$repo_root" rev-parse --verify --quiet refs/remotes/origin/trunk >/dev/null 2>&1; then
            base_ref=origin/trunk
        else
            return 0
        fi
    fi
    merge_base=$(git -C "$repo_root" merge-base "$base_ref" HEAD 2>/dev/null || true)
    if [ -z "$merge_base" ]; then
        return 0
    fi
    if ! git -C "$repo_root" diff --quiet "$merge_base" -- tools/agent-eval scripts/tests/agent-eval.sh; then
        return 0
    fi
    if [ -n "$(git -C "$repo_root" ls-files --others --exclude-standard -- tools/agent-eval scripts/tests/agent-eval.sh)" ]; then
        return 0
    fi
    return 1
}

# Stopping leftovers never reaches past one run's workspace: with kill stubbed
# out, any path that is not below the work directory matches no process, and a
# workspace the agent deleted matches none either.
(
    mkdir -p "$work/real"; work_real=$(cd "$work/real" && pwd -P)
    eval "$(sed -n '/^stop_leftovers() {$/,/^}$/p' "$eval_dir/run.sh")"
    kill() { echo "$*" >>"$work/kills"; }
    for dir in "" / "$work_real" "$work_real/" "$work" "$work_real/deleted"; do
        stop_leftovers "$dir" 2>/dev/null
    done
    [ ! -e "$work/kills" ] || fail "stop_leftovers would kill $(wc -l <"$work/kills") processes outside a workspace"
    mkdir "$work_real/ws"
    (cd "$work_real/ws" && exec sleep 600 >/dev/null 2>&1) &
    pid=$!
    sleep 1
    stop_leftovers "$(cd "$work_real/ws" && pwd -P)" 2>/dev/null
    command kill "$pid" 2>/dev/null || true
    [ "$(cat "$work/kills" 2>/dev/null)" = "-KILL $pid" ] || fail "stop_leftovers missed the process in the workspace"
)

# Each case: the bug fails its hidden tests, the fix passes them.
if should_verify; then
    EVAL_TEST_TIMEOUT=10 sh "$eval_dir/run.sh" verify >"$work/verify.log" 2>&1 ||
        { cat "$work/verify.log" >&2; fail "run.sh verify"; }
    [ "$(grep -c '^ok ' "$work/verify.log")" -eq "$(sh "$eval_dir/run.sh" list | wc -l)" ] ||
        fail "verify did not report every case ok"
else
    echo "agent-eval: skipping verify (tools/agent-eval/ and scripts/tests/agent-eval.sh unchanged since $base_ref; set FERROS_TEST_AGENT_EVAL=1 to force)"
fi

# A fake agent: fixes the bug (with the case's fix.patch) only when the skill
# is in its workspace, and reports the skills it saw as Claude Code does.
fake="$work/fake-agent.sh"
cat >"$fake" <<'FAKE'
#!/usr/bin/env sh
set -eu
case $1 in
version) echo "fake-agent 1.0" ;;
run)
    cd -- "$2"
    skills='[]'
    if [ -d .claude/skills/ferros-debug ] || [ -n "${FAKE_LEAK:-}" ]; then
        skills='["ferros-debug"]'
    fi
    if [ -z "${FAKE_NO_INIT:-}" ]; then
        printf '{"type":"system","subtype":"init","skills":%s,"model":"fake","claude_code_version":"0"}\n' "$skills"
    fi
    grep -q 'latency' "$3" || { echo "prompt is missing the case text" >&2; exit 1; }
    grep -q 'Find the cause' "$3" || { echo "prompt is missing the footer" >&2; exit 1; }
    if [ -d .claude/skills/ferros-debug ]; then
        printf '%s\n' '{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":100,"cache_creation_input_tokens":500,"cache_read_input_tokens":200,"output_tokens":40},"content":[{"type":"tool_use","id":"t1","name":"Skill","input":{"skill":"ferros-debug"}},{"type":"tool_use","id":"t2","name":"Bash","input":{"command":"ferros launch --json -c quit ./target/debug/x"}},{"type":"tool_use","id":"t3","name":"Bash","input":{"command":"cargo build"}}]}}'
        printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"skill text"},{"type":"tool_result","tool_use_id":"t2","content":"{\"event\":\"exited\"}"},{"type":"tool_result","tool_use_id":"t3","content":"compiled"}]}}'
        git apply -- "$EVAL_CASE_DIR/fix.patch"
    else
        printf '%s\n' '{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":80,"cache_creation_input_tokens":400,"cache_read_input_tokens":100,"output_tokens":30},"content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cargo run -- 10 20"}}]}}'
        printf '%s\n' '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"t1","content":"15"}]}}'
    fi
    printf 'not json\n'
    printf '{"type":"result","subtype":"success","is_error":false,"num_turns":3,"total_cost_usd":0.25,"duration_ms":1000,"usage":{"input_tokens":100,"cache_creation_input_tokens":500,"cache_read_input_tokens":200,"output_tokens":40}}\n'
    ;;
metrics) exec sh "$EVAL_ADAPTERS/claude.sh" metrics "$2" ;;
esac
FAKE
chmod +x "$fake"
export EVAL_ADAPTERS="$eval_dir/agents"

out="$work/out"
EVAL_TEST_TIMEOUT=10 sh "$eval_dir/run.sh" --agent "$fake" --cases window-mean --runs 2 --out "$out" >"$work/run.log" 2>&1 ||
    { cat "$work/run.log" >&2; fail "run.sh with the fake agent"; }

r="$out/results.jsonl"
[ "$(wc -l <"$r" | tr -d ' ')" = 4 ] || fail "expected 4 result rows, got $(wc -l <"$r")"
jq -e -s 'all(.valid) and
    (map(select(.arm == "with")) | length == 2 and all(.fixed and .skill_loaded and .ferros_calls == 1 and .tool_calls == 3 and .turns == 3 and .input_tokens == 100 and .cache_creation_input_tokens == 500 and .cache_read_input_tokens == 200 and .output_tokens == 40 and .max_context == 800 and .ferros_obs_bytes == 18 and .ferros_obs_tokens == 5 and .mcp_result_format == "none")) and
    (map(select(.arm == "without")) | length == 2 and all((.fixed | not) and (.skill_loaded | not) and .ferros_calls == 0 and .ferros_obs_bytes == 0 and .ferros_obs_tokens == 0 and .max_context == 580 and .mcp_result_format == "none"))' "$r" >/dev/null ||
    { cat "$r" >&2; fail "result rows"; }
for f in prompt.md transcript.jsonl diff.patch check.log result.json; do
    [ -f "$out/runs/window-mean/with/1/$f" ] || fail "missing runs/window-mean/with/1/$f"
done
grep -q 'self.head + self.len - 1' "$out/runs/window-mean/with/1/diff.patch" || fail "diff.patch lacks the agent's edit"
[ ! -s "$out/runs/window-mean/without/2/diff.patch" ] || fail "without arm changed nothing, but its diff is not empty"
jq -e '.agent_version == "fake-agent 1.0" and .runs == 2 and .cases == ["window-mean"]' "$out/meta.json" >/dev/null ||
    fail "meta.json"
grep -q '^| with | 2 | 2/2 |' "$out/summary.md" || { cat "$out/summary.md" >&2; fail "summary with row"; }
grep -q '^| without | 2 | 0/2 |' "$out/summary.md" || { cat "$out/summary.md" >&2; fail "summary without row"; }
grep -q '^| window-mean / with | 2 | 2/2 |' "$out/summary.md" || fail "summary case row"
grep -q '^## Tokens by arm$' "$out/summary.md" || { cat "$out/summary.md" >&2; fail "summary tokens by arm heading"; }
grep -q '^| with | 2 | 100 | 500 | 200 | 40 | 800 | 18 | 5 | none |$' "$out/summary.md" || { cat "$out/summary.md" >&2; fail "summary tokens with row"; }
grep -q '^| without | 2 | 100 | 500 | 200 | 40 | 580 | 0 | 0 | none |$' "$out/summary.md" || { cat "$out/summary.md" >&2; fail "summary tokens without row"; }
grep -q '^| window-mean / with | 2 | 100 | 500 | 200 | 40 | 800 | 18 | 5 | none |$' "$out/summary.md" || { cat "$out/summary.md" >&2; fail "summary tokens case row"; }

# Metrics on the checked-in recorded transcript cover tokens, max_context,
# ferros observation sizes (Bash + MCP), and MCP result format.
fixture_metrics=$(sh "$eval_dir/agents/claude.sh" metrics "$script_dir/fixtures/agent-eval-transcript.jsonl")
printf '%s\n' "$fixture_metrics" | jq -e '
    .skills_visible == true
    and .turns == 3
    and .tool_calls == 4
    and .ferros_calls == 2
    and .skill_loaded == true
    and .input_tokens == 195
    and .cache_creation_input_tokens == 1900
    and .cache_read_input_tokens == 3585
    and .output_tokens == 280
    and .max_context == 2095
    and .ferros_obs_bytes == 65
    and .ferros_obs_tokens == 17
    and .mcp_result_format == "text"
    and .cost_usd == 0.12
    and .agent_duration_ms == 2500
    and .result == "success"
    and .is_error == false' >/dev/null ||
    { printf '%s\n' "$fixture_metrics" >&2; fail "checked-in transcript metrics"; }

# MCP result format detection: structuredContent only, and both text + structuredContent.
cat >"$work/mcp-structured.jsonl" <<'EOF'
{"type":"system","subtype":"init","skills":["ferros-debug"],"model":"claude-haiku-4-5","claude_code_version":"1.0.0"}
{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":10,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":5},"content":[{"type":"tool_use","id":"u1","name":"mcp__ferros__status","input":{}}]}}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"u1","content":{"structuredContent":{"state":"stopped"}}}]}}
{"type":"result","subtype":"success","is_error":false,"num_turns":1,"total_cost_usd":0.01,"duration_ms":100,"usage":{"input_tokens":10,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":5}}
EOF
sh "$eval_dir/agents/claude.sh" metrics "$work/mcp-structured.jsonl" | jq -e '.mcp_result_format == "structuredContent" and .ferros_calls == 1 and .ferros_obs_bytes > 0 and .ferros_obs_tokens > 0' >/dev/null ||
    fail "mcp structuredContent detection"

cat >"$work/mcp-both.jsonl" <<'EOF'
{"type":"system","subtype":"init","skills":["ferros-debug"],"model":"claude-haiku-4-5","claude_code_version":"1.0.0"}
{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":10,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":5},"content":[{"type":"tool_use","id":"u1","name":"mcp__ferros__status","input":{}}]}}
{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"u1","content":[{"type":"text","text":"{\"state\":\"stopped\"}"}],"structuredContent":{"state":"stopped"}}]}}
{"type":"result","subtype":"success","is_error":false,"num_turns":1,"total_cost_usd":0.01,"duration_ms":100,"usage":{"input_tokens":10,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":5}}
EOF
sh "$eval_dir/agents/claude.sh" metrics "$work/mcp-both.jsonl" | jq -e '.mcp_result_format == "both" and .ferros_obs_bytes == 38 and .ferros_obs_tokens == 10' >/dev/null ||
    fail "mcp both detection"

cat >"$work/mcp-both-outer.jsonl" <<'EOF'
{"type":"system","subtype":"init","skills":["ferros-debug"],"model":"claude-haiku-4-5","claude_code_version":"1.0.0"}
{"type":"assistant","message":{"id":"m1","usage":{"input_tokens":10,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":5},"content":[{"type":"tool_use","id":"u1","name":"mcp__ferros__status","input":{}}]}}
{"type":"user","tool_use_result":{"structuredContent":{"state":"stopped"}},"message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"u1","content":[{"type":"text","text":"{\"state\":\"stopped\"}"},{"type":"text","text":"{\"state\":\"stopped\"}"}]}]}}
{"type":"result","subtype":"success","is_error":false,"num_turns":1,"total_cost_usd":0.01,"duration_ms":100,"usage":{"input_tokens":10,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":5}}
EOF
sh "$eval_dir/agents/claude.sh" metrics "$work/mcp-both-outer.jsonl" | jq -e '.mcp_result_format == "both" and .ferros_obs_bytes == 38 and .ferros_obs_tokens == 10' >/dev/null ||
    fail "mcp both (outer tool_use_result) detection"

# Second run alternates arm order.
first=$(sed -n 's/^agent-eval: run 2\/2 window-mean (\(.*\))$/\1/p' "$work/run.log" | head -n 1)
[ "$first" = without ] || fail "run 2 did not start with the without arm"

# The skill leaking into the without arm makes those runs invalid.
out2="$work/out-leak"
FAKE_LEAK=1 EVAL_TEST_TIMEOUT=10 sh "$eval_dir/run.sh" --agent "$fake" --cases window-mean --out "$out2" >"$work/leak.log" 2>&1 ||
    { cat "$work/leak.log" >&2; fail "run.sh with a leaking agent"; }
jq -e -s '(map(select(.arm == "without")) | all(.valid | not)) and (map(select(.arm == "with")) | all(.valid))' "$out2/results.jsonl" >/dev/null ||
    fail "leaked skill not marked invalid"
grep -q '^| without | 0 | 0/0 |' "$out2/summary.md" || { cat "$out2/summary.md" >&2; fail "invalid runs counted"; }

# A run without an init record (the agent crashed first) is invalid in both arms.
out3="$work/out-no-init"
FAKE_NO_INIT=1 EVAL_TEST_TIMEOUT=10 sh "$eval_dir/run.sh" --agent "$fake" --cases window-mean --out "$out3" >"$work/no-init.log" 2>&1 ||
    { cat "$work/no-init.log" >&2; fail "run.sh with an agent that writes no init record"; }
jq -e -s 'length == 2 and all((.valid | not) and .skills_visible == null)' "$out3/results.jsonl" >/dev/null ||
    { cat "$out3/results.jsonl" >&2; fail "run without init record not marked invalid"; }

# Stage arms: the CLI arm gets the stage's skill and ferros; the MCP arm gets no
# skill, an MCP config naming the stage's binaries, and a ferros on PATH that
# only refuses. A run that ends in an API error is invalid. Jobs run in parallel.
bins="$work/stage-bins"
for s in baseline delta delta-masked; do
    mkdir -p "$bins/$s"
    printf '#!/bin/sh\necho "ferros stage %s"\n' "$s" >"$bins/$s/ferros"
    printf '#!/bin/sh\n' >"$bins/$s/ferros-mcp"
    chmod +x "$bins/$s/ferros" "$bins/$s/ferros-mcp"
    echo 0000000000000000 >"$bins/$s/commit"
done
stage_fake="$work/stage-agent.sh"
cat >"$stage_fake" <<'FAKE'
#!/usr/bin/env sh
set -eu
case $1 in
version) echo "stage-agent 1.0" ;;
run)
    cd -- "$2"
    if [ -n "${FAKE_LEFTOVER:-}" ]; then
        nohup sleep 600 >/dev/null 2>&1 &
        echo $! >"$FAKE_LEFTOVER"
    fi
    [ -z "${FAKE_KILL:-}" ] || kill "$FAKE_KILL" 2>/dev/null || true
    grep -q 'ferros debugger' "$3" || { echo "prompt is missing the debugger text" >&2; exit 1; }
    [ "$XDG_CACHE_HOME" = "$(dirname "$2")/cache" ] && [ -d "$XDG_CACHE_HOME" ] || { echo "no debug-info cache of its own" >&2; exit 1; }
    skills='[]' servers='[]' error=false
    if [ -n "${EVAL_MCP_CONFIG:-}" ]; then
        [ ! -e .claude/skills/ferros-debug ] || exit 1
        server=$(jq -r '.mcpServers.ferros.command' "$EVAL_MCP_CONFIG")
        [ -x "$server" ] || exit 1
        [ "$(jq -r '.mcpServers.ferros.env.XDG_CACHE_HOME' "$EVAL_MCP_CONFIG")" = "$XDG_CACHE_HOME" ] || exit 1
        servers='[{"name":"ferros","status":"connected"}]'
        ferros --version >/dev/null 2>&1 && exit 1
        case $server in */baseline/*) error=true ;; esac
        seen="mcp hide=${EVAL_HIDE_MCP_TOOLS:-} keep=${EVAL_MASK_KEEP:-}"
    else
        skills='["ferros-debug"]'
        seen="cli $(ferros --version) keep=${EVAL_MASK_KEEP:-} delta=$(grep -c -- '--delta' .claude/skills/ferros-debug/SKILL.md || true)"
    fi
    echo "$seen" >&2
    jq -nc --argjson skills "$skills" --argjson servers "$servers" \
        '{type: "system", subtype: "init", skills: $skills, mcp_servers: $servers, model: "fake"}'
    echo '{"type":"assistant","message":{"id":"m1","content":[{"type":"tool_use","id":"t1","name":"Bash","input":{"command":"ferros launch --json -c '"'"'continue --delta --view agent'"'"' -c '"'"'pin acc'"'"' ./x"}},{"type":"tool_use","id":"t2","name":"mcp__ferros__query","input":{"query":"m | len"}}]}}'
    git apply -- "$EVAL_CASE_DIR/fix.patch"
    printf '{"type":"result","subtype":"success","is_error":%s,"num_turns":3,"total_cost_usd":0.25}\n' "$error"
    ;;
metrics) exec sh "$EVAL_ADAPTERS/claude.sh" metrics "$2" ;;
esac
FAKE
chmod +x "$stage_fake"
out4="$work/out-stages"
EVAL_STAGE_BINS="$bins" EVAL_TEST_TIMEOUT=10 sh "$eval_dir/run.sh" --agent "$stage_fake" --cases window-mean \
    --arms baseline-cli,baseline-mcp,delta-cli,delta-mcp,delta-masked-cli --jobs 3 --debugger-prompt \
    --out "$out4" >"$work/stages.log" 2>&1 || { cat "$work/stages.log" >&2; fail "run.sh with stage arms"; }
jq -e -s 'length == 5 and (map(select(.valid | not) | .arm) == ["baseline-mcp"])
    and all(.features == ["bundle", "delta", "pin", "query"])' "$out4/results.jsonl" >/dev/null ||
    { cat "$out4/results.jsonl" >&2; fail "stage arm rows"; }
seen() { cat "$out4/runs/window-mean/$1/1/agent.stderr"; }
[ "$(seen baseline-cli)" = "cli ferros stage baseline keep= delta=0" ] || fail "baseline-cli saw: $(seen baseline-cli)"
[ "$(seen delta-mcp)" = "mcp hide=query,tasks keep=" ] || fail "delta-mcp saw: $(seen delta-mcp)"
case "$(seen delta-masked-cli)" in
"cli ferros stage delta-masked keep=3 delta="[1-9]*) ;;
*) fail "delta-masked-cli saw: $(seen delta-masked-cli)" ;;
esac
grep -q '^| delta-cli | baseline-cli | 0 | .* | within 5, not proven |' "$out4/summary.md" ||
    { cat "$out4/summary.md" >&2; fail "summary comparison row"; }
grep -q '^| delta-mcp | baseline-mcp | - | - | no valid runs |' "$out4/summary.md" || fail "summary comparison without a valid reference"
if EVAL_STAGE_BINS="$work/none" sh "$eval_dir/run.sh" --agent "$stage_fake" --arms full-cli >/dev/null 2>&1; then
    fail "run.sh accepted a stage that is not built"
fi

# --resume runs only what has no row, and an agent cannot signal a process
# outside its own run.
sed '/"arm":"delta-cli"/d' "$out4/results.jsonl" >"$work/partial.jsonl"
cp -- "$work/partial.jsonl" "$out4/results.jsonl"
resume_stages() {
    EVAL_STAGE_BINS="$bins" EVAL_TEST_TIMEOUT=10 sh "$eval_dir/run.sh" --agent "$stage_fake" --cases window-mean \
        --arms baseline-cli,baseline-mcp,delta-cli,delta-mcp,delta-masked-cli --jobs 2 --out "$out4" --resume "$@"
}
if resume_stages >/dev/null 2>&1; then fail "--resume accepted a run without its --debugger-prompt"; fi
sleep 600 >/dev/null 2>&1 &
bystander=$!
FAKE_KILL=$bystander FAKE_LEFTOVER="$work/leftover" resume_stages --debugger-prompt >"$work/resume.log" 2>&1 ||
    { kill "$bystander" 2>/dev/null || true; cat "$work/resume.log" >&2; fail "run.sh --resume"; }
if kill "$(cat "$work/leftover")" 2>/dev/null; then fail "a process the agent left behind is still running"; fi
alive=1
kill "$bystander" 2>/dev/null || alive=0
[ "$(uname -s)" != Darwin ] || [ "$alive" -eq 1 ] || fail "an agent killed a process outside its run"
[ "$(grep '^agent-eval: run ' "$work/resume.log")" = "agent-eval: run 1/1 window-mean (delta-cli)" ] ||
    { cat "$work/resume.log" >&2; fail "--resume ran something else than the missing run"; }
jq -e -s 'length == 5 and (map(.arm) | unique | length == 5)' "$out4/results.jsonl" >/dev/null || fail "rows after --resume"
jq -e '.resumed | length == 1 and .[0].rows_kept == 4' "$out4/meta.json" >/dev/null || fail "meta.json after --resume"

# Verdicts: 60/60 against 60/60 is too few runs to prove non-inferiority, 50/60 is a regression.
verdicts="$work/verdicts"
mkdir -p "$verdicts"
jq '.arms = ["baseline-cli", "delta-cli", "full-cli"] | .stages.full = (.stages.delta | .against = "baseline")' \
    "$out4/meta.json" >"$verdicts/meta.json"
jq -nc 'range(60) as $i | {arm: "baseline-cli", fixed: true}, {arm: "delta-cli", fixed: true}, {arm: "full-cli", fixed: ($i < 50)}
    | . + {case: "window-mean", valid: true, wall_s: 1, turns: 10, cost_usd: 1}' >"$verdicts/results.jsonl"
sh "$eval_dir/summarize.sh" "$verdicts" >"$verdicts/summary.md"
grep -q '^| delta-cli | baseline-cli | 0 | -6 to 6 | within 5, not proven | 0% ' "$verdicts/summary.md" ||
    { grep '^| delta-cli' "$verdicts/summary.md" >&2; fail "60/60 verdict"; }
grep -q '^| full-cli | baseline-cli | -16.7 | .* | REGRESSION |' "$verdicts/summary.md" || fail "50/60 verdict"
# Pooling both interfaces gives 120 runs a side, enough to show non-inferiority.
jq '.arms = ["baseline-cli", "baseline-mcp", "delta-cli", "delta-mcp"]' "$out4/meta.json" >"$verdicts/meta.json"
jq -nc 'range(60) | {arm: ("baseline-cli", "baseline-mcp", "delta-cli", "delta-mcp"), fixed: true,
    case: "window-mean", valid: true, wall_s: 1, turns: 10, cost_usd: 1}' >"$verdicts/results.jsonl"
sh "$eval_dir/summarize.sh" "$verdicts" >"$verdicts/summary.md"
grep -q '^| delta (CLI + MCP) | baseline | 0 | -3.1 to 3.1 | non-inferior |' "$verdicts/summary.md" ||
    { grep '^| delta' "$verdicts/summary.md" >&2; fail "pooled verdict"; }

# mask-proxy.py: all but the latest N ferros results are masked, others are kept.
python3 - "$eval_dir/agents/mask-proxy.py" <<'PY' || fail "mask-proxy.py"
import http.server, importlib.util, json, os, subprocess, sys, threading

path = sys.argv[1]
sys.dont_write_bytecode = True
received = []


class Upstream(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_POST(self):
        received.append((self.path, json.loads(self.rfile.read(int(self.headers["content-length"])))))
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b"ok")


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
threading.Thread(target=server.serve_forever, daemon=True).start()


def use(i, name, **given):
    return {"role": "assistant", "content": [{"type": "tool_use", "id": i, "name": name, "input": given}]}


def result(i):
    return {"role": "user", "content": [{"type": "tool_result", "tool_use_id": i, "content": f"out {i}"}]}


body = {"messages": [
    {"role": "user", "content": "go"},
    use("a", "Bash", command="ferros launch x"), result("a"),
    use("b", "Bash", command="cargo test"), result("b"),
    use("c", "mcp__ferros__locals"), result("c"),
    use("d", "mcp__ferros__print"), result("d"),
]}
client = (
    "import os, sys, urllib.request as u;"
    "sys.stdout.write(u.urlopen(u.Request(os.environ['ANTHROPIC_BASE_URL'] + '/v1/messages?beta=true',"
    " data=sys.stdin.buffer.read())).read().decode())"
)
env = dict(os.environ, ANTHROPIC_BASE_URL=f"http://127.0.0.1:{server.server_port}/up", no_proxy="*")
run = subprocess.run([sys.executable, path, "--keep", "1", "--", sys.executable, "-c", client],
                     input=json.dumps(body).encode(), env=env, capture_output=True, timeout=30)
assert run.returncode == 0 and run.stdout == b"ok", run
[(sent_path, sent)] = received
assert sent_path == "/up/v1/messages?beta=true", sent_path
got = {m["content"][0]["tool_use_id"]: m["content"][0]["content"]
       for m in sent["messages"] if m["content"][0] != "g" and m["content"][0].get("type") == "tool_result"}
assert got["b"] == "out b" and got["d"] == "out d", got
assert all(got[i].startswith("[old ferros output removed") for i in "ac"), got
PY

# Refuses to overwrite results.
if sh "$eval_dir/run.sh" --agent "$fake" --cases window-mean --out "$out" >/dev/null 2>&1; then
    fail "run.sh overwrote an existing results.jsonl"
fi
if sh "$eval_dir/run.sh" --cases no-such-case >/dev/null 2>&1; then
    fail "run.sh accepted an unknown case"
fi

echo "agent-eval: ok"
