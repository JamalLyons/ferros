#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

echo "--- Running heapless via ferros test (no_std, const-generic heavy, including panicking test) ---"

# 1. Normal test via `ferros test`
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break string/mod.rs:1211
break heapless::string::tests::from_panic
breakpoints
continue
bt
locals
threads
tasks
next
next
bt
continue
bt
locals
continue
EOF
echo "=== FERROS TEST PANIC (heapless from_panic) ===" > "$LOG_DIR/11_heapless_panic_ferros.log"
set +e
run_timeout 60 /usr/bin/time -l "$FERROS" test --lib --manifest-path "$CORPUS_DIR/heapless/Cargo.toml" --no-tui --capture-output --batch "$BATCH_F" from_panic -- --test-threads=1 </dev/null >> "$LOG_DIR/11_heapless_panic_ferros.log" 2>&1
echo "=== EXIT CODE: $? ===" >> "$LOG_DIR/11_heapless_panic_ferros.log"
set -e
rm -f "$BATCH_F"

# 2. Normal non-panicking test with generics + stepping
BATCH_F2=$(mktemp)
cat > "$BATCH_F2" <<'EOF'
catch panic
break heapless::vec::tests::push_and_pop
breakpoints
continue
bt
locals
next
next
next
next
next
locals
print v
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
locals
continue
EOF
echo "=== FERROS TEST NORMAL (heapless vec::tests::push_and_pop) ===" > "$LOG_DIR/11_heapless_normal_ferros.log"
set +e
run_timeout 60 /usr/bin/time -l "$FERROS" test --lib --manifest-path "$CORPUS_DIR/heapless/Cargo.toml" --no-tui --capture-output --batch "$BATCH_F2" vec::tests::push_and_pop -- --test-threads=1 </dev/null >> "$LOG_DIR/11_heapless_normal_ferros.log" 2>&1
echo "=== EXIT CODE: $? ===" >> "$LOG_DIR/11_heapless_normal_ferros.log"
set -e
rm -f "$BATCH_F2"

# 3. LLDB comparison on heapless test binary
TEST_BIN=$(cd "$CORPUS_DIR/heapless" && cargo test --lib --no-run --message-format=json 2>/dev/null | python3 -c 'import sys,json; [print(o["executable"]) for line in sys.stdin if (o:=json.loads(line)).get("executable") and o.get("target",{}).get("kind")==["lib"]]' | tail -1)
echo "heapless test binary: $TEST_BIN"
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<'EOF'
b heapless::vec::tests::push_and_pop
b rust_panic
run vec::tests::push_and_pop --nocapture --test-threads=1
bt 8
frame variable
n
n
n
n
n
c
quit
EOF
run_lldb_batch 60 "$LOG_DIR/11_heapless_lldb.log" "$BATCH_L" "$TEST_BIN"
rm -f "$BATCH_L"

echo "Done 11_heapless"
