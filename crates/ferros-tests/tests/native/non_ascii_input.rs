//! Non-ASCII user input reaches the parsers that slice strings by byte index (#930): value
//! paths, value conditions, log messages, function and file breakpoint locations. Each must
//! answer with a result or an error, never panic on a byte inside a multi-byte character.
#![cfg(target_os = "macos")]

use ferros_tests::fixture;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::transcript::{self, Transcript};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed, so the cold build
/// does not count against the harness deadline.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// `ferros` did not panic: no panic message, no panic exit status (101), and the reply to
/// the last command, `status`, was printed.
fn assert_no_panic(run: &Transcript)
{
    assert!(!run.stderr.contains("panicked"), "ferros panicked:\n{run:?}");
    assert_ne!(run.status.code(), Some(101), "{run:?}");
    assert!(
        run.stdout.contains("(ferros) status\n"),
        "the session did not reach `status`:\n{run:?}"
    );
}

/// Non-ASCII value paths, conditions, log messages and locations are rejected or resolved
/// without a panic, and the session keeps taking commands after each.
#[test]
fn non_ascii_commands_do_not_panic()
{
    run(|t| {
        let fixture = fixture!("values_basic");
        let line = fixture.marker_line("callee_locals");
        let stop = format!("break values_basic.rs:{line}");
        let condition = format!("break values_basic.rs:{line} if é == \"ñandú\"");
        let char_condition = format!("break values_basic.rs:{line} if char_local != 'ü'");
        let log = format!("break values_basic.rs:{line} log \"λ={{char_local}} é={{ü}}\"");
        let commands = vec![
            stop.as_str(),
            "continue",
            "print é",
            "print ünïcode.fïeld",
            "print char_local.é",
            "print array_local[ü]",
            "print array_local[0]ü",
            "print <ü as Trät>::ç",
            "print 'λ'",
            "print \"λ\"",
            "print 0xλ",
            condition.as_str(),
            char_condition.as_str(),
            log.as_str(),
            "condition 1 if char_local == 'λλ'",
            "condition 1 if ü",
            "condition 1 log {é",
            "condition 1 hit >= ö",
            "condition ü if x",
            "break ñandú::fünction",
            "break <ü as Trät>::méthod",
            "break café.rs:3",
            "break values_basic.rs:é",
            "status",
        ];
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands);
        assert_no_panic(&run);
        // Unknown names are errors, not crashes.
        assert!(run.stderr.contains("error:"), "{run:?}");
    });
}

/// A value condition with a multi-byte char literal compares the char: `== 'λ'` stops at
/// the breakpoint and `!= 'λ'` lets the program run to exit.
#[test]
fn non_ascii_char_condition_compares_the_char()
{
    run(|t| {
        let fixture = fixture!("values_basic");
        let line = fixture.marker_line("callee_locals");

        let equal = format!("break values_basic.rs:{line} if char_local == 'λ'");
        let commands = vec![equal.as_str(), "continue", "print char_local", "status"];
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands);
        assert_no_panic(&run);
        assert!(run.status.success(), "{run:?}");
        // `status` repeats the stop indented; count only the stop itself.
        let stops = run
            .stdout
            .lines()
            .filter(|line| line.starts_with("stopped: breakpoint 1"))
            .count();
        assert_eq!(stops, 1, "{run:?}");
        assert!(run.stdout.contains("char_local: char = 'λ'"), "{run:?}");

        let differ = format!("break values_basic.rs:{line} if char_local != 'λ'");
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &[&differ, "continue", "status"]);
        assert_no_panic(&run);
        assert!(run.status.success(), "{run:?}");
        assert!(!run.stdout.contains("stopped: breakpoint"), "{run:?}");
        assert!(run.stdout.contains("exited with status 0"), "{run:?}");
    });
}
