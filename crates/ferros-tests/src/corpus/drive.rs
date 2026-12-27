//! Drive one built project with ferros and judge what it showed.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::{fs, thread};

use serde_json::Value;

use super::projects::{Expect, Request};
use crate::script::{self, Line, Script, shorten};

/// For one debugging session. The slowest first stop is about 10 s.
const TIMEOUT: Duration = Duration::from_mins(1);

/// A program ready to run.
#[derive(Debug)]
pub struct Target
{
    pub program: PathBuf,
    pub arguments: Vec<OsString>,
    /// Everything the program finds in its environment.
    pub environment: Vec<(OsString, OsString)>,
    pub stdin: Option<PathBuf>,
    pub request: Option<(u16, &'static str)>,
    /// Where ferros keeps its cache of debug info for this program.
    pub cache: PathBuf,
}

/// Time from starting ferros to the first stop.
#[derive(Clone, Copy, Debug)]
pub struct FirstStop
{
    /// With an empty debug-info cache, as after a build.
    pub cold: Duration,
    /// Again, with the cache the first run filled.
    pub warm: Duration,
}

/// Measure the first stop, then walk through the checklist of `expect`.
///
/// # Errors
///
/// Says what did not work, with every difference found in the checklist.
pub fn drive(ferros: &Path, target: &Target, expect: &Expect) -> Result<FirstStop, String>
{
    let _ = fs::remove_dir_all(&target.cache);
    let timing = FirstStop {
        cold: first_stop(ferros, target, expect).map_err(|err| format!("first run: {err}"))?,
        warm: first_stop(ferros, target, expect).map_err(|err| format!("second run: {err}"))?,
    };
    let lines = session(ferros, target, checklist(expect))?;
    let problems = judge(&lines, expect);
    if problems.is_empty() {
        Ok(timing)
    } else {
        Err(problems.join("; "))
    }
}

fn first_stop(ferros: &Path, target: &Target, expect: &Expect) -> Result<Duration, String>
{
    let mut commands = to_first_stop(expect);
    commands.push("quit".to_owned());
    let lines = session(ferros, target, commands)?;
    lines
        .iter()
        .find(|line| line.stop().is_some_and(|stop| stop["reason"] == "breakpoint"))
        .map(|line| line.at)
        .ok_or_else(|| format!("no stop at {}: {}", expect.first, reason(&lines)))
}

/// Why there was no stop: the first error, or how the program ended.
fn reason(lines: &[Line]) -> String
{
    lines
        .iter()
        .find(|line| line.error().is_some())
        .or_else(|| lines.iter().rfind(|line| line.stop().is_some()))
        .map_or_else(|| "no reply".to_owned(), |line| shorten(&line.value.to_string()))
}

/// The commands up to the first stop.
fn to_first_stop(expect: &Expect) -> Vec<String>
{
    let mut commands = vec![format!("break {}", expect.first)];
    commands.extend(expect.before.iter().map(|command| (*command).to_owned()));
    commands.push("continue".to_owned());
    commands
}

/// The commands of the full run. [`judge`] reads the replies in this order.
pub(super) fn checklist(expect: &Expect) -> Vec<String>
{
    let mut commands = to_first_stop(expect);
    commands.extend(["backtrace", "locals", "threads"].map(str::to_owned));
    commands.extend(expect.tasks.then(|| "tasks".to_owned()));
    commands.extend(expect.steps.iter().map(|command| (*command).to_owned()));
    commands.push("delete 1".to_owned());
    // One at a time: each must be reached after the first stop.
    for (index, place) in expect.then.iter().enumerate() {
        commands.push(format!("break {place}"));
        commands.push("continue".to_owned());
        commands.push("backtrace".to_owned());
        commands.push(format!("delete {}", index + 2));
    }
    commands.push(if expect.exit.is_some() { "continue" } else { "quit" }.to_owned());
    commands
}

/// What the run of [`checklist`] got wrong.
pub(super) fn judge(lines: &[Line], expect: &Expect) -> Vec<String>
{
    let mut problems = Vec::new();
    for line in lines {
        if let Some((code, message)) = line.error() {
            problems.push(format!("{}: {code}: {}", line.value["command"], shorten(message)));
        }
    }
    // `before` continues over an `exec`.
    let stops: Vec<&Value> = lines
        .iter()
        .filter_map(Line::stop)
        .filter(|stop| stop["reason"] != "exec")
        .collect();
    let at_breakpoint = |stop: &&Value| stop["reason"] == "breakpoint";
    match stops.first() {
        Some(first) if at_breakpoint(first) => {
            let place = format!(
                "{}:{}",
                first["location"]["file"].as_str().unwrap_or_default(),
                first["location"]["line"]
            );
            let function = first["location"]["function"].as_str().unwrap_or_default();
            if !place.ends_with(expect.first) || !function.contains(expect.function) {
                problems.push(format!("the first stop is in {function} at {place}"));
            }
        }
        other => problems.push(format!("the first stop is {other:?}")),
    }
    let frames = lines
        .iter()
        .find_map(|line| line.response("backtrace"))
        .and_then(|trace| trace["frames"].as_array())
        .map_or(0, Vec::len);
    if frames < expect.frames {
        problems.push(format!("{frames} frames, expected at least {}", expect.frames));
    }
    let locals = lines
        .iter()
        .find_map(|line| line.response("locals"))
        .and_then(|locals| locals["variables"].as_array());
    for (name, contains) in expect.locals {
        let variable = locals.and_then(|variables| variables.iter().find(|variable| variable["name"] == **name));
        let value = variable.map_or("", |variable| variable["value"].as_str().unwrap_or_default());
        match variable {
            None => problems.push(format!("no local {name}")),
            Some(variable) if variable["available"] != true => problems.push(format!("{name} is {value}")),
            Some(_) if !value.contains(contains) => {
                problems.push(format!("{name} is {}, without {contains}", shorten(value)));
            }
            Some(_) => {}
        }
    }
    let tasks = lines.iter().find_map(|line| line.response("tasks"));
    if expect.tasks && tasks.is_none_or(|list| list["tasks"].as_array().is_none_or(Vec::is_empty)) {
        problems.push("no Tokio task listed".to_owned());
    }
    // One stop at the first breakpoint, one per step, then the others.
    let stepped = stops.iter().skip(1).take(expect.steps.len());
    if stepped.filter(|stop| stop["terminal"] != true).count() < expect.steps.len() {
        problems.push("the program ended while stepping".to_owned());
    }
    let mut rest = stops.iter().skip(1 + expect.steps.len());
    for place in expect.then {
        if !rest.next().is_some_and(at_breakpoint) {
            problems.push(format!("no stop at {place}"));
        }
    }
    if let Some(code) = expect.exit {
        match rest.next() {
            Some(stop) if stop["reason"] == "exited" && stop["exit_code"] == code => {}
            Some(stop) => problems.push(format!("the program ended with {}", shorten(&stop.to_string()))),
            None => problems.push("the program did not end".to_owned()),
        }
    }
    problems
}

/// Run ferros with `commands`, and send the program its request while it runs.
fn session(ferros: &Path, target: &Target, commands: Vec<String>) -> Result<Vec<Line>, String>
{
    let mut leading: Vec<OsString> = vec!["launch".into()];
    if let Some(stdin) = &target.stdin {
        leading.extend(["--stdin".into(), stdin.into()]);
    }
    let mut environment = target.environment.clone();
    environment.push(("XDG_CACHE_HOME".into(), target.cache.clone().into()));
    let script = Script {
        ferros,
        leading,
        program: target.program.clone(),
        arguments: target.arguments.clone(),
        environment: Some(environment),
        commands,
        timeout: TIMEOUT,
    };
    let done = AtomicBool::new(false);
    thread::scope(|scope| {
        if let Some((port, bytes)) = target.request {
            let done = &done;
            scope.spawn(move || send_when_open(port, bytes, done));
        }
        let result = script::run(&script);
        done.store(true, Ordering::Relaxed);
        result
    })
}

/// Connect to `port` once the program listens there, send `bytes`, and keep the connection
/// until the session ends: a server that sees it close may drop the request.
fn send_when_open(port: u16, bytes: &str, done: &AtomicBool)
{
    let mut connection = None;
    while !done.load(Ordering::Relaxed) {
        if connection.is_none()
            && let Ok(mut stream) = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            && stream.write_all(bytes.as_bytes()).is_ok()
        {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(50)));
            connection = Some(stream);
        }
        if let Some(stream) = &mut connection {
            let _ = stream.read(&mut [0; 1024]);
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// The port a request goes to: a free one, or the program's own when nothing else uses it.
///
/// # Errors
///
/// When the program's fixed port is taken.
pub fn port_of(request: &Request) -> Result<u16, String>
{
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, request.port.unwrap_or(0)))
        .map_err(|err| format!("port {} is in use ({err})", request.port.unwrap_or(0)))?;
    let port = listener.local_addr().map_err(|err| err.to_string())?.port();
    Ok(port)
}
