#!/bin/bash
cd ~/ferros-v01-research/spikes/C2/move
../ra.sh ../ra-in/cases /tmp/ra-cases.json; python3 -I -c "
import json
d=json.load(open('/tmp/ra-cases.json'))
for f in d['functions']: f['file']='cases.rs'
json.dump(d,open('out/ra-cases.json','w'))"
for m in "" --caller; do python3 ../score.py out/ra-cases.json ./cases $m; done
