#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

RA_BIN="$CORPUS_DIR/rust-analyzer/target/debug/rust-analyzer"
TMPDIR_RA=$(mktemp -d)
trap 'rm -rf "$TMPDIR_RA"' EXIT

cat > "$TMPDIR_RA/sample.rs" <<'EOF'
struct Point { x: i32, y: i32 }
fn add(a: i32, b: i32) -> i32 {
    let p = Point { x: a, y: b };
    p.x + p.y
}
EOF

echo "--- Running rust-analyzer parse (VERY LARGE, 211MB binary, dev debuginfo=1) ---"
"$RA_BIN" parse < "$TMPDIR_RA/sample.rs" > "$LOG_DIR/05_rust_analyzer_truth.log" 2>&1 || true

# 1. Time to first stop + peak RSS
BATCH_TFS=$(mktemp)
cat > "$BATCH_TFS" <<'EOF'
break parse.rs:31
continue
bt
quit
EOF
echo "=== FERROS TFS ===" > "$LOG_DIR/05_rust_analyzer_ferros_tfs.log"
set +e
run_timeout 120 /usr/bin/time -l "$FERROS" launch --no-tui --capture-output --stdin "$TMPDIR_RA/sample.rs" --batch "$BATCH_TFS" "$RA_BIN" -- parse </dev/null >> "$LOG_DIR/05_rust_analyzer_ferros_tfs.log" 2>&1
echo "=== EXIT CODE: $? ===" >> "$LOG_DIR/05_rust_analyzer_ferros_tfs.log"
set -e
rm -f "$BATCH_TFS"

# 2. Full checklist
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break parse.rs:31
break rust_analyzer::cli::parse::pos
break node_to_json
breakpoints
continue
bt
locals
print self
threads
tasks
next
next
next
next
next
step
step
step
step
step
finish
finish
finish
finish
finish
bt
continue
EOF
echo "=== FERROS FULL ===" > "$LOG_DIR/05_rust_analyzer_ferros.log"
set +e
run_timeout 120 /usr/bin/time -l "$FERROS" launch --no-tui --capture-output --stdin "$TMPDIR_RA/sample.rs" --batch "$BATCH_F" "$RA_BIN" -- parse --json </dev/null >> "$LOG_DIR/05_rust_analyzer_ferros.log" 2>&1
echo "=== EXIT CODE: $? ===" >> "$LOG_DIR/05_rust_analyzer_ferros.log"
set -e
rm -f "$BATCH_F"

# 3. LLDB comparison
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<EOF
b parse.rs:31
b rust_analyzer::cli::parse::pos
b node_to_json
br list
process launch -i $TMPDIR_RA/sample.rs -- parse --json
bt 8
frame variable
thread list
n
n
n
n
n
c
bt 8
frame variable
c
quit
EOF
run_lldb_batch 120 "$LOG_DIR/05_rust_analyzer_lldb.log" "$BATCH_L" "$RA_BIN"
rm -f "$BATCH_L"

echo "Done 05_rust_analyzer"
