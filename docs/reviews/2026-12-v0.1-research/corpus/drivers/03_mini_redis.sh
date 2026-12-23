#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

SRV="$CORPUS_DIR/mini-redis/target/debug/mini-redis-server"
CLI="$CORPUS_DIR/mini-redis/target/debug/mini-redis-cli"

echo "--- Running mini-redis (Tokio 1.x server + client load + attach) ---"

# Helper: start background client that sends SET + GET once port is open
start_client_load() {
    local port="$1"
    (
        for i in $(seq 1 40); do
            if "$CLI" --port "$port" set foo bar >/dev/null 2>&1; then
                "$CLI" --port "$port" set alpha beta >/dev/null 2>&1 || true
                "$CLI" --port "$port" get foo >/dev/null 2>&1 || true
                exit 0
            fi
            sleep 0.25
        done
    ) &
    echo $!
}

# 1. Ferros launch + break in async fn Set::apply + tasks + threads + stepping
PORT=16379
(
    for i in $(seq 1 40); do
        if "$CLI" --port "$PORT" set foo bar >/dev/null 2>&1; then
            "$CLI" --port "$PORT" set alpha beta >/dev/null 2>&1 || true
            "$CLI" --port "$PORT" get foo >/dev/null 2>&1 || true
            exit 0
        fi
        sleep 0.25
    done
) >/dev/null 2>&1 &
CPID=$!
BATCH_F=$(mktemp)
cat > "$BATCH_F" <<'EOF'
catch panic
break set.rs:130
break mini_redis::cmd::set::Set::parse_frames
break mini_redis::db::Db::set
breakpoints
continue
bt
locals
print parse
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
continue
bt
locals
print self
print db
threads
tasks
continue
bt
locals
print self
print key
print value
quit
EOF
run_ferros_batch 60 "$LOG_DIR/03_mini_redis_ferros.log" "$BATCH_F" "$SRV" -- --port "$PORT"
rm -f "$BATCH_F"
kill "$CPID" 2>/dev/null || true
wait "$CPID" 2>/dev/null || true

# 2. Ferros ATTACH to running mini-redis-server
PORT2=16380
"$SRV" --port "$PORT2" >/dev/null 2>&1 &
SPID=$!
sleep 0.5
"$CLI" --port "$PORT2" set pre_key pre_val >/dev/null 2>&1 || true

# Spawn delayed client for after attach+continue
(
    sleep 2.0
    "$CLI" --port "$PORT2" set attach_key attach_val >/dev/null 2>&1 || true
) &
CPID2=$!

BATCH_A=$(mktemp)
cat > "$BATCH_A" <<'EOF'
bt
threads
tasks
break set.rs:130
continue
bt
locals
print self
print db
tasks
detach
EOF
echo "=== FERROS ATTACH PID=$SPID ===" > "$LOG_DIR/03_mini_redis_attach_ferros.log"
set +e
run_timeout 45 /usr/bin/time -l "$FERROS" attach --no-tui --batch "$BATCH_A" "$SPID" </dev/null >> "$LOG_DIR/03_mini_redis_attach_ferros.log" 2>&1
RC_A=$?
set -e
echo "=== EXIT CODE: $RC_A ===" >> "$LOG_DIR/03_mini_redis_attach_ferros.log"
rm -f "$BATCH_A"
# Verify server is still alive after detach
POST_GET=$("$CLI" --port "$PORT2" get pre_key 2>&1 || true)
echo "=== POST-DETACH GET pre_key: $POST_GET ===" >> "$LOG_DIR/03_mini_redis_attach_ferros.log"
kill "$SPID" "$CPID2" 2>/dev/null || true
wait "$SPID" "$CPID2" 2>/dev/null || true

# 3. LLDB comparison (launch)
PORT3=16381
(
    for i in $(seq 1 40); do
        if "$CLI" --port "$PORT3" set foo bar >/dev/null 2>&1; then
            "$CLI" --port "$PORT3" set alpha beta >/dev/null 2>&1 || true
            "$CLI" --port "$PORT3" get foo >/dev/null 2>&1 || true
            exit 0
        fi
        sleep 0.25
    done
) >/dev/null 2>&1 &
CPID3=$!
BATCH_L=$(mktemp)
cat > "$BATCH_L" <<EOF
b set.rs:130
b mini_redis::cmd::set::Set::parse_frames
b mini_redis::db::Db::set
br list
run --port $PORT3
bt 10
frame variable
thread list
c
bt 10
frame variable
c
bt 10
frame variable
kill
quit
EOF
run_lldb_batch 60 "$LOG_DIR/03_mini_redis_lldb.log" "$BATCH_L" "$SRV"
rm -f "$BATCH_L"
kill "$CPID3" 2>/dev/null || true
wait "$CPID3" 2>/dev/null || true

echo "Done 03_mini_redis"
