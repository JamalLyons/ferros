//! The `catch err` command in the REPL, in `--json` and in `ferros rpc` (issue #1534): stopping at
//! each `?` that passes an error up, recording them, and reading what was recorded.
#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use ferros_tests::Fixture;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::question_marks::QuestionMarks;
use ferros_tests::transcript::{self, JsonSession};
use serde_json::{Value, json};

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// The text that each of `commands`, separated by `; `, printed, the program's own output included. Every command has to
/// succeed.
fn text(t: &TestContext, program: &QuestionMarks, args: &[&str], commands: &str) -> Vec<String>
{
    let commands: Vec<&str> = commands.split("; ").collect();
    let out = transcript::launch_batch(&t.tag(), &program.fixture, args, &commands);
    assert!(out.status.success(), "{out:?}");
    let replies: Vec<String> = out.stdout.split("(ferros) ").skip(1).map(str::to_owned).collect();
    assert_eq!(replies.len(), commands.len(), "{out:?}");
    let replies = replies.into_iter().zip(commands).map(|(reply, command)| {
        let reply = reply.strip_prefix(command).unwrap_or_else(|| panic!("{command}: {reply}"));
        reply.trim_start_matches('\n').to_owned()
    });
    replies.collect()
}

/// The `data` of the answer to each of `commands`, separated by `; `, in `--json` batch mode. Every command has to succeed.
fn answers(t: &TestContext, program: &QuestionMarks, args: &[&str], commands: &str) -> Vec<Value>
{
    answers_of(t, &program.fixture, args, commands)
}

/// [`answers`] for any program.
fn answers_of(t: &TestContext, program: &Fixture, args: &[&str], commands: &str) -> Vec<Value>
{
    let commands: Vec<&str> = commands.split("; ").collect();
    let out = transcript::launch_batch_with(&t.tag(), program, &["--json"], args, &commands, None);
    assert!(out.status.success(), "{out:?}");
    let lines = out
        .stdout
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).expect("JSON"));
    let answers: Vec<Value> = lines
        .filter(|line| line["kind"] == "response")
        .map(|mut line| {
            let mut data = line["data"].take();
            data["type"] = line["type"].take();
            data
        })
        .collect();
    assert_eq!(answers.len(), commands.len(), "{out:?}");
    answers
}

/// `<function> at <path>:<line>` of the `?` marked `marker`.
fn at(program: &QuestionMarks, function: &str, marker: &str) -> String
{
    let (file, line) = program.location(marker);
    format!("{function} at {file}:{line}")
}

/// The functions of each entry of a chain in JSON.
fn functions(chain: &Value) -> Vec<Vec<&str>>
{
    let entries = chain["error_chain"].as_array().expect("entries").iter();
    entries
        .map(|entry| {
            let frames = entry["frames"].as_array().expect("frames").iter();
            frames.filter_map(|frame| frame["function"].as_str()).collect()
        })
        .collect()
}

fn codes(answer: &Value) -> Vec<&str>
{
    let notices = answer["notices"].as_array().into_iter().flatten();
    notices.filter_map(|notice| notice["code"].as_str()).collect()
}

#[test]
fn each_question_mark_stops_in_the_programs_function_in_text()
{
    const SHOWN: &[&str] = &["app::load", "operands:\n  n: u32 = 5", "frames:\n", "app::open", "locals:\n"];

    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let replies = text(
            t,
            &program,
            &["steps"],
            "catch; catch err; catch panic; catch; continue; frame; print n; continue --show operands,locals,bt:3; \
             continue; continue; catch err chains",
        );
        assert_eq!(replies[0], "catch panic: off\ncatch err: off\n");
        assert_eq!(replies[1], "catch err: on\n");
        assert_eq!(replies[2], "catch panic: on\n");
        assert_eq!(replies[3], "catch panic: on\ncatch err: on\n");
        let stop = &replies[4];
        assert!(
            stop.starts_with("stopped: error passed up with ?: app::Low(5) (thread "),
            "{stop}"
        );
        assert!(stop.contains(&at(&program, "app::read", "read")), "{stop}");
        assert!(stop.contains("let value = fail(n)?;"), "{stop}");
        assert!(replies[5].contains(&at(&program, "app::read", "read")), "{}", replies[5]);
        assert!(replies[6].contains('5'), "{}", replies[6]);
        let shown = &replies[7];
        for part in SHOWN {
            assert!(shown.contains(part), "{part}: {shown}");
        }
        assert!(replies[8].contains(r#"with ?: "High(Low(5))""#), "{}", replies[8]);
        assert!(replies[9].ends_with("process exited with status 0\n"), "{}", replies[9]);
        // It stopped at them, and did not record them.
        assert!(
            replies[10].starts_with("no error chains: nothing was recorded in this run"),
            "{}",
            replies[10]
        );
    });
}

/// The shape of a chain is that of the `error_chain` in a `failure_report`.
#[test]
fn a_recording_is_read_after_the_exit_in_text_and_json()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let commands = "catch err record; continue; catch err chains; catch err off; catch err chains 1";
        let replies = text(t, &program, &["steps"], commands);
        assert_eq!(replies[0], "catch err: record\n");
        assert!(!replies[1].contains("stopped"), "{}", replies[1]);
        let (head, chain) = replies[2].split_once('\n').expect("lines");
        assert_eq!(head, "error chains: 1, the newest last");
        let (_, chain) = chain.split_once('\n').expect("the chain's head");
        let expected = format!(
            "  error: app::Low(5) (app::Low)\n    {}\n      n: u32 = 5\n      twice: u32 = 10\n    {}\n  error: \
             \"High(Low(5))\" (alloc::string::String)\n    {}\n",
            at(&program, "app::read", "read"),
            at(&program, "app::load", "load"),
            at(&program, "app::open", "open"),
        );
        assert_eq!(chain, expected);
        assert_eq!(replies[3], "catch err: off\n");
        let (head, same) = replies[4].split_once('\n').expect("lines");
        assert_eq!(head, "error chains: 1, the newest last (recording is off)");
        assert!(same.ends_with(chain), "{same}");

        let data = answers(t, &program, &["steps"], commands);
        assert_eq!(data[0], json!({"type": "catch", "panic": false, "err": "record"}));
        let place = |function: &str, marker: &str| {
            let (file, line) = program.location(marker);
            json!({"function": function, "at": format!("{file}:{line}")})
        };
        let mut chains = data[2].clone();
        assert!(chains["chains"][0]["thread_id"].take().is_u64(), "{chains}");
        let expected = json!({
            "type": "error_chains", "recording": "on", "total": 1,
            "chains": [{"number": 1, "thread_id": null, "error_chain": [
                {
                    "error": "app::Low(5)", "type": "app::Low",
                    "frames": [place("app::read", "read"), place("app::load", "load")],
                    "locals": [
                        {"name": "n", "value": "5", "type": "u32"}, {"name": "twice", "value": "10", "type": "u32"},
                    ],
                },
                {
                    "error": r#""High(Low(5))""#, "type": "alloc::string::String",
                    "frames": [place("app::open", "open")],
                },
            ]}],
        });
        assert_eq!(chains, expected);
        assert_eq!((&data[4]["recording"], &data[4]["total"]), (&json!("off"), &json!(1)));
    });
}

#[test]
fn errors_of_async_functions_are_stopped_at_and_recorded()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let commands = "catch err; continue; continue --view agent --show locals; continue";
        let data = answers(t, &program, &["async"], commands);
        let stop = &data[1];
        assert_eq!(
            (&stop["reason"], &stop["error"]["value"]),
            (&json!("error_propagated"), &json!("app::Low(4)"))
        );
        assert!(
            stop["location"]["function"]
                .as_str()
                .is_some_and(|name| name.starts_with("app::fetch")),
            "{stop}"
        );
        assert_eq!(stop["location"]["line"], QuestionMarks::line("fetch"));
        let agent = &data[2];
        assert_eq!(
            (&agent["reason"], &agent["detail"]),
            (&json!("error_propagated"), &json!("app::Low(4)"))
        );
        let place = agent["at"].as_str().expect("a place");
        assert!(place.ends_with(&format!(":{}", QuestionMarks::line("serve"))), "{agent}");
        let locals = agent["locals"].as_array().expect("locals");
        assert!(locals.iter().any(|local| local["name"] == "first"), "{agent}");

        let data = answers(t, &program, &["async"], "catch err record; continue; catch err chains");
        let chain = functions(&data[2]["chains"][0]);
        assert!(
            chain[0][0].starts_with("app::fetch") && chain[0][1].starts_with("app::serve"),
            "{chain:?}"
        );
        let replies = text(t, &program, &["async"], "catch err record; continue; catch err chains");
        assert!(
            replies[2].contains("error: app::Low(4) (app::Low)\n    app::fetch"),
            "{}",
            replies[2]
        );
    });
}

/// C5: what the help says is not seen. The program returns errors with `return Err(..)`, a `match`
/// and the last expression, and has a `?` on an `Option` and one in a `poll`.
#[test]
fn other_ways_to_return_an_error_are_not_seen_and_an_empty_list_does_not_deny_them()
{
    const PARTS: &str = "`return Err(..)`; a `match`; `Option`; optimized; debug information; inside a library";

    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let commands = "catch err; continue";
        assert_eq!(answers(t, &program, &["fine"], commands)[1]["reason"], "exited");
        let data = answers(t, &program, &["fine"], "catch err record; continue; catch err chains");
        assert_eq!((&data[2]["recording"], &data[2]["total"]), (&json!("on"), &json!(0)));
        let reason = data[2]["empty_reason"].as_str().expect("a reason");
        assert!(reason.contains("return Err(..)"), "{reason}");
        assert_eq!(codes(&data[2]), Vec::<&str>::new(), "nothing else is missing in this build");
        let replies = text(t, &program, &["steps"], "help catch");
        for part in PARTS.split("; ") {
            assert!(replies[0].contains(part), "{part}: {}", replies[0]);
        }
    });
}

/// A `?` in a library is shown at the program's call of it.
#[test]
fn an_error_inside_a_library_is_shown_at_the_programs_call()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let data = answers(t, &program, &["library"], "catch err record; continue; catch err chains 1");
        let chain = functions(&data[2]["chains"][0]);
        assert_eq!(
            chain.last().and_then(|frames| frames.last()),
            Some(&"app::missing"),
            "{chain:?}"
        );
        let out = transcript::launch_batch(&t.tag(), &program.fixture, &["library"], &["catch err", "continue", "next"]);
        assert!(out.stdout.contains("app::parse"), "{out:?}");
    });
}

/// Every empty list says which one it is, and none that there were no errors.
#[test]
fn an_empty_list_says_why_it_is_empty()
{
    const EXPECTED: &[(&str, &str)] = &[
        ("never", "nothing was recorded in this run"),
        ("not_run", "has not run since"),
        ("off", "turned off before the program ran"),
        ("on", "no error passed up with `?` was recorded"),
        ("not_run", "has not run since"),
        ("off", "turned off before the program ran"),
        ("off", "nothing was recorded before recording was turned off"),
        ("not_run", "has not run since"),
    ];

    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let commands = "catch err chains; catch err record; catch err chains; catch err off; catch err chains; catch err \
                        record; catch err record; continue; catch err chains; run; catch err chains; catch err on; catch \
                        err chains; catch err record; continue; catch err off; catch err chains; catch err record; catch \
                        err chains";
        let data = answers(t, &program, &["fine"], commands);
        let mut reasons = Vec::new();
        for (answer, command) in data.iter().zip(commands.split("; ")) {
            if command == "catch err chains" {
                assert_eq!((&answer["total"], &answer["chains"]), (&json!(0), &json!([])));
                reasons.push((
                    answer["recording"].as_str().expect("a state"),
                    answer["empty_reason"].as_str().expect("a reason"),
                ));
            }
        }
        assert_eq!(reasons.len(), EXPECTED.len());
        for ((state, reason), (expected, part)) in reasons.iter().zip(EXPECTED) {
            assert_eq!(state, expected, "{reason}");
            assert!(reason.contains(part), "{part}: {reason}");
        }
    });
}

/// The start of a long chain, variables and later errors: each says that it is left out.
#[test]
fn what_is_left_out_of_a_recording_is_said()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let commands = "catch err record; continue; catch err chains";
        let replies = text(t, &program, &["deep"], commands);
        // `read`, then twelve times `deep`: the last eight are kept.
        let cut = format!(
            "    (5 functions before this one not shown)\n    {}",
            at(&program, "app::deep", "deep")
        );
        assert!(replies[2].contains(&cut), "{}", replies[2]);
        assert!(
            replies[2].contains("  (2 more variables of its first function not shown)"),
            "{}",
            replies[2]
        );
        let data = answers(t, &program, &["deep"], commands);
        let chain = &data[2]["chains"][0];
        assert_eq!(chain["error_chain"][0]["frames"][0]["omitted_before"], 5, "{chain}");
        assert_eq!(chain["omitted_locals"], 2, "{chain}");

        let data = answers(t, &program, &["many"], &format!("{commands}; catch; catch err chains 300"));
        let last = &data[2];
        assert_eq!((&last["recording"], &last["total"]), (&json!("ended"), &json!(256)));
        assert_eq!(codes(last), ["error_capture_capped"]);
        let numbers: Vec<_> = last["chains"]
            .as_array()
            .expect("chains")
            .iter()
            .map(|chain| &chain["number"])
            .collect();
        assert_eq!(numbers, [252, 253, 254, 255, 256]);
        assert_eq!(last["chains"][4]["error_chain"][0]["error"], "app::Low(256)");
        assert_eq!(codes(&data[3]), ["error_capture_capped"], "{}", data[3]);
        assert_eq!(data[4]["chains"].as_array().map(Vec::len), Some(256));
        let replies = text(t, &program, &["many"], commands);
        let head = "error chains: the last 5 of 256, the newest last (the recording has ended)\n";
        assert!(replies[2].starts_with(head), "{}", replies[2]);
        assert!(replies[2].contains("note: ferros stopped recording errors passed up with `?` (passes recorded: 256)"));
    });
}

/// The owner's decision in #1534: an optimized build gets a warning that does not claim that a `?`
/// was removed, and an unoptimized one gets none.
#[test]
fn a_list_says_what_the_build_hides()
{
    const BUILDS: &[(&[&str], &[&str])] = &[
        (&[], &[]),
        (&["-Cdebuginfo=line-tables-only"], &[]),
        (&["-Copt-level=3"], &["error_chain_uncertain"]),
        (&["-Cdebuginfo=0"], &["error_sites_untrapped"]),
    ];

    run(|t| {
        let commands = "catch err record; continue; catch err chains; catch err on";
        for &(flags, expected) in BUILDS {
            let program = QuestionMarks::build(t, flags);
            let data = answers(t, &program, &["steps"], commands);
            assert_eq!(codes(&data[2]), expected, "{flags:?}: {}", data[2]);
            let blind = flags == ["-Cdebuginfo=0"];
            for setting in [&data[0], &data[3]] {
                let expected: &[&str] = if blind { &["error_sites_untrapped"] } else { &[] };
                assert_eq!(codes(setting), expected, "{flags:?}: {setting}");
            }
            assert_eq!(data[2]["total"].as_u64() == Some(0), blind, "{flags:?}: {}", data[2]);
            for notice in data[2]["notices"].as_array().into_iter().flatten() {
                let message = notice["message"].as_str().expect("a message");
                assert!(!message.contains("removed"), "{message}");
            }
        }
    });
}

/// The mode can be changed at any time, and no user breakpoint is lost or hit twice.
#[test]
fn every_order_of_modes_keeps_the_users_breakpoints()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let line = QuestionMarks::line("load");
        let place = format!("break app.rs:{line}");
        let commands = format!(
            "{place}; break core::result::Result::from_residual; disable 2; catch err on; continue; continue; catch err \
             record; catch err on; catch err off; catch err on; continue; catch err record; continue; run; catch; catch \
             err off; continue; breakpoints; continue"
        );
        let data = answers(t, &program, &["steps"], &commands);
        let at = |answer: &Value| (answer["reason"].clone(), answer["location"]["line"].clone());
        assert_eq!(at(&data[4]), (json!("breakpoint"), json!(line)));
        assert_eq!(at(&data[5]), (json!("error_propagated"), json!(QuestionMarks::line("read"))));
        assert_eq!(at(&data[10]), (json!("error_propagated"), json!(line)));
        assert_eq!(data[12]["reason"], "exited");
        assert_eq!(data[14]["err"], "record", "kept for the next launch");
        assert_eq!(at(&data[16]), (json!("breakpoint"), json!(line)));
        let breakpoints = data[17]["breakpoints"].as_array().expect("breakpoints");
        let kept: Vec<_> = breakpoints
            .iter()
            .map(|entry| (&entry["enabled"], &entry["hit_count"]))
            .collect();
        assert_eq!(kept, [(&json!(true), &json!(2)), (&json!(false), &json!(0))]);
        assert_eq!(data[18]["reason"], "exited");
    });
}

/// `next` and `finish` over a failing call stop at its error, and go on from there.
#[test]
fn steps_across_a_question_mark_stop_at_the_error_and_go_on()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let start = format!("break app.rs:{}", QuestionMarks::line("open"));
        let commands =
            format!("{start}; continue; catch err; next; finish; finish; continue; continue; catch err off; next");
        let data = answers(t, &program, &["steps"], &commands);
        let at = |answer: &Value| (answer["reason"].clone(), answer["location"]["line"].clone());
        let error = |marker| (json!("error_propagated"), json!(QuestionMarks::line(marker)));
        assert_eq!(at(&data[3]), error("read"), "the call fails inside");
        assert_eq!(at(&data[4]), (json!("single_step"), json!(QuestionMarks::line("load"))));
        assert_eq!(at(&data[5]), error("load"), "the error goes on before the function returns");
        // The `?` on that line has code of its own, where the breakpoint stops first.
        assert_eq!(at(&data[6]), (json!("breakpoint"), json!(QuestionMarks::line("open"))));
        assert_eq!(at(&data[7]), error("open"));
        assert_eq!(data[9]["reason"], "single_step", "{}", data[9]);

        // Recording does not change where a step ends.
        let lines = |mode: &str| {
            let commands = format!("{start}; continue; catch err {mode}; next; next; step; finish");
            let data = answers(t, &program, &["steps"], &commands);
            data.iter().map(at).collect::<Vec<_>>()
        };
        assert_eq!(lines("record"), lines("off"));
    });
}

/// The list at an `exec` is the old program's, and then the new one's.
#[test]
fn a_recording_is_read_on_both_sides_of_an_exec()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let commands = "catch err record; continue; catch err chains; continue; catch err chains; catch";
        let data = answers(t, &program, &["replaced"], commands);
        assert_eq!(data[1]["reason"], "exec");
        assert_eq!(functions(&data[2]["chains"][0]), [["app::read"]]);
        assert_eq!(data[3]["reason"], "exited");
        assert_eq!(
            functions(&data[4]["chains"][0]),
            [vec!["app::read", "app::load"], vec!["app::open"]]
        );
        assert_eq!((&data[4]["total"], &data[5]["err"]), (&json!(1), &json!("record")));
    });
}

/// What a recording lacks is told of the program it is of, and what the setting covers of the
/// one that is there now. They are not the same at an `exec` stop.
#[test]
fn the_answers_at_an_exec_are_about_the_right_program()
{
    const UNTRAPPED: &[&str] = &["error_sites_untrapped"];
    run(|t| {
        let clear = QuestionMarks::build(t, &[]);
        let blind = QuestionMarks::build(t, &["-Cdebuginfo=0"]);
        let path = |program: &QuestionMarks| program.fixture.path().display().to_string();
        let commands = "catch err record; continue; catch; catch err record; catch err chains; continue; catch err chains";
        for is_old_blind in [true, false] {
            let lacks = |is_blind: bool| if is_blind { UNTRAPPED } else { &[] };
            let (old_lacks, new_lacks) = (lacks(is_old_blind), lacks(!is_old_blind));
            let (old, new) = if is_old_blind { (&blind, &clear) } else { (&clear, &blind) };
            let data = answers(t, old, &["become", &path(new)], commands);
            assert_eq!(codes(&data[0]), old_lacks, "{}", data[0]);
            assert_eq!(data[1]["reason"], "exec", "{}", data[1]);
            for setting in [&data[2], &data[3]] {
                assert_eq!(codes(setting), new_lacks, "the setting is of the new program: {setting}");
                assert_eq!(setting.get("discarded_chains"), None, "{setting}");
            }
            assert_eq!(codes(&data[4]), old_lacks, "the list is of the old program: {}", data[4]);
            assert_eq!(data[4]["total"], usize::from(old_lacks.is_empty()), "{}", data[4]);
            assert_eq!(codes(&data[6]), new_lacks, "{}", data[6]);
            assert_eq!(data[6]["total"], usize::from(new_lacks.is_empty()), "{}", data[6]);
        }

        // Also when the mode has changed since.
        let commands = format!(
            "break app.rs:{}; catch err record; continue; catch err on; continue; catch; catch err chains",
            QuestionMarks::line("next")
        );
        let data = answers(t, &clear, &["become", &path(&blind)], &commands);
        assert_eq!(data[4]["reason"], "exec", "{}", data[4]);
        assert_eq!(codes(&data[5]), UNTRAPPED, "{}", data[5]);
        assert_eq!((&data[6]["total"], codes(&data[6])), (&json!(1), Vec::new()), "{}", data[6]);
    });
}

/// A program in C looks like a Rust one without debug information when it is stripped. What is
/// said is true for both: the library's errors are seen, and only Rust code that the main
/// executable may have is not.
#[test]
fn a_program_that_is_not_rust_is_not_said_to_hide_its_errors()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let library = format!("{}/libplugin.dylib", program.build_library());
        let commands = "catch err record; continue; catch err chains";
        for flags in [&["-g"][..], &[]] {
            let host = program.build_c_host(flags);
            for (args, total) in [(&[library.as_str()][..], 1), (&[], 0)] {
                let data = answers_of(t, &host, args, commands);
                assert_eq!(data[2]["total"], total, "{flags:?}: {}", data[2]);
                if total == 1 {
                    assert_eq!(functions(&data[2]["chains"][0]), [["plugin::relay"]]);
                }
                for answer in [&data[0], &data[2]] {
                    for notice in answer["notices"].as_array().into_iter().flatten() {
                        let message = notice["message"].as_str().expect("a message");
                        assert!(message.contains("If it has such code"), "{flags:?}: {message}");
                    }
                }
            }
        }
    });
}

/// The debug information of one of the program's crates is gone with its object files, so nothing
/// tells whether that one was optimized. The other one was not.
#[test]
fn a_list_says_that_it_cannot_tell_how_a_part_was_built()
{
    run(|t| {
        let program = QuestionMarks::build_with_optimized_library(t, "0");
        let directory = program.fixture.path().parent().expect("a directory");
        let files = std::fs::read_dir(directory).expect("list the directory");
        let objects = files.map(|entry| entry.expect("an entry").path()).filter(|path| {
            let name = path.file_name().expect("a name").to_string_lossy();
            name.starts_with("app.") && name.ends_with(".o")
        });
        let objects: Vec<_> = objects.collect();
        assert!(!objects.is_empty(), "no object file of `app`");
        for object in objects {
            std::fs::remove_file(object).expect("remove an object file");
        }
        let data = answers(t, &program, &["steps"], "catch err record; continue; catch err chains");
        assert_eq!(codes(&data[2]), ["error_chain_uncertain"], "{}", data[2]);
        let message = data[2]["notices"][0]["message"].as_str().expect("a message");
        assert!(message.starts_with("ferros cannot tell whether"), "{message}");
    });
}

/// `catch err record` after another mode begins a new recording, and says what that costs.
#[test]
fn a_new_recording_says_that_the_earlier_one_is_gone()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let commands = "catch err record; continue; catch err record; catch err off; catch err record; catch err chains; \
                        catch err record";
        let data = answers(t, &program, &["steps"], commands);
        let discarded: Vec<_> = data.iter().map(|answer| answer["discarded_chains"].as_u64()).collect();
        let said: Vec<_> = discarded.iter().enumerate().filter(|(_, count)| count.is_some()).collect();
        assert_eq!(said, [(4, &Some(1))]);
        assert_eq!((&data[5]["total"], &data[5]["recording"]), (&json!(0), &json!("not_run")));
        let replies = text(t, &program, &["steps"], commands);
        assert_eq!(
            replies[4],
            "catch err: record\na new recording begins: 1 recorded error chain was discarded\n"
        );
    });
}

/// A client of `ferros rpc`.
struct Rpc
{
    session: JsonSession,
    id: u64,
}

impl Rpc
{
    /// Read up to the answer to the last request: its result or error, and the events before it.
    fn answer(&mut self) -> (Value, Vec<Value>)
    {
        let mut events = Vec::new();
        loop {
            let line: Value = serde_json::from_str(&self.session.next_line()).expect("JSON");
            if line["id"] == self.id {
                return (line, events);
            }
            events.push(line);
        }
    }

    fn request(&mut self, method: &str, args: &str) -> Value
    {
        self.id += 1;
        let line = json!({"jsonrpc": "2.0", "id": self.id, "method": method, "params": {"args": args}});
        self.session.send(&line.to_string());
        self.answer().0
    }

    /// The `data` of the answer, which has to be a success.
    fn ok(&mut self, method: &str, args: &str) -> Value
    {
        let mut answer = self.request(method, args);
        assert!(answer.get("error").is_none(), "{method} {args}: {answer}");
        answer["result"]["data"].take()
    }

    /// Wait until the running program has at least `count` recorded chains, and give the last two.
    fn recorded(&mut self, count: u64) -> Value
    {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let chains = self.ok("catch", "err chains 2");
            if chains["total"].as_u64() >= Some(count) {
                return chains;
            }
            assert!(Instant::now() < deadline, "{chains}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The next event called `name`.
    fn event(&mut self, name: &str) -> Value
    {
        loop {
            let mut line: Value = serde_json::from_str(&self.session.next_line()).expect("JSON");
            if line["method"] == format!("event/{name}") {
                return line["params"].take();
            }
        }
    }
}

/// The mode is set and the chains are read while the program runs, after an interrupt, at a stop,
/// and after the program was killed.
#[test]
fn an_rpc_client_sets_the_mode_and_reads_chains_while_the_program_runs()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        let gate = program.gate();
        let session = JsonSession::launch(t.tag(), &program.fixture, &["rpc", "launch"], &["busy", &gate]);
        let mut rpc = Rpc { session, id: 0 };
        rpc.ok("continue", "");
        assert_eq!(rpc.ok("catch", "err record"), json!({"panic": false, "err": "record"}));
        let running = rpc.recorded(3);
        assert_eq!(running["chains"].as_array().map(Vec::len), Some(2), "{running}");
        assert_eq!(rpc.ok("status", "")["state"], "running");
        assert_eq!(rpc.ok("interrupt", "")["reason"], "interrupted");
        let stopped = rpc.ok("catch", "err chains 1");
        assert!(stopped["total"].as_u64() >= running["total"].as_u64(), "{stopped}");
        assert_eq!(functions(&stopped["chains"][0])[0][0], "app::read");

        // An unknown mode changes nothing.
        for bad in ["err stop", "err chains 0", "err records"] {
            let answer = rpc.request("catch", bad);
            assert_eq!(answer["error"]["data"]["code"], "invalid_argument", "{bad}: {answer}");
        }
        assert_eq!(rpc.ok("catch", "")["err"], "record");
        rpc.ok("continue", "");
        assert_eq!(rpc.ok("catch", "err on")["err"], "on");
        let stop = rpc.event("stopped");
        // Any of the three `?` on the way up can be the next one.
        assert_eq!(stop["reason"], "error_propagated", "{stop}");
        assert!(
            stop["error"]["value"].as_str().is_some_and(|error| error.contains("Low(1)")),
            "{stop}"
        );
        assert_eq!(rpc.ok("catch", "err chains 1")["recording"], "off");
        rpc.ok("catch", "err record");
        rpc.ok("kill", "");
        let chains = rpc.ok("catch", "err chains");
        assert_eq!(chains["recording"], "not_run", "{chains}");
    });
}

/// A detach from each mode leaves no trap in the program, which then ends well.
#[test]
fn a_detach_leaves_an_attached_program_running_well()
{
    run(|t| {
        let program = QuestionMarks::build(t, &[]);
        for mode in ["err on", "err record"] {
            let gate = program.gate();
            let mut target = t.spawn(&program.fixture, &["busy", &gate]);
            let session = JsonSession::attach(t.tag(), &["rpc", "attach"], target.pid().raw());
            let mut rpc = Rpc { session, id: 0 };
            rpc.ok("catch", mode);
            rpc.ok("continue", "");
            if mode == "err on" {
                assert_eq!(rpc.event("stopped")["reason"], "error_propagated");
            } else {
                rpc.recorded(1);
                rpc.ok("interrupt", "");
            }
            assert_eq!(rpc.ok("detach", "")["action"], "detached");
            std::fs::remove_file(&gate).expect("open the gate");
            let deadline = Instant::now() + Duration::from_secs(10);
            let status = loop {
                if let Some(status) = target.try_wait().expect("the program's status") {
                    break status;
                }
                assert!(Instant::now() < deadline, "{mode}: the program did not end");
                std::thread::sleep(Duration::from_millis(5));
            };
            assert!(status.success(), "{mode}: {status}");
        }
    });
}
