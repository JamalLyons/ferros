cd /home/admin/w/gnu
timeout -k 1 12 ../ferros launch --no-tui --log-level trace --log-file /tmp/hang.log -c 'break main.rs:49' -c continue -c next -c step ./demo -- threads > /tmp/hang.out 2>&1 &
sleep 6
p=$(pgrep -x ferros | head -1); d=$(pgrep -x demo | head -1); echo "ferros $p demo $d"
for t in /proc/$d/task/*; do echo "$(basename $t) $(cut -d' ' -f3 $t/stat) $(cat $t/comm) $(cat $t/wchan) sys=$(cut -d' ' -f1 $t/syscall 2>/dev/null)"; done
for t in /proc/$p/task/*; do echo "F $(basename $t) $(cut -d' ' -f3,14,15 $t/stat) $(cat $t/comm)"; done
wait; tail -5 /tmp/hang.out; wc -l /tmp/hang.log; tail -12 /tmp/hang.log | cut -c1-260
