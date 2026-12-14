use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::ResumeMode;
use ratatui::style::Color;

use super::*;
use crate::tui::ConfigSource;
use crate::tui::help::HelpOverlay;
use crate::tui::keymap::Action;
use crate::tui::layout::SizeClass;
use crate::tui::msg::{Cmd, Msg};
use crate::tui::pane::PaneId;
use crate::tui::state::{AppState, RunState};
use crate::tui::test_util::{MAIN_THREAD, breakpoint_stop, key, render, text};
use crate::tui::theme::Role;

/// The real panes' keys.
fn pane_keys() -> Vec<(PaneId, &'static [crate::tui::pane::Help])>
{
    AppState::new("launched").pane_keys()
}

/// The `[tui]` tables of the config file `text`, built against `panes`, or the errors that
/// keep them from being used.
fn parse(text: &str, panes: PaneKeys<'_>) -> Result<Config, Vec<String>>
{
    let (config, errors) = crate::config::parse(text, None);
    let errors = crate::config::section_errors(&errors, "tui");
    if !errors.is_empty() {
        return Err(errors);
    }
    config.tui.build(panes)
}

fn parse_ok(text: &str) -> Config
{
    parse(text, &pane_keys()).unwrap_or_else(|errors| panic!("{errors:?}"))
}

fn parse_err(text: &str) -> Vec<String>
{
    parse(text, &pane_keys()).expect_err("an invalid file")
}

/// A config file in a fresh directory of its own, removed on drop.
struct File
{
    dir: PathBuf,
    path: PathBuf,
}

impl File
{
    fn new(name: &str, text: &str) -> Self
    {
        let dir = std::env::temp_dir().join(format!("ferros-tui-config-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("config.toml");
        std::fs::write(&path, text).expect("write config");
        Self { dir, path }
    }

    fn write(&self, text: &str)
    {
        std::fs::write(&self.path, text).expect("write config");
    }
}

impl Drop for File
{
    fn drop(&mut self)
    {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Start with the file at `path` as the TUI does: read by the shared loader, then applied.
fn start(state: &mut AppState, path: &std::path::Path, no_mouse: bool) -> Option<ConfigError>
{
    let (config, errors, _) = crate::config::load(path, None);
    let source = ConfigSource {
        path: Some(path.to_owned()),
        home: None,
        no_mouse,
    };
    state.load_config(source, &config.tui, crate::config::section_errors(&errors, "tui"))
}

fn stopped(path: &File) -> (AppState, Option<ConfigError>)
{
    let mut state = AppState::new("launched");
    let error = start(&mut state, &path.path, false);
    state.update(Msg::Engine(breakpoint_stop(1, MAIN_THREAD)));
    assert_eq!(state.model.run, RunState::Stopped);
    (state, error)
}

fn press(c: char) -> KeyEvent
{
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

#[test]
fn an_empty_file_is_the_defaults()
{
    assert_eq!(parse_ok(""), Config::default());
}

#[test]
fn every_setting_is_read()
{
    let text = r#"
        default_ui = "tui"
        [tui]
        layout = "narrow"
        mouse = false
        output_colors = false
        color = "never"
        ascii = true

        [tui.keys]
        step_over = ["N", "F10"]
        continue = "Ctrl-G"

        [tui.theme]
        error = "light_blue"
        current_line = "default"
        "#;
    let (file, errors) = crate::config::parse(text, None);
    assert_eq!(errors, Vec::<String>::new());
    assert_eq!(file.tui.color, Some(ColorChoice::Never));
    assert_eq!(file.tui.ascii, Some(true));
    let config = parse_ok(text);
    assert_eq!(config.layout, Some(LayoutChoice::Fixed(SizeClass::Narrow)));
    assert_eq!(config.mouse, Some(false));
    assert_eq!(config.output_colors, Some(false));
    assert_eq!(
        config.colors,
        vec![(Role::Error, Color::LightBlue), (Role::CurrentLine, Color::Reset)]
    );
    let keymap = &config.keymap;
    assert_eq!(keymap.global(press('N')), Some(Action::StepOver));
    assert_eq!(
        keymap.global(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::SHIFT)),
        Some(Action::StepOver),
        "the terminal reports Shift with a capital"
    );
    assert_eq!(keymap.global(KeyEvent::from(KeyCode::F(10))), Some(Action::StepOver));
    assert_eq!(keymap.global(press('n')), None, "a rebound action loses its default keys");
    assert_eq!(
        keymap.global(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::CONTROL)),
        Some(Action::Continue)
    );
    assert_eq!(keymap.global(press('c')), None);
    assert_eq!(keymap.global(KeyEvent::from(KeyCode::F(5))), None);
    assert_eq!(keymap.global(press('s')), Some(Action::StepInto), "other actions keep theirs");
    assert_eq!(keymap.help(Action::StepOver).keys, "N/F10");
    assert_eq!(keymap.help(Action::Continue).keys, "Ctrl-G");
    assert_eq!(keymap.help(Action::StepInto).keys, "s/F11");
}

/// The issue's case: `n` rebound to `j`, which every list pane uses to move down. Global keys
/// win, so the pane would lose it; the error names both.
#[test]
fn rebinding_next_to_a_pane_key_reports_both_bindings()
{
    let errors = parse_err("[tui.keys]\nstep_over = 'j'\n");
    assert_eq!(errors.len(), 1, "{errors:?}");
    let error = &errors[0];
    assert!(error.contains("j is bound to both step_over and"), "{error}");
    assert!(error.contains("Source"), "{error}");
    assert!(error.contains("Variables"), "{error}");
}

#[test]
fn a_key_bound_to_two_actions_reports_both()
{
    let errors = parse_err("[tui.keys]\nstep_over = 'x2'\n");
    assert!(errors[0].contains("unknown key 'x2'"), "{errors:?}");

    let errors = parse_err("[tui.keys]\nstep_over = 'C'\ncontinue = 'C'\n");
    assert_eq!(errors, ["tui.keys: C is bound to both continue and step_over"]);

    // `c` is still continue's default key.
    let errors = parse_err("[tui.keys]\nstep_over = 'c'\n");
    assert_eq!(errors, ["tui.keys: c is bound to both step_over and continue (default key)"]);
    // Unless continue is rebound too.
    let config = parse_ok("[tui.keys]\nstep_over = 'c'\ncontinue = 'C'\n");
    assert_eq!(config.keymap.global(press('c')), Some(Action::StepOver));

    let errors = parse_err("[tui.keys]\ncontinue = 'PgDn'\n");
    assert_eq!(
        errors,
        ["tui.keys: PgDn is bound to both continue and 'page down' in the panes"]
    );

    let errors = parse_err("[tui.keys]\nzoom = '3'\n");
    assert_eq!(errors, ["tui.keys: 3 is bound to both zoom and focus pane 3 (default key)"]);
}

#[test]
fn keys_that_always_work_cannot_be_rebound()
{
    for name in ["interrupt", "redraw", "suspend", "back"] {
        let errors = parse_err(&format!("[tui.keys]\n{name} = 'X'\n"));
        assert!(errors[0].contains("cannot be rebound"), "{name}: {errors:?}");
    }
    let errors = parse_err("[tui.keys]\nquit = 'Ctrl-C'\n");
    assert!(errors[0].contains("interrupt (default key)"), "{errors:?}");
}

#[test]
fn bad_values_and_unknown_keys_are_each_reported()
{
    let errors = parse_err(
        r##"
        [tui]
        colour = "red"
        layout = "huge"
        mouse = "yes"
        color = "sometimes"
        ascii = 1
        [tui.keys]
        jump = "J"
        quit = []
        help = 3
        [tui.theme]
        error = "#ff0000"
        border = "red"
        "##,
    );
    let all = errors.join("\n");
    for needle in [
        "tui.colour: unknown key; the keys of [tui] are layout, mouse",
        "tui.layout: unknown value 'huge'",
        "tui.mouse: expected true or false, found string",
        "tui.color: unknown value 'sometimes': use auto, always or never",
        "tui.ascii: expected true or false, found integer",
        "tui.keys.jump: unknown action",
        "tui.keys.quit: needs at least one key",
        "tui.keys.help: expected a key or a list of keys, found integer",
        "tui.theme.error: unknown color '#ff0000'",
        "tui.theme.border: unknown role",
    ] {
        assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
    }
}

#[test]
fn errors_come_in_file_order()
{
    let errors = parse_err("[tui]\nmouse = 1\nlayout = 'huge'\n");
    assert!(errors[0].starts_with("tui.mouse:"), "{errors:?}");
    assert!(errors[1].starts_with("tui.layout:"), "{errors:?}");
}

#[test]
fn a_syntax_error_says_where_on_one_line()
{
    let errors = parse_err("[tui]\nlayout = \n");
    assert_eq!(errors.len(), 1);
    assert!(errors[0].contains("line 2"), "{errors:?}");
    assert!(!errors[0].contains('\n'), "{errors:?}");
}

#[test]
fn key_names_parse_and_print_the_way_the_help_overlay_shows_keys()
{
    for (text, label) in [
        ("j", "j"),
        ("J", "J"),
        ("S-j", "J"),
        ("Ctrl-g", "Ctrl-G"),
        ("C-G", "Ctrl-G"),
        ("Alt-x", "Alt-x"),
        ("F10", "F10"),
        ("S-F11", "S-F11"),
        ("S-Tab", "S-Tab"),
        ("space", "Space"),
        ("pgdn", "PgDn"),
        ("-", "-"),
        ("Ctrl--", "Ctrl--"),
    ] {
        assert_eq!(Key::parse(text).map(Key::label).as_deref(), Ok(label), "{text}");
    }
    for bad in ["", "F25", "Hyper-x", "jj"] {
        assert!(Key::parse(bad).is_err(), "{bad}");
    }
    let event = KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT);
    assert_eq!(Key::from_event(event), Key::parse("S-Tab").expect("key"));
}

#[test]
fn an_invalid_file_starts_with_the_defaults_and_shows_the_error_on_the_message_line()
{
    let file = File::new(
        "invalid",
        "[tui]\nmouse = false\nlayout = 'narrow'\n[tui.keys]\nstep_over = 'j'\n",
    );
    let (state, error) = stopped(&file);
    let error = error.expect("an error");
    assert!(error.to_string().contains("j is bound to both"), "{error}");
    // Nothing of the file is used, not even its valid lines.
    assert!(state.mouse);
    assert_eq!(state.layout.choice, LayoutChoice::Auto);
    assert_eq!(state.keymap.global(press('n')), Some(Action::StepOver));
    let message = state.message.as_ref().expect("message line");
    assert!(message.text.starts_with("error: config "), "{}", message.text);
    assert!(message.text.contains("j is bound to both step_over"), "{}", message.text);
    assert!(message.text.ends_with("; [tui] uses its defaults"), "{}", message.text);
    let screen = text(&render(&state, 200, 50));
    assert!(screen.contains("error: config "), "{screen}");
}

#[test]
fn a_missing_file_is_the_defaults_without_a_message()
{
    let file = File::new("missing", "");
    std::fs::remove_file(&file.path).expect("remove");
    let (state, error) = stopped(&file);
    assert_eq!(error, None);
    assert_eq!(state.message, None);
    assert!(state.mouse);
}

#[test]
fn a_valid_file_rebinds_keys_and_sets_the_layout_mouse_and_colors()
{
    let file = File::new(
        "valid",
        "[tui]\nlayout = 'narrow'\nmouse = false\n[tui.keys]\nstep_over = 'N'\n[tui.theme]\nfocus = 'green'\n",
    );
    let (mut state, error) = stopped(&file);
    assert_eq!(error, None);
    assert!(!state.mouse);
    assert_eq!(state.layout.choice, LayoutChoice::Fixed(SizeClass::Narrow));
    assert_eq!(state.theme.style(Role::Focus).fg, Some(Color::Green));
    assert_eq!(state.update(key(KeyCode::Char('n'))), Vec::<Cmd>::new(), "n no longer steps");
    let cmds = state.update(key(KeyCode::Char('N')));
    assert!(
        cmds.iter()
            .any(|cmd| matches!(cmd, Cmd::Resume(ResumeMode::StepOver | ResumeMode::StepOverThread(_)))),
        "{cmds:?}"
    );
}

#[test]
fn output_colors_false_starts_with_plain_output_and_reload_restores_the_default()
{
    let file = File::new("output-colors", "[tui]\noutput_colors = false\n");
    let (mut state, error) = stopped(&file);
    assert_eq!(error, None);
    assert!(state.model.plain_output);
    file.write("");
    run_line(&mut state, "config reload");
    assert!(!state.model.plain_output);
    assert_eq!(
        parse("[tui]\noutput_colors = 'yes'", &[]),
        Err(vec!["tui.output_colors: expected true or false, found string".to_owned()])
    );
}

#[test]
fn no_mouse_wins_over_the_file()
{
    let file = File::new("no-mouse", "[tui]\nmouse = true\n");
    let mut state = AppState::new("launched");
    assert_eq!(start(&mut state, &file.path, true), None);
    assert!(!state.mouse);
}

#[test]
fn the_help_overlay_shows_rebound_keys()
{
    let file = File::new("help", "[tui.keys]\nstep_over = ['N', 'F10']\nquit = 'Q'\n");
    let (mut state, error) = stopped(&file);
    assert_eq!(error, None);
    state.help = Some(HelpOverlay::new(state.focus));
    let screen = text(&render(&state, 200, 50));
    assert!(screen.contains("N/F10"), "{screen}");
    assert!(!screen.contains("n/F10"), "{screen}");
    assert!(
        screen.lines().any(|line| line.contains(" Q ") && line.contains("quit")),
        "{screen}"
    );
    // The hints line too.
    state.help = None;
    let screen = text(&render(&state, 200, 50));
    assert!(screen.contains("N/F10 next"), "{screen}");
}

#[test]
fn config_reload_uses_the_new_file_and_a_bad_one_changes_nothing()
{
    let file = File::new("reload", "[tui.keys]\nstep_over = 'N'\n");
    let (mut state, _) = stopped(&file);
    file.write("[tui]\nlayout = 'compact'\n");
    run_line(&mut state, "config reload");
    assert_eq!(state.layout.choice, LayoutChoice::Fixed(SizeClass::Compact));
    assert_eq!(state.keymap.global(press('n')), Some(Action::StepOver), "back to the default");
    let message = state.message.as_ref().expect("message");
    assert!(message.text.contains("config: reloaded"), "{}", message.text);

    file.write("[tui]\nlayout = 'huge'\n");
    run_line(&mut state, "config reload");
    assert_eq!(state.layout.choice, LayoutChoice::Fixed(SizeClass::Compact), "unchanged");
    let message = state.message.as_ref().expect("message");
    assert!(message.text.contains("unknown value 'huge'"), "{}", message.text);
    assert!(message.text.contains("nothing changed"), "{}", message.text);

    std::fs::remove_file(&file.path).expect("remove");
    run_line(&mut state, "config reload");
    assert_eq!(state.layout.choice, LayoutChoice::Auto);
}

#[test]
fn config_path_shows_the_file()
{
    let file = File::new("path", "");
    let (mut state, _) = stopped(&file);
    let console = char::from(b'0' + PaneId::Console.number());
    state.update(key(KeyCode::Char(console)));
    run_line(&mut state, "config path");
    let console = text(&render(&state, 200, 50));
    assert!(console.contains("config: /"), "{console}");
    run_line(&mut state, "config nonsense");
    let console = text(&render(&state, 200, 50));
    assert!(console.contains("usage: config path|reload"), "{console}");
}

/// Type `line` on the `:` line and run it.
fn run_line(state: &mut AppState, line: &str)
{
    state.update(key(KeyCode::Char(':')));
    for c in line.chars() {
        state.update(key(KeyCode::Char(c)));
    }
    state.update(key(KeyCode::Enter));
}

#[test]
fn the_history_overlay_closes_on_the_rebound_history_key()
{
    let file = File::new("history", "[tui.keys]\nhistory = 'Y'\nquit = 'Q'\n");
    let (mut state, error) = stopped(&file);
    assert_eq!(error, None);
    state.update(key(KeyCode::Char('Y')));
    assert!(state.stops.is_open());
    state.update(key(KeyCode::Char('q')));
    assert!(state.stops.is_open(), "q is no longer quit");
    state.update(key(KeyCode::Char('Y')));
    assert!(!state.stops.is_open());
    state.update(key(KeyCode::Char('Y')));
    state.update(key(KeyCode::Char('Q')));
    assert!(!state.stops.is_open());
}

#[test]
fn reload_ignores_errors_in_other_tables_and_a_syntax_error_changes_nothing()
{
    let file = File::new("other-tables", "[tui]\nlayout = 'narrow'\n");
    let (mut state, _) = stopped(&file);
    file.write("[tui]\nlayout = 'compact'\n[log]\nlevel = 'loud'\nbogus = 1\n");
    run_line(&mut state, "config reload");
    assert_eq!(
        state.layout.choice,
        LayoutChoice::Fixed(SizeClass::Compact),
        "[log]'s errors stay in [log]"
    );
    file.write("[tui]\nlayout = \n");
    run_line(&mut state, "config reload");
    assert_eq!(
        state.layout.choice,
        LayoutChoice::Fixed(SizeClass::Compact),
        "not TOML: unchanged"
    );
    let message = state.message.as_ref().expect("message");
    assert!(message.text.contains("TOML parse error"), "{}", message.text);
}

#[test]
fn an_error_in_another_table_leaves_tui_in_use_at_start()
{
    let file = File::new(
        "start-other",
        "bogus = 1\n[tui]\nmouse = false\n[session]\nstep_filter = 'all'\n",
    );
    let (state, error) = stopped(&file);
    assert_eq!(error, None);
    assert!(!state.mouse);
}
