#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

RG_DEV="$CORPUS_DIR/ripgrep/target/debug/rg"
RG_REL="$CORPUS_DIR/ripgrep/target/release/rg"
SAMPLE="$CORPUS_DIR/ripgrep/crates/core/main.rs"

for mode in dev release; do
    if [ "$mode" = "dev" ]; then
        BIN="$RG_DEV"
    else
        BIN="$RG_REL"
    fi

    echo "--- Running ripgrep ($mode) ---"
    "$BIN" -j1 --line-number "fn search" "$SAMPLE" > "$LOG_DIR/01_ripgrep_${mode}_truth.log" 2>&1 || true

    # 1. Time to first stop + peak RSS
    BATCH_TFS=$(mktemp)
    cat > "$BATCH_TFS" <<'EOF'
break main.rs:107
continue
bt
quit
EOF
    run_ferros_batch 60 "$LOG_DIR/01_ripgrep_${mode}_ferros_tfs.log" "$BATCH_TFS" "$BIN" -- -j1 --line-number "fn search" "$SAMPLE"
    rm -f "$BATCH_TFS"

    # 2. Full checklist
    BATCH_F=$(mktemp)
    cat > "$BATCH_F" <<'EOF'
catch panic
break main.rs:108
break rg::run
break SearchWorkerBuilder::new
break SearchWorkerBuilder::build
break rg::search::Config::default
breakpoints
continue
bt
locals
continue
bt
locals
print args
print mode
threads
tasks
next
next
next
next
next
next
next
bt
locals
print haystacks
step
step
step
step
step
bt
finish
finish
finish
finish
finish
bt
continue
bt
continue
bt
continue
bt
locals
print self
continue
EOF
    run_ferros_batch 90 "$LOG_DIR/01_ripgrep_${mode}_ferros.log" "$BATCH_F" "$BIN" -- -j1 --line-number "fn search" "$SAMPLE"
    rm -f "$BATCH_F"

    # 3. LLDB comparison
    BATCH_L=$(mktemp)
    cat > "$BATCH_L" <<'EOF'
b main.rs:108
b rg::run
b SearchWorkerBuilder::new
b SearchWorkerBuilder::build
b rg::search::Config::default
br list
run -j1 --line-number "fn search" $HOME/ferros-v01-research/corpus/ripgrep/crates/core/main.rs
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
n
bt 8
frame variable
s
s
s
s
s
bt 8
finish
finish
finish
finish
finish
bt 8
c
bt 8
c
bt 8
c
bt 8
c
quit
EOF
    run_lldb_batch 60 "$LOG_DIR/01_ripgrep_${mode}_lldb.log" "$BATCH_L" "$BIN"
    rm -f "$BATCH_L"
done

echo "Done 01_ripgrep"
