//! One run of `ferros launch --json --batch`: a fixed list of commands, each output line
//! parsed and stamped with the time it arrived.
//!
//! For the generated-program check and the corpus command, which drive programs that are not
//! fixtures and must report a failure instead of panicking.
#![allow(
    clippy::large_stack_arrays,
    reason = "argument lists and messages of a few hundred bytes, in a test tool"
)]

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use std::{fs, thread};

use serde_json::Value;

use crate::scratch;

/// How long `ferros` may take to exit after its last line, and its pipes to close.
const EXIT_TIMEOUT: Duration = Duration::from_secs(10);

/// A program and the commands to run in it.
#[derive(Debug)]
pub struct Script<'a>
{
    /// The signed `ferros` binary.
    pub ferros: &'a Path,
    /// The subcommand and its options (`launch`, say). `--json --batch` and the commands follow.
    pub leading: Vec<OsString>,
    pub program: PathBuf,
    pub arguments: Vec<OsString>,
    /// The whole environment of `ferros` and the program, or `None` for this process's. Either
    /// way `ferros` gets an empty config and, unless this names one, an empty cache.
    pub environment: Option<Vec<(OsString, OsString)>>,
    pub commands: Vec<String>,
    /// For the whole run. A run that takes longer is killed and is an error.
    pub timeout: Duration,
}

/// One line `ferros` wrote, and when, counted from its start.
#[derive(Debug)]
pub struct Line
{
    pub at: Duration,
    pub value: Value,
}

impl Line
{
    /// The payload when this is the response to `command`.
    #[must_use]
    pub fn response(&self, command: &str) -> Option<&Value>
    {
        (self.value["kind"] == "response" && self.value["command"] == command).then(|| &self.value["data"])
    }

    /// The payload when this is the event `name`.
    #[must_use]
    pub fn event(&self, name: &str) -> Option<&Value>
    {
        (self.value["kind"] == "event" && self.value["event"] == name).then(|| &self.value["data"])
    }

    /// The stop, when this is the response of a command that resumed the program.
    #[must_use]
    pub fn stop(&self) -> Option<&Value>
    {
        (self.value["kind"] == "response" && self.value["type"] == "stop").then(|| &self.value["data"])
    }

    /// The code and message, when this is an error.
    #[must_use]
    pub fn error(&self) -> Option<(&str, &str)>
    {
        let error = &self.value["error"];
        (self.value["kind"] == "error").then(|| {
            (
                error["code"].as_str().unwrap_or_default(),
                error["message"].as_str().unwrap_or_default(),
            )
        })
    }
}

/// What the program wrote to its stdout.
#[must_use]
pub fn program_stdout(lines: &[Line]) -> String
{
    lines
        .iter()
        .filter_map(|line| line.event("output"))
        .filter(|output| output["stream"] == "stdout")
        .filter_map(|output| output["text"].as_str())
        .collect()
}

/// Run `script` and return every line `ferros` wrote.
///
/// # Errors
///
/// When `ferros` cannot start, writes a line that is not JSON, or is still running after the
/// timeout (it and the program are killed then).
pub fn run(script: &Script<'_>) -> Result<Vec<Line>, String>
{
    let home = scratch::create_dir("ferros-script");
    let result = run_in(script, &home);
    let _ = fs::remove_dir_all(&home);
    result
}

fn run_in(script: &Script<'_>, home: &Path) -> Result<Vec<Line>, String>
{
    let batch = home.join("commands");
    fs::write(&batch, script.commands.join("\n") + "\n").map_err(|err| format!("write {}: {err}", batch.display()))?;
    let started = Instant::now();
    let mut command = Command::new(script.ferros);
    if script.environment.is_some() {
        command.env_clear();
    }
    let mut child = command
        .args(&script.leading)
        .args(["--json", "--batch"])
        .arg(&batch)
        .arg(&script.program)
        .arg("--")
        .args(&script.arguments)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .env("FERROS_LOG_FILE", home.join("ferros.log"))
        .envs(script.environment.iter().flatten().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("start {}: {err}", script.ferros.display()))?;

    let stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let (sender, receiver) = mpsc::channel();
    // Neither thread is joined: a program that outlives `ferros` may hold the pipes open.
    thread::spawn(move || {
        for line in BufReader::new(stdout).split(b'\n').map_while(Result::ok) {
            if sender.send((started.elapsed(), line)).is_err() {
                return;
            }
        }
    });
    let (error_sender, error_text) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stderr.read_to_end(&mut bytes);
        let _ = error_sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });

    let mut lines: Vec<Line> = Vec::new();
    let outcome = loop {
        match receiver.recv_timeout(script.timeout.saturating_sub(started.elapsed())) {
            Ok((at, bytes)) => match serde_json::from_slice(&bytes) {
                Ok(value) => lines.push(Line { at, value }),
                Err(err) => break Err(format!("not JSON ({err}): {}", String::from_utf8_lossy(&bytes))),
            },
            Err(RecvTimeoutError::Disconnected) => break Ok(()),
            Err(RecvTimeoutError::Timeout) => {
                let last = lines
                    .last()
                    .map_or_else(|| "nothing".to_owned(), |line| shorten(&line.value.to_string()));
                break Err(format!("timed out after {:?}; the last line was {last}", script.timeout));
            }
        }
    };
    let exited = outcome.is_ok() && {
        let deadline = Instant::now() + EXIT_TIMEOUT;
        loop {
            if !matches!(child.try_wait(), Ok(None)) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    };
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
    }
    kill_program(script, &lines);
    outcome?;
    if !exited {
        return Err("ferros closed its output and did not exit".to_owned());
    }
    if lines.is_empty() {
        let text = error_text.recv_timeout(EXIT_TIMEOUT).unwrap_or_default();
        return Err(format!("ferros wrote nothing; stderr: {}", shorten(text.trim())));
    }
    Ok(lines)
}

/// Kill the program `ferros` launched, when it outlived a killed or crashed `ferros`. The pid
/// may belong to another process by now, so the command line must be the program's.
fn kill_program(script: &Script<'_>, lines: &[Line])
{
    let launched = lines.iter().find_map(|line| line.event("launched"));
    let Some(pid) = launched.and_then(|data| data["pid"].as_u64()) else {
        return;
    };
    let pid = pid.to_string();
    let Ok(output) = Command::new("/bin/ps").args(["-ww", "-o", "command=", "-p", &pid]).output() else {
        return;
    };
    let command = String::from_utf8_lossy(&output.stdout);
    let words = script.arguments.iter().map(|argument| argument.to_string_lossy());
    let ours = command.contains(&*script.program.to_string_lossy())
        // A program that replaced itself with `exec` keeps its arguments.
        || words.filter(|word| word.len() > 12).any(|word| command.contains(&*word));
    if ours {
        let _ = Command::new("/bin/kill").args(["-9", &pid]).status();
    }
}

/// The first few hundred characters of `text`.
pub(crate) fn shorten(text: &str) -> String
{
    const LIMIT: usize = 300;
    let mut short: String = text.chars().take(LIMIT).collect();
    if short.len() < text.len() {
        short.push_str("...");
    }
    short
}
