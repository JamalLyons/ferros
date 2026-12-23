cd /home/admin/w/gnu
./demo loop > /tmp/loop.out & p=$!; sleep 0.5
echo "== attach (target allows any tracer)"; timeout -k 1 20 ../ferros attach --no-tui -c 'bt --user' -c 'break main.rs:20' -c continue -c locals -c 'delete 1' -c detach $p 2>&1 | cut -c1-130; echo "[exit $?]"
sleep 0.3; echo "after detach: $(cut -d' ' -f3 /proc/$p/stat) tracer $(grep TracerPid /proc/$p/status)"
echo "== attach, quit with a breakpoint set"; timeout -k 1 20 ../ferros attach --no-tui -c 'break main.rs:20' -c continue $p 2>&1 | cut -c1-130
sleep 0.3; echo "after quit: $(cut -d' ' -f3 /proc/$p/stat) $(grep TracerPid /proc/$p/status)"
echo "== ferros killed -9 while the target runs with a trap"; ../ferros attach --no-tui -c 'break main.rs:20' -c 'break main.rs:9999' -c 'disable 1' -c continue $p > /tmp/k.out 2>&1 & sleep 1.5; pkill -9 -x ferros; sleep 0.3; echo "target: $(cut -d' ' -f3 /proc/$p/stat 2>/dev/null || echo gone)"
kill -9 $p 2>/dev/null
sleep 100 & q=$!; echo "== attach to a process that did not opt in (yama 1)"; timeout -k 1 10 ../ferros attach --no-tui -c bt $q 2>&1 | cut -c1-240; kill $q
echo "== leftovers"; pgrep -l 'demo|ferros'
