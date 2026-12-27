import Darwin
import FerrosDevKit
import Foundation

extension Storage {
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
        var layout: TargetLayout?
        var stale: [Unit] = []

        init(_ entry: WorktreeEntry) {
            path = entry.path
            head = entry.head
            branch = entry.branch
            primary = entry.primary
            current = entry.current
            exists = entry.exists
        }

        var name: String { (path as NSString).lastPathComponent }
        var target: String { path + "/target" }
        /// The primary checkout and the worktree the tool runs from are never removed or emptied.
        var protected: Bool { primary || current }

        var targetUsage: Usage { layout?.total ?? Usage() }
        var staleUsage: Usage { stale.reduce(Usage()) { $0 + $1.usage } }

        var idleDays: Double? {
            lastActive.map { max(0, Date().timeIntervalSince($0) / 86_400) }
        }
    }

    static func listWorktrees(repo: String, here: String) -> [Worktree] {
        worktreeEntries(repo: repo, here: here).map(Worktree.init)
    }

    /// Marks worktrees whose HEAD is an ancestor of `base`, with one `git rev-list` for all
    /// of them: it lists every commit reachable from some HEAD but not from `base`, so a HEAD
    /// missing from that list is merged.
    static func markMerged(_ worktrees: [Worktree], repo: String, base: String) {
        guard git(repo, "rev-parse", "--verify", "-q", base + "^{commit}").ok else {
            warn(Term.yellow("warning: base ref \(base) not found; no worktree counts as merged"))
            return
        }
        let heads = Set(worktrees.filter { $0.exists && !$0.head.isEmpty }.map(\.head))
        guard !heads.isEmpty else { return }
        let out = gitArgs(repo, ["rev-list", "^" + base] + heads.sorted())
        guard out.ok else {
            warn(Term.yellow("warning: git rev-list failed; no worktree counts as merged"))
            return
        }
        let unmerged = Set(out.stdout.split(separator: "\n").map(String.init))
        for wt in worktrees where wt.exists && !wt.head.isEmpty {
            wt.merged = !unmerged.contains(wt.head)
        }
    }

    /// Executable paths of every running ferros fixture process (any worktree), read from
    /// the process table directly instead of spawning `ps`.
    static func runningFixtures() -> [String] {
        Reap.processes().map(\.path).filter { $0.contains("/ferros-fixture-") }
    }

    /// Newest of: HEAD reflog (creation, commit, checkout, reset) and the files git reports
    /// as changed.
    ///
    /// Not the index: plain `git status` rewrites it. Not `target/`: rust-analyzer's
    /// background `cargo check` touches it in every worktree an editor or agent has open,
    /// including long-merged ones. Not the reflog's modification time either: git's automatic
    /// maintenance rewrites the reflog of every worktree at once.
    static func lastActive(_ wt: Worktree, changed: [String]) -> Date? {
        var dates: [Date?] = []
        if let dir = gitDir(worktree: wt.path) { dates.append(lastReflogEntry(dir + "/logs/HEAD")) }
        for file in changed { dates.append(modified(wt.path + "/" + file)) }
        return dates.compactMap { $0 }.max()
    }

    /// When the last entry of the reflog at `path` was made: `<old> <new> <who> <seconds>
    /// <zone>`, then a tab and a message. The file's modification time when it has no entry
    /// that can be read, which errs towards "active".
    static func lastReflogEntry(_ path: String) -> Date? {
        guard let text = try? String(contentsOfFile: path, encoding: .utf8) else { return modified(path) }
        let entry = text.split(separator: "\n").last?.split(separator: "\t", maxSplits: 1).first
        let fields = entry?.split(separator: " ") ?? []
        guard fields.count >= 4, let seconds = TimeInterval(fields[fields.count - 2]) else { return modified(path) }
        return Date(timeIntervalSince1970: seconds)
    }

    /// Dirty state and activity for one worktree.
    static func inspectGit(_ wt: Worktree) {
        // --no-optional-locks: do not refresh (rewrite) the worktree's index.
        let status = run("git", ["--no-optional-locks", "-C", wt.path, "status", "--porcelain", "--untracked-files=normal"])
        // An unreadable worktree counts as dirty so nothing removes it.
        wt.dirty = !status.ok || !status.text.isEmpty
        let changed = status.stdout.split(separator: "\n").compactMap { line -> String? in
            line.count > 3 ? String(line.dropFirst(3)) : nil
        }
        wt.lastActive = lastActive(wt, changed: changed)
    }

    /// Fills in every per-worktree fact. Git work (one `status` per worktree) runs on its own
    /// threads while all cores walk the targets.
    static func inspect(_ worktrees: [Worktree], repo: String, base: String, staleDays: Double, cache: UnitCache?) {
        let live = worktrees.filter(\.exists)
        let fixtures = runningFixtures()
        for wt in live {
            let prefix = Reap.canonical(wt.target)
            wt.fixtures = fixtures.filter { Reap.matches(path: $0, prefix: prefix) }
        }
        markMerged(worktrees, repo: repo, base: base)

        let progress = ProgressLine("scanning", total: live.count)
        let gitDone = DispatchGroup()
        let gitQueue = DispatchQueue(label: "git", qos: .userInitiated, attributes: .concurrent)
        let gitSlots = DispatchSemaphore(value: 8)
        for wt in live {
            gitQueue.async(group: gitDone) {
                gitSlots.wait()
                defer { gitSlots.signal() }
                inspectGit(wt)
            }
        }
        let targets = live.map(\.target).filter(isDirectory)
        let layouts = scanTargets(targets, cache: cache, progress: progress)
        gitDone.wait()
        progress.finish()
        for wt in live {
            wt.layout = layouts[wt.target]
            wt.stale = staleUnits(wt.layout?.units ?? [], days: staleDays)
        }
    }
}
