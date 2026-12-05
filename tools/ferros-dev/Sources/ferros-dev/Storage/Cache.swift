import Darwin
import FerrosDevKit
import Foundation

extension Storage {
    /// A directory inside a cached unit and its mtime when the unit was measured.
    struct DirStamp: Codable {
        let rel: String
        let mtime: Int64
    }

    /// Unit sizes from the previous run, in `~/Library/Caches/ferros-storage/units-v1.json`.
    /// The directory keeps the tool's name from before it became `ferros-dev storage`, so an
    /// existing cache stays valid.
    ///
    /// A cached size is reused only when every directory recorded for the unit still has
    /// the same nanosecond mtime. Creating, deleting or renaming any file in a directory
    /// changes that directory's mtime, so a unit that gained or lost files is walked again.
    /// Checking costs one `lstat` per directory instead of reading every entry.
    ///
    /// Not detected by mtimes:
    /// - A file rewritten in place without a rename (Cargo's small fingerprint files); a few
    ///   bytes off.
    /// - Private (unshared) sizes shift when a clone elsewhere is created or deleted, with no
    ///   change inside the unit. So the cache expires after `maxAge`, and a clean that
    ///   deletes anything drops it.
    /// `--no-cache` neither reads nor writes it.
    final class UnitCache: @unchecked Sendable {
        struct Record: Codable {
            let dirs: [DirStamp]
            let usage: Usage
        }

        private var old: [String: Record]
        private var new: [String: Record] = [:]
        private let lock = NSLock()
        private let file: URL
        static let maxAge: TimeInterval = 6 * 3600

        private struct Stored: Codable {
            let saved: Date
            let units: [String: Record]
        }
        private(set) var hits = 0
        private(set) var misses = 0

        init() {
            let dir = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0]
                .appendingPathComponent("ferros-storage", isDirectory: true)
            file = dir.appendingPathComponent("units-v1.json")
            if let data = try? Data(contentsOf: file),
               let stored = try? JSONDecoder().decode(Stored.self, from: data),
               Date().timeIntervalSince(stored.saved) < Self.maxAge {
                old = stored.units
            } else {
                old = [:]
            }
        }

        /// Previous size, to schedule large units first.
        func hint(_ unit: Unit) -> UInt64? { old[unit.path]?.usage.bytes }

        func lookup(_ unit: Unit) -> Usage? {
            guard let record = old[unit.path], valid(record, unit) else {
                lock.lock()
                misses += 1
                lock.unlock()
                return nil
            }
            lock.lock()
            hits += 1
            new[unit.path] = record
            lock.unlock()
            return record.usage
        }

        func store(_ unit: Unit, dirs: [DirStamp]) {
            lock.lock()
            new[unit.path] = Record(dirs: dirs, usage: unit.usage)
            lock.unlock()
        }

        private func valid(_ record: Record, _ unit: Unit) -> Bool {
            guard let root = record.dirs.first, root.rel.isEmpty, root.mtime == unit.mtime else { return false }
            var st = stat()
            for dir in record.dirs.dropFirst() {
                guard lstat(unit.path + "/" + dir.rel, &st) == 0 else { return false }
                let mtime = Int64(st.st_mtimespec.tv_sec) * 1_000_000_000 + Int64(st.st_mtimespec.tv_nsec)
                if mtime != dir.mtime { return false }
            }
            return true
        }

        /// Writes the units seen this run (others are dropped), atomically.
        func save() {
            try? FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            if let data = try? JSONEncoder().encode(Stored(saved: Date(), units: new)) {
                try? data.write(to: file, options: .atomic)
            }
        }

        /// Forgets everything: deleting trees changes what the remaining ones share.
        func drop() {
            try? FileManager.default.removeItem(at: file)
        }
    }
}
