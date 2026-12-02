import Darwin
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
    var layout: TargetLayout?
    var stale: [Unit] = []

    init(path: String, head: String, branch: String, primary: Bool, current: Bool, exists: Bool) {
        self.path = path
        self.head = head
        self.branch = branch
        self.primary = primary
        self.current = current
        self.exists = exists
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

func resolved(_ path: String) -> String {
    URL(fileURLWithPath: path).resolvingSymlinksInPath().standardizedFileURL.path
}

func isDirectory(_ path: String) -> Bool {
    var st = stat()
    return lstat(path, &st) == 0 && (st.st_mode & S_IFMT) == S_IFDIR
}

func modified(_ path: String) -> Date? {
    var st = stat()
    guard lstat(path, &st) == 0 else { return nil }
    return Date(timeIntervalSince1970: TimeInterval(st.st_mtimespec.tv_sec))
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

/// Marks worktrees whose HEAD is an ancestor of `base`, with one `git rev-list` for all
/// of them: it lists every commit reachable from some HEAD but not from `base`, so a HEAD
/// missing from that list is merged.
func markMerged(_ worktrees: [Worktree], repo: String, base: String) {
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
func runningFixtures() -> [String] {
    var pids = [pid_t](repeating: 0, count: 16_384)
    let count = Int(proc_listallpids(&pids, Int32(pids.count * MemoryLayout<pid_t>.size)))
    guard count > 0 else { return [] }
    var path = [CChar](repeating: 0, count: 4 * Int(MAXPATHLEN))
    var result: [String] = []
    for pid in pids.prefix(count) where pid > 0 {
        guard proc_pidpath(pid, &path, UInt32(path.count)) > 0 else { continue }
        let exe = String(cString: path)
        if exe.contains("/ferros-fixture-") { result.append(exe) }
    }
    return result
}

/// The worktree's private git directory, read from its `.git` file without running git.
func gitDir(_ wt: Worktree) -> String? {
    let dotGit = wt.path + "/.git"
    if isDirectory(dotGit) { return dotGit }
    guard let text = try? String(contentsOfFile: dotGit, encoding: .utf8),
          let line = text.split(separator: "\n").first, line.hasPrefix("gitdir: ") else { return nil }
    let dir = String(line.dropFirst("gitdir: ".count))
    return dir.hasPrefix("/") ? dir : wt.path + "/" + dir
}

/// Newest of: HEAD reflog (creation, commit, checkout, reset) and the files git reports
/// as changed.
///
/// Not the index: plain `git status` rewrites it. Not `target/`: rust-analyzer's
/// background `cargo check` touches it in every worktree an editor or agent has open,
/// including long-merged ones.
func lastActive(_ wt: Worktree, changed: [String]) -> Date? {
    var dates: [Date?] = []
    if let dir = gitDir(wt) { dates.append(modified(dir + "/logs/HEAD")) }
    for file in changed { dates.append(modified(wt.path + "/" + file)) }
    return dates.compactMap { $0 }.max()
}

/// Dirty state and activity for one worktree.
func inspectGit(_ wt: Worktree) {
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
func inspect(_ worktrees: [Worktree], repo: String, base: String, staleDays: Double, cache: UnitCache?) {
    let live = worktrees.filter(\.exists)
    let fixtures = runningFixtures()
    for wt in live {
        let prefix = wt.target + "/"
        wt.fixtures = fixtures.filter { $0.hasPrefix(prefix) }
    }
    markMerged(worktrees, repo: repo, base: base)

    let progress = Progress("scanning", total: live.count)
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
