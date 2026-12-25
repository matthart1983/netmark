#!/bin/sh
# See every screen of a real two-machine test on one Linux machine. Both ends
# run here, joined by a pretend 100 Mbit/s link with 20 ms round trips. The
# figures are about that link, not your network. Needs no root.
#
#   scripts/try.sh             the test, to its result
#   scripts/try.sh --quick     the same, in one minute
set -eu
bin=${NETMARK:-$(dirname "$(realpath "$0")")/../target/release/netmark}
[ -x "$bin" ] || { echo "Build it first: cargo build --release"; exit 1; }
if [ "${NETMARK_LAB:-}" != 1 ]; then
    exec "$(dirname "$(realpath "$0")")/lab.sh" 100mbit 10ms 1000 0% "$(realpath "$0")" "$@"
fi
log=$(mktemp)
ip netns exec srv "$bin" serve --plain > "$log" 2>&1 &
code=
for _ in 1 2 3 4 5 6 7 8 9 10; do
    code=$(sed -n 's/.*--code \([0-9-]*\).*/\1/p' "$log" | head -1)
    [ -n "$code" ] && break
    sleep 0.2
done
rm -f "$log"
[ -n "$code" ] || { echo "The other end did not start."; exit 1; }
"$bin" 10.9.2.2 --code "$code" --no-save "$@"
