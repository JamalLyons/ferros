#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

JUST_BIN="$CORPUS_DIR/just/target/debug/just"
TMPDIR_J=$(mktemp -d)
trap 'rm -rf "$TMPDIR_J"' EXIT

cat > "$TMPDIR_J/justfile" <<EOF
default:
    @echo "CHILD_ONE_OK"
    @$JUST_BIN --justfile $TMPDIR_J/justfile sub
    @echo "CHILD_TWO_OK"

sub:
    @echo "RECURSIVE_JUST_CHILD_OK"
EOF

echo "--- Running just (spawns shell + recursive just child) ---"
"$JUST_BIN" --justfile "$TMPDIR_J/justfile" > "$LOG_DIR/13_just_truth.log" 2>&1 || true

# 1. Time to first stop + peak RSS
BATCH_TFS=$(mktemp)
cat > "$BATCH_TFS" <<'EOF'
break recipe.rs:461
continue
bt
quit
EOF
run_ferros_batch 60 "$LOG_DIR/13_just_ferros_tfs.log" "$BATCH_TFS" "$JUST_BIN" -- --justfile "$TMPDIR_J/justfile"
rm -f "$BATCH_TFS"

# 2. Full checklist + child spawn check
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break just::run
break Subcommand::execute
break Subcommand::default
break recipe.rs:461
breakpoints
continue
bt
locals
continue
bt
locals
print self
continue
bt
locals
print command
print env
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
bt
continue
bt
continue
EOF
run_ferros_batch 90 "$LOG_DIR/13_just_ferros.log" "$BATCH_F" "$JUST_BIN" -- --justfile "$TMPDIR_J/justfile"
rm -f "$BATCH_F"

# 3. LLDB comparison
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<EOF
b just::run
b Subcommand::execute
b recipe.rs:461
br list
run --justfile $TMPDIR_J/justfile
bt 8
frame variable
c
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
c
bt 8
c
bt 8
c
quit
EOF
run_lldb_batch 60 "$LOG_DIR/13_just_lldb.log" "$BATCH_L" "$JUST_BIN"
rm -f "$BATCH_L"

echo "Done 13_just"
