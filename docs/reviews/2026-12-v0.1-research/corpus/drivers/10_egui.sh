#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

BIN="$CORPUS_DIR/egui/target/debug/hello_world_simple"

echo "--- Running egui/eframe hello_world_simple (GUI app, rustc 1.95.0) ---"

# 1. Time to first stop + peak RSS
BATCH_TFS=$(mktemp)
cat > "$BATCH_TFS" <<'EOF'
break main.rs:15
continue
bt
quit
EOF
run_ferros_batch 60 "$LOG_DIR/10_egui_ferros_tfs.log" "$BATCH_TFS" "$BIN"
rm -f "$BATCH_TFS"

# 2. Full checklist (break in main AND in eframe UI update callback closure!)
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break main.rs:15
break main.rs:20
break hello_world_simple::main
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
print name
print age
print options
threads
tasks
continue
bt
locals
print name
print age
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
quit
EOF
run_ferros_batch 60 "$LOG_DIR/10_egui_ferros.log" "$BATCH_F" "$BIN"
rm -f "$BATCH_F"

# 3. LLDB comparison
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<'EOF'
b main.rs:15
b main.rs:20
br list
run
bt 8
frame variable
n
n
n
n
n
frame variable
c
bt 10
frame variable
kill
quit
EOF
run_lldb_batch 60 "$LOG_DIR/10_egui_lldb.log" "$BATCH_L" "$BIN"
rm -f "$BATCH_L"

echo "Done 10_egui"
