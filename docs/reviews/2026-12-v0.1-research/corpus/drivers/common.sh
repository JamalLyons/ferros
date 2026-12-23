#!/usr/bin/env bash
set -euo pipefail

export FERROS="/opt/homebrew/bin/ferros"
export LLDB="/opt/homebrew/bin/rust-lldb"
export LOG_DIR="$HOME/ferros-v01-research/corpus/logs"
export CORPUS_DIR="$HOME/ferros-v01-research/corpus"
mkdir -p "$LOG_DIR"

# Run a command with a wall-clock timeout (seconds) using perl alarm
run_timeout() {
    local secs="$1"
    shift
    perl -e '
        my $t = shift @ARGV;
        my $pid = fork();
        die "fork failed: $!" unless defined $pid;
        if ($pid == 0) {
            setpgrp(0, 0);
            exec @ARGV or die "exec failed: $!";
        }
        $SIG{ALRM} = sub {
            kill -9, $pid;
            print STDERR "\n[TIMEOUT after ${t}s]\n";
            exit 124;
        };
        alarm $t;
        waitpid($pid, 0);
        alarm 0;
        my $st = $?;
        if ($st & 127) { exit 128 + ($st & 127); }
        exit($st >> 8);
    ' "$secs" "$@"
}

# Run ferros with batch file and /usr/bin/time -l, saving stdout+stderr to log
run_ferros_batch() {
    local timeout_s="$1"
    local log_file="$2"
    local batch_file="$3"
    shift 3
    echo "=== FERROS COMMAND: $FERROS launch --no-tui --capture-output --batch $batch_file $* ===" > "$log_file"
    set +e
    run_timeout "$timeout_s" /usr/bin/time -l "$FERROS" launch --no-tui --capture-output --batch "$batch_file" "$@" </dev/null >> "$log_file" 2>&1
    local rc=$?
    set -e
    echo "=== EXIT CODE: $rc ===" >> "$log_file"
    return 0
}

# Run rust-lldb with command file and /usr/bin/time -l
run_lldb_batch() {
    local timeout_s="$1"
    local log_file="$2"
    local cmd_file="$3"
    shift 3
    echo "=== LLDB COMMAND: $LLDB -b -s $cmd_file -- $* ===" > "$log_file"
    set +e
    run_timeout "$timeout_s" /usr/bin/time -l "$LLDB" -b -s "$cmd_file" -- "$@" </dev/null >> "$log_file" 2>&1
    local rc=$?
    set -e
    echo "=== EXIT CODE: $rc ===" >> "$log_file"
    return 0
}
