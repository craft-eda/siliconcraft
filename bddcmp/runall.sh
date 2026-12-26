#!/bin/bash
cd /build/cg1992
for set in set-small set-large; do
 for b in oxidd oxidd-plain biodivine cudd; do
  for t in 1 8; do
   echo "# $set load=$(cut -d' ' -f1-3 /proc/loadavg)"
   ./bin/$b fx/$set $t 5 65536 2>&1 | cut -c1-400
  done
 done
done
