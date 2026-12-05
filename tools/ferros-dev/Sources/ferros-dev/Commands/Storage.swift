// `ferros-dev storage`: report and reclaim disk used by ferros worktrees and their Cargo
// caches. The scanner, cache, and trash live in ../Storage/.
//
// Every worktree (T3 Code, Worktrunk, `git worktree add`) has its own `target/`. A fresh
// one is an APFS clone of the primary checkout's cache and costs almost nothing, but it
// diverges as it rebuilds, Cargo never deletes outputs it stopped using, and nothing
// removes worktrees whose branch already merged. See CONTRIBUTING.md, "Disk usage".
//
// On-disk names keep the tool's old name, `ferros-storage`, so state from before the
// rename into ferros-dev still applies: the size cache `~/Library/Caches/ferros-storage`
// (Cache.swift) and `<git common dir>/ferros-storage-trash` and `-backups` (here and
// Trash.swift).
import Darwin
import FerrosDevKit
import Foundation

extension Commands {
    static let storage = Command(
        name: "storage", summary: "worktree and target/ disk usage; `clean` reclaims it", run: Storage.main)
}

/// Namespace for everything `ferros-dev storage` declares (this file and ../Storage/), so
/// another subcommand's types and functions cannot collide with it.
enum Storage {}

extension Storage {
    static let storageUsage = """
        usage: ferros-dev storage [report]                 sizes, states, and the `clean --all` plan
               ferros-dev storage clean <what> [--apply]   prints the plan; --apply does it

        what to clean (combine freely):
          --sweep       delete stale build units and incremental sessions (any worktree)
          --targets     delete target/ of merged worktrees and worktrees idle >= --idle-days
          --worktrees   remove merged, clean worktrees (git worktree remove); prune missing ones
          --all         all three

        options:
          --apply           do it (default: print the plan only)
          --ignore <wt>     leave this worktree alone entirely, sweep included (repeatable,
                            or comma-separated). Matches the directory name, branch, or path.
                            Agents pass their own thread's worktree here.
          --branches        with --worktrees: also `git branch -d` each removed branch
          --discard-dirty   with --worktrees: also remove merged worktrees that have
                            uncommitted or untracked changes. Each one's changes are saved
                            first as <git common dir>/ferros-storage-backups/<worktree>.patch
                            (restore: git apply <patch>); a worktree whose patch cannot be
                            written is kept. Changes inside submodules are not saved.
          --base <ref>      a worktree is merged when HEAD is an ancestor of this (origin/trunk)
          --fetch           git fetch the base ref's remote first
          --idle-days <n>   --targets idle threshold in days (7)
          --stale-days <n>  --sweep unit age in days (2)
          --no-cache        stateless: ignore and do not write the size cache
                            (~/Library/Caches/ferros-storage). Every unit is walked.
          --foreground      delete in this process and wait, instead of renaming into the
                            trash and purging in a background process
          --min-idle-hours <n>  --worktrees/--targets: never touch a worktree active this
                            recently, merged or not (24). A worktree just created from trunk
                            has no commits yet and so looks merged.

        sizes: "target" and "stale" are allocated bytes (what `du` shows); "frees" is the APFS
        private size, the bytes no clone shares, which is what deleting actually returns.

        output: colors on a terminal only (NO_COLOR disables, FORCE_COLOR forces); progress on
        stderr.

        never touched: --ignore'd worktrees, the primary checkout and the current worktree (sweep only), any
        worktree with a fixture process running from its target/, and (for removal, unless
        --discard-dirty) any worktree with uncommitted or untracked changes.
        """

    struct StorageOptions {
        var command = "report"
        var apply = false
        var sweep = false
        var targets = false
        var worktrees = false
        var branches = false
        var fetch = false
        var base = "origin/trunk"
        var idleDays = 7.0
        var staleDays = 2.0
        var minIdleHours = 24.0
        var ignore: [String] = []
        var cache = true
        var foreground = false
        var discardDirty = false
    }

    /// Why argument parsing stopped without options to run.
    enum Stop: Error {
        /// `--help`: print the usage, exit 0.
        case help
        /// A usage error: print it and the usage on stderr, exit 2.
        case usage(String)
    }

    /// Prints a usage error with the usage text; returns exit status 2.
    static func storageFail(_ message: String) -> Int32 {
        warn("ferros-dev storage: \(message)\n\n\(storageUsage)")
        return 2
    }

    /// Parses `ferros-dev storage` arguments. Throws only `Stop`.
    static func parseStorageOptions(_ args: [String]) throws -> StorageOptions {
        var o = StorageOptions()
        var rest = args[...]
        func value(_ flag: String) throws -> String {
            guard let v = rest.popFirst() else { throw Stop.usage("\(flag) needs a value") }
            return v
        }
        func number(_ flag: String) throws -> Double {
            guard let n = Double(try value(flag)), n >= 0 else { throw Stop.usage("\(flag) needs a number") }
            return n
        }
        while let arg = rest.popFirst() {
            switch arg {
            case "report", "clean": o.command = arg
            case "--apply": o.apply = true
            case "--sweep": o.sweep = true
            case "--targets": o.targets = true
            case "--worktrees": o.worktrees = true
            case "--all": (o.sweep, o.targets, o.worktrees) = (true, true, true)
            case "--branches": o.branches = true
            case "--fetch": o.fetch = true
            case "--base": o.base = try value(arg)
            case "--idle-days": o.idleDays = try number(arg)
            case "--stale-days": o.staleDays = try number(arg)
            case "--min-idle-hours": o.minIdleHours = try number(arg)
            case "--no-cache": o.cache = false
            case "--foreground": o.foreground = true
            case "--discard-dirty": o.discardDirty = true
            case "--ignore":
                o.ignore += try value(arg).split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
                    .filter { !$0.isEmpty }
            case "-h", "--help", "help":
                throw Stop.help
            default: throw Stop.usage("unknown argument \(arg)")
            }
        }
        if o.command == "report" {
            (o.sweep, o.targets, o.worktrees) = (true, true, true)
            o.apply = false
        } else if !(o.sweep || o.targets || o.worktrees) {
            throw Stop.usage("clean needs --sweep, --targets, --worktrees, or --all")
        }
        if o.discardDirty && !o.worktrees { throw Stop.usage("--discard-dirty needs --worktrees or --all") }
        return o
    }

    /// What the plan does with one worktree, and why.
    enum Action {
        case remove, empty, sweep, prune
        case keep(String)
        case skip(String)  // excluded from every action; logged

        var label: String {
            switch self {
            case .remove: "remove"
            case .empty: "empty target"
            case .sweep: "sweep"
            case .prune: "prune entry"
            case .keep: "keep"
            case .skip: "skip"
            }
        }
        var reason: String {
            switch self {
            case .keep(let why), .skip(let why): why
            default: ""
            }
        }
        func styled(_ text: String) -> String {
            switch self {
            case .remove: Term.red(text)
            case .empty: Term.magenta(text)
            case .sweep: Term.yellow(text)
            case .prune: Term.blue(text)
            case .keep: Term.green(text)
            case .skip: Term.cyan(text)
            }
        }
    }

    struct Plan {
        var actions: [(Worktree, Action)] = []

        func with(_ match: (Action) -> Bool) -> [Worktree] {
            actions.filter { match($0.1) }.map(\.0)
        }
        var remove: [Worktree] { with { if case .remove = $0 { true } else { false } } }
        var empty: [Worktree] { with { if case .empty = $0 { true } else { false } } }
        var sweep: [Worktree] { with { if case .sweep = $0 { true } else { false } } }
        var prune: [Worktree] { with { if case .prune = $0 { true } else { false } } }

        var isEmpty: Bool { remove.isEmpty && empty.isEmpty && sweep.isEmpty && prune.isEmpty }
        /// Bytes the plan frees: private (unshared) bytes of what it deletes.
        var bytes: UInt64 { actions.reduce(0) { $0 + frees($1.0, $1.1) } }
    }

    static func frees(_ wt: Worktree, _ action: Action) -> UInt64 {
        switch action {
        case .remove, .empty: wt.targetUsage.privateBytes
        case .sweep: wt.staleUsage.privateBytes
        default: 0
        }
    }

    static func removesDirty(_ wt: Worktree, _ action: Action) -> Bool {
        if case .remove = action { wt.dirty } else { false }
    }

    /// True when `pattern` names this worktree: its directory name, branch, or path.
    static func matches(_ wt: Worktree, _ pattern: String) -> Bool {
        pattern == wt.name || pattern == wt.branch || pattern == wt.path
            || (pattern.contains("/") && resolved(pattern) == resolved(wt.path))
    }

    static func decide(_ wt: Worktree, _ o: StorageOptions) -> Action {
        if o.ignore.contains(where: { matches(wt, $0) }) {
            return .skip("--ignore")
        }
        guard wt.exists else { return o.worktrees ? .prune : .keep("missing") }
        if !wt.fixtures.isEmpty { return .skip("\(wt.fixtures.count) fixture process(es) running") }
        let sweep: Action? = o.sweep && !wt.stale.isEmpty ? .sweep : nil
        if wt.primary { return sweep ?? .keep("primary checkout") }
        if wt.current { return sweep ?? .keep("current worktree") }
        // Unknown activity counts as active.
        if (wt.idleDays ?? 0) * 24 < o.minIdleHours {
            return sweep ?? .keep("active < \(Int(o.minIdleHours))h")
        }
        if o.worktrees && wt.merged && (!wt.dirty || o.discardDirty) { return .remove }
        let idle = (wt.idleDays ?? 0) >= o.idleDays
        if o.targets && isDirectory(wt.target) && (wt.merged || idle) { return .empty }
        if let sweep { return sweep }
        if wt.merged && wt.dirty { return .keep("merged, uncommitted changes") }
        if !wt.merged { return .keep("open") }
        return .keep("nothing to clean")
    }

    static func makePlan(_ worktrees: [Worktree], _ o: StorageOptions) -> Plan {
        for pattern in o.ignore where !worktrees.contains(where: { matches($0, pattern) }) {
            warn(Term.yellow("warning: --ignore \(pattern) matches no worktree"))
        }
        return Plan(actions: worktrees.map { ($0, decide($0, o)) })
    }

    static func fmtIdle(_ days: Double) -> String {
        days < 1 ? "\(Int(days * 24))h" : "\(Int(days))d"
    }

    static func printTable(_ plan: Plan, _ o: StorageOptions) {
        var table = Table(header: ["worktree", "branch", "state", "idle", "target", "stale", "action", "frees", "reason"])
        table.shrinkable = [8, 1, 0]
        table.rightAligned = [3, 4, 5, 7]
        let order: (Action) -> Int = {
            switch $0 {
            case .remove: 0
            case .empty: 1
            case .sweep: 2
            case .prune: 3
            case .skip: 4
            case .keep: 5
            }
        }
        let sorted = plan.actions.sorted {
            order($0.1) != order($1.1) ? order($0.1) < order($1.1) : $0.0.targetUsage.bytes > $1.0.targetUsage.bytes
        }
        for (wt, action) in sorted {
            var tags: [(String, (String) -> String)] = []
            if !wt.exists {
                tags = [("missing", Term.dim)]
            } else {
                if wt.primary { tags.append(("primary", Term.bold)) }
                if wt.current { tags.append(("current", Term.bold)) }
                tags.append(wt.merged ? ("merged", Term.green) : ("open", Term.blue))
                if wt.dirty { tags.append(("dirty", Term.yellow)) }
                if !wt.fixtures.isEmpty { tags.append(("fixtures", Term.red)) }
            }
            let state = tags.map(\.0).joined(separator: ",")
            let styledState = Term.color ? tags.map { $0.1($0.0) }.joined(separator: ",") : state
            let frees = frees(wt, action)
            let target = wt.targetUsage.bytes
            let stale = wt.staleUsage.bytes
            table.rows.append([
                .init(wt.name),
                .init(wt.branch.isEmpty ? String(wt.head.prefix(10)) : wt.branch, Term.dim),
                Table.Cell(state, { _ in styledState }),
                .init(wt.idleDays.map(fmtIdle) ?? "-"),
                .init(target > 0 ? human(target) : "-", { Term.size(target, $0) }),
                .init(stale > 0 ? human(stale) : "-", { Term.size(stale, $0) }),
                .init(action.label, action.styled),
                .init(frees > 0 ? human(frees) : "-", { frees > 0 ? Term.bold($0) : Term.dim($0) }),
                .init(removesDirty(wt, action) ? "changes saved as patch" : action.reason,
                      removesDirty(wt, action) ? Term.yellow : Term.dim),
            ])
        }
        print(table.render())
    }

    static func printSummary(_ worktrees: [Worktree], _ plan: Plan, _ o: StorageOptions, free: UInt64?, stats: String) {
        let total = worktrees.reduce(Usage()) { $0 + $1.targetUsage }
        let stale = worktrees.reduce(Usage()) { $0 + $1.staleUsage }
        print("")
        print("\(Term.bold("\(worktrees.count)")) worktrees   target/ \(Term.size(total.bytes, human(total.bytes)))"
            + " (\(human(total.privateBytes)) unshared)   stale \(Term.size(stale.bytes, human(stale.bytes)))"
            + (free.map { "   volume free \(Term.bold(human($0)))" } ?? ""))
        print(Term.dim(stats))
        for (wt, action) in plan.actions {
            if case .skip(let why) = action { print(Term.cyan("skip \(wt.name): \(why)")) }
        }
        if plan.isEmpty {
            print(Term.green("nothing to clean"))
            return
        }
        let counts = "\(plan.remove.count) remove, \(plan.empty.count) empty, \(plan.sweep.count) sweep, \(plan.prune.count) prune"
        if o.apply {
            print("plan: \(counts), up to \(Term.bold(human(plan.bytes)))")
        } else {
            let what = o.command == "report" ? "`clean --all`" : "this clean"
            print("\(what) would free up to \(Term.bold(Term.green(human(plan.bytes)))) (\(counts))")
            print(Term.dim(o.command == "report" ? "run `just storage clean --all --apply` to do it" : "re-run with --apply to do it"))
        }
    }

    /// Carries out the plan. Trees are renamed into the trash (instant) and a background
    /// process deletes them, unless `foreground`.
    static func execute(_ plan: Plan, repo: String, trash: String, backups: String, branches: Bool, foreground: Bool,
                 discardDirty: Bool) -> Bool {
        var ok = true
        func discard(_ path: String) -> Bool {
            foreground ? deleteTree(path) : moveToTrash(path, trash: trash)
        }
        if !plan.prune.isEmpty { ok = git(repo, "worktree", "prune").ok && ok }
        let jobs = plan.remove.count + plan.empty.count + plan.sweep.count
        let progress = ProgressLine(foreground ? "deleting" : "cleaning", total: jobs)
        // Removals run git; the others are renames. Both are independent per worktree.
        let lock = NSLock()
        let removeList = plan.remove
        DispatchQueue.concurrentPerform(iterations: removeList.count) { i in
            let wt = removeList[i]
            defer { progress.step(wt.name) }
            // Git refuses any worktree with a checked-out submodule (`vendor/agent-skills`)
            // unless forced, so re-check right before removing: status covers the
            // submodule's own changes too. Only a still-clean worktree is forced.
            let status = run("git", ["--no-optional-locks", "-C", wt.path, "status", "--porcelain",
                                     "--untracked-files=normal"])
            let clean = status.ok && status.text.isEmpty
            guard clean || (discardDirty && status.ok) else {
                warn(Term.yellow("kept \(wt.name): changed since inspection"))
                return
            }
            if !clean {
                guard let patch = savePatch(wt, to: backups) else {
                    warn(Term.red("kept \(wt.name): could not save its changes"))
                    lock.lock()
                    ok = false
                    lock.unlock()
                    return
                }
                print(Term.yellow("saved \(wt.name) changes: \(patch)"))
            }
            // Move the cache out first so `git worktree remove` sees only the checkout.
            _ = discard(wt.target)
            let out = git(repo, "worktree", "remove", "--force", wt.path)
            guard out.ok else {
                warn(Term.red("kept \(wt.name): \(out.stderr.trimmingCharacters(in: .whitespacesAndNewlines))"))
                lock.lock()
                ok = false
                lock.unlock()
                return
            }
        }
        // `git branch -d` takes the packed-refs lock, so branches go one at a time.
        if branches {
            for wt in plan.remove where !wt.branch.isEmpty && !isDirectory(wt.path) {
                let del = git(repo, "branch", "-d", wt.branch)
                if !del.ok { warn("kept branch \(wt.branch): \(del.stderr.trimmingCharacters(in: .whitespacesAndNewlines))") }
            }
        }
        for wt in plan.empty {
            ok = discard(wt.target) && ok
            progress.step(wt.name)
        }
        for wt in plan.sweep {
            for unit in wt.stale { ok = discard(unit.path) && ok }
            progress.step(wt.name)
        }
        progress.finish()
        return ok
    }

    /// Writes a worktree's uncommitted and untracked changes (binary-safe) to
    /// `<backups>/<name>.patch`. Untracked files are marked intent-to-add first so the diff
    /// includes them; the worktree is about to be removed, so its index does not matter.
    /// Returns the patch path, or nil if anything failed.
    static func savePatch(_ wt: Worktree, to backups: String) -> String? {
        guard (try? FileManager.default.createDirectory(atPath: backups, withIntermediateDirectories: true)) != nil,
              git(wt.path, "add", "--all", "--intent-to-add", ".").ok else { return nil }
        let diff = git(wt.path, "diff", "--binary", "HEAD")
        guard diff.ok, !diff.data.isEmpty else { return nil }
        let path = backups + "/" + wt.name + ".patch"
        guard (try? diff.data.write(to: URL(fileURLWithPath: path), options: .atomic)) != nil else { return nil }
        return path
    }

    // MARK: - main

    /// `ferros-dev storage [args]`. `args` excludes `storage`. Returns the exit status: 0,
    /// 1 when a clean had errors, 2 on a usage error. Never exits the process.
    static func main(_ args: [String]) -> Int32 {
        // `_purge <trash>`: the detached background deleter started by a clean (`spawnPurge`).
        if args.count == 2 && args[0] == "_purge" {
            setpriority(PRIO_DARWIN_PROCESS, 0, PRIO_DARWIN_BG)
            purge(args[1])
            return 0
        }

        let options: StorageOptions
        do {
            options = try parseStorageOptions(args)
        } catch Stop.usage(let message) {
            return storageFail(message)
        } catch {
            print(storageUsage)  // Stop.help, the only other error
            return 0
        }
        let here = FileManager.default.currentDirectoryPath
        guard let repository = Repository(here: here) else { return storageFail("not inside a git repository: \(here)") }
        let repo = repository.root

        if options.fetch, let remote = options.base.split(separator: "/").first {
            let out = git(repo, "fetch", "--quiet", String(remote))
            if !out.ok { warn("fetch failed: \(out.stderr)") }
        }

        let trash = trashDir(commonDir: repository.commonDir)
        let before = freeSpace(repo)
        // Trash left by an interrupted purge: finish it in the background.
        spawnPurge(trash)

        let started = clock_gettime_nsec_np(CLOCK_UPTIME_RAW)
        let cache = options.cache ? UnitCache() : nil
        let worktrees = listWorktrees(repo: repo, here: here)
        inspect(worktrees, repo: repo, base: options.base, staleDays: options.staleDays, cache: cache)
        cache?.save()
        let elapsed = Double(clock_gettime_nsec_np(CLOCK_UPTIME_RAW) - started) / 1e9
        let files = worktrees.reduce(0) { $0 + $1.targetUsage.files }
        let stats = String(format: "scanned %d files in %.2f s", files, elapsed)
            + (cache.map { " (cache: \($0.hits) units reused, \($0.misses) walked)" } ?? " (no cache)")

        let plan = makePlan(worktrees, options)
        printTable(plan, options)
        printSummary(worktrees, plan, options, free: before, stats: stats)
        guard options.apply, !plan.isEmpty else { return 0 }

        let ok = execute(plan, repo: repo, trash: trash, backups: repository.commonDir + "/ferros-storage-backups",
                         branches: options.branches, foreground: options.foreground, discardDirty: options.discardDirty)
        cache?.drop()
        if !options.foreground && spawnPurge(trash) {
            print(Term.dim("deleting in the background; disk space returns over the next few seconds"))
        }
        print("\(ok ? Term.green("done") : Term.red("done with errors"))"
            + ((before.flatMap { b in freeSpace(repo).map { "   volume free \(human(b)) -> \(Term.bold(human($0)))" } }) ?? ""))
        return ok ? 0 : 1
    }
}
