//! `ferros clean`: remove logs, caches, and saved session state.
//!
//! Keeps `config.toml` by default unless `--include-config` is passed. Never creates log
//! files or directories.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::{fs, io};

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

    let mut items = vec![
        CleanItem {
            label: "logs",
            path: ferros_utils::log_directory(),
            prune_parent: false,
        },
        CleanItem {
            label: "debuginfo cache",
            path: platform::debuginfo_cache_directory(),
            prune_parent: true,
        },
    ];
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

    for item in items {
        if !path_exists_no_follow(&item.path) {
            continue;
        }
        let bytes = entry_size(&item.path);
        let display_path = display_with_tilde(&item.path, home);
        let size = format_bytes(bytes);

        if options.dry_run {
            let _ = writeln!(stdout, "Would remove {}: {display_path} ({size})", item.label);
            count += 1;
            total_bytes = total_bytes.saturating_add(bytes);
            continue;
        }

        match remove_path(&item.path) {
            Ok(()) => {
                if item.prune_parent
                    && let Some(parent) = item.path.parent()
                {
                    let _ = fs::remove_dir(parent);
                }
                let _ = writeln!(stdout, "Removed {}: {display_path} ({size})", item.label);
                count += 1;
                total_bytes = total_bytes.saturating_add(bytes);
            }
            Err(error) => {
                let _ = writeln!(stderr, "error: failed to remove {display_path}: {error}");
                had_error = true;
            }
        }
    }

    if count == 0 && !had_error {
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

/// Remove a file, symlink, or directory tree without following a top-level symlink.
fn remove_path(path: &Path) -> io::Result<()>
{
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

/// Total byte size of `path` (recursing into real directories, never following symlinks).
fn entry_size(path: &Path) -> u64
{
    let Ok(meta) = fs::symlink_metadata(path) else {
        return 0;
    };
    if !meta.file_type().is_dir() {
        return meta.len();
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total: u64 = 0;
    for entry in entries.flatten() {
        total = total.saturating_add(entry_size(&entry.path()));
    }
    total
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
