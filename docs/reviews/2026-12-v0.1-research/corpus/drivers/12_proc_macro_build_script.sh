#!/usr/bin/env bash
set -euo pipefail
source "$(dirname "$0")/common.sh"

DEMO="$CORPUS_DIR/proc_macro_demo"
mkdir -p "$DEMO/my_macro/src" "$DEMO/app/src"

cat > "$DEMO/Cargo.toml" <<'EOF'
[workspace]
members = ["my_macro", "app"]
resolver = "2"
EOF

cat > "$DEMO/my_macro/Cargo.toml" <<'EOF'
[package]
name = "my_macro"
version = "0.1.0"
edition = "2021"

[lib]
proc-macro = true
EOF

cat > "$DEMO/my_macro/src/lib.rs" <<'EOF'
extern crate proc_macro;
use proc_macro::TokenStream;

fn compute_answer(base: i32) -> i32 {
    let doubled = base * 2;
    let adjusted = doubled + 10;
    adjusted
}

#[proc_macro]
pub fn make_answer(input: TokenStream) -> TokenStream {
    let text = input.to_string();
    let n: i32 = text.trim().parse().unwrap_or(16);
    let ans = compute_answer(n);
    format!("fn answer() -> i32 {{ {ans} }}").parse().unwrap()
}
EOF

cat > "$DEMO/app/Cargo.toml" <<'EOF'
[package]
name = "app"
version = "0.1.0"
edition = "2021"
build = "build.rs"

[dependencies]
my_macro = { path = "../my_macro" }
EOF

cat > "$DEMO/app/build.rs" <<'EOF'
use std::collections::HashMap;

#[derive(Debug)]
struct Config {
    name: String,
    items: Vec<i32>,
}

fn generate_config(label: &str) -> Config {
    let mut items = Vec::new();
    for i in 1..=3 {
        items.push(i * 10);
    }
    Config { name: label.to_string(), items }
}

fn main() {
    let mut map: HashMap<String, Vec<Config>> = HashMap::new();
    let cfg = generate_config("ferros");
    map.entry("primary".to_string()).or_default().push(cfg);
    println!("cargo:rustc-env=BUILD_TAG={}", map["primary"][0].name);
}
EOF

cat > "$DEMO/app/src/main.rs" <<'EOF'
my_macro::make_answer!(16);

fn main() {
    println!("answer={} tag={}", answer(), env!("BUILD_TAG"));
}
EOF

echo "--- Building proc_macro_demo ---"
(cd "$DEMO" && cargo build -j4)

# Locate build script binary and proc-macro dylib
BUILD_SCRIPT=$(find "$DEMO/target/debug/build" -type f -perm +111 \( -name "build-script-build*" -o -name "build_script_build*" \) | head -1)
MACRO_DYLIB=$(find "$DEMO/target/debug" -type f -name "libmy_macro*.dylib" | head -1)
RUSTC_BIN=$(which rustc)
echo "BUILD_SCRIPT=$BUILD_SCRIPT"
echo "MACRO_DYLIB=$MACRO_DYLIB"
echo "RUSTC_BIN=$RUSTC_BIN"

# 1. Debug build script binary directly under Ferros
BATCH_BS=$(mktemp)
cat > "$BATCH_BS" <<'EOF'
catch panic
break build.rs:19
break build_script_build::generate_config
breakpoints
continue
bt
locals
next
next
bt
locals
print map
threads
tasks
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
EOF
run_ferros_batch 60 "$LOG_DIR/12_build_script_ferros.log" "$BATCH_BS" "$BUILD_SCRIPT"
rm -f "$BATCH_BS"

# 2. Build script under LLDB
BATCH_BSL=$(mktemp)
cat > "$BATCH_BSL" <<'EOF'
b build.rs:19
b build_script_build::generate_config
br list
run
bt 8
frame variable
n
n
frame variable
c
quit
EOF
run_lldb_batch 60 "$LOG_DIR/12_build_script_lldb.log" "$BATCH_BSL" "$BUILD_SCRIPT"
rm -f "$BATCH_BSL"

# 3. Debug proc-macro while rustc expands it!
TMP_OUT=$(mktemp -d)
trap 'rm -rf "$TMP_OUT"' EXIT

BATCH_PM=$(mktemp)
cat > "$BATCH_PM" <<'EOF'
break compute_answer
break lib.rs:5
breakpoints
continue
bt
locals
print base
print doubled
next
next
continue
EOF
echo "=== FERROS PROC-MACRO (rustc loading libmy_macro.dylib) ===" > "$LOG_DIR/12_proc_macro_ferros.log"
set +e
run_timeout 60 /usr/bin/time -l "$FERROS" launch --no-tui --capture-output --env "BUILD_TAG=test" --batch "$BATCH_PM" "$RUSTC_BIN" -- --edition 2021 --extern "my_macro=$MACRO_DYLIB" -o "$TMP_OUT/app" "$DEMO/app/src/main.rs" </dev/null >> "$LOG_DIR/12_proc_macro_ferros.log" 2>&1
echo "=== EXIT CODE: $? ===" >> "$LOG_DIR/12_proc_macro_ferros.log"
set -e
rm -f "$BATCH_PM"

# 4. Proc-macro under LLDB
BATCH_PML=$(mktemp)
cat > "$BATCH_PML" <<EOF
b compute_answer
b lib.rs:5
br list
run --edition 2021 --extern my_macro=$MACRO_DYLIB -o $TMP_OUT/app_lldb $DEMO/app/src/main.rs
bt 10
frame variable
n
n
c
quit
EOF
echo "=== LLDB PROC-MACRO ===" > "$LOG_DIR/12_proc_macro_lldb.log"
set +e
BUILD_TAG=test run_timeout 60 /usr/bin/time -l "$LLDB" -b -s "$BATCH_PML" -- "$RUSTC_BIN" </dev/null >> "$LOG_DIR/12_proc_macro_lldb.log" 2>&1
echo "=== EXIT CODE: $? ===" >> "$LOG_DIR/12_proc_macro_lldb.log"
set -e
rm -f "$BATCH_PML"

echo "Done 12_proc_macro_build_script"
