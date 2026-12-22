#!/usr/bin/env sh
# Agent eval harness: the same Rust bugs, solved by a coding agent with and
# without the ferros-debug skill. One command runs every case in every arm,
# keeps every transcript, and writes results.jsonl and summary.md from what
# the runs produced. See tools/agent-eval/README.md.
#
# Usage:
#   run.sh [--runs N] [--cases a,b] [--arms with,without] [--agent NAME|PATH]
#          [--model M] [--effort E] [--timeout SECS] [--out DIR] [--keep]
#          [--jobs N] [--debugger-prompt] [--resume]
#   run.sh verify [--cases a,b]   each case's hidden check fails on the bug
#                                 and passes with its fix.patch; no agent
#   run.sh list                   print the case names
#   run.sh build-stages [a,b]     build the ferros of each stage in stages/
#
# Besides with and without, an arm can be <stage>-cli or <stage>-mcp for a
# stage in stages/ (README, "Stage arms"). --jobs runs N agents at a time.
# --debugger-prompt adds prompt-debugger.md to every prompt, in every arm.
# --resume continues the run in --out: it skips each run that has a row in
# results.jsonl. Give it the arguments the run started with.
#
# Defaults: one run, every case, both arms, the claude adapter with its
# default model (sonnet), a 1200 s agent timeout, output in
# target/agent-eval/<UTC time>/. EVAL_BUILD_TIMEOUT (300) and
# EVAL_TEST_TIMEOUT (60) bound the hidden check's build and test run.

set -eu

here=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo=$(CDPATH='' cd -- "$here/../.." && pwd -P)
cases_dir="$here/cases"
skill_dir="$repo/skills/ferros-debug"
stages_dir="$here/stages"
stage_bins=${EVAL_STAGE_BINS:-"$repo/target/agent-eval-stages"}

die() {
    echo "agent-eval: $*" >&2
    exit 2
}

all_cases() {
    for d in "$cases_dir"/*/; do
        basename "$d"
    done
}

# copy_case CASE DEST: a fresh git repository at DEST holding the case's
# crate, committed, so the agent's edits are one diff.
copy_case() {
    mkdir -p -- "$2"
    cp -R -- "$cases_dir/$1/repo/." "$2/"
    (
        cd -- "$2"
        git init -q -b main
        printf '/target\n/.claude\n/.agents\n' >.git/info/exclude
        git add -A
        git -c user.email=eval@example.invalid -c user.name=eval commit -qm baseline
    )
}

# check CASE WS LOG: copy the hidden tests into WS and run them; exit 0 when
# every test passes. Runs after the agent finishes, so the agent never sees
# them.
check() {
    cp -R -- "$cases_dir/$1/hidden/." "$2/"
    {
        echo "== build"
        timeout "${EVAL_BUILD_TIMEOUT:-300}" cargo test --quiet --manifest-path "$2/Cargo.toml" --no-run 2>&1 &&
            echo "== test" &&
            timeout "${EVAL_TEST_TIMEOUT:-60}" cargo test --quiet --manifest-path "$2/Cargo.toml" 2>&1
    } >"$3"
}

split_csv() {
    printf '%s\n' "$1" | tr ',' '\n' | sed '/^$/d'
}

check_cases() {
    for c in $1; do
        [ -d "$cases_dir/$c/repo" ] || die "unknown case: $c (run.sh list)"
    done
}

verify_case() {
    c=$1
    if [ ! -s "$cases_dir/$c/prompt.md" ]; then
        echo "FAIL $c: prompt.md is missing or empty" >&2
        return 1
    fi
    ws="$work/$c/bug"
    mkdir -p -- "$ws"
    cp -R -- "$cases_dir/$c/repo/." "$ws/"
    if check "$c" "$ws" "$work/$c-bug.log"; then
        echo "FAIL $c: hidden check passes without the fix" >&2
        return 1
    fi
    ws="$work/$c/fixed"
    mkdir -p -- "$ws"
    cp -R -- "$cases_dir/$c/repo/." "$ws/"
    if ! git -C "$ws" apply -- "$cases_dir/$c/fix.patch"; then
        echo "FAIL $c: fix.patch does not apply" >&2
        return 1
    fi
    if check "$c" "$ws" "$work/$c-fixed.log"; then
        echo "ok $c"
        return 0
    else
        echo "FAIL $c: hidden check fails with fix.patch" >&2
        tail -n 30 "$work/$c-fixed.log" >&2
        return 1
    fi
}

verify() {
    cases=$(all_cases)
    while [ $# -gt 0 ]; do
        case $1 in
        --cases) cases=$(split_csv "$2"); shift 2 ;;
        *) die "verify: unknown argument $1" ;;
        esac
    done
    check_cases "$cases"
    # Verify distinct package names so cases cannot collide in the shared CARGO_TARGET_DIR.
    seen_pkgs=""
    for c in $cases; do
        pkg=$(sed -n 's/^name = "\(.*\)"/\1/p' "$cases_dir/$c/repo/Cargo.toml" | head -n 1)
        [ -n "$pkg" ] || die "verify: missing package name in $c/repo/Cargo.toml"
        case " $seen_pkgs " in
        *" $pkg "*) die "verify: duplicate package name '$pkg' (case $c)" ;;
        esac
        seen_pkgs="$seen_pkgs $pkg"
    done
    work=$(mktemp -d "${TMPDIR:-/tmp}/agent-eval-verify.XXXXXX")
    pids=""
    cleanup_verify() {
        for pid in $pids; do
            kill "$pid" 2>/dev/null || true
        done
        rm -rf -- "$work"
    }
    trap cleanup_verify EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    export CARGO_TARGET_DIR="$work/target"

    jobs=${EVAL_VERIFY_JOBS:-4}
    case $jobs in '' | *[!0-9]* | 0) die "EVAL_VERIFY_JOBS takes a positive integer" ;; esac

    # Distribute cases across up to $jobs workers in reverse order so long-running
    # cases (tier-hang, tokio-lost-sender) start immediately and overlap with the
    # rest while Cargo serializes compilation via its lock.
    rev_cases=$(printf '%s\n' $cases | sed -n '1!G;h;$p')
    i=0
    for c in $rev_cases; do
        slot=$((i % jobs))
        printf '%s\n' "$c" >>"$work/worker-$slot.list"
        i=$((i + 1))
    done

    slot=0
    while [ "$slot" -lt "$jobs" ]; do
        list="$work/worker-$slot.list"
        if [ -f "$list" ]; then
            (
                while IFS= read -r c; do
                    if verify_case "$c" >"$work/$c.out" 2>"$work/$c.err"; then
                        echo 0 >"$work/$c.status"
                    else
                        echo 1 >"$work/$c.status"
                    fi
                done <"$list"
            ) &
            pids="$pids $!"
        fi
        slot=$((slot + 1))
    done

    for pid in $pids; do
        wait "$pid" || true
    done

    bad=0
    for c in $cases; do
        [ -s "$work/$c.out" ] && cat -- "$work/$c.out"
        [ -s "$work/$c.err" ] && cat -- "$work/$c.err" >&2
        if [ "$(cat -- "$work/$c.status" 2>/dev/null || echo 1)" -ne 0 ]; then
            bad=1
        fi
    done
    exit "$bad"
}

# stage_field STAGE KEY: a `key=value` line of stages/STAGE/stage.conf.
stage_field() {
    sed -n "s/^$2=//p" "$stages_dir/$1/stage.conf"
}

all_stages() {
    for d in "$stages_dir"/*/; do
        basename "$d"
    done
}

# build_stage STAGE: build ferros and ferros-mcp at the stage's commit (plus
# its patch) in a throwaway worktree, and sign ferros.
build_stage() {
    src="$work/$1"
    git -C "$repo" worktree add -q --detach "$src" "$(stage_field "$1" commit)"
    patch=$(stage_field "$1" patch)
    [ -z "$patch" ] || git -C "$src" apply -- "$stages_dir/$1/$patch"
    cargo build -q -j "${EVAL_BUILD_JOBS:-4}" --manifest-path "$src/Cargo.toml" \
        --target-dir "$src/target" -p ferros -p ferros-mcp
    mkdir -p -- "$stage_bins/$1"
    for b in ferros ferros-mcp; do
        cp -- "$src/target/debug/$b" "$stage_bins/$1/$b.new"
        mv -f -- "$stage_bins/$1/$b.new" "$stage_bins/$1/$b"
    done
    codesign -s - -f --entitlements "$repo/crates/ferros-macos/ferros.entitlements" \
        "$stage_bins/$1/ferros" 2>/dev/null
    git -C "$src" rev-parse HEAD >"$stage_bins/$1/commit"
    echo "built $1"
}

build_stages() {
    if [ $# -gt 0 ]; then stages=$(split_csv "$1"); else stages=$(all_stages); fi
    for s in $stages; do
        [ -f "$stages_dir/$s/stage.conf" ] || die "unknown stage: $s"
    done
    work=$(mktemp -d "${TMPDIR:-/tmp}/agent-eval-stages.XXXXXX")
    trap 'for s in $stages; do git -C "$repo" worktree remove --force "$work/$s" 2>/dev/null || true; done; rm -rf -- "$work"' EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    pids=""
    for s in $stages; do
        (trap - EXIT; build_stage "$s") &
        pids="$pids $!"
    done
    bad=0
    for pid in $pids; do
        wait "$pid" || bad=1
    done
    exit "$bad"
}

case ${1:-} in
build-stages) shift; build_stages "$@" ;;
verify) shift; verify "$@" ;;
list) all_cases; exit 0 ;;
esac

runs=1
cases=$(all_cases)
arms=$(printf "with\nwithout\n")
agent=claude
timeout_s=1200
out=""
keep=0
jobs=1
debugger_prompt=0
resume=0
while [ $# -gt 0 ]; do
    case $1 in
    --runs) runs=$2; shift 2 ;;
    --cases) cases=$(split_csv "$2"); shift 2 ;;
    --arms) arms=$(split_csv "$2"); shift 2 ;;
    --agent) agent=$2; shift 2 ;;
    --model) export EVAL_MODEL="$2"; shift 2 ;;
    --effort) export EVAL_EFFORT="$2"; shift 2 ;;
    --timeout) timeout_s=$2; shift 2 ;;
    --out) out=$2; shift 2 ;;
    --keep) keep=1; shift ;;
    --jobs) jobs=$2; shift 2 ;;
    --debugger-prompt) debugger_prompt=1; shift ;;
    --resume) resume=1; shift ;;
    -h | --help) sed -n '2,26p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument $1 (run.sh --help)" ;;
    esac
done
case $runs in '' | *[!0-9]* | 0) die "--runs takes a positive integer" ;; esac
case $timeout_s in '' | *[!0-9]* | 0) die "--timeout takes a positive number of seconds" ;; esac
case $jobs in '' | *[!0-9]* | 0) die "--jobs takes a positive integer" ;; esac
check_cases "$cases"
stage_arms=""
for a in $arms; do
    case $a in
    with | without) ;;
    *-cli | *-mcp)
        s=${a%-*}
        [ -f "$stages_dir/$s/stage.conf" ] || die "unknown arm: $a (no stage $s)"
        [ -x "$stage_bins/$s/ferros" ] && [ -x "$stage_bins/$s/ferros-mcp" ] ||
            die "stage $s is not built (run.sh build-stages $s)"
        stage_arms="$stage_arms $a"
        ;;
    *) die "unknown arm: $a (with, without, <stage>-cli, <stage>-mcp)" ;;
    esac
done
case $agent in
*/*) adapter=$agent ;;
*) adapter="$here/agents/$agent.sh" ;;
esac
[ -x "$adapter" ] || die "no agent adapter at $adapter"
[ -f "$skill_dir/SKILL.md" ] || die "no skill at $skill_dir"
command -v jq >/dev/null || die "jq not found"

out=${out:-"$repo/target/agent-eval/$(date -u +%Y%m%dT%H%M%SZ)"}
if [ "$resume" -eq 1 ]; then
    [ -s "$out/results.jsonl" ] && [ -s "$out/meta.json" ] || die "$out has no run to resume"
else
    [ ! -e "$out/results.jsonl" ] || die "$out already holds results; pass another --out or --resume"
fi
mkdir -p -- "$out/runs"
out=$(CDPATH='' cd -- "$out" && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/agent-eval.XXXXXX")
work_real=$(CDPATH='' cd -- "$work" && pwd -P)
worker_pids=""
cleanup_run() {
    for pid in $worker_pids; do
        pkill -TERM -P "$pid" 2>/dev/null || true
        kill "$pid" 2>/dev/null || true
    done
    rm -rf -- "$work"
}
trap cleanup_run EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

ferros_path=$(command -v ferros || true)
ferros_version=""
if [ -n "$ferros_path" ]; then
    ferros_version=$(ferros --version 2>&1 | head -n 1 || true)
fi
stages_json='{}'
for a in $stage_arms; do
    s=${a%-*}
    stages_json=$(printf '%s' "$stages_json" | jq -c \
        --arg s "$s" --arg commit "$(cat "$stage_bins/$s/commit")" \
        --arg patch "$(stage_field "$s" patch)" --arg mask "$(stage_field "$s" mask)" \
        --arg hidden "$(stage_field "$s" hide_mcp_tools)" --arg against "$(stage_field "$s" against)" \
        --arg ferros "$(shasum -a 256 "$stage_bins/$s/ferros" | cut -d' ' -f1)" \
        --arg skill "$(shasum -a 256 "$stages_dir/$s/SKILL.md" | cut -d' ' -f1)" \
        '.[$s] = {commit: $commit, patch: $patch, mask: $mask, hide_mcp_tools: $hidden, against: $against, ferros_sha256: $ferros, skill_sha256: $skill}')
done
jq -n \
    --argjson stages "$stages_json" \
    --argjson jobs "$jobs" \
    --argjson debugger_prompt "$debugger_prompt" \
    --arg api_base "$([ -n "${ANTHROPIC_BASE_URL:-}" ] && echo custom || echo default)" \
    --arg started "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
    --arg commit "$(git -C "$repo" rev-parse HEAD 2>/dev/null || echo unknown)" \
    --arg dirty "$(git -C "$repo" status --porcelain 2>/dev/null | head -n 1)" \
    --arg skill_sha256 "$(shasum -a 256 "$skill_dir/SKILL.md" | cut -d' ' -f1)" \
    --arg agent "$agent" \
    --arg agent_version "$("$adapter" version 2>&1 | head -n 1 || true)" \
    --arg model "${EVAL_MODEL:-}" \
    --arg effort "${EVAL_EFFORT:-}" \
    --arg ferros_path "$ferros_path" \
    --arg ferros_version "$ferros_version" \
    --arg host "$(uname -sm)" \
    --argjson runs "$runs" \
    --argjson timeout_s "$timeout_s" \
    --arg cases "$cases" \
    --arg arms "$arms" \
    '{started: $started, ferros_commit: $commit, ferros_tree_dirty: ($dirty != ""),
      skill_sha256: $skill_sha256, agent: $agent, agent_version: $agent_version,
      model: $model, effort: $effort, ferros_path: $ferros_path, ferros_version: $ferros_version,
      host: $host, runs: $runs, timeout_s: $timeout_s, jobs: $jobs,
      debugger_prompt: ($debugger_prompt == 1), api_base: $api_base, stages: $stages,
      cases: ($cases | split("\n") | map(select(. != ""))),
      arms: ($arms | split("\n") | map(select(. != "")))}' >"$work/meta.json"
if [ "$resume" -eq 1 ]; then
    # What decides a result must match; the harness commit and the number of
    # jobs may differ, so each resume is recorded.
    same='{skill_sha256, agent, agent_version, model, effort, runs, timeout_s, debugger_prompt, api_base, stages, cases, arms}'
    [ "$(jq -cS "$same" "$out/meta.json")" = "$(jq -cS "$same" "$work/meta.json")" ] ||
        die "--resume: the arguments, agent, skill or stages differ from $out/meta.json"
    jq --slurpfile now "$work/meta.json" --argjson kept "$(wc -l <"$out/results.jsonl")" \
        '.resumed = (.resumed // []) + [$now[0] | {started, ferros_commit, ferros_tree_dirty, jobs, rows_kept: $kept}]' \
        "$out/meta.json" >"$work/meta.merged"
    cp -- "$work/meta.merged" "$out/meta.json"
else
    cp -- "$work/meta.json" "$out/meta.json"
fi
echo "agent-eval: writing to $out"

# The ferros on PATH in the MCP arms.
mkdir -p -- "$work/no-ferros"
printf '#!/bin/sh\necho "ferros: use the ferros MCP tools instead" >&2\nexit 127\n' >"$work/no-ferros/ferros"
chmod +x "$work/no-ferros/ferros"

# An agent may run `pkill -f ferros`, which would match the other workers, their
# agents and any debugger the user has open. The sandbox lets it signal only
# processes of its own run.
cat >"$work/isolate" <<'EOF'
#!/bin/sh
[ "$(uname -s)" = Darwin ] || exec "$@"
exec sandbox-exec -p '(version 1)(allow default)(deny signal)(allow signal (target same-sandbox))' "$@"
EOF
chmod +x "$work/isolate"

# stop_leftovers DIR: kill what the agent left running in its workspace, such
# as a debugger in the background or a program that hangs. DIR is the resolved
# path from before the agent ran, which may have deleted it since; anything not
# below this run's work directory is refused, because an empty DIR would match
# every process.
stop_leftovers() {
    case $1 in
    "$work_real"/?*) ;;
    *) echo "agent-eval: not stopping processes under '$1'" >&2; return 0 ;;
    esac
    if [ -d /proc/self ]; then
        for p in /proc/[0-9]*; do
            echo "${p#/proc/} $(readlink "$p/cwd" 2>/dev/null || true)"
        done
    else
        lsof -a -u "$(id -u)" -d cwd -Fpn 2>/dev/null |
            awk '/^p/ { pid = substr($0, 2) } /^n/ { print pid, substr($0, 2) }'
    fi | dir=$1 awk '
        { path = substr($0, index($0, " ") + 1) "/" }
        index(path, ENVIRON["dir"] "/") == 1 { print $1 }' |
        while read -r pid; do kill -KILL "$pid" 2>/dev/null || true; done
}

# run_one CASE ARM N: one agent run, its check, and its row in results.jsonl.
run_one() {
    c=$1 arm=$2 n=$3
    dir="$out/runs/$c/$arm/$n"
    mkdir -p -- "$dir"
    ws="$work/$c-$arm-$n/$(sed -n 's/^name = "\(.*\)"/\1/p' "$cases_dir/$c/repo/Cargo.toml" | head -n 1)"
    copy_case "$c" "$ws"
    ws_real=$(CDPATH='' cd -- "$ws" && pwd -P)

    # What the arm adds: a skill, a ferros on PATH, or an MCP server.
    skill="" stage="" interface=cli mask="" run_path=$PATH
    case $arm in
    with) skill=$skill_dir ;;
    without) ;;
    *-cli)
        stage=${arm%-cli}
        skill="$stages_dir/$stage"
        run_path="$stage_bins/$stage:$PATH"
        ;;
    *-mcp)
        stage=${arm%-mcp}
        interface=mcp
        # The MCP arms measure the MCP tools alone: a ferros in the shell
        # would be a second, unmeasured route.
        run_path="$work/no-ferros:$PATH"
        ;;
    esac
    hidden_tools=""
    if [ -n "$stage" ]; then
        mask=$(stage_field "$stage" mask)
        [ "$interface" = cli ] || hidden_tools=$(stage_field "$stage" hide_mcp_tools)
    fi
    if [ -n "$skill" ]; then
        for d in .claude .agents; do
            mkdir -p -- "$ws/$d/skills/ferros-debug"
            cp -- "$skill/SKILL.md" "$ws/$d/skills/ferros-debug/"
        done
    fi
    # ferros caches debug info by UUID, and two runs of one case build binaries
    # with the same UUID, so a shared cache names another run's sources (#1369).
    cache="$work/$c-$arm-$n/cache"
    mkdir -p -- "$cache"
    mcp_config=""
    if [ "$interface" = mcp ]; then
        mcp_config="$work/$c-$arm-$n/mcp.json"
        jq -n --arg mcp "$stage_bins/$stage/ferros-mcp" --arg ferros "$stage_bins/$stage/ferros" --arg cache "$cache" \
            '{mcpServers: {ferros: {command: $mcp, args: ["--ferros", $ferros], env: {XDG_CACHE_HOME: $cache}}}}' >"$mcp_config"
    fi
    {
        cat -- "$cases_dir/$c/prompt.md"
        printf '\n%s\n' "$(cat -- "$here/prompt-footer.md")"
        [ "$debugger_prompt" -eq 0 ] || printf '\n%s\n' "$(cat -- "$here/prompt-debugger.md")"
    } >"$dir/prompt.md"

    echo "agent-eval: run $n/$runs $c ($arm)"
    start=$(date +%s)
    status=0
    EVAL_CASE_DIR="$cases_dir/$c" EVAL_MCP_CONFIG="$mcp_config" EVAL_MASK_KEEP="$mask" \
        EVAL_HIDE_MCP_TOOLS="$hidden_tools" \
        XDG_CACHE_HOME="$cache" PATH="$run_path" timeout "$timeout_s" \
        "$work/isolate" "$adapter" run "$ws" "$dir/prompt.md" >"$dir/transcript.jsonl" 2>"$dir/agent.stderr" || status=$?
    end=$(date +%s)
    stop_leftovers "$ws_real" || true

    git -C "$ws" add -A
    git -C "$ws" diff --cached HEAD >"$dir/diff.patch"
    fixed=false
    if check "$c" "$ws" "$dir/check.log"; then
        fixed=true
    fi
    metrics=$("$adapter" metrics "$dir/transcript.jsonl" 2>"$dir/metrics.stderr" || echo '{}')
    [ -n "$metrics" ] || metrics='{}'
    printf '%s\n' "$metrics" | jq -c \
        --arg case "$c" --arg arm "$arm" --argjson run "$n" \
        --argjson fixed "$fixed" --argjson exit_status "$status" \
        --argjson wall_s "$((end - start))" \
        --argjson want_skill "$([ -n "$skill" ] && echo true || echo false)" \
        --argjson want_mcp "$([ "$interface" = mcp ] && echo true || echo false)" \
        --argjson diff_lines "$(grep -c '^[+-][^+-]' "$dir/diff.patch" || true)" \
        '{case: $case, arm: $arm, run: $run, fixed: $fixed,
          timed_out: ($exit_status == 124), exit_status: $exit_status, wall_s: $wall_s,
          diff_lines: $diff_lines}
         + .
         + {valid: (.skills_visible == $want_skill
                    and (($want_mcp | not) or .mcp_visible == true)
                    and ($exit_status == 124 or .is_error != true))}' \
        >"$dir/result.json"
    cat -- "$dir/result.json" >>"$out/results.jsonl"
    if [ "$keep" -eq 1 ]; then
        mkdir -p -- "$dir/workspace"
        rm -rf -- "$ws/target"
        cp -R -- "$ws/." "$dir/workspace/"
    fi
    # A process that left the workspace may still be writing here; the exit
    # trap removes what is left.
    rm -rf -- "${work:?}/$c-$arm-$n" || true
}

# Neighbours in the queue are different cases, so agents running at the same
# time rarely see each other's processes under the same name. Each block of
# the queue holds every case once and shifts which arm each case gets.
n=1
while [ "$n" -le "$runs" ]; do
    # Alternate arm order between runs so neither arm always goes first.
    order=$arms
    if [ $((n % 2)) -eq 0 ]; then
        order=$(printf '%s\n' $arms | sed -n '1!G;h;$p')
    fi
    printf '%s\n' $order | awk -v cases="$(printf '%s ' $cases)" -v n="$n" '
        { arm[NR - 1] = $1 }
        END {
            count = split(cases, c, " ")
            for (k = 0; k < NR; k++)
                for (i = 1; i <= count; i++) print c[i], arm[(k + i - 1) % NR], n
        }' >>"$work/queue.all"
    n=$((n + 1))
done
if [ "$resume" -eq 1 ]; then
    jq -r '"\(.case) \(.arm) \(.run)"' "$out/results.jsonl" >"$work/done"
    grep -vxFf "$work/done" "$work/queue.all" >"$work/queue" || true
else
    cp -- "$work/queue.all" "$work/queue"
fi

# Each worker walks the queue and takes every run no other worker has claimed.
# A claim is a file the shell creates exclusively (noclobber). It was a mkdir,
# but on a Linux CI runner two workers got the same run.
worker() {
    i=0
    while read -r qc qarm qn; do
        i=$((i + 1))
        (set -C && : >"$work/claim-$i") 2>/dev/null || continue
        run_one "$qc" "$qarm" "$qn" </dev/null
    done <"$work/queue"
}
j=0
while [ "$j" -lt "$jobs" ]; do
    (trap - EXIT INT TERM; worker) &
    worker_pids="$worker_pids $!"
    j=$((j + 1))
done
failed=0
for pid in $worker_pids; do
    wait "$pid" || failed=1
done
worker_pids=""
[ "$failed" -eq 0 ] || die "a worker failed; partial results in $out"

sh "$here/summarize.sh" "$out" >"$out/summary.md"
echo "agent-eval: done; $out/summary.md"
cat -- "$out/summary.md"
