//! `ferros clean`: remove logs, caches, and saved session state.
//!
//! Keeps `config.toml` by default unless `--include-config` is passed. Never creates log
//! files or directories. Keeps what a session that still runs needs: its log, and the
//! `.build-*` directory of its `dsymutil` ([`claim_unused`]).

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{fs, io};

use ferros_utils::session_files::{Claim, claim_unused};

use crate::{config, platform};

/// One filesystem path `ferros clean` knows how to remove.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CleanItem
{
    label: &'static str,
    path: PathBuf,
    /// Optional parent directory to remove with `fs::remove_dir` if it becomes empty.
    prune_parent: bool,
}

/// Options for [`run`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Options
{
    /// Print what would be removed without deleting anything.
    pub dry_run: bool,
    /// Also remove the user's `config.toml` (kept by default).
    pub include_config: bool,
}

/// Run `ferros clean`, printing each removed (or would-be removed) entry to stdout.
pub fn run(options: Options) -> ExitCode
{
    let home = config::home_from_env();
    let loaded = config::load_from_env();
    let config_path = loaded.path;
    let recent_path = config_path
        .as_deref()
        .and_then(Path::parent)
        .map(|dir| dir.join("recent.json"));
    let history_path = config::history(std::env::var_os("FERROS_HISTORY"), home.as_deref(), &loaded.config.repl);

    let mut items = log_items(&ferros_utils::log_directory(), home.is_some());
    items.push(CleanItem {
        label: "debuginfo cache",
        path: platform::debuginfo_cache_directory(),
        prune_parent: true,
    });
    if let Some(resign_dir) = platform::resign_cache_directory() {
        items.push(CleanItem {
            label: "resign cache",
            path: resign_dir,
            prune_parent: false,
        });
    }
    if let Some(recent) = recent_path {
        items.push(CleanItem {
            label: "recent launches",
            path: recent,
            prune_parent: true,
        });
    }
    if let Some(history) = history_path {
        items.push(CleanItem {
            label: "command history",
            path: history,
            prune_parent: false,
        });
    }

    let kept_config = if options.include_config {
        if let Some(path) = config_path {
            items.push(CleanItem {
                label: "config",
                path,
                prune_parent: true,
            });
        }
        None
    } else {
        config_path.filter(|path| path_exists_no_follow(path))
    };

    let mut stdout = io::stdout().lock();
    let mut stderr = io::stderr().lock();
    execute(
        &items,
        kept_config.as_deref(),
        home.as_deref(),
        options,
        &mut stdout,
        &mut stderr,
    )
}

/// The logs in `directory`: the directory itself when it belongs to ferros (`own`), else (no
/// `HOME`, so it is the OS temporary directory) each file in it that ferros named.
fn log_items(directory: &Path, own: bool) -> Vec<CleanItem>
{
    let item = |label, path| CleanItem {
        label,
        path,
        prune_parent: false,
    };
    if own {
        return vec![item("logs", directory.to_path_buf())];
    }
    let mut files: Vec<PathBuf> = fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_str().is_some_and(ferros_utils::is_dated_log_name))
        .map(|entry| entry.path())
        .collect();
    files.sort();
    files.into_iter().map(|path| item("log", path)).collect()
}

fn execute(
    items: &[CleanItem],
    kept_config: Option<&Path>,
    home: Option<&Path>,
    options: Options,
    stdout: &mut dyn io::Write,
    stderr: &mut dyn io::Write,
) -> ExitCode
{
    let mut count: usize = 0;
    let mut total_bytes: u64 = 0;
    let mut had_error = false;
    let mut kept_in_use = false;

    for item in items {
        if !path_exists_no_follow(&item.path) {
            continue;
        }
        let display_path = display_with_tilde(&item.path, home);
        let mut sweep = Sweep {
            dry_run: options.dry_run,
            ..Sweep::default()
        };
        sweep.remove(&item.path);
        for (path, error) in &sweep.failed {
            had_error = true;
            let path = display_with_tilde(path, home);
            let _ = writeln!(stderr, "error: failed to remove {path}: {error}");
        }
        if sweep.removed > 0 {
            if item.prune_parent
                && !options.dry_run
                && let Some(parent) = item.path.parent()
            {
                let _ = fs::remove_dir(parent);
            }
            let verb = if options.dry_run { "Would remove" } else { "Removed" };
            let action = format!("{verb} {}", item.label);
            let size = format_bytes(sweep.bytes);
            let _ = writeln!(stdout, "{action}: {display_path} ({size})");
            count += 1;
            total_bytes = total_bytes.saturating_add(sweep.bytes);
        }
        for path in &sweep.kept {
            kept_in_use = true;
            let path = display_with_tilde(path, home);
            let _ = writeln!(stdout, "Kept {path}: a running session uses it");
        }
    }

    if count == 0 && !had_error && !kept_in_use {
        let _ = writeln!(stdout, "Nothing to clean.");
    } else if count > 0 {
        let noun = if count == 1 { "item" } else { "items" };
        let size = format_bytes(total_bytes);
        if options.dry_run {
            let _ = writeln!(stdout, "Would free {size} ({count} {noun}).");
        } else {
            let _ = writeln!(stdout, "Cleaned {size} ({count} {noun}).");
        }
    }

    if let Some(config_path) = kept_config {
        let display_path = display_with_tilde(config_path, home);
        let _ = writeln!(stdout, "Kept config: {display_path} (pass --include-config to remove it)");
    }

    if had_error { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}

/// Whether `path` exists as a file, directory, or symlink (even a dangling symlink).
fn path_exists_no_follow(path: &Path) -> bool
{
    fs::symlink_metadata(path).is_ok()
}

/// Removal of one [`CleanItem`]: what went (or would go) and what a running session needs.
#[derive(Debug, Default)]
struct Sweep
{
    dry_run: bool,
    /// Files, symlinks and directories removed.
    removed: usize,
    bytes: u64,
    kept: Vec<PathBuf>,
    /// What could not be removed, or not checked for a running session, and why.
    failed: Vec<(PathBuf, io::Error)>,
}

impl Sweep
{
    /// Remove a file, symlink, or directory tree without following symlinks. A file or
    /// directory a running session holds stays, as do the directories above it. So does one
    /// that cannot be removed or checked; the rest still goes.
    fn remove(&mut self, path: &Path)
    {
        match self.remove_unless_kept(path) {
            Ok(()) => {}
            // Another process removed it first, such as a session that just ended.
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => self.failed.push((path.to_path_buf(), error)),
        }
    }

    fn remove_unless_kept(&mut self, path: &Path) -> io::Result<()>
    {
        let meta = fs::symlink_metadata(path)?;
        // Held until `path` is gone, so no session can start to use it meanwhile. Removing a
        // symlink takes nothing from a session.
        let claim = if meta.is_symlink() {
            Claim::Unused(None)
        } else {
            claim_unused(path)?
        };
        let Claim::Unused(_claim) = claim else {
            self.kept.push(path.to_path_buf());
            return Ok(());
        };
        if meta.is_dir() {
            let stayed_before = self.kept.len() + self.failed.len();
            for entry in fs::read_dir(path)? {
                self.remove(&entry?.path());
            }
            if self.kept.len() + self.failed.len() > stayed_before {
                return Ok(());
            }
            if !self.dry_run {
                match fs::remove_dir(path) {
                    // A session that just started put a file here: the directory is its own.
                    Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => return Ok(()),
                    result => result?,
                }
            }
        } else {
            if !self.dry_run {
                fs::remove_file(path)?;
            }
            self.bytes = self.bytes.saturating_add(meta.len());
        }
        self.removed += 1;
        Ok(())
    }
}

fn display_with_tilde(path: &Path, home: Option<&Path>) -> String
{
    if let Some(home) = home
        && let Ok(relative) = path.strip_prefix(home)
    {
        if relative.as_os_str().is_empty() {
            return "~".to_owned();
        }
        return format!("~/{}", relative.display());
    }
    path.display().to_string()
}

fn format_bytes(bytes: u64) -> String
{
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * KIB;
    const GIB: u64 = 1024 * MIB;

    if bytes >= GIB {
        format_unit(bytes, GIB, "GiB")
    } else if bytes >= MIB {
        format_unit(bytes, MIB, "MiB")
    } else if bytes >= KIB {
        format_unit(bytes, KIB, "KiB")
    } else {
        format!("{bytes} B")
    }
}

fn format_unit(bytes: u64, unit: u64, suffix: &str) -> String
{
    let whole = bytes / unit;
    let tenths = ((bytes % unit) * 10) / unit;
    format!("{whole}.{tenths} {suffix}")
}

#[cfg(test)]
mod tests
{
    use super::*;

    struct RemoveOnDrop(PathBuf);

    impl Drop for RemoveOnDrop
    {
        fn drop(&mut self)
        {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(name: &str) -> (PathBuf, RemoveOnDrop)
    {
        let dir = std::env::temp_dir().join(format!("ferros-clean-unit-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        (dir.clone(), RemoveOnDrop(dir))
    }

    #[test]
    fn dry_run_reports_items_without_deleting_them()
    {
        let (home, _cleanup) = scratch("dry-run");
        let logs = home.join(".ferros");
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("session.log"), "hello world").unwrap();
        let config_path = home.join(".config/ferros/config.toml");
        fs::create_dir_all(config_path.parent().unwrap()).unwrap();
        fs::write(&config_path, "default_ui = \"tui\"\n").unwrap();

        let items = vec![CleanItem {
            label: "logs",
            path: logs.clone(),
            prune_parent: false,
        }];
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            &items,
            Some(&config_path),
            Some(&home),
            Options {
                dry_run: true,
                include_config: false,
            },
            &mut out,
            &mut err,
        );

        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(String::from_utf8_lossy(&err), "");
        assert!(logs.exists(), "dry-run must not delete logs");
        assert!(config_path.exists(), "dry-run must not delete config");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Would remove logs: ~/.ferros (11 B)"), "{text}");
        assert!(text.contains("Would free 11 B (1 item)."), "{text}");
        assert!(text.contains("Kept config: ~/.config/ferros/config.toml"), "{text}");
    }

    #[test]
    fn clean_removes_items_prunes_empty_parent_and_keeps_config()
    {
        let (home, _cleanup) = scratch("keep-config");
        let cache = home.join(".cache/ferros/debuginfo");
        fs::create_dir_all(&cache).unwrap();
        fs::write(cache.join("abc.dwarf"), vec![0u8; 2048]).unwrap();
        let config_dir = home.join(".config/ferros");
        fs::create_dir_all(&config_dir).unwrap();
        let recent = config_dir.join("recent.json");
        let config_file = config_dir.join("config.toml");
        fs::write(&recent, "[]").unwrap();
        fs::write(&config_file, "default_ui = \"repl\"\n").unwrap();

        let items = vec![
            CleanItem {
                label: "debuginfo cache",
                path: cache.clone(),
                prune_parent: true,
            },
            CleanItem {
                label: "recent launches",
                path: recent.clone(),
                prune_parent: true,
            },
        ];
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            &items,
            Some(&config_file),
            Some(&home),
            Options::default(),
            &mut out,
            &mut err,
        );

        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(String::from_utf8_lossy(&err), "");
        assert!(!cache.exists());
        assert!(!home.join(".cache/ferros").exists(), "empty parent should be pruned");
        assert!(!recent.exists());
        assert!(config_file.exists(), "config.toml must be kept by default");
        let text = String::from_utf8(out).unwrap();
        assert!(
            text.contains("Removed debuginfo cache: ~/.cache/ferros/debuginfo (2.0 KiB)"),
            "{text}"
        );
        assert!(
            text.contains("Removed recent launches: ~/.config/ferros/recent.json (2 B)"),
            "{text}"
        );
        assert!(text.contains("Kept config: ~/.config/ferros/config.toml"), "{text}");
    }

    /// Everything a running session holds stays, with the directories above it, and is named.
    #[test]
    fn what_a_running_session_holds_is_kept()
    {
        use ferros_utils::session_files::hold;

        let (home, _cleanup) = scratch("held");
        let logs = home.join(".ferros");
        let cache = home.join(".cache/ferros/debuginfo");
        let build = cache.join(".build-1-0");
        fs::create_dir_all(logs.join("mine")).unwrap();
        fs::create_dir_all(&build).unwrap();
        let live_log = logs.join("mine/live.log");
        for file in [&live_log, &logs.join("old.log"), &cache.join("old.dwarf"), &build.join("out")] {
            fs::write(file, "1234").unwrap();
        }
        let held: Vec<_> = [&live_log, &build]
            .map(|path| hold(path, || fs::File::open(path)).unwrap().unwrap())
            .into();

        let items = [("logs", &logs), ("debuginfo cache", &cache)].map(|(label, path)| CleanItem {
            label,
            path: path.clone(),
            prune_parent: true,
        });
        let clean = |dry_run| {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let options = Options {
                dry_run,
                include_config: false,
            };
            let code = execute(&items, None, Some(&home), options, &mut out, &mut err);
            assert_eq!((code, err.as_slice()), (ExitCode::SUCCESS, &[][..]));
            String::from_utf8(out).unwrap()
        };
        let kept = "Kept ~/.ferros/mine/live.log: a running session uses it\n";
        let text = clean(true);
        assert!(text.contains("Would remove logs: ~/.ferros (4 B)\n"), "{text}");
        assert!(text.contains(kept), "{text}");
        assert!(logs.join("old.log").exists());

        let text = clean(false);
        assert!(text.contains("Removed logs: ~/.ferros (4 B)\n"), "{text}");
        assert!(text.contains(kept), "{text}");
        assert!(text.contains("Kept ~/.cache/ferros/debuginfo/.build-1-0: "), "{text}");
        assert!(live_log.exists() && build.join("out").exists());
        assert!(!logs.join("old.log").exists() && !cache.join("old.dwarf").exists());

        // Nothing but the kept files is left: no "Removed", and not "Nothing to clean."
        let text = clean(false);
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(text.lines().all(|line| line.starts_with("Kept ")), "{text}");

        drop(held);
        clean(false);
        assert!(!logs.exists() && !cache.exists());
    }

    /// A file that cannot be checked is reported and stays; the rest still goes, a symlink that
    /// leads nowhere included.
    #[cfg(unix)]
    #[test]
    fn one_unreadable_file_does_not_stop_the_rest()
    {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let (home, _cleanup) = scratch("unreadable");
        let logs = home.join(".ferros");
        fs::create_dir_all(&logs).unwrap();
        for name in ["a.log", "b.log", "c.log"] {
            fs::write(logs.join(name), "1234").unwrap();
        }
        symlink("loop", logs.join("loop")).unwrap();
        fs::set_permissions(logs.join("b.log"), fs::Permissions::from_mode(0o200)).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = execute(
            &log_items(&logs, true),
            None,
            Some(&home),
            Options::default(),
            &mut out,
            &mut err,
        );
        assert_eq!(code, ExitCode::FAILURE);
        let err = String::from_utf8(err).unwrap();
        assert!(err.starts_with("error: failed to remove ~/.ferros/b.log: "), "{err}");
        assert_eq!(err.lines().count(), 1, "{err}");
        let left: Vec<_> = fs::read_dir(&logs).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["b.log"]);
    }

    /// Without `HOME` the logs are in the OS temporary directory, which ferros does not own.
    #[test]
    fn only_ferros_logs_leave_a_directory_that_is_not_its_own()
    {
        let (dir, _cleanup) = scratch("not-own");
        let log = dir.join("2026-01-02-ferros-123.log");
        for name in ["2026-01-02-ferros-123.log", "notes.log", "2026-01-02-other-1.log"] {
            fs::write(dir.join(name), "").unwrap();
        }
        let paths: Vec<_> = log_items(&dir, false).into_iter().map(|item| item.path).collect();
        assert_eq!(paths, [log]);
        assert_eq!(log_items(&dir, true)[0].path, dir);
    }

    #[test]
    fn clean_with_include_config_removes_config_and_prunes_dir()
    {
        let (home, _cleanup) = scratch("include-config");
        let config_dir = home.join(".config/ferros");
        fs::create_dir_all(&config_dir).unwrap();
        let config_file = config_dir.join("config.toml");
        fs::write(&config_file, "default_ui = \"repl\"\n").unwrap();

        let items = vec![CleanItem {
            label: "config",
            path: config_file.clone(),
            prune_parent: true,
        }];
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(
            &items,
            None,
            Some(&home),
            Options {
                dry_run: false,
                include_config: true,
            },
            &mut out,
            &mut err,
        );

        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(String::from_utf8_lossy(&err), "");
        assert!(!config_file.exists());
        assert!(!config_dir.exists(), "empty ~/.config/ferros should be pruned");
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Removed config: ~/.config/ferros/config.toml"), "{text}");
        assert!(!text.contains("Kept config"), "{text}");
    }

    #[test]
    fn clean_reports_nothing_when_no_targets_exist()
    {
        let (home, _cleanup) = scratch("empty");
        let items = vec![CleanItem {
            label: "logs",
            path: home.join(".ferros"),
            prune_parent: false,
        }];
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = execute(&items, None, Some(&home), Options::default(), &mut out, &mut err);

        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(String::from_utf8_lossy(&err), "");
        assert_eq!(String::from_utf8(out).unwrap().trim(), "Nothing to clean.");
    }

    #[test]
    fn format_bytes_scales_cleanly()
    {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
        assert_eq!(format_bytes(1024 * 1024 * 1024), "1.0 GiB");
    }
}
