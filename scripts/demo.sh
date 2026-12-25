#!/bin/sh
# The stage for docs/demo.tape: both ends of a pretend 100 Mbit/s link, one
# tmux window each. The tape does the typing. Three keys are for the stage:
#   Ctrl-T  the other window
#   Ctrl-V  paste the command the other machine shows
#   Ctrl-G  make the link 1 Gbit/s, as if a bad cable had been changed
# Every figure is measured. The link is not real, and the status line says so.
set -eu
self=$(realpath "$0")
bin=$(dirname "$self")/../target/release/netmark
if [ "${NETMARK_LAB:-}" != 1 ]; then
    exec "$(dirname "$self")/lab.sh" 100mbit 0.2ms 100 0% "$self"
fi
cd /run
conf=/run/tmux.conf
cat > faster.sh <<'E'
for d in c1 s1; do
    tc -n rtr qdisc change dev $d root netem delay 0.2ms rate 1gbit 24 limit 1000
done
E
cat > $conf <<'E'
set -g default-terminal tmux-256color
set -g status-style "bg=default,fg=brightblack"
set -g window-status-current-style "fg=cyan,bold"
set -g window-status-format " #W "
set -g window-status-current-format " #W "
set -g status-left ""
set -g status-right-length 60
set -g status-right "simulated link: 100 Mbit/s "
set -s escape-time 20
bind -n C-t next-window
bind -n C-v paste-buffer -p
bind -n C-g run-shell "sh /run/faster.sh" \; set -g status-right "simulated link changed: 1 Gbit/s "
E
t() { tmux -S /run/tmux.sock -f $conf "$@"; }
t new-session -d -s demo -x "$(tput cols)" -y "$(tput lines)" -n "the other machine" \
    "ip netns exec srv '$bin' --theme terminal"
sleep 1
t set-buffer "$(t capture-pane -p -t demo | grep -o 'netmark 10.*--code [0-9-]*')"
t new-window -d -n "this machine" "'$bin' --quick --theme terminal"
sleep 1
t attach
