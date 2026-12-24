//! `docs/guide/error-codes.md` lists every stable error code once, with its JSON-RPC code
//! and, for each code that sends one, the exact `detail.remedy` text (issue #1058).
//!
//! Reads files only; runs on every OS.

use std::fs;
use std::path::Path;

use ferros_protocol::{ErrorCode, ErrorObject};

#[test]
fn every_code_has_a_row_on_the_error_code_page_with_its_remedy()
{
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guide/error-codes.md");
    let page = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
    for code in ErrorCode::ALL {
        assert_eq!(ErrorObject::new(code.clone(), "m").remedy(), code.remedy(), "{code}");
        let prefix = format!("| `{code}` | `{}` |", code.json_rpc_code());
        let rows: Vec<&str> = page.lines().filter(|line| line.starts_with(&prefix)).collect();
        assert_eq!(rows.len(), 1, "error-codes.md needs one row starting {prefix}");
        let row = rows[0];
        match code.remedy() {
            Some(remedy) => assert!(
                row.ends_with(&format!("| Sent: {remedy} |")),
                "the {code} row must end with `Sent: {remedy}`\n{row}"
            ),
            None => assert!(!row.contains("Sent:"), "{code} sends no remedy\n{row}"),
        }
    }
    let rows = page.lines().filter(|line| line.starts_with("| `")).count();
    assert_eq!(
        rows,
        ErrorCode::ALL.len(),
        "error-codes.md has a row for a code that does not exist"
    );
}
