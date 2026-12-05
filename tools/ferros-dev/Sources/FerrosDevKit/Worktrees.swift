import Darwin
import Foundation

// MARK: - Paths

/// `path` with symlinks resolved and `.`/`..` removed.
public func resolved(_ path: String) -> String {
    URL(fileURLWithPath: path).resolvingSymlinksInPath().standardizedFileURL.path
}

/// True when `path` is a directory (a symlink to one is not).
public func isDirectory(_ path: String) -> Bool {
    var st = stat()
    return lstat(path, &st) == 0 && (st.st_mode & S_IFMT) == S_IFDIR
}

/// `path`'s modification time, to the second; nil when it does not exist.
public func modified(_ path: String) -> Date? {
    var st = stat()
    guard lstat(path, &st) == 0 else { return nil }
    return Date(timeIntervalSince1970: TimeInterval(st.st_mtimespec.tv_sec))
}

// MARK: - Worktree discovery

/// The repository `here` belongs to: its git common directory and the primary
/// checkout holding it. Nil outside a git repository.
public struct Repository {
    /// Absolute `<primary checkout>/.git`, shared by every worktree.
    public let commonDir: String
    /// The primary checkout.
    public let root: String

    public init?(here: String) {
        let common = git(here, "rev-parse", "--path-format=absolute", "--git-common-dir")
        guard common.ok else { return nil }
        commonDir = common.text
        root = (common.text as NSString).deletingLastPathComponent
    }
}

/// One entry of `git worktree list --porcelain`.
public struct WorktreeEntry {
    public let path: String
    public let head: String
    /// Short branch name; empty when detached.
    public let branch: String
    /// The first entry: the primary checkout.
    public let primary: Bool
    /// The worktree `here` (as passed to `worktreeEntries`) resolves to.
    public let current: Bool
    /// False when the directory is gone or git marks the entry prunable.
    public let exists: Bool

    public init(path: String, head: String, branch: String, primary: Bool, current: Bool, exists: Bool) {
        self.path = path
        self.head = head
        self.branch = branch
        self.primary = primary
        self.current = current
        self.exists = exists
    }

    /// The directory name.
    public var name: String { (path as NSString).lastPathComponent }
}

/// Every worktree of `repo`, primary checkout first. Logs git's error and returns an
/// empty list when git fails.
public func worktreeEntries(repo: String, here: String) -> [WorktreeEntry] {
    let out = git(repo, "worktree", "list", "--porcelain")
    guard out.ok else {
        warn(out.stderr)
        return []
    }
    return parseWorktreeList(out.stdout, here: here)
}

/// Parses `git worktree list --porcelain` output: blank-line-separated blocks of
/// `key value` lines.
public func parseWorktreeList(_ porcelain: String, here: String) -> [WorktreeEntry] {
    var result: [WorktreeEntry] = []
    var block: [String: String] = [:]
    let hereResolved = resolved(here)
    for line in porcelain.components(separatedBy: "\n") + [""] {
        if !line.isEmpty {
            let parts = line.split(separator: " ", maxSplits: 1).map(String.init)
            block[parts[0]] = parts.count > 1 ? parts[1] : ""
            continue
        }
        if let path = block["worktree"] {
            var branch = block["branch"] ?? ""
            if branch.hasPrefix("refs/heads/") { branch.removeFirst("refs/heads/".count) }
            result.append(
                WorktreeEntry(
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

/// A worktree's private git directory, read from its `.git` file without running git.
public func gitDir(worktree path: String) -> String? {
    let dotGit = path + "/.git"
    if isDirectory(dotGit) { return dotGit }
    guard let text = try? String(contentsOfFile: dotGit, encoding: .utf8),
          let line = text.split(separator: "\n").first, line.hasPrefix("gitdir: ") else { return nil }
    let dir = String(line.dropFirst("gitdir: ".count))
    return dir.hasPrefix("/") ? dir : path + "/" + dir
}
