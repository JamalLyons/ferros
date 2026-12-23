#!/bin/sh
# usage (from the worktree root that holds crates/ferros-macos/examples/spike_call.rs): build.sh
B=$(cd "$(dirname "$0")" && pwd)
sh scripts/permits.sh cargo build -p ferros-macos --example spike_call 2>&1 | grep -E "^error" -A9 && exit 1
cp target/debug/examples/spike_call "$B/bin/" && codesign -f -s - --entitlements crates/ferros-macos/ferros.entitlements "$B/bin/spike_call" 2>/dev/null
