//! Render map and set entries from a stopped Rust program (issue #389).
#![cfg(target_os = "macos")]

use std::collections::BTreeSet;

use ferros_tests::transcript::JsonSession;
use ferros_tests::{fixture, harness, transcript};
use serde_json::{Value, json};

fn entries(text: &str) -> BTreeSet<&str>
{
    let body = text.strip_prefix('{').and_then(|text| text.strip_suffix('}')).expect(text);
    body.split(", ").collect()
}

#[test]
fn print_shows_map_and_set_entries_with_limits()
{
    const PRINTS: &[&str] = &[
        "continue",
        "print hash",
        "print empty_hash",
        "print wide_hash",
        "print set",
        "print unit_set",
        "print tree",
        "print empty_tree",
        "print wide_tree",
        "quit",
    ];
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_maps");
        let break_at = format!("break values_maps.rs:{}", fixture.marker_line("inspect"));
        let mut commands = vec![break_at.as_str()];
        commands.extend(PRINTS);
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands).without_value_handles();
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        let render = |name: &str| {
            let prefix = format!("{name}: ");
            run.stdout
                .lines()
                .find_map(|line| line.strip_prefix(&prefix)?.split_once(" = ").map(|(_, value)| value))
                .unwrap_or_else(|| panic!("{name}:\n{}", run.stdout))
        };
        assert_eq!(
            entries(render("hash")),
            BTreeSet::from([r#""alpha": 1"#, r#""café": 2"#, r#""gamma": 4"#])
        );
        assert_eq!(entries(render("set")), BTreeSet::from(["5", "8", "13"]));
        assert_eq!(render("unit_set"), "{()}");
        assert_eq!(render("empty_hash"), "{}");
        assert_eq!(render("empty_tree"), "{}");

        let tree: Vec<_> = (0..15)
            .map(|n| format!("{n}: {:?}", if n % 2 == 0 { "even" } else { "odd" }))
            .collect();
        assert_eq!(render("tree"), format!("{{{}}}", tree.join(", ")));
        let tree_prefix: Vec<_> = (0..16).map(|n| format!(r#"{n}: "item""#)).collect();
        assert_eq!(render("wide_tree"), format!("{{{}, ...}} (len: 256)", tree_prefix.join(", ")));

        let wide_hash = render("wide_hash");
        let shown = wide_hash
            .strip_prefix('{')
            .and_then(|body| body.strip_suffix(", ...} (len: 40)"))
            .expect(wide_hash);
        let pairs: Vec<_> = shown.split(", ").collect();
        assert_eq!(pairs.len(), 16, "{wide_hash}");
        let mut keys = BTreeSet::new();
        for pair in pairs {
            let (key, value) = pair.split_once(": ").expect(pair);
            let key = key.parse::<u32>().expect(pair);
            assert!(key < 40 && keys.insert(key), "{wide_hash}");
            assert_eq!(value.parse::<u32>().expect(pair), key + 100);
        }
    });
}

fn hex_bytes(hex: &str) -> Vec<u8>
{
    assert!(hex.len().is_multiple_of(2), "odd hex length: {hex}");
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect(hex))
        .collect()
}

fn rpc_request(session: &mut JsonSession, next_id: &mut u64, method: &str, params: &Value) -> Value
{
    let id = *next_id;
    *next_id += 1;
    session.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string());
    loop {
        let line = session.next_line();
        let msg: Value = serde_json::from_str(&line).unwrap_or_else(|err| panic!("{err}: {line}"));
        if msg.get("id").and_then(Value::as_u64) == Some(id) {
            assert!(msg.get("error").is_none(), "{method} failed: {msg}");
            return msg["result"]["data"].clone();
        }
    }
}

fn wait_stopped(session: &mut JsonSession)
{
    loop {
        let line = session.next_line();
        let msg: Value = serde_json::from_str(&line).unwrap_or_else(|err| panic!("{err}: {line}"));
        if msg.get("method").and_then(Value::as_str) == Some("event/stopped") {
            return;
        }
    }
}

/// Issue #1262: `print m[key]` on `HashMap` and `BTreeMap` reports the entry value's own
/// address (not the map's address) and `scope: null` (not `"local"`).
#[test]
fn print_map_key_reports_entry_address_and_null_scope()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_maps");
        let mut session = JsonSession::launch(t.tag(), &fixture, &["rpc", "launch"], &[]);
        let mut next_id = 1u64;

        let _ = rpc_request(
            &mut session,
            &mut next_id,
            "break",
            &json!({"file": "values_maps.rs", "line": fixture.marker_line("inspect")}),
        );
        let _ = rpc_request(&mut session, &mut next_id, "continue", &json!({}));
        wait_stopped(&mut session);

        // HashMap<String, u32>: `hash["alpha"]` is `1_u32` living in the map's table,
        // not at the local `hash`'s stack address.
        let hash_map = rpc_request(&mut session, &mut next_id, "print", &json!({"path": "hash"}));
        let hash_map_addr = hash_map["variable"]["address"]
            .as_str()
            .expect("hash has a stack address")
            .to_owned();
        assert_eq!(hash_map["variable"]["scope"], "local", "{hash_map}");

        let hash_entry = rpc_request(&mut session, &mut next_id, "print", &json!({"path": r#"hash["alpha"]"#}));
        assert_eq!(hash_entry["variable"]["value"], "1", "{hash_entry}");
        assert!(
            hash_entry["variable"]["scope"].is_null(),
            "map entry must not report scope=local: {hash_entry}"
        );
        let hash_entry_addr = hash_entry["variable"]["address"]
            .as_str()
            .unwrap_or_else(|| panic!("hash entry missing address: {hash_entry}"))
            .to_owned();
        assert_ne!(
            hash_entry_addr, hash_map_addr,
            "map entry address must not be the map's address: {hash_entry}"
        );
        let mem = rpc_request(
            &mut session,
            &mut next_id,
            "memory",
            &json!({"address": hash_entry_addr, "length": 4}),
        );
        let bytes = hex_bytes(mem["hex"].as_str().expect("memory hex"));
        assert_eq!(
            u32::from_le_bytes(bytes.try_into().expect("4 bytes")),
            1,
            "memory at hash[\"alpha\"] address should hold 1_u32: {mem}"
        );

        // BTreeMap<u32, &str>: `tree[2]` is `"even"` (&str fat pointer in a B-tree node).
        let tree_map = rpc_request(&mut session, &mut next_id, "print", &json!({"path": "tree"}));
        let tree_map_addr = tree_map["variable"]["address"]
            .as_str()
            .expect("tree has a stack address")
            .to_owned();
        assert_eq!(tree_map["variable"]["scope"], "local", "{tree_map}");

        let tree_entry = rpc_request(&mut session, &mut next_id, "print", &json!({"path": "tree[2]"}));
        assert_eq!(tree_entry["variable"]["value"], r#""even""#, "{tree_entry}");
        assert!(
            tree_entry["variable"]["scope"].is_null(),
            "BTreeMap entry must not report scope=local: {tree_entry}"
        );
        let tree_entry_addr = tree_entry["variable"]["address"]
            .as_str()
            .unwrap_or_else(|| panic!("tree entry missing address: {tree_entry}"))
            .to_owned();
        assert_ne!(
            tree_entry_addr, tree_map_addr,
            "BTreeMap entry address must not be the map's address: {tree_entry}"
        );
        let mem = rpc_request(
            &mut session,
            &mut next_id,
            "memory",
            &json!({"address": tree_entry_addr, "length": 16}),
        );
        let bytes = hex_bytes(mem["hex"].as_str().expect("memory hex"));
        let ptr = u64::from_le_bytes(bytes[0..8].try_into().expect("ptr"));
        let len = u64::from_le_bytes(bytes[8..16].try_into().expect("len"));
        assert_eq!(len, 4, "BTreeMap entry &str len should be 4: {mem}");
        let str_mem = rpc_request(
            &mut session,
            &mut next_id,
            "memory",
            &json!({"address": format!("{ptr:#x}"), "length": 4}),
        );
        assert_eq!(
            hex_bytes(str_mem["hex"].as_str().expect("str hex")),
            b"even",
            "memory at BTreeMap entry &str ptr should hold \"even\": {str_mem}"
        );

        let _ = rpc_request(&mut session, &mut next_id, "quit", &json!({}));
        let (status, _) = session.wait_exit();
        assert!(status.success(), "ferros exited with {status:?}");
    });
}

/// Issue #1277: `query` filters a 3,000-entry map in the debugger. `m | where is Err`
/// returns the four `Err` entries and reports the map's 3,000 entries as `total`, over
/// the JSON-RPC request and the REPL alike.
#[test]
fn query_filters_a_3000_entry_map_server_side()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_maps");
        let mut session = JsonSession::launch(t.tag(), &fixture, &["rpc", "launch"], &[]);
        let mut next_id = 1u64;

        let _ = rpc_request(
            &mut session,
            &mut next_id,
            "break",
            &json!({"file": "values_maps.rs", "line": fixture.marker_line("inspect")}),
        );
        let _ = rpc_request(&mut session, &mut next_id, "continue", &json!({}));
        wait_stopped(&mut session);

        let errors = rpc_request(&mut session, &mut next_id, "query", &json!({"query": "m | where is Err"}));
        assert_eq!(errors["answer"]["kind"], "nodes", "{errors}");
        assert_eq!(errors["total"], 3000, "{errors}");
        assert_eq!(errors["visited"], 3000, "{errors}");
        assert!(errors["budget_exceeded"].is_null(), "{errors}");
        let names: Vec<&str> = errors["answer"]["nodes"]
            .as_array()
            .expect("matching entries")
            .iter()
            .map(|node| node["name"].as_str().expect("an entry's key"))
            .collect();
        // Entries come in the map's own order: compare them as a set.
        let expected: BTreeSet<&str> = vec!["749", "1499", "2249", "2999"].into_iter().collect();
        assert_eq!(names.into_iter().collect::<BTreeSet<_>>(), expected, "{errors}");
        assert!(errors["stop"].as_u64().is_some(), "{errors}");

        let count = rpc_request(&mut session, &mut next_id, "query", &json!({"query": "m | len"}));
        assert_eq!(count["answer"], json!({"kind": "count", "count": 3000}), "{count}");

        let _ = rpc_request(&mut session, &mut next_id, "quit", &json!({}));
    });
}

/// Issue #1277: the REPL answers `query` as text: the matching entries with their
/// children handles, the visited count, and a count line for `len`.
#[test]
fn query_prints_matches_and_counts_in_the_repl()
{
    let _ = transcript::ferros_bin();
    harness::run(|t| {
        let fixture = fixture!("values_maps");
        let break_at = format!("break values_maps.rs:{}", fixture.marker_line("inspect"));
        let commands = vec![
            break_at.as_str(),
            "continue",
            "query m | where is Err",
            "query m | len",
            "query m | where is Err --start 3000",
            "quit",
        ];
        let run = transcript::launch_batch(&t.tag(), &fixture, &[], &commands).without_value_handles();
        assert!(run.status.success(), "status {:?}, stderr: {}", run.status, run.stderr);
        assert!(run.stdout.contains("1499: "), "{}", run.stdout);
        assert!(run.stdout.contains("(4 matched, 3000 of 3000 visited)"), "{}", run.stdout);
        assert!(run.stdout.contains("\n3000\n"), "{}", run.stdout);
        assert!(run.stdout.contains("no matches"), "{}", run.stdout);
    });
}
