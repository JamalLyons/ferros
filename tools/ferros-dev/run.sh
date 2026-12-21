#!/bin/sh
# Runs ferros-dev with the given arguments, building it first only when needed.
#
# Clean tree (no staged, unstaged, or untracked edits under tools/ferros-dev):
# the release binary is keyed by `git ls-files -s tools/ferros-dev | shasum -a 256`
# and reused from the shared cache. A new worktree at the same commit therefore
# skips `swift build`. The cached binary is copied to `.build/release/ferros-dev`
# so `scripts/cargo-test-runner.sh` can still exec that path on its hot path.
#
# Dirty tree (a developer editing the tool): build in this worktree exactly as
# before, keyed by mtime, and do not write the shared cache.
#
# Cache directory, first match:
#   FERROS_DEV_CACHE, else $XDG_CACHE_HOME/ferros-dev, else $HOME/Library/Caches/ferros-dev
# Tests set FERROS_DEV_CACHE so they do not touch the real cache.
#
# Hot path (clean, local stamp matches): git status, git ls-files, shasum, then exec.
# JustFile recipes and hooks call this; it runs from any directory, and the tool sees
# the caller's working directory.
set -eu
pkg=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
bin="$pkg/.build/release/ferros-dev"
stamp_file="$pkg/.build/release/.content-hash"
cache_keep=${FERROS_DEV_CACHE_KEEP:-5}

needs_build() {
    [ ! -x "$bin" ] || [ -n "$(find "$pkg/Sources" "$pkg/Package.swift" -newer "$bin" -print -quit)" ]
}

# Existing worktree-local build: mkdir lock, swift build, touch the binary current.
build_local() {
    mkdir -p "$pkg/.build"
    lock="$pkg/.build/.build-lock"
    stamp=""
    locked=0
    cleanup() {
        [ -n "$stamp" ] && rm -f -- "$stamp"
        if [ "$locked" -eq 1 ]; then
            rm -rf -- "$lock"
            locked=0
        fi
    }
    trap cleanup EXIT
    trap 'exit 130' INT
    trap 'exit 143' TERM
    trap 'exit 129' HUP

    while ! mkdir "$lock" 2>/dev/null; do
        holder=""
        if [ -f "$lock/pid" ]; then
            holder=$(cat "$lock/pid" 2>/dev/null || true)
        fi
        if [ -n "$holder" ] && ! kill -0 "$holder" 2>/dev/null; then
            if [ "$(cat "$lock/pid" 2>/dev/null || true)" = "$holder" ]; then
                rm -rf -- "$lock"
            fi
            continue
        fi
        sleep 0.1
    done
    locked=1
    printf '%s\n' "$$" > "$lock/pid"

    # Re-check under the lock: a concurrent caller may have finished building while we waited.
    if needs_build; then
        echo "ferros-dev: building (swift build -c release)" >&2
        stamp=$(mktemp)
        # swift build reports compile errors on stdout: keep it quiet unless the build fails.
        if ! log=$(swift build -c release --package-path "$pkg" 2>&1); then
            printf '%s\n' "$log" >&2
            exit 1
        fi
        # swift build skips linking when no source's contents changed (a bare touch), so
        # mark the binary current or every later run would rebuild. Use the build's start
        # time: a source saved during the build stays newer and rebuilds next run.
        touch -r "$stamp" "$bin"
    fi

    cleanup
    trap - EXIT INT TERM HUP
}

repo_root() {
    git -C "$pkg" rev-parse --show-toplevel 2>/dev/null
}

# 0 when tools/ferros-dev has staged, unstaged, or untracked changes.
tree_dirty() {
    repo=$1
    status=$(git -C "$repo" status --porcelain --untracked-files=all -- tools/ferros-dev) || return 0
    [ -n "$status" ]
}

content_hash() {
    repo=$1
    digest=$(git -C "$repo" ls-files -s -- tools/ferros-dev | shasum -a 256) || return 1
    printf '%s\n' "${digest%% *}"
}

cache_root() {
    if [ -n "${FERROS_DEV_CACHE:-}" ]; then
        printf '%s\n' "$FERROS_DEV_CACHE"
    elif [ -n "${XDG_CACHE_HOME:-}" ]; then
        printf '%s\n' "$XDG_CACHE_HOME/ferros-dev"
    elif [ -n "${HOME:-}" ]; then
        printf '%s\n' "$HOME/Library/Caches/ferros-dev"
    else
        return 1
    fi
}

# Hold a flock on fd 9 for the rest of this shell. Perl acquires the lock on a
# dup of fd 9 and exits; the shell's fd 9 keeps the lock until it is closed.
flock_fd9() {
    mode=$1
    /usr/bin/perl -MFcntl=:flock -e '
        my $mode = $ARGV[0] eq "sh" ? LOCK_SH : LOCK_EX;
        open(my $fh, ">&=9") or die "ferros-dev: lock fd: $!\n";
        flock($fh, $mode) or die "ferros-dev: flock: $!\n";
    ' "$mode"
}

unlock_fd9() {
    exec 9>&-
}

is_hash_name() {
    name=$1
    [ "${#name}" -eq 64 ] || return 1
    case $name in
        *[!0-9a-f]*) return 1 ;;
    esac
    return 0
}

# Copy SRC to the worktree binary and record HASH so the cargo runner hot path
# finds a current `.build/release/ferros-dev`. Touch so a new worktree's fresh
# source mtimes do not look newer than the copied binary.
install_local() {
    src=$1
    hash=$2
    mkdir -p "$pkg/.build/release"
    tmp=$(mktemp "$pkg/.build/release/ferros-dev.XXXXXX")
    cp -- "$src" "$tmp"
    chmod +x "$tmp"
    mv -f -- "$tmp" "$bin"
    printf '%s\n' "$hash" > "$stamp_file"
    touch -- "$bin"
}

# Keep the newest $cache_keep hash directories. Caller holds the exclusive lock
# so a prune cannot delete a directory another process is still copying.
prune_cache() {
    root=$1
    count=0
    # ls -1t: newest first. Hash names are hex, so splitting on whitespace is safe.
    for name in $(ls -1t -- "$root" 2>/dev/null); do
        is_hash_name "$name" || continue
        [ -d "$root/$name" ] || continue
        count=$((count + 1))
        if [ "$count" -gt "$cache_keep" ]; then
            rm -rf -- "$root/$name"
        fi
    done
}

# Build in the worktree, copy the binary into a temp dir, then atomically publish HASH/ferros-dev.
build_into_cache() {
    root=$1
    hash=$2
    dest_dir="$root/$hash"
    dest="$dest_dir/ferros-dev"
    if [ -x "$dest" ]; then
        return 0
    fi

    echo "ferros-dev: building (swift build -c release)" >&2
    tmp=$(mktemp -d -- "$root/.insert.XXXXXX")
    trap 'rm -rf -- "$tmp"' EXIT
    # Build in the worktree `.build` as today, then copy the binary into the temp dir.
    if ! log=$(swift build -c release --package-path "$pkg" 2>&1); then
        printf '%s\n' "$log" >&2
        exit 1
    fi
    if [ ! -x "$bin" ]; then
        echo "ferros-dev: swift build did not produce $bin" >&2
        exit 1
    fi
    cp -- "$bin" "$tmp/ferros-dev"
    chmod +x "$tmp/ferros-dev"
    mkdir -p -- "$dest_dir"
    mv -f -- "$tmp/ferros-dev" "$dest"
    rm -rf -- "$tmp"
    trap - EXIT
    touch -- "$dest_dir"
    prune_cache "$root"
}

# Clean-tree path: reuse or fill the shared cache, then install locally.
run_cached() {
    hash=$1
    root=$2
    cached="$root/$hash/ferros-dev"

    if [ -x "$bin" ] && [ -f "$stamp_file" ] && [ "$(cat "$stamp_file" 2>/dev/null || true)" = "$hash" ]; then
        return 0
    fi

    mkdir -p -- "$root"
    exec 9>"$root/.lock"

    flock_fd9 sh
    if [ -x "$cached" ]; then
        install_local "$cached" "$hash"
        unlock_fd9
        return 0
    fi
    unlock_fd9

    exec 9>"$root/.lock"
    flock_fd9 ex
    if [ -x "$cached" ]; then
        install_local "$cached" "$hash"
        unlock_fd9
        return 0
    fi
    build_into_cache "$root" "$hash"
    install_local "$cached" "$hash"
    unlock_fd9
}

repo=$(repo_root) || repo=""
root=""
if [ -n "$repo" ]; then
    root=$(cache_root) || root=""
fi

if [ -n "$repo" ] && [ -n "$root" ] && ! tree_dirty "$repo"; then
    hash=$(content_hash "$repo") || hash=""
    if [ -n "$hash" ]; then
        run_cached "$hash" "$root"
        exec "$bin" "$@"
    fi
fi

# Dirty tree, or git/cache unavailable: worktree-local mtime build, as before.
# Drop the content-hash stamp so a later clean run does not reuse a dirty binary.
rm -f -- "$stamp_file"
if needs_build; then
    build_local
fi
exec "$bin" "$@"
