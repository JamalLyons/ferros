// ferros-storage: report and reclaim disk used by ferros worktrees and their Cargo caches.
//
// Every worktree (T3 Code, Worktrunk, `git worktree add`) has its own `target/`. A fresh
// one is an APFS clone of the primary checkout's cache and costs almost nothing, but it
// diverges as it rebuilds, Cargo never deletes outputs it stopped using, and nothing
// removes worktrees whose branch already merged. See CONTRIBUTING.md, "Disk usage".
import Foundation

let usage = """
    usage: ferros-storage [report]                 sizes, states, and the `clean --all` plan
           ferros-storage clean <what> [--apply]   prints the plan; --apply does it

    what to clean (combine freely):
      --sweep       delete stale build units and incremental sessions (any worktree)
      --targets     delete target/ of merged worktrees and worktrees idle >= --idle-days
      --worktrees   remove merged, clean worktrees (git worktree remove); prune missing ones
      --all         all three

    options:
      --apply           do it (default: print the plan only)
      --branches        with --worktrees: also `git branch -d` each removed branch
      --base <ref>      a worktree is merged when HEAD is an ancestor of this (origin/trunk)
      --fetch           git fetch the base ref's remote first
      --idle-days <n>   --targets idle threshold in days (7)
      --stale-days <n>  --sweep unit age in days (2)
      --min-idle-hours <n>  --worktrees/--targets: never touch a worktree active this
                        recently, merged or not (24). A worktree just created from trunk
                        has no commits yet and so looks merged.

    never touched: the primary checkout and the current worktree (sweep only), any
    worktree with a fixture process running from its target/, and (for removal) any
    worktree with uncommitted or untracked changes.
    """

struct Options {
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
}

func fail(_ message: String) -> Never {
    warn("ferros-storage: \(message)\n\n\(usage)")
    exit(2)
}

func parse(_ args: [String]) -> Options {
    var o = Options()
    var rest = args[...]
    func value(_ flag: String) -> String {
        guard let v = rest.popFirst() else { fail("\(flag) needs a value") }
        return v
    }
    func number(_ flag: String) -> Double {
        guard let n = Double(value(flag)), n >= 0 else { fail("\(flag) needs a number") }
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
        case "--base": o.base = value(arg)
        case "--idle-days": o.idleDays = number(arg)
        case "--stale-days": o.staleDays = number(arg)
        case "--min-idle-hours": o.minIdleHours = number(arg)
        case "-h", "--help", "help":
            print(usage)
            exit(0)
        default: fail("unknown argument \(arg)")
        }
    }
    if o.command == "report" {
        (o.sweep, o.targets, o.worktrees) = (true, true, true)
        o.apply = false
    } else if !(o.sweep || o.targets || o.worktrees) {
        fail("clean needs --sweep, --targets, --worktrees, or --all")
    }
    return o
}

struct Plan {
    var prune: [Worktree] = []
    var remove: [Worktree] = []
    var empty: [Worktree] = []
    var sweep: [Worktree] = []
    var skipped: [String] = []

    var isEmpty: Bool { prune.isEmpty && remove.isEmpty && empty.isEmpty && sweep.isEmpty }
    var bytes: UInt64 {
        (remove + empty).reduce(0) { $0 + $1.targetBytes } + sweep.reduce(0) { $0 + $1.staleBytes }
    }
}

func makePlan(_ worktrees: [Worktree], _ o: Options) -> Plan {
    var plan = Plan()
    for wt in worktrees {
        guard wt.exists else {
            if o.worktrees { plan.prune.append(wt) }
            continue
        }
        if !wt.fixtures.isEmpty {
            plan.skipped.append("\(wt.name): \(wt.fixtures.count) fixture process(es) running")
            continue
        }
        // Unknown activity counts as active.
        let settled = (wt.idleDays ?? 0) * 24 >= o.minIdleHours
        if !wt.protected && settled && o.worktrees && wt.merged {
            if wt.dirty {
                plan.skipped.append("\(wt.name): merged but has uncommitted changes")
            } else {
                plan.remove.append(wt)
                continue
            }
        }
        let idle = (wt.idleDays ?? 0) >= o.idleDays
        if !wt.protected && settled && o.targets && isDirectory(wt.target) && (wt.merged || idle) {
            plan.empty.append(wt)
            continue
        }
        if o.sweep && !wt.stale.isEmpty { plan.sweep.append(wt) }
    }
    return plan
}

func pad(_ s: String, _ width: Int) -> String {
    s.count >= width ? String(s.prefix(width)) : s + String(repeating: " ", count: width - s.count)
}

func printReport(_ worktrees: [Worktree]) {
    let fmtIdle: (Double) -> String = { $0 < 1 ? "\(Int($0 * 24))h" : "\(Int($0))d" }
    let rows: [[String]] = worktrees.sorted { $0.targetBytes > $1.targetBytes }.map { wt in
        var tags: [String] = []
        if !wt.exists {
            tags = ["missing"]
        } else {
            if wt.primary { tags.append("primary") }
            if wt.current { tags.append("current") }
            tags.append(wt.merged ? "merged" : "open")
            if wt.dirty { tags.append("dirty") }
            if !wt.fixtures.isEmpty { tags.append("fixtures") }
        }
        return [
            wt.name,
            wt.branch.isEmpty ? String(wt.head.prefix(10)) : wt.branch,
            tags.joined(separator: ","),
            wt.idleDays.map(fmtIdle) ?? "-",
            wt.targetBytes > 0 ? human(wt.targetBytes) : "-",
            wt.staleBytes > 0 ? human(wt.staleBytes) : "-",
        ]
    }
    let header = ["worktree", "branch", "state", "idle", "target", "stale"]
    var widths = header.indices.map { i in max(header[i].count, rows.map { $0[i].count }.max() ?? 0) }
    widths[1] = min(widths[1], 40)
    for row in [header] + rows {
        print(row.indices.map { pad(row[$0], widths[$0]) }.joined(separator: "  "))
    }
    let total = worktrees.reduce(0) { $0 + $1.targetBytes }
    let stale = worktrees.reduce(0) { $0 + $1.staleBytes }
    print("\n\(worktrees.count) worktrees, target/ total \(human(total)), stale units \(human(stale))")
}

func printPlan(_ plan: Plan, apply: Bool) {
    let verb = apply ? "" : "would "
    for wt in plan.prune { print("\(verb)prune missing worktree \(wt.path)") }
    for wt in plan.remove {
        print("\(verb)remove worktree \(wt.name) (\(wt.branch.isEmpty ? "detached" : wt.branch), \(human(wt.targetBytes)))")
    }
    for wt in plan.empty {
        let why = wt.merged ? "merged" : "idle \(Int(wt.idleDays ?? 0))d"
        print("\(verb)delete \(wt.name)/target (\(why), \(human(wt.targetBytes)))")
    }
    for wt in plan.sweep {
        print("\(verb)sweep \(wt.stale.count) stale units in \(wt.name) (\(human(wt.staleBytes)))")
    }
    for note in plan.skipped { print("skip \(note)") }
    if plan.isEmpty {
        print("nothing to clean")
    } else if !apply {
        print("\nwould free up to \(human(plan.bytes)); re-run with --apply to do it")
    }
}

func execute(_ plan: Plan, repo: String, branches: Bool) -> Bool {
    var ok = true
    if !plan.prune.isEmpty { ok = git(repo, "worktree", "prune").ok && ok }
    for wt in plan.remove {
        // Delete the cache first so `git worktree remove` does not walk it. Git still
        // refuses a worktree that gained changes since inspection, and the worktree stays.
        _ = removeTree(wt.target)
        let out = git(repo, "worktree", "remove", wt.path)
        guard out.ok else {
            warn("kept \(wt.name): \(out.stderr.trimmingCharacters(in: .whitespacesAndNewlines))")
            ok = false
            continue
        }
        if branches && !wt.branch.isEmpty {
            let del = git(repo, "branch", "-d", wt.branch)
            if !del.ok { warn("kept branch \(wt.branch): \(del.stderr.trimmingCharacters(in: .whitespacesAndNewlines))") }
        }
    }
    for wt in plan.empty { ok = removeTree(wt.target) && ok }
    for wt in plan.sweep {
        for unit in wt.stale { ok = removeTree(unit) && ok }
    }
    return ok
}

// MARK: - main

let options = parse(Array(CommandLine.arguments.dropFirst()))
let here = FileManager.default.currentDirectoryPath
let common = git(here, "rev-parse", "--path-format=absolute", "--git-common-dir")
guard common.ok else { fail("not inside a git repository: \(here)") }
let repo = (common.text as NSString).deletingLastPathComponent

if options.fetch, let remote = options.base.split(separator: "/").first {
    let out = git(repo, "fetch", "--quiet", String(remote))
    if !out.ok { warn("fetch failed: \(out.stderr)") }
}

let before = freeSpace(repo)
let worktrees = listWorktrees(repo: repo, here: here)
inspect(worktrees, repo: repo, base: options.base, staleDays: options.staleDays)
let plan = makePlan(worktrees, options)

if options.command == "report" {
    printReport(worktrees)
    if let free = before { print("volume free: \(human(free))") }
    print("\nclean --all plan:")
    printPlan(plan, apply: false)
    exit(0)
}

printPlan(plan, apply: options.apply)
guard options.apply, !plan.isEmpty else { exit(0) }
let ok = execute(plan, repo: repo, branches: options.branches)
if let b = before, let a = freeSpace(repo) {
    print("\nvolume free: \(human(b)) -> \(human(a))")
}
exit(ok ? 0 : 1)
