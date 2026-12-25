#!/bin/sh
# Runs inside lab.sh: netmark, ping and iperf3 over the same pretend link.
set -eu
bin=${NETMARK:-target/release/netmark}
iperf=${IPERF3:-iperf3}
ip netns exec srv "$bin" serve > /run/serve.log &
sleep 0.5
code=$(grep -om1 '[0-9]\{4\}-[0-9]\{4\}' /run/serve.log)
echo "--- ping"; ping -qc 50 -i 0.02 10.9.2.2 | tail -1
"$bin" 10.9.2.2 --code "$code" --no-save "$@" 2>/dev/null
ip netns exec srv "$iperf" -s >/dev/null &
sleep 0.5
echo "--- iperf3 -P 4 -O 2 -t 10"
printf 'download '; "$iperf" -c 10.9.2.2 -P 4 -O 2 -t 10 -R | grep 'SUM.*receiver'
printf 'upload   '; "$iperf" -c 10.9.2.2 -P 4 -O 2 -t 10 | grep 'SUM.*receiver'
