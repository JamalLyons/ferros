//! What LLDB shows for a value ferros got wrong.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use super::compare::Wrong;
use crate::script::shorten;
use crate::transcript::wait_with_timeout;

const TIMEOUT: Duration = Duration::from_secs(30);

/// Stop `program` where `wrong` was read and return LLDB's text for the variable, or why
/// there is none.
pub fn reading(program: &Path, wrong: &Wrong) -> String
{
    let place = wrong.stop.line.map_or_else(
        || "-n generated::emit".to_owned(),
        |line| format!("-f generated.rs -l {line}"),
    );
    let mut commands = vec![format!("breakpoint set {place}"), "run".to_owned()];
    // Not `-i`: LLDB counts ignored hits for each address of the line, not for the line.
    commands.extend((1..wrong.stop.hit).map(|_| "continue".to_owned()));
    if wrong.stop.line.is_none() {
        commands.push("up".to_owned());
    }
    let ask = format!("frame variable {}", wrong.variable);
    commands.extend([ask.clone(), "kill".to_owned()]);
    let child = Command::new("/usr/bin/lldb")
        .arg("--no-lldbinit")
        .arg("-b")
        .args(commands.iter().flat_map(|command| ["-o", command]))
        .arg("--")
        .arg(program)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(err) => return format!("nothing: {err}"),
    };
    let mut stdout = child.stdout.take().expect("piped stdout");
    let text = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        String::from_utf8_lossy(&bytes).into_owned()
    });
    if wait_with_timeout(&mut child, TIMEOUT).is_none() {
        let _ = child.kill();
        let _ = child.wait();
        return format!("nothing: it took longer than {TIMEOUT:?}");
    }
    let text = text.join().unwrap_or_default();
    let answer = text
        .split_once(&format!("(lldb) {ask}"))
        .and_then(|(_, rest)| rest.split("(lldb)").next())
        .map(|answer| answer.split_whitespace().collect::<Vec<_>>().join(" "));
    answer
        .filter(|answer| !answer.is_empty())
        .map_or_else(|| "nothing".to_owned(), |answer| shorten(&answer))
}
