cd /home/admin/w/gnu
./demo loop > /tmp/loop.out & p=$!; sleep 0.3
echo "== attach, continue with an armed breakpoint whose condition is never true, then kill -9 ferros"
../ferros attach --no-tui -c 'break main.rs:20 if value == 999999' -c continue $p > /tmp/k.out 2>&1 & sleep 1.2; pkill -9 -x ferros; sleep 0.5
wait $p; echo "target exit status $? (133 = SIGTRAP)"; cat /tmp/k.out | cut -c1-120
echo "== launched target after ferros -9"; ../ferros launch --no-tui -c continue ./demo -- loop > /tmp/k.out 2>&1 & sleep 1; pkill -9 -x ferros; sleep 0.4; pgrep -l demo || echo "no demo left"
echo "== image loads per stop"; for v in gnu musl; do cd ../$v; RUST_LOG=off strace -f -e trace=openat -o /tmp/st.$v ../ferros launch --no-tui -c 'break demo::middle' -c continue -c next -c next -c next -c continue ./demo > /dev/null 2>&1; echo "$v opens of the demo file by ferros: $(grep -c "w/$v/demo\"" /tmp/st.$v)"; done
