# Ferros 0.1 beta demo script

The script for the public 0.1 beta demo ([#1060](https://github.com/JamalLyons/ferros/issues/1060), epic [#1046](https://github.com/JamalLyons/ferros/issues/1046)). It debugs [tokei](https://github.com/XAMPPRocky/tokei), a real open-source line counter, with one planted bug, in the ferros terminal UI. Every step lists the exact keys, what the audience sees, and a fallback.

Nothing here is posted anywhere. The presenter rehearses it once on a clean macOS account and signs off on #1060.

## The story in one paragraph

tokei counts lines of code. We pinned its `v15.0.0` release and changed one line ([`tokei-planted-bug.patch`](tokei-planted-bug.patch)) so that `Language::total` adds each file's *code* count to the language's *comments* total. Run on a 48-line Rust file, tokei now reports 79 lines and 33 comments. Per-file counts are still right; only the total is wrong. Ferros finds where the number goes wrong without adding a single `println!`.

Say up front that the bug is planted: "I added this bug on purpose so the demo is the same every time. tokei itself is fine."

## Pre-demo checklist

Run all of it on the demo machine, on the account you will present from, no earlier than the day before. Tick each line.

### Account and install

- [ ] A clean macOS account on Apple Silicon (no rustup, no old ferros, no `~/.ferros`). macOS version: `sw_vers -productVersion`.
- [ ] Homebrew installed (`brew --version`). It installs the Xcode command-line tools, which provide `git`, `codesign` and the linker.
- [ ] `brew install jamallyons/tap/ferros`. Answer `y` to Homebrew's trust prompt. This also installs Homebrew's `rust`, which builds tokei below. It builds from source: about 6 minutes on a 6-core machine.
- [ ] `ferros --version` prints `ferros 0.1.0-beta.3` (or the release you are demoing).
- [ ] `ferros report`: every line under `checks:` says `pass`. If `developer tools` fails, run the fix it prints (`sudo DevToolsSecurity -enable`) and run `ferros report` again.

### Target

```sh
mkdir -p ~/demo && cd ~/demo
git clone https://github.com/XAMPPRocky/tokei
cd tokei
git checkout v15.0.0
curl -fsSLO https://raw.githubusercontent.com/JamalLyons/ferros/trunk/docs/demo/tokei-planted-bug.patch
git apply tokei-planted-bug.patch
cargo build
```

- [ ] `git diff --stat` shows `src/language/mod.rs | 2 +-` and nothing else.
- [ ] `./target/debug/tokei --hidden -t Rust tests/data/rust.rs` prints the buggy table: `Rust ... 71 33 33 5` and `Total ... 79 36 37 6`.
- [ ] `wc -l tests/data/rust.rs` prints `48`.

### Warm-up run (approves the dialog, fills the cache)

```sh
ferros launch --no-tui -c 'break tokei::language::Language::total' -c continue -c quit target/debug/tokei -- --hidden -t Rust tests/data/rust.rs
```

- [ ] It prints `stopped: breakpoint 1` at `src/language/mod.rs:104`. The first run may show a **Developer Tools Access** dialog: approve it with the account password. It does not ask again.
- [ ] `pgrep -fl tokei` prints nothing afterwards.

### Terminal

- [ ] One terminal window, full screen, on the display you will share. Terminal.app or Ghostty; no tmux (it adds a layer that can eat keys). Run it in the logged-in desktop session, never over SSH: without a graphic session macOS cannot ask for Developer Tools Access, and the launch fails with `task_for_pid() failed with KERN_FAILURE`.
- [ ] Font at least 15 pt, so the back row can read it. Then `tput cols; tput lines` reports at least `160` and `40`: the TUI's Wide layout, all seven panes on screen. If it reports less, lower the font one step; below 160×40 the TUI falls back to the Medium layout, which still works (see the fallbacks).
- [ ] `echo "NO_COLOR=[$NO_COLOR]"` prints `NO_COLOR=[]`. If not, `unset NO_COLOR`.
- [ ] Dark theme, cursor visible, notifications off (Do Not Disturb), other apps closed.
- [ ] `cd ~/demo/tokei` and `clear`. The shell history has the commands below (run them once in the warm-up) so `↑` can recover a typo.
- [ ] Fallback assets ready: this file open on a second screen or a phone, and the [recorded demo](#last-resort) from T15 ([#1061](https://github.com/JamalLyons/ferros/issues/1061)) if it exists.

## The 5-minute run

Times are cumulative. `⏎` is Enter. Keys are typed in the TUI unless the line starts with `$`.

### 0:00 Show the bug (30 s)

```sh
$ wc -l tests/data/rust.rs
$ ./target/debug/tokei --hidden -t Rust tests/data/rust.rs
```

Say: "This is tokei, a popular Rust line counter. The file has 48 lines. tokei says 79, and 33 of them are comments. It doesn't have 33 comments. Let's find out why with ferros."

**Fallback:** if the table looks right (`40 33 2 5`), the patch is not applied: `git apply tokei-planted-bug.patch && cargo build`, then run it again. If `cargo build` fails, switch to [the backup target](#backup-target-dx-demo).

### 0:30 Launch the TUI (30 s)

```sh
$ ferros launch target/debug/tokei -- --hidden -t Rust tests/data/rust.rs
```

The TUI opens stopped at the program's entry, in disassembly (`_dyld_start`), before any Rust code runs.

Say: "Ferros is a debugger written in Rust, for Rust, on Apple Silicon Macs. It launched tokei and stopped it before `main`. Everything you see is one terminal: source, variables, stack, threads, breakpoints, output, and a console."

**Fallbacks:**
- Nothing happens for 5 seconds, then `Session::launch did not return within 5s`: the Developer Tools Access dialog is hidden behind the terminal. Press `Cmd-Tab`, approve it, run the command again.
- `task_for_pid was denied` or a signing error: quit (`q`), run `ferros report` and its printed fix, then relaunch. If `ferros report` shows the binary unsigned: `brew reinstall jamallyons/tap/ferros`.
- The screen is garbled or pane borders are broken: `Ctrl-L` redraws. If the layout is cramped, it is below 160×40: keep going, the keys below are the same in Medium.

### 1:00 Find the function and set a breakpoint (45 s)

| Keys | What the audience sees |
|---|---|
| `o` | The **Open file or function** picker. |
| type `Language>::total` | The first row is `fn <tokei::language::Language>::total  src/language/mod.rs:103`. |
| `⏎` | Source shows `src/language/mod.rs`, cursor on `pub fn total(&mut self)`. |
| `b` | A `●` on line 104, the first line of the body. The Breakpoints pane lists `1  mod.rs:104`. |

Say: "tokei builds the language total in `Language::total`. I fuzzy-search it, and set a breakpoint with `b`."

**Fallbacks:**
- The picker's first row is a different function (the query was typed differently): `Esc`, then `:break tokei::language::Language::total⏎`. Same result.
- `b` put the mark on a line with no `·` (no code there): `b` again removes it; `j` to line 104, `b`.

### 1:45 Run to it (30 s)

| Keys | What the audience sees |
|---|---|
| `c` | The header says `STOPPED breakpoint 1`. Source highlights line 104 (`▶`). Stack shows `Language::total` called from rayon, from `tokei::main`. Threads lists the main thread, marked `● bp 1`, and rayon's worker pool, one per CPU core (7 threads on a 6-core machine, 11 on a 10-core one). |

Say: "tokei counts in parallel with rayon. Ferros stopped every thread, and Stack shows how we got here: `main`, through rayon's parallel iterator, into `total`."

**Fallback:** the program exits (`exited with code 0`) without stopping: the breakpoint was not set. `r` relaunches stopped at entry, then redo the previous step.

### 2:15 Look at the data (60 s)

| Keys | What the audience sees |
|---|---|
| `2` | Variables is focused. `self` is a `&mut tokei::language::Language`. |
| `:expand self.reports[0].stats⏎` | Every value on the way opens. |
| `z` | Variables zoomed to the whole screen: the `Language` totals `blanks`, `code`, `comments`, all `0` so far; `reports`, a `Vec` with the one file, opened down to its `stats`: `blanks 5`, `code 33`, `comments 2`; `blobs` and `children`, `BTreeMap`s keyed by `Markdown`; `name "tests/data/rust.rs"`. |
| `z` | Back to the full layout. |

Say: "These are Rust values printed as Rust: a `Vec`, a `BTreeMap`, an enum key, structs, read straight from memory and DWARF. The file itself has 2 comments. So the per-file count is right, and the total must be wrong."

**Fallback:** if `:expand` reports an error, open the rows by hand with `j`/`k` and `⏎`: `self` › `*` › `reports` › `[0]` › `stats`.

### 3:15 Watch the total go wrong (75 s)

| Keys | What the audience sees |
|---|---|
| `:display comments⏎` | Variables gets a **Watch** section: `comments 0`. |
| `:display report.stats.comments⏎` | A second watch, dimmed with an error: `report` does not exist yet on this line. |
| `n` six times | The `▶` walks 105, 106, 108, 109, 110 and stops on 111, `comments += report.stats.code;`. The watches read `comments 0` and `report.stats.comments 2`. |
| `n` | `comments` jumps to `33`. The loop has moved on, so `report.stats.comments` dims again. |

Say: "The file has 2 comments, and after this line the total says 33. Line 111 adds the *code* count to *comments*. That's the bug: a copy-paste slip that a test of per-file counts would never catch."

**Fallbacks:**
- Pressed `n` too many times (`▶` back on 108 or out of `total`): `r`, `y` to relaunch, `c` to run to the breakpoint, then `n` six times again. Breakpoints and watches survive the relaunch.
- A `n` landed in a different thread or file: `f` (finish) returns to the caller; then `r`, `y`, `c` and start this step again.

### 4:30 Close and say what's next (30 s)

| Keys | What the audience sees |
|---|---|
| `q`, then `y` | `quit and kill the program?`, then back at the shell. |

Say the [limits](#what-to-say-is-not-supported), then: "`brew install jamallyons/tap/ferros`, it's a free and open-source beta. Tell us what breaks."

**Fallback:** if `q` does not answer (the program is running), `Ctrl-C` first, then `q`.

## The 10-minute run

Do the 5-minute run up to 4:30 without quitting, then add these. Each is independent: drop any of them if time is short.

### 4:30 Where did this come from? Stack frames and `Option` (90 s)

| Keys | What the audience sees |
|---|---|
| `3` | Stack is focused. |
| `/tokei::main⏎`, then `⏎` | Frame `tokei::main` is selected. Variables now shows `main`'s locals: `cli`, `config`, `languages`, `input`. |
| `:expand config⏎` | `config` opens: `hidden  Some(true)`, `types  Some([Rust])`, the rest `None`. |

Say: "`Option` prints as `Some` and `None`, not as a discriminant and a pointer. Those are the `--hidden` and `-t Rust` flags I passed."

**Fallback:** the search finds nothing: in Stack, `j` down to the `tokei::main` row and `⏎`. `u` and `d` also walk up and down one frame.

### 6:00 Conditional breakpoints over a whole directory (90 s)

| Keys | What the audience sees |
|---|---|
| `q`, `y` | Back at the shell. |
| `$ ferros launch target/debug/tokei -- tests/data` | A new session on tokei's whole test corpus, about 200 files. |
| `:break src/language/mod.rs:111 if report.stats.comments > 100⏎` | A `◐` conditional breakpoint. |
| `c` | Stops on the one language whose file has more than 100 comments. |
| `:expand report.name⏎` | A `PathBuf` printed as a path: `"tests/data/jupyter.ipynb"` (another file is possible; any one with over 100 comments). |

Say: "Hundreds of files, counted on all cores, and we stop only where it matters."

**Fallback:** the breakpoint shows `◌` (pending): the path was mistyped; `:delete 1`, type it again. If it never stops, the condition matched nothing: `:delete 1` and `:break src/language/mod.rs:111⏎` instead.

### 7:30 Scriptable: batch mode and JSON for agents and editors (60 s)

```sh
$ ferros launch --no-tui -c 'break src/language/mod.rs:111' -c continue -c 'print report.stats' -c quit target/debug/tokei -- tests/data/rust.rs
$ ferros launch --json -c 'break src/language/mod.rs:111' -c continue -c 'print report.stats' -c quit target/debug/tokei -- tests/data/rust.rs | head -5
```

Say: "The same engine without the TUI: one-shot commands for scripts, JSON lines for tools and coding agents, and `ferros dap` for VS Code, Zed and Neovim."

**Fallback:** the JSON lines are too long to read on screen: drop `| head -5` and pipe to `jq -c '{kind, command, type}'` only if `jq` is installed; otherwise skip this step.

### 8:30 Fix it and prove it (60 s)

```sh
$ git checkout src/language/mod.rs
$ cargo build
$ ./target/debug/tokei --hidden -t Rust tests/data/rust.rs
```

The table is back to `Rust 1 40 33 2 5` and `Total 1 48 36 6 6`.

Say: "One line back, and the total matches the file."

**Fallback:** if the build takes more than a few seconds, talk over it with the limits below.

### 9:30 Close (30 s)

Limits, then the install line, as in the 5-minute run.

## What to say is not supported

Say these out loud in every run, in your own words. They match [Known issues and limitations](../guide/known-issues.md).

- **Async works, for Tokio 1.23 or newer only, and is not part of this demo.** Since `0.1.0-beta.2` ferros lists Tokio tasks, shows await chains and steps across `.await` ([Async debugging](../guide/async.mdx)). It does not find the tasks of other executors, show Tokio task names, or step a parked task. If someone asks to see it, play the [async clip](../../assets/async-clip.mp4).
- **Apple Silicon Macs only.** No Intel Macs, no Linux, no Windows yet. The engine is portable; the other backends are not started.
- **No expression evaluation.** `print` reads values by path (`a.b[3]`, `map["key"]`, `*ptr`); it cannot call functions or do arithmetic. Breakpoint conditions compare a path to a value.
- **No ownership, borrow or MIR awareness yet.** That is the long-term goal, not the beta.
- **Built from source.** No notarized binaries yet; Homebrew builds and signs it locally, which takes a few minutes.

If asked about something else: "Not yet, and the known-issues page says what is and isn't there."

## Recovery reference

| Symptom | Cause | Fix on stage |
|---|---|---|
| `Session::launch did not return within 5s` | Developer Tools Access dialog hidden | `Cmd-Tab` to the dialog, approve, rerun. Prevented by the warm-up run. |
| `task_for_pid was denied` | ferros unsigned, or Developer Mode off | `q`; `ferros report`; run the fix it prints; relaunch. |
| First stop takes several seconds | Debug info for a new build is being indexed | Talk through it; it is cached under `~/.cache/ferros` after the first run. Prevented by the warm-up run. A rebuild (the fix step) indexes again. |
| `terminal too small (60×16 needed)` | Window or font too large | Lower the font size (`Cmd -`); the TUI redraws. |
| Cramped panes | Below 160×40 | `z` zooms the focused pane; or `:layout medium⏎`. |
| No colors | `NO_COLOR` set | `q`, relaunch with `--color always`. |
| Keys do nothing | The `:` line or an overlay has focus | `Esc` (twice if needed). |
| Lost: wrong frame, wrong line | Stepped too far | `r`, `y`, `c`: breakpoints and watches are kept. |
| TUI hangs or crashes | A ferros bug | `Ctrl-C` twice, `q`; if the terminal is broken, `reset`. Switch to the [batch transcript](#last-resort). Note it for an issue afterwards. |

## Backup target: dx-demo

If tokei does not build (no network, a toolchain change), use the walkthrough demo in this repository, [`tools/dx-walkthrough/demo`](../../tools/dx-walkthrough/demo/README.md). It has no dependencies, so it builds offline. Prepare it in the pre-demo checklist if the venue's network is uncertain:

```sh
git clone https://github.com/JamalLyons/ferros ~/demo/ferros
cargo build --manifest-path ~/demo/ferros/tools/dx-walkthrough/demo/Cargo.toml
cd ~/demo/ferros/tools/dx-walkthrough/demo
ferros launch target/debug/dx-demo
```

In the TUI: `:break src/main.rs:250⏎` (the `BP-VALUES` line; check with `rg -n BP-VALUES src/main.rs`), `c`, then `2` and open `inventory` (a struct), `numbers` (a `Vec`), `stock` (a `HashMap<&str, u32>`) and `maybe` (an `Option<Vec<&str>>`). Say that this is ferros' own demo program, not a real project. There is no planted bug: show the values and stepping (`n`, `s` into `describe`), then the limits.

## Last resort

If the TUI cannot run at all, show the whole story as one batch command; it prints the stop, the values and the jump from 0 to 33:

```sh
ferros launch --no-tui -c 'break src/language/mod.rs:111' -c continue -c 'print report.stats.comments' -c 'print comments' -c next -c 'print comments' -c quit target/debug/tokei -- --hidden -t Rust tests/data/rust.rs
```

If ferros cannot launch anything, play the recorded demo (T15, [#1061](https://github.com/JamalLyons/ferros/issues/1061)) and take questions.

## Rehearsal log

The presenter fills this in after each rehearsal and comments the summary on #1060.

| Date | Account | macOS | ferros | Run | What broke or needed improvising | Fixed in |
|---|---|---|---|---|---|---|
| 2026-12-17 | clean tart VM, `admin` (agent dry run) | 26.6.2 | 0.1.0-beta.1 | 5 and 10 minute, end to end | Nothing on stage. Thread count differs per machine (script updated). Over SSH the launch fails with a signing hint; run from the desktop session (checklist updated). | this PR |
| | | | | | | |
