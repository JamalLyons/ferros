//! Deterministic golden token-budget benchmark for agent observations (issue #1267).
//!
//! Runs each of the six review sessions from epic #1259 through `ferros launch --json -c`,
//! normalizes volatile paths/addresses/IDs while preserving realistic BPE token lengths,
//! gives std frames the form they have when std ships no debug info (Homebrew's does not,
//! rustup's does), so one golden serves both toolchains,
//! counts tokens per observation with `o200k_base` (`tiktoken-rs`), and compares against
//! tracked golden files under `crates/ferros-tests/golden/token_budget/`.
//!
//! Any observation (or session total) whose token count changes by more than 10% fails
//! until blessed with `FERROS_BLESS=1`:
//!
//! ```sh
//! FERROS_BLESS=1 cargo nextest run -p ferros-tests --test native token_budget::
//! ```
#![cfg(target_os = "macos")]

use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;

use ferros_protocol::Message;
use ferros_tests::harness::{self, TestContext};
use ferros_tests::{fixture, golden, scratch, transcript};
use serde_json::{Value, json};
use tiktoken_rs::CoreBPE;

/// Tokenizer name recorded in every golden file.
const TOKENIZER_NAME: &str = "o200k_base";

/// Maximum allowed token-count drift (percentage, inclusive) before failing.
const MAX_DELTA_PERCENT: usize = 10;

/// Canonical fixed-length repository root used when normalizing paths for token counting.
const CANONICAL_REPO_ROOT: &str = "/workspace/ferros";

/// Repeating hex digits used to replace volatile ASLR addresses without collapsing BPE length.
const CANONICAL_HEX_DIGITS: &str = "104a8bf40c2e5d79";

/// JSON numeric ID fields normalized to fixed-length integers for deterministic token counts.
const JSON_ID_REPLACEMENTS: &[(&str, &str)] = &[("\"pid\":", "42424"), ("\"thread_id\":", "89631")];

/// One scripted CLI command and its marker-normalized label for the golden file.
struct Step
{
    command: String,
    label: String,
}

impl Step
{
    fn literal(command: &str) -> Self
    {
        Self {
            command: command.to_owned(),
            label: command.to_owned(),
        }
    }

    fn break_at(fixture: &ferros_tests::Fixture, marker: &str) -> Self
    {
        let line = fixture.marker_line(marker);
        Self {
            command: format!("break token_budget/main.rs:{line}"),
            label: format!("break token_budget/main.rs:<line:{marker}>"),
        }
    }
}

/// Measured token and byte counts for one command's JSON response.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Observation
{
    index: usize,
    command: String,
    tokens: usize,
    bytes: usize,
}

/// Measured token budget for one benchmark session.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SessionBudget
{
    session: String,
    total_tokens: usize,
    total_bytes: usize,
    observations: Vec<Observation>,
}

impl SessionBudget
{
    fn to_json(&self) -> Value
    {
        let observations: Vec<Value> = self
            .observations
            .iter()
            .map(|obs| {
                json!({
                    "index": obs.index,
                    "command": obs.command,
                    "tokens": obs.tokens,
                    "bytes": obs.bytes,
                })
            })
            .collect();
        json!({
            "session": self.session,
            "tokenizer": TOKENIZER_NAME,
            "max_delta_percent": MAX_DELTA_PERCENT,
            "total_tokens": self.total_tokens,
            "total_bytes": self.total_bytes,
            "observations": observations,
        })
    }

    fn from_json(value: &Value) -> Result<Self, String>
    {
        let session = value["session"]
            .as_str()
            .ok_or_else(|| "golden missing string 'session'".to_owned())?
            .to_owned();
        let tokenizer = value["tokenizer"]
            .as_str()
            .ok_or_else(|| "golden missing string 'tokenizer'".to_owned())?;
        if tokenizer != TOKENIZER_NAME {
            return Err(format!(
                "golden tokenizer mismatch: expected {TOKENIZER_NAME}, got {tokenizer}"
            ));
        }
        let total_tokens = usize::try_from(
            value["total_tokens"]
                .as_u64()
                .ok_or_else(|| "golden missing u64 'total_tokens'".to_owned())?,
        )
        .map_err(|_| "golden 'total_tokens' overflows usize".to_owned())?;
        let total_bytes = usize::try_from(
            value["total_bytes"]
                .as_u64()
                .ok_or_else(|| "golden missing u64 'total_bytes'".to_owned())?,
        )
        .map_err(|_| "golden 'total_bytes' overflows usize".to_owned())?;
        let items = value["observations"]
            .as_array()
            .ok_or_else(|| "golden missing array 'observations'".to_owned())?;
        let mut observations = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
            let index = usize::try_from(
                item["index"]
                    .as_u64()
                    .ok_or_else(|| format!("observation {idx} missing 'index'"))?,
            )
            .map_err(|_| format!("observation {idx} 'index' overflows usize"))?;
            let command = item["command"]
                .as_str()
                .ok_or_else(|| format!("observation {idx} missing 'command'"))?
                .to_owned();
            let tokens = usize::try_from(
                item["tokens"]
                    .as_u64()
                    .ok_or_else(|| format!("observation {idx} missing 'tokens'"))?,
            )
            .map_err(|_| format!("observation {idx} 'tokens' overflows usize"))?;
            let bytes = usize::try_from(
                item["bytes"]
                    .as_u64()
                    .ok_or_else(|| format!("observation {idx} missing 'bytes'"))?,
            )
            .map_err(|_| format!("observation {idx} 'bytes' overflows usize"))?;
            observations.push(Observation {
                index,
                command,
                tokens,
                bytes,
            });
        }
        Ok(Self {
            session,
            total_tokens,
            total_bytes,
            observations,
        })
    }
}

/// Shared `o200k_base` BPE instance.
fn tokenizer() -> &'static CoreBPE
{
    static BPE: OnceLock<CoreBPE> = OnceLock::new();
    BPE.get_or_init(|| tiktoken_rs::o200k_base().expect("initialize o200k_base tokenizer"))
}

/// Count `o200k_base` tokens in `text`.
fn count_tokens(text: &str) -> usize
{
    tokenizer().encode_with_special_tokens(text).len()
}

/// Normalize volatile paths, hex addresses, and process/thread IDs into fixed realistic
/// values so token counts are deterministic across machines and ASLR layouts while
/// preserving realistic BPE token lengths.
fn normalize_for_tokens(text: &str) -> String
{
    let root = golden::repo_root();
    let root_str = root.display().to_string();
    let mut normalized = text.replace(&root_str, CANONICAL_REPO_ROOT);
    if let Ok(canonical) = std::fs::canonicalize(&root) {
        let canonical_str = canonical.display().to_string();
        if canonical_str != root_str {
            normalized = normalized.replace(&canonical_str, CANONICAL_REPO_ROOT);
        }
    }

    let mut out = String::with_capacity(normalized.len());
    let mut rest = normalized.as_str();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("0x") {
            let tail = after.trim_start_matches(|c: char| c.is_ascii_hexdigit());
            let digits = after.len() - tail.len();
            if digits > 0 {
                out.push_str("0x");
                for i in 0..digits {
                    let ch = CANONICAL_HEX_DIGITS.as_bytes()[i % CANONICAL_HEX_DIGITS.len()] as char;
                    out.push(ch);
                }
                rest = tail;
                continue;
            }
        }
        if let Some((prefix, canonical, after)) = JSON_ID_REPLACEMENTS
            .iter()
            .copied()
            .find_map(|(prefix, canonical)| Some((prefix, canonical, rest.strip_prefix(prefix)?)))
        {
            let tail = after.trim_start_matches(|c: char| c.is_ascii_digit());
            if tail.len() < after.len() {
                out.push_str(prefix);
                out.push_str(canonical);
                rest = tail;
                continue;
            }
        }
        let mut chars = rest.chars();
        if let Some(ch) = chars.next() {
            out.push(ch);
        }
        rest = chars.as_str();
    }
    out
}

/// Give the std frames in a response's `data.frames` the form they have in a program whose
/// std carries no DWARF: no inlined frames, no source location, names from the symbol
/// table. rustup's std ships debug info and Homebrew's does not, which alone changes a panic
/// backtrace's size by 80%. A response without std frames is returned unchanged.
fn normalize_std_frames(line: &str) -> String
{
    let mut response: Value = serde_json::from_str(line).expect("response JSON");
    let Some(frames) = response["data"]["frames"].as_array_mut() else {
        return line.to_owned();
    };
    if !frames.iter().any(|frame| frame["origin"] == "std") {
        return line.to_owned();
    }
    frames.retain(|frame| frame["origin"] != "std" || frame["kind"] != "inlined");
    for (index, frame) in frames.iter_mut().enumerate() {
        frame["index"] = json!(index);
        if frame["origin"] == "std" {
            frame["location"] = Value::Null;
            frame["symbol_source"] = json!("symbol_table");
        }
    }
    response.to_string()
}

/// Whether `actual` differs from `expected` by more than [`MAX_DELTA_PERCENT`]%.
fn exceeds_threshold(expected: usize, actual: usize) -> bool
{
    if expected == 0 {
        return actual != 0;
    }
    actual.abs_diff(expected).saturating_mul(100) > expected.saturating_mul(MAX_DELTA_PERCENT)
}

/// Format a signed percentage delta from `expected` to `actual`.
fn format_delta_pct(expected: usize, actual: usize) -> String
{
    if expected == 0 {
        return if actual == 0 { "+0.0%".to_owned() } else { "+inf%".to_owned() };
    }
    let sign = if actual >= expected { "+" } else { "-" };
    let tenths = actual.abs_diff(expected).saturating_mul(1000) / expected;
    format!("{sign}{}.{}%", tenths / 10, tenths % 10)
}

/// Compare `actual` against the golden JSON file at `path`, or write it when `bless` is true.
fn check_budget_file(path: &Path, actual: &SessionBudget, bless: bool) -> Result<(), String>
{
    let serialized = format!(
        "{}\n",
        serde_json::to_string_pretty(&actual.to_json()).expect("serialize token budget")
    );
    if bless {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create golden directory {}: {err}", parent.display()))?;
        }
        std::fs::write(path, &serialized).map_err(|err| format!("failed to write golden file {}: {err}", path.display()))?;
        return Ok(());
    }

    let expected_text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "missing token budget golden file: {}\nrun with {}=1 cargo nextest run -p ferros-tests --test native \
                 token_budget:: to create it\n\nmeasured:\n{serialized}",
                path.display(),
                golden::BLESS_ENV
            ));
        }
        Err(err) => {
            return Err(format!("failed to read golden file {}: {err}", path.display()));
        }
    };
    let expected_json: Value =
        serde_json::from_str(&expected_text).map_err(|err| format!("invalid JSON in {}: {err}", path.display()))?;
    let expected = SessionBudget::from_json(&expected_json)?;

    let mut failures = Vec::new();
    if expected.session != actual.session {
        failures.push(format!(
            "session name mismatch: golden={}, actual={}",
            expected.session, actual.session
        ));
    }
    if expected.observations.len() != actual.observations.len() {
        failures.push(format!(
            "observation count mismatch: golden={}, actual={}",
            expected.observations.len(),
            actual.observations.len()
        ));
    }
    for (golden_obs, actual_obs) in expected.observations.iter().zip(&actual.observations) {
        if golden_obs.command != actual_obs.command {
            failures.push(format!(
                "observation #{} command mismatch: golden={:?}, actual={:?}",
                golden_obs.index, golden_obs.command, actual_obs.command
            ));
            continue;
        }
        if exceeds_threshold(golden_obs.tokens, actual_obs.tokens) {
            let delta = format_delta_pct(golden_obs.tokens, actual_obs.tokens);
            let mut line = format!(
                "observation #{} ({}) drifted by {delta}",
                actual_obs.index, actual_obs.command
            );
            let _ = write!(
                line,
                " (golden={}, actual={}, limit=±{MAX_DELTA_PERCENT}%)",
                golden_obs.tokens, actual_obs.tokens
            );
            failures.push(line);
        }
    }
    if exceeds_threshold(expected.total_tokens, actual.total_tokens) {
        let delta = format_delta_pct(expected.total_tokens, actual.total_tokens);
        let mut line = format!("session total drifted by {delta}");
        let _ = write!(
            line,
            " (golden={}, actual={}, limit=±{MAX_DELTA_PERCENT}%)",
            expected.total_tokens, actual.total_tokens
        );
        failures.push(line);
    }

    if failures.is_empty() {
        return Ok(());
    }

    let mut msg = String::new();
    let _ = writeln!(
        msg,
        "token budget exceeded ±{MAX_DELTA_PERCENT}% threshold for session '{}' ({}):",
        actual.session,
        path.display()
    );
    for failure in &failures {
        let _ = writeln!(msg, "  - {failure}");
    }
    let _ = writeln!(
        msg,
        "\nrun with {}=1 cargo nextest run -p ferros-tests --test native token_budget:: to bless intentional changes",
        golden::BLESS_ENV
    );
    Err(msg)
}

/// Runs `body` under [`harness::run`] after `ferros` is built and signed.
fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let _ = transcript::ferros_bin();
    harness::run(body);
}

/// Execute `steps` against `token_budget` with `scenario` via `ferros launch --json -c`,
/// measure `o200k_base` tokens per command response, and assert against the session golden.
fn benchmark_session(t: &TestContext, session: &str, scenario: &str, steps: &[Step])
{
    let _ = benchmark_session_with_data_tokens(t, session, scenario, steps);
}

/// Like [`benchmark_session`], also returning the `o200k_base` token count of each
/// response's normalized `data` payload (excluding the outer contract-v1 envelope).
fn benchmark_session_with_data_tokens(t: &TestContext, session: &str, scenario: &str, steps: &[Step]) -> Vec<usize>
{
    let fixture = fixture!("token_budget");
    let tag = t.tag();
    let commands: Vec<&str> = steps.iter().map(|step| step.command.as_str()).collect();
    let out = transcript::launch_batch_with(&tag, &fixture, &["--json"], &[scenario], &commands, None);
    assert!(
        out.status.success(),
        "session '{session}' failed with {}: {out:?}",
        out.status
    );
    assert_eq!(out.stderr, "", "session '{session}' wrote to stderr: {out:?}");

    let mut response_lines = Vec::new();
    for line in out.stdout.lines() {
        let msg = Message::from_line(line)
            .unwrap_or_else(|err| panic!("session '{session}': invalid JSON line: {err}\nline: {line}"));
        match msg {
            Message::Response(_) => response_lines.push(line),
            Message::Event(_) => {}
            Message::Error(err) => panic!("session '{session}' emitted unexpected error envelope: {err:#?}"),
        }
    }
    assert_eq!(
        response_lines.len(),
        steps.len(),
        "session '{session}' response count mismatch\nstdout:\n{}",
        out.stdout
    );

    let mut observations = Vec::with_capacity(steps.len());
    let mut data_tokens = Vec::with_capacity(steps.len());
    let mut total_tokens = 0_usize;
    let mut total_bytes = 0_usize;
    for (index, (step, raw_line)) in steps.iter().zip(response_lines).enumerate() {
        let normalized = normalize_for_tokens(&normalize_std_frames(raw_line));
        let tokens = count_tokens(&normalized);
        let bytes = normalized.len();
        let parsed: Value = serde_json::from_str(&normalized).expect("normalized response JSON");
        data_tokens.push(count_tokens(&parsed["data"].to_string()));
        total_tokens += tokens;
        total_bytes += bytes;
        observations.push(Observation {
            index,
            command: step.label.clone(),
            tokens,
            bytes,
        });
    }

    let budget = SessionBudget {
        session: session.to_owned(),
        total_tokens,
        total_bytes,
        observations,
    };
    let path = golden::golden_path(&format!("token_budget/{session}.json"));
    if let Err(message) = check_budget_file(&path, &budget, golden::is_bless()) {
        panic!("{message}");
    }
    data_tokens
}

/// Session 1: nested panic with `catch panic`, `continue`, `backtrace`, and `locals`.
#[test]
fn nested_panic()
{
    run(|t| {
        let steps = vec![
            Step::literal("catch panic"),
            Step::literal("continue"),
            Step::literal("backtrace"),
            Step::literal("locals"),
        ];
        benchmark_session(t, "nested_panic", "nested-panic", &steps);
    });
}

/// Session 2: Vec loop invariant with repeated breakpoint hits, `locals`, and `print`.
#[test]
fn vec_loop_invariant()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let steps = vec![
            Step::break_at(&fixture, "vec_loop_hit"),
            Step::literal("continue"),
            Step::literal("locals"),
            Step::literal("continue"),
            Step::literal("locals"),
            Step::literal("print items"),
            Step::literal("print running_sum"),
        ];
        benchmark_session(t, "vec_loop_invariant", "vec-invariant", &steps);
    });
}

/// Session 3: 3,000-entry `HashMap` with `print map`, default `expand_value`, and key lookup.
#[test]
fn large_hashmap()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let steps = vec![
            Step::break_at(&fixture, "large_hashmap_inspect"),
            Step::literal("continue"),
            Step::literal("print map"),
            Step::literal("expand_value 1"),
            Step::literal("print map[\"key_1500\"]"),
        ];
        benchmark_session(t, "large_hashmap", "large-hashmap", &steps);
    });
}

/// Session 3b (#1277): the same 3,000-entry `HashMap`, filtered in the debugger with
/// `query`: the one negative value, then its length. The query path must stay under 150
/// `o200k_base` tokens per response.
#[test]
fn large_hashmap_query()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let steps = vec![
            Step::break_at(&fixture, "large_hashmap_inspect"),
            Step::literal("continue"),
            Step::literal("query map | where < 0"),
            Step::literal("query map | len"),
        ];
        benchmark_session(t, "large_hashmap_query", "large-hashmap", &steps);
    });
}

/// Session 4: stuck Tokio task with `tasks`, selecting parked and stuck tasks, and `locals`.
#[test]
fn stuck_tokio()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let steps = vec![
            Step::break_at(&fixture, "stuck_tokio_inspect"),
            Step::literal("continue"),
            Step::literal("tasks"),
            Step::literal("task 1"),
            Step::literal("locals"),
            Step::literal("task 6"),
            Step::literal("locals"),
        ];
        benchmark_session(t, "stuck_tokio", "stuck-tokio", &steps);
    });
}

/// Session 4 with `tasks --chains`: the stuck task is found in two calls after the stop,
/// the grouped tasks and the chain of the odd one out (#1278).
#[test]
fn stuck_tokio_chains()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let steps = vec![
            Step::break_at(&fixture, "stuck_tokio_inspect"),
            Step::literal("continue"),
            Step::literal("tasks --chains"),
            Step::literal("backtrace --async 6"),
        ];
        benchmark_session(t, "stuck_tokio_chains", "stuck-tokio", &steps);
    });
}

/// Session 5: deeply nested generic Rust types with `locals` and `print`.
#[test]
fn nested_generics()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let steps = vec![
            Step::break_at(&fixture, "nested_generics_inspect"),
            Step::literal("continue"),
            Step::literal("locals"),
            Step::literal("print chain"),
        ];
        benchmark_session(t, "nested_generics", "nested-generics", &steps);
    });
}

/// Session 6: 20-line stepping with `next` and `locals` at every line.
#[test]
fn twenty_line_step()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let mut steps = vec![Step::break_at(&fixture, "step_start"), Step::literal("continue")];
        for _ in 0..20 {
            steps.push(Step::literal("next"));
            steps.push(Step::literal("locals"));
        }
        benchmark_session(t, "twenty_line_step", "twenty-line-step", &steps);
    });
}

/// Maximum average `data` payload tokens per delta step (#1275 target: ~52 tokens/step).
const DELTA_STEP_MAX_DATA_TOKENS: usize = 55;

/// Minimum shrink factor for the 20 stepping `data` payloads (excluding the fixed 23-token
/// contract-v1 JSON-lines outer envelope) in delta mode (#1275).
const DELTA_STEP_DATA_MIN_SHRINK: usize = 8;

/// Session 6 in delta mode (#1275): stepping 20 lines with `--delta --view agent`
/// reports only the changed variable on each step and lists the rest in `same`.
///
/// Checks the blessed `--json` golden (`twenty_line_step_delta.json`, >5x smaller than
/// `twenty_line_step` even including all 22 contract-v1 envelopes) and verifies that the
/// 20 stepping stop payloads (`data`) average at most 55 tokens and shrink by at least 8x
/// compared to the v1 `next` + `locals` payloads.
#[test]
fn twenty_line_step_delta()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let mut steps = vec![
            Step::break_at(&fixture, "step_start"),
            Step::literal("continue --delta --view agent"),
        ];
        for _ in 0..20 {
            steps.push(Step::literal("next --delta --view agent"));
        }
        let delta_data_tokens = benchmark_session_with_data_tokens(t, "twenty_line_step_delta", "twenty-line-step", &steps);
        assert_session_shrinks("twenty_line_step_delta", "twenty_line_step", AGENT_VIEW_MIN_SHRINK);

        // Compare the 20 stepping turns' `data` payloads against v1 `next` + `locals`.
        let step_data_sum: usize = delta_data_tokens[2..].iter().sum();
        let avg_step_data = step_data_sum / 20;
        assert!(
            avg_step_data <= DELTA_STEP_MAX_DATA_TOKENS,
            "average delta step data payload is {avg_step_data} tokens (limit {DELTA_STEP_MAX_DATA_TOKENS})"
        );
        // Each v1 stepping turn is two responses (`next` + `locals`); subtract the exact
        // outer envelope tokens so `data` payloads are compared on equal footing.
        let next_env = count_tokens(r#"{"version":1,"kind":"response","id":null,"command":"next","type":"stop","data":{}}"#)
            .saturating_sub(1);
        let locals_env =
            count_tokens(r#"{"version":1,"kind":"response","id":null,"command":"locals","type":"locals","data":{}}"#)
                .saturating_sub(1);
        let v1_path = golden::golden_path("token_budget/twenty_line_step.json");
        let v1_text = std::fs::read_to_string(&v1_path).expect("read twenty_line_step.json");
        let v1 = SessionBudget::from_json(&serde_json::from_str(&v1_text).expect("parse")).expect("budget");
        let v1_step_total: usize = v1.observations[2..].iter().map(|obs| obs.tokens).sum();
        let v1_step_data = v1_step_total.saturating_sub(20 * (next_env + locals_env));
        let actual = format!("{step_data_sum} tokens (avg {avg_step_data}/step)");
        let baseline = format!("{v1_step_data} tokens");
        assert!(
            step_data_sum * DELTA_STEP_DATA_MIN_SHRINK <= v1_step_data,
            "delta stepping data {actual} is not {DELTA_STEP_DATA_MIN_SHRINK}x smaller than v1 stepping data {baseline}"
        );
    });
}

/// The agent-view stop bundle (#1272) must make a session at least this many times
/// smaller than its v1 golden.
const AGENT_VIEW_MIN_SHRINK: usize = 5;

/// Assert the blessed session `compact` is at least `min_shrink` times smaller than `v1`.
fn assert_session_shrinks(compact: &str, v1: &str, min_shrink: usize)
{
    let total = |session: &str| {
        let path = golden::golden_path(&format!("token_budget/{session}.json"));
        let text = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
        let value: Value = serde_json::from_str(&text).expect("golden JSON");
        SessionBudget::from_json(&value).expect("golden budget").total_tokens
    };
    let (compact_total, v1_total) = (total(compact), total(v1));
    let shown = format!("'{compact}' ({compact_total} tokens)");
    let baseline = format!("'{v1}' ({v1_total} tokens)");
    assert!(
        compact_total * min_shrink <= v1_total,
        "session {shown} is not {min_shrink}x smaller than {baseline}"
    );
}

/// Assert the blessed agent-view session `agent` is at least
/// [`AGENT_VIEW_MIN_SHRINK`] times smaller than the v1 session `v1`.
fn assert_agent_view_shrinks(agent: &str, v1: &str)
{
    assert_session_shrinks(agent, v1, AGENT_VIEW_MIN_SHRINK);
}

/// Session 1 in the agent view: one `continue` brings the operands, user frames and
/// locals the v1 session reads with `backtrace` and `locals`.
#[test]
fn nested_panic_agent_view()
{
    run(|t| {
        let steps = vec![
            Step::literal("catch panic"),
            Step::literal("continue --show operands,locals,bt:4 --view agent"),
        ];
        benchmark_session(t, "nested_panic_agent", "nested-panic", &steps);
        assert_agent_view_shrinks("nested_panic_agent", "nested_panic");
    });
}

/// Session 2 in the agent view: each loop hit's `continue` brings the values of the
/// invariant the stopped line names, which the v1 session reads with `locals` and
/// `print`.
#[test]
fn vec_loop_invariant_agent_view()
{
    run(|t| {
        let fixture = fixture!("token_budget");
        let steps = vec![
            Step::break_at(&fixture, "vec_loop_hit"),
            Step::literal("continue --show operands --view agent"),
            Step::literal("continue --show operands --view agent"),
        ];
        benchmark_session(t, "vec_loop_invariant_agent", "vec-invariant", &steps);
        assert_agent_view_shrinks("vec_loop_invariant_agent", "vec_loop_invariant");
    });
}

/// A backtrace through a std with debug info (rustup) counts like one through a std without
/// it (Homebrew); user frames keep their inlined frames and locations.
#[test]
fn std_frames_normalize_alike_with_and_without_std_debug_info()
{
    let frame = |index: usize, kind: &str, origin: &str, source: &str, location: Value| json!({"index": index, "kind": kind, "origin": origin, "symbol_source": source, "location": location});
    let at = |line: u32| json!({"file": "lib.rs", "line": line, "column": 0});
    let reply = |frames: Vec<Value>| json!({"data": {"frames": frames}}).to_string();
    let with_debug_info = reply(vec![
        frame(0, "physical", "std", "debug_info", at(882)),
        frame(1, "inlined", "user", "debug_info", at(53)),
        frame(2, "physical", "user", "debug_info", at(61)),
        frame(3, "inlined", "std", "debug_info", at(581)),
        frame(4, "physical", "std", "debug_info", at(175)),
    ]);
    let without = reply(vec![
        frame(0, "physical", "std", "symbol_table", Value::Null),
        frame(1, "inlined", "user", "debug_info", at(53)),
        frame(2, "physical", "user", "debug_info", at(61)),
        frame(3, "physical", "std", "symbol_table", Value::Null),
    ]);
    assert_eq!(normalize_std_frames(&with_debug_info), without);
    assert_eq!(normalize_std_frames(&without), without);
}

/// Pure threshold check: drifting by <=10% passes, >10% (either direction) fails until blessed.
#[test]
fn threshold_rejects_changes_above_ten_percent_until_blessed()
{
    let dir = scratch::create_dir("ferros-token-budget-unit");
    let path = dir.join("sample.json");

    let make = |tokens: usize| SessionBudget {
        session: "sample".to_owned(),
        total_tokens: tokens,
        total_bytes: tokens * 4,
        observations: vec![Observation {
            index: 0,
            command: "locals".to_owned(),
            tokens,
            bytes: tokens * 4,
        }],
    };

    let baseline = make(100);
    // Missing golden fails with a bless hint.
    let missing = check_budget_file(&path, &baseline, false).expect_err("missing golden must fail");
    assert!(missing.contains("missing token budget golden file"), "{missing}");
    assert!(missing.contains("FERROS_BLESS=1"), "{missing}");

    // Bless writes the baseline.
    check_budget_file(&path, &baseline, true).expect("bless baseline");
    check_budget_file(&path, &baseline, false).expect("exact match passes");

    // +10% and -10% are within threshold.
    check_budget_file(&path, &make(110), false).expect("+10% passes");
    check_budget_file(&path, &make(90), false).expect("-10% passes");

    // +11% regression fails with diagnostic and bless hint.
    let regressed = check_budget_file(&path, &make(111), false).expect_err("+11% must fail");
    assert!(regressed.contains("drifted by +11.0%"), "{regressed}");
    assert!(regressed.contains("FERROS_BLESS=1"), "{regressed}");

    // -11% improvement also fails until blessed so gains are recorded explicitly.
    let shrunk = check_budget_file(&path, &make(89), false).expect_err("-11% must fail");
    assert!(shrunk.contains("drifted by -11.0%"), "{shrunk}");

    // Blessing updates the golden file and the new value passes.
    check_budget_file(&path, &make(89), true).expect("bless new baseline");
    check_budget_file(&path, &make(89), false).expect("blessed baseline passes");

    let _ = std::fs::remove_dir_all(&dir);
}
