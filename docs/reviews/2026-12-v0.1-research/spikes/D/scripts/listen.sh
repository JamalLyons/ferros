cd /tmp; rm -f rf; mkfifo rf
for i in 1 2 3 4 5 6 7 8 9 10; do timeout 90 nc -N -l 9000 < rf | /home/admin/w/ferros-server > rf 2>/tmp/server.err; done
