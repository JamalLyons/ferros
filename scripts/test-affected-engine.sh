#!/bin/sh
# Which tests can a change to the engine's sources affect? Answers for scripts/test-affected.sh
# from the newest usable map recorded by `just test-affected-map`: for every engine function,
# the test areas that reached it.
# Usage: sh scripts/test-affected-engine.sh MERGE_BASE PATH...
#        sh scripts/test-affected-engine.sh --map MERGE_BASE   print the map it would use
#
# Prints one test area per line, or the single line `all <reason>` when the map cannot say:
#   - no map was recorded at an ancestor of MERGE_BASE, or it is outdated: more than
#     FERROS_TEST_AFFECTED_MAX_DRIFT (default below) merges since changed what it recorded
#     (a map 20 merges old missed nothing in the replay sample but skipped half as much; #1383)
#   - a type, constant, attribute, macro or `const fn` was edited: none of them shows up in
#     coverage, at least not where it matters. Of the attributes, `allow`, `expect`, `must_use`
#     and `doc` do not count, and a derive counts when an existing type loses a trait
#   - a trait method was added to or removed from an existing impl, or a Drop or Deref impl
#     changed: untouched callers then run something else
#   - a changed function is one the map does not know
# New items, struct fields and enum variants select nothing by themselves: the code compiled
# without them, so only other changed lines can use them. A new `pub` function and an import
# that gives an unchanged line's name another meaning select every area that reached the file.
# Known gap: a new method that is not `pub` can shadow a trait method for unchanged callers.
# An integration area whose tests changed after the map was recorded is always printed.
#
# FERROS_TEST_AFFECTED_MAP names a map file to use as it is, without the age checks
# (scripts/test-affected-replay.sh).
#
# Areas: a module of tests/native (`native:stepping`, `native:tui::launcher`), or a nextest
# binary id (`ferros-core`, `ferros-tests::portable`).
set -eu

max_drift=${FERROS_TEST_AFFECTED_MAX_DRIFT:-20}
engine="crates/ferros-core/src crates/ferros-macos/src crates/ferros-controller/src crates/ferros-sdk/src crates/ferros-utils/src"
tests=crates/ferros-tests

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
cd "$script_dir/.."

all() {
    echo "all $1"
    exit 0
}

map_only=0
[ "${1:-}" != --map ] || { map_only=1 && shift; }
merge_base=$1
shift

# ---- Choose a map ----

map=${FERROS_TEST_AFFECTED_MAP:-} edited=""
if [ -z "$map" ]; then
    best=""
    for file in "$(git rev-parse --git-common-dir)"/ferros/test-affected/*.map; do
        [ -f "$file" ] || continue
        commit=${file##*/}
        commit=${commit%.map}
        git merge-base --is-ancestor "$commit" "$merge_base" 2>/dev/null || continue
        # shellcheck disable=SC2086 # $engine is a list of paths without spaces
        drift=$(git rev-list --count --first-parent "$commit..$merge_base" -- $engine "$tests/src" "$tests/fixtures")
        if [ -z "$best" ] || [ "$drift" -lt "$best" ]; then
            best=$drift map=$file recorded=$commit
        fi
    done
    [ -n "$map" ] || all "no engine map; record one with \`just test-affected-map\`"
    [ "$best" -le "$max_drift" ] ||
        all "the engine map is $best merges old; record a new one with \`just test-affected-map\`"
    edited=$(git diff --name-only --no-renames "$recorded" "$merge_base" -- "$tests/tests")
fi
[ "$(head -n 1 "$map")" = "test-affected map 1" ] || all "$map is not a version 1 map"
[ "$map_only" = 0 ] || { echo "$map" && exit 0; }

# ---- Changed lines to areas ----

work=$(mktemp -d "${TMPDIR:-/tmp}/test-affected.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
trap 'exit 130' INT TERM

# Per path N: its name, both versions' line classes, the diff, the imports that differ and the
# new version's words.
n=0
for path; do
    n=$((n + 1))
    echo "$path" >"$work/$n.path"
    : >"$work/old.rs"
    : >"$work/new.rs"
    if git cat-file -e "$merge_base:$path" 2>/dev/null; then
        git show "$merge_base:$path" >"$work/old.rs"
    elif [ ! -f "$path" ]; then
        all "$path is in neither version"
    fi
    [ ! -f "$path" ] || cat "$path" >"$work/new.rs"
    # `git diff --no-index` exits 1 when the files differ.
    git diff --no-index --no-ext-diff --no-color -U0 "$work/old.rs" "$work/new.rs" >"$work/$n.diff" || [ $? = 1 ]
    [ -s "$work/$n.diff" ] || all "$path: no change to read"
    awk -f "$script_dir/rust-lines.awk" "$work/old.rs" >"$work/$n.old"
    awk -f "$script_dir/rust-lines.awk" "$work/new.rs" >"$work/$n.new"
    for side in old new; do
        # Not a pipeline: a failing awk must stop the script, not shrink the answer.
        paste "$work/$n.$side" "$work/$side.rs" >"$work/classed"
        awk -f "$script_dir/rust-uses.awk" "$work/classed" >"$work/unsorted"
        LC_ALL=C sort -u "$work/unsorted" >"$work/$side.uses"
    done
    LC_ALL=C comm -3 "$work/old.uses" "$work/new.uses" | sed 's/^	//' >"$work/$n.uses"
    # The words of the new version's code, by line.
    awk '{ gsub(/[^A-Za-z0-9_]+/, " "); print }' "$work/new.rs" >"$work/$n.words"
done

# Methods a trait has gained: `<name>` per line. An impl that defines one overrides nothing.
i=0
while [ $((i += 1)) -le "$n" ]; do
    awk -F '\t' '$1 != "R" { next } FILENAME == ARGV[1] { had[$2] = 1; next } !($2 in had) { print $2 }' \
        "$work/$i.old" "$work/$i.new"
done | sort -u >"$work/gained"

i=0
: >"$work/areas"
while [ $((i += 1)) -le "$n" ]; do
    path=$(cat "$work/$i.path")
    case "$path" in */tests.rs | */tests/*) test_file=1 ;; *) test_file=0 ;; esac
    # Prints what to look up: `fn <name>`, `file` (every function in it), `own` (the crate's
    # unit tests), or `all <reason>`.
    awk -F '\t' -v path="$path" -v test_file="$test_file" '
        FILENAME == ARGV[1] { gained[$1] = 1; next }
        FILENAME == ARGV[2] || FILENAME == ARGV[3] {
            side = FILENAME == ARGV[2] ? "-" : "+"
            class[side, FNR] = $1; name[side, FNR] = $2; block[side, FNR] = $3
            size[side] = FNR
            # How many functions, or whether an item, of that name the version has.
            if ($2 != "" && ($1 $2 $3) != previous) defined[side, kind($1), $2]++
            previous = $1 $2 $3
            # The traits an item derives; its derive lines come before it.
            if ($1 == "E") derives[side] = derives[side] "," $2
            else if (derives[side] != "" && kind($1) == "item") {
                derived[side, $2] = derived[side, $2] derives[side] ","
                derives[side] = ""
            }
            next
        }
        FILENAME == ARGV[5] { rebound[$1]++; if ($2 == "pub") exported[$1]++; next }
        FILENAME == ARGV[6] {
            if (("+", FNR) in changed || class["+", FNR] ~ /^[NU]$/) next
            count = split($0, word, " ")
            for (i = 1; i <= count; i++) if (word[i] in rebound) used[word[i]] = 1
            next
        }
        /^@@ / {
            split($0, part, " ")
            mark("-", substr(part[2], 2))
            mark("+", substr(part[3], 2))
        }
        function kind(c) { return c == "D" || c == "K" ? "item" : "fn" }
        function mark(side, range,    r, count, i) {
            count = split(range, r, ",") > 1 ? r[2] : 1
            for (i = r[1]; i < r[1] + count; i++) changed[side, i] = 1
        }
        function all(why) { print "all " path ":" at (side == "-" ? " (removed)" : "") ": " why }
        function one(    c, id, other, next_line) {
            c = class[side, at]; id = name[side, at]
            other = side == "-" ? "+" : "-"
            if (test_file || c == "T") print "own"
            else if (c == "N" || c == "H" || c == "E") return
            else if (c == "U") return
            else if (c == "X") all("cannot tell its functions apart")
            else if (c == "I") all("not in a function")
            else if (c == "A") {
                for (next_line = at + 1; class[side, next_line] ~ /^[AEN]$/; next_line++);
                if (!((side, next_line) in changed)) all("an attribute")
            }
            else if (c == "C") { if ((other, "fn", id) in defined) all("a const fn") }
            else if (c == "K") { if ((other, "item", id) in defined) all("the constant or alias " id) }
            else if (c == "D") { if (side == "-" && (other, "item", id) in defined) all("the type " id) }
            else if (c != "F" && c != "R" && defined["-", "fn", id] != defined["+", "fn", id]) {
                if (c == "V" || side == "-") all("the trait method " id)
                else if (!(("+", block[side, at]) in changed) && !(id in gained)) all("the trait method " id)
            }
            else if ((other, "fn", id) in defined || side == "-") print "fn " id
            else if (block[side, at] == "pub") print "file"
        }
        END {
            # A trait an item no longer derives: a hand-written impl may run instead. A new one
            # is a new impl.
            for (key in derived) {
                split(key, part, SUBSEP)
                if (part[1] != "-" || !(("+", "item", part[2]) in defined)) continue
                count = split(derived[key], word, ",")
                for (i = 1; i <= count; i++)
                    if (word[i] != "" && index(derived["+", part[2]], "," word[i] ",") == 0) {
                        print "all " path ": " part[2] " no longer derives " word[i]
                        exit
                    }
            }
            for (id in rebound) {
                # An import of the same name from elsewhere, seen by other files.
                if (exported[id] > 1 || (id == "*" && exported[id])) { print "all " path ": the export " id; exit }
                if (id == "*" || id in used) print "file"
            }
            side = "-"; for (at = 1; at <= size[side]; at++) if ((side, at) in changed) one()
            side = "+"; for (at = 1; at <= size[side]; at++) if ((side, at) in changed) one()
        }
    ' "$work/gained" "$work/$i.old" "$work/$i.new" "$work/$i.diff" "$work/$i.uses" "$work/$i.words" >"$work/names"
    ! grep -m 1 '^all ' "$work/names" || exit 0
    crate=${path#crates/}
    awk -F '\t' -v path="$path" -v own="${crate%%/*}" '
        FILENAME == ARGV[1] { want[$0] = 1; next }
        $1 != "fn" || $2 != path { next }
        { seen["fn " $3] = 1 }
        ("file" in want) || (("fn " $3) in want) { n = split($4, area, ","); for (i = 1; i <= n; i++) print area[i] }
        END {
            if ("own" in want) print own
            for (w in want) if (w ~ /^fn / && !(w in seen)) print "all " path ": " substr(w, 4) " is not in the map"
        }
    ' "$work/names" "$map" >>"$work/areas"
    ! grep -m 1 '^all ' "$work/areas" || exit 0
done

for path in $edited; do
    area=${path#"$tests/tests/"}
    case "$area" in
        native/main.rs) ;;
        native/tui/mod.rs) echo native:tui ;;
        native/tui/*.rs) area=${area#native/tui/} && echo "native:tui::${area%.rs}" ;;
        native/*) area=${area#native/} && area=${area%%/*} && echo "native:${area%.rs}" ;;
        replay_common/*) printf '%s\n' native:replay ferros-tests::portable ;;
        *) area=${area%%/*} && echo "ferros-tests::${area%.rs}" ;;
    esac
done >>"$work/areas"
sort -u "$work/areas"
