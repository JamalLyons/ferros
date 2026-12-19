// `ferros-dev doctor`: is this machine set up to debug with ferros? One line per check,
// pass / fail / warn / skip, and for anything not passing the exact command that fixes it.
// It fixes nothing itself.
//
// Checks, in output order (the `id` in --json):
//   debugger-signature    target/debug/ferros has a valid signature (ad-hoc is fine)
//   debugger-entitlement  ... and the entitlement in crates/ferros-macos/ferros.entitlements
//   runner-copies         the cargo-test-runner's live cached signed copies
//                         (<exe dir>/.ferros-runner/<exe>/signed/<hash>/<exe>, the one the
//                         cache's .stamp names, for executables that still exist) have it too
//   taskport-rule         the system.privilege.taskport authorization rule task_for_pid asks
//   devtools-security     Developer Tools access (DevToolsSecurity -status)
//   developer-group       the user is in the rule's group (_developer by default)
//   rustup, rust-toolchain, nightly-rustfmt, cargo-nextest, just, jq, cargo-public-api
//                         what `just setup` installs and rust-toolchain.toml pins
//                         (jq: `just test-scripts` and `just check` need it)
//
// Signatures are read with Security.framework (SecStaticCodeCreateWithPath,
// SecStaticCodeCheckValidity, SecCodeCopySigningInformation), the rule with
// AuthorizationRightGet (no sudo), group membership with getgrouplist. Nothing touches the
// network or builds: a missing toolchain is reported, never installed (RUSTUP_AUTO_INSTALL=0).
// Evaluation (`Doctor.signatureCheck` and the like) is pure and unit-tested; probes are below.
import Darwin
import FerrosDevKit
import Foundation
import Security

extension Commands {
    static let doctor = Command(
        name: "doctor", summary: "check signing, entitlement, task_for_pid access and toolchains", run: Doctor.main)
}

/// Namespace for `ferros-dev doctor`.
enum Doctor {
    static let usage = """
        usage: ferros-dev doctor [--json] [--skip <id>[,<id>...]]

        Checks this machine and worktree for debugging with ferros and prints one line per
        check: pass, fail, warn or skip, with the command that fixes it. Fixes nothing.

        checks: \(ids.joined(separator: ", "))

        taskport-rule: the system.privilege.taskport right decides whether task_for_pid may
        proceed. pass: `allow` (what CI's runner setup writes), a rule that lets _developer
        members in without a prompt, or the macOS default (class user, group _developer,
        authenticate-user) in a session with a screen, where the "Developer Tools Access"
        dialog can be approved once. warn: that default in a session without a screen (SSH,
        CI), where nobody can approve it. fail: deny.

        options:
          --json         print {"checks":[{"detail","fix","id","status"}],"ok","schema","system"}
                         with sorted keys; `fix` is null when there is nothing to run
          --skip <id>    do not run these checks (reported as skip); repeatable or comma-separated

        Exit status: 0 when no check fails (warn and skip do not fail), 1 when one does, 2 usage.
        """

    // MARK: - Model

    enum Status: String, Codable, Equatable {
        case pass, fail, warn, skip
    }

    struct Check: Equatable, Encodable {
        let id: String
        let status: Status
        let detail: String
        /// A command to run, or nil. Always encoded (as null when nil) so the schema is fixed.
        let fix: String?

        init(_ id: String, _ status: Status, _ detail: String, fix: String? = nil) {
            self.id = id
            self.status = status
            self.detail = detail
            self.fix = fix
        }

        enum CodingKeys: String, CodingKey { case id, status, detail, fix }

        func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(id, forKey: .id)
            try c.encode(status, forKey: .status)
            try c.encode(detail, forKey: .detail)
            if let fix { try c.encode(fix, forKey: .fix) } else { try c.encodeNil(forKey: .fix) }
        }
    }

    struct System: Equatable, Encodable {
        /// `macOS 27.2.1 (26B131)`.
        let os: String
        /// `arm64`.
        let arch: String
    }

    struct Report: Equatable, Encodable {
        /// Bumped when a key is renamed or removed; adding a check does not bump it.
        var schema = 1
        let system: System
        let checks: [Check]
        var ok: Bool { !checks.contains { $0.status == .fail } }

        enum CodingKeys: String, CodingKey { case schema, system, checks, ok }

        func encode(to encoder: Encoder) throws {
            var c = encoder.container(keyedBy: CodingKeys.self)
            try c.encode(schema, forKey: .schema)
            try c.encode(system, forKey: .system)
            try c.encode(checks, forKey: .checks)
            try c.encode(ok, forKey: .ok)
        }
    }

    /// Every check id, in output order.
    static let ids = [
        "debugger-signature", "debugger-entitlement", "runner-copies", "taskport-rule", "devtools-security",
        "developer-group", "rustup", "rust-toolchain", "nightly-rustfmt", "cargo-nextest", "just", "jq",
        "cargo-public-api",
    ]

    // MARK: - Arguments (pure)

    struct Options: Equatable {
        var json = false
        var skip: Set<String> = []
    }

    enum Stop: Error, Equatable {
        case help
        case usage(String)
    }

    static func parse(_ args: [String]) throws -> Options {
        var o = Options()
        var rest = args[...]
        while let arg = rest.popFirst() {
            switch arg {
            case "--json": o.json = true
            case "--skip":
                guard let v = rest.popFirst(), !v.isEmpty else { throw Stop.usage("--skip needs a check id") }
                for id in v.split(separator: ",", omittingEmptySubsequences: false).map(String.init) {
                    guard !id.isEmpty else { throw Stop.usage("--skip: empty check id in \"\(v)\"") }
                    guard ids.contains(id) else { throw Stop.usage("--skip: unknown check \(id)") }
                    o.skip.insert(id)
                }
            case "-h", "--help", "help": throw Stop.help
            default: throw Stop.usage("unknown argument \(arg)")
            }
        }
        return o
    }

    // MARK: - Signatures (pure evaluation)

    /// What Security.framework says about one file's code signature.
    struct Signature: Equatable {
        enum State: Equatable {
            case missing
            /// The file exists but is not code Security can read (OSStatus message).
            case unreadable(String)
            case unsigned
            /// Signed, but the signature does not verify (OSStatus message).
            case invalid(String)
            case valid
        }

        var state: State
        var adhoc = false
        /// Entitlement keys whose value is `true`.
        var entitlements: Set<String> = []
    }

    static func signatureCheck(path: String, _ sig: Signature, fix: String) -> Check {
        let id = "debugger-signature"
        switch sig.state {
        case .missing: return Check(id, .skip, "\(path) is not built", fix: "just build")
        case .unreadable(let why): return Check(id, .fail, "\(path): cannot read its code: \(why)", fix: "just build")
        case .unsigned: return Check(id, .fail, "\(path) is not signed", fix: fix)
        case .invalid(let why): return Check(id, .fail, "\(path): signature does not verify: \(why)", fix: fix)
        case .valid: return Check(id, .pass, "\(path): valid \(sig.adhoc ? "ad-hoc " : "")signature")
        }
    }

    static func entitlementCheck(path: String, _ sig: Signature, required: [String], fix: String) -> Check {
        let id = "debugger-entitlement"
        switch sig.state {
        case .missing: return Check(id, .skip, "\(path) is not built", fix: "just build && \(fix)")
        case .unreadable, .unsigned, .invalid:
            return Check(id, .fail, "\(path) has no valid signature, so no entitlement", fix: fix)
        case .valid:
            let missing = required.filter { !sig.entitlements.contains($0) }
            guard missing.isEmpty else {
                return Check(id, .fail, "\(path) lacks \(missing.joined(separator: ", "))", fix: fix)
            }
            return Check(id, .pass, "\(path) has \(required.joined(separator: ", "))")
        }
    }

    /// One cached copy the runner made: the copy and its `.ferros-runner/<exe>/signed` dir.
    struct RunnerCopy: Equatable {
        let path: String
        let cacheDir: String
        let signature: Signature
    }

    static func runnerCopiesCheck(_ copies: [RunnerCopy], required: [String]) -> Check {
        let id = "runner-copies"
        guard !copies.isEmpty else {
            return Check(id, .skip, "no cached signed copies yet (`just test-integration` makes them)")
        }
        let bad = copies.filter { $0.signature.state != .valid || !required.allSatisfy($0.signature.entitlements.contains) }
        guard !bad.isEmpty else {
            return Check(id, .pass, "\(copies.count) cached signed \(copies.count == 1 ? "copy has" : "copies have") \(required.joined(separator: ", "))")
        }
        let shown = bad.prefix(3).map(\.path).joined(separator: ", ")
        let more = bad.count > 3 ? " and \(bad.count - 3) more" : ""
        var dirs: [String] = []
        for copy in bad where !dirs.contains(copy.cacheDir) { dirs.append(copy.cacheDir) }
        return Check(id, .fail, "\(bad.count) of \(copies.count) cached signed copies lack a valid signature with \(required.joined(separator: ", ")): \(shown)\(more)",
                     fix: "rm -rf \(dirs.map(shellQuote).joined(separator: " ")) && just test-integration")
    }

    // MARK: - Authorization rule (pure evaluation)

    static let taskportRight = "system.privilege.taskport"

    /// The rule system.privilege.taskport resolves to, as far as doctor cares.
    enum Rule: Equatable {
        case allow
        case deny
        /// A user must authenticate (or merely be in `group` when `authenticate` is false).
        case user(group: String?, authenticate: Bool)
        case other(String)
    }

    /// Classifies an AuthorizationRightGet dictionary. `security authorizationdb write
    /// <right> allow` and the like store `class rule` naming other rules; the ones macOS
    /// ships for this purpose are mapped to what they mean.
    static func classify(_ dict: [String: Any]) -> Rule {
        let cls = dict["class"] as? String
        switch cls {
        case "allow": return .allow
        case "deny": return .deny
        case "user":
            return .user(group: dict["group"] as? String, authenticate: (dict["authenticate-user"] as? Bool) ?? true)
        case "rule":
            let names = (dict["rule"] as? [String]) ?? (dict["rule"] as? String).map { [$0] } ?? []
            if names == ["allow"] { return .allow }
            if names.contains("deny") { return .deny }
            if names == ["is-developer"] { return .user(group: "_developer", authenticate: false) }
            if names == ["authenticate-developer"] { return .user(group: "_developer", authenticate: true) }
            return .other("class rule, rule \(names.joined(separator: ","))")
        default:
            return .other("class \(cls ?? "missing")")
        }
    }

    static func describe(_ rule: Rule) -> String {
        switch rule {
        case .allow: return "allow"
        case .deny: return "deny"
        case .user(let group, let authenticate):
            return "class user, group \(group ?? "none"), authenticate-user \(authenticate)"
        case .other(let text): return text
        }
    }

    /// `graphic`: this login session has a screen (SessionGetInfo's
    /// sessionHasGraphicAccess), so a dialog can be answered.
    static func taskportCheck(_ rule: Rule?, error: String? = nil, graphic: Bool) -> Check {
        let id = "taskport-rule"
        let allowFix = "sudo security authorizationdb write \(taskportRight) allow"
        guard let rule else {
            return Check(id, .warn, "cannot read \(taskportRight): \(error ?? "unknown error")",
                         fix: "security authorizationdb read \(taskportRight)")
        }
        let what = "\(taskportRight): \(describe(rule))"
        switch rule {
        case .allow:
            return Check(id, .pass, "\(what); task_for_pid never asks (as CI's runner setup writes)")
        case .deny:
            return Check(id, .fail, "\(what); task_for_pid is always refused",
                         fix: "sudo security authorizationdb write \(taskportRight) authenticate-developer")
        case .user(let group, false):
            return Check(id, .pass, "\(what); members of \(group ?? "the group") are let in without a prompt")
        case .user(let group, true):
            if graphic {
                let note = group == "_developer" ? " (macOS default)" : ""
                return Check(id, .pass, "\(what)\(note); approve the \"Developer Tools Access\" dialog once per login")
            }
            return Check(id, .warn, "\(what), but this session has no screen to answer the \"Developer Tools Access\" dialog; launches hang (`Session::launch did not return within 5s`). On an unattended machine only:",
                         fix: allowFix)
        case .other:
            return Check(id, .warn, "\(what); not a rule doctor knows, check it by hand",
                         fix: "security authorizationdb read \(taskportRight)")
        }
    }

    // MARK: - Developer Tools access (pure evaluation)

    /// `output` and `status` of `DevToolsSecurity -status`; nil output: it could not run.
    static func devToolsCheck(output: String?, status: Int32) -> Check {
        let id = "devtools-security"
        let fix = "sudo DevToolsSecurity -enable"
        guard let output, status == 0 else {
            return Check(id, .warn, "DevToolsSecurity -status did not run\(output.map { ": \($0)" } ?? "")")
        }
        let text = output.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.contains("disabled") { return Check(id, .fail, text, fix: fix) }
        if text.contains("enabled") { return Check(id, .pass, text) }
        return Check(id, .warn, "unexpected DevToolsSecurity output: \(text)", fix: fix)
    }

    /// The group `rule` admits: its own for a `user` rule that names one, else _developer.
    static func ruleGroup(_ rule: Rule?) -> String {
        if case .user(let group?, _) = rule { return group }
        return "_developer"
    }

    /// `member(group)`: whether the user is in `group`, nil when that cannot be read.
    static func developerGroupCheck(user: String, member: (String) -> Bool?, rule: Rule?) -> Check {
        let id = "developer-group"
        let group = ruleGroup(rule)
        let fix = "sudo dseditgroup -o edit -a \(shellQuote(user)) -t user \(shellQuote(group))"
        guard let isMember = member(group) else { return Check(id, .warn, "cannot read \(user)'s groups", fix: "id -Gn") }
        if isMember { return Check(id, .pass, "\(user) is in \(group)") }
        if rule == .allow {
            return Check(id, .warn, "\(user) is not in \(group) (not needed while \(taskportRight) is allow)", fix: fix)
        }
        return Check(id, .fail, "\(user) is not in \(group), which \(taskportRight) requires", fix: fix)
    }

    // MARK: - Toolchains (pure evaluation)

    /// `channel` and `components` from rust-toolchain.toml (a flat `[toolchain]` table).
    static func parseToolchain(_ toml: String) -> (channel: String, components: [String])? {
        var channel: String?
        var components: [String] = []
        for raw in toml.split(separator: "\n") {
            let line = raw.split(separator: "#", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? ""
            let parts = line.split(separator: "=", maxSplits: 1).map { $0.trimmingCharacters(in: .whitespaces) }
            guard parts.count == 2 else { continue }
            // The strings between quotes: every odd piece of a split on `"`.
            let pieces = parts[1].split(separator: "\"", omittingEmptySubsequences: false)
            let quoted = pieces.indices.filter { $0 % 2 == 1 && $0 < pieces.count - 1 }.map { String(pieces[$0]) }
            if parts[0] == "channel" { channel = quoted.first }
            if parts[0] == "components" { components = quoted }
        }
        return channel.map { ($0, components) }
    }

    /// `installed`: lines of `rustup component list --installed --toolchain <channel>`
    /// (`clippy-aarch64-apple-darwin`); nil when the toolchain is not installed.
    static func toolchainCheck(channel: String, components: [String], installed: [String]?) -> Check {
        let id = "rust-toolchain"
        let componentFlags = components.map { " --component \($0)" }.joined()
        guard let installed else {
            return Check(id, .fail, "Rust \(channel) (rust-toolchain.toml) is not installed",
                         fix: "rustup toolchain install \(channel) --profile minimal\(componentFlags)")
        }
        let missing = components.filter { c in !installed.contains { $0 == c || $0.hasPrefix(c + "-") } }
        guard missing.isEmpty else {
            return Check(id, .warn, "Rust \(channel) lacks \(missing.joined(separator: ", ")) (rustup adds them on first use, which needs the network)",
                         fix: "rustup component add --toolchain \(channel) \(missing.joined(separator: " "))")
        }
        return Check(id, .pass, "Rust \(channel) with \(components.isEmpty ? "no extra components" : components.joined(separator: ", "))")
    }

    /// A program found on PATH (or not). `required`: a miss fails, else warns.
    static func toolCheck(_ id: String, path: String?, required: Bool, why: String, fix: String) -> Check {
        if let path { return Check(id, .pass, path) }
        return Check(id, required ? .fail : .warn, "not on PATH (\(why))", fix: fix)
    }

    /// The `cargo-public-api` version recorded in a public-api snapshot's first line
    /// (`# ... Generated by cargo-public-api 0.53.0 with ...`).
    static func parsePublicApiVersion(_ header: String) -> String? {
        let firstLine = header.split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? ""
        let marker = "Generated by cargo-public-api "
        guard let range = firstLine.range(of: marker) else { return nil }
        let version = firstLine[range.upperBound...].prefix { !$0.isWhitespace }
        return version.isEmpty ? nil : String(version)
    }

    /// The version token from `cargo-public-api --version` (`cargo-public-api 0.53.0`).
    static func parseInstalledPublicApiVersion(_ output: String) -> String? {
        let firstLine = output.split(separator: "\n", maxSplits: 1, omittingEmptySubsequences: false).first
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) } ?? ""
        let parts = firstLine.split(whereSeparator: \.isWhitespace)
        guard parts.count >= 2, parts[0] == "cargo-public-api" else { return nil }
        return String(parts[1])
    }

    /// `cargo-public-api` is required for `just public-api` and `just check`, and must match
    /// the version that generated the checked-in snapshots.
    static func publicApiCheck(path: String?, installed: String?, expected: String?) -> Check {
        let id = "cargo-public-api"
        let installFix = expected.map { "cargo install cargo-public-api --version \($0) --locked" }
            ?? "brew install cargo-public-api"
        guard let path else {
            let need = expected.map { "cargo-public-api \($0)" } ?? "it"
            return Check(id, .fail, "not on PATH (`just public-api` and `just check` need \(need))",
                         fix: "brew install cargo-public-api")
        }
        guard let expected else {
            if let installed { return Check(id, .pass, "\(path) (\(installed))") }
            return Check(id, .warn, "\(path) (could not read version)")
        }
        guard let installed else {
            return Check(id, .fail, "\(path): could not read cargo-public-api version (snapshots expect \(expected))",
                         fix: installFix)
        }
        guard installed == expected else {
            return Check(id, .fail, "\(path) is \(installed), but snapshots expect \(expected)",
                         fix: installFix)
        }
        return Check(id, .pass, "\(path) (\(installed))")
    }

    // MARK: - Output (pure)

    static func json(_ report: Report) -> String {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        guard let data = try? encoder.encode(report) else { return "{}" }
        return String(decoding: data, as: UTF8.self)
    }

    static func label(_ status: Status) -> String {
        let text = status.rawValue.padding(toLength: 4, withPad: " ", startingAt: 0)
        switch status {
        case .pass: return Term.green(text)
        case .fail: return Term.red(Term.bold(text))
        case .warn: return Term.yellow(text)
        case .skip: return Term.dim(text)
        }
    }

    static func human(_ report: Report) -> String {
        let width = report.checks.map(\.id.count).max() ?? 0
        let indent = String(repeating: " ", count: 2 + 4 + 2 + width + 2)
        var lines = ["ferros-dev doctor: \(report.system.os), \(report.system.arch)"]
        for check in report.checks {
            lines.append("  \(label(check.status))  \(check.id.padding(toLength: width, withPad: " ", startingAt: 0))  \(check.detail)")
            if let fix = check.fix, check.status != .pass {
                lines.append(indent + "fix: " + Term.bold(fix))
            }
        }
        let counts = [Status.pass, .warn, .fail, .skip].map { s in "\(report.checks.filter { $0.status == s }.count) \(s.rawValue)" }
        lines.append((report.ok ? Term.green("ok") : Term.red("not ok")) + ": " + counts.joined(separator: ", "))
        return lines.joined(separator: "\n")
    }

    /// `s` as one shell word: unchanged when it is plain, else single-quoted.
    static func shellQuote(_ s: String) -> String {
        let plain = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_./=:@+,%")
        if !s.isEmpty, s.unicodeScalars.allSatisfy(plain.contains) { return s }
        return "'" + s.replacingOccurrences(of: "'", with: "'\\''") + "'"
    }

    /// `path` relative to `root` when it is under it.
    static func relative(_ path: String, to root: String) -> String {
        let dir = root.hasSuffix("/") ? root : root + "/"
        return path.hasPrefix(dir) ? String(path.dropFirst(dir.count)) : path
    }

    // MARK: - Probes (system)

    static func probeSignature(_ path: String) -> Signature {
        guard FileManager.default.fileExists(atPath: path) else { return Signature(state: .missing) }
        var code: SecStaticCode?
        let created = SecStaticCodeCreateWithPath(URL(fileURLWithPath: path) as CFURL, [], &code)
        guard created == errSecSuccess, let code else { return Signature(state: .unreadable(message(created))) }
        let validity = SecStaticCodeCheckValidity(code, [], nil)
        var sig = Signature(state: .valid)
        if validity == errSecCSUnsigned {
            return Signature(state: .unsigned)
        } else if validity != errSecSuccess {
            sig.state = .invalid(message(validity))
        }
        var info: CFDictionary?
        if SecCodeCopySigningInformation(code, SecCSFlags(rawValue: kSecCSSigningInformation), &info) == errSecSuccess,
           let dict = info as? [String: Any] {
            if let flags = dict[kSecCodeInfoFlags as String] as? UInt32 {
                sig.adhoc = flags & SecCodeSignatureFlags.adhoc.rawValue != 0
            }
            if let ents = dict[kSecCodeInfoEntitlementsDict as String] as? [String: Any] {
                sig.entitlements = Set(ents.compactMap { isTrue($0.value) ? $0.key : nil })
            }
        }
        return sig
    }

    /// A CFBoolean true: `<true/>` in a plist. `<integer>1</integer>` (an NSNumber that
    /// `as? Bool` would accept) is not, and the kernel does not grant it either.
    static func isTrue(_ value: Any) -> Bool {
        let cf = value as CFTypeRef
        guard CFGetTypeID(cf) == CFBooleanGetTypeID() else { return false }
        return CFBooleanGetValue((cf as! CFBoolean))
    }

    static func message(_ status: OSStatus) -> String {
        let text = SecCopyErrorMessageString(status, nil) as String? ?? "error"
        return "\(text) (OSStatus \(status))"
    }

    /// Keys set to `true` in the entitlements plist; the debugger key when it cannot be read.
    static func requiredEntitlements(_ plist: String) -> [String] {
        if let data = FileManager.default.contents(atPath: plist),
           let dict = try? PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any] {
            let keys = dict.compactMap { isTrue($0.value) ? $0.key : nil }.sorted()
            if !keys.isEmpty { return keys }
        }
        return ["com.apple.security.cs.debugger"]
    }

    /// The runner caches a signed copy at `<exe dir>/.ferros-runner/<exe>/signed/<key>/<exe>`
    /// (scripts/cargo-test-runner.sh). Cargo runs executables from a profile directory
    /// (`target/debug`, `target/<triple>/debug`), its `deps/` and `examples/`, and build
    /// script `out/` directories (ferros-tests' test binaries), so only those are listed:
    /// no walk of the whole target/.
    static func runnerCacheDirs(target: String) -> [String] {
        let fm = FileManager.default
        func dirs(_ path: String) -> [String] {
            ((try? fm.contentsOfDirectory(atPath: path)) ?? []).sorted().map { path + "/" + $0 }.filter(isDirectory)
        }
        var profiles: [String] = []
        for child in dirs(target) {
            if fm.fileExists(atPath: child + "/deps") || fm.fileExists(atPath: child + "/build") {
                profiles.append(child)
            } else {
                profiles += dirs(child).filter { fm.fileExists(atPath: $0 + "/deps") || fm.fileExists(atPath: $0 + "/build") }
            }
        }
        var result: [String] = []
        for profile in profiles {
            var exeDirs = [profile, profile + "/deps", profile + "/examples"]
            // `build/<pkg>/<hash>/out`, or `build/<pkg>-<hash>/out` from older cargo.
            for pkg in dirs(profile + "/build") { exeDirs += [pkg + "/out"] + dirs(pkg).map { $0 + "/out" } }
            for dir in exeDirs {
                for exe in dirs(dir + "/.ferros-runner") where isDirectory(exe + "/signed") {
                    result.append(exe + "/signed")
                }
            }
        }
        return result
    }

    /// The copies in one `<exe dir>/.ferros-runner/<exe>/signed` cache the runner would
    /// still exec. None when `<exe dir>/<exe>` is gone (cargo removed or renamed the unit,
    /// so the cache is stale). Otherwise the copy the cache's `.stamp` names (line 2,
    /// `<cache>/<key>/<exe>`; only its `<key>` is used, so a moved target/ still matches),
    /// or, without a usable stamp, every `<key>/<exe>` present.
    static func liveCopies(cache: String) -> [String] {
        let fm = FileManager.default
        let nameDir = (cache as NSString).deletingLastPathComponent
        let name = (nameDir as NSString).lastPathComponent
        let exeDir = ((nameDir as NSString).deletingLastPathComponent as NSString).deletingLastPathComponent
        guard fm.fileExists(atPath: exeDir + "/" + name), !isDirectory(exeDir + "/" + name) else { return [] }
        if let stamp = try? String(contentsOfFile: cache + "/.stamp", encoding: .utf8) {
            let lines = stamp.split(separator: "\n", omittingEmptySubsequences: false)
            if lines.count >= 2 {
                let key = ((String(lines[1]) as NSString).deletingLastPathComponent as NSString).lastPathComponent
                let copy = "\(cache)/\(key)/\(name)"
                if !key.isEmpty, !key.hasPrefix("."), fm.fileExists(atPath: copy) { return [copy] }
            }
        }
        let keys = ((try? fm.contentsOfDirectory(atPath: cache)) ?? []).sorted()
            .filter { !$0.hasPrefix(".") && isDirectory(cache + "/" + $0) }
        return keys.map { "\(cache)/\($0)/\(name)" }.filter { fm.fileExists(atPath: $0) }
    }

    static func runnerCopies(target: String) -> [RunnerCopy] {
        runnerCacheDirs(target: target).flatMap { cache in
            liveCopies(cache: cache).map { RunnerCopy(path: $0, cacheDir: cache, signature: probeSignature($0)) }
        }
    }

    static func readTaskportRule() -> (Rule?, String?) {
        var dict: CFDictionary?
        let status = AuthorizationRightGet(taskportRight, &dict)
        guard status == errAuthorizationSuccess, let d = dict as? [String: Any] else {
            return (nil, "AuthorizationRightGet returned \(status)")
        }
        return (classify(d), nil)
    }

    static func hasGraphicAccess() -> Bool {
        var session = SecuritySessionId()
        var attrs = SessionAttributeBits()
        guard SessionGetInfo(callerSecuritySession, &session, &attrs) == errSessionSuccess else { return false }
        return attrs.contains(.sessionHasGraphicAccess)
    }

    static func userName() -> String {
        if let pw = getpwuid(getuid()) { return String(cString: pw.pointee.pw_name) }
        return NSUserName()
    }

    /// Whether the current user is in `group` (primary or supplementary), via getgrouplist.
    static func isMember(of group: String) -> Bool? {
        guard let pw = getpwuid(getuid()), let gr = getgrnam(group) else { return nil }
        let target = Int32(bitPattern: gr.pointee.gr_gid)
        var count: Int32 = 64
        while true {
            var groups = [Int32](repeating: 0, count: Int(count))
            var n = count
            if getgrouplist(pw.pointee.pw_name, Int32(bitPattern: pw.pointee.pw_gid), &groups, &n) == 0 {
                return groups.prefix(Int(n)).contains(target)
            }
            guard count < 65536 else { return nil }
            count *= 4
        }
    }

    /// `name` on PATH, as the shell would find it.
    static func which(_ name: String) -> String? {
        let path = ProcessInfo.processInfo.environment["PATH"] ?? "/usr/bin:/bin"
        for dir in path.split(separator: ":") where !dir.isEmpty {
            let candidate = "\(dir)/\(name)"
            if access(candidate, X_OK) == 0, !isDirectory(candidate) { return candidate }
        }
        return nil
    }

    static func system() -> System {
        func sysctl(_ name: String) -> String? {
            var size = 0
            guard sysctlbyname(name, nil, &size, nil, 0) == 0, size > 0 else { return nil }
            var buf = [CChar](repeating: 0, count: size)
            guard sysctlbyname(name, &buf, &size, nil, 0) == 0 else { return nil }
            return String(cString: buf)
        }
        let v = ProcessInfo.processInfo.operatingSystemVersion
        let version = sysctl("kern.osproductversion") ?? "\(v.majorVersion).\(v.minorVersion).\(v.patchVersion)"
        let build = sysctl("kern.osversion").map { " (\($0))" } ?? ""
        var u = utsname()
        uname(&u)
        let arch = withUnsafePointer(to: &u.machine) { $0.withMemoryRebound(to: CChar.self, capacity: 256) { String(cString: $0) } }
        return System(os: "macOS \(version)\(build)", arch: arch)
    }

    /// Repository root: the git top level of the current directory, else the directory.
    static func repoRoot() -> String {
        let here = FileManager.default.currentDirectoryPath
        let top = git(here, "rev-parse", "--show-toplevel")
        return top.ok && !top.text.isEmpty ? top.text : here
    }

    // MARK: - Running

    static func collect(skip: Set<String>) -> Report {
        let root = repoRoot()
        let targetEnv = ProcessInfo.processInfo.environment["CARGO_TARGET_DIR"].flatMap { $0.isEmpty ? nil : $0 }
        let target = targetEnv.map { $0.hasPrefix("/") ? $0 : root + "/" + $0 } ?? root + "/target"
        let binary = target + "/debug/ferros"
        let shown = relative(binary, to: root)
        let signFix = "just sign-debugger \(shellQuote(shown))"
        let required = requiredEntitlements(root + "/crates/ferros-macos/ferros.entitlements")

        var signature: Signature?
        func binarySignature() -> Signature {
            if let signature { return signature }
            let s = probeSignature(binary)
            signature = s
            return s
        }
        var taskport: (Rule?, String?)?
        func rule() -> (Rule?, String?) {
            if let taskport { return taskport }
            let r = readTaskportRule()
            taskport = r
            return r
        }
        let toolchain = parseToolchain((try? String(contentsOfFile: root + "/rust-toolchain.toml", encoding: .utf8)) ?? "")
        let publicApiSnapshots = [
            "crates/ferros-core/public-api.txt",
            "crates/ferros-core/public-api.default.txt",
            "crates/ferros-controller/public-api.txt",
            "crates/ferros-controller/public-api.default.txt",
            "crates/ferros-macos/public-api.txt",
            "crates/ferros-macos/public-api.default.txt",
            "crates/ferros-protocol/public-api.txt",
            "crates/ferros-protocol/public-api.default.txt",
            "crates/ferros-sdk/public-api.txt",
            "crates/ferros-sdk/public-api.default.txt",
        ]
        let expectedPublicApi = publicApiSnapshots.lazy
            .compactMap { try? String(contentsOfFile: root + "/" + $0, encoding: .utf8) }
            .compactMap(parsePublicApiVersion)
            .first

        let probes: [(String, () -> Check)] = [
            ("debugger-signature", { signatureCheck(path: shown, binarySignature(), fix: signFix) }),
            ("debugger-entitlement", { entitlementCheck(path: shown, binarySignature(), required: required, fix: signFix) }),
            ("runner-copies", {
                let copies = runnerCopies(target: target).map {
                    RunnerCopy(path: relative($0.path, to: root), cacheDir: relative($0.cacheDir, to: root), signature: $0.signature)
                }
                return runnerCopiesCheck(copies, required: required)
            }),
            ("taskport-rule", { let (r, e) = rule(); return taskportCheck(r, error: e, graphic: hasGraphicAccess()) }),
            ("devtools-security", {
                let out = run("/usr/sbin/DevToolsSecurity", ["-status"])
                let text = (out.stdout + out.stderr).trimmingCharacters(in: .whitespacesAndNewlines)
                return devToolsCheck(output: out.status == 127 ? nil : text, status: out.status)
            }),
            ("developer-group", { developerGroupCheck(user: userName(), member: isMember(of:), rule: rule().0) }),
            ("rustup", {
                toolCheck("rustup", path: which("rustup"), required: true, why: "installs the pinned toolchain",
                          fix: "brew install rustup && just install-rust")
            }),
            ("rust-toolchain", {
                guard let toolchain else {
                    return Check("rust-toolchain", .warn, "no channel in rust-toolchain.toml")
                }
                guard which("rustup") != nil else {
                    return Check("rust-toolchain", .skip, "Rust \(toolchain.channel): rustup is missing", fix: "just install-rust")
                }
                let out = run("env", ["RUSTUP_AUTO_INSTALL=0", "rustup", "component", "list", "--installed", "--toolchain", toolchain.channel])
                let lines = out.ok ? out.stdout.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) } : nil
                return toolchainCheck(channel: toolchain.channel, components: toolchain.components, installed: lines)
            }),
            ("nightly-rustfmt", {
                guard which("rustup") != nil else {
                    return Check("nightly-rustfmt", .skip, "rustup is missing", fix: "just install-rust")
                }
                let out = run("env", ["RUSTUP_AUTO_INSTALL=0", "rustup", "which", "--toolchain", "nightly", "cargo-fmt"])
                if out.ok { return Check("nightly-rustfmt", .pass, out.text) }
                return Check("nightly-rustfmt", .fail, "no nightly cargo-fmt (`just fmt` and `just fmt-check` use it)",
                             fix: "just install-nightly")
            }),
            ("cargo-nextest", {
                toolCheck("cargo-nextest", path: which("cargo-nextest"), required: true, why: "`just test` runs it",
                          fix: "brew install cargo-nextest")
            }),
            ("just", {
                toolCheck("just", path: which("just"), required: true, why: "runs every recipe", fix: "brew install just")
            }),
            ("jq", {
                toolCheck("jq", path: which("jq"), required: true, why: "`just test-scripts` and `just check` need it",
                          fix: "brew install jq")
            }),
            ("cargo-public-api", {
                let path = which("cargo-public-api")
                let installed: String? = path.flatMap { bin in
                    let out = run(bin, ["--version"])
                    return out.ok ? parseInstalledPublicApiVersion(out.stdout) : nil
                }
                return publicApiCheck(path: path, installed: installed, expected: expectedPublicApi)
            }),
        ]
        assert(probes.map(\.0) == ids, "probes and ids disagree")
        let checks = probes.map { id, probe in skip.contains(id) ? Check(id, .skip, "skipped (--skip)") : probe() }
        return Report(system: system(), checks: checks)
    }

    static func main(_ args: [String]) -> Int32 {
        let o: Options
        do {
            o = try parse(args)
        } catch Stop.help {
            print(usage)
            return 0
        } catch Stop.usage(let message) {
            warn("ferros-dev doctor: \(message)\n\n\(usage)")
            return 2
        } catch {
            return 2
        }
        let report = collect(skip: o.skip)
        print(o.json ? json(report) : human(report))
        return report.ok ? 0 : 1
    }
}
