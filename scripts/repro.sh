# repro.sh LABEL CARNAGE_ROOT : minimal repros of the findings for the author
. "$(dirname "${BASH_SOURCE[0]}")/env.sh"; set -u; [ $# = 2 ] && [ -x "$2/bin/carnage" ] || { echo "usage: repro.sh LABEL ROOT"; exit 2; }; C="$2/bin/carnage"; B="$EV/ws/repro-$1"; [ ! -e "$B" ] || { echo "$B exists"; exit 2; }; mkdir -p "$B"
j() { python3 -I $H/show.py | grep -v STDERR | cut -c1-${1:-230} | head -2; }
up() { nohup $C daemon -w . > $B/$1.log 2>&1 & for i in $(seq 200); do $C status -w . --json 2>/dev/null | grep -q '"pid"' && break; sleep .1; done; }
mk() { mkdir -p $B/$1; cd $B/$1; mkdir -p a/src b/src; printf '[workspace]\nresolver = "2"\nmembers = ["a", "b"]\n' > Cargo.toml
 for p in a b; do printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' $p > $p/Cargo.toml; done; printf '[dependencies]\na = { path = "../a" }\n' >> b/Cargo.toml
 printf 'pub fn add(x: i64, y: i64) -> i64 {\n    x + y\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {\n        assert_eq!(super::add(1, 2), 3);\n    }\n}\n' > a/src/lib.rs; echo 'pub fn two() -> i64 { a::add(1, 1) }' > b/src/lib.rs; }
echo "### $1 $($C --version 2>/dev/null)"
usetc $EVAL_STABLE
echo "[A] control, no build script"; mk A0; up A0; sed -i '' 's/x + y/y + x/' a/src/lib.rs; $C check --json -w . 2>/dev/null | j; $C stop -w . >/dev/null
echo "[A] b has build.rs = fn main() {}, edit a"; mk A1; echo 'fn main() {}' > b/build.rs; up A1; sed -i '' 's/x + y/y + x/' a/src/lib.rs; $C check --json -w . 2>/dev/null | j; $C stop -w . >/dev/null
echo "[A] same, build.rs prints rerun-if-changed=build.rs"; mk A2; echo 'fn main() { println!("cargo::rerun-if-changed=build.rs"); }' > b/build.rs; up A2; sed -i '' 's/x + y/y + x/' a/src/lib.rs; $C check --json -w . 2>/dev/null | j; $C stop -w . >/dev/null
usetc $EVAL_NIGHTLY; export PATH=$EV/root/drv/bin:$PATH CARNAGE_HOT_RUNNER_WAIT_SECS=120
echo "[B] failing hot-patched test, cranelift component installed"; mk B; up B; $C test --json -w . 2>/dev/null | j 60; sed -i '' 's/x + y/x + y + 0/' a/src/lib.rs; $C test --json -w . 2>/dev/null | j 60; sed -i '' 's/x + y + 0/x - y/' a/src/lib.rs; $C test --json -w . 2>&1 | tail -1 | cut -c1-200; $C status -w . 2>&1 | head -1|cut -c1-120; grep fatal $B/B.log
$C stop -w . >/dev/null 2>&1
echo "[C] method, impl in the type's module / in another module"; mk C; printf 'mod other;\npub struct T(pub i64);\nimpl T {\n    pub fn here(&self) -> i64 {\n        self.0\n    }\n}\n' > a/src/lib.rs; printf 'impl crate::T {\n    pub fn there(&self) -> i64 {\n        self.0\n    }\n}\n' > a/src/other.rs; echo 'pub fn two() {}' > b/src/lib.rs; printf 'use crate::T;\nimpl T {\n    pub fn there(&self) -> i64 {\n        self.0\n    }\n}\n' > a/src/other.rs; up C; for f in lib other; do sed -i '' 's/self\.0$/self.0 + 0/' a/src/$f.rs; $C check --json -w . 2>/dev/null | j 260; done; $C stop -w . >/dev/null
