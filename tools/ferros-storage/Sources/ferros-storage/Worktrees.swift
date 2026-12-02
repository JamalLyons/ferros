import Foundation

/// One entry of `git worktree list`, plus what this tool learned about it.
final class Worktree {
    let path: String
    let head: String
    let branch: String  // short name; empty when detached
    let primary: Bool
    let current: Bool
    let exists: Bool

    var merged = false
    var dirty = false
    var fixtures: [String] = []
    var lastActive: Date?
    var targetBytes: UInt64 = 0
    var stale: [String] = []
    var staleBytes: UInt64 = 0

    init(path: String, head: String, branch: String, primary: Bool, current: Bool, exists: Bool) {
        self.path = path
        self.head = head
        self.branch = branch
        self.primary = primary
        self.current = current
        self.exists = exists
    }

    var name: String { (path as NSString).lastPathComponent }
    var target: String { (path as NSString).appendingPathComponent("target") }
    /// The primary checkout and the worktree the tool runs from are never removed or emptied.
    var protected: Bool { primary || current }

    var idleDays: Double? {
        lastActive.map { max(0, Date().timeIntervalSince($0) / 86_400) }
    }
}

func resolved(_ path: String) -> String {
    URL(fileURLWithPath: path).resolvingSymlinksInPath().standardizedFileURL.path
}

func listWorktrees(repo: String, here: String) -> [Worktree] {
    let out = git(repo, "worktree", "list", "--porcelain")
    guard out.ok else {
        warn(out.stderr)
        return []
    }
    var result: [Worktree] = []
    var block: [String: String] = [:]
    let hereResolved = resolved(here)
    for line in out.stdout.components(separatedBy: "\n") + [""] {
        if !line.isEmpty {
            let parts = line.split(separator: " ", maxSplits: 1).map(String.init)
            block[parts[0]] = parts.count > 1 ? parts[1] : ""
            continue
        }
        if let path = block["worktree"] {
            var branch = block["branch"] ?? ""
            if branch.hasPrefix("refs/heads/") { branch.removeFirst("refs/heads/".count) }
            result.append(
                Worktree(
                    path: path,
                    head: block["HEAD"] ?? "",
                    branch: branch,
                    primary: result.isEmpty,
                    current: resolved(path) == hereResolved,
                    exists: isDirectory(path) && block["prunable"] == nil
                ))
        }
        block = [:]
    }
    return result
}

/// Executable paths of every running ferros fixture process (any worktree).
func runningFixtures() -> [String] {
    run("ps", ["-axo", "command="]).stdout
        .split(separator: "\n")
        .compactMap { line in
            let exe = line.trimmingCharacters(in: .whitespaces)
                .split(separator: " ", maxSplits: 1).first.map(String.init) ?? ""
            return exe.contains("/ferros-fixture-") ? exe : nil
        }
}

/// Newest of: HEAD reflog (creation, commit, checkout, reset) and the newest
/// tracked-or-untracked file git reports as changed.
///
/// Not the index: plain `git status` rewrites it. Not `target/`: rust-analyzer's
/// background `cargo check` touches it in every worktree an editor or agent has open,
/// including long-merged ones.
func lastActive(_ wt: Worktree, changed: [String]) -> Date? {
    var dates: [Date?] = []
    let gitdir = git(wt.path, "rev-parse", "--absolute-git-dir")
    if gitdir.ok { dates.append(modified(gitdir.text + "/logs/HEAD")) }
    for file in changed { dates.append(modified(wt.path + "/" + file)) }
    return dates.compactMap { $0 }.max()
}

/// Fills in the per-worktree facts, in parallel.
func inspect(_ worktrees: [Worktree], repo: String, base: String, staleDays: Double) {
    let fixtures = runningFixtures()
    let baseOK = git(repo, "rev-parse", "--verify", "-q", base).ok
    if !baseOK { warn("warning: base ref \(base) not found; no worktree counts as merged") }

    let progress = Progress("scanning", total: worktrees.count)
    defer { progress.finish() }
    DispatchQueue.concurrentPerform(iterations: worktrees.count) { i in
        let wt = worktrees[i]
        defer { progress.step(wt.name) }
        guard wt.exists else { return }
        let prefix = wt.target + "/"
        wt.fixtures = fixtures.filter { $0.hasPrefix(prefix) }
        if baseOK && !wt.head.isEmpty {
            wt.merged = git(repo, "merge-base", "--is-ancestor", wt.head, base).ok
        }
        // --no-optional-locks: do not refresh (rewrite) the worktree's index.
        let status = run("git", ["--no-optional-locks", "-C", wt.path, "status", "--porcelain", "--untracked-files=normal"])
        // An unreadable worktree counts as dirty so nothing removes it.
        wt.dirty = !status.ok || !status.text.isEmpty
        let changed = status.stdout.split(separator: "\n").compactMap { line -> String? in
            line.count > 3 ? String(line.dropFirst(3)) : nil
        }
        wt.lastActive = lastActive(wt, changed: changed)
        if isDirectory(wt.target) {
            wt.targetBytes = diskUsage(wt.target)
            wt.stale = staleUnits(target: wt.target, days: staleDays)
            wt.staleBytes = wt.stale.reduce(0) { $0 + diskUsage($1) }
        }
    }
}
