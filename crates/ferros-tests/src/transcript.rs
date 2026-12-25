//! Drive the real `ferros` binary against fixtures and check what it prints (macOS only).
//!
//! The `ferros` executable belongs to another package, so `CARGO_BIN_EXE_ferros` does not
//! exist here. [`ferros_bin`] builds it once per test process with
//! `$CARGO build -p ferros --message-format=json`, takes the executable path from cargo's
//! `compiler-artifact` message, and returns an ad-hoc signed copy (debugger entitlement,
//! `crates/ferros-macos/ferros.entitlements`) next to it. The copy is named after the size
//! and modification time of the executable and the entitlements file, so the first test process after a
//! build makes it and every later one (nextest runs one per test) reuses it.
//!
//! Set `FERROS_BIN` to use an already signed binary and skip cargo altogether; `just
//! test-integration` does, building and signing once before nextest starts.
//!
//! The first call can take longer than the [`harness::run`](crate::harness::run) deadline
//! on a cold build, so call [`ferros_bin`] before entering the harness.
//!
//! Every fixture launched through these helpers receives the identifying argument of a
//! [`Tag`] after `--`, so the harness kills it (and the `ferros` process, whose command line
//! carries the same argument) if the test fails or times out.
//!
//! ```ignore
//! use ferros_tests::transcript::{self, Interactive};
//! use ferros_tests::{fixture, harness};
//!
//! let _ = transcript::ferros_bin(); // build outside the deadline
//! harness::run(|t| {
//!     let tag = t.tag();
//!     let run = transcript::launch_batch(&tag, &fixture!("hello"), &[], &["continue"]);
//!     assert!(run.status.success());
//!
//!     let mut ferros = Interactive::launch(&t.tag(), &fixture!("hello"), &[]);
//!     let reply = ferros.send("status");
//!     assert!(reply.starts_with("status: stopped"));
//! });
//! ```

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::harness::{self, Tag};
use crate::{Fixture, scratch};

/// The prompt `ferros` prints before reading each command from a pipe.
pub const PROMPT: &str = "(ferros) ";

/// How long a batch run, or one interactive command, may take.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

/// How long dropping an [`Interactive`] waits for `ferros` to exit after closing its stdin.
const EXIT_TIMEOUT: Duration = Duration::from_secs(5);

/// Path of a `ferros` binary signed with the debugger entitlement.
///
/// `FERROS_BIN`, when set, is returned as is. Otherwise the binary is built on the first
/// call and a signed copy made or reused (see the [module documentation](self)); later
/// calls return the same path.
///
/// # Panics
///
/// Panics when the build, the copy or the signing fails, with cargo's or codesign's output.
pub fn ferros_bin() -> &'static Path
{
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        if let Some(path) = std::env::var_os("FERROS_BIN") {
            return PathBuf::from(path);
        }
        sign_copy(&build_binary("ferros"))
    })
}

/// Path of the unsigned `ferros-mcp` binary, which runs [`ferros_bin`] for each session.
/// `FERROS_MCP_BIN` when set, else built on the first call (Cargo replaces the file then,
/// so a test process starting it at that moment can fail).
///
/// # Panics
///
/// Panics when the build fails, with cargo's output.
pub fn ferros_mcp_bin() -> &'static Path
{
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| std::env::var_os("FERROS_MCP_BIN").map_or_else(|| build_binary("ferros-mcp"), PathBuf::from))
}

/// An empty directory for `XDG_CONFIG_HOME`, so no `ferros` a test starts reads the
/// developer's own `~/.config/ferros/config.toml`. A test that wants a config file points
/// `XDG_CONFIG_HOME` at a scratch directory of its own instead.
///
/// # Panics
///
/// Panics when the directory cannot be created.
pub fn no_config_home() -> &'static Path
{
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join("ferros-tests-no-config");
        std::fs::create_dir_all(&dir).unwrap_or_else(|err| panic!("ferros-tests: cannot create {}: {err}", dir.display()));
        dir
    })
}

/// The directory [`isolation`] gives the test on this thread, removed with the test's scratch
/// paths by the harness, or when the thread ends for a test that does not use it.
struct TestHome
{
    path: PathBuf,
    in_harness: bool,
}

impl Drop for TestHome
{
    fn drop(&mut self)
    {
        if !self.in_harness {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

thread_local! {
    static TEST_HOME: TestHome = {
        let path = scratch::create_dir("ferros-test-home");
        let in_harness = harness::register_scratch_if_active(path.clone());
        TestHome { path, in_harness }
    };
}

/// The environment that keeps a `ferros` a test starts out of the developer's home: no config
/// file ([`no_config_home`]), and the debug-info cache and the log in a directory of the
/// test's own. [`ferros_command`] sets it; a test that starts `ferros` another way does so
/// itself.
#[must_use]
pub fn isolation() -> [(&'static str, PathBuf); 3]
{
    let home = TEST_HOME.with(|home| home.path.clone());
    [
        ("XDG_CONFIG_HOME", no_config_home().to_path_buf()),
        ("XDG_CACHE_HOME", home.join("cache")),
        ("FERROS_LOG_FILE", home.join("ferros.log")),
    ]
}

/// A [`Command`] for [`ferros_bin`] with the [`isolation`] environment, so the built-in
/// defaults apply whatever the developer's config file says and nothing is written to the
/// real `~/.ferros` or `~/.cache/ferros`.
#[must_use]
pub fn ferros_command() -> Command
{
    let mut command = Command::new(ferros_bin());
    command.envs(isolation());
    command
}

/// The repository root: two levels above this crate's manifest directory.
fn repo_root() -> PathBuf
{
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| panic!("no repository root above {}", manifest.display()))
        .to_path_buf()
}

/// Build the binary `name` of the package of the same name and return its executable path.
fn build_binary(name: &str) -> PathBuf
{
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(&cargo)
        .arg("build")
        .arg(format!("--package={name}"))
        .arg(format!("--bin={name}"))
        .arg("--message-format=json")
        .current_dir(repo_root())
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("ferros-tests: cannot run {}: {err}", cargo.to_string_lossy()));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "ferros-tests: `cargo build -p {name}` failed ({}):\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    stdout
        .lines()
        .filter(|line| line.contains(r#""reason":"compiler-artifact""#))
        .filter(|line| line.contains(r#""kind":["bin"]"#) && line.contains(&format!(r#""name":"{name}""#)))
        .find_map(|line| json_string_field(line, "executable"))
        .map_or_else(
            || panic!("ferros-tests: no executable for the {name} binary in cargo's output:\n{stdout}"),
            PathBuf::from,
        )
}

/// The string value of `"field":"..."` in one line of JSON (with `\\`, `\"` and `\/` unescaped).
fn json_string_field(line: &str, field: &str) -> Option<String>
{
    let key = format!("\"{field}\":\"");
    let (_, after) = line.split_once(&key)?;
    let mut value = String::new();
    let mut chars = after.chars();
    loop {
        match chars.next()? {
            '"' => return Some(value),
            '\\' => match chars.next()? {
                'n' => value.push('\n'),
                't' => value.push('\t'),
                other => value.push(other),
            },
            other => value.push(other),
        }
    }
}

/// Prefix of the signed copies [`sign_copy`] keeps next to the `ferros` executable.
const SIGNED_PREFIX: &str = "ferros-tests-signed-";

/// How old a signed copy of an earlier build must be before [`sign_copy`] removes it, so a
/// test process that resolved it just before a rebuild can still run it.
const STALE_COPY_AGE: Duration = Duration::from_mins(10);

/// A signed copy of `exe` with the debugger entitlement, named after the size and
/// modification time of `exe` and of the entitlements file (not the inode: every cargo
/// command links `target/debug/ferros` again from the same unchanged artifact). An existing copy
/// of that name is reused; otherwise `exe` is copied and signed under a per-process name
/// and renamed into place, so concurrent test processes never run a half-written file and
/// a name, once present, is always a complete signed copy. Copies of earlier builds older
/// than [`STALE_COPY_AGE`] are removed.
fn sign_copy(exe: &Path) -> PathBuf
{
    let entitlements = repo_root().join("crates/ferros-macos/ferros.entitlements");
    let (name, staging) = stage_copy(exe, &entitlements);
    let target = exe.with_file_name(&name);
    let Some(staging) = staging else {
        // Refresh the copy's age so `remove_stale_copies` in another process keeps it.
        let _ = std::fs::File::open(&target).and_then(|file| file.set_modified(SystemTime::now()));
        return target;
    };
    let output = Command::new("codesign")
        .arg("--entitlements")
        .arg(&entitlements)
        .args(["--force", "--sign", "-"])
        .arg(&staging)
        .stdin(Stdio::null())
        .output()
        .unwrap_or_else(|err| panic!("ferros-tests: cannot run codesign: {err}"));
    if !output.status.success() {
        let _ = std::fs::remove_file(&staging);
        panic!(
            "ferros-tests: codesign of {} failed ({}):\n{}",
            staging.display(),
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
    std::fs::rename(&staging, &target)
        .unwrap_or_else(|err| panic!("ferros-tests: rename {} to {}: {err}", staging.display(), target.display()));
    remove_stale_copies(exe, &name);
    target
}

/// The signed copy's file name for `exe`, and a fresh unsigned staging copy of `exe` when
/// that signed copy does not exist yet (`None` when it does).
///
/// Another test process's `cargo build` can replace `exe` while this one reads it: the
/// uplifted file is briefly missing. A missing file is retried for a few seconds, as
/// `staging.rs` does for fixtures; any other error panics.
fn stage_copy(exe: &Path, entitlements: &Path) -> (String, Option<PathBuf>)
{
    let mut attempts = 0;
    loop {
        let result = identity_key(&[exe, entitlements]).and_then(|key| {
            let name = format!("{SIGNED_PREFIX}{key:016x}");
            if exe.with_file_name(&name).is_file() {
                return Ok((name, None));
            }
            let staging = exe.with_file_name(format!("{name}.{}.tmp", std::process::id()));
            std::fs::copy(exe, &staging)?;
            Ok((name, Some(staging)))
        });
        match result {
            Ok(staged) => return staged,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound && attempts < 50 => {
                attempts += 1;
                thread::sleep(Duration::from_millis(100));
            }
            Err(err) => panic!("ferros-tests: copy {} for signing: {err}", exe.display()),
        }
    }
}

/// A hash of the size and modification time of every path in `paths`: a rebuild or an
/// edit changes it.
fn identity_key(paths: &[&Path]) -> std::io::Result<u64>
{
    use std::hash::{Hash, Hasher};
    use std::os::unix::fs::MetadataExt;

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for path in paths {
        let meta = std::fs::metadata(path)?;
        (meta.size(), meta.mtime(), meta.mtime_nsec()).hash(&mut hasher);
    }
    Ok(hasher.finish())
}

/// Remove signed copies (and abandoned staging files) of earlier builds next to `exe`, other
/// than `keep`, once they are older than [`STALE_COPY_AGE`]. Best effort.
fn remove_stale_copies(exe: &Path, keep: &str)
{
    let Some(directory) = exe.parent() else { return };
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        // `ferros-tests-signed` is the single copy earlier versions of this module kept.
        if !(name.starts_with(SIGNED_PREFIX) || name == "ferros-tests-signed") || name == keep {
            continue;
        }
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age > STALE_COPY_AGE);
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// The `ferros launch` arguments for `fixture`: `options` (such as `--command`), then the
/// program, then `--`, the fixture's `args` and the tag.
fn launch_args(tag: &Tag, fixture: &Fixture, options: &[String], args: &[&str]) -> Vec<String>
{
    let mut command_line = vec!["launch".to_owned()];
    command_line.extend(options.iter().cloned());
    command_line.push(fixture.path().display().to_string());
    command_line.push("--".to_owned());
    command_line.extend(args.iter().map(|arg| (*arg).to_owned()));
    command_line.push(tag.as_str().to_owned());
    command_line
}

/// The bytes read so far and whether the pipe has closed.
type CaptureState = Mutex<(Vec<u8>, bool)>;

/// Output collected from one pipe by a background thread.
#[derive(Clone, Default)]
struct Captured
{
    shared: Arc<(CaptureState, Condvar)>,
}

impl Captured
{
    fn spawn(mut pipe: impl Read + Send + 'static) -> Self
    {
        let captured = Self::default();
        let sink = captured.clone();
        thread::spawn(move || {
            let mut chunk = vec![0u8; 4096];
            loop {
                let read = pipe.read(&mut chunk).unwrap_or(0);
                let (lock, ready) = &*sink.shared;
                let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
                if read == 0 {
                    state.1 = true;
                    ready.notify_all();
                    return;
                }
                state.0.extend_from_slice(&chunk[..read]);
                ready.notify_all();
            }
        });
        captured
    }

    fn text(&self) -> String
    {
        let state = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        String::from_utf8_lossy(&state.0).into_owned()
    }

    /// Wait until `needle` appears at or after byte `from`, or the pipe closes, or the
    /// timeout passes. Returns the byte offset of the match.
    fn wait_for(&self, needle: &str, from: usize, timeout: Duration) -> Option<usize>
    {
        let deadline = Instant::now() + timeout;
        let (lock, ready) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(found) = find(&state.0, needle.as_bytes(), from) {
                return Some(found);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if state.1 || remaining.is_zero() {
                return None;
            }
            state = ready.wait_timeout(state, remaining).unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn wait_closed(&self, timeout: Duration) -> bool
    {
        let deadline = Instant::now() + timeout;
        let (lock, ready) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        while !state.1 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            state = ready.wait_timeout(state, remaining).unwrap_or_else(PoisonError::into_inner).0;
        }
        true
    }
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize>
{
    haystack
        .get(from..)?
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|position| position + from)
}

/// Wait up to `timeout` for `child` to exit.
fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Option<ExitStatus>
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(Some(status)) = child.try_wait() {
            return Some(status);
        }
        if Instant::now() >= deadline {
            return None;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// What a batch run of `ferros` printed and how it exited.
#[derive(Debug)]
pub struct Transcript
{
    /// Everything on stdout: ferros's lines and the debuggee's own output.
    pub stdout: String,
    /// Everything on stderr (`error: ...` lines and the debuggee's stderr).
    pub stderr: String,
    /// Exit status of `ferros`.
    pub status: ExitStatus,
}

impl Transcript
{
    /// This transcript with the ` #<handle>` that text `locals`, `print`, `globals` and
    /// `expand_value` append to a value with children removed from each stdout line, for
    /// tests about how values are formatted rather than which handle they got.
    #[must_use]
    pub fn without_value_handles(mut self) -> Self
    {
        self.stdout = strip_value_handles(&self.stdout);
        self
    }
}

/// `text` with a trailing ` #<digits>` removed from each line (see
/// [`Transcript::without_value_handles`]).
#[must_use]
pub fn strip_value_handles(text: &str) -> String
{
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let (body, newline) = line.strip_suffix('\n').map_or((line, ""), |body| (body, "\n"));
        let stripped = body
            .rsplit_once(" #")
            .filter(|(_, handle)| !handle.is_empty() && handle.bytes().all(|byte| byte.is_ascii_digit()))
            .map_or(body, |(value, _)| value);
        out.push_str(stripped);
        out.push_str(newline);
    }
    out
}

/// Run `ferros launch --command <c>... <fixture> -- <args>... <tag>` with stdin closed and
/// wait for it to exit.
///
/// # Panics
///
/// Panics when `ferros` cannot be started or does not exit within [`COMMAND_TIMEOUT`]
/// (it is killed first, and its fixture by the tag).
#[must_use]
pub fn launch_batch(tag: &Tag, fixture: &Fixture, args: &[&str], commands: &[&str]) -> Transcript
{
    launch_batch_with(tag, fixture, &[], args, commands, None)
}

/// [`launch_batch`] with extra `launch` `options` (such as `--stdin <file>`) before the
/// `--command`s, and `stdin` written to a pipe on ferros's stdin and then closed (stdin is
/// `/dev/null` when it is `None`).
///
/// # Panics
///
/// As for [`launch_batch`], or when `stdin` cannot be written.
#[must_use]
pub fn launch_batch_with(
    tag: &Tag,
    fixture: &Fixture,
    options: &[&str],
    args: &[&str],
    commands: &[&str],
    stdin: Option<&[u8]>,
) -> Transcript
{
    let options: Vec<String> = options
        .iter()
        .map(|option| (*option).to_owned())
        .chain(
            commands
                .iter()
                .flat_map(|command| ["--command".to_owned(), (*command).to_owned()]),
        )
        .collect();
    let log_path = scratch::unique_path("ferros-transcript-log", ".log");
    tag.remove_on_cleanup(log_path.clone());
    let mut child = ferros_command()
        .env("FERROS_LOG_FILE", &log_path)
        .args(launch_args(tag, fixture, &options, args))
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|err| panic!("ferros-tests: cannot start {}: {err}", ferros_bin().display()));
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        // Small enough for the pipe buffer, so this never waits for a reader; dropping
        // `pipe` closes it.
        pipe.write_all(bytes)
            .unwrap_or_else(|err| panic!("ferros-tests: write stdin of ferros: {err}"));
    }
    let stdout = Captured::spawn(child.stdout.take().expect("piped stdout"));
    let stderr = Captured::spawn(child.stderr.take().expect("piped stderr"));
    let Some(status) = wait_with_timeout(&mut child, COMMAND_TIMEOUT) else {
        let _ = child.kill();
        let _ = child.wait();
        panic!(
            "ferros-tests: ferros did not exit within {COMMAND_TIMEOUT:?}\nstdout:\n{}\nstderr:\n{}",
            stdout.text(),
            stderr.text()
        );
    };
    // The pipes close once every writer (ferros and its debuggee) is gone.
    stdout.wait_closed(EXIT_TIMEOUT);
    stderr.wait_closed(EXIT_TIMEOUT);
    let _ = std::fs::remove_file(&log_path);
    Transcript {
        stdout: stdout.text(),
        stderr: stderr.text(),
        status,
    }
}

/// `ferros` reading commands from a pipe, one at a time.
///
/// Dropping it closes stdin (ending the session: the debuggee is killed), waits briefly
/// for `ferros` to exit and kills it if it does not.
pub struct Interactive
{
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Captured,
    stderr: Captured,
    /// Per-test log file path passed via `FERROS_LOG_FILE`, removed on drop.
    log_path: PathBuf,
    /// Byte offset in stdout just after the last prompt consumed.
    cursor: usize,
    /// First stdout line (`launched process <pid>`).
    banner: String,
}

impl std::fmt::Debug for Interactive
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        // Captured output can be large: show positions and paths, not contents.
        f.debug_struct("Interactive")
            .field("pid", &self.child.id())
            .field("log_path", &self.log_path)
            .field("cursor", &self.cursor)
            .field("banner", &self.banner)
            .finish_non_exhaustive()
    }
}

impl Interactive
{
    /// Start `ferros launch <fixture> -- <args>... <tag>` and wait for its first prompt.
    ///
    /// # Panics
    ///
    /// Panics when `ferros` cannot be started or prints no prompt within
    /// [`COMMAND_TIMEOUT`].
    #[must_use]
    pub fn launch(tag: &Tag, fixture: &Fixture, args: &[&str]) -> Self
    {
        Self::launch_with_options(tag, fixture, &[], args)
    }

    /// [`Interactive::launch`] with extra `launch` `options` before the program, such as
    /// `--stdin <file>`.
    ///
    /// # Panics
    ///
    /// As for [`Interactive::launch`].
    #[must_use]
    pub fn launch_with_options(tag: &Tag, fixture: &Fixture, options: &[&str], args: &[&str]) -> Self
    {
        let options: Vec<String> = options.iter().map(|option| (*option).to_owned()).collect();
        let log_path = scratch::unique_path("ferros-interactive-log", ".log");
        tag.remove_on_cleanup(log_path.clone());
        let mut child = ferros_command()
            .env("FERROS_LOG_FILE", &log_path)
            .args(launch_args(tag, fixture, &options, args))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|err| panic!("ferros-tests: cannot start {}: {err}", ferros_bin().display()));
        let stdin = child.stdin.take();
        let stdout = Captured::spawn(child.stdout.take().expect("piped stdout"));
        let stderr = Captured::spawn(child.stderr.take().expect("piped stderr"));
        let mut session = Self {
            child,
            stdin,
            stdout,
            stderr,
            log_path,
            cursor: 0,
            banner: String::new(),
        };
        session.banner = session.read_reply();
        session
    }

    /// Pid of the `ferros` process.
    #[must_use]
    pub fn pid(&self) -> u32
    {
        self.child.id()
    }

    /// What `ferros` printed before its first prompt (`launched process <pid>`).
    #[must_use]
    pub fn banner(&self) -> &str
    {
        &self.banner
    }

    /// Send `command` and return what it printed on stdout, up to the next prompt,
    /// without the echoed command line.
    ///
    /// # Panics
    ///
    /// As for [`Interactive::read_reply`], or when stdin is closed.
    pub fn send(&mut self, command: &str) -> String
    {
        self.write_line(command);
        self.read_reply()
    }

    /// Send `command` without waiting for its output (see [`Interactive::read_reply`]).
    ///
    /// # Panics
    ///
    /// Panics when the line cannot be written.
    pub fn write_line(&mut self, command: &str)
    {
        let stdin = self.stdin.as_mut().expect("ferros stdin is open");
        writeln!(stdin, "{command}")
            .and_then(|()| stdin.flush())
            .unwrap_or_else(|err| panic!("ferros-tests: write {command:?} to ferros: {err}"));
    }

    /// Wait for the next prompt and return the stdout text before it, without the echoed
    /// command line.
    ///
    /// # Panics
    ///
    /// Panics when no prompt arrives within [`COMMAND_TIMEOUT`] (for example because
    /// `ferros` exited), with everything printed so far.
    pub fn read_reply(&mut self) -> String
    {
        let Some(found) = self.stdout.wait_for(PROMPT, self.cursor, COMMAND_TIMEOUT) else {
            panic!(
                "ferros-tests: no prompt from ferros within {COMMAND_TIMEOUT:?}\nstdout:\n{}\nstderr:\n{}",
                self.stdout.text(),
                self.stderr.text()
            );
        };
        let text = self.stdout.text();
        let reply = text.get(self.cursor..found).unwrap_or_default().to_owned();
        let first = self.cursor == 0;
        self.cursor = found + PROMPT.len();
        if first {
            // The first prompt follows the banner; nothing was echoed.
            return reply;
        }
        reply
            .split_once('\n')
            .map_or_else(|| reply.clone(), |(_, rest)| rest.to_owned())
    }

    /// Wait up to `timeout` for `needle` to appear on stdout after the last prompt.
    #[must_use]
    pub fn wait_for_stdout(&self, needle: &str, timeout: Duration) -> bool
    {
        self.stdout.wait_for(needle, self.cursor, timeout).is_some()
    }

    /// Wait up to `timeout` for `needle` to appear anywhere on stderr.
    ///
    /// Stdout and stderr are read by separate threads, so a command's error line can be
    /// captured after the prompt that [`Interactive::send`] waited for (#1016). Wait with
    /// this before asserting on [`Interactive::stderr`].
    #[must_use]
    pub fn wait_for_stderr(&self, needle: &str, timeout: Duration) -> bool
    {
        self.stderr.wait_for(needle, 0, timeout).is_some()
    }

    /// Everything `ferros` printed on stderr so far.
    #[must_use]
    pub fn stderr(&self) -> String
    {
        self.stderr.text()
    }

    /// Close stdin (end of input), wait for `ferros` to exit and return its status and
    /// everything printed on stdout after the last prompt.
    ///
    /// # Panics
    ///
    /// Panics when `ferros` does not exit within the timeout (it is killed first).
    #[must_use = "the exit status says whether ferros succeeded"]
    pub fn finish(mut self) -> (ExitStatus, String)
    {
        drop(self.stdin.take());
        let Some(status) = wait_with_timeout(&mut self.child, COMMAND_TIMEOUT) else {
            panic!(
                "ferros-tests: ferros did not exit at the end of input\nstdout:\n{}",
                self.stdout.text()
            );
        };
        self.stdout.wait_closed(EXIT_TIMEOUT);
        let rest = self.stdout.text().get(self.cursor..).unwrap_or_default().to_owned();
        (status, rest)
    }
}

impl Drop for Interactive
{
    fn drop(&mut self)
    {
        drop(self.stdin.take());
        if wait_with_timeout(&mut self.child, EXIT_TIMEOUT).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = std::fs::remove_file(&self.log_path);
    }
}

/// `ferros` speaking a line protocol on its stdin and stdout: interactive JSON-lines
/// (`launch --json` without a script) or JSON-RPC (`ferros rpc launch`).
///
/// Lines are read in order with [`JsonSession::next_line`]. It holds its [`Tag`], so the
/// processes stay alive as long as it does. Dropping it closes stdin (the session ends and
/// the debuggee is killed), waits briefly and kills `ferros` if it is still running; the
/// tag then kills anything left.
pub struct JsonSession
{
    child: Child,
    // Dropped after `child` is reaped (fields drop in declaration order after `Drop::drop`).
    tag: Tag,
    stdin: Option<ChildStdin>,
    stdout: Captured,
    stderr: Captured,
    /// Per-test log file path passed via `FERROS_LOG_FILE`, removed on drop.
    log_path: PathBuf,
    /// Byte offset in stdout of the first line not returned yet.
    cursor: usize,
}

impl std::fmt::Debug for JsonSession
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        // Captured output can be large: show positions and paths, not contents.
        f.debug_struct("JsonSession")
            .field("pid", &self.child.id())
            .field("tag", &self.tag)
            .field("log_path", &self.log_path)
            .field("cursor", &self.cursor)
            .finish_non_exhaustive()
    }
}

impl JsonSession
{
    /// Start `ferros <leading>... <fixture> -- <args>... <tag>`, where `leading` is the
    /// subcommand and its options (`["rpc", "launch"]` or `["launch", "--json"]`).
    ///
    /// # Panics
    ///
    /// Panics when `ferros` cannot be started.
    #[must_use]
    pub fn launch(tag: Tag, fixture: &Fixture, leading: &[&str], args: &[&str]) -> Self
    {
        let (path, own_tag) = (fixture.path().display().to_string(), tag.as_str().to_owned());
        let program = [&[path.as_str(), "--"], args].concat();
        Self::spawn(tag, &[leading, &program, &[&own_tag]].concat())
    }

    /// Start `ferros <leading>... <pid>`, attaching to a running process, where `leading`
    /// is the subcommand and its options (`["rpc", "attach"]`, say). `tag` is held as for
    /// [`launch`](Self::launch); the attached process is the caller's to clean up.
    ///
    /// # Panics
    ///
    /// Panics when `ferros` cannot be started.
    #[must_use]
    pub fn attach(tag: Tag, leading: &[&str], pid: u32) -> Self
    {
        Self::spawn(tag, &[leading, &[&pid.to_string()]].concat())
    }

    fn spawn(tag: Tag, command_line: &[&str]) -> Self
    {
        let log_path = scratch::unique_path("ferros-json-log", ".log");
        tag.remove_on_cleanup(log_path.clone());
        let mut child = ferros_command()
            .env("FERROS_LOG_FILE", &log_path)
            .args(command_line)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|err| panic!("ferros-tests: cannot start {}: {err}", ferros_bin().display()));
        let stdin = child.stdin.take();
        let stdout = Captured::spawn(child.stdout.take().expect("piped stdout"));
        let stderr = Captured::spawn(child.stderr.take().expect("piped stderr"));
        Self {
            child,
            tag,
            stdin,
            stdout,
            stderr,
            log_path,
            cursor: 0,
        }
    }

    /// The pid of `ferros`.
    #[must_use]
    pub fn pid(&self) -> u32
    {
        self.child.id()
    }

    /// Write `line` and a newline to ferros's stdin.
    ///
    /// # Panics
    ///
    /// Panics when stdin is closed or the write fails.
    pub fn send(&mut self, line: &str)
    {
        let stdin = self.stdin.as_mut().expect("ferros stdin is open");
        writeln!(stdin, "{line}")
            .and_then(|()| stdin.flush())
            .unwrap_or_else(|err| panic!("ferros-tests: write {line:?} to ferros: {err}"));
    }

    /// The next stdout line (without its newline), waiting up to [`COMMAND_TIMEOUT`].
    ///
    /// # Panics
    ///
    /// Panics when no whole line arrives in time, with everything printed so far.
    pub fn next_line(&mut self) -> String
    {
        let Some(end) = self.stdout.wait_for("\n", self.cursor, COMMAND_TIMEOUT) else {
            panic!(
                "ferros-tests: no line from ferros within {COMMAND_TIMEOUT:?}\nstdout:\n{}\nstderr:\n{}",
                self.stdout.text(),
                self.stderr.text()
            );
        };
        let text = self.stdout.text();
        let line = text.get(self.cursor..end).unwrap_or_default().to_owned();
        self.cursor = end + 1;
        line
    }

    /// Everything `ferros` printed on stdout so far.
    #[must_use]
    pub fn stdout(&self) -> String
    {
        self.stdout.text()
    }

    /// Everything `ferros` printed on stderr so far.
    #[must_use]
    pub fn stderr(&self) -> String
    {
        self.stderr.text()
    }

    /// Wait for `ferros` to exit (stdin stays as it is) and return its status and the
    /// stdout lines not read yet.
    ///
    /// # Panics
    ///
    /// Panics when `ferros` does not exit within [`COMMAND_TIMEOUT`].
    #[must_use = "the exit status says whether ferros succeeded"]
    pub fn wait_exit(mut self) -> (ExitStatus, Vec<String>)
    {
        let Some(status) = wait_with_timeout(&mut self.child, COMMAND_TIMEOUT) else {
            panic!(
                "ferros-tests: ferros did not exit\nstdout:\n{}\nstderr:\n{}",
                self.stdout.text(),
                self.stderr.text()
            );
        };
        self.stdout.wait_closed(EXIT_TIMEOUT);
        let rest = self.stdout.text().get(self.cursor..).unwrap_or_default().to_owned();
        (status, rest.lines().map(str::to_owned).collect())
    }

    /// Close stdin (the end of input) and [`wait_exit`](Self::wait_exit).
    ///
    /// # Panics
    ///
    /// As for [`wait_exit`](Self::wait_exit).
    #[must_use = "the exit status says whether ferros succeeded"]
    pub fn finish(mut self) -> (ExitStatus, Vec<String>)
    {
        drop(self.stdin.take());
        self.wait_exit()
    }
}

impl Drop for JsonSession
{
    fn drop(&mut self)
    {
        drop(self.stdin.take());
        if wait_with_timeout(&mut self.child, EXIT_TIMEOUT).is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        let _ = std::fs::remove_file(&self.log_path);
    }
}

/// Replace the parts of a transcript that change from run to run: hex numbers become
/// `0x<hex>`, and the number after `process`, `pid` or `thread` becomes `<pid>` or `<tid>`.
#[must_use]
pub fn normalize(text: &str) -> String
{
    crate::golden::normalize_ids_and_hex(text)
}

/// Normalize a JSON-lines transcript for golden comparison: replace the repository root
/// path with `<repo>`, hex numbers with `0x<hex>`, and `"pid":<n>` / `"thread_id":<n>`
/// with `<pid>` / `<tid>`.
#[must_use]
pub fn normalize_json(text: &str) -> String
{
    crate::golden::normalize_json(text)
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn strip_value_handles_removes_only_a_trailing_handle()
    {
        let text = "v: Vec<i32> = [1, 2] (len: 2) #3\nn: i32 = 7\n#0 0x0000000000001000 in main\ns: &str = \"a #b\" #12";
        assert_eq!(
            strip_value_handles(text),
            "v: Vec<i32> = [1, 2] (len: 2)\nn: i32 = 7\n#0 0x0000000000001000 in main\ns: &str = \"a #b\""
        );
    }

    #[test]
    fn normalize_replaces_addresses_pids_and_threads()
    {
        let text = "launched process 4242\nstopped: breakpoint 1 at 0x1000abc (thread 8963)\nstatus: stopped (pid 77, \
                    thread 5)\npc   0x00000001000004f0\n* 0 thread 99\n";
        assert_eq!(
            normalize(text),
            "launched process <pid>\nstopped: breakpoint 1 at 0x<hex> (thread <tid>)\nstatus: stopped (pid <pid>, thread \
             <tid>)\npc   0x<hex>\n* 0 thread <tid>\n"
        );
    }

    #[test]
    fn normalize_keeps_other_numbers()
    {
        assert_eq!(normalize("process exited with status 0"), "process exited with status 0");
        assert_eq!(normalize("subprocess 12 0x"), "subprocess 12 0x");
    }

    #[test]
    fn normalize_json_replaces_ids_addresses_and_repo()
    {
        let root = repo_root();
        let line = format!(
            r#"{{"pid":4242,"thread_id":8963,"pc":"0x100003e20","file":"{}/crates/ferros-tests/fixtures/hello.rs"}}"#,
            root.display()
        );
        assert_eq!(
            normalize_json(&line),
            r#"{"pid":<pid>,"thread_id":<tid>,"pc":"0x<hex>","file":"<repo>/crates/ferros-tests/fixtures/hello.rs"}"#
        );
    }

    #[test]
    fn json_field_is_unescaped()
    {
        let line = r#"{"reason":"compiler-artifact","executable":"/a\\b/\"c\"/ferros","fresh":true}"#;
        assert_eq!(json_string_field(line, "executable").as_deref(), Some(r#"/a\b/"c"/ferros"#));
        assert_eq!(json_string_field(r#"{"executable":null}"#, "executable"), None);
    }
}
