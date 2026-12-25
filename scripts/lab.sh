#!/bin/sh
# A pretend network with a known speed and delay, to check the tool against.
# Two hosts with a router between them, in throwaway network namespaces.
# Needs Linux, iproute2 and unprivileged user namespaces. No root, and it
# never touches the real network.
#
#   scripts/lab.sh RATE DELAY_EACH_WAY QUEUE_PACKETS LOSS COMMAND...
#   scripts/lab.sh 1gbit 0.2ms 1000 0% scripts/lab-compare.sh
#
# COMMAND runs on the client. The server is 10.9.2.2; run something there
# with: ip netns exec srv ...
set -eu
if [ "${NETMARK_LAB:-}" != 1 ]; then
    NETMARK_LAB=1 exec unshare --user --map-root-user --net --mount --pid --fork --kill-child "$0" "$@"
fi
rate=$1 delay=$2 queue=$3 loss=$4
shift 4
mount -t tmpfs tmpfs /run
mount -t proc proc /proc
for n in cli rtr srv; do ip netns add $n; done
ip link add c0 netns cli type veth peer name c1 netns rtr
ip link add s0 netns srv type veth peer name s1 netns rtr
ip -n cli addr add 10.9.1.2/24 dev c0
ip -n rtr addr add 10.9.1.1/24 dev c1
ip -n rtr addr add 10.9.2.1/24 dev s1
ip -n srv addr add 10.9.2.2/24 dev s0
for p in "cli c0" "rtr c1" "rtr s1" "srv s0"; do
    set -- $p "$@"
    ip -n "$1" link set lo up
    ip -n "$1" link set "$2" up
    shift 2
done
ip -n cli route add default via 10.9.1.1
ip -n srv route add default via 10.9.2.1
ip netns exec rtr sysctl -qw net.ipv4.ip_forward=1
if [ "$rate" != none ]; then
    # Segment before shaping, so the queue counts real packets, and charge 24
    # bytes a packet for the framing a real Ethernet link adds.
    for p in "cli c0" "srv s0"; do
        set -- $p "$@"
        ip netns exec "$1" ethtool -K "$2" tso off gso off gro off >/dev/null
        shift 2
    done
    for d in c1 s1; do
        ip netns exec rtr ethtool -K $d tso off gso off gro off >/dev/null
        tc -n rtr qdisc add dev $d root netem delay "$delay" rate "$rate" 24 limit "$queue" loss "$loss"
    done
fi
ip netns exec cli "$@"
