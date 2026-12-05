import FerrosDevKit
import Foundation

extension Storage {
    /// Units untouched for `days`, keeping the newest unit of each group.
    ///
    /// Cargo never deletes a unit it stopped using; each change to a crate, its features or
    /// its build-script inputs leaves the previous one behind. `ferros-tests` is the large
    /// one: every build-script run keeps its compiled fixtures. Cargo rebuilds a deleted unit
    /// the next time a build needs it, so sweeping is always safe.
    static func staleUnits(_ units: [Unit], days: Double) -> [Unit] {
        let cutoff = Int64((Date().timeIntervalSince1970 - days * 86_400) * 1e9)
        var groups: [String: [Unit]] = [:]
        for unit in units { groups[unit.group, default: []].append(unit) }
        var stale: [Unit] = []
        for group in groups.values {
            let sorted = group.sorted { $0.mtime < $1.mtime }
            stale += sorted.dropLast().filter { $0.mtime < cutoff }  // newest of each group stays
        }
        return stale
    }
}
