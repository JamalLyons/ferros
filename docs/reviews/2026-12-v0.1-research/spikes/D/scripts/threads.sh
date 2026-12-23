cd /home/admin/w/gnu; ok=0
for i in $(seq 1 20); do
timeout -k 1 10 ../ferros launch --no-tui -c 'break main.rs:49' -c continue -c next -c step -c next -c 'break main.rs:65' -c 'delete 1' -c continue -c 'print sum' -c continue ./demo -- threads > /tmp/t.$i 2>&1; r=$?; grep -q "sum: u64 = 100" /tmp/t.$i && grep -q "exited with status 0" /tmp/t.$i && ok=$((ok+1)) || echo "run $i exit $r"
done; echo "ok $ok/20"; cut -c1-150 /tmp/t.1
