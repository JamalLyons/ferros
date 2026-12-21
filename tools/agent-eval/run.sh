#!/usr/bin/env sh
# Agent eval harness: the same Rust bugs, solved by a coding agent with and
# without the ferros-debug skill. One command runs every case in every arm,
# keeps every transcript, and writes results.jsonl and summary.md from what
# the runs produced. See tools/agent-eval/README.md.
#
# Usage:
#   run.sh [--runs N] [--cases a,b] [--arms with,without] [--agent NAME|PATH]
#          [--model M] [--effort E] [--timeout SECS] [--out DIR] [--keep]
#   run.sh verify [--cases a,b]   each case's hidden check fails on the bug
#                                 and passes with its fix.patch; no agent
#   run.sh list                   print the case names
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

case ${1:-} in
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
    -h | --help) sed -n '2,18p' "$0" | sed 's/^# \{0,1\}//'; exit 0 ;;
    *) die "unknown argument $1 (run.sh --help)" ;;
    esac
done
case $runs in '' | *[!0-9]* | 0) die "--runs takes a positive integer" ;; esac
case $timeout_s in '' | *[!0-9]* | 0) die "--timeout takes a positive number of seconds" ;; esac
check_cases "$cases"
for a in $arms; do
    case $a in with | without) ;; *) die "unknown arm: $a (with, without)" ;; esac
done
case $agent in
*/*) adapter=$agent ;;
*) adapter="$here/agents/$agent.sh" ;;
esac
[ -x "$adapter" ] || die "no agent adapter at $adapter"
[ -f "$skill_dir/SKILL.md" ] || die "no skill at $skill_dir"
command -v jq >/dev/null || die "jq not found"

out=${out:-"$repo/target/agent-eval/$(date -u +%Y%m%dT%H%M%SZ)"}
[ ! -e "$out/results.jsonl" ] || die "$out already holds results; pass another --out"
mkdir -p -- "$out/runs"
out=$(CDPATH='' cd -- "$out" && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/agent-eval.XXXXXX")
trap 'rm -rf -- "$work"' EXIT INT TERM

ferros_path=$(command -v ferros || true)
ferros_version=""
if [ -n "$ferros_path" ]; then
    ferros_version=$(ferros --version 2>&1 | head -n 1 || true)
fi
jq -n \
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
      host: $host, runs: $runs, timeout_s: $timeout_s,
      cases: ($cases | split("\n") | map(select(. != ""))),
      arms: ($arms | split("\n") | map(select(. != "")))}' >"$out/meta.json"
echo "agent-eval: writing to $out"

n=1
while [ "$n" -le "$runs" ]; do
    # Alternate arm order between runs so neither arm always goes first.
    order=$arms
    if [ $((n % 2)) -eq 0 ]; then
        order=$(printf '%s\n' $arms | sed -n '1!G;h;$p')
    fi
    for c in $cases; do
        for arm in $order; do
            dir="$out/runs/$c/$arm/$n"
            mkdir -p -- "$dir"
            ws="$work/$c-$arm-$n/$(basename -- "$(sed -n 's/^name = "\(.*\)"/\1/p' "$cases_dir/$c/repo/Cargo.toml" | head -n 1)")"
            copy_case "$c" "$ws"
            if [ "$arm" = with ]; then
                mkdir -p -- "$ws/.claude/skills" "$ws/.agents/skills"
                cp -R -- "$skill_dir" "$ws/.claude/skills/"
                cp -R -- "$skill_dir" "$ws/.agents/skills/"
            fi
            {
                cat -- "$cases_dir/$c/prompt.md"
                printf '\n%s\n' "$(cat -- "$here/prompt-footer.md")"
            } >"$dir/prompt.md"

            echo "agent-eval: run $n/$runs $c ($arm)"
            start=$(date +%s)
            status=0
            EVAL_CASE_DIR="$cases_dir/$c" timeout "$timeout_s" \
                "$adapter" run "$ws" "$dir/prompt.md" >"$dir/transcript.jsonl" 2>"$dir/agent.stderr" || status=$?
            end=$(date +%s)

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
                --argjson diff_lines "$(grep -c '^[+-][^+-]' "$dir/diff.patch" || true)" \
                '{case: $case, arm: $arm, run: $run, fixed: $fixed,
                  timed_out: ($exit_status == 124), exit_status: $exit_status, wall_s: $wall_s,
                  diff_lines: $diff_lines}
                 + .
                 + {valid: (.skills_visible as $v
                            | if $v == null then false
                              elif $arm == "with" then $v else ($v | not) end)}' \
                >>"$out/results.jsonl"
            tail -n 1 "$out/results.jsonl" >"$dir/result.json"
            if [ "$keep" -eq 1 ]; then
                mkdir -p -- "$dir/workspace"
                rm -rf -- "$ws/target"
                cp -R -- "$ws/." "$dir/workspace/"
            fi
            rm -rf -- "$work/$c-$arm-$n"
        done
    done
    n=$((n + 1))
done

sh "$here/summarize.sh" "$out" >"$out/summary.md"
echo "agent-eval: done; $out/summary.md"
cat -- "$out/summary.md"
