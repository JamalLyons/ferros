#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

BIN="$CORPUS_DIR/rayon/target/debug/rayon-demo"

echo "--- Running rayon-demo quicksort (multi-threaded work-stealing) ---"
"$BIN" quicksort bench --size 50000 > "$LOG_DIR/07_rayon_truth.log" 2>&1 || true

# 1. Time to first stop + peak RSS
BATCH_TFS=$(mktemp)
cat > "$BATCH_TFS" <<'EOF'
break quicksort/mod.rs:78
continue
bt
quit
EOF
run_ferros_batch 60 "$LOG_DIR/07_rayon_ferros_tfs.log" "$BATCH_TFS" "$BIN" -- quicksort bench --size 50000
rm -f "$BATCH_TFS"

# 2. Full checklist
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break quicksort/mod.rs:78
break rayon_demo::quicksort::quick_sort
break rayon_demo::quicksort::Parallel::join
breakpoints
continue
bt
locals
print v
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
delete 1
delete 2
delete 3
continue
EOF
run_ferros_batch 90 "$LOG_DIR/07_rayon_ferros.log" "$BATCH_F" "$BIN" -- quicksort bench --size 50000
rm -f "$BATCH_F"

# 3. LLDB comparison
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<'EOF'
b quicksort/mod.rs:78
b rayon_demo::quicksort::quick_sort
br list
run quicksort bench --size 50000
bt 8
frame variable
thread list
n
n
n
n
n
br delete
c
quit
EOF
run_lldb_batch 60 "$LOG_DIR/07_rayon_lldb.log" "$BATCH_L" "$BIN"
rm -f "$BATCH_L"

echo "Done 07_rayon"
