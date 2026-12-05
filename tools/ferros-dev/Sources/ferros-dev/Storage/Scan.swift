import Darwin
import FerrosDevKit
import Foundation

extension Storage {
    // MARK: - getattrlistbulk walker
    //
    // One `getattrlistbulk(2)` call returns name, type, mtime, link count, allocated size and
    // APFS private size for a whole batch of directory entries. That replaces `readdir` plus
    // one `lstat` per entry, the syscalls that dominate a `du`. Measured on a 5.4 GB
    // `target/` (20k files, 3.5k directories): 0.09 s for allocated sizes, 0.19 s with
    // private sizes, against 0.17 s for `du -sk` and 0.43 s for the previous `fts` walk.
    //
    // Every attribute in a reply is optional: each entry starts with the set actually
    // returned, and the parser reads only those, in the kernel's packing order (ERROR, then
    // the NAME reference, then the remaining common attributes by bit, then file, then
    // fork/cmnext attributes).

    /// Totals for one directory tree.
    struct Usage: Codable {
        /// Allocated bytes. A file with n hard links contributes 1/n per link, so a tree whose
        /// links all point inside it (Cargo's `deps/` and incremental hard links) sums each
        /// inode once, without a shared inode set. That keeps trees independent: they can be
        /// walked in parallel and cached separately.
        var bytes: UInt64 = 0
        /// Bytes no APFS clone shares: what deleting the tree frees, given everything else
        /// stays. A worktree's `target/` cloned from the primary checkout frees little.
        var privateBytes: UInt64 = 0
        var files: Int = 0

        static func + (a: Usage, b: Usage) -> Usage {
            Usage(bytes: a.bytes + b.bytes, privateBytes: a.privateBytes + b.privateBytes, files: a.files + b.files)
        }
        static func += (a: inout Usage, b: Usage) { a = a + b }
    }

    /// One entry from a bulk read.
    struct Entry {
        var name: String
        var isDir: Bool
        /// Modification time in nanoseconds since the epoch.
        var mtime: Int64
        var links: UInt32
        var alloc: UInt64
        var privateSize: UInt64

        var date: Date { Date(timeIntervalSince1970: Double(mtime) / 1e9) }
    }

    static let bulkBufferSize = 256 * 1024

    /// Reads `dirfd`'s entries in batches. `sizes: false` asks only for name and type
    /// (used when deleting). Returns false if the directory could not be read.
    @discardableResult
    static func readEntries(_ dirfd: Int32, sizes: Bool = true, buffer: UnsafeMutableRawPointer, _ body: (Entry) -> Void) -> Bool {
        var list = attrlist()
        list.bitmapcount = u_short(ATTR_BIT_MAP_COUNT)
        list.commonattr = ATTR_CMN_RETURNED_ATTRS | attrgroup_t(ATTR_CMN_NAME | ATTR_CMN_OBJTYPE | ATTR_CMN_ERROR)
        var options = UInt64(FSOPT_NOFOLLOW)
        if sizes {
            list.commonattr |= attrgroup_t(ATTR_CMN_MODTIME)
            list.fileattr = attrgroup_t(ATTR_FILE_LINKCOUNT | ATTR_FILE_ALLOCSIZE)
            list.forkattr = attrgroup_t(ATTR_CMNEXT_PRIVATESIZE)
            options |= UInt64(FSOPT_ATTR_CMN_EXTENDED)
        }
        while true {
            let count = getattrlistbulk(dirfd, &list, buffer, bulkBufferSize, options)
            if count < 0 { return false }
            if count == 0 { return true }
            var entry = buffer
            for _ in 0..<count {
                let length = entry.loadUnaligned(as: UInt32.self)
                let returned = entry.loadUnaligned(fromByteOffset: 4, as: attribute_set_t.self)
                var field = entry + 4 + MemoryLayout<attribute_set_t>.size
                func take<T>(_: T.Type) -> T {
                    let value = field.loadUnaligned(as: T.self)
                    field += MemoryLayout<T>.size
                    return value
                }
                let common = returned.commonattr
                var error: UInt32 = 0
                if common & attrgroup_t(ATTR_CMN_ERROR) != 0 { error = take(UInt32.self) }
                let nameField = field
                let nameRef = take(attrreference_t.self)
                var type: UInt32 = 0
                if common & attrgroup_t(ATTR_CMN_OBJTYPE) != 0 { type = take(UInt32.self) }
                var mtime: Int64 = 0
                if common & attrgroup_t(ATTR_CMN_MODTIME) != 0 {
                    let ts = take(timespec.self)
                    mtime = Int64(ts.tv_sec) * 1_000_000_000 + Int64(ts.tv_nsec)
                }
                var links: UInt32 = 1
                if returned.fileattr & attrgroup_t(ATTR_FILE_LINKCOUNT) != 0 { links = max(1, take(UInt32.self)) }
                var alloc: UInt64 = 0
                if returned.fileattr & attrgroup_t(ATTR_FILE_ALLOCSIZE) != 0 { alloc = take(UInt64.self) }
                var privateSize = alloc
                if returned.forkattr & attrgroup_t(ATTR_CMNEXT_PRIVATESIZE) != 0 { privateSize = take(UInt64.self) }
                if error == 0 {
                    let name = String(cString: (nameField + Int(nameRef.attr_dataoffset)).assumingMemoryBound(to: CChar.self))
                    body(Entry(name: name, isDir: type == VDIR.rawValue, mtime: mtime, links: links,
                               alloc: alloc, privateSize: privateSize))
                }
                entry += Int(length)
            }
        }
    }

    static func openDir(_ dirfd: Int32, _ name: String) -> Int32 {
        openat(dirfd, name, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
    }

    static func openDir(_ path: String) -> Int32 {
        open(path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
    }

    /// Pool of bulk-read buffers, one in use per thread.
    final class Buffers: @unchecked Sendable {
        private var free: [UnsafeMutableRawPointer] = []
        private let lock = NSLock()
        func with<R>(_ body: (UnsafeMutableRawPointer) -> R) -> R {
            lock.lock()
            let buffer = free.popLast() ?? UnsafeMutableRawPointer.allocate(byteCount: bulkBufferSize, alignment: 16)
            lock.unlock()
            defer {
                lock.lock()
                free.append(buffer)
                lock.unlock()
            }
            return body(buffer)
        }
    }

    static let buffers = Buffers()

    /// Walks a tree below an open directory, summing its files.
    ///
    /// `skip` names first-level children to leave out. `dirs`, when given, receives every
    /// directory's path relative to the root and its mtime (the cache's validation key).
    static func walk(_ dirfd: Int32, rel: String = "", skip: Set<String> = [], dirs: UnsafeMutablePointer<[DirStamp]>?,
              buffer: UnsafeMutableRawPointer) -> Usage {
        var total = Usage()
        var subdirs: [(String, Int64)] = []
        readEntries(dirfd, buffer: buffer) { e in
            if e.isDir {
                if !skip.contains(e.name) { subdirs.append((e.name, e.mtime)) }
                return
            }
            total.files += 1
            total.bytes += e.alloc / UInt64(e.links)
            total.privateBytes += e.privateSize / UInt64(e.links)
        }
        for (name, mtime) in subdirs {
            let childRel = rel.isEmpty ? name : rel + "/" + name
            dirs?.pointee.append(DirStamp(rel: childRel, mtime: mtime))
            let fd = openDir(dirfd, name)
            guard fd >= 0 else { continue }
            total += walk(fd, rel: childRel, dirs: dirs, buffer: buffer)
            close(fd)
        }
        return total
    }

    // MARK: - target/ layout

    /// One Cargo output unit: `<profile>/build/<crate>/<hash>`, the older
    /// `<profile>/build/<crate>-<hash>`, or `<profile>/incremental/<crate>-<hash>`.
    /// Cargo never deletes one it stopped using.
    final class Unit {
        let path: String
        /// Units of the same crate and kind; the newest of a group is never stale.
        let group: String
        let mtime: Int64
        var usage = Usage()

        init(path: String, group: String, mtime: Int64) {
            self.path = path
            self.group = group
            self.mtime = mtime
        }

        var date: Date { Date(timeIntervalSince1970: Double(mtime) / 1e9) }
    }

    /// A `target/` split into independently walkable pieces.
    final class TargetLayout {
        let path: String
        var units: [Unit] = []
        /// First-level directories (`<profile>/build`, `<profile>/incremental`) whose
        /// contents are walked as units; the rest walk skips them.
        var containers: [String: Set<String>] = [:]
        var rest = Usage()

        init(path: String) { self.path = path }

        var total: Usage { units.reduce(rest) { $0 + $1.usage } }
    }

    /// Lists a `target/`'s units: two levels of bulk reads per profile, no file walking.
    static func discover(target: String, buffer: UnsafeMutableRawPointer) -> TargetLayout {
        let layout = TargetLayout(path: target)
        let root = openDir(target)
        guard root >= 0 else { return layout }
        defer { close(root) }
        var profiles: [String] = []
        readEntries(root, buffer: buffer) { if $0.isDir { profiles.append($0.name) } }
        for profile in profiles {
            let pfd = openDir(root, profile)
            guard pfd >= 0 else { continue }
            defer { close(pfd) }
            var names = Set<String>()
            readEntries(pfd, buffer: buffer) { if $0.isDir { names.insert($0.name) } }
            let base = target + "/" + profile
            var containerNames = Set<String>()
            if names.contains("build") {
                containerNames.insert("build")
                discoverBuild(pfd, base: base + "/build", profile: profile, into: layout, buffer: buffer)
            }
            if names.contains("incremental") {
                containerNames.insert("incremental")
                let ifd = openDir(pfd, "incremental")
                if ifd >= 0 {
                    var found: [Entry] = []
                    readEntries(ifd, buffer: buffer) { if $0.isDir { found.append($0) } }
                    close(ifd)
                    for e in found {
                        layout.units.append(Unit(path: base + "/incremental/" + e.name,
                                                 group: "\(profile)/incremental/\(crateName(e.name))", mtime: e.mtime))
                    }
                }
            }
            if !containerNames.isEmpty { layout.containers[profile] = containerNames }
        }
        return layout
    }

    private static func discoverBuild(_ pfd: Int32, base: String, profile: String, into layout: TargetLayout,
                               buffer: UnsafeMutableRawPointer) {
        let bfd = openDir(pfd, "build")
        guard bfd >= 0 else { return }
        defer { close(bfd) }
        var crates: [Entry] = []
        readEntries(bfd, buffer: buffer) { if $0.isDir { crates.append($0) } }
        for crate in crates {
            let cfd = openDir(bfd, crate.name)
            guard cfd >= 0 else { continue }
            var children: [Entry] = []
            readEntries(cfd, buffer: buffer) { if $0.isDir { children.append($0) } }
            close(cfd)
            let path = base + "/" + crate.name
            if !children.isEmpty && children.allSatisfy({ isHash($0.name) }) {
                for unit in children {
                    layout.units.append(Unit(path: path + "/" + unit.name, group: "\(profile)/build/\(crate.name)",
                                             mtime: unit.mtime))
                }
            } else {
                layout.units.append(Unit(path: path, group: "\(profile)/build-flat/\(crateName(crate.name))",
                                         mtime: crate.mtime))
            }
        }
    }

    private static func isHash(_ name: String) -> Bool {
        name.utf8.count == 16 && name.utf8.allSatisfy { ($0 >= 48 && $0 <= 57) || ($0 >= 97 && $0 <= 102) }
    }

    /// `ferros_core-3g8rhuhsysylv` → `ferros_core`.
    private static func crateName(_ name: String) -> String {
        guard let dash = name.lastIndex(of: "-") else { return name }
        return String(name[..<dash])
    }

    /// Walks everything in a `target/` outside its units.
    static func walkRest(_ layout: TargetLayout, buffer: UnsafeMutableRawPointer) -> Usage {
        let root = openDir(layout.path)
        guard root >= 0 else { return Usage() }
        defer { close(root) }
        var total = Usage()
        var profiles: [String] = []
        readEntries(root, buffer: buffer) { e in
            if e.isDir {
                profiles.append(e.name)
            } else {
                total.files += 1
                total.bytes += e.alloc / UInt64(e.links)
                total.privateBytes += e.privateSize / UInt64(e.links)
            }
        }
        for profile in profiles {
            let fd = openDir(root, profile)
            guard fd >= 0 else { continue }
            total += walk(fd, skip: layout.containers[profile] ?? [], dirs: nil, buffer: buffer)
            close(fd)
        }
        return total
    }

    /// Walks a unit, or reuses its cached usage when no directory in it changed.
    static func measure(_ unit: Unit, cache: UnitCache?, buffer: UnsafeMutableRawPointer) {
        if let usage = cache?.lookup(unit) {
            unit.usage = usage
            return
        }
        let fd = openDir(unit.path)
        guard fd >= 0 else { return }
        defer { close(fd) }
        var dirs = [DirStamp(rel: "", mtime: unit.mtime)]
        unit.usage = walk(fd, dirs: &dirs, buffer: buffer)
        cache?.store(unit, dirs: dirs)
    }

    /// Measures every target: discovery per target, then all units and rest walks across
    /// all cores, largest known first so the long ones do not start last.
    static func scanTargets(_ targets: [String], cache: UnitCache?, progress: ProgressLine?) -> [String: TargetLayout] {
        var layouts = [TargetLayout?](repeating: nil, count: targets.count)
        layouts.withUnsafeMutableBufferPointer { out in
            let base = out.baseAddress!
            DispatchQueue.concurrentPerform(iterations: targets.count) { i in
                base[i] = buffers.with { discover(target: targets[i], buffer: $0) }
            }
        }
        let found = layouts.compactMap { $0 }
        enum Job { case rest(TargetLayout), unit(Unit, String) }
        var jobs: [(Job, UInt64)] = []
        for layout in found {
            jobs.append((.rest(layout), UInt64.max))
            for unit in layout.units { jobs.append((.unit(unit, layout.path), cache?.hint(unit) ?? UInt64.max / 2)) }
        }
        jobs.sort { $0.1 > $1.1 }
        progress?.reset(total: jobs.count)
        parallelFor(jobs.count, workers: scanWorkers) { i in
            buffers.with { buffer in
                switch jobs[i].0 {
                case .rest(let layout):
                    layout.rest = walkRest(layout, buffer: buffer)
                    progress?.step(layout.path)
                case .unit(let unit, _):
                    measure(unit, cache: cache, buffer: buffer)
                    progress?.step(unit.path)
                }
            }
        }
        return Dictionary(found.map { ($0.path, $0) }, uniquingKeysWith: { a, _ in a })
    }

    /// Walker threads. APFS metadata reads stop scaling past about the performance-core
    /// count: on an M-series 4P+6E machine, 6 walkers beat 10 (1.5 s against 1.8 s, with half
    /// the kernel time). `FERROS_STORAGE_WORKERS` overrides it for measuring.
    static let scanWorkers: Int = {
        if let n = ProcessInfo.processInfo.environment["FERROS_STORAGE_WORKERS"].flatMap(Int.init), n > 0 { return n }
        var perf: Int32 = 0
        var size = MemoryLayout<Int32>.size
        if sysctlbyname("hw.perflevel0.physicalcpu", &perf, &size, nil, 0) == 0, perf > 0 {
            return min(ProcessInfo.processInfo.activeProcessorCount, Int(perf) + 2)
        }
        return max(2, ProcessInfo.processInfo.activeProcessorCount / 2)
    }()

    /// Runs `body(0..<count)` on `workers` threads pulling indices from a shared counter.
    static func parallelFor(_ count: Int, workers: Int, _ body: @escaping (Int) -> Void) {
        guard count > 0 else { return }
        let next = NSLock()
        var index = 0
        DispatchQueue.concurrentPerform(iterations: min(workers, count)) { _ in
            while true {
                next.lock()
                let i = index
                index += 1
                next.unlock()
                if i >= count { return }
                body(i)
            }
        }
    }
}
