use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use super::*;

const HOME: &str = "/Users/me";

fn parse_home(text: &str) -> (Config, Vec<String>)
{
    parse(text, Some(Path::new(HOME)))
}

fn parse_ok(text: &str) -> Config
{
    let (config, errors) = parse_home(text);
    assert_eq!(errors, Vec::<String>::new(), "{text}");
    config
}

fn errors(text: &str) -> Vec<String>
{
    parse_home(text).1
}

/// A scratch config directory holding `ferros/config.toml` with `text`, removed on drop.
struct Dir(PathBuf);

impl Dir
{
    fn new(name: &str, text: Option<&str>) -> Self
    {
        let dir = std::env::temp_dir().join(format!("ferros-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("ferros")).expect("config dir");
        if let Some(text) = text {
            std::fs::write(dir.join(FILE), text).expect("write config");
        }
        Self(dir)
    }
}

impl Drop for Dir
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_path_follows_xdg_config_home_then_home()
{
    let home = Some(OsString::from(HOME));
    assert_eq!(
        path(None, home.clone()),
        Some(PathBuf::from("/Users/me/.config/ferros/config.toml"))
    );
    assert_eq!(
        path(Some(OsString::from("/xdg")), home.clone()),
        Some(PathBuf::from("/xdg/ferros/config.toml"))
    );
    assert_eq!(
        path(Some(OsString::from("relative")), home),
        Some(PathBuf::from("/Users/me/.config/ferros/config.toml")),
        "a relative XDG_CONFIG_HOME is ignored"
    );
    assert_eq!(path(None, None), None);
    assert_eq!(path(None, Some(OsString::new())), None);
}

#[test]
fn an_empty_or_missing_file_is_the_defaults()
{
    assert_eq!(parse_ok(""), Config::default());
    let dir = Dir::new("missing", None);
    let loaded = load_in(Some(&dir.0), None);
    assert_eq!(loaded.config, Config::default());
    assert_eq!(loaded.errors, Vec::<String>::new());
    assert_eq!(loaded.path, Some(dir.0.join("ferros/config.toml")));
    assert_eq!(loaded.report(), None);
    assert_eq!(load_in(None, None), Loaded::default());
}

#[test]
fn every_table_is_read()
{
    let config = parse_ok(
        r#"
        default_ui = "repl"
        [tui]
        layout = "wide"
        [log]
        level = "info,ferros_core=trace"
        format = "json"
        file = "~/logs/ferros.log"
        [repl]
        history = "/tmp/ferros-history"
        [launch]
        capture_output = true
        terminal = false
        [session]
        step_filter = "deps"
        catch_panic = true
        [values]
        max_depth = 3
        max_elements = 100
        "#,
    );
    assert_eq!(config.default_ui, Some(DefaultUi::Repl));
    assert!(config.tui.layout.is_some(), "[tui] is read");
    assert_eq!(config.log.level, Some("info,ferros_core=trace".parse().expect("filter")));
    assert_eq!(config.log.format, Some(LogFormat::Json));
    assert_eq!(config.log.file, Some(PathBuf::from("/Users/me/logs/ferros.log")));
    assert_eq!(config.repl.history, Some(PathBuf::from("/tmp/ferros-history")));
    assert_eq!(
        config.launch,
        Launch {
            capture_output: Some(true),
            terminal: Some(false)
        }
    );
    assert_eq!(config.session.step_filter, Some(StepFilter::Deps));
    assert_eq!(config.session.catch_panic, Some(true));
    assert_eq!(
        config.values.format(),
        FormatOptions {
            max_depth: 3,
            max_elements: 100
        }
    );
    assert_eq!(Values::default().format(), FormatOptions::default());
    assert_eq!(parse_ok("default_ui = 'tui'").default_ui, Some(DefaultUi::Tui));
}

/// The acceptance case: an unknown table, an unknown key in `[tui]` and a bad value each name
/// their full key path.
#[test]
fn errors_name_the_full_key_path()
{
    assert_eq!(
        errors("[colours]\nerror = 'red'\n"),
        ["colours: unknown key; the top-level keys are default_ui, tui, log, repl, launch, session, values, source"]
    );
    let tui = errors("[tui]\nlayuot = 'wide'\n");
    assert_eq!(tui.len(), 1);
    assert!(
        tui[0].starts_with("tui.layuot: unknown key; the keys of [tui] are layout"),
        "{tui:?}"
    );
    assert_eq!(
        errors("[tui.keys]\nstep_over = 7\n"),
        ["tui.keys.step_over: expected a key or a list of keys, found integer"]
    );
    let all = errors(
        r#"
        default_ui = "gui"
        tui = 3
        [log]
        level = "loud"
        format = "xml"
        file = "logs/ferros.log"
        colour = true
        [repl]
        history = 1
        [launch]
        capture_output = "yes"
        [session]
        step_filter = "all"
        catch_panic = "on"
        [values]
        max_depth = 0
        max_elements = 1.5
        "#,
    )
    .join("\n");
    for needle in [
        "default_ui: unknown value 'gui': use tui or repl",
        "tui: expected a table, found integer",
        "log.level: ",
        "log.format: ",
        "log.file: 'logs/ferros.log' is relative: use an absolute path or one that starts with ~/",
        "log.colour: unknown key; the keys of [log] are level, format, file",
        "repl.history: expected a path (a string), found integer",
        "launch.capture_output: expected true or false, found string",
        "session.step_filter: unknown value 'all': use off, std or deps",
        "session.catch_panic: expected true or false, found string",
        "values.max_depth: 0 is out of range: use 1 or more",
        "values.max_elements: expected a whole number, found float",
    ] {
        assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
    }
}

#[test]
fn an_error_keeps_only_its_own_section_from_being_used()
{
    let (config, errors) = parse_home(
        r#"
        default_ui = "repl"
        [log]
        level = "debug"
        format = "xml"
        [session]
        step_filter = "deps"
        [tui]
        mouse = false
        bogus = 1
        "#,
    );
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(config.log, Log::default(), "[log] has an error: all of it is the default");
    assert_eq!(config.tui, crate::tui::config::Section::default());
    assert_eq!(config.default_ui, Some(DefaultUi::Repl), "the other keys still apply");
    assert_eq!(config.session.step_filter, Some(StepFilter::Deps));
    assert_eq!(
        section_errors(&errors, "tui"),
        ["tui.bogus: unknown key; the keys of [tui] are layout, mouse, output_colors, color, ascii, keys, theme"]
    );
    assert_eq!(section_errors(&errors, "session"), Vec::<String>::new());
    assert_eq!(section_errors(&errors, "lo"), Vec::<String>::new(), "a section name is whole");
}

#[test]
fn a_file_that_is_not_toml_sets_nothing_and_its_error_is_every_section_s()
{
    let (config, errors) = parse_home("default_ui = 'repl'\n[tui\n");
    assert_eq!(config, Config::default());
    assert_eq!(errors.len(), 1);
    assert!(errors[0].starts_with("TOML parse error"), "{errors:?}");
    assert!(errors[0].contains("line 2"), "{errors:?}");
    assert_eq!(section_errors(&errors, "tui"), errors);
}

#[test]
fn launch_cannot_capture_output_and_give_the_terminal_both()
{
    let errors = errors("[launch]\ncapture_output = true\nterminal = true\n");
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].starts_with("launch.terminal: cannot be true with launch.capture_output"),
        "{errors:?}"
    );
}

#[test]
fn paths_are_absolute_or_under_home()
{
    let read = |text: &str, home: Option<&str>| {
        let (config, errors) = parse(&format!("[repl]\nhistory = '{text}'\n"), home.map(Path::new));
        config.repl.history.ok_or_else(|| errors.join("; "))
    };
    assert_eq!(read("~/h", Some(HOME)), Ok(PathBuf::from("/Users/me/h")));
    assert_eq!(read("~", Some(HOME)), Ok(PathBuf::from(HOME)));
    assert_eq!(read("/abs/h", None), Ok(PathBuf::from("/abs/h")));
    assert!(read("~/h", None).is_err_and(|error| error.contains("HOME is not set")));
    assert!(read("~other/h", Some(HOME)).is_err_and(|error| error.contains("is relative")));
    assert!(read("", Some(HOME)).is_err_and(|error| error.contains("empty")));
}

#[test]
fn the_report_lists_every_error_under_the_file()
{
    let dir = Dir::new("report", Some("[log]\nlevel = 'loud'\n[tui]\nmouse = 1\n"));
    let loaded = load_in(Some(&dir.0), None);
    let report = loaded.report().expect("errors");
    let mut lines = report.lines();
    let head = lines.next().expect("head");
    assert!(head.starts_with("error: config /"), "{report}");
    assert!(
        head.ends_with("config.toml: a section with an error uses its defaults:"),
        "{report}"
    );
    assert!(lines.next().is_some_and(|line| line.starts_with("  log.level: ")), "{report}");
    assert_eq!(lines.next(), Some("  tui.mouse: expected true or false, found integer"));
    assert_eq!(loaded.section_errors("tui").len(), 1);
}

// ---- precedence ----

fn log_with_level(level: &str) -> Log
{
    Log {
        level: Some(level.parse().expect("filter")),
        ..Log::default()
    }
}

#[test]
fn log_level_flag_then_rust_log_then_the_file()
{
    let file = log_with_level("debug");
    let flag: LogFilter = "trace".parse().expect("filter");
    assert_eq!(
        log_filter(None, None, &file),
        Some("debug".parse().expect("filter")),
        "the file applies"
    );
    assert_eq!(
        log_filter(Some(flag.clone()), Some(OsStr::new("warn")), &file),
        Some(flag),
        "--log-level beats RUST_LOG and the file"
    );
    assert_eq!(
        log_filter(None, Some(OsStr::new("warn")), &file),
        None,
        "RUST_LOG beats the file (the logger reads it)"
    );
    assert_eq!(
        log_filter(None, Some(OsStr::new("")), &file),
        Some("debug".parse().expect("filter"))
    );
    assert_eq!(log_filter(None, None, &Log::default()), None, "the logger's default");
}

#[test]
fn log_format_flag_then_env_then_the_file()
{
    let file = Log {
        format: Some(LogFormat::Json),
        ..Log::default()
    };
    assert_eq!(log_format(None, None, &file), Ok(LogFormat::Json));
    assert_eq!(log_format(None, Some("pretty"), &file), Ok(LogFormat::Pretty));
    assert_eq!(log_format(Some("pretty"), Some("json"), &file), Ok(LogFormat::Pretty));
    assert_eq!(log_format(None, None, &Log::default()), Ok(LogFormat::Pretty));
    assert!(log_format(Some("xml"), None, &file).is_err());
}

#[test]
fn log_file_flag_then_env_then_the_file()
{
    let file = Log {
        file: Some(PathBuf::from("/var/log/ferros.log")),
        ..Log::default()
    };
    let flag = Some(PathBuf::from("/tmp/flag.log"));
    assert_eq!(log_file(None, None, &file), file.file);
    assert_eq!(log_file(flag.clone(), Some(OsStr::new("/tmp/env.log")), &file), flag);
    assert_eq!(
        log_file(None, Some(OsStr::new("/tmp/env.log")), &file),
        None,
        "the logger reads the env"
    );
    assert_eq!(log_file(None, Some(OsStr::new("")), &file), file.file);
}

#[test]
fn history_env_then_the_file_then_home()
{
    let home = Some(Path::new(HOME));
    let file = Repl {
        history: Some(PathBuf::from("/data/history")),
    };
    assert_eq!(history(None, home, &file), Some(PathBuf::from("/data/history")));
    assert_eq!(
        history(Some("/tmp/h".into()), home, &file),
        Some(PathBuf::from("/tmp/h")),
        "FERROS_HISTORY beats the file"
    );
    assert_eq!(
        history(Some("".into()), home, &Repl::default()),
        Some(PathBuf::from("/Users/me/.ferros_history"))
    );
    assert_eq!(
        history(None, home, &Repl::default()),
        Some(PathBuf::from("/Users/me/.ferros_history"))
    );
    assert_eq!(history(None, None, &Repl::default()), None);
}

fn tui_section(text: &str) -> crate::tui::config::Section
{
    parse_ok(&format!("[tui]\n{text}")).tui
}

#[test]
fn color_flag_then_no_color_then_the_file()
{
    let always = tui_section("color = 'always'");
    let no_color = Some(OsStr::new("1"));
    assert_eq!(color(None, None, &always), ColorChoice::Always, "the file applies");
    assert_eq!(color(None, no_color, &always), ColorChoice::Never, "NO_COLOR beats the file");
    assert_eq!(
        color(Some(ColorChoice::Always), no_color, &tui_section("color = 'never'")),
        ColorChoice::Always,
        "--color beats NO_COLOR and the file"
    );
    assert_eq!(color(Some(ColorChoice::Never), None, &always), ColorChoice::Never);
    assert_eq!(
        color(None, Some(OsStr::new("")), &always),
        ColorChoice::Always,
        "empty NO_COLOR is unset"
    );
    assert_eq!(color(None, None, &tui_section("")), ColorChoice::Auto);
}

#[test]
fn ascii_flag_then_ferros_ascii_then_the_file()
{
    let on = tui_section("ascii = true");
    assert!(ascii(false, None, &on), "the file applies");
    assert!(!ascii(false, Some(OsStr::new("0")), &on), "FERROS_ASCII=0 beats the file");
    assert!(!ascii(false, Some(OsStr::new("")), &on));
    assert!(ascii(false, Some(OsStr::new("1")), &tui_section("ascii = false")));
    assert!(
        ascii(true, Some(OsStr::new("0")), &tui_section("ascii = false")),
        "--ascii wins"
    );
    assert!(!ascii(false, None, &tui_section("")));
}

#[test]
fn capture_and_terminal_flags_beat_the_file()
{
    let capture = Launch {
        capture_output: Some(true),
        terminal: None,
    };
    assert!(capture_output(false, false, false, capture));
    assert!(!capture_output(false, true, false, capture), "--no-capture-output");
    assert!(
        !capture_output(false, false, true, capture),
        "the terminal goes to the program"
    );
    assert!(capture_output(true, false, false, Launch::default()));
    assert!(!capture_output(false, false, false, Launch::default()));

    let terminal_on = Launch {
        capture_output: None,
        terminal: Some(true),
    };
    assert!(terminal(false, false, true, terminal_on));
    assert!(
        !terminal(false, false, false, terminal_on),
        "only the line REPL on a terminal"
    );
    assert!(!terminal(false, true, true, terminal_on), "--no-terminal");
    assert!(terminal(true, false, false, Launch::default()));
}

// ---- the reference page ----

/// The reference page: `docs/guide/configuration.md`.
fn reference() -> String
{
    let page = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guide/configuration.md");
    std::fs::read_to_string(&page).unwrap_or_else(|error| panic!("{}: {error}", page.display()))
}

#[test]
fn the_reference_page_lists_every_key()
{
    let page = reference();
    let missing: Vec<String> = keys().into_iter().filter(|key| !page.contains(&format!("`{key}`"))).collect();
    assert!(missing.is_empty(), "docs/guide/configuration.md does not list {missing:?}");
}

#[test]
fn the_reference_page_example_is_a_valid_file_that_sets_every_key()
{
    let page = reference();
    let start = page.find("```toml\n").expect("a ```toml example") + "```toml\n".len();
    let end = start + page[start..].find("```").expect("the example's end");
    let example = &page[start..end];
    let (_, errors) = parse_home(example);
    assert_eq!(errors, Vec::<String>::new(), "the example has errors");
    let table: Table = example.parse().expect("TOML");
    for key in keys() {
        let mut value = Some(&table);
        let mut parts = key.split('.').peekable();
        while let Some(part) = parts.next() {
            let item = value.and_then(|table| table.get(part));
            assert!(item.is_some(), "the example does not set {key}");
            value = if parts.peek().is_some() {
                item.and_then(Value::as_table)
            } else {
                None
            };
        }
    }
}

/// `[source.map]` takes the start of a path and a directory, absolute or under `~`; a wrong
/// one is named in full and resets only `[source]`.
#[test]
#[cfg(not(windows))]
fn source_map_reads_prefixes_and_directories()
{
    let config = parse_ok("[source.map]\n\".\" = \"~/app\"\n\"/build/dep\" = \"/src/dep\"\n");
    let map: Vec<_> = config
        .source
        .map
        .iter()
        .map(|prefix| (&*prefix.from, prefix.to.clone()))
        .collect();
    assert_eq!(map, [(".", format!("{HOME}/app")), ("/build/dep", "/src/dep".to_owned())]);

    let (config, errors) = parse(
        "[source.map]\n\".\" = \"app\"\n\"\" = \"/x\"\n\"/a\" = 1\n[values]\nmax_depth = 2\n",
        Some(Path::new(HOME)),
    );
    assert_eq!((config.source, config.values.max_depth), (Source::default(), Some(2)));
    assert_eq!(
        errors,
        [
            "source.map.\".\": 'app' is relative: use an absolute path or one that starts with ~/",
            "source.map.\"\": the start of a path cannot be empty; \".\" is every relative path",
            "source.map.\"/a\": expected a path (a string), found integer",
        ]
    );
}

/// `[session.signals]` takes names and numbers; a wrong name or action is named in full and
/// resets only `[session]`.
#[test]
#[cfg(not(windows))]
fn session_signals_are_read_by_name()
{
    let number = |name| crate::platform::parse_signal(name).expect("known signal");
    let config = parse_ok("[session.signals]\nSIGCHLD = \"stop\"\nusr1 = \"pass\"\n");
    let mut signals = config.session.signals;
    signals.sort_unstable();
    let mut expected = vec![(number("SIGCHLD"), false), (number("SIGUSR1"), true)];
    expected.sort_unstable();
    assert_eq!(signals, expected);

    let (config, errors) = parse(
        "[session.signals]\nSIGFOO = \"stop\"\nSIGCHLD = \"nostop\"\nSIGURG = \"stop\"\n",
        Some(Path::new(HOME)),
    );
    assert_eq!(config.session, Session::default());
    assert!(
        errors.contains(&"session.signals.SIGCHLD: unknown value 'nostop': use stop or pass".to_owned()),
        "{errors:?}"
    );
    assert!(
        errors
            .iter()
            .any(|error| error.starts_with("session.signals.SIGFOO: unknown signal 'SIGFOO'")),
        "{errors:?}"
    );
}

// ---- `ferros config path|init|check` ----

/// Run a `config::cli` command: its exit code, stdout and stderr.
fn run_cli(
    command: impl FnOnce(&mut Vec<u8>, &mut Vec<u8>) -> std::process::ExitCode,
) -> (std::process::ExitCode, String, String)
{
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = command(&mut out, &mut err);
    (
        code,
        String::from_utf8(out).expect("stdout utf-8"),
        String::from_utf8(err).expect("stderr utf-8"),
    )
}

#[test]
fn config_path_prints_the_resolved_file()
{
    let file = path(Some(OsString::from("/xdg")), Some(OsString::from(HOME))).expect("path");
    assert_eq!(file, PathBuf::from("/xdg/ferros/config.toml"));
    let (code, out, err) = run_cli(|out, err| cli::path(Some(&file), out, err));
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    assert_eq!(out, "/xdg/ferros/config.toml\n");
    assert_eq!(err, "");

    let home = path(None, Some(OsString::from(HOME))).expect("path");
    let (_, out, _) = run_cli(|out, err| cli::path(Some(&home), out, err));
    assert_eq!(out, "/Users/me/.config/ferros/config.toml\n");
}

#[test]
fn config_path_without_a_directory_fails()
{
    let (code, out, err) = run_cli(|out, err| cli::path(None, out, err));
    assert_eq!(code, std::process::ExitCode::FAILURE);
    assert_eq!(out, "");
    assert!(err.contains("XDG_CONFIG_HOME"), "{err}");
}

#[test]
fn config_template_sets_nothing_and_names_every_key()
{
    let config = parse_ok(cli::TEMPLATE);
    assert_eq!(config, Config::default());
    for key in keys() {
        let name = key.rsplit('.').next().expect("key name");
        let header = key.rsplit_once('.').map(|(table, _)| format!("[{table}]"));
        let named = matches!(name, "keys" | "theme" | "signals" | "map") && cli::TEMPLATE.contains(&format!("[{key}]"))
            || cli::TEMPLATE.contains(&format!("# {name} = "));
        assert!(named, "template is missing `{key}`");
        if let Some(header) = header {
            assert!(cli::TEMPLATE.contains(&header), "template is missing `{header}`");
        }
    }
}

#[test]
fn config_init_writes_a_template_that_checks_ok()
{
    let dir = Dir::new("init", None);
    let _ = std::fs::remove_dir_all(dir.0.join("ferros"));
    let file = dir.0.join(FILE);
    let (code, out, err) = run_cli(|out, err| cli::init(Some(&file), false, out, err));
    assert_eq!(code, std::process::ExitCode::SUCCESS, "{err}");
    assert_eq!(out, format!("wrote {}\n", file.display()));
    assert_eq!(std::fs::read_to_string(&file).expect("read"), cli::TEMPLATE);

    let (code, out, err) = run_cli(|out, err| cli::check(Some(&file), Some(Path::new(HOME)), out, err));
    assert_eq!(code, std::process::ExitCode::SUCCESS, "{err}");
    assert_eq!(out, format!("{}: ok\n", file.display()));
}

#[test]
fn config_init_refuses_to_overwrite_without_force()
{
    let dir = Dir::new("init-exists", Some("default_ui = \"repl\"\n"));
    let file = dir.0.join(FILE);
    let (code, out, err) = run_cli(|out, err| cli::init(Some(&file), false, out, err));
    assert_eq!(code, std::process::ExitCode::FAILURE);
    assert_eq!(out, "");
    assert_eq!(
        err,
        format!("error: {} already exists; pass --force to replace it\n", file.display())
    );
    assert_eq!(std::fs::read_to_string(&file).expect("read"), "default_ui = \"repl\"\n");
}

#[test]
fn config_init_force_replaces_the_file()
{
    let dir = Dir::new("init-force", Some("default_ui = \"repl\"\n"));
    let file = dir.0.join(FILE);
    let (code, _, err) = run_cli(|out, err| cli::init(Some(&file), true, out, err));
    assert_eq!(code, std::process::ExitCode::SUCCESS, "{err}");
    assert_eq!(std::fs::read_to_string(&file).expect("read"), cli::TEMPLATE);
}

#[test]
fn config_check_passes_a_valid_or_missing_file()
{
    let dir = Dir::new("check-ok", Some("default_ui = \"repl\"\n[values]\nmax_depth = 4\n"));
    let file = dir.0.join(FILE);
    let (code, out, err) = run_cli(|out, err| cli::check(Some(&file), Some(Path::new(HOME)), out, err));
    assert_eq!(code, std::process::ExitCode::SUCCESS, "{err}");
    assert_eq!(out, format!("{}: ok\n", file.display()));

    let missing = Dir::new("check-missing", None);
    let file = missing.0.join(FILE);
    let (code, out, _) = run_cli(|out, err| cli::check(Some(&file), Some(Path::new(HOME)), out, err));
    assert_eq!(code, std::process::ExitCode::SUCCESS);
    assert_eq!(out, format!("{}: no file; the built-in defaults apply\n", file.display()));
}

#[test]
fn config_check_reports_each_key_error_and_fails()
{
    let dir = Dir::new("check-bad", Some("colours = 1\n[values]\nmax_depth = 0\n"));
    let file = dir.0.join(FILE);
    let (code, out, err) = run_cli(|out, err| cli::check(Some(&file), Some(Path::new(HOME)), out, err));
    assert_eq!(code, std::process::ExitCode::FAILURE);
    assert_eq!(out, "");
    assert_eq!(
        err,
        format!(
            "error: config {}:\n  colours: unknown key; the top-level keys are default_ui, tui, log, repl, launch, \
             session, values, source\n  values.max_depth: 0 is out of range: use 1 or more\n",
            file.display()
        )
    );
}

#[test]
fn config_check_reports_invalid_toml()
{
    let dir = Dir::new("check-toml", Some("[values\n"));
    let file = dir.0.join(FILE);
    let (code, _, err) = run_cli(|out, err| cli::check(Some(&file), Some(Path::new(HOME)), out, err));
    assert_eq!(code, std::process::ExitCode::FAILURE);
    assert!(err.contains("TOML parse error"), "{err}");
}
