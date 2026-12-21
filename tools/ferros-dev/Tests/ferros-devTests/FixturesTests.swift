import FerrosDevKit
@testable import ferros_dev
import XCTest

/// `ferros-dev signed-ferros`'s cache: a signed copy is reused only while the size and
/// modification time of both the binary and the entitlements file are unchanged.
/// A counting stand-in replaces codesign except in `testRealCodesignCarriesEntitlement`.
final class FixturesTests: XCTestCase {
    private var dir = ""
    private var exe = ""
    private var entitlements = ""
    private var signed = ""
    private var signs = 0

    override func setUpWithError() throws {
        let fm = FileManager.default
        dir = fm.temporaryDirectory.path + "/ferros-signed-\(UUID().uuidString)"
        try fm.createDirectory(atPath: dir, withIntermediateDirectories: true)
        let root = dir
        addTeardownBlock { try? FileManager.default.removeItem(atPath: root) }
        exe = dir + "/ferros"
        try TestExecutables.copy(TestExecutables.trueSource, to: exe)
        entitlements = dir + "/ferros.entitlements"
        try entitlementsPlist(debugger: true).write(toFile: entitlements, atomically: true, encoding: .utf8)
        signed = exe + "-signed"
        signs = 0
        // Fixed, distinct times, so a change never hides inside the clock's resolution.
        try setMtime(exe, 1_000_000)
        try setMtime(entitlements, 1_000_000)
    }

    private func entitlementsPlist(debugger: Bool) -> String {
        """
        <?xml version="1.0" encoding="UTF-8"?>
        <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
        <plist version="1.0"><dict>
        <key>com.apple.security.cs.debugger</key><\(debugger ? "true" : "false")/>
        </dict></plist>
        """
    }

    private func setMtime(_ path: String, _ seconds: TimeInterval) throws {
        try FileManager.default.setAttributes([.modificationDate: Date(timeIntervalSince1970: seconds)],
                                              ofItemAtPath: path)
    }

    private func ensure() throws -> String {
        try SignedFerros.ensureSigned(exe: exe, entitlements: entitlements, signed: signed) { _, _ in
            self.signs += 1
            return nil
        }
    }

    func testFirstCallSignsAndSecondReuses() throws {
        let path = try ensure()
        XCTAssertEqual(path, Reap.canonical(signed))
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: signed))
        XCTAssertEqual(signs, 1)
        XCTAssertEqual(try ensure(), path)
        XCTAssertEqual(signs, 1)
    }

    /// Issue #633: the old cache compared only the copy's and the binary's mtimes.
    func testTouchingEntitlementsForcesResign() throws {
        _ = try ensure()
        try setMtime(entitlements, 2_000_000)
        _ = try ensure()
        XCTAssertEqual(signs, 2)
        _ = try ensure()
        XCTAssertEqual(signs, 2)
    }

    /// A touch that moves the time backwards (a checkout of an older commit) re-signs too.
    func testOlderEntitlementsMtimeForcesResign() throws {
        _ = try ensure()
        try setMtime(entitlements, 500_000)
        _ = try ensure()
        XCTAssertEqual(signs, 2)
    }

    func testEditedEntitlementsSameMtimeForcesResign() throws {
        _ = try ensure()
        try entitlementsPlist(debugger: true).appending("\n").write(toFile: entitlements, atomically: true,
                                                                    encoding: .utf8)
        try setMtime(entitlements, 1_000_000)
        _ = try ensure()
        XCTAssertEqual(signs, 2)
    }

    func testRebuiltBinaryForcesResign() throws {
        _ = try ensure()
        try setMtime(exe, 2_000_000)
        _ = try ensure()
        XCTAssertEqual(signs, 2)
    }

    func testMissingCopyForcesResign() throws {
        _ = try ensure()
        try FileManager.default.removeItem(atPath: signed)
        _ = try ensure()
        XCTAssertEqual(signs, 2)
    }

    func testFailedSignLeavesNoCopyAndNoKey() throws {
        XCTAssertThrowsError(
            try SignedFerros.ensureSigned(exe: exe, entitlements: entitlements, signed: signed) { _, _ in "nope" })
        let left = try FileManager.default.contentsOfDirectory(atPath: dir).sorted()
        XCTAssertEqual(left, ["ferros", "ferros.entitlements"])
    }

    func testCargoBuildArgsUnifyDebugFeaturesAndKeepReleaseDefault() {
        let debug = SignedFerros.cargoBuildArgs(release: false)
        XCTAssertTrue(debug.contains("--package=ferros"))
        XCTAssertTrue(debug.contains("--bin=ferros"))
        XCTAssertTrue(debug.contains("--message-format=json"))
        XCTAssertTrue(debug.contains("--features=\(SignedFerros.debugFeatures)"))
        XCTAssertFalse(debug.contains("--release"))

        let release = SignedFerros.cargoBuildArgs(release: true)
        XCTAssertTrue(release.contains("--package=ferros"))
        XCTAssertTrue(release.contains("--bin=ferros"))
        XCTAssertTrue(release.contains("--message-format=json"))
        XCTAssertTrue(release.contains("--release"))
        XCTAssertFalse(release.contains { $0.hasPrefix("--features") })
    }

    func testExecutableFromCargoJSON() {
        let json = """
            {"reason":"compiler-artifact","target":{"kind":["lib"],"name":"x"},"executable":null}
            {"reason":"compiler-artifact","target":{"kind":["bin"],"name":"ferros"},"executable":"/t/debug/ferros"}
            {"reason":"build-finished","success":true}
            """
        XCTAssertEqual(SignedFerros.executable(cargoJSON: json), "/t/debug/ferros")
        XCTAssertNil(SignedFerros.executable(cargoJSON: "{\"reason\":\"build-finished\"}"))
    }

    /// With real codesign, a changed entitlements file reaches the copy's signature.
    func testRealCodesignCarriesEntitlement() throws {
        func debuggerEntitlement() -> Bool {
            let out = FerrosDevKit.run("codesign", ["-d", "--entitlements", "-", "--xml", signed])
            return out.ok && out.stdout.contains("com.apple.security.cs.debugger</key><true/>")
        }
        try entitlementsPlist(debugger: false).write(toFile: entitlements, atomically: true, encoding: .utf8)
        _ = try SignedFerros.ensureSigned(exe: exe, entitlements: entitlements, signed: signed)
        XCTAssertFalse(debuggerEntitlement())
        try entitlementsPlist(debugger: true).write(toFile: entitlements, atomically: true, encoding: .utf8)
        try setMtime(entitlements, 3_000_000)
        _ = try SignedFerros.ensureSigned(exe: exe, entitlements: entitlements, signed: signed)
        XCTAssertTrue(debuggerEntitlement())
    }
}
