import Foundation

let profiles = ["debug", "release"]

/// Cargo outputs untouched for `days`, keeping the newest unit of each crate.
///
/// Cargo never deletes a unit it stopped using. Each change to a crate, its features, or
/// its build-script inputs leaves the previous one behind:
/// - `<profile>/build/<crate>/<hash>/` (Cargo's newer layout) and `<profile>/build/<crate>-<hash>/`.
///   `ferros-tests` is the large one: every build-script run keeps its compiled fixtures.
/// - `<profile>/incremental/<crate>-<hash>/`: one session directory per crate and test target.
/// Cargo rebuilds a deleted unit the next time a build needs it, so sweeping is always safe.
func staleUnits(target: String, days: Double) -> [String] {
    let cutoff = Date().addingTimeInterval(-days * 86_400)
    var groups: [String: [String]] = [:]
    for profile in profiles {
        let root = target + "/" + profile
        for crate in children(root + "/build") where isDirectory(crate) {
            let units = children(crate).filter(isDirectory)
            let name = (crate as NSString).lastPathComponent
            if !units.isEmpty && units.allSatisfy({ isHash(($0 as NSString).lastPathComponent) }) {
                groups["\(profile)/build/\(name)", default: []] += units
            } else {
                groups["\(profile)/build-flat/\(crateName(name))", default: []].append(crate)
            }
        }
        for unit in children(root + "/incremental") where isDirectory(unit) {
            let name = (unit as NSString).lastPathComponent
            groups["\(profile)/incremental/\(crateName(name))", default: []].append(unit)
        }
    }
    var stale: [String] = []
    for units in groups.values {
        let dated = units.map { (modified($0) ?? .distantPast, $0) }.sorted { $0.0 < $1.0 }
        for (when, unit) in dated.dropLast() where when < cutoff {  // newest of each group stays
            stale.append(unit)
        }
    }
    return stale
}

private func isHash(_ name: String) -> Bool {
    name.count == 16 && name.allSatisfy { $0.isHexDigit && !$0.isUppercase }
}

/// `ferros_core-3g8rhuhsysylv` → `ferros_core`.
private func crateName(_ name: String) -> String {
    guard let dash = name.lastIndex(of: "-") else { return name }
    return String(name[..<dash])
}
