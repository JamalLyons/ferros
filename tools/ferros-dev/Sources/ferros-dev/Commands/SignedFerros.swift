// `ferros-dev signed-ferros`: build `ferros` and print the path of a copy signed with the
// debugger entitlement (crates/ferros-macos/ferros.entitlements). Debug builds unify the
// `test-util` engine features so `FERROS_BIN` reuses already compiled engine crates instead
// of compiling a third feature set (#1302, #1303); `--release` keeps default features.
//
// The one place that builds and signs ferros for the JustFile recipes (`test-integration`,
// `test-values`, which export the path as FERROS_BIN) and for `oracle` and `bench`.
//
// The copy is `<exe>-signed` next to cargo's binary. It is re-signed when the cache key
// changes: the size and modification time of both the binary and the entitlements file,
// recorded in `<exe>-signed.key`. Comparing only "copy newer than binary" reused a copy
// signed with an old entitlements file. The copy is signed under a temporary name and
// renamed into place, so a concurrent caller sees the old copy or the new one, never half.
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let signedFerros = Command(
        name: "signed-ferros", summary: "build ferros and print a copy signed with the debugger entitlement",
        run: SignedFerros.main)
}

/// Namespace for `ferros-dev signed-ferros`.
enum SignedFerros {
    static let usage = """
        usage: ferros-dev signed-ferros [--release]

        Runs `cargo build -p ferros` in this worktree (with the `test-util` engine features on
        debug builds so `FERROS_BIN` reuses compiled engine crates; `--release` builds with
        default features) and prints the absolute path of a copy signed with
        crates/ferros-macos/ferros.entitlements (`<exe>-signed`).
        The copy is re-signed only when the size or modification time of the binary or the
        entitlements file changed since it was signed (key in `<exe>-signed.key`).
        Exit status: 0 printed, 1 build or signing failed, 2 usage.
        """

    struct Failure: Error { let message: String }

    static func main(_ args: [String]) -> Int32 {
        if args.contains(where: { $0 == "-h" || $0 == "--help" }) {
            print(usage)
            return 0
        }
        var release = false
        for arg in args {
            switch arg {
            case "--release": release = true
            default:
                warn("ferros-dev signed-ferros: unexpected argument \(arg)\n\n\(usage)")
                return 2
            }
        }
        do {
            let repo = try Fixtures.repoRoot()
            print(try build(repo: repo, release: release))
            return 0
        } catch let e as Fixtures.Setup {
            warn("ferros-dev signed-ferros: \(e.message)")
        } catch let e as Failure {
            warn("ferros-dev signed-ferros: \(e.message)")
        } catch {
            warn("ferros-dev signed-ferros: \(error)")
        }
        return 1
    }

    /// The entitlements file every signed copy carries.
    static func entitlements(repo: String) -> String {
        "\(repo)/crates/ferros-macos/ferros.entitlements"
    }

    /// Features enabled on debug builds so `signed-ferros` reuses the compiled engine and
    /// facade crates from `just test` instead of compiling a third feature set (#1302, #1303).
    /// `--release` keeps default features (no `test-util`).
    static let debugFeatures =
        "ferros-core/test-util,ferros-controller/test-util,ferros-macos/test-util,ferros-sdk/test-util"

    /// The `cargo` arguments that build `ferros` for `release` or debug.
    static func cargoBuildArgs(release: Bool) -> [String] {
        var args = ["build", "--quiet", "--package=ferros", "--bin=ferros", "--message-format=json"]
        if release {
            args.append("--release")
        } else {
            args.append("--features=\(debugFeatures)")
        }
        return args
    }

    /// Builds ferros in `repo` and returns the signed copy's absolute path.
    static func build(repo: String, release: Bool = false) throws -> String {
        let here = FileManager.default.currentDirectoryPath
        // cargo resolves the workspace from the current directory.
        FileManager.default.changeCurrentDirectoryPath(repo)
        defer { FileManager.default.changeCurrentDirectoryPath(here) }
        let cargoArgs = cargoBuildArgs(release: release)
        let build = run("cargo", cargoArgs)
        guard build.ok else {
            let cmd = release
                ? "cargo build --release -p ferros"
                : "cargo build -p ferros --features=\(debugFeatures)"
            throw Failure(message: "\(cmd) failed:\n\(build.stderr)")
        }
        guard let exe = executable(cargoJSON: build.stdout) else {
            throw Failure(message: "cargo reported no ferros executable")
        }
        return try ensureSigned(exe: exe, entitlements: entitlements(repo: repo), signed: exe + "-signed")
    }

    /// The last `bin` artifact's executable in `cargo build --message-format=json` output.
    static func executable(cargoJSON: String) -> String? {
        var exe: String?
        for line in cargoJSON.split(separator: "\n") {
            guard let obj = try? JSONSerialization.jsonObject(with: Data(line.utf8)) as? [String: Any],
                  let target = obj["target"] as? [String: Any], (target["kind"] as? [String]) == ["bin"],
                  let path = obj["executable"] as? String else { continue }
            exe = path
        }
        return exe
    }

    /// `size:mtime-nanoseconds` of `path`, nil when it cannot be read.
    static func fileKey(_ path: String) -> String? {
        var st = stat()
        guard stat(path, &st) == 0 else { return nil }
        let ns = Int64(st.st_mtimespec.tv_sec) * 1_000_000_000 + Int64(st.st_mtimespec.tv_nsec)
        return "\(st.st_size):\(ns)"
    }

    /// The cache key of a signed copy: the binary's and the entitlements file's `fileKey`.
    static func cacheKey(exe: String, entitlements: String) throws -> String {
        guard let e = fileKey(exe) else { throw Failure(message: "cannot stat \(exe)") }
        guard let ent = fileKey(entitlements) else { throw Failure(message: "cannot stat \(entitlements)") }
        return "exe \(e)\nentitlements \(ent)\n"
    }

    /// Signs `path` with the entitlements; returns codesign's error output on failure, else nil.
    static func codesign(_ path: String, entitlements: String) -> String? {
        let out = run("codesign", ["--entitlements", entitlements, "--force", "--sign", "-", path])
        return out.ok ? nil : out.stderr
    }

    /// Returns `signed`, an absolute path, after copying `exe` there and signing it with
    /// `entitlements` unless `signed` exists and `signed.key` holds the current cache key.
    /// `sign` is codesign; tests replace it.
    static func ensureSigned(exe: String, entitlements: String, signed: String,
                             sign: (String, String) -> String? = codesign) throws -> String {
        let fm = FileManager.default
        let keyPath = signed + ".key"
        let key = try cacheKey(exe: exe, entitlements: entitlements)
        if fm.isExecutableFile(atPath: signed),
           let recorded = try? String(contentsOfFile: keyPath, encoding: .utf8), recorded == key {
            return Reap.canonical(signed)
        }
        let staging = "\(signed).\(getpid()).tmp"
        defer { try? fm.removeItem(atPath: staging) }
        try? fm.removeItem(atPath: staging)
        do { try fm.copyItem(atPath: exe, toPath: staging) } catch {
            throw Failure(message: "copy \(exe): \(error.localizedDescription)")
        }
        if let failure = sign(staging, entitlements) { throw Failure(message: "codesign failed:\n\(failure)") }
        // Drop the old key first: a crash between the rename and the key write then re-signs.
        try? fm.removeItem(atPath: keyPath)
        guard rename(staging, signed) == 0 else {
            throw Failure(message: "rename \(staging): \(String(cString: strerror(errno)))")
        }
        do { try key.write(toFile: keyPath, atomically: true, encoding: .utf8) } catch {
            throw Failure(message: "write \(keyPath): \(error.localizedDescription)")
        }
        return Reap.canonical(signed)
    }
}
