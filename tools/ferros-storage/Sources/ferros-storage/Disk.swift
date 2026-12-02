import Darwin
import Foundation

/// Allocated bytes under `path`, counting each inode once and not following links.
///
/// Cargo hard-links final outputs (`target/debug/ferros` and `deps/ferros-<hash>`), so
/// counting inodes once matches what deleting the tree frees. APFS clones are separate
/// inodes that share blocks; their size is overstated, and no public API says by how much.
func diskUsage(_ path: String) -> UInt64 {
    var total: UInt64 = 0
    var seen = Set<InodeKey>()
    path.withCString { cPath in
        var argv: [UnsafeMutablePointer<CChar>?] = [UnsafeMutablePointer(mutating: cPath), nil]
        guard let fts = fts_open(&argv, FTS_PHYSICAL | FTS_NOCHDIR | FTS_XDEV, nil) else { return }
        defer { fts_close(fts) }
        while let entry = fts_read(fts) {
            let info = Int32(entry.pointee.fts_info)
            // Directories are reported twice (pre- and post-order); count the first visit.
            if info == FTS_DP || info == FTS_DNR || info == FTS_ERR || info == FTS_NS { continue }
            guard let st = entry.pointee.fts_statp?.pointee else { continue }
            if st.st_nlink > 1 && !seen.insert(InodeKey(dev: st.st_dev, ino: st.st_ino)).inserted { continue }
            total += UInt64(st.st_blocks) * 512
        }
    }
    return total
}

private struct InodeKey: Hashable {
    let dev: dev_t
    let ino: ino_t
}

func modified(_ path: String) -> Date? {
    var st = stat()
    guard lstat(path, &st) == 0 else { return nil }
    return Date(timeIntervalSince1970: TimeInterval(st.st_mtimespec.tv_sec))
}

func isDirectory(_ path: String) -> Bool {
    var st = stat()
    return lstat(path, &st) == 0 && (st.st_mode & S_IFMT) == S_IFDIR
}

func children(_ path: String) -> [String] {
    ((try? FileManager.default.contentsOfDirectory(atPath: path)) ?? [])
        .map { (path as NSString).appendingPathComponent($0) }
}

func removeTree(_ path: String) -> Bool {
    do {
        try FileManager.default.removeItem(atPath: path)
        return true
    } catch CocoaError.fileNoSuchFile {
        return true
    } catch {
        warn("failed to delete \(path): \(error.localizedDescription)")
        return false
    }
}

func human(_ bytes: UInt64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"]
    var value = Double(bytes)
    var unit = 0
    while value >= 1024 && unit < units.count - 1 {
        value /= 1024
        unit += 1
    }
    return unit < 2 ? "\(Int(value)) \(units[unit])" : String(format: "%.1f %@", value, units[unit])
}

/// Bytes free on the volume holding `path`, as Finder reports it (purgeable space included).
func freeSpace(_ path: String) -> UInt64? {
    let url = URL(fileURLWithPath: path)
    let values = try? url.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey])
    return values?.volumeAvailableCapacityForImportantUsage.map { UInt64(max(0, $0)) }
}
