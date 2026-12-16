//! End-to-end CLI tests for `ferros clean`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
    let dir = std::env::temp_dir().join(format!("ferros-clean-cli-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    (dir.clone(), RemoveOnDrop(dir))
}

fn run_clean(args: &[&str], home: &Path, xdg_config: &Path, xdg_cache: &Path, resign_dir: &Path) -> Output
{
    Command::new(env!("CARGO_BIN_EXE_ferros"))
        .arg("clean")
        .args(args)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", xdg_config)
        .env("XDG_CACHE_HOME", xdg_cache)
        .env("FERROS_RESIGN_DIR", resign_dir)
        .env_remove("FERROS_HISTORY")
        .env_remove("RUST_LOG")
        .env_remove("FERROS_LOG_FILE")
        .env_remove("FERROS_LOG_FORMAT")
        .output()
        .expect("run ferros clean")
}

#[test]
fn clean_dry_run_default_and_include_config()
{
    let (root, _cleanup) = scratch("e2e");
    let home = root.join("home");
    let xdg_config = root.join("xdg_config");
    let xdg_cache = root.join("xdg_cache");
    let resign_dir = root.join("resign");

    let logs = home.join(".ferros");
    let history = home.join(".ferros_history");
    let debuginfo = xdg_cache.join("ferros/debuginfo");
    let config_dir = xdg_config.join("ferros");
    let config_file = config_dir.join("config.toml");
    let recent_file = config_dir.join("recent.json");

    fs::create_dir_all(&logs).unwrap();
    fs::write(logs.join("2026-01-01-ferros-1.log"), "log data").unwrap();
    fs::write(&history, "bt\nquit\n").unwrap();
    fs::create_dir_all(&debuginfo).unwrap();
    fs::write(debuginfo.join("entry.dwarf"), "dwarf").unwrap();
    fs::create_dir_all(&resign_dir).unwrap();
    fs::write(resign_dir.join("copy"), "bin").unwrap();
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(&config_file, "default_ui = \"tui\"\n").unwrap();
    fs::write(&recent_file, "[]").unwrap();

    // 1. --dry-run touches nothing.
    let dry = run_clean(&["--dry-run"], &home, &xdg_config, &xdg_cache, &resign_dir);
    assert!(
        dry.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&dry.stderr)
    );
    let dry_out = String::from_utf8_lossy(&dry.stdout);
    assert!(dry_out.contains("Would remove logs:"), "{dry_out}");
    assert!(dry_out.contains("Would remove debuginfo cache:"), "{dry_out}");
    assert!(dry_out.contains("Would remove recent launches:"), "{dry_out}");
    assert!(dry_out.contains("Would remove command history:"), "{dry_out}");
    assert!(dry_out.contains("Kept config:"), "{dry_out}");
    assert!(logs.exists());
    assert!(config_file.exists());

    // 2. Default clean removes logs, caches, recent, history; keeps config.toml.
    let cleaned = run_clean(&[], &home, &xdg_config, &xdg_cache, &resign_dir);
    assert!(
        cleaned.status.success(),
        "clean failed: {}",
        String::from_utf8_lossy(&cleaned.stderr)
    );
    let cleaned_out = String::from_utf8_lossy(&cleaned.stdout);
    assert!(cleaned_out.contains("Removed logs:"), "{cleaned_out}");
    assert!(cleaned_out.contains("Kept config:"), "{cleaned_out}");
    assert!(!logs.exists(), "logs should be removed and not recreated");
    assert!(!history.exists());
    assert!(!debuginfo.exists());
    assert!(!recent_file.exists());
    if std::env::consts::OS == "macos" {
        assert!(!resign_dir.exists());
    }
    assert!(config_file.exists(), "config.toml must be preserved by default");

    // 3. --include-config removes config.toml and prunes empty config dir.
    let purged = run_clean(&["--include-config"], &home, &xdg_config, &xdg_cache, &resign_dir);
    assert!(
        purged.status.success(),
        "clean --include-config failed: {}",
        String::from_utf8_lossy(&purged.stderr)
    );
    assert!(!config_file.exists());
    assert!(!config_dir.exists());
    assert!(!logs.exists(), "clean must never create ~/.ferros");
}
