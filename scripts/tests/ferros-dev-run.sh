#!/bin/sh
# Tests for tools/ferros-dev/run.sh content-hash cache. macOS only: the Swift
# tool does not build on Linux. Each case uses a throwaway git repo and
# FERROS_DEV_CACHE so the real ~/Library/Caches/ferros-dev is left alone.
# `swift` is a fake builder: it writes a tiny marker script instead of compiling.
# Usage: just test-scripts
#        sh scripts/tests/ferros-dev-run.sh

set -eu

if [ "$(uname -s)" != Darwin ]; then
    echo "ferros-dev-run: skip (macOS only)"
    exit 0
fi

script_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
repo_root=$(CDPATH='' cd -- "$script_dir/../.." && pwd -P)
work=$(mktemp -d "${TMPDIR:-/tmp}/ferros-dev-run-test.XXXXXX")
trap 'rm -rf -- "$work"' EXIT INT TERM
failures=0 cases=0

fail() {
    echo "FAIL: $*" >&2
    failures=$((failures + 1))
}

check() {
    cases=$((cases + 1))
}

# Isolated copy of the package in a git repo, committed and clean.
new_repo() {
    dir=$1
    mkdir -p "$dir/tools"
    cp -R -- "$repo_root/tools/ferros-dev" "$dir/tools/ferros-dev"
    rm -rf -- "$dir/tools/ferros-dev/.build"
    cd "$dir"
    git init -q -b trunk
    git config user.email test@example.invalid
    git config user.name test
    git add -A
    git commit -qm base
}

swift_log="$work/swift.log"
mkdir -p "$work/bin"
cat >"$work/bin/swift" <<EOF
#!/bin/sh
printf '%s\n' "swift \$*" >>"$swift_log"
pkg=""
show_bin=0
prev=""
for arg in "\$@"; do
    if [ "\$prev" = "--package-path" ]; then
        pkg=\$arg
    fi
    if [ "\$arg" = "--show-bin-path" ]; then
        show_bin=1
    fi
    prev=\$arg
done
if [ -z "\$pkg" ]; then
    echo "fake swift: missing --package-path" >&2
    exit 1
fi
if [ "\$show_bin" -eq 1 ]; then
    printf '%s\n' "\$pkg/.build/release"
    exit 0
fi
# Overlap concurrent cold starts so the lock, not timing, decides the winner.
sleep 0.2
mkdir -p "\$pkg/.build/release"
cat >"\$pkg/.build/release/ferros-dev" <<'BIN'
#!/bin/sh
echo ferros-dev-fake-bin
exit 0
BIN
chmod +x "\$pkg/.build/release/ferros-dev"
exit 0
EOF
chmod +x "$work/bin/swift"
PATH="$work/bin:$PATH"
export PATH

cache="$work/cache"
export FERROS_DEV_CACHE="$cache"
: >"$swift_log"

repo="$work/repo"
new_repo "$repo"

build_count() {
    grep -c 'swift build' "$swift_log" || true
}

# 1. Cold cache builds once and publishes a hash directory.
check
: >"$swift_log"
if ! out=$(sh "$repo/tools/ferros-dev/run.sh" help 2>"$work/err1"); then
    fail "cold run failed: $(cat "$work/err1")"
fi
if ! grep -q 'building (swift build -c release)' "$work/err1"; then
    fail "cold run did not build: $(cat "$work/err1")"
fi
if [ "$(build_count)" -ne 1 ]; then
    fail "cold run invoked swift build $(build_count) times, want 1"
fi
if [ "$out" != "ferros-dev-fake-bin" ]; then
    fail "cold run did not exec the fake binary: $out"
fi
hash_dirs=0
cached=""
for d in "$cache"/*; do
    [ -d "$d" ] || continue
    name=${d##*/}
    [ "${#name}" -eq 64 ] || continue
    hash_dirs=$((hash_dirs + 1))
    cached="$d/ferros-dev"
done
if [ "$hash_dirs" -ne 1 ] || [ ! -x "$cached" ]; then
    fail "cold run did not publish one cached binary (dirs=$hash_dirs)"
fi
cache_sum=$(shasum -a 256 "$cached" | awk '{print $1}')

# 2. Second run in the same tree reuses the local stamp; no swift build.
check
: >"$swift_log"
if ! sh "$repo/tools/ferros-dev/run.sh" help >/dev/null 2>"$work/err2"; then
    fail "warm run failed: $(cat "$work/err2")"
fi
if [ "$(build_count)" -ne 0 ]; then
    fail "warm run invoked swift build"
fi
if grep -q 'building (swift build -c release)' "$work/err2"; then
    fail "warm run printed a build line"
fi

# 3. A second worktree at the same commit reuses the cache without swift build.
check
wt2="$work/wt2"
git -C "$repo" worktree add -q "$wt2" HEAD
: >"$swift_log"
if ! out=$(sh "$wt2/tools/ferros-dev/run.sh" help 2>"$work/err3"); then
    fail "second worktree run failed: $(cat "$work/err3")"
fi
if [ "$(build_count)" -ne 0 ]; then
    fail "second worktree invoked swift build"
fi
if grep -q 'building (swift build -c release)' "$work/err3"; then
    fail "second worktree printed a build line"
fi
if [ "$out" != "ferros-dev-fake-bin" ]; then
    fail "second worktree did not exec the cached fake binary: $out"
fi
if [ ! -x "$wt2/tools/ferros-dev/.build/release/ferros-dev" ]; then
    fail "second worktree did not install a local binary for the cargo runner"
fi

# 4. Two processes with a cold cache build once and both succeed.
check
cache2="$work/cache-concurrent"
rm -rf -- "$repo/tools/ferros-dev/.build" "$wt2/tools/ferros-dev/.build"
: >"$swift_log"
FERROS_DEV_CACHE="$cache2" sh "$repo/tools/ferros-dev/run.sh" help >/dev/null 2>"$work/c1" &
pid1=$!
FERROS_DEV_CACHE="$cache2" sh "$wt2/tools/ferros-dev/run.sh" help >/dev/null 2>"$work/c2" &
pid2=$!
rc1=0 rc2=0
wait "$pid1" || rc1=$?
wait "$pid2" || rc2=$?
if [ "$rc1" -ne 0 ] || [ "$rc2" -ne 0 ]; then
    fail "concurrent runs failed: rc1=$rc1 rc2=$rc2 err1=$(cat "$work/c1") err2=$(cat "$work/c2")"
fi
if [ "$(build_count)" -ne 1 ]; then
    fail "concurrent cold cache invoked swift build $(build_count) times, want 1"
fi
if [ ! -x "$repo/tools/ferros-dev/.build/release/ferros-dev" ] ||
    [ ! -x "$wt2/tools/ferros-dev/.build/release/ferros-dev" ]; then
    fail "concurrent runs did not leave both worktrees with a binary"
fi

# 5. Editing a Swift source rebuilds locally and leaves the shared cache alone.
check
# Reinstall from the first cache so both trees are on the original hash.
FERROS_DEV_CACHE="$cache" sh "$repo/tools/ferros-dev/run.sh" help >/dev/null
FERROS_DEV_CACHE="$cache" sh "$wt2/tools/ferros-dev/run.sh" help >/dev/null
printf '\n// cache-test edit\n' >>"$repo/tools/ferros-dev/Sources/ferros-dev/main.swift"
: >"$swift_log"
if ! FERROS_DEV_CACHE="$cache" sh "$repo/tools/ferros-dev/run.sh" help >/dev/null 2>"$work/err5"; then
    fail "dirty rebuild failed: $(cat "$work/err5")"
fi
if ! grep -q 'building (swift build -c release)' "$work/err5"; then
    fail "dirty edit did not rebuild: $(cat "$work/err5")"
fi
if [ "$(build_count)" -ne 1 ]; then
    fail "dirty edit invoked swift build $(build_count) times, want 1"
fi
new_sum=$(shasum -a 256 "$cached" | awk '{print $1}')
if [ "$new_sum" != "$cache_sum" ]; then
    fail "dirty edit changed the shared cache binary"
fi
if [ -f "$repo/tools/ferros-dev/.build/release/.content-hash" ]; then
    fail "dirty rebuild wrote a content-hash stamp"
fi
: >"$swift_log"
if ! FERROS_DEV_CACHE="$cache" sh "$wt2/tools/ferros-dev/run.sh" help >/dev/null 2>"$work/err5b"; then
    fail "clean worktree after sibling edit failed: $(cat "$work/err5b")"
fi
if [ "$(build_count)" -ne 0 ]; then
    fail "clean worktree rebuilt after sibling dirty edit"
fi
if [ "$(shasum -a 256 "$cached" | awk '{print $1}')" != "$cache_sum" ]; then
    fail "clean worktree run changed the shared cache binary"
fi

# Restore the edited source so later prune setup stays on the committed hash.
git -C "$repo" checkout -q -- tools/ferros-dev/Sources/ferros-dev/main.swift

# 6. After a successful insert, only the newest few hash directories remain.
#    A cache hit touches the hash dir so prune keeps recently used entries.
check
real=""
for d in "$cache"/*; do
    [ -d "$d" ] || continue
    name=${d##*/}
    [ "${#name}" -eq 64 ] || continue
    real=$d
done
if [ -z "$real" ]; then
    fail "could not find the real cache hash directory for prune"
else
    i=0
    while [ "$i" -lt 6 ]; do
        fake=$(printf '%064d' "$i")
        mkdir -p "$cache/$fake"
        printf '#!/bin/sh\necho fake\n' >"$cache/$fake/ferros-dev"
        chmod +x "$cache/$fake/ferros-dev"
        touch -t 202001010000 "$cache/$fake"
        i=$((i + 1))
    done
    rm -rf -- "$real" "$repo/tools/ferros-dev/.build"
    if ! FERROS_DEV_CACHE="$cache" sh "$repo/tools/ferros-dev/run.sh" help >/dev/null 2>"$work/err6"; then
        fail "prune rebuild failed: $(cat "$work/err6")"
    fi
    kept=0
    for d in "$cache"/*; do
        [ -d "$d" ] || continue
        name=${d##*/}
        [ "${#name}" -eq 64 ] || continue
        kept=$((kept + 1))
    done
    if [ "$kept" -gt 5 ]; then
        fail "prune kept $kept hash directories, want at most 5"
    fi
    if [ "$kept" -lt 1 ]; then
        fail "prune removed every hash directory"
    fi
    if [ ! -x "$real/ferros-dev" ]; then
        fail "prune rebuild did not restore the current hash"
    fi
fi

# 7. Crash leftovers older than an hour are removed on the next insert.
check
mkdir -p "$cache/.insert.stale"
touch -t 202001010000 "$cache/.insert.stale"
rm -rf -- "$repo/tools/ferros-dev/.build"
# Force an insert: drop the current hash binary, keep the directory name unknown
# by removing the published binary so run.sh rebuilds.
if [ -n "$real" ]; then
    rm -f -- "$real/ferros-dev"
fi
if ! FERROS_DEV_CACHE="$cache" sh "$repo/tools/ferros-dev/run.sh" help >/dev/null 2>"$work/err7"; then
    fail "stale insert sweep run failed: $(cat "$work/err7")"
fi
if [ -d "$cache/.insert.stale" ]; then
    fail "prune left a stale .insert directory"
fi

if [ "$failures" -ne 0 ]; then
    echo "ferros-dev-run: $failures failure(s) in $cases case(s)" >&2
    exit 1
fi
echo "ferros-dev-run: $cases case(s) ok"
