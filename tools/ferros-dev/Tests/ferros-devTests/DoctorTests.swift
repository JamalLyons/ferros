import FerrosDevKit
@testable import ferros_dev
import XCTest

/// Evaluation, arguments and output of `ferros-dev doctor`; nothing here reads a signature,
/// the authorization database, or the toolchains.
final class DoctorTests: XCTestCase {
    private let key = "com.apple.security.cs.debugger"
    private let fix = "just sign-debugger target/debug/ferros"

    private func signed(_ entitlements: Set<String>, adhoc: Bool = true) -> Doctor.Signature {
        Doctor.Signature(state: .valid, adhoc: adhoc, entitlements: entitlements)
    }

    // MARK: Debugger signature and entitlement

    func testSignedWithEntitlementPasses() {
        let sig = signed([key])
        XCTAssertEqual(Doctor.signatureCheck(path: "target/debug/ferros", sig, fix: fix).status, .pass)
        XCTAssertEqual(Doctor.signatureCheck(path: "target/debug/ferros", sig, fix: fix).detail,
                       "target/debug/ferros: valid ad-hoc signature")
        XCTAssertEqual(Doctor.entitlementCheck(path: "target/debug/ferros", sig, required: [key], fix: fix),
                       Doctor.Check("debugger-entitlement", .pass, "target/debug/ferros has \(key)"))
    }

    /// What `codesign --force --sign - target/debug/ferros` (or a fresh cargo build) leaves.
    func testAdhocWithoutEntitlementFailsWithSignDebuggerFix() {
        let sig = signed([])
        XCTAssertEqual(Doctor.signatureCheck(path: "target/debug/ferros", sig, fix: fix).status, .pass)
        let check = Doctor.entitlementCheck(path: "target/debug/ferros", sig, required: [key], fix: fix)
        XCTAssertEqual(check.status, .fail)
        XCTAssertEqual(check.fix, "just sign-debugger target/debug/ferros")
        XCTAssertTrue(check.detail.contains("lacks \(key)"), check.detail)
    }

    func testEntitlementSetToFalseIsMissing() {
        // probeSignature keeps only keys whose value is true, so a false key never arrives.
        XCTAssertEqual(Doctor.entitlementCheck(path: "p", signed(["other"]), required: [key], fix: fix).status, .fail)
    }

    func testUnsignedAndInvalidFail() {
        for state in [Doctor.Signature.State.unsigned, .invalid("bad")] {
            let sig = Doctor.Signature(state: state)
            XCTAssertEqual(Doctor.signatureCheck(path: "p", sig, fix: fix).status, .fail)
            XCTAssertEqual(Doctor.signatureCheck(path: "p", sig, fix: fix).fix, fix)
            XCTAssertEqual(Doctor.entitlementCheck(path: "p", sig, required: [key], fix: fix).status, .fail)
            XCTAssertEqual(Doctor.entitlementCheck(path: "p", sig, required: [key], fix: fix).fix, fix)
        }
    }

    func testMissingBinarySkipsWithBuildHint() {
        let sig = Doctor.Signature(state: .missing)
        let signature = Doctor.signatureCheck(path: "target/debug/ferros", sig, fix: fix)
        XCTAssertEqual(signature.status, .skip)
        XCTAssertEqual(signature.fix, "just build")
        let entitlement = Doctor.entitlementCheck(path: "target/debug/ferros", sig, required: [key], fix: fix)
        XCTAssertEqual(entitlement.status, .skip)
        XCTAssertEqual(entitlement.fix, "just build && \(fix)")
    }

    // MARK: Runner copies

    func testNoRunnerCopiesSkips() {
        XCTAssertEqual(Doctor.runnerCopiesCheck([], required: [key]).status, .skip)
    }

    func testRunnerCopies() {
        let good = Doctor.RunnerCopy(path: "a/1/x", cacheDir: "a", signature: signed([key]))
        let bad = Doctor.RunnerCopy(path: "b/2/y", cacheDir: "b dir", signature: signed([]))
        XCTAssertEqual(Doctor.runnerCopiesCheck([good], required: [key]).detail, "1 cached signed copy has \(key)")
        XCTAssertEqual(Doctor.runnerCopiesCheck([good, good], required: [key]).status, .pass)
        let check = Doctor.runnerCopiesCheck([good, bad, bad], required: [key])
        XCTAssertEqual(check.status, .fail)
        XCTAssertTrue(check.detail.hasPrefix("2 of 3 cached signed copies"), check.detail)
        XCTAssertEqual(check.fix, "rm -rf 'b dir' && just test-integration")
    }

    /// A runner cache tree under a temp dir: `<root>/deps/<exe>` (when `original`) and
    /// `<root>/deps/.ferros-runner/<exe>/signed/<key>/<exe>` for each key.
    private func makeCache(exe: String, keys: [String], original: Bool, stampKey: String?) throws -> (root: String, cache: String) {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent("doctor-\(UUID().uuidString)").path
        addTeardownBlock { try? fm.removeItem(atPath: root) }
        let cache = "\(root)/deps/.ferros-runner/\(exe)/signed"
        try fm.createDirectory(atPath: cache, withIntermediateDirectories: true)
        if original { XCTAssertTrue(fm.createFile(atPath: "\(root)/deps/\(exe)", contents: Data())) }
        for key in keys {
            try fm.createDirectory(atPath: "\(cache)/\(key)", withIntermediateDirectories: true)
            XCTAssertTrue(fm.createFile(atPath: "\(cache)/\(key)/\(exe)", contents: Data()))
        }
        if let stampKey {
            // As the runner writes it: identity, then the copy's path (from an older target/ location).
            try "1:2:3:4:5 6:7:8:9:10 \n/elsewhere/deps/.ferros-runner/\(exe)/signed/\(stampKey)/\(exe)\n"
                .write(toFile: cache + "/.stamp", atomically: true, encoding: .utf8)
        }
        return (root, cache)
    }

    func testLiveCopiesPrefersStampedKey() throws {
        let (_, cache) = try makeCache(exe: "native-abc", keys: ["old", "new"], original: true, stampKey: "new")
        XCTAssertEqual(Doctor.liveCopies(cache: cache), ["\(cache)/new/native-abc"])
    }

    func testLiveCopiesIgnoresCacheWhoseExecutableIsGone() throws {
        let (_, cache) = try makeCache(exe: "native-old", keys: ["k"], original: false, stampKey: "k")
        XCTAssertEqual(Doctor.liveCopies(cache: cache), [])
    }

    func testLiveCopiesWithoutUsableStampListsEveryKey() throws {
        let (_, cache) = try makeCache(exe: "native-abc", keys: ["b", "a"], original: true, stampKey: nil)
        XCTAssertEqual(Doctor.liveCopies(cache: cache), ["\(cache)/a/native-abc", "\(cache)/b/native-abc"])
        // A stamp naming a key that is no longer there falls back too.
        let (_, stale) = try makeCache(exe: "native-abc", keys: ["a"], original: true, stampKey: "gone")
        XCTAssertEqual(Doctor.liveCopies(cache: stale), ["\(stale)/a/native-abc"])
    }

    func testRunnerCacheDirsFindsLiveCachesOnly() throws {
        let (root, cache) = try makeCache(exe: "native-abc", keys: ["k"], original: true, stampKey: "k")
        // `root` plays a profile dir (it has deps/); a sibling profile under a triple dir
        // with only build/ is found too.
        let fm = FileManager.default
        let target = fm.temporaryDirectory.appendingPathComponent("doctor-target-\(UUID().uuidString)").path
        addTeardownBlock { try? fm.removeItem(atPath: target) }
        try fm.createDirectory(atPath: target + "/aarch64-apple-darwin", withIntermediateDirectories: true)
        try fm.moveItem(atPath: root, toPath: target + "/debug")
        try fm.createDirectory(atPath: target + "/aarch64-apple-darwin/release/build/pkg/1/out/.ferros-runner/t/signed/k",
                               withIntermediateDirectories: true)
        try fm.createDirectory(atPath: target + "/debug/build/old-2/out/.ferros-runner/u/signed", withIntermediateDirectories: true)
        _ = cache
        XCTAssertEqual(Doctor.runnerCacheDirs(target: target), [
            target + "/aarch64-apple-darwin/release/build/pkg/1/out/.ferros-runner/t/signed",
            target + "/debug/deps/.ferros-runner/native-abc/signed",
            target + "/debug/build/old-2/out/.ferros-runner/u/signed",
        ])
        // The build-script cache's executable (out/t) does not exist, so it holds no live copy.
        XCTAssertEqual(Doctor.liveCopies(cache: target + "/aarch64-apple-darwin/release/build/pkg/1/out/.ferros-runner/t/signed"), [])
    }

    // MARK: Entitlement values

    func testOnlyCFBooleanTrueCounts() {
        XCTAssertTrue(Doctor.isTrue(kCFBooleanTrue as Any))
        XCTAssertTrue(Doctor.isTrue(true))
        XCTAssertFalse(Doctor.isTrue(kCFBooleanFalse as Any))
        XCTAssertFalse(Doctor.isTrue(NSNumber(value: 1)))
        XCTAssertFalse(Doctor.isTrue(1))
        XCTAssertFalse(Doctor.isTrue("true"))
    }

    // MARK: system.privilege.taskport

    func testClassify() {
        XCTAssertEqual(Doctor.classify(["class": "allow"]), .allow)
        XCTAssertEqual(Doctor.classify(["class": "rule", "rule": ["allow"]]), .allow)
        XCTAssertEqual(Doctor.classify(["class": "deny"]), .deny)
        XCTAssertEqual(Doctor.classify(["class": "rule", "rule": ["deny"]]), .deny)
        XCTAssertEqual(Doctor.classify(["class": "user", "group": "_developer", "authenticate-user": true]),
                       .user(group: "_developer", authenticate: true))
        XCTAssertEqual(Doctor.classify(["class": "rule", "rule": ["is-developer"]]), .user(group: "_developer", authenticate: false))
        XCTAssertEqual(Doctor.classify(["class": "rule", "rule": "authenticate-developer"]),
                       .user(group: "_developer", authenticate: true))
        XCTAssertEqual(Doctor.classify(["class": "evaluate-mechanisms"]), .other("class evaluate-mechanisms"))
    }

    func testTaskportVerdicts() {
        let defaultRule = Doctor.Rule.user(group: "_developer", authenticate: true)
        XCTAssertEqual(Doctor.taskportCheck(.allow, graphic: false).status, .pass)
        XCTAssertEqual(Doctor.taskportCheck(defaultRule, graphic: true).status, .pass)
        XCTAssertTrue(Doctor.taskportCheck(defaultRule, graphic: true).detail.contains("(macOS default)"))
        let staff = Doctor.taskportCheck(.user(group: "staff", authenticate: true), graphic: true)
        XCTAssertEqual(staff.status, .pass)
        XCTAssertFalse(staff.detail.contains("macOS default"), staff.detail)
        XCTAssertFalse(Doctor.taskportCheck(.user(group: "_developer", authenticate: false), graphic: true).detail.contains("macOS default"))
        let headless = Doctor.taskportCheck(defaultRule, graphic: false)
        XCTAssertEqual(headless.status, .warn)
        XCTAssertEqual(headless.fix, "sudo security authorizationdb write system.privilege.taskport allow")
        XCTAssertEqual(Doctor.taskportCheck(.user(group: "_developer", authenticate: false), graphic: false).status, .pass)
        XCTAssertEqual(Doctor.taskportCheck(.deny, graphic: true).status, .fail)
        XCTAssertEqual(Doctor.taskportCheck(.other("x"), graphic: true).status, .warn)
        XCTAssertEqual(Doctor.taskportCheck(nil, error: "-60005", graphic: true).status, .warn)
    }

    // MARK: Developer Tools and _developer

    func testDevTools() {
        XCTAssertEqual(Doctor.devToolsCheck(output: "Developer mode is currently enabled.", status: 0).status, .pass)
        let disabled = Doctor.devToolsCheck(output: "Developer mode is currently disabled.", status: 0)
        XCTAssertEqual(disabled.status, .fail)
        XCTAssertEqual(disabled.fix, "sudo DevToolsSecurity -enable")
        XCTAssertEqual(Doctor.devToolsCheck(output: nil, status: 127).status, .warn)
    }

    func testDeveloperGroup() {
        XCTAssertEqual(Doctor.developerGroupCheck(user: "me", member: { _ in true }, rule: nil).status, .pass)
        let out = Doctor.developerGroupCheck(user: "me", member: { _ in false }, rule: .user(group: "_developer", authenticate: true))
        XCTAssertEqual(out.status, .fail)
        XCTAssertEqual(out.fix, "sudo dseditgroup -o edit -a me -t user _developer")
        XCTAssertEqual(Doctor.developerGroupCheck(user: "me", member: { _ in false }, rule: .allow).status, .warn)
        XCTAssertEqual(Doctor.developerGroupCheck(user: "me", member: { _ in nil }, rule: nil).status, .warn)
    }

    func testDeveloperGroupUsesTheRulesGroup() {
        let rule = Doctor.Rule.user(group: "admin", authenticate: false)
        var asked: [String] = []
        let out = Doctor.developerGroupCheck(user: "me", member: { asked.append($0); return false }, rule: rule)
        XCTAssertEqual(asked, ["admin"])
        XCTAssertEqual(out.status, .fail)
        XCTAssertEqual(out.detail, "me is not in admin, which system.privilege.taskport requires")
        XCTAssertEqual(out.fix, "sudo dseditgroup -o edit -a me -t user admin")
        XCTAssertEqual(Doctor.developerGroupCheck(user: "me", member: { _ in true }, rule: rule).detail, "me is in admin")
        // A user rule without a group falls back to _developer.
        XCTAssertEqual(Doctor.ruleGroup(.user(group: nil, authenticate: true)), "_developer")
    }

    // MARK: Toolchains

    func testParsesRustToolchainToml() {
        let toml = """
            [toolchain]
            channel = "1.100.0"
            components = ["clippy", "rust-analyzer"]
            profile = "minimal"
            # Formatting uses `cargo +nightly fmt`.
            """
        let parsed = Doctor.parseToolchain(toml)
        XCTAssertEqual(parsed?.channel, "1.100.0")
        XCTAssertEqual(parsed?.components, ["clippy", "rust-analyzer"])
        XCTAssertNil(Doctor.parseToolchain("[toolchain]\nprofile = \"minimal\"\n"))
    }

    func testToolchainCheck() {
        let installed = ["cargo-aarch64-apple-darwin", "clippy-aarch64-apple-darwin", "rust-analyzer-aarch64-apple-darwin"]
        XCTAssertEqual(Doctor.toolchainCheck(channel: "1.100.0", components: ["clippy", "rust-analyzer"], installed: installed).status, .pass)
        let missing = Doctor.toolchainCheck(channel: "1.100.0", components: ["clippy"], installed: nil)
        XCTAssertEqual(missing.status, .fail)
        XCTAssertEqual(missing.fix, "rustup toolchain install 1.100.0 --profile minimal --component clippy")
        let bare = Doctor.toolchainCheck(channel: "1.100.0", components: [], installed: nil)
        XCTAssertEqual(bare.fix, "rustup toolchain install 1.100.0 --profile minimal")
        let partial = Doctor.toolchainCheck(channel: "1.100.0", components: ["clippy", "rust-analyzer"], installed: ["clippy-aarch64-apple-darwin"])
        XCTAssertEqual(partial.status, .warn)
        XCTAssertEqual(partial.fix, "rustup component add --toolchain 1.100.0 rust-analyzer")
    }

    func testToolCheck() {
        XCTAssertEqual(Doctor.toolCheck("just", path: "/bin/just", required: true, why: "w", fix: "f").status, .pass)
        XCTAssertEqual(Doctor.toolCheck("just", path: nil, required: true, why: "w", fix: "f").status, .fail)
        XCTAssertEqual(Doctor.toolCheck("x", path: nil, required: false, why: "w", fix: "f").status, .warn)
    }

    func testChecksJq() {
        XCTAssertTrue(Doctor.ids.contains("jq"))
        let report = Doctor.collect(skip: Set(Doctor.ids).subtracting(["jq"]))
        let ran = report.checks.filter { $0.status != .skip }
        XCTAssertEqual(ran.map(\.id), ["jq"])
        if let jq = ran.first, jq.status != .pass {
            XCTAssertEqual(jq.status, .fail)
            XCTAssertEqual(jq.fix, "brew install jq")
        }
    }

    func testParsesPublicApiVersions() {
        let header = "# ferros-core public API. Generated by cargo-public-api 0.53.0 with rustc 1.100.0, --all-features. Regenerate: just public-api bless\npub mod ferros_core\n"
        XCTAssertEqual(Doctor.parsePublicApiVersion(header), "0.53.0")
        XCTAssertNil(Doctor.parsePublicApiVersion("# unrelated header\n"))
        XCTAssertEqual(Doctor.parseInstalledPublicApiVersion("cargo-public-api 0.53.0\n"), "0.53.0")
        XCTAssertNil(Doctor.parseInstalledPublicApiVersion("other-tool 1.0.0\n"))
        XCTAssertNil(Doctor.parseInstalledPublicApiVersion(""))
    }

    func testPublicApiCheck() {
        let missing = Doctor.publicApiCheck(path: nil, installed: nil, expected: "0.53.0")
        XCTAssertEqual(missing.status, .fail)
        XCTAssertEqual(missing.fix, "brew install cargo-public-api")

        let mismatch = Doctor.publicApiCheck(path: "/opt/homebrew/bin/cargo-public-api", installed: "0.52.0", expected: "0.53.0")
        XCTAssertEqual(mismatch.status, .fail)
        XCTAssertTrue(mismatch.detail.contains("0.52.0"), mismatch.detail)
        XCTAssertTrue(mismatch.detail.contains("0.53.0"), mismatch.detail)
        XCTAssertEqual(mismatch.fix, "cargo install cargo-public-api --version 0.53.0 --locked")

        let unreadable = Doctor.publicApiCheck(path: "/opt/homebrew/bin/cargo-public-api", installed: nil, expected: "0.53.0")
        XCTAssertEqual(unreadable.status, .fail)

        let ok = Doctor.publicApiCheck(path: "/opt/homebrew/bin/cargo-public-api", installed: "0.53.0", expected: "0.53.0")
        XCTAssertEqual(ok.status, .pass)
        XCTAssertEqual(ok.detail, "/opt/homebrew/bin/cargo-public-api (0.53.0)")

        let noSnapshot = Doctor.publicApiCheck(path: "/opt/homebrew/bin/cargo-public-api", installed: "0.53.0", expected: nil)
        XCTAssertEqual(noSnapshot.status, .pass)
    }

    // MARK: Arguments

    func testParse() throws {
        XCTAssertEqual(try Doctor.parse([]), Doctor.Options())
        XCTAssertEqual(try Doctor.parse(["--json", "--skip", "just,rustup", "--skip", "taskport-rule"]),
                       Doctor.Options(json: true, skip: ["just", "rustup", "taskport-rule"]))
        XCTAssertThrowsError(try Doctor.parse(["--skip", "nope"]))
        XCTAssertThrowsError(try Doctor.parse(["--skip"]))
        for empty in [",", "just,", ",just", "just,,rustup"] {
            XCTAssertThrowsError(try Doctor.parse(["--skip", empty]), empty) {
                guard case .usage = $0 as? Doctor.Stop else { return XCTFail("\(empty): \($0)") }
            }
        }
        XCTAssertThrowsError(try Doctor.parse(["--bogus"]))
        XCTAssertThrowsError(try Doctor.parse(["--help"])) { XCTAssertEqual($0 as? Doctor.Stop, .help) }
    }

    func testIdsAreUnique() {
        XCTAssertEqual(Set(Doctor.ids).count, Doctor.ids.count)
    }

    // MARK: Output

    private let report = Doctor.Report(
        system: Doctor.System(os: "macOS 15.5 (24F74)", arch: "arm64"),
        checks: [
            Doctor.Check("debugger-entitlement", .fail, "target/debug/ferros lacks com.apple.security.cs.debugger",
                         fix: "just sign-debugger target/debug/ferros"),
            Doctor.Check("just", .pass, "/opt/homebrew/bin/just"),
        ])

    /// The --json schema. Changing this string is a schema change: bump `schema` when a
    /// key is renamed or removed, and update the CI step and CONTRIBUTING.md.
    func testJsonIsStable() {
        let expected = """
            {
              "checks" : [
                {
                  "detail" : "target/debug/ferros lacks com.apple.security.cs.debugger",
                  "fix" : "just sign-debugger target/debug/ferros",
                  "id" : "debugger-entitlement",
                  "status" : "fail"
                },
                {
                  "detail" : "/opt/homebrew/bin/just",
                  "fix" : null,
                  "id" : "just",
                  "status" : "pass"
                }
              ],
              "ok" : false,
              "schema" : 1,
              "system" : {
                "arch" : "arm64",
                "os" : "macOS 15.5 (24F74)"
              }
            }
            """
        XCTAssertEqual(Doctor.json(report), expected)
    }

    func testOkWhenNothingFails() {
        let r = Doctor.Report(system: report.system, checks: [
            Doctor.Check("a", .pass, ""), Doctor.Check("b", .warn, "", fix: "x"), Doctor.Check("c", .skip, ""),
        ])
        XCTAssertTrue(r.ok)
        XCTAssertFalse(report.ok)
    }

    func testHumanShowsFixUnderFailingCheck() {
        // Term.color is off under `swift test` (stdout is not a TTY) unless FORCE_COLOR is set.
        guard !Term.color else { return }
        XCTAssertEqual(Doctor.human(report), """
            ferros-dev doctor: macOS 15.5 (24F74), arm64
              fail  debugger-entitlement  target/debug/ferros lacks com.apple.security.cs.debugger
                                          fix: just sign-debugger target/debug/ferros
              pass  just                  /opt/homebrew/bin/just
            not ok: 1 pass, 0 warn, 1 fail, 0 skip
            """)
    }

    func testShellQuote() {
        XCTAssertEqual(Doctor.shellQuote("target/debug/ferros"), "target/debug/ferros")
        XCTAssertEqual(Doctor.shellQuote("a b"), "'a b'")
        XCTAssertEqual(Doctor.shellQuote("it's"), "'it'\\''s'")
        XCTAssertEqual(Doctor.shellQuote(""), "''")
    }
}
