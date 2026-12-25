# Record from the repository root, after cargo build --release:
#
#   vhs docs/demo.tape
#   ffmpeg -i docs/demo-raw.gif -vf "fps=12,split[a][b];[a]palettegen=max_colors=96:stats_mode=full[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" docs/demo.gif
#
# Needs Linux, tmux and vhs. scripts/demo.sh sets up both machines and the
# pretend link. The test runs at its real speed. Most of each minute is left
# out of the recording, and nothing is sped up.
#
# Colours: netmark's `terminal` theme on diskwatch's dark palette, as in the
# other demos.

Output docs/demo-raw.gif

Set Shell "bash"
Set FontSize 14
Set FontFamily "JetBrainsMono Nerd Font Mono"
Set Width 965
Set Height 640
Set Theme {"name": "diskwatch dark", "black": "#0c1418", "red": "#ff7878", "green": "#5cd989", "yellow": "#f0c060", "blue": "#5fdcff", "magenta": "#d97aff", "cyan": "#5fdcff", "white": "#c5d1d6", "brightBlack": "#5f747d", "brightRed": "#ff7878", "brightGreen": "#9ae6b4", "brightYellow": "#f0c060", "brightBlue": "#86e6ff", "brightMagenta": "#d97aff", "brightCyan": "#86e6ff", "brightWhite": "#ffffff", "background": "#0c1418", "foreground": "#e6f0f2", "selection": "#1a3340", "cursor": "#c5d1d6"}
Set Framerate 18
Set Padding 10

Hide
Type "clear; stty size > /tmp/netmark-demo-size; scripts/demo.sh"
Enter
Sleep 6s
Show

# [1] The other machine shows its address and code.
Sleep 3500ms

# [2] This machine takes them.
Ctrl+T
Sleep 2500ms
Ctrl+V
Sleep 2s
Enter

# [3] The first round: idle delay, then a download.
Sleep 14s
Hide
Sleep 44s
Show

# [4] The result: a 100 Mbit/s link, and what to try.
Sleep 11s
Type "d"
Sleep 4s
Escape
Sleep 1500ms

# [5] The link is changed, and the test run again.
Ctrl+G
Sleep 2500ms
Type "r"
Sleep 2s
Hide
Sleep 3s
Show
Sleep 7s
Hide
Sleep 46s
Show
Sleep 13s

Hide
Type "q"
Sleep 1s
Ctrl+T
Type "q"
Sleep 1s
