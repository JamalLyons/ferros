#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

echo "--- Running rusqlite bundled (Rust/C FFI: sqlite3_step + Rust callback from C) ---"
TEST_BIN=$(cd "$CORPUS_DIR/rusqlite" && cargo test --lib --features "bundled functions" --no-run --message-format=json 2>/dev/null | python3 -c 'import sys,json; [print(o["executable"]) for line in sys.stdin if (o:=json.loads(line)).get("executable") and o.get("target",{}).get("kind")==["lib"]]' | tail -1)
echo "rusqlite test binary: $TEST_BIN"

"$TEST_BIN" test_function_half --nocapture --test-threads=1 > "$LOG_DIR/08_rusqlite_truth.log" 2>&1 || true

# 1. Time to first stop + peak RSS
BATCH_TFS=$(mktemp)
cat > "$BATCH_TFS" <<'EOF'
break sqlite3_step
continue
bt
quit
EOF
run_ferros_batch 60 "$LOG_DIR/08_rusqlite_ferros_tfs.log" "$BATCH_TFS" "$TEST_BIN" -- test_function_half --nocapture --test-threads=1
rm -f "$BATCH_TFS"

# 2. Full checklist: break in C sqlite3_step AND Rust callback `half` called from C
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break sqlite3_step
break functions.rs:900
break rusqlite::functions::test::half
breakpoints
continue
bt
locals
threads
tasks
next
next
next
next
next
continue
bt
locals
print ctx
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
delete 1
delete 2
delete 3
continue
EOF
run_ferros_batch 90 "$LOG_DIR/08_rusqlite_ferros.log" "$BATCH_F" "$TEST_BIN" -- test_function_half --nocapture --test-threads=1
rm -f "$BATCH_F"

# 3. LLDB comparison
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<'EOF'
b sqlite3_step
b functions.rs:900
br list
run test_function_half --nocapture --test-threads=1
bt 12
frame variable
n
n
n
n
n
c
bt 15
frame variable
br delete
c
quit
EOF
run_lldb_batch 60 "$LOG_DIR/08_rusqlite_lldb.log" "$BATCH_L" "$TEST_BIN"
rm -f "$BATCH_L"

echo "Done 08_rusqlite"
