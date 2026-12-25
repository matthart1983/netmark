#!/bin/sh
# Runs inside lab.sh: what the user sees when things go wrong.
set -u
bin=$(realpath "${NETMARK:-target/release/netmark}")
cd /run
# With an argument, only the slow firewall case runs.
only=${1:-}
start() { ip netns exec srv "$bin" serve "$@" > serve.log & pid=$!; sleep 0.5
          code=$(grep -om1 '[0-9]\{4\}-[0-9]\{4\}' serve.log); }
if [ -z "$only" ]; then
echo "--- no server";        "$bin" 10.9.2.2 --code 1 2>&1
start
echo "--- wrong code";       "$bin" 10.9.2.2 --code 0000-0001 2>&1
sleep 1.1
echo "--- server killed mid-download"
(sleep 8; kill -9 $pid) &
"$bin" 10.9.2.2 --code "$code" --quick 2>&1 | tail -1
echo "--- public client, default server"
ip -n cli addr add 198.18.0.2/32 dev c0
ip -n rtr route add 198.18.0.2/32 via 10.9.1.2
ip -n cli route replace default via 10.9.1.1 src 198.18.0.2
start
"$bin" 10.9.2.2 --code "$code" 2>&1
grep Refused serve.log; kill $pid
ip -n cli route replace default via 10.9.1.1 src 10.9.1.2
fi
echo "--- UDP blocked"
ip netns exec rtr nft 'add table ip t; add chain ip t f { type filter hook forward priority 0; }; add rule ip t f udp dport 28470 drop' || exit 1
start
"$bin" 10.9.2.2 --code "$code" --quick 2>/dev/null
echo "--- files left"; ls net-*.json; kill $pid
