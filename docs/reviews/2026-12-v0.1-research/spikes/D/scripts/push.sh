#!/bin/sh
# push.sh <local> <remote absolute path>: hand a file to the VM over the VM-only bridge
D=$HOME/ferros-v01-research/scratch/d/serve; n=$(basename "$2"); cp "$1" "$D/$n"
tart exec ferros-v01-linux sh -c "mkdir -p \$(dirname $2) && curl -fsS -o $2.new http://192.168.64.1:8791/$n && chmod +x $2.new && mv -f $2.new $2"; r=$?; rm -f "$D/$n"; exit $r
