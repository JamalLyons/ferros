#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

RUFF_BIN="$CORPUS_DIR/ruff/target/debug/ruff"
TMPDIR_R=$(mktemp -d)
trap 'rm -rf "$TMPDIR_R"' EXIT

cat > "$TMPDIR_R/test.py" <<'EOF'
import os
import sys

def greet(name):
    x = 1
    return f"hello {name}"
EOF

echo "--- Running ruff check (VERY LARGE binary, dev opt+debuginfo) ---"
"$RUFF_BIN" check --no-cache "$TMPDIR_R/test.py" > "$LOG_DIR/06_ruff_truth.log" 2>&1 || true

# 1. Time to first stop + peak RSS
BATCH_TFS=$(mktemp)
cat > "$BATCH_TFS" <<'EOF'
break check.rs:43
continue
bt
quit
EOF
run_ferros_batch 120 "$LOG_DIR/06_ruff_ferros_tfs.log" "$BATCH_TFS" "$RUFF_BIN" -- check --no-cache "$TMPDIR_R/test.py"
rm -f "$BATCH_TFS"

# 2. Full checklist
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break check.rs:43
break ruff::commands::check::check
breakpoints
continue
bt
locals
print files
print cache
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
locals
continue
EOF
run_ferros_batch 120 "$LOG_DIR/06_ruff_ferros.log" "$BATCH_F" "$RUFF_BIN" -- check --no-cache "$TMPDIR_R/test.py"
rm -f "$BATCH_F"

# 3. LLDB comparison
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<EOF
b check.rs:43
b ruff::commands::check::check
br list
run check --no-cache $TMPDIR_R/test.py
bt 8
frame variable
thread list
n
n
n
n
n
c
quit
EOF
run_lldb_batch 120 "$LOG_DIR/06_ruff_lldb.log" "$BATCH_L" "$RUFF_BIN"
rm -f "$BATCH_L"

echo "Done 06_ruff"
