import Darwin
import FerrosDevKit
import Foundation

extension Storage {
    // MARK: - Rename now, delete in the background
    //
    // Deleting a 5 GB `target/` means unlinking tens of thousands of files. Instead, a clean
    // renames each tree into `<git common dir>/ferros-storage-trash/` (same volume, so the
    // rename is instant and the tree is out of the worktree at once), then a detached
    // `ferros-dev storage _purge` process deletes the trash with every core while the command
    // returns. A purge that is interrupted leaves trash that the next run purges.

    /// `<git common dir>/ferros-storage-trash`.
    static func trashDir(commonDir: String) -> String { commonDir + "/ferros-storage-trash" }

    /// Moves `path` into the trash. Falls back to deleting in place when the rename fails
    /// (another volume). Returns false only if the tree could not be removed at all.
    static func moveToTrash(_ path: String, trash: String) -> Bool {
        mkdir(trash, 0o755)
        let target = trash + "/" + UUID().uuidString
        if rename(path, target) == 0 { return true }
        if errno == ENOENT { return true }
        return deleteTree(path)
    }

    /// Trees waiting in the trash.
    static func trashEntries(_ trash: String) -> [String] {
        ((try? FileManager.default.contentsOfDirectory(atPath: trash)) ?? [])
            .filter { !$0.hasPrefix(".") }
            .map { trash + "/" + $0 }
    }

    /// Starts a detached purge of the trash. Returns false if it could not start.
    @discardableResult
    static func spawnPurge(_ trash: String) -> Bool {
        guard !trashEntries(trash).isEmpty, let me = Bundle.main.executablePath else { return false }
        return spawnDetached(me, ["storage", "_purge", trash])
    }

    /// Deletes everything in the trash with all cores. Only one purge runs at a time per
    /// trash directory (an flock on `.lock`); a second one returns at once.
    static func purge(_ trash: String) {
        let lockFD = open(trash + "/.lock", O_CREAT | O_RDWR | O_CLOEXEC, 0o644)
        guard lockFD >= 0, flock(lockFD, LOCK_EX | LOCK_NB) == 0 else { return }
        defer { close(lockFD) }
        // Repeat: a clean may add trees while this purge runs.
        while case let trees = trashEntries(trash), !trees.isEmpty {
            parallelDelete(trees)
        }
    }

    /// Deletes trees in parallel: each tree's grandchildren become separate jobs, so one
    /// large tree still spreads across all cores.
    static func parallelDelete(_ trees: [String]) {
        var jobs: [String] = []
        buffers.with { buffer in
            let second = UnsafeMutableRawPointer.allocate(byteCount: bulkBufferSize, alignment: 16)
            defer { second.deallocate() }
            for tree in trees {
                let fd = openDir(tree)
                guard fd >= 0 else {
                    unlink(tree)
                    continue
                }
                var children: [String] = []
                readEntries(fd, sizes: false, buffer: buffer) { e in
                    if e.isDir { children.append(e.name) } else { unlinkat(fd, e.name, 0) }
                }
                for child in children {
                    let cfd = openDir(fd, child)
                    guard cfd >= 0 else { continue }
                    readEntries(cfd, sizes: false, buffer: second) { jobs.append(tree + "/" + child + "/" + $0.name) }
                    close(cfd)
                }
                close(fd)
            }
        }
        DispatchQueue.concurrentPerform(iterations: jobs.count) { i in deleteTree(jobs[i]) }
        // Left: the directories emptied above, plus anything a job could not delete.
        for tree in trees { deleteTree(tree) }
    }

    /// Deletes one tree on the calling thread with bulk reads and `unlinkat`.
    @discardableResult
    static func deleteTree(_ path: String) -> Bool {
        if unlink(path) == 0 || errno == ENOENT { return true }
        let parent = (path as NSString).deletingLastPathComponent
        let name = (path as NSString).lastPathComponent
        let pfd = openDir(parent)
        guard pfd >= 0 else { return false }
        defer { close(pfd) }
        return buffers.with { deleteChild(pfd, name, buffer: $0) }
    }

    private static func deleteChild(_ dirfd: Int32, _ name: String, buffer: UnsafeMutableRawPointer) -> Bool {
        if unlinkat(dirfd, name, 0) == 0 || errno == ENOENT { return true }
        let fd = openDir(dirfd, name)
        guard fd >= 0 else { return false }
        var subdirs: [String] = []
        var files: [String] = []
        readEntries(fd, sizes: false, buffer: buffer) { e in
            if e.isDir { subdirs.append(e.name) } else { files.append(e.name) }
        }
        var ok = true
        for file in files where unlinkat(fd, file, 0) != 0 && errno != ENOENT { ok = false }
        for dir in subdirs { ok = deleteChild(fd, dir, buffer: buffer) && ok }
        close(fd)
        if unlinkat(dirfd, name, AT_REMOVEDIR) != 0 && errno != ENOENT { ok = false }
        return ok
    }
}
