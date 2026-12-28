//! Unit tests of the command line in `main.rs`.

use super::*;

#[test]
fn a_refused_attach_suggests_launch_and_a_refused_launch_suggests_resign()
{
    let denied = ferros_core::DebuggerError::PermissionDenied("no".into());
    let hint = start_error_hint(&denied, false, true).expect("attach hint");
    assert!(hint.contains("ferros launch <program>"), "{hint}");
    let hint = start_error_hint(&denied, true, true).expect("launch hint");
    assert!(hint.contains("ferros launch --resign <program>"), "{hint}");
    let other = ferros_core::DebuggerError::InvalidArgument("x".into());
    assert_eq!(start_error_hint(&other, false, true), None);
    assert_eq!(start_error_hint(&other, true, true), None);
}

/// Issue #1135: an unsigned ferros, or a headless authorization failure, gets no
/// `--resign` hint; re-signing the target fixes neither.
#[test]
fn a_refused_launch_omits_resign_when_it_cannot_help()
{
    let denied = ferros_core::DebuggerError::PermissionDenied("no".into());
    assert_eq!(start_error_hint(&denied, true, false), None);
}

#[test]
fn mode_follows_the_script_then_the_terminal()
{
    assert_eq!(
        Mode::of(Some(vec!["status".into()]), false),
        Mode::Batch(vec!["status".into()])
    );
    assert_eq!(Mode::of(Some(Vec::new()), true), Mode::Batch(Vec::new()));
    assert_eq!(Mode::of(None, true), Mode::Terminal);
    assert_eq!(Mode::of(None, false), Mode::Pipe);
}

#[test]
fn only_pipe_and_json_mode_close_the_program_stdin()
{
    assert_eq!(debuggee_stdin(None, &Mode::Pipe, false), StdioSpec::Null);
    assert_eq!(debuggee_stdin(None, &Mode::Terminal, false), StdioSpec::Inherit);
    assert_eq!(debuggee_stdin(None, &Mode::Batch(Vec::new()), false), StdioSpec::Inherit);
    assert_eq!(debuggee_stdin(None, &Mode::Batch(Vec::new()), true), StdioSpec::Null);
}

#[test]
fn an_explicit_stdin_file_wins_in_every_mode()
{
    let file = PathBuf::from("/tmp/input.txt");
    let expected = StdioSpec::Path(file.clone());
    assert_eq!(debuggee_stdin(Some(file.clone()), &Mode::Pipe, false), expected);
    assert_eq!(debuggee_stdin(Some(file.clone()), &Mode::Terminal, false), expected);
    assert_eq!(debuggee_stdin(Some(file.clone()), &Mode::Batch(Vec::new()), false), expected);
    assert_eq!(debuggee_stdin(Some(file), &Mode::Batch(Vec::new()), true), expected);
}

#[test]
fn rpc_takes_a_launch_or_attach_target()
{
    assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "/bin/true", "--", "a"]).is_ok());
    assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--stdin", "in.txt", "/bin/true"]).is_ok());
    assert!(Cli::try_parse_from(vec!["ferros", "rpc", "attach", "123"]).is_ok());
    assert!(Cli::try_parse_from(["ferros", "rpc"]).is_err());
    assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--json", "/bin/true"]).is_err());
}

#[test]
fn json_flag_is_accepted_on_launch_and_attach_and_rejected_elsewhere()
{
    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--json", "/bin/true"]).is_ok());
    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--json", "-c", "status", "/bin/true"]).is_ok());
    assert!(Cli::try_parse_from(vec!["ferros", "attach", "--json", "-c", "status", "123"]).is_ok());
    assert!(Cli::try_parse_from(["ferros", "find-logs", "--json"]).is_err());
    assert!(Cli::try_parse_from(["ferros", "dap", "--json"]).is_err());
}

#[test]
fn tui_is_accepted_on_launch_and_attach_and_conflicts_with_scripted_modes()
{
    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--tui", "/bin/true"]).is_ok());
    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--tui", "--stdin", "in.txt", "/bin/true"]).is_ok());
    assert!(Cli::try_parse_from(vec!["ferros", "attach", "--tui", "123"]).is_ok());
    // `--command` lines are a startup script for the TUI.
    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--tui", "-c", "break main", "/bin/true"]).is_ok());
    let conflicting: Vec<Vec<&str>> = vec![vec!["--json"], vec!["--batch", "cmds.txt"], vec!["--terminal"]];
    for flags in conflicting {
        let mut args = vec!["ferros", "launch", "--tui"];
        args.extend(flags);
        args.push("/bin/true");
        let error = Cli::try_parse_from(&args).expect_err("--tui conflicts");
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict, "{args:?}: {error}");
    }
    assert!(Cli::try_parse_from(vec!["ferros", "attach", "--tui", "--json", "123"]).is_err());
    assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--tui", "/bin/true"]).is_err());
}

#[test]
fn color_and_ascii_go_with_tui_on_launch_and_attach()
{
    let cli =
        Cli::try_parse_from(vec!["ferros", "launch", "--tui", "--color", "never", "--ascii", "/bin/true"]).expect("parse");
    let (script, ..) = parts(cli.command, false);
    assert_eq!(script.color, Some(tui::ColorChoice::Never));
    assert!(script.ascii);
    let cli = Cli::try_parse_from(vec!["ferros", "attach", "--tui", "--color", "always", "123"]).expect("parse");
    let (script, ..) = parts(cli.command, false);
    assert_eq!(script.color, Some(tui::ColorChoice::Always));
    assert!(!script.ascii);
    let cli = Cli::try_parse_from(vec!["ferros", "launch", "--tui", "/bin/true"]).expect("parse");
    let (script, ..) = parts(cli.command, false);
    assert_eq!(script.color, None, "no flag: the environment and the config decide");
    assert!(!script.no_mouse, "the mouse is on by default");
    let cli = Cli::try_parse_from(vec!["ferros", "attach", "--tui", "--no-mouse", "123"]).expect("parse");
    let (script, ..) = parts(cli.command, false);
    assert!(script.no_mouse);

    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--tui", "--color", "sometimes", "/bin/true"]).is_err());
    // The TUI is the default, so its look flags need no --tui; --no-tui refuses them.
    let look_flags: &[&[&str]] = &[&["--ascii"], &["--color", "never"], &["--no-mouse"]];
    for &flags in look_flags {
        let mut args = vec!["ferros", "launch"];
        args.extend(flags);
        args.push("/bin/true");
        assert!(Cli::try_parse_from(&args).is_ok(), "{args:?}");
        args.insert(2, "--no-tui");
        let error = Cli::try_parse_from(&args).expect_err("conflicts with --no-tui");
        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict, "{args:?}: {error}");
    }
}

/// The script `args` (after `ferros launch`) give, with `/bin/true` as the program.
fn launch_script(args: &[&str]) -> (Script, bool)
{
    let mut command_line = vec!["ferros", "launch"];
    command_line.extend(args);
    command_line.push("/bin/true");
    match Cli::try_parse_from(&command_line).expect("parse").command {
        Commands::Launch { script, streams, .. } => (script, streams.terminal),
        other => panic!("not a launch: {other:?}"),
    }
}

/// [`session_parts`] with no config file and stdin not a terminal.
fn parts(command: Commands, json: bool) -> (Script, Target, Option<PathBuf>, bool, bool)
{
    session_parts(command, json, false, config::Launch::default())
}

#[test]
fn an_interactive_terminal_opens_the_tui_unless_told_otherwise()
{
    use config::DefaultUi;
    let opens = |args: &[&str], terminals: bool, config: Option<DefaultUi>| {
        let (script, terminal) = launch_script(args);
        script.opens_tui(terminal, terminals, config)
    };
    assert!(opens(&[], true, None), "the default on a terminal");
    assert!(opens(&[], true, Some(DefaultUi::Tui)));
    assert!(!opens(&[], true, Some(DefaultUi::Repl)), "config default_ui = \"repl\"");
    assert!(opens(&["--tui"], true, Some(DefaultUi::Repl)), "--tui beats the config");
    assert!(!opens(&["--no-tui"], true, None));
    assert!(!opens(&[], false, None), "a pipe keeps the REPL");
    assert!(
        opens(&["--tui"], false, None),
        "--tui on a pipe is refused later, not ignored"
    );
    let scripted: Vec<&[&str]> = vec![&["-c", "continue"], &["--batch", "cmds.txt"], &["--json"], &["--terminal"]];
    for flags in scripted {
        assert!(!opens(flags, true, None), "{flags:?} keeps its own mode");
    }
    assert!(
        opens(&["-c", "break main", "--tui"], true, None),
        "-c with --tui is a startup script"
    );
    assert!(opens(&["--capture-output", "--stdin", "in.txt"], true, None));

    // The flags win over the config file both ways.
    assert!(
        !opens(&["--no-tui"], true, Some(DefaultUi::Tui)),
        "--no-tui beats default_ui = \"tui\""
    );
    assert!(opens(&["--tui"], false, Some(DefaultUi::Repl)));

    let cli = Cli::try_parse_from(vec!["ferros", "attach", "--no-tui", "123"]).expect("parse");
    let Commands::Attach { script, .. } = cli.command else {
        panic!("not an attach")
    };
    assert!(!script.opens_tui(false, true, None));
    let cli = Cli::try_parse_from(vec!["ferros", "attach", "123"]).expect("parse");
    let Commands::Attach { script, .. } = cli.command else {
        panic!("not an attach")
    };
    assert!(
        !script.opens_tui(false, true, Some(DefaultUi::Repl)),
        "attach reads default_ui too"
    );
    assert!(Cli::try_parse_from(vec!["ferros", "attach", "--tui", "--no-tui", "123"]).is_err());
}

#[test]
fn tui_captures_output_and_closes_the_program_stdin()
{
    let cli = Cli::try_parse_from(vec!["ferros", "launch", "--tui", "/bin/true"]).expect("parse");
    let (script, _, stdin, terminal, capture) = parts(cli.command, false);
    assert!(script.tui);
    assert!(capture, "--tui implies --capture-output");
    assert!(!terminal);
    let tui = || Mode::Tui(Vec::new(), Box::default());
    assert_eq!(debuggee_stdin(stdin, &tui(), false), StdioSpec::Null);
    let file = PathBuf::from("/tmp/input.txt");
    assert_eq!(debuggee_stdin(Some(file.clone()), &tui(), false), StdioSpec::Path(file));
}

#[test]
fn launch_and_rpc_launch_accept_cwd_and_repeatable_env()
{
    let cli = Cli::try_parse_from(vec![
        "ferros",
        "launch",
        "--cwd",
        "/tmp/work",
        "--env",
        "A=1",
        "--env",
        "B=two=three",
        "--env",
        "EMPTY=",
        "/bin/true",
    ])
    .expect("parse ferros launch");
    let (_, target, _, _, _) = parts(cli.command, false);
    let Target::Launch(spec) = target else {
        panic!("expected launch target");
    };
    assert_eq!(spec.cwd, Some(PathBuf::from("/tmp/work")));
    assert_eq!(
        spec.env.vars,
        vec![
            ("A".to_owned(), "1".to_owned()),
            ("B".to_owned(), "two=three".to_owned()),
            ("EMPTY".to_owned(), String::new()),
        ]
    );

    let rpc = Cli::try_parse_from(vec![
        "ferros",
        "rpc",
        "launch",
        "--cwd",
        "/tmp/rpc",
        "--env",
        "X=42",
        "/bin/true",
    ])
    .expect("parse ferros rpc launch");
    let (_, rpc_target, _, _, _) = parts(rpc.command, true);
    let Target::Launch(rpc_spec) = rpc_target else {
        panic!("expected rpc launch target");
    };
    assert_eq!(rpc_spec.cwd, Some(PathBuf::from("/tmp/rpc")));
    assert_eq!(rpc_spec.env.vars, vec![("X".to_owned(), "42".to_owned())]);

    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--env", "NO_EQUALS", "/bin/true"]).is_err());
    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--env", "=VALUE", "/bin/true"]).is_err());
    assert!(Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--env", "NO_EQUALS", "/bin/true"]).is_err());
}

/// Whether `ferros launch <args> /bin/true` gives the program the terminal and captures its
/// output, with config `[launch]` `launch` and stdin a terminal or not.
fn launch_streams(args: &[&str], stdin_is_terminal: bool, launch: config::Launch) -> (bool, bool)
{
    let mut command_line = vec!["ferros", "launch"];
    command_line.extend(args);
    command_line.push("/bin/true");
    let mut cli = Cli::try_parse_from(&command_line).expect("parse");
    choose_ui(&mut cli.command, stdin_is_terminal, None);
    let json = args.contains(&"--json");
    let (_, _, _, terminal, capture) = session_parts(cli.command, json, stdin_is_terminal, launch);
    (terminal, capture)
}

#[test]
fn launch_capture_output_applies_and_the_flags_override_it()
{
    let on = config::Launch {
        capture_output: Some(true),
        terminal: None,
    };
    assert_eq!(launch_streams(&["--no-tui"], true, on), (false, true), "the file turns it on");
    assert_eq!(launch_streams(&["--no-tui"], false, on), (false, true), "on a pipe too");
    assert_eq!(
        launch_streams(&["--no-tui", "--no-capture-output"], true, on),
        (false, false),
        "--no-capture-output beats the file"
    );
    assert_eq!(
        launch_streams(&["--no-tui", "--terminal"], true, on),
        (true, false),
        "--terminal beats the file's capture"
    );
    assert_eq!(launch_streams(&["--json"], false, on), (false, true));
    assert_eq!(launch_streams(&["--no-tui"], true, config::Launch::default()), (false, false));
    assert_eq!(
        launch_streams(&["--no-tui", "--capture-output"], true, config::Launch::default()),
        (false, true)
    );
    assert!(
        Cli::try_parse_from(vec![
            "ferros",
            "launch",
            "--capture-output",
            "--no-capture-output",
            "/bin/true"
        ])
        .is_err()
    );
}

#[test]
fn launch_terminal_applies_to_the_line_repl_on_a_terminal_and_the_flags_override_it()
{
    let on = config::Launch {
        capture_output: None,
        terminal: Some(true),
    };
    assert_eq!(
        launch_streams(&["--no-tui"], true, on),
        (true, false),
        "the line REPL on a terminal"
    );
    assert_eq!(launch_streams(&["--no-tui"], false, on), (false, false), "not on a pipe");
    assert_eq!(
        launch_streams(&[], true, on),
        (false, true),
        "the TUI (the default) keeps the terminal"
    );
    assert_eq!(launch_streams(&["--json"], true, on), (false, true), "not with --json");
    assert_eq!(
        launch_streams(&["--no-tui", "--no-terminal"], true, on),
        (false, false),
        "--no-terminal beats the file"
    );
    assert_eq!(
        launch_streams(&["--no-tui", "--capture-output"], true, on),
        (false, true),
        "--capture-output beats the file's terminal"
    );
    assert_eq!(launch_streams(&["--no-tui"], true, config::Launch::default()), (false, false));
    assert!(Cli::try_parse_from(vec!["ferros", "launch", "--terminal", "--no-terminal", "/bin/true"]).is_err());
}

#[test]
fn tui_subcommand_parses_with_no_program_and_look_flags()
{
    let cli = Cli::try_parse_from(["ferros", "tui"]).expect("parse ferros tui");
    assert!(matches!(
        cli.command,
        Commands::Tui(TuiOptions {
            commands,
            color: None,
            ascii: false,
            no_mouse: false,
        }) if commands.is_empty()
    ));

    let cli = Cli::try_parse_from(vec![
        "ferros",
        "tui",
        "--color",
        "never",
        "--ascii",
        "--no-mouse",
        "-c",
        "break main",
    ])
    .expect("parse ferros tui with flags");
    assert!(matches!(
        cli.command,
        Commands::Tui(TuiOptions {
            commands,
            color: Some(tui::ColorChoice::Never),
            ascii: true,
            no_mouse: true,
        }) if commands == vec!["break main".to_owned()]
    ));

    assert!(Cli::try_parse_from(["ferros", "tui", "--json"]).is_err());
    assert!(Cli::try_parse_from(["ferros", "tui", "/bin/true"]).is_err());
}

/// Issue #1024: `--resign` is a launch option of `ferros launch` and `ferros rpc launch`;
/// without it the program path is left alone.
#[test]
fn resign_is_a_launch_option_and_off_by_default()
{
    let cli = Cli::try_parse_from(vec!["ferros", "launch", "--resign", "/bin/echo", "--", "hi"]).expect("parse");
    assert!(matches!(&cli.command, Commands::Launch { launch, .. } if launch.resign));
    let cli = Cli::try_parse_from(vec!["ferros", "rpc", "launch", "--resign", "/bin/echo"]).expect("parse");
    assert!(matches!(
        &cli.command,
        Commands::Rpc {
            target: RpcTarget::Launch { launch, .. }
        } if launch.resign
    ));
    assert!(Cli::try_parse_from(vec!["ferros", "attach", "--resign", "1"]).is_err());

    let mut cli = Cli::try_parse_from(vec!["ferros", "launch", "/bin/echo"]).expect("parse");
    let mut notices = Notices::new(true);
    assert_eq!(
        prepare_launch_options(&mut cli.command, &mut notices, &mut SourceMaps::default()),
        Ok(false)
    );
    assert!(notices.take().is_empty(), "no --resign, no note");
    assert!(matches!(&cli.command, Commands::Launch { line, .. } if line.program == Path::new("/bin/echo")));
}

#[test]
fn startup_notices_are_held_only_when_the_tui_opens_on_a_terminal()
{
    let parse = |args: Vec<&str>| {
        let mut cli = Cli::try_parse_from(args).expect("parse");
        choose_ui(&mut cli.command, true, None);
        cli.command
    };
    let tui = parse(vec!["ferros", "launch", "--tui", "/bin/echo"]);
    assert!(opens_tui(&tui, true));
    assert!(
        !opens_tui(&tui, false),
        "no terminal: the error is printed, and the notices with it"
    );
    assert!(opens_tui(&parse(vec!["ferros", "tui"]), true));
    assert!(opens_tui(&parse(vec!["ferros", "attach", "--tui", "1"]), true));
    let stderr_commands = "ferros launch --no-tui /bin/echo
ferros launch --batch /dev/null /bin/echo
ferros launch --json /bin/echo
ferros rpc launch /bin/echo
ferros dap";
    for line in stderr_commands.lines() {
        let args = line.split(' ').collect();
        assert!(!opens_tui(&parse(args), true), "{line} keeps notices on stderr");
    }

    let mut held = Notices::new(true);
    held.push("note: one".to_owned());
    held.push("error: two\n  detail".to_owned());
    assert_eq!(held.take(), ["note: one", "error: two\n  detail"]);
    assert!(held.take().is_empty(), "taken once");

    let mut printed = Notices::new(false);
    printed.push("note: printed at once".to_owned());
    assert!(printed.take().is_empty(), "nothing is held outside the TUI");
}

#[test]
fn resigned_copy_notice_matches_cli_format()
{
    assert_eq!(
        resigned_copy_notice(Path::new("/bin/echo"), Path::new("/tmp/ferros-resign/echo")),
        "note: debugging a re-signed copy of /bin/echo: /tmp/ferros-resign/echo"
    );
}

/// The program and arguments that `ferros <command_line>`, split at each space, launches.
fn launched(command_line: &str) -> (PathBuf, Vec<String>)
{
    let words = std::iter::once("ferros").chain(command_line.split(' '));
    let cli = Cli::try_parse_from(words).unwrap_or_else(|error| panic!("{command_line:?}: {error}"));
    let json = matches!(cli.command, Commands::Rpc { .. });
    let (_, target, _, _, _) = parts(cli.command, json);
    let Target::Launch(spec) = target else {
        panic!("expected a launch target: {command_line:?}");
    };
    (spec.program, spec.args)
}

/// Every word after PROGRAM is the program's (issue #1395), Ferros's own flags included;
/// one `--` right after PROGRAM, or one before it, is only a separator.
#[test]
fn everything_after_the_program_belongs_to_the_program()
{
    // The words after the subcommand, and the program's arguments joined with spaces.
    const CASES: &[(&str, &str)] = &[
        ("/bin/true --exact NAME", "--exact NAME"),
        ("/bin/true NAME --exact", "NAME --exact"),
        ("/bin/true --cwd /tmp", "--cwd /tmp"),
        ("/bin/true --log-level trace", "--log-level trace"),
        ("/bin/true --help", "--help"),
        ("/bin/true -h", "-h"),
        // A trailing space gives an empty last argument.
        ("/bin/true -x ", "-x "),
        ("/bin/true -- --exact NAME", "--exact NAME"),
        ("/bin/true -- -- a", "-- a"),
        ("/bin/true a -- b", "a -- b"),
        ("-- /bin/true --exact NAME", "--exact NAME"),
    ];
    for command in ["launch", "launch --no-tui -c continue", "rpc launch"] {
        for (words, expected) in CASES {
            let (program, args) = launched(&format!("{command} {words}"));
            assert_eq!(program, PathBuf::from("/bin/true"), "{command} {words}");
            assert_eq!(args, expected.split(' ').collect::<Vec<_>>(), "{command} {words}");
        }
        for words in ["/bin/true", "/bin/true --", "-- /bin/true"] {
            let (program, args) = launched(&format!("{command} {words}"));
            assert_eq!(program, PathBuf::from("/bin/true"), "{command} {words}");
            assert_eq!(args, Vec::<String>::new(), "{command} {words}");
        }
    }
}

/// Ferros's options before PROGRAM are still checked, and a missing PROGRAM is still an error.
#[test]
fn launch_still_checks_what_comes_before_the_program()
{
    use clap::error::ErrorKind;
    for command in ["ferros launch", "ferros rpc launch"] {
        let kind = |words: &str| {
            let line = format!("{command}{words}");
            Cli::try_parse_from(line.split(' ')).expect_err("a usage error").kind()
        };
        assert_eq!(kind(" --exact /bin/true"), ErrorKind::UnknownArgument);
        assert_eq!(kind(""), ErrorKind::MissingRequiredArgument);
        assert_eq!(kind(" --"), ErrorKind::MissingRequiredArgument);
        // An empty PROGRAM.
        assert_eq!(kind(" "), ErrorKind::InvalidValue);
    }
}
