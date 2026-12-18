//! Unit and render tests for the `ferros tui` launcher dialog.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_core::ProcessId;
use ratatui::Terminal;
use ratatui::backend::TestBackend;

use super::complete::{PathCompletion, complete_path, split_shell_words};
use super::recent::{RecentEntry, RecentStore};
use super::{Choice, LaunchRequest, LauncherAction, LauncherState, Tab};
use crate::platform::{Attachability, NotAttachableReason, ProcessEntry};
use crate::tui::glyphs::{ASCII, UNICODE};
use crate::tui::theme::Theme;

fn press(code: KeyCode) -> KeyEvent
{
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn alt(ch: char) -> KeyEvent
{
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::ALT)
}

fn ctrl(ch: char) -> KeyEvent
{
    KeyEvent::new(KeyCode::Char(ch), KeyModifiers::CONTROL)
}

fn sample_processes() -> Vec<ProcessEntry>
{
    vec![
        ProcessEntry {
            pid: ProcessId::new(1),
            name: "launchd".to_owned(),
            path: Some(PathBuf::from("/sbin/launchd")),
            user: "root".to_owned(),
            uid: 0,
            start_time: Some(UNIX_EPOCH + Duration::from_secs(10)),
            attachability: Attachability::NotAttachable(NotAttachableReason::SystemProtected),
        },
        ProcessEntry {
            pid: ProcessId::new(4200),
            name: "ferros-fixture-loop_counter".to_owned(),
            path: Some(PathBuf::from("/tmp/ferros-fixture-loop_counter")),
            user: "jamal".to_owned(),
            uid: 501,
            start_time: Some(UNIX_EPOCH + Duration::from_secs(200)),
            attachability: Attachability::Attachable,
        },
        ProcessEntry {
            pid: ProcessId::new(4100),
            name: "my_server".to_owned(),
            path: Some(PathBuf::from("/usr/local/bin/my_server")),
            user: "jamal".to_owned(),
            uid: 501,
            start_time: Some(UNIX_EPOCH + Duration::from_secs(100)),
            attachability: Attachability::Attachable,
        },
    ]
}

fn render_text(state: &LauncherState, width: u16, height: u16) -> String
{
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).expect("test terminal");
    terminal.draw(|frame| state.draw(frame)).expect("draw");
    let buf = terminal.backend().buffer();
    let mut lines = Vec::with_capacity(usize::from(height));
    for y in 0..height {
        let mut row = String::new();
        for x in 0..width {
            row.push_str(buf[(x, y)].symbol());
        }
        lines.push(row.trim_end().to_owned());
    }
    lines.join("\n")
}

#[test]
fn split_shell_words_handles_quotes_and_escapes()
{
    assert_eq!(
        split_shell_words(r#"--flag "hello world" 'a b' foo\ bar"#).expect("split"),
        vec!["--flag", "hello world", "a b", "foo bar"]
    );
    assert_eq!(split_shell_words("").expect("empty"), Vec::<String>::new());
    assert!(split_shell_words("\"unclosed").is_err());
    assert!(split_shell_words("'unclosed").is_err());
}

#[test]
fn launch_form_submits_program_args_cwd_and_env()
{
    let mut state = LauncherState::new(
        RecentStore::default(),
        PathBuf::from("/work"),
        Some(PathBuf::from("/home/user")),
        Theme::monochrome(),
        &UNICODE,
    );
    for ch in "/bin/echo".chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }
    state.handle_key(press(KeyCode::Down));
    for ch in "--flag \"hi there\"".chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }
    state.handle_key(press(KeyCode::Down));
    for ch in "~/proj".chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }
    state.handle_key(press(KeyCode::Down));
    for ch in "FOO=bar BAZ=\"1 2\"".chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }

    let action = state.handle_key(press(KeyCode::Enter));
    assert_eq!(
        action,
        LauncherAction::Submit(Choice::Launch(LaunchRequest {
            program: PathBuf::from("/bin/echo"),
            args: vec!["--flag".to_owned(), "hi there".to_owned()],
            cwd: Some(PathBuf::from("/home/user/proj")),
            env: vec![("FOO".to_owned(), "bar".to_owned()), ("BAZ".to_owned(), "1 2".to_owned()),],
            resign: false,
            stdin_tty: false,
        }))
    );
}

#[test]
fn launch_form_rejects_empty_program_and_bad_env()
{
    let mut state = LauncherState::new(
        RecentStore::default(),
        PathBuf::from("/work"),
        None,
        Theme::monochrome(),
        &UNICODE,
    );
    assert_eq!(state.handle_key(press(KeyCode::Enter)), LauncherAction::Redraw);
    assert!(state.banner.as_ref().is_some_and(|b| b.error && b.text.contains("program")));

    state.program.set("/bin/true");
    state.env.set("NO_EQUALS");
    assert_eq!(state.handle_key(press(KeyCode::Enter)), LauncherAction::Redraw);
    assert!(state.banner.as_ref().is_some_and(|b| b.error && b.text.contains("KEY=VALUE")));
}

#[test]
fn path_completion_completes_unique_and_lists_multiple()
{
    let dir = std::env::temp_dir().join(format!("ferros-launcher-test-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("alpha_dir")).expect("mkdir");
    fs::write(dir.join("alpha_bin"), b"").expect("write");
    fs::write(dir.join("beta_bin"), b"").expect("write");

    let single = complete_path("be", &dir, None, false);
    assert_eq!(single, PathCompletion::Single("beta_bin".to_owned()));

    let multi = complete_path("al", &dir, None, false);
    assert_eq!(
        multi,
        PathCompletion::Multiple {
            common: "alpha_".to_owned(),
            candidates: vec!["alpha_bin".to_owned(), "alpha_dir/".to_owned()],
        }
    );

    let dirs = complete_path("al", &dir, None, true);
    assert_eq!(dirs, PathCompletion::Single("alpha_dir/".to_owned()));

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn path_completion_splits_non_ascii_directories_and_shares_whole_chars()
{
    let dir = std::env::temp_dir().join(format!("ferros-launcher-utf8-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("日本")).expect("mkdir");
    fs::write(dir.join("日本").join("éa"), b"").expect("write");
    fs::write(dir.join("日本").join("éb"), b"").expect("write");
    fs::write(dir.join("日本").join("ü"), b"").expect("write");

    // The input splits after its last `/`, past a multi-byte directory name.
    assert_eq!(
        complete_path("日本/ü", &dir, None, false),
        PathCompletion::Single("日本/ü".to_owned())
    );
    // The shared prefix of `éa` and `éb` ends after `é`, not inside it.
    assert_eq!(
        complete_path("日本/é", &dir, None, false),
        PathCompletion::Multiple {
            common: "日本/é".to_owned(),
            candidates: vec!["日本/éa".to_owned(), "日本/éb".to_owned()],
        }
    );
    // `日` and `日本/` share their first char only.
    assert_eq!(
        complete_path("日", &dir, None, false),
        PathCompletion::Single("日本/".to_owned())
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn attach_picker_fuzzy_searches_and_blocks_non_attachable()
{
    let mut state = LauncherState::new(
        RecentStore::default(),
        PathBuf::from("/work"),
        None,
        Theme::monochrome(),
        &UNICODE,
    );
    assert_eq!(state.handle_key(alt('2')), LauncherAction::RefreshProcesses);
    state.set_processes(sample_processes());

    assert_eq!(state.filtered[0], 1);
    assert_eq!(state.filtered[2], 0, "system protected process sorts after attachable ones");

    for ch in "loop_counter".chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }
    assert_eq!(state.filtered.len(), 1);
    assert_eq!(
        state.handle_key(press(KeyCode::Enter)),
        LauncherAction::Submit(Choice::Attach(ProcessId::new(4200)))
    );

    state.filter.set("launchd");
    state.refilter_processes();
    assert_eq!(state.filtered.len(), 1);
    assert_eq!(state.handle_key(press(KeyCode::Enter)), LauncherAction::Redraw);
    assert!(
        state
            .banner
            .as_ref()
            .is_some_and(|b| b.error && b.text.contains("system protected"))
    );
}

/// Issue #1024: a `[system protected]` row with a path offers a re-signed launch of its
/// program (`Ctrl-O`); Enter's error and the row say so, and any other row refuses it.
#[test]
fn ctrl_o_on_a_system_protected_row_launches_a_resigned_copy()
{
    let mut state = LauncherState::new(
        RecentStore::default(),
        PathBuf::from("/work"),
        None,
        Theme::monochrome(),
        &UNICODE,
    );
    state.handle_key(alt('2'));
    state.set_processes(sample_processes());

    // The first row is attachable: Ctrl-O refuses it.
    assert_eq!(state.handle_key(ctrl('o')), LauncherAction::Redraw);
    assert!(
        state
            .banner
            .as_ref()
            .is_some_and(|b| b.error && b.text.contains("only of a [system protected] process")),
        "{:?}",
        state.banner
    );

    state.filter.set("launchd");
    state.refilter_processes();
    let screen = render_text(&state, 140, 24);
    assert!(
        screen.contains("[system protected] Ctrl-O: launch re-signed copy of /sbin/launchd"),
        "{screen}"
    );
    assert!(screen.contains("Ctrl-O launch re-signed copy"), "{screen}");

    assert_eq!(state.handle_key(press(KeyCode::Enter)), LauncherAction::Redraw);
    assert!(
        state
            .banner
            .as_ref()
            .is_some_and(|b| b.error && b.text.contains("Ctrl-O launches a re-signed copy")),
        "{:?}",
        state.banner
    );
    assert_eq!(
        state.handle_key(ctrl('o')),
        LauncherAction::Submit(Choice::Launch(LaunchRequest {
            program: PathBuf::from("/sbin/launchd"),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            resign: true,
            stdin_tty: false,
        }))
    );

    // Without a path there is nothing to copy.
    let mut pathless = sample_processes();
    pathless[0].path = None;
    state.set_processes(pathless);
    state.filter.set("launchd");
    state.refilter_processes();
    assert_eq!(state.handle_key(ctrl('o')), LauncherAction::Redraw);
    let screen = render_text(&state, 140, 24);
    assert!(!screen.contains("Ctrl-O: launch"), "{screen}");
    assert!(!screen.contains("Ctrl-O launch re-signed copy"), "{screen}");
}

#[test]
fn recent_store_persists_deduplicates_and_renders()
{
    let file = std::env::temp_dir().join(format!("ferros-recent-test-{}.json", std::process::id()));
    let _ = fs::remove_file(&file);

    let mut store = RecentStore::load(Some(file.clone()));
    store.record(RecentEntry {
        program: "/tmp/a".to_owned(),
        args: "--one".to_owned(),
        cwd: String::new(),
        env: String::new(),
        ..RecentEntry::default()
    });
    store.record(RecentEntry {
        program: "/tmp/b".to_owned(),
        args: String::new(),
        cwd: String::new(),
        env: String::new(),
        ..RecentEntry::default()
    });
    store.record(RecentEntry {
        program: "/tmp/a".to_owned(),
        args: "--one".to_owned(),
        cwd: String::new(),
        env: String::new(),
        ..RecentEntry::default()
    });

    let reloaded = RecentStore::load(Some(file.clone()));
    assert_eq!(reloaded.entries().len(), 2);
    assert_eq!(reloaded.entries()[0].program, "/tmp/a");
    assert_eq!(reloaded.entries()[1].program, "/tmp/b");

    let state = LauncherState::new(reloaded, PathBuf::from("/work"), None, Theme::monochrome(), &UNICODE);
    let screen = render_text(&state, 80, 24);
    assert!(screen.contains("[1 Launch]"), "{screen}");
    assert!(screen.contains("2 Attach"), "{screen}");
    assert!(screen.contains("/tmp/a  --one"), "{screen}");

    let _ = fs::remove_file(&file);
}

#[test]
fn render_attach_tab_and_too_small_screen()
{
    let mut state = LauncherState::new(
        RecentStore::default(),
        PathBuf::from("/work"),
        None,
        Theme::monochrome(),
        &UNICODE,
    );
    state.tab = Tab::Attach;
    state.set_processes(sample_processes());

    let screen = render_text(&state, 100, 24);
    assert!(screen.contains("[2 Attach]"), "{screen}");
    assert!(screen.contains("ferros-fixture-loop_counter"), "{screen}");
    assert!(screen.contains("[system protected]"), "{screen}");

    let tiny = render_text(&state, 40, 10);
    assert!(tiny.contains("terminal too small"), "{tiny}");
}

#[test]
fn a_relative_program_and_cwd_are_recorded_against_the_working_directory()
{
    let file = std::env::temp_dir().join(format!("ferros-recent-relative-{}.json", std::process::id()));
    let _ = fs::remove_file(&file);
    let mut state = LauncherState::new(
        RecentStore::load(Some(file.clone())),
        PathBuf::from("/work"),
        Some(PathBuf::from("/home/user")),
        Theme::monochrome(),
        &UNICODE,
    );
    for ch in "target/debug/app".chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }
    state.handle_key(press(KeyCode::Down));
    state.handle_key(press(KeyCode::Down));
    for ch in "./data".chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }
    state.record_launch();

    let reloaded = RecentStore::load(Some(file.clone()));
    let entry = &reloaded.entries()[0];
    assert_eq!(entry.program, "/work/target/debug/app");
    assert_eq!(entry.cwd, "/work/data");
    let _ = fs::remove_file(&file);

    let mut state = LauncherState::new(
        RecentStore::default(),
        PathBuf::from("/work"),
        None,
        Theme::monochrome(),
        &UNICODE,
    );
    for ch in "~/bin/app".chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }
    state.record_launch();
    assert_eq!(state.recent.entries()[0].program, "~/bin/app");
}

fn launcher(glyphs: &'static crate::tui::glyphs::Glyphs) -> LauncherState
{
    LauncherState::new(
        RecentStore::default(),
        PathBuf::from("/work"),
        None,
        Theme::monochrome(),
        glyphs,
    )
}

#[test]
fn ascii_glyphs_draw_no_unicode_in_any_hint_row()
{
    let mut state = launcher(&ASCII);
    let launch = render_text(&state, 120, 24);
    assert!(launch.is_ascii(), "{launch}");
    assert!(launch.contains("^v field"), "{launch}");

    state.tab = Tab::Attach;
    state.set_processes(sample_processes());
    let attach = render_text(&state, 120, 24);
    assert!(attach.is_ascii(), "{attach}");
    assert!(attach.contains("^v select"), "{attach}");

    let tiny = render_text(&state, 40, 10);
    assert!(tiny.is_ascii(), "{tiny}");

    let unicode = render_text(&launcher(&UNICODE), 120, 24);
    assert!(unicode.contains("↑↓ field"), "{unicode}");
}

#[test]
fn hints_advertise_shift_tab_which_switches_tabs()
{
    let mut state = launcher(&UNICODE);
    let launch = render_text(&state, 120, 24);
    assert!(launch.contains("Shift-Tab attach"), "{launch}");
    assert!(!launch.contains("Alt-2"), "{launch}");

    assert_eq!(state.handle_key(press(KeyCode::BackTab)), LauncherAction::RefreshProcesses);
    assert_eq!(state.tab, Tab::Attach);
    state.set_processes(sample_processes());
    let attach = render_text(&state, 120, 24);
    assert!(attach.contains("Shift-Tab launch"), "{attach}");
    assert!(!attach.contains("Alt-1"), "{attach}");

    assert_eq!(state.handle_key(press(KeyCode::BackTab)), LauncherAction::Redraw);
    assert_eq!(state.tab, Tab::Launch);
}

#[test]
fn a_start_error_wraps_and_shows_its_remedy()
{
    let mut state = launcher(&UNICODE);
    state.set_start_error(super::StartError {
        message: "task_for_pid was denied for /very/long/path/to/some/program: the debugger lacks the entitlement"
            .to_owned(),
        remedy: Some("Run `just doctor`, then sign ferros with the debugger entitlement.".to_owned()),
    });
    let screen = render_text(&state, 60, 20);
    assert!(screen.contains(" error: task_for_pid was denied"), "{screen}");
    assert!(screen.contains("lacks the\n  entitlement"), "{screen}");
    assert!(screen.contains(" hint: Run `just doctor`"), "{screen}");
    assert!(screen.contains("entitlement."), "{screen}");
    let rows: Vec<&str> = screen.lines().collect();
    let message = &rows[rows.len() - 6..rows.len() - 1];
    assert!(
        message[0].starts_with(" error: "),
        "five message rows above the hints: {screen}"
    );
    assert!(message.iter().all(|row| !row.contains('…')), "nothing is cut: {screen}");
    // The hints row stays last.
    assert!(rows[rows.len() - 1].starts_with(" Tab complete path"), "{screen}");

    // Past the row cap, the last row is cut with an ellipsis.
    state.set_start_error(super::StartError {
        message: "word ".repeat(80).trim_end().to_owned(),
        remedy: Some("try again".to_owned()),
    });
    let capped = render_text(&state, 60, 20);
    assert!(capped.contains("word…"), "{capped}");
    assert!(capped.contains(" hint: try again"), "the hint keeps its row: {capped}");
}

#[test]
fn the_too_small_screen_quits_on_q_or_esc_and_ignores_other_keys()
{
    let mut state = launcher(&UNICODE);
    let tiny = render_text(&state, 40, 10);
    assert!(tiny.contains("q or Esc quits"), "{tiny}");
    assert_eq!(state.handle_key(press(KeyCode::Char('x'))), LauncherAction::None);
    assert_eq!(state.handle_key(press(KeyCode::BackTab)), LauncherAction::None);
    assert_eq!(state.handle_key(press(KeyCode::Char('q'))), LauncherAction::Quit);
    assert_eq!(state.handle_key(press(KeyCode::Esc)), LauncherAction::Quit);

    // Full size again: `q` types into the Program field.
    render_text(&state, 100, 24);
    assert_eq!(state.handle_key(press(KeyCode::Char('q'))), LauncherAction::Redraw);
}

/// Type `text` into the focused field one key at a time.
fn type_text(state: &mut LauncherState, text: &str)
{
    for ch in text.chars() {
        state.handle_key(press(KeyCode::Char(ch)));
    }
}

#[test]
fn the_resign_and_stdin_toggles_flip_with_space_and_pass_through_to_the_launch()
{
    let mut state = launcher(&UNICODE);
    type_text(&mut state, "/bin/cat");
    // Program, Args, Cwd, Env, then the two toggles.
    for _ in 0..4 {
        state.handle_key(press(KeyCode::Down));
    }
    let screen = render_text(&state, 120, 24);
    assert!(screen.contains("[ ] Resign copy"), "{screen}");
    assert!(screen.contains("[ ] Interactive stdin"), "{screen}");
    assert!(screen.contains("Space toggle"), "{screen}");

    // Letters are not typed into a toggle; Space flips it.
    assert_eq!(state.handle_key(press(KeyCode::Char('x'))), LauncherAction::None);
    assert_eq!(state.handle_key(press(KeyCode::Char(' '))), LauncherAction::Redraw);
    state.handle_key(press(KeyCode::Tab));
    state.handle_key(press(KeyCode::Char(' ')));
    let screen = render_text(&state, 120, 24);
    assert!(screen.contains("[x] Resign copy"), "{screen}");
    assert!(screen.contains("[x] Interactive stdin"), "{screen}");

    assert_eq!(
        state.handle_key(press(KeyCode::Enter)),
        LauncherAction::Submit(Choice::Launch(LaunchRequest {
            program: PathBuf::from("/bin/cat"),
            args: Vec::new(),
            cwd: None,
            env: Vec::new(),
            resign: true,
            stdin_tty: true,
        }))
    );

    // Space again turns the focused toggle back off.
    state.handle_key(press(KeyCode::Char(' ')));
    let LauncherAction::Submit(Choice::Launch(request)) = state.handle_key(press(KeyCode::Enter)) else {
        panic!("Enter launches");
    };
    assert!(request.resign && !request.stdin_tty, "{request:?}");
}

#[test]
fn clicking_a_toggle_flips_it()
{
    use crossterm::event::{Event, MouseButton, MouseEvent, MouseEventKind};

    let mut state = launcher(&UNICODE);
    let screen = render_text(&state, 120, 24);
    let (row, line) = screen
        .lines()
        .enumerate()
        .find(|(_, line)| line.contains("Interactive stdin"))
        .expect("options row");
    let column = line[..line.find("Interactive stdin").expect("label")].chars().count();
    let click = Event::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: u16::try_from(column).expect("column"),
        row: u16::try_from(row).expect("row"),
        modifiers: KeyModifiers::NONE,
    });
    assert_eq!(state.handle_event(click), LauncherAction::Redraw);
    let screen = render_text(&state, 120, 24);
    assert!(screen.contains("[x] Interactive stdin"), "{screen}");
    assert!(screen.contains("[ ] Resign copy"), "{screen}");
}

#[test]
fn recent_launches_remember_and_restore_the_toggles()
{
    let file = std::env::temp_dir().join(format!("ferros-recent-toggles-{}.json", std::process::id()));
    let _ = fs::remove_file(&file);
    let mut state = LauncherState::new(
        RecentStore::load(Some(file.clone())),
        PathBuf::from("/work"),
        None,
        Theme::monochrome(),
        &UNICODE,
    );
    type_text(&mut state, "/bin/cat");
    for _ in 0..5 {
        state.handle_key(press(KeyCode::Down));
    }
    state.handle_key(press(KeyCode::Char(' ')));
    state.record_launch();

    let text = fs::read_to_string(&file).expect("recent.json");
    assert!(text.contains("\"stdin_tty\": true"), "{text}");
    assert!(!text.contains("resign"), "an off toggle is not written: {text}");

    let mut state = LauncherState::new(
        RecentStore::load(Some(file.clone())),
        PathBuf::from("/work"),
        None,
        Theme::monochrome(),
        &UNICODE,
    );
    let screen = render_text(&state, 120, 24);
    assert!(screen.contains("/bin/cat  [--stdin tty]"), "{screen}");
    // Up from Program focuses the recent list; Enter fills the form from it and launches.
    state.handle_key(press(KeyCode::Up));
    let LauncherAction::Submit(Choice::Launch(request)) = state.handle_key(press(KeyCode::Enter)) else {
        panic!("Enter launches the recent entry");
    };
    assert!(request.stdin_tty && !request.resign, "{request:?}");
    let _ = fs::remove_file(&file);
}

#[test]
fn a_recent_file_without_the_toggles_loads_with_them_off()
{
    let file = std::env::temp_dir().join(format!("ferros-recent-old-{}.json", std::process::id()));
    fs::write(&file, r#"[{"program": "/bin/ls", "args": "-l"}]"#).expect("write");
    let store = RecentStore::load(Some(file.clone()));
    let _ = fs::remove_file(&file);
    assert_eq!(
        store.entries(),
        [RecentEntry {
            program: "/bin/ls".to_owned(),
            args: "-l".to_owned(),
            ..RecentEntry::default()
        }]
    );
}

#[test]
fn a_starting_target_shows_a_spinner_and_waits_on_input()
{
    let mut state = launcher(&ASCII);
    let request = LaunchRequest {
        program: PathBuf::from("/usr/bin/true"),
        args: Vec::new(),
        cwd: None,
        env: Vec::new(),
        resign: true,
        stdin_tty: false,
    };
    state.begin_starting(Choice::Launch(request.clone()).progress_label());
    assert!(state.is_starting());
    let screen = render_text(&state, 120, 24);
    assert!(
        screen.contains("| Re-signing a copy of /usr/bin/true and starting it..."),
        "{screen}"
    );
    assert!(screen.contains("Developer Tools access"), "{screen}");
    assert!(screen.contains("please wait"), "{screen}");

    state.tick_starting();
    let screen = render_text(&state, 120, 24);
    assert!(screen.contains("/ Re-signing"), "the spinner advances: {screen}");

    // Typing and Enter wait; Ctrl-C and Esc ask to quit.
    assert_eq!(state.handle_key(press(KeyCode::Char('a'))), LauncherAction::None);
    assert_eq!(state.handle_key(press(KeyCode::Enter)), LauncherAction::None);
    assert_eq!(state.handle_key(ctrl('c')), LauncherAction::Quit);
    assert_eq!(state.handle_key(press(KeyCode::Esc)), LauncherAction::Quit);
    assert_eq!(state.handle_key(ctrl('l')), LauncherAction::Clear);
    let screen = render_text(&state, 120, 24);
    assert!(!screen.contains("/usr/bin/truea"), "{screen}");

    state.defer_quit();
    let screen = render_text(&state, 120, 24);
    assert!(screen.contains("quitting once the start returns"), "{screen}");
    assert!(state.finish_starting(), "the deferred quit is reported");
    assert!(!state.is_starting());

    let plain = LaunchRequest {
        resign: false,
        ..request
    };
    assert_eq!(plain.progress_label(), "Starting /usr/bin/true...");
    assert_eq!(
        Choice::Attach(ProcessId::new(42)).progress_label(),
        "Attaching to process 42..."
    );
    state.begin_starting(plain.progress_label());
    assert!(!state.finish_starting(), "no quit was asked for");
}
