//! T1 tests of the `:` line editor: editing, history and completion.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::*;

fn press(line: &mut CommandLine, history: &History, code: KeyCode) -> Edit
{
    line.key(KeyEvent::new(code, KeyModifiers::NONE), history)
}

fn press_with(line: &mut CommandLine, history: &History, code: KeyCode, modifiers: KeyModifiers) -> Edit
{
    line.key(KeyEvent::new(code, modifiers), history)
}

fn typed(text: &str) -> (CommandLine, History)
{
    let history = History::in_memory();
    let mut line = CommandLine::new();
    for c in text.chars() {
        press(&mut line, &history, KeyCode::Char(c));
    }
    (line, history)
}

/// A history file of this test alone, removed first.
fn history_file(name: &str) -> PathBuf
{
    let path = std::env::temp_dir().join(format!("ferros-tui-history-{name}-{}", std::process::id()));
    let _ = std::fs::remove_file(&path);
    path
}

// ---- editing ----

#[test]
fn characters_insert_at_the_cursor_and_the_cursor_moves()
{
    let (mut line, history) = typed("prit");
    press(&mut line, &history, KeyCode::Left);
    press(&mut line, &history, KeyCode::Char('n'));
    assert_eq!((line.text(), line.cursor()), ("print", 4));
    press(&mut line, &history, KeyCode::Home);
    assert_eq!(line.cursor(), 0);
    press(&mut line, &history, KeyCode::End);
    assert_eq!(line.cursor(), 5);
    press_with(&mut line, &history, KeyCode::Char('a'), KeyModifiers::CONTROL);
    assert_eq!(line.cursor(), 0);
    press_with(&mut line, &history, KeyCode::Char('e'), KeyModifiers::CONTROL);
    assert_eq!(line.cursor(), 5);
    press(&mut line, &history, KeyCode::Right);
    assert_eq!(line.cursor(), 5, "Right stops at the end");
}

#[test]
fn backspace_and_delete_remove_one_character_on_either_side()
{
    let (mut line, history) = typed("abc");
    press(&mut line, &history, KeyCode::Left);
    press(&mut line, &history, KeyCode::Backspace);
    assert_eq!((line.text(), line.cursor()), ("ac", 1));
    press(&mut line, &history, KeyCode::Delete);
    assert_eq!((line.text(), line.cursor()), ("a", 1));
    press(&mut line, &history, KeyCode::Delete);
    assert_eq!(line.text(), "a", "Delete at the end does nothing");
}

#[test]
fn multibyte_characters_are_edited_whole()
{
    let (mut line, history) = typed("p é");
    press(&mut line, &history, KeyCode::Left);
    assert_eq!(line.cursor(), 2);
    press(&mut line, &history, KeyCode::Delete);
    assert_eq!(line.text(), "p ");
}

#[test]
fn word_moves_and_deletes_step_over_multibyte_words()
{
    let (mut line, history) = typed("p 日本 é");
    press_with(&mut line, &history, KeyCode::Left, KeyModifiers::CONTROL);
    assert_eq!(line.cursor(), "p 日本 ".len());
    press_with(&mut line, &history, KeyCode::Left, KeyModifiers::ALT);
    assert_eq!(line.cursor(), "p ".len());
    press(&mut line, &history, KeyCode::Right);
    assert_eq!(line.cursor(), "p 日".len());
    press_with(&mut line, &history, KeyCode::Right, KeyModifiers::CONTROL);
    assert_eq!(line.cursor(), "p 日本".len());
    press(&mut line, &history, KeyCode::End);
    press_with(&mut line, &history, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!(line.text(), "p 日本 ");
}

#[test]
fn a_cursor_inside_a_char_moves_without_panicking()
{
    let mut line = CommandLine::with_text("é日");
    // Never set by the editor itself; a stray offset counts the whole line as before it.
    line.cursor = 1;
    assert_eq!(line.halves(), ("é日", ""));
    assert_eq!(line.char_left(), "é".len());
    assert_eq!(line.char_right(), 1);
    assert_eq!(line.word_left(), 0);
    assert_eq!(line.word_right(), line.text().len());
}

#[test]
fn word_moves_and_deletes_skip_spaces_then_a_word()
{
    let (mut line, history) = typed("print  foo.bar");
    press_with(&mut line, &history, KeyCode::Char('w'), KeyModifiers::CONTROL);
    assert_eq!((line.text(), line.cursor()), ("print  ", 7));
    press_with(&mut line, &history, KeyCode::Backspace, KeyModifiers::ALT);
    assert_eq!(line.text(), "", "Alt-Backspace deletes the spaces and the word before");

    let (mut line, history) = typed("break main.rs:20 if x");
    press_with(&mut line, &history, KeyCode::Left, KeyModifiers::CONTROL);
    press_with(&mut line, &history, KeyCode::Char('b'), KeyModifiers::ALT);
    assert_eq!(line.cursor(), "break main.rs:20 ".len());
    press_with(&mut line, &history, KeyCode::Right, KeyModifiers::CONTROL);
    assert_eq!(line.cursor(), "break main.rs:20 if".len());
    press(&mut line, &history, KeyCode::Home);
    press_with(&mut line, &history, KeyCode::Char('f'), KeyModifiers::ALT);
    assert_eq!(line.cursor(), "break".len());
    press_with(&mut line, &history, KeyCode::Char('d'), KeyModifiers::ALT);
    assert_eq!(
        line.text(),
        "break if x",
        "Alt-D deletes the spaces and the word after the cursor"
    );
}

#[test]
fn ctrl_u_and_ctrl_k_delete_before_and_after_the_cursor()
{
    let (mut line, history) = typed("print x");
    press(&mut line, &history, KeyCode::Left);
    press_with(&mut line, &history, KeyCode::Char('k'), KeyModifiers::CONTROL);
    assert_eq!(line.text(), "print ");
    press(&mut line, &history, KeyCode::Left);
    press_with(&mut line, &history, KeyCode::Char('u'), KeyModifiers::CONTROL);
    assert_eq!((line.text(), line.cursor()), (" ", 0));
}

#[test]
fn enter_runs_esc_cancels_and_backspace_on_an_empty_line_cancels()
{
    let (mut line, history) = typed("bt");
    assert_eq!(press(&mut line, &history, KeyCode::Enter), Edit::Run("bt".to_owned()));
    let (mut line, history) = typed("bt");
    assert_eq!(press(&mut line, &history, KeyCode::Esc), Edit::Cancel);
    let (mut line, history) = typed("b");
    assert_eq!(press(&mut line, &history, KeyCode::Backspace), Edit::Edited);
    assert_eq!(press(&mut line, &history, KeyCode::Backspace), Edit::Cancel);
}

// ---- history ----

#[test]
fn up_and_down_walk_the_history_and_down_past_the_newest_restores_the_draft()
{
    let mut history = History::in_memory();
    history.add("print x");
    history.add("bt");
    history.add("   ");
    assert_eq!(history.len(), 2, "a blank line is not kept");

    let mut line = CommandLine::new();
    press(&mut line, &history, KeyCode::Char('n'));
    press(&mut line, &history, KeyCode::Up);
    assert_eq!((line.text(), line.cursor()), ("bt", 2));
    press_with(&mut line, &history, KeyCode::Char('p'), KeyModifiers::CONTROL);
    assert_eq!(line.text(), "print x");
    press(&mut line, &history, KeyCode::Up);
    assert_eq!(line.text(), "print x", "Up stops at the oldest");
    press(&mut line, &history, KeyCode::Down);
    assert_eq!(line.text(), "bt");
    press_with(&mut line, &history, KeyCode::Char('n'), KeyModifiers::CONTROL);
    assert_eq!(line.text(), "n", "the typed line comes back");
    press(&mut line, &history, KeyCode::Down);
    assert_eq!(line.text(), "n");
}

#[test]
fn up_on_an_empty_history_does_nothing()
{
    let (mut line, history) = typed("c");
    press(&mut line, &history, KeyCode::Up);
    assert_eq!(line.text(), "c");
}

#[test]
fn a_line_the_tui_ran_is_in_the_repl_history_file()
{
    let path = history_file("tui-to-repl");
    let mut history = History::load(Some(path.clone()));
    history.add("break main.rs:20");
    history.add("continue");

    // What the REPL's editor does at start (`repl::editor`).
    let mut editor = rustyline::DefaultEditor::new().expect("editor");
    editor.load_history(&path).expect("the TUI wrote the file");
    let entries: Vec<&String> = editor.history().iter().collect();
    assert_eq!(entries, ["break main.rs:20", "continue"]);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_line_the_repl_ran_is_in_the_tui_history()
{
    let path = history_file("repl-to-tui");
    // What the REPL's editor does on a line and at the end (`Input::next`, `Input::finish`).
    let mut editor = rustyline::DefaultEditor::new().expect("editor");
    editor.add_history_entry("print counter").expect("add");
    editor.save_history(&path).expect("save");

    let mut history = History::load(Some(path.clone()));
    assert_eq!(history.get(0), Some("print counter"));
    let mut line = CommandLine::new();
    press(&mut line, &history, KeyCode::Up);
    assert_eq!(line.text(), "print counter");

    // And a TUI line added after keeps the REPL's.
    history.add("bt");
    let mut editor = rustyline::DefaultEditor::new().expect("editor");
    editor.load_history(&path).expect("load");
    assert_eq!(editor.history().len(), 2);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn a_missing_history_file_is_an_empty_history()
{
    let path = history_file("missing");
    let history = History::load(Some(path));
    assert_eq!(history.len(), 0);
    assert_eq!(history.get(0), None);
}

// ---- completion ----

#[test]
fn tab_completes_br_to_break()
{
    let (mut line, history) = typed("br");
    assert_eq!(press(&mut line, &history, KeyCode::Tab), Edit::Edited);
    assert_eq!((line.text(), line.cursor()), ("break", 5));
}

#[test]
fn a_single_match_completes_the_name_and_adds_a_space()
{
    let (mut line, history) = typed("backt");
    press(&mut line, &history, KeyCode::Tab);
    assert_eq!((line.text(), line.cursor()), ("backtrace ", 10));
}

#[test]
fn aliases_complete_too()
{
    let (mut line, history) = typed("info-b");
    press(&mut line, &history, KeyCode::Tab);
    assert_eq!(line.text(), "info-breakpoints ");
}

#[test]
fn tab_does_not_complete_arguments_or_unknown_names_or_type_a_tab()
{
    let (mut line, history) = typed("print br");
    press(&mut line, &history, KeyCode::Tab);
    assert_eq!(line.text(), "print br");
    let (mut line, history) = typed("zzz");
    press(&mut line, &history, KeyCode::Tab);
    assert_eq!(line.text(), "zzz");
}

#[test]
fn tab_completes_before_non_ascii_arguments()
{
    let (mut line, history) = typed("br é");
    for _ in 0.." é".chars().count() {
        press(&mut line, &history, KeyCode::Left);
    }
    press(&mut line, &history, KeyCode::Tab);
    assert_eq!((line.text(), line.cursor()), ("break é", "break".len()));
}

#[test]
fn tab_after_a_non_ascii_word_completes_nothing()
{
    let (mut line, history) = typed("é");
    press(&mut line, &history, KeyCode::Tab);
    assert_eq!((line.text(), line.cursor()), ("é", "é".len()));
}

#[test]
fn common_prefix_ends_on_a_char_boundary()
{
    assert_eq!(common_prefix(&[]), None);
    assert_eq!(common_prefix(&["日本語", "日本人", "日"]), Some("日"));
    assert_eq!(common_prefix(&["é", "e"]), Some(""));
    // `è` and `é` share their first UTF-8 byte but no char.
    assert_eq!(common_prefix(&["aè", "aé"]), Some("a"));
    assert_eq!(common_prefix(&["break", "breakpoints"]), Some("break"));
}

#[test]
fn tab_inside_a_word_does_nothing()
{
    let (mut line, history) = typed("brx");
    press(&mut line, &history, KeyCode::Left);
    press(&mut line, &history, KeyCode::Tab);
    assert_eq!(line.text(), "brx");
}

#[test]
fn command_names_lists_names_and_aliases_from_the_registry()
{
    assert_eq!(command_names("br"), ["break", "breakpoints"]);
    assert!(command_names("").contains(&"bt"));
    assert_eq!(common_prefix(&["break", "breakpoints"]), Some("break"));
    assert_eq!(common_prefix(&[]), None);
}
