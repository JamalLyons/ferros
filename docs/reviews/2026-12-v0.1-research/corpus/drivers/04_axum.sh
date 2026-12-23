#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

BIN="$CORPUS_DIR/axum/target/debug/example-key-value-store"

echo "--- Running axum example-key-value-store ---"

start_http_client() {
    (
        for i in $(seq 1 40); do
            if curl -s --max-time 5 -X POST -d 'hello_ferros' http://127.0.0.1:3000/mykey >/dev/null 2>&1; then
                curl -s --max-time 5 http://127.0.0.1:3000/mykey >/dev/null 2>&1 || true
                curl -s --max-time 5 http://127.0.0.1:3000/keys >/dev/null 2>&1 || true
                exit 0
            fi
            sleep 0.3
        done
    ) &
    echo $!
}

# 1. Ferros
(
    for i in $(seq 1 40); do
        if curl -s --max-time 5 -X POST -d 'hello_ferros' http://127.0.0.1:3000/mykey >/dev/null 2>&1; then
            curl -s --max-time 5 http://127.0.0.1:3000/mykey >/dev/null 2>&1 || true
            curl -s --max-time 5 http://127.0.0.1:3000/keys >/dev/null 2>&1 || true
            exit 0
        fi
        sleep 0.3
    done
) >/dev/null 2>&1 &
CPID=$!
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break main.rs:105
break main.rs:94
break example_key_value_store::kv_set
break example_key_value_store::list_keys
breakpoints
continue
bt
locals
print key
print state
print bytes
threads
tasks
next
next
step
finish
continue
bt
locals
print key
print state
print db
next
next
next
next
next
bt
locals
quit
EOF
run_ferros_batch 60 "$LOG_DIR/04_axum_ferros.log" "$BATCH_F" "$BIN"
rm -f "$BATCH_F"
kill "$CPID" 2>/dev/null || true
wait "$CPID" 2>/dev/null || true

# 2. LLDB comparison
(
    for i in $(seq 1 40); do
        if curl -s --max-time 5 -X POST -d 'hello_ferros' http://127.0.0.1:3000/mykey >/dev/null 2>&1; then
            curl -s --max-time 5 http://127.0.0.1:3000/mykey >/dev/null 2>&1 || true
            curl -s --max-time 5 http://127.0.0.1:3000/keys >/dev/null 2>&1 || true
            exit 0
        fi
        sleep 0.3
    done
) >/dev/null 2>&1 &
CPID2=$!
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<'EOF'
b main.rs:105
b main.rs:94
b example_key_value_store::kv_set
b example_key_value_store::list_keys
br list
run
bt 10
frame variable
thread list
c
bt 10
frame variable
n
n
n
n
n
kill
quit
EOF
run_lldb_batch 60 "$LOG_DIR/04_axum_lldb.log" "$BATCH_L" "$BIN"
rm -f "$BATCH_L"
kill "$CPID2" 2>/dev/null || true
wait "$CPID2" 2>/dev/null || true

echo "Done 04_axum"
