//! The MCP tools: their schemas ([`list`]) and what each call sends to `ferros rpc`
//! ([`Tools::call`]).
//!
//! Each tool maps to one rpc method. Tools that let the program run (`continue`,
//! `step_over`, `step_into`, `step_out`) send the command, then wait for the stop it leads
//! to, so one tool call returns where the program stopped. A stop that does not come within
//! `timeout_ms` leaves the program running; `wait` waits again and `interrupt` stops it.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::session::{Reply, RpcSession, append_json_field, json_string};

/// How long a request (not a resume) may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// How long `launch` and `attach` wait for the session to start.
const START_TIMEOUT: Duration = Duration::from_secs(60);

/// How long a resume waits for its stop when the call names no `timeout_ms`.
const DEFAULT_STOP_TIMEOUT_MS: u64 = 30_000;

/// A tool's result: compact ordered JSON text, structured JSON for the client, and whether it is an error.
pub struct Outcome
{
    pub text: String,
    pub value: Value,
    pub is_error: bool,
}

impl Outcome
{
    fn ok(text: String, value: Value) -> Self
    {
        Self {
            text,
            value,
            is_error: false,
        }
    }

    fn error(message: impl Into<String>) -> Self
    {
        let message = message.into();
        let text = format!(r#"{{"error":{{"code":"mcp","message":{}}}}}"#, json_string(&message));
        Self {
            text,
            value: json!({"error": {"code": "mcp", "message": message}}),
            is_error: true,
        }
    }

    fn reply(reply: &Reply) -> Self
    {
        Self {
            text: reply.to_text(),
            value: reply.to_json(),
            is_error: matches!(reply, Reply::Err { .. }),
        }
    }

    fn push_program_output(&mut self, output: String)
    {
        if !output.is_empty()
            && let Some(object) = self.value.as_object_mut()
        {
            append_json_field(&mut self.text, "program_output", &json_string(&output));
            object.insert("program_output".to_owned(), Value::String(output));
        }
    }

    fn push_log_reports(&mut self, reports: Vec<crate::session::StopEvent>)
    {
        if reports.is_empty() {
            return;
        }
        if let Some(object) = self.value.as_object_mut() {
            let mut raw = String::from("[");
            let mut values = Vec::with_capacity(reports.len());
            for (index, report) in reports.into_iter().enumerate() {
                if index > 0 {
                    raw.push(',');
                }
                raw.push_str(&report.raw_data);
                values.push(report.data);
            }
            raw.push(']');
            append_json_field(&mut self.text, "log_reports", &raw);
            object.insert("log_reports".to_owned(), Value::Array(values));
        }
    }
}

/// The tools' state: the `ferros` binary and the open session, if any.
pub struct Tools
{
    ferros: PathBuf,
    session: Option<RpcSession>,
}

/// Commands that let the program run, by tool name.
const RESUMES: &[(&str, &str)] = &[
    ("continue", "continue"),
    ("step_over", "next"),
    ("step_into", "step"),
    ("step_out", "finish"),
];

impl Tools
{
    #[must_use]
    pub fn new(ferros: PathBuf) -> Self
    {
        Self { ferros, session: None }
    }

    /// Run tool `name` with `arguments`; `None` for a tool that does not exist.
    pub fn call(&mut self, name: &str, arguments: &Map<String, Value>) -> Option<Outcome>
    {
        let outcome = match name {
            "launch" => self.launch(arguments),
            "attach" => self.attach(arguments),
            "break" => self.set_break(arguments),
            "backtrace" => {
                let mut params = serde_json::Map::new();
                if let Some(limit) = arguments.get("limit").and_then(Value::as_u64) {
                    params.insert("limit".to_owned(), json!(limit));
                }
                if arguments.get("user").and_then(Value::as_bool) == Some(true) {
                    params.insert("origin".to_owned(), json!("user"));
                }
                self.forward("backtrace", &Value::Object(params))
            }
            "locals" => self.forward("locals", &json!({})),
            "tasks" => {
                let chains = arguments.get("chains").and_then(Value::as_bool).unwrap_or(true);
                self.forward("tasks", &json!({"chains": chains}))
            }
            "print" => match string(arguments, "expression") {
                Some(expression) => self.forward("print", &json!({"args": expression})),
                None => Outcome::error("`expression` is required: a variable or path such as `point.x`"),
            },
            "expand_value" => self.expand_value(arguments),
            "query" => self.query(arguments),
            "interrupt" => self.forward("interrupt", &json!({})),
            "wait" => self.wait(timeout(arguments)),
            "command" => match string(arguments, "command") {
                Some(command) => {
                    let args = string(arguments, "args").unwrap_or_default();
                    self.forward(&command, &json!({"args": args}))
                }
                None => Outcome::error("`command` is required: a ferros command such as `breakpoints`"),
            },
            "quit" => self.quit(),
            _ => {
                let (_, command) = RESUMES.iter().find(|(tool, _)| *tool == name)?;
                match resume_params(arguments) {
                    Ok(params) => self.resume(command, &params, timeout(arguments)),
                    Err(message) => Outcome::error(message),
                }
            }
        };
        Some(self.with_output(outcome))
    }

    /// Add program output and collected logpoint reports received since the last call to `outcome`.
    fn with_output(&mut self, mut outcome: Outcome) -> Outcome
    {
        let Some(session) = self.session.as_mut() else {
            return outcome;
        };
        outcome.push_log_reports(session.take_log_reports());
        outcome.push_program_output(session.take_output());
        if session.ended() {
            self.session = None;
        }
        outcome
    }

    fn set_break(&mut self, arguments: &Map<String, Value>) -> Outcome
    {
        let Some(location) = string(arguments, "location") else {
            return Outcome::error("`location` is required: a function, file:line or address");
        };
        let mut args = location;
        if let Some(condition) = string(arguments, "condition") {
            args.push_str(" if ");
            args.push_str(&condition);
        }
        if let Some(log_message) = string(arguments, "log_message") {
            args.push_str(" log ");
            args.push_str(&json_string(&log_message));
        }
        let collect = arguments.get("collect").and_then(Value::as_bool).unwrap_or(false);
        let collect_where = string(arguments, "where").or_else(|| string(arguments, "collect_where"));
        if collect || collect_where.is_some() {
            args.push_str(" collect");
            if let Some(cond) = collect_where {
                args.push_str(" where ");
                args.push_str(&cond);
            }
        }
        self.forward("break", &json!({"args": args}))
    }

    fn launch(&mut self, arguments: &Map<String, Value>) -> Outcome
    {
        let Some(program) = string(arguments, "program") else {
            return Outcome::error("`program` is required: the path of a debug build, such as ./target/debug/my_app");
        };
        let mut args = vec!["rpc".to_owned(), "launch".to_owned()];
        if let Some(cwd) = string(arguments, "cwd") {
            args.extend(["--cwd".to_owned(), cwd]);
        }
        if let Some(env) = arguments.get("env").and_then(Value::as_object) {
            for (key, value) in env {
                let value = value.as_str().map_or_else(|| value.to_string(), str::to_owned);
                args.extend(["--env".to_owned(), format!("{key}={value}")]);
            }
        }
        if let Some(stdin) = string(arguments, "stdin") {
            args.extend(["--stdin".to_owned(), stdin]);
        }
        let stop_at_main = arguments.get("stop_at_main").and_then(Value::as_bool).unwrap_or(false);
        if stop_at_main {
            args.push("--stop-at-main".to_owned());
        }
        args.push(program);
        args.push("--".to_owned());
        if let Some(list) = arguments.get("args").and_then(Value::as_array) {
            args.extend(
                list.iter()
                    .map(|arg| arg.as_str().map_or_else(|| arg.to_string(), str::to_owned)),
            );
        }
        self.start(&args, "launched", stop_at_main)
    }

    fn attach(&mut self, arguments: &Map<String, Value>) -> Outcome
    {
        let Some(pid) = arguments.get("pid").and_then(Value::as_u64) else {
            return Outcome::error("`pid` is required: the process id to attach to");
        };
        let args: Vec<String> = ["rpc", "attach"]
            .map(str::to_owned)
            .into_iter()
            .chain([pid.to_string()])
            .collect();
        self.start(&args, "attached", false)
    }

    /// Start a session with `args`, closing any open one, and wait for `event`.
    fn start(&mut self, args: &[String], event: &str, then_stop: bool) -> Outcome
    {
        self.session = None;
        let mut session = match RpcSession::spawn(&self.ferros, args) {
            Ok(session) => session,
            Err(message) => return Outcome::error(message),
        };
        let started = match session.wait_event(&[event], START_TIMEOUT) {
            Ok(started) => started,
            Err(message) => return Outcome::error(message),
        };
        let mut text = format!("{{{}:{}}}", json_string(event), started.raw_data);
        let mut value = json!({event: started.data});
        if then_stop {
            match session.wait_stop(START_TIMEOUT) {
                Ok(Some(stop)) => {
                    append_json_field(&mut text, &stop.name, &stop.raw_data);
                    value[stop.name] = stop.data;
                }
                Ok(None) => {
                    append_json_field(&mut text, "state", r#""running""#);
                    value["state"] = json!("running");
                }
                Err(message) => return Outcome::error(message),
            }
        } else {
            let next = "set breakpoints with `break`, then call `continue`";
            append_json_field(&mut text, "state", r#""stopped""#);
            append_json_field(&mut text, "next", &json_string(next));
            value["state"] = json!("stopped");
            value["next"] = json!(next);
        }
        self.session = Some(session);
        Outcome::ok(text, value)
    }

    fn session(&mut self) -> Result<&mut RpcSession, Outcome>
    {
        self.session
            .as_mut()
            .ok_or_else(|| Outcome::error("no debug session: call `launch` or `attach` first"))
    }

    fn forward(&mut self, method: &str, params: &Value) -> Outcome
    {
        let session = match self.session() {
            Ok(session) => session,
            Err(outcome) => return outcome,
        };
        match session.request(method, params, REQUEST_TIMEOUT) {
            Ok(reply) => Outcome::reply(&reply),
            Err(message) => Outcome::error(message),
        }
    }

    fn expand_value(&mut self, arguments: &Map<String, Value>) -> Outcome
    {
        let Some(handle) = arguments.get("handle").filter(|handle| handle.is_u64() || handle.is_string()) else {
            return Outcome::error(
                "`handle` is required: a `children_handle` from `locals`, `print` or `expand_value`, or an agent view's \
                 `h` such as \"7.1\"",
            );
        };
        let mut params = Map::new();
        params.insert("handle".to_owned(), handle.clone());
        if let Some(start) = arguments.get("start").filter(|value| !value.is_null()) {
            let Some(start) = start.as_u64() else {
                return Outcome::error("`start` must be a non-negative integer");
            };
            params.insert("start".to_owned(), json!(start));
        }
        if let Some(count) = arguments.get("count").filter(|value| !value.is_null()) {
            let Some(count) = count.as_u64() else {
                return Outcome::error("`count` must be a non-negative integer");
            };
            params.insert("count".to_owned(), json!(count));
        }
        self.forward("expand_value", &Value::Object(params))
    }

    fn query(&mut self, arguments: &Map<String, Value>) -> Outcome
    {
        let Some(query) = string(arguments, "query") else {
            return Outcome::error("`query` is required: a path and stages, such as `results | where is Err`");
        };
        let mut params = Map::new();
        params.insert("query".to_owned(), json!(query));
        if let Some(start) = arguments.get("start").filter(|value| !value.is_null()) {
            let Some(start) = start.as_u64() else {
                return Outcome::error("`start` must be a non-negative integer");
            };
            params.insert("start".to_owned(), json!(start));
        }
        self.forward("query", &Value::Object(params))
    }

    fn resume(&mut self, command: &str, params: &Value, timeout: Duration) -> Outcome
    {
        let session = match self.session() {
            Ok(session) => session,
            Err(outcome) => return outcome,
        };
        session.clear_stops();
        let reply = match session.request(command, params, REQUEST_TIMEOUT) {
            Ok(reply) => reply,
            Err(message) => return Outcome::error(message),
        };
        match &reply {
            Reply::Ok { kind, data, .. } if kind == "status" && data["state"] == "running" => self.wait(timeout),
            _ => Outcome::reply(&reply),
        }
    }

    fn wait(&mut self, timeout: Duration) -> Outcome
    {
        let session = match self.session() {
            Ok(session) => session,
            Err(outcome) => return outcome,
        };
        match session.wait_stop(timeout) {
            Ok(Some(stop)) => Outcome::ok(
                format!("{{{}:{}}}", json_string(&stop.name), stop.raw_data),
                json!({stop.name: stop.data}),
            ),
            Ok(None) => {
                let next = "the program has not stopped yet: call `wait` again, or `interrupt` to stop it";
                Outcome::ok(
                    format!(r#"{{"state":"running","next":{}}}"#, json_string(next)),
                    json!({"state": "running", "next": next}),
                )
            }
            Err(message) => Outcome::error(message),
        }
    }

    fn quit(&mut self) -> Outcome
    {
        let Some(mut session) = self.session.take() else {
            return Outcome::ok(r#"{"state":"no_session"}"#.to_owned(), json!({"state": "no_session"}));
        };
        let mut outcome = match session.request("quit", &json!({}), REQUEST_TIMEOUT) {
            Ok(reply) => Outcome::reply(&reply),
            Err(message) => Outcome::error(message),
        };
        outcome.push_program_output(session.take_output());
        outcome
    }
}

/// What a resume tool's stop brings along when the call names no `show`.
const DEFAULT_SHOW: &[&str] = &["operands", "locals"];

/// Resume tool arguments forwarded verbatim to `ferros rpc`.
const RESUME_FORWARD_KEYS: &[&str] = &["view", "full", "delta", "base"];

/// The rpc params of a resume tool call: `show` (default [`DEFAULT_SHOW`] unless
/// `delta: true` is set; `[]` for none), and `view`, `full`, `delta` and `base` when given.
fn resume_params(arguments: &Map<String, Value>) -> Result<Value, String>
{
    let mut params = Map::new();
    let delta = arguments.get("delta").and_then(Value::as_bool).unwrap_or(false)
        || arguments.get("base").is_some_and(|value| !value.is_null());
    match arguments.get("show").filter(|show| !show.is_null()) {
        None if delta => {}
        None => {
            params.insert("show".to_owned(), json!(DEFAULT_SHOW));
        }
        Some(show) if show.as_array().is_some_and(|items| items.iter().all(Value::is_string)) => {
            params.insert("show".to_owned(), show.clone());
        }
        Some(_) => return Err("`show` must be an array of strings such as [\"operands\", \"locals\", \"bt:4\"]".to_owned()),
    }
    for &key in RESUME_FORWARD_KEYS {
        if let Some(value) = arguments.get(key).filter(|value| !value.is_null()) {
            params.insert(key.to_owned(), value.clone());
        }
    }
    Ok(Value::Object(params))
}

fn string(arguments: &Map<String, Value>, key: &str) -> Option<String>
{
    arguments.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn timeout(arguments: &Map<String, Value>) -> Duration
{
    Duration::from_millis(
        arguments
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(DEFAULT_STOP_TIMEOUT_MS),
    )
}

/// The `tools/list` result.
#[must_use]
#[expect(clippy::too_many_lines, reason = "one schema per tool, in the order clients list them")]
pub fn list() -> Value
{
    let timeout = json!({
        "type": "integer",
        "minimum": 0,
        "description": "How long to wait for the program to stop, in milliseconds (default 30000). If it is still running then, the call returns `state: running`.",
    });
    let resume = |description: &str| {
        json!({
            "description": description,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "timeout_ms": timeout,
                    "show": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "What the stop brings along: `operands` (the stopped line's values), `locals`, `bt` or `bt:<n>` (the program's own frames). Default [\"operands\", \"locals\"]; [] for the stop alone.",
                    },
                    "view": {
                        "type": "string",
                        "enum": ["v1", "agent"],
                        "description": "`agent` returns a compact stop: no null fields, short types, locals named on the line first, and handles `h` such as \"7.1\" for `expand_value` and `print`. Default `v1`.",
                    },
                    "delta": {
                        "type": "boolean",
                        "description": "Report only what changed since the cached base stop for this frame (`base`, `changed`, `new`, `gone`, `same`), falling back to full locals on first stop, thread switch, restart, base mismatch, missing CFA or `full: true`.",
                    },
                    "base": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Expected base stop generation for a delta; a mismatch returns full locals with `delta_fallback: \"base_mismatch\"`.",
                    },
                    "full": {"type": "boolean", "description": "In the agent view, keep addresses, scopes, the pc and the thread; with `delta: true`, force full locals (`explicit_full`) and refresh the cached snapshot."},
                },
            },
        })
    };
    let wait = |description: &str| {
        json!({
            "description": description,
            "inputSchema": {"type": "object", "properties": {"timeout_ms": timeout}},
        })
    };
    let no_args =
        |description: &str| json!({"description": description, "inputSchema": {"type": "object", "properties": {}}});
    let tools = vec![
        (
            "launch",
            json!({
                "description": "Start a program under the debugger, stopped at its entry point. Build it with debug info first (`cargo build`). Ends any open session.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "program": {"type": "string", "description": "Path of the executable, such as ./target/debug/my_app."},
                        "args": {"type": "array", "items": {"type": "string"}, "description": "Program arguments."},
                        "cwd": {"type": "string", "description": "Working directory for the program."},
                        "env": {"type": "object", "additionalProperties": {"type": "string"}, "description": "Extra environment variables."},
                        "stdin": {"type": "string", "description": "File to feed the program on stdin."},
                        "stop_at_main": {"type": "boolean", "description": "Run to the program's main function before returning."},
                    },
                    "required": ["program"],
                },
            }),
        ),
        (
            "attach",
            json!({
                "description": "Attach to a running process by pid and stop it. Ends any open session.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"pid": {"type": "integer", "minimum": 1, "description": "Process id."}},
                    "required": ["pid"],
                },
            }),
        ),
        (
            "break",
            json!({
                "description": "Set a breakpoint at a function (`my_crate::parse`), a source line (`main.rs:42`) or an address (`0x100003f40`). With `log_message`, acts as a non-stopping logpoint; set `collect: true` (and optional `where`) to aggregate hits into one `log_reports` summary at the next stop or exit.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "location": {"type": "string", "description": "Function, file:line or address."},
                        "condition": {"type": "string", "description": "Optional value condition (`<path> <op> <literal>`)."},
                        "log_message": {"type": "string", "description": "Optional logpoint template (`{i} {it.qty}`) printed without stopping."},
                        "collect": {"type": "boolean", "description": "Aggregate logpoint hits into one summary report at the next stop or exit (requires `log_message`)."},
                        "where": {"type": "string", "description": "Optional value condition for recording matching hit samples in a `collect` report."},
                    },
                    "required": ["location"],
                },
            }),
        ),
        (
            "continue",
            resume(
                "Resume the program and wait until it stops (breakpoint, panic, an error passed up with `?` under `catch \
                 err on`, signal) or exits.",
            ),
        ),
        (
            "step_over",
            resume("Run to the next source line in this function, stepping over calls."),
        ),
        (
            "step_into",
            resume("Run to the next source line, entering a called function."),
        ),
        ("step_out", resume("Run until the selected frame returns to its caller.")),
        (
            "wait",
            wait("Wait for a running program to stop, after a resume returned `state: running`."),
        ),
        ("interrupt", no_args("Stop the running program where it is.")),
        (
            "backtrace",
            json!({
                "description": "The call stack of the stopped thread, innermost frame first.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "limit": {"type": "integer", "minimum": 1, "description": "Most frames to read."},
                        "user": {
                            "type": "boolean",
                            "description": "Only the program's own frames, with their full-stack indices; `hidden` counts the rest by origin.",
                        },
                    },
                },
            }),
        ),
        (
            "locals",
            no_args("Arguments and local variables of the selected frame, with their values."),
        ),
        (
            "tasks",
            json!({
                "description": "The async (Tokio) tasks of the stopped program, grouped by identical await chain: task ids, state, and the innermost `.await` in your code (`at` is file:line). Read one chain with `command` `backtrace`, args `--async <id>`.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "chains": {"type": "boolean", "description": "Group by await chain (default true); false lists every task."},
                    },
                },
            }),
        ),
        (
            "print",
            json!({
                "description": "Print a variable or a path into one (`point.x`, `items[2]`) in the selected frame.",
                "inputSchema": {
                    "type": "object",
                    "properties": {"expression": {"type": "string", "description": "Variable or path."}},
                    "required": ["expression"],
                },
            }),
        ),
        (
            "expand_value",
            json!({
                "description": "Expand a page of a value's children using a `children_handle` from `locals`, `print` or `expand_value`. Defaults to 16 children from index 0; pass `start` and `count` (up to 4096) to page further.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "handle": {"type": ["integer", "string"], "description": "The `children_handle` from `locals`, `print` or `expand_value`, or an agent view's `h` such as \"7.1\"."},
                        "start": {"type": "integer", "minimum": 0, "description": "First child index to return (default 0)."},
                        "count": {"type": "integer", "minimum": 0, "maximum": 4096, "description": "Number of children to return (default 16, at most 4096)."},
                    },
                    "required": ["handle"],
                },
            }),
        ),
        (
            "query",
            json!({
                "description": "Filter, project and count a collection in the selected frame, read-only and within budgets: a path, then `|` stages such as `len`, `keys`, `where is Err`, `where .id == 3`, `map .name`, `first 5`, `slice 10..20`, `count`, `min`, `max` or `variants`. Matches come back with children handles for `expand_value`; a partial result names a `cursor` to pass as `start` to go on.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "description": "The path and stages, such as `m | where is Err`."},
                        "start": {"type": "integer", "minimum": 0, "description": "Source position to resume a partial result at (its `cursor`); default 0."},
                    },
                    "required": ["query"],
                },
            }),
        ),
        (
            "command",
            json!({
                "description": "Run any other ferros command (for example `pin acc`, `unpin 1`, `pins`, `breakpoints`, `delete 1`, `frame 2`, `threads`, `catch panic`, `memory`, `disassemble`) with its arguments in CLI syntax. `catch` with args `err on` stops at each `?` that passes an `Err` up; `err record` keeps them without a stop, and `err chains` then lists the functions each error went through, also after the program has exited. Resume commands answer `state: running` at once; call `wait` for the stop.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "command": {"type": "string", "description": "Command name, such as `frame`."},
                        "args": {"type": "string", "description": "Arguments as typed at the ferros prompt, such as `2`."},
                    },
                    "required": ["command"],
                },
            }),
        ),
        (
            "quit",
            no_args("End the session: a launched program is killed, an attached one released."),
        ),
    ];
    let tools: Vec<Value> = tools
        .into_iter()
        .map(|(name, mut tool)| {
            tool["name"] = json!(name);
            tool
        })
        .collect();
    json!({"tools": tools})
}
