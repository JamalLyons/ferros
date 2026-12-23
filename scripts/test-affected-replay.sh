#!/bin/sh
# Would `just test-affected` have caught it? Replays changes that are known to make tests fail
# (scripts/test-affected-sample/) and checks that each failing test is in the selection.
# Usage: just test-affected-replay [--map FILE] [--table FILE] [--verbose]
#
#   --map FILE    the engine map to use (default: the one `just test-affected` would use at HEAD)
#   --table FILE  another version of scripts/test-affected.sh, to compare
#   --verbose     print every case: what was selected and what it cost
#
# Prints, for each kind of case, the failures missed and the share of test CPU skipped, and
# exits 1 when any failure was missed. CPU per test comes from `just test-times`
# (target/test-times/test-times.json), run on an idle machine; ferros-lints is left out, as
# test-affected leaves it out. No test runs: about a minute, plus the test build.
#
# The sample, one JSON object per line:
#   mutants.jsonl  {"name", "base", "diff", "failed"}: a mutation of the engine at commit
#                  "base" (`git apply --unidiff-zero`) and the test modules in which a full run
#                  failed, as "<binary id> <module>::" or "<binary id> <test>"
#   prs.jsonl      {"name", "commit", "failed"}: a merged pull request and the integration
#                  tests it added, which by the rule in AGENTS.md fail without it. Only its
#                  changes under crates/*/src are replayed: its own tests would select themselves.
# To add a miss that `just check` reported, append a case. A test that no longer exists is
# ignored.
set -eu

root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$root"
map="" table=scripts/test-affected.sh verbose=0
while [ $# -gt 0 ]; do
    case "$1" in
        --map) map=$2 && shift 2 ;;
        --table) table=$2 && shift 2 ;;
        --verbose) verbose=1 && shift ;;
        *) echo "usage: just test-affected-replay [--map FILE] [--table FILE] [--verbose]" >&2 && exit 2 ;;
    esac
done
times=${CARGO_TARGET_DIR:-target}/test-times/test-times.json
[ -f "$times" ] || { echo "test-affected-replay: $times is missing; run \`just test-times\` first" >&2 && exit 2; }
if [ -z "$map" ]; then
    map=$(sh scripts/test-affected-engine.sh --map HEAD)
    case "$map" in "all "*) echo "test-affected-replay: ${map#all }" >&2 && exit 2 ;; esac
fi
map=$(CDPATH='' cd -- "$(dirname -- "$map")" && pwd -P)/${map##*/}

work=$(mktemp -d "${TMPDIR:-/tmp}/test-affected-replay.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM

# ---- Plan each case in a scratch clone ----

lanes=4
cat scripts/test-affected-sample/*.jsonl | jq -c . >"$work/cases"
echo "Replaying $(wc -l <"$work/cases" | tr -d ' ') changes"

# replay LANE: every fourth case, in a clone of its own.
replay() {
    clone=$work/clone$1
    g() { git -C "$clone" -c user.name=replay -c user.email=replay@example.invalid -c commit.gpgsign=false "$@"; }
    git clone -q --shared --no-checkout "$root" "$clone"
    awk -v lane="$1" -v lanes="$lanes" 'NR % lanes == lane' "$work/cases" | while IFS= read -r case; do
        base=$(printf '%s\n' "$case" | jq -r '.base // (.commit + "^1")')
        commit=$(printf '%s\n' "$case" | jq -r '.commit // ""')
        base=$(git rev-parse --verify -q "$base^{commit}") ||
            { echo "test-affected-replay: a sample commit is missing; fetch the full history" >&2 && exit 2; }
        g checkout -q --force --detach "$base"
        # The scripts under test go into the base, so that they are not part of the change.
        cp "$table" "$clone/scripts/test-affected.sh"
        cp scripts/test-affected-engine.sh scripts/rust-lines.awk scripts/rust-uses.awk "$clone/scripts/"
        g add scripts
        g commit -q --no-verify --allow-empty -m base
        if [ -n "$commit" ]; then
            git diff --binary --no-renames "$base" "$commit" -- 'crates/*/src/*' ':!crates/ferros-tests' >"$clone.patch"
        else
            printf '%s\n' "$case" | jq -r .diff >"$clone.patch"
        fi
        g apply --whitespace=nowarn --unidiff-zero "$clone.patch"
        # A case newer than the map gets what `just test-affected` would do with it at any age;
        # for an older case the map is used as it is.
        recorded=${map##*/}
        recorded=${recorded%.map}
        if git merge-base --is-ancestor "$recorded" "$base" 2>/dev/null; then
            mkdir -p "$clone/.git/ferros/test-affected"
            cp "$map" "$clone/.git/ferros/test-affected/"
            plan=$(FERROS_TEST_AFFECTED_MAX_DRIFT=100000 sh "$clone/scripts/test-affected.sh" --plan HEAD)
        else
            plan=$(FERROS_TEST_AFFECTED_MAP=$map sh "$clone/scripts/test-affected.sh" --plan HEAD)
        fi
        g clean -qfd
        printf '%s\n' "$plan" | jq -Rs --argjson case "$case" '
            def term(prefix): split("\n") | map(select(startswith(prefix)) | ltrimstr(prefix)) | first;
            {name: $case.name, kind: (if $case.commit then "pull requests" else "mutants" end),
             failed: $case.failed, why: term("full suites: "), unit: term("unit: "), integration: term("integration: ")}
        ' >>"$clone.plans"
    done
}
lane=0 pids=""
while [ "$lane" -lt "$lanes" ]; do
    replay "$lane" &
    pids="$pids $!"
    lane=$((lane + 1))
done
for pid in $pids; do wait "$pid"; done
cat "$work"/clone*.plans >"$work/plans"
[ "$(jq -s length "$work/plans")" = "$(wc -l <"$work/cases" | tr -d ' ')" ] ||
    { echo "test-affected-replay: not every case was planned" >&2 && exit 2; }

# ---- Expand each distinct filterset to its tests ----

cat >"$work/expand" <<'EXPAND'
#!/bin/sh
# expand OUT SUITE FILTERSET: writes {"key", "tests"}.
set -eu
out=$1 suite=$2 set=$3
if [ "$suite" = unit ]; then
    set -- --workspace --exclude ferros-tests --exclude ferros-fixtures --all-features
else
    set -- -p ferros-tests
fi
case "$set" in
    none) filter="none()" ;;
    all) filter="all()" ;;
    *) filter=$set ;;
esac
cargo nextest list --cargo-quiet "$@" --message-format json -E "$filter" 2>/dev/null | jq -c --arg key "$suite $set" '
    {key: $key, tests: [."rust-suites"[] | ."binary-id" as $b | .testcases | to_entries[]
        | select(.value."filter-match".status == "matches") | "\($b) \(.key)"]}' >"$out"
EXPAND
chmod +x "$work/expand"
mkdir "$work/sets"
# First alone, so that the builds and signatures are done before the parallel listings.
FERROS_RUNNER_SKIP=1
export FERROS_RUNNER_SKIP
"$work/expand" "$work/sets/all-unit" unit all
"$work/expand" "$work/sets/all-integration" integration all
jq -r '"unit", .unit, "integration", .integration' "$work/plans" | paste - - | sort -u |
    grep -v '	all$' | awk -F '\t' -v dir="$work/sets/" '{ printf "%s%d%c%s%c%s%c", dir, NR, 0, $1, 0, $2, 0 }' |
    xargs -0 -P 6 -n 3 "$work/expand"

# ---- Compare ----

cat "$work/sets"/* >"$work/sets.jsonl"
jq -rn --argjson verbose "$verbose" --slurpfile plans "$work/plans" --slurpfile times "$times" --slurpfile sets "$work/sets.jsonl" '
    def percent: . * 1000 | round / 10 | "\(.)%";
    ($times[0].tests | map(select(.binary | startswith("ferros-lints") | not) | {key: "\(.binary) \(.test)", value: .cpu_s})
        | from_entries) as $cpu
    | ($cpu | add) as $total
    | ($sets | map({key, value: (.tests | map({key: ., value: true}) | from_entries)}) | from_entries) as $selected
    | ($selected["unit all"] + $selected["integration all"]) as $every
    | [$plans[] | . as $plan
        | ($selected["unit \(.unit)"] + $selected["integration \(.integration)"]) as $run
        | . + {
            # A module prefix stands for all of its tests.
            missed: [.failed[] | . as $f | if $every[$f] then select($run[$f] | not)
                elif endswith("::") then ($every | keys_unsorted[] | select(startswith($f)) | select($run[.] | not)) else empty end] | unique,
            skipped: (1 - (($run | keys_unsorted | map($cpu[.] // 0) | add // 0) / $total))
        }]
    | (if $verbose == 1 then .[] | "\(.skipped | percent) skipped, \(.missed | length) missed: \(.name)" + (if .why then " [full: \(.why)]" else "" end) else empty end),
      (.[] | select(.missed != []) | "MISSED by \(.name):", "  \(.missed[])"),
      (group_by(.kind)[] | "\(.[0].kind): \(length) changes, \(map(select(.missed != [])) | length) with a missed failure, "
        + "\(map(.skipped) | add / length | percent) of test CPU skipped on average, "
        + "\(map(select(.why)) | length) ran everything"),
      (if any(.missed != []) then "status 1" else "status 0" end)
' >"$work/report"
sed '$d' "$work/report"
exit "$(sed -n '$s/^status //p' "$work/report")"
