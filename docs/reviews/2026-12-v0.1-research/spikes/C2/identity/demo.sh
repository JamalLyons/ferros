#!/bin/bash
export PATH=/opt/homebrew/opt/rustup/bin:$PATH; cd ~/ferros-v01-research/spikes/C2/identity/app
B=target/debug/app; F=/tmp/app.facts.json; ck(){ echo "$1 -> $(python3 ../stamp.py check $B $F)"; }; bd(){ cargo +${1:-1.100.0} build -q 2>/dev/null; }
rm -rf target; bd; echo '{}' > $F; python3 ../stamp.py make $B $F src/main.rs; cp src/main.rs /tmp/orig.rs
ck "1 untouched"
sleep 1.1; (echo '// a new first line'; cat /tmp/orig.rs) > src/main.rs; ck "2 edited, not rebuilt"
bd; ck "3 edited and rebuilt, old facts"
sleep 1.1; cp /tmp/orig.rs src/main.rs; ck "4 source restored, binary still the edited build"
bd; ck "5 rebuilt from restored source"
CARGO_PROFILE_DEV_OPT_LEVEL=1 bd; ck "6 other profile"
bd 1.99; ck "7 other compiler"
bd; cargo +1.100.0 rustc -q -- --emit=mir,llvm-ir; ck "8 same source, extra --emit"
cp /tmp/orig.rs src/main.rs
