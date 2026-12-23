#!/bin/bash
# end to end on stable 1.100.0: rust-analyzer facts + patched Ferros
F=~/.t3/worktrees/ferros/t3-1953cfb0-6708aeb42a8ce4d2/target/debug/ferros; C=~/ferros-v01-research/spikes/C2
FERROS_FACTS=${1:-/tmp/ra-moved.json} perl -e 'alarm shift; exec @ARGV' 60 $F launch --no-tui -c 'break main.rs:10' -c 'break main.rs:13' -c 'break main.rs:19' -c 'break main.rs:23' -c continue -c locals -c continue -c 'print s' -c 'print a' -c 'print c' -c continue -c 'print late' -c continue -c 'print map' -c 'print map2' -c 'print m' $C/ra-in/moved/target/debug/moved
