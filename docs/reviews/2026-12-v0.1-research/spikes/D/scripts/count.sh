cd /home/admin/w/gnu
FERROS_RECORD_TRACE=x true
sed -n 1,3p /dev/null
strace -c -f -o /tmp/sc ../ferros launch --no-tui -c 'break main.rs:42' -c continue -c locals -c 'bt --user' -c next -c finish -c continue ./demo -- values >/dev/null 2>&1; head -14 /tmp/sc
strace -f -y -o /tmp/st ../ferros launch --no-tui -c 'break demo::middle' -c continue -c next -c next -c continue ./demo >/dev/null 2>&1; echo "opens of the demo file: $(grep openat /tmp/st | grep -c '/w/gnu/demo"')"
