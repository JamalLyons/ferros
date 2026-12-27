//! Unit tests for [`super`], and subprocess tests that install a global subscriber.

use std::sync::PoisonError;

use super::*;
use crate::session_files::CHILD_STARTS;

#[test]
fn civil_date_matches_known_dates()
{
    assert_eq!(civil_date(0), (1970, 1, 1));
    assert_eq!(civil_date(59), (1970, 3, 1));
    assert_eq!(civil_date(11_016), (2000, 2, 29));
    assert_eq!(civil_date(11_017), (2000, 3, 1));
    assert_eq!(civil_date(19_782), (2024, 2, 29));
    assert_eq!(civil_date(20_453), (2025, 12, 31));
    assert_eq!(civil_date(20_454), (2026, 1, 1));
}

#[test]
fn dated_file_name_has_an_iso_date_prefix()
{
    let name = dated_file_name("ferros");
    let (date, rest) = name.split_at(10);
    assert_eq!(rest, format!("-ferros-{}.log", std::process::id()));
    let bytes = date.as_bytes();
    assert_eq!((bytes[4], bytes[7]), (b'-', b'-'));
    assert!(date.chars().filter(|c| *c != '-').all(|c| c.is_ascii_digit()));
}

/// `ferros clean` can remove the log directory between its creation and the log's.
#[test]
fn a_log_is_held_although_its_directory_was_removed()
{
    let root = env::temp_dir().join(format!("ferros-logging-hold-{}", std::process::id()));
    let _ = files::remove_dir_all(&root);
    let held = hold_log(&root.join("logs/session.log"));
    let _ = files::remove_dir_all(&root);
    assert!(held.is_some());
}

#[test]
fn a_dated_log_name_is_recognized()
{
    for stem in ["ferros", "ferros-tui"] {
        assert!(is_dated_log_name(&dated_file_name(stem)), "{stem}");
        assert!(is_dated_log_name(&dated_file_name_with_sequence(stem, 1)), "{stem}-1");
        assert!(is_dated_log_name(&dated_file_name_with_sequence(stem, 42)), "{stem}-42");
    }
    for other in [
        "ferros.log",
        "2026-01-02-ferros.log",
        "2026-01-02-other-1.log",
        "2026-1-02-ferros-1.log",
        "2026-01-02-ferros-1-2-3.log",
        "2026-01-02-ferros-1-abc.log",
    ] {
        assert!(!is_dated_log_name(other), "{other}");
    }
}

#[test]
fn prune_logs_removes_oldest_unused_files_past_count_and_byte_limits()
{
    let root = env::temp_dir().join(format!("ferros-logging-prune-{}", std::process::id()));
    let _ = files::remove_dir_all(&root);
    files::create_dir_all(&root).unwrap();

    let base = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let write_at = |name: &str, size: usize, offset_secs: u64| {
        let path = root.join(name);
        let mut file = File::create(&path).unwrap();
        file.write_all(&vec![b'x'; size]).unwrap();
        file.set_modified(base + std::time::Duration::from_secs(offset_secs)).unwrap();
        path
    };

    let oldest = write_at("2026-01-01-ferros-100.log", 100, 10);
    let held_old = write_at("2026-01-01-ferros-101.log", 100, 20);
    let middle = write_at("2026-01-01-ferros-102.log", 100, 30);
    let newest = write_at("2026-01-01-ferros-103.log", 100, 40);
    let foreign = write_at("notes.txt", 1000, 1);

    // Hold `held_old` as if a live session is writing to it.
    let _guard = hold(&held_old, || File::open(&held_old)).unwrap().unwrap();

    // Limit to 2 files: `oldest` and `middle` should go, while `held_old`, `newest`, and `foreign` stay.
    prune_logs(&root, 2, u64::MAX);
    assert!(!oldest.exists(), "oldest unused log should be removed");
    assert!(held_old.exists(), "held log must never be removed");
    assert!(!middle.exists(), "second oldest unused log should be removed");
    assert!(newest.exists(), "newest log should be kept");
    assert!(foreign.exists(), "non-ferros file must never be removed");

    // Byte limit: 50 bytes removes `newest` (100 bytes), but still keeps `held_old`.
    prune_logs(&root, 10, 50);
    assert!(held_old.exists(), "held log must never be removed even past byte limit");
    assert!(!newest.exists(), "unused log past byte limit should be removed");

    let _ = files::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn prune_logs_ignores_removal_errors()
{
    use std::os::unix::fs::PermissionsExt as _;

    let root = env::temp_dir().join(format!("ferros-logging-prune-err-{}", std::process::id()));
    let _ = files::remove_dir_all(&root);
    files::create_dir_all(&root).unwrap();

    let a = root.join("2026-01-01-ferros-1.log");
    let b = root.join("2026-01-01-ferros-2.log");
    files::write(&a, "old").unwrap();
    files::write(&b, "new").unwrap();
    // Make the directory read-only so unlinking fails with EACCES.
    files::set_permissions(&root, files::Permissions::from_mode(0o555)).unwrap();

    // Must not panic or fail.
    prune_logs(&root, 0, 0);

    files::set_permissions(&root, files::Permissions::from_mode(0o755)).unwrap();
    assert!(a.exists() && b.exists());
    let _ = files::remove_dir_all(&root);
}

#[test]
fn reused_pid_on_the_same_day_does_not_append_to_the_old_log()
{
    let root = env::temp_dir().join(format!("ferros-logging-pid-reuse-{}", std::process::id()));
    let _ = files::remove_dir_all(&root);
    files::create_dir_all(&root).unwrap();

    let (first_path, mut first_log) = open_dated_log(&root, "ferros", DEFAULT_MAX_LOG_FILE_BYTES).unwrap();
    first_log.write_all(b"first session\n").unwrap();
    drop(first_log);

    let (second_path, mut second_log) = open_dated_log(&root, "ferros", DEFAULT_MAX_LOG_FILE_BYTES).unwrap();
    second_log.write_all(b"second session\n").unwrap();
    drop(second_log);

    assert_ne!(first_path, second_path);
    assert!(is_dated_log_name(second_path.file_name().unwrap().to_str().unwrap()));
    assert_eq!(files::read_to_string(&first_path).unwrap(), "first session\n");
    assert_eq!(files::read_to_string(&second_path).unwrap(), "second session\n");

    let _ = files::remove_dir_all(&root);
}

#[test]
fn running_session_log_stays_under_its_size_limit_and_stays_held()
{
    let _no_child = CHILD_STARTS.write().unwrap_or_else(PoisonError::into_inner);
    let root = env::temp_dir().join(format!("ferros-logging-size-cap-{}", std::process::id()));
    let _ = files::remove_dir_all(&root);
    files::create_dir_all(&root).unwrap();

    let limit: u64 = 512;
    let (path, mut log) = open_dated_log(&root, "ferros", limit).unwrap();
    for i in 0..100 {
        let line = format!("record-{i:04}: some payload text\n");
        log.write_all(line.as_bytes()).unwrap();
        let len = files::metadata(&path).unwrap().len();
        assert!(len <= limit, "log grew to {len} bytes past limit {limit} at record {i}");
    }
    log.flush().unwrap();

    // The file must still be held by this session after compaction.
    assert!(matches!(claim_unused(&path).unwrap(), Claim::InUse));

    let contents = files::read_to_string(&path).unwrap();
    assert!(contents.contains("record-0099:"), "newest record missing: {contents:?}");
    assert!(
        !contents.contains("record-0000:"),
        "oldest record should have been compacted out"
    );
    assert!(
        contents.lines().all(|line| line.starts_with("record-")),
        "compaction split a line: {contents:?}"
    );

    drop(log);
    assert!(matches!(claim_unused(&path).unwrap(), Claim::Unused(_)));
    let _ = files::remove_dir_all(&root);
}

#[test]
fn test_log_format_from_str()
{
    assert_eq!(LogFormat::from_str("pretty").unwrap(), LogFormat::Pretty);
    assert_eq!(LogFormat::from_str("json").unwrap(), LogFormat::Json);
    assert_eq!(LogFormat::from_str("dev").unwrap(), LogFormat::Pretty);
    assert_eq!(LogFormat::from_str("prod").unwrap(), LogFormat::Json);
    assert!(LogFormat::from_str("invalid").is_err());
}

#[test]
fn test_log_level_from_str()
{
    assert_eq!(LogLevel::from_str("error").unwrap(), LogLevel::Error);
    assert_eq!(LogLevel::from_str("warn").unwrap(), LogLevel::Warn);
    assert_eq!(LogLevel::from_str("info").unwrap(), LogLevel::Info);
    assert_eq!(LogLevel::from_str("debug").unwrap(), LogLevel::Debug);
    assert_eq!(LogLevel::from_str("trace").unwrap(), LogLevel::Trace);
    assert!(LogLevel::from_str("invalid").is_err());
}

#[test]
fn log_filter_accepts_levels_and_directives()
{
    assert_eq!("debug".parse::<LogFilter>().unwrap().as_str(), "debug");
    assert_eq!("WARNING".parse::<LogFilter>().unwrap().as_str(), "warn");
    assert_eq!(
        "ferros_core::session=trace".parse::<LogFilter>().unwrap().as_str(),
        "ferros_core::session=trace"
    );
    assert_eq!(
        "info,ferros_core::session=trace".parse::<LogFilter>().unwrap().as_str(),
        "info,ferros_core::session=trace"
    );
    assert_eq!("off".parse::<LogFilter>().unwrap().as_str(), "off");
    assert_eq!(LogFilter::from(LogLevel::Trace).as_str(), "trace");
}

#[test]
fn log_filter_rejects_a_misspelt_level_and_bad_directives()
{
    assert!("debgu".parse::<LogFilter>().is_err());
    assert!("".parse::<LogFilter>().is_err());
    assert!("ferros_core=loud".parse::<LogFilter>().is_err());
}

#[test]
fn an_explicit_log_file_wins_over_the_environment_which_wins_over_the_default()
{
    let flag = Path::new("/flag/ferros.log");
    let env = || Some(std::ffi::OsString::from("/env/ferros.log"));
    assert_eq!(chosen_log_file(Some(flag), env()), Some(flag.to_path_buf()));
    assert_eq!(chosen_log_file(None, env()), Some(PathBuf::from("/env/ferros.log")));
    assert_eq!(chosen_log_file(None, Some(std::ffi::OsString::new())), None);
    assert_eq!(chosen_log_file(None, None), None);
}

#[test]
fn test_log_level_to_tracing_level()
{
    assert_eq!(Level::from(LogLevel::Error), Level::ERROR);
    assert_eq!(Level::from(LogLevel::Warn), Level::WARN);
    assert_eq!(Level::from(LogLevel::Info), Level::INFO);
    assert_eq!(Level::from(LogLevel::Debug), Level::DEBUG);
    assert_eq!(Level::from(LogLevel::Trace), Level::TRACE);
}

mod session_tests
{
    //! Subprocess tests: each one installs a global subscriber, so each runs in a
    //! child process and never touches the test runner's own subscriber.

    use std::path::Path;
    use std::process::{Command, Output, Stdio};
    use std::sync::PoisonError;

    use super::super::*;
    use crate::session_files::CHILD_STARTS;

    /// Milliseconds the worker holds each record: well under the guard's
    /// one-second flush bound, far longer than the child takes to exit.
    const SLOW_WRITE_MS: &str = "250";

    /// A `log` logger that some other library installed first.
    struct OtherLogger;

    impl tracing_log::log::Log for OtherLogger
    {
        fn enabled(&self, _: &tracing_log::log::Metadata<'_>) -> bool
        {
            true
        }

        fn log(&self, _: &tracing_log::log::Record<'_>) {}

        fn flush(&self) {}
    }

    const MODE: &str = "FERROS_LOG_TEST_MODE";
    const REPORT: &str = "FERROS_LOG_TEST_REPORT";
    const CHILD: &str = "logging::tests::session_tests::child";

    /// A fresh empty directory for one test.
    fn scratch(name: &str) -> PathBuf
    {
        let directory = env::temp_dir().join(format!("ferros-logging-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// Re-run this test binary on `child` with `mode`, `HOME=home`, and a report file.
    fn run_child(mode: &str, home: &Path, report: &Path) -> Output
    {
        run_child_with(mode, home, report, &[(TEST_WRITE_DELAY, SLOW_WRITE_MS.as_ref())])
    }

    /// [`run_child`] with its environment variables given, and no write delay by default.
    fn run_child_with(mode: &str, home: &Path, report: &Path, env: &[(&str, &std::ffi::OsStr)]) -> Output
    {
        let mut command = Command::new(env::current_exe().unwrap());
        command
            .args(["--exact", CHILD, "--nocapture", "--test-threads=1"])
            .env(MODE, mode)
            .env(REPORT, report)
            .env("HOME", home)
            .env_remove("RUST_LOG")
            .env_remove(LOG_FILE_ENV);
        for (name, value) in env {
            command.env(name, value);
        }
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = {
            let _starting = CHILD_STARTS.read().unwrap_or_else(PoisonError::into_inner);
            command.spawn().unwrap()
        };
        child.wait_with_output().unwrap()
    }

    fn assert_clean_exit(output: &Output)
    {
        assert!(
            output.status.success(),
            "child failed: {}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The only file in `directory`, read to a string.
    fn only_log(directory: &Path) -> String
    {
        let mut files = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        assert_eq!(files.len(), 1, "expected one log file in {}: {files:?}", directory.display());
        std::fs::read_to_string(files.pop().unwrap()).unwrap()
    }

    /// The child side. Does nothing unless a parent test set the mode.
    #[test]
    fn child()
    {
        let Ok(mode) = env::var(MODE) else { return };
        let report = PathBuf::from(env::var_os(REPORT).unwrap());
        match mode.as_str() {
            "emit-pretty" | "emit-json" => {
                let format = if mode.ends_with("json") {
                    LogFormat::Json
                } else {
                    LogFormat::Pretty
                };
                let session = start_file_logging(None, format, None).unwrap();
                std::fs::write(&report, session.directory().as_os_str().as_encoded_bytes()).unwrap();
                // The slowed worker is still holding this record when `drop` runs.
                tracing::info!("flush-me");
                // Returning from `main` drops the session, then the process exits at
                // once. Nothing may be lost between the two.
                drop(session);
                std::process::exit(0);
            }
            "other-log-logger" => {
                tracing_log::log::set_logger(&OtherLogger).unwrap();
                let session = start_file_logging(None, LogFormat::Pretty, None);
                let session = session.expect("an existing `log` logger must not stop tracing from installing");
                tracing::info!("flush-me");
                session.finish();
                std::process::exit(0);
            }
            "second-install" => {
                let _first = start_file_logging(None, LogFormat::Pretty, None).unwrap();
                let second = start_file_logging(None, LogFormat::Json, None);
                assert!(
                    matches!(second, Err(LoggingError::InitializationFailed(_))),
                    "second install: {second:?}"
                );
                let sync = init_logging_to_file(None, LogFormat::Pretty);
                assert!(
                    matches!(sync, Err(LoggingError::InitializationFailed(_))),
                    "synchronous install: {sync:?}"
                );
            }
            "unwritable" => {
                let result = start_file_logging(None, LogFormat::Pretty, None);
                assert!(matches!(result, Err(LoggingError::FileError(_))), "unwritable: {result:?}");
            }
            "env-file" => {
                let session = start_file_logging(None, LogFormat::Pretty, None).unwrap();
                std::fs::write(&report, session.path().as_os_str().as_encoded_bytes()).unwrap();
                tracing::info!("flush-me");
                session.finish();
            }
            "flag-file" => {
                let flag = PathBuf::from(env::var_os("FERROS_LOG_TEST_FLAG_FILE").unwrap());
                let session = start_file_logging(None, LogFormat::Pretty, Some(&flag)).unwrap();
                std::fs::write(&report, session.path().as_os_str().as_encoded_bytes()).unwrap();
                tracing::info!("flush-me");
                session.finish();
            }
            "directive" => {
                let filter = "error,ferros_utils::logging::tests::session_tests=trace"
                    .parse::<LogFilter>()
                    .unwrap();
                let session = start_file_logging(Some(&filter), LogFormat::Pretty, None).unwrap();
                tracing::trace!("traced-record");
                tracing::info!(target: "elsewhere", "filtered-record");
                session.finish();
            }
            "synchronous" => {
                let file = init_logging_to_file(None, LogFormat::Pretty).unwrap();
                std::fs::write(&report, file.as_os_str().as_encoded_bytes()).unwrap();
                tracing::info!("flush-me");
                // No guard exists, and the process exits at once.
                std::process::exit(0);
            }
            other => panic!("unknown mode {other}"),
        }
    }

    fn assert_flushed(mode: &str, name: &str, json: bool)
    {
        let home = scratch(name);
        let report = home.join("report");
        let output = run_child(mode, &home, &report);
        assert_clean_exit(&output);

        let directory = home.join(".ferros");
        assert_eq!(
            std::fs::read(&report).unwrap(),
            directory.as_os_str().as_encoded_bytes(),
            "the session opened a different directory than the one find-logs prints"
        );
        let log = only_log(&directory);
        assert!(log.contains("flush-me"), "log file is missing the last record: {log:?}");
        assert_eq!(log.contains("\"message\":\"flush-me\""), json, "format: {log:?}");

        // File-only logging leaves the terminal transcript clean.
        let terminal = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
        assert!(!terminal.contains("flush-me"), "record reached the terminal: {terminal}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn file_log_contains_the_record_written_just_before_exit()
    {
        assert_flushed("emit-pretty", "flush-pretty", false);
    }

    #[test]
    fn json_file_log_contains_the_record_written_just_before_exit()
    {
        assert_flushed("emit-json", "flush-json", true);
    }

    #[test]
    fn an_existing_log_logger_leaves_tracing_working()
    {
        let home = scratch("other-log");
        assert_clean_exit(&run_child("other-log-logger", &home, &home.join("report")));
        let log = only_log(&home.join(".ferros"));
        assert!(log.contains("flush-me"), "log file is missing the record: {log:?}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn synchronous_file_log_needs_no_guard()
    {
        let home = scratch("synchronous");
        let report = home.join("report");
        assert_clean_exit(&run_child("synchronous", &home, &report));
        let log = only_log(&home.join(".ferros"));
        assert!(log.contains("flush-me"), "log file is missing the record: {log:?}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_second_installation_returns_an_error()
    {
        let home = scratch("second");
        assert_clean_exit(&run_child("second-install", &home, &home.join("report")));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_unwritable_destination_returns_an_error()
    {
        let home = scratch("unwritable");
        // `.ferros` is a regular file, so the directory cannot be created.
        std::fs::write(home.join(".ferros"), b"not a directory").unwrap();
        assert_clean_exit(&run_child("unwritable", &home, &home.join("report")));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn ferros_log_file_wins_over_the_default_path()
    {
        let home = scratch("env-file");
        let report = home.join("report");
        let file = home.join("chosen").join("session.log");
        let output = run_child_with("env-file", &home, &report, &[(LOG_FILE_ENV, file.as_os_str())]);
        assert_clean_exit(&output);
        assert_eq!(std::fs::read(&report).unwrap(), file.as_os_str().as_encoded_bytes());
        assert!(std::fs::read_to_string(&file).unwrap().contains("flush-me"));
        assert!(!home.join(".ferros").exists(), "FERROS_LOG_FILE still created ~/.ferros");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn an_explicit_log_file_wins_over_ferros_log_file()
    {
        let home = scratch("flag-file");
        let report = home.join("report");
        let env_file = home.join("env.log");
        let flag_file = home.join("flag.log");
        let env = [
            (LOG_FILE_ENV, env_file.as_os_str()),
            ("FERROS_LOG_TEST_FLAG_FILE", flag_file.as_os_str()),
        ];
        assert_clean_exit(&run_child_with("flag-file", &home, &report, &env));
        assert_eq!(std::fs::read(&report).unwrap(), flag_file.as_os_str().as_encoded_bytes());
        assert!(std::fs::read_to_string(&flag_file).unwrap().contains("flush-me"));
        assert!(!env_file.exists(), "FERROS_LOG_FILE was written although a file was given");
        assert!(!home.join(".ferros").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_directive_filter_enables_one_target()
    {
        let home = scratch("directive");
        assert_clean_exit(&run_child_with("directive", &home, &home.join("report"), &[]));
        let log = only_log(&home.join(".ferros"));
        assert!(log.contains("traced-record"), "the directive's target was filtered: {log:?}");
        assert!(
            !log.contains("filtered-record"),
            "the default level let a record through: {log:?}"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn the_default_file_name_carries_the_process_id()
    {
        let home = scratch("pid");
        let report = home.join("report");
        assert_clean_exit(&run_child("emit-pretty", &home, &report));
        let name = std::fs::read_dir(home.join(".ferros"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .next()
            .unwrap();
        let pid = name
            .strip_suffix(".log")
            .and_then(|stem| stem.rsplit_once('-'))
            .map(|(_, pid)| pid)
            .unwrap();
        assert!(name.contains("-ferros-"), "{name}");
        assert!(pid.parse::<u32>().is_ok_and(|pid| pid != std::process::id()), "{name}");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_relative_or_empty_directory_is_made_absolute()
    {
        let cwd = env::current_dir().unwrap();
        assert_eq!(absolute_directory(PathBuf::from("logs")), cwd.join("logs"));
        assert_eq!(
            absolute_directory(PathBuf::new()),
            PathBuf::from(crate::session_files::EMPTY_TEMP_DIR)
        );
        assert!(absolute_directory(PathBuf::new()).is_absolute());
        assert_eq!(absolute_directory(PathBuf::from("/a/b")), PathBuf::from("/a/b"));
    }

    #[test]
    fn start_file_logging_prunes_old_logs_and_keeps_live_ones()
    {
        let home = scratch("prune-on-start");
        let dir = home.join(".ferros");
        files::create_dir_all(&dir).unwrap();

        let base = UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
        let mut created = Vec::new();
        for i in 0..(DEFAULT_MAX_LOG_FILES + 5) {
            let path = dir.join(format!("2026-01-01-ferros-{i}.log"));
            let mut f = File::create(&path).unwrap();
            f.write_all(b"old\n").unwrap();
            f.set_modified(base + std::time::Duration::from_secs(i as u64)).unwrap();
            created.push(path);
        }
        // Hold the very oldest file as if another session is still running.
        let held_oldest = &created[0];
        let _guard = hold(held_oldest, || File::open(held_oldest)).unwrap().unwrap();

        let report = home.join("report");
        assert_clean_exit(&run_child("emit-pretty", &home, &report));

        let remaining: Vec<_> = files::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()).collect();
        assert_eq!(
            remaining.len(),
            DEFAULT_MAX_LOG_FILES,
            "expected pruning to DEFAULT_MAX_LOG_FILES"
        );
        assert!(held_oldest.exists(), "held oldest log must still exist");
        assert!(!created[1].exists(), "oldest unused log should have been pruned");
        let _ = files::remove_dir_all(&home);
    }

    #[test]
    fn the_directory_is_home_ferros_or_the_temp_directory()
    {
        // Pure function of HOME; checked in a child so the test runner's environment is untouched.
        let home = scratch("directory");
        let report = home.join("report");
        assert_clean_exit(&run_child("emit-pretty", &home, &report));
        assert_eq!(
            PathBuf::from(std::ffi::OsString::from(
                String::from_utf8(std::fs::read(&report).unwrap()).unwrap()
            )),
            home.join(".ferros")
        );
        let _ = std::fs::remove_dir_all(&home);
    }
}
