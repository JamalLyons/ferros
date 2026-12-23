#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

PY3="/opt/homebrew/bin/python3"
DYLIB="$CORPUS_DIR/pyo3/examples/word-count/target/debug/libword_count.dylib"
TMPDIR_PY=$(mktemp -d)
trap 'rm -rf "$TMPDIR_PY"' EXIT
cp "$DYLIB" "$TMPDIR_PY/word_count.so"

echo "--- Running PyO3 word-count cdylib loaded by Homebrew Python 3 ---"
PYTHONPATH="$TMPDIR_PY" "$PY3" -c 'import word_count; print("RESULT:", word_count.search_sequential("hello world hello ferros hello", "hello"))' > "$LOG_DIR/09_pyo3_truth.log" 2>&1 || true

# 1. Ferros launch Homebrew python3 with pending breakpoint in Rust cdylib
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break count_line
break lib.rs:26
breakpoints
continue
bt
locals
print line
print needle
print total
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
echo "=== FERROS PYO3 ===" > "$LOG_DIR/09_pyo3_ferros.log"
set +e
run_timeout 60 /usr/bin/time -l "$FERROS" launch --no-tui --capture-output --env "PYTHONPATH=$TMPDIR_PY" --batch "$BATCH_F" "$PY3" -- -c 'import word_count; print("RESULT:", word_count.search_sequential("hello world hello ferros hello", "hello"))' </dev/null >> "$LOG_DIR/09_pyo3_ferros.log" 2>&1
echo "=== EXIT CODE: $? ===" >> "$LOG_DIR/09_pyo3_ferros.log"
set -e
rm -f "$BATCH_F"

# 2. LLDB comparison
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<'EOF'
b count_line
b lib.rs:26
br list
run -c 'import word_count; print("RESULT:", word_count.search_sequential("hello world hello ferros hello", "hello"))'
bt 12
frame variable
n
n
n
n
n
c
quit
EOF
echo "=== LLDB PYO3 ===" > "$LOG_DIR/09_pyo3_lldb.log"
set +e
PYTHONPATH="$TMPDIR_PY" run_timeout 60 /usr/bin/time -l "$LLDB" -b -s "$BATCH_L" -- "$PY3" </dev/null >> "$LOG_DIR/09_pyo3_lldb.log" 2>&1
echo "=== EXIT CODE: $? ===" >> "$LOG_DIR/09_pyo3_lldb.log"
set -e
rm -f "$BATCH_L"

echo "Done 09_pyo3"
