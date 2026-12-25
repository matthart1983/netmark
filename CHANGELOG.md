# Changelog

## [Unreleased]

## [0.1.0-rc.1] - 2026-12-25

First version, for trying out before 0.1.0.

- Measures download, upload, delay when idle and under load, and lost packets
  between two of your own machines.
- Names what probably limits the speed: the link, a slower link on the way, a
  CPU core, or packet loss. Says so when it can't tell.
- "Run again" shows what changed.
- `netmark self-check` shows how much one machine can push through itself.
- Plain text and JSON output for scripts.

Checked against iperf3 on simulated links. It has not yet been run between two
real machines, and the full-screen view has not been tried on a Mac.
