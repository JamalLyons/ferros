#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

BAT_BIN="$CORPUS_DIR/bat/target/debug/bat"
SAMPLE="$CORPUS_DIR/bat/Cargo.toml"

echo "--- Running bat (dev, with oniguruma C dep) ---"
"$BAT_BIN" --paging=never --color=never --style=numbers "$SAMPLE" > "$LOG_DIR/02_bat_truth.log" 2>&1 || true

# 1. Time to first stop + peak RSS
BATCH_TFS=$(mktemp)
cat > "$BATCH_TFS" <<'EOF'
break controller.rs:41
continue
bt
quit
EOF
run_ferros_batch 60 "$LOG_DIR/02_bat_ferros_tfs.log" "$BATCH_TFS" "$BAT_BIN" -- --paging=never --color=never --style=numbers "$SAMPLE"
rm -f "$BATCH_TFS"

# 2. Full checklist (including C function onig_search / onig_new in oniguruma!)
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break controller.rs:46
break bat::controller::Controller::new
break bat::controller::Controller::run_with_error_handler
break onig_new
breakpoints
continue
bt
locals
continue
bt
locals
print self
print inputs
threads
tasks
next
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
bt
locals
continue
EOF
run_ferros_batch 90 "$LOG_DIR/02_bat_ferros.log" "$BATCH_F" "$BAT_BIN" -- --paging=never --color=never --style=numbers "$SAMPLE"
rm -f "$BATCH_F"

# 3. LLDB comparison
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<'EOF'
b controller.rs:46
b bat::controller::Controller::new
b bat::controller::Controller::run_with_error_handler
b onig_new
br list
run --paging=never --color=never --style=numbers $HOME/ferros-v01-research/corpus/bat/Cargo.toml
bt 8
frame variable
c
bt 8
frame variable
thread list
n
n
n
n
n
n
s
s
s
s
s
finish
finish
finish
finish
finish
bt 8
c
bt 8
c
quit
EOF
run_lldb_batch 60 "$LOG_DIR/02_bat_lldb.log" "$BATCH_L" "$BAT_BIN"
rm -f "$BATCH_L"

echo "Done 02_bat"
