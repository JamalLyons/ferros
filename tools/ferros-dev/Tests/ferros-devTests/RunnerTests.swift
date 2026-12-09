import Darwin
import FerrosDevKit
@testable import ferros_dev
import XCTest

/// Tests for `ferros-dev runner`: warm stamp hits, stamp misses (rebuilt binary,
/// changed entitlements, deleted copy), unsigned mode, fallback on codesign failure,
/// stale staging sweep, and concurrent signing under `flock`.
final class RunnerTests: XCTestCase {
    private var dir = ""
    private var exe = ""
    private var entitlements = ""

    override func setUpWithError() throws {
        let fm = FileManager.default
        dir = fm.temporaryDirectory.path + "/ferros-runner-\(UUID().uuidString)"
        try fm.createDirectory(atPath: dir, withIntermediateDirectories: true)
        let root = dir
        addTeardownBlock { try? FileManager.default.removeItem(atPath: root) }

        exe = dir + "/test-bin"
        try "#!/bin/sh\nexit 0\n".write(toFile: exe, atomically: true, encoding: .utf8)
        chmod(exe, 0o755)

        entitlements = dir + "/ferros.entitlements"
        try entitlementsPlist(debugger: true).write(toFile: entitlements, atomically: true, encoding: .utf8)

        // Fixed mtimes so changes never hide inside filesystem timestamp granularity.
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
        try FileManager.default.setAttributes(
            [.modificationDate: Date(timeIntervalSince1970: seconds)],
            ofItemAtPath: path
        )
    }

    /// Thread-safe fake signer that records whether a path carries the debugger entitlement
    /// via a sidecar marker byte appended (or tracked in a set) so we can count exact calls.
    private final class FakeSigner {
        private let lock = NSLock()
        private var entitled: Set<String> = []
        var available = true
        var failWith: String?
        var signDelaySeconds: TimeInterval = 0
        private(set) var checkCalls = 0
        private(set) var signCalls = 0

        func markEntitled(_ path: String, _ value: Bool) {
            lock.lock()
            defer { lock.unlock() }
            if value { entitled.insert(path) } else { entitled.remove(path) }
        }

        var signer: Runner.Signer {
            Runner.Signer(
                isAvailable: { self.available },
                hasDebuggerEntitlement: { path in
                    self.lock.lock()
                    self.checkCalls += 1
                    let has = self.entitled.contains(path)
                    self.lock.unlock()
                    // Also treat a file whose contents contain our fake marker as entitled,
                    // since candidate files are renamed from temp staging into `<cache>/<key>/`.
                    if has { return true }
                    if let text = try? String(contentsOfFile: path, encoding: .utf8),
                       text.contains("#FAKE_SIGNED_ENTITLED") {
                        return true
                    }
                    return false
                },
                sign: { path, entPath in
                    if self.signDelaySeconds > 0 {
                        Thread.sleep(forTimeInterval: self.signDelaySeconds)
                    }
                    self.lock.lock()
                    self.signCalls += 1
                    let failure = self.failWith
                    self.lock.unlock()
                    if let failure { return failure }
                    let marker = entPath != nil ? "\n#FAKE_SIGNED_ENTITLED\n" : "\n#FAKE_UNSIGNED\n"
                    if let existing = try? String(contentsOfFile: path, encoding: .utf8) {
                        let cleaned = existing
                            .replacingOccurrences(of: "\n#FAKE_SIGNED_ENTITLED\n", with: "")
                            .replacingOccurrences(of: "\n#FAKE_UNSIGNED\n", with: "")
                        try? (cleaned + marker).write(toFile: path, atomically: true, encoding: .utf8)
                        chmod(path, 0o755)
                    }
                    return nil
                }
            )
        }
    }

    // MARK: - Stamp Hit

    func testWarmStampHitSkipsCodesignCompletely() {
        let fake = FakeSigner()
        var warnings: [String] = []

        // Cold miss: prepares and signs once.
        let first = Runner.resolve(
            exe: exe, entitlements: entitlements, unsigned: false,
            signer: fake.signer, warn: { warnings.append($0) }
        )
        defer { first.releaseLock() }
        XCTAssertNotEqual(first.executable, exe)
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: first.executable))
        XCTAssertNotNil(first.lockFd)
        XCTAssertEqual(fake.signCalls, 1)
        XCTAssertTrue(warnings.isEmpty, "unexpected warnings: \(warnings)")

        // Release the exclusive lock (as execvp's O_CLOEXEC would) before the warm hit.
        first.releaseLock()
        let checksAfterCold = fake.checkCalls

        // Warm hit: must reuse the stamped copy with zero codesign checks and zero signs.
        let second = Runner.resolve(
            exe: exe, entitlements: entitlements, unsigned: false,
            signer: fake.signer, warn: { warnings.append($0) }
        )
        defer { second.releaseLock() }
        XCTAssertEqual(second.executable, first.executable)
        XCTAssertNotNil(second.lockFd)
        XCTAssertEqual(fake.signCalls, 1)
        XCTAssertEqual(fake.checkCalls, checksAfterCold)
        XCTAssertTrue(warnings.isEmpty)
    }

    // MARK: - Stamp Misses

    func testRebuiltBinaryCausesStampMissResignsAndPrunesOldCopy() throws {
        let fake = FakeSigner()
        let first = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: false, signer: fake.signer)
        let firstPath = first.executable
        first.releaseLock()
        XCTAssertEqual(fake.signCalls, 1)

        // Rebuild the binary (different bytes and mtime).
        try "#!/bin/sh\n# v2\nexit 0\n".write(toFile: exe, atomically: true, encoding: .utf8)
        chmod(exe, 0o755)
        try setMtime(exe, 2_000_000)

        let second = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: false, signer: fake.signer)
        defer { second.releaseLock() }
        XCTAssertNotEqual(second.executable, firstPath)
        XCTAssertEqual(fake.signCalls, 2)
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: second.executable))
        // Old cached copy must have been pruned.
        XCTAssertFalse(FileManager.default.fileExists(atPath: firstPath))
    }

    func testChangedEntitlementsCausesStampMissAndResigns() throws {
        let fake = FakeSigner()
        let first = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: false, signer: fake.signer)
        let firstPath = first.executable
        first.releaseLock()
        XCTAssertEqual(fake.signCalls, 1)

        try (entitlementsPlist(debugger: true) + "\n").write(toFile: entitlements, atomically: true, encoding: .utf8)
        try setMtime(entitlements, 2_000_000)

        let second = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: false, signer: fake.signer)
        defer { second.releaseLock() }
        XCTAssertNotEqual(second.executable, firstPath)
        XCTAssertEqual(fake.signCalls, 2)
        XCTAssertFalse(FileManager.default.fileExists(atPath: firstPath))
    }

    func testDeletedCachedCopyRecoversOnNextRun() throws {
        let fake = FakeSigner()
        let first = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: false, signer: fake.signer)
        let firstPath = first.executable
        first.releaseLock()
        XCTAssertEqual(fake.signCalls, 1)

        // Delete the cached binary while leaving `.stamp` intact.
        try FileManager.default.removeItem(atPath: firstPath)

        let second = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: false, signer: fake.signer)
        defer { second.releaseLock() }
        XCTAssertEqual(second.executable, firstPath)
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: second.executable))
        XCTAssertEqual(fake.signCalls, 2)
    }

    // MARK: - Modes & Fallbacks

    func testAlreadyEntitledBinaryRunsDirectlyWithoutCache() {
        let fake = FakeSigner()
        fake.markEntitled(exe, true)
        let prepared = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: false, signer: fake.signer)
        defer { prepared.releaseLock() }
        XCTAssertEqual(prepared.executable, exe)
        XCTAssertNil(prepared.lockFd)
        XCTAssertEqual(fake.signCalls, 0)
    }

    func testUnsignedModeStripsEntitlementAndHitsStamp() {
        let fake = FakeSigner()
        fake.markEntitled(exe, true)

        let first = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: true, signer: fake.signer)
        let firstPath = first.executable
        first.releaseLock()
        XCTAssertNotEqual(firstPath, exe)
        XCTAssertTrue(firstPath.contains("/unsigned/"))
        XCTAssertEqual(fake.signCalls, 1)

        let checksAfterCold = fake.checkCalls
        let second = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: true, signer: fake.signer)
        defer { second.releaseLock() }
        XCTAssertEqual(second.executable, firstPath)
        XCTAssertEqual(fake.signCalls, 1)
        XCTAssertEqual(fake.checkCalls, checksAfterCold)
    }

    func testUnsignedModeRunsAlreadyUnsignedBinaryDirectly() {
        let fake = FakeSigner()
        let prepared = Runner.resolve(exe: exe, entitlements: entitlements, unsigned: true, signer: fake.signer)
        defer { prepared.releaseLock() }
        XCTAssertEqual(prepared.executable, exe)
        XCTAssertNil(prepared.lockFd)
        XCTAssertEqual(fake.signCalls, 0)
    }

    func testCodesignFailureWarnsAndFallsBackToOriginal() {
        let fake = FakeSigner()
        fake.failWith = "simulated codesign error"
        var warnings: [String] = []

        let prepared = Runner.resolve(
            exe: exe, entitlements: entitlements, unsigned: false,
            signer: fake.signer, warn: { warnings.append($0) }
        )
        defer { prepared.releaseLock() }
        XCTAssertEqual(prepared.executable, exe)
        XCTAssertEqual(fake.signCalls, 1)
        XCTAssertTrue(warnings.contains { $0.contains("codesign failed") })
    }

    func testMissingEntitlementsWarnsAndFallsBackToOriginal() {
        let fake = FakeSigner()
        var warnings: [String] = []

        let prepared = Runner.resolve(
            exe: exe, entitlements: dir + "/missing.entitlements", unsigned: false,
            signer: fake.signer, warn: { warnings.append($0) }
        )
        defer { prepared.releaseLock() }
        XCTAssertEqual(prepared.executable, exe)
        XCTAssertEqual(fake.signCalls, 0)
        XCTAssertTrue(warnings.contains { $0.contains("entitlements file not found") })
    }

    func testMissingCodesignWarnsAndFallsBackToOriginal() {
        let fake = FakeSigner()
        fake.available = false
        var warnings: [String] = []

        let prepared = Runner.resolve(
            exe: exe, entitlements: entitlements, unsigned: false,
            signer: fake.signer, warn: { warnings.append($0) }
        )
        defer { prepared.releaseLock() }
        XCTAssertEqual(prepared.executable, exe)
        XCTAssertEqual(fake.signCalls, 0)
        XCTAssertTrue(warnings.contains { $0.contains("codesign not found") })
    }

    // MARK: - Concurrent Signing

    func testConcurrentColdSigningSerializesAndSignsOnce() throws {
        let fake = FakeSigner()
        // Hold codesign long enough so all workers contend on the cache directory flock.
        fake.signDelaySeconds = 0.05

        let workers = 12
        let resultsLock = NSLock()
        var paths: [String] = []
        var warnings: [String] = []

        DispatchQueue.concurrentPerform(iterations: workers) { _ in
            let prepared = Runner.resolve(
                exe: exe, entitlements: entitlements, unsigned: false,
                signer: fake.signer, warn: { msg in
                    resultsLock.lock()
                    warnings.append(msg)
                    resultsLock.unlock()
                }
            )
            let path = prepared.executable
            XCTAssertTrue(FileManager.default.isExecutableFile(atPath: path))
            prepared.releaseLock()

            resultsLock.lock()
            paths.append(path)
            resultsLock.unlock()
        }

        XCTAssertTrue(warnings.isEmpty, "unexpected warnings: \(warnings)")
        XCTAssertEqual(paths.count, workers)
        XCTAssertEqual(Set(paths).count, 1, "all concurrent callers should resolve the same cached copy")
        XCTAssertNotEqual(paths[0], exe)
        // The first holder of LOCK_EX signs and writes `.stamp`; every waiting worker
        // sees the matching stamp under LOCK_EX and reuses it without re-signing.
        XCTAssertEqual(fake.signCalls, 1)

        // No stale `.ferros-signing.*` temp directories should remain.
        let cacheDir = Runner.cacheDirectory(exeDir: dir, basename: "test-bin", mode: .signed)
        let entries = try FileManager.default.contentsOfDirectory(atPath: cacheDir)
        XCTAssertFalse(entries.contains { $0.hasPrefix(".ferros-signing.") }, "leftover staging dirs: \(entries)")
        XCTAssertEqual(entries.filter { !$0.hasPrefix(".") }.count, 1)
    }

    // MARK: - Stale Staging Sweep

    func testSweepRemovesOldStagingDirsAndKeepsFreshOnes() throws {
        let fm = FileManager.default
        let cacheDir = dir + "/cache"
        let stale = cacheDir + "/.ferros-signing.old12345"
        let fresh = cacheDir + "/.ferros-signing.new12345"
        try fm.createDirectory(atPath: stale, withIntermediateDirectories: true)
        try fm.createDirectory(atPath: fresh, withIntermediateDirectories: true)

        let now = Date(timeIntervalSince1970: 10_000_000)
        try setMtime(stale, now.timeIntervalSince1970 - 7200)
        try setMtime(fresh, now.timeIntervalSince1970 - 60)

        Runner.sweepStaleStaging(cacheDir: cacheDir, maxAge: 3600, now: now)

        XCTAssertFalse(fm.fileExists(atPath: stale))
        XCTAssertTrue(fm.fileExists(atPath: fresh))
    }

    // MARK: - Real Codesign Integration

    func testRealCodesignAppliesDebuggerEntitlementAndHitsStamp() throws {
        let fm = FileManager.default
        let realExe = dir + "/real-true"
        try TestExecutables.copy(TestExecutables.trueSource, to: realExe)
        var warnings: [String] = []

        let first = Runner.resolve(
            exe: realExe, entitlements: entitlements, unsigned: false,
            signer: .live, warn: { warnings.append($0) }
        )
        let signedPath = first.executable
        first.releaseLock()
        XCTAssertTrue(warnings.isEmpty, "unexpected warnings: \(warnings)")
        XCTAssertNotEqual(signedPath, realExe)
        XCTAssertTrue(Runner.Signer.live.hasDebuggerEntitlement(signedPath))

        // Running the signed copy succeeds.
        let execOut = FerrosDevKit.run(signedPath, [])
        XCTAssertTrue(execOut.ok, "signed copy failed: \(execOut.stderr)")

        // Second resolve hits the stamp.
        let second = Runner.resolve(
            exe: realExe, entitlements: entitlements, unsigned: false,
            signer: .live, warn: { warnings.append($0) }
        )
        defer { second.releaseLock() }
        XCTAssertEqual(second.executable, signedPath)
        XCTAssertTrue(warnings.isEmpty)
    }

    // MARK: - Router Registration

    func testRunnerSubcommandRegisteredAndShowsHelp() {
        XCTAssertEqual(Commands.all.map(\.name).filter { $0 == "runner" }.count, 1)
        XCTAssertEqual(Runner.main(["--help"]), 0)
        XCTAssertEqual(Runner.main([]), 2)
    }
}
