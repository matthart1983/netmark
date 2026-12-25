# netmark

How fast is the network between two of your own machines, and what limits it? Nothing is uploaded.

![A test finds a 100 Mbit/s link. After the link is changed, running it again shows 10 times the speed.](docs/demo.gif)

The figures are measured, on a simulated link. Most of the waiting is cut.

## Install

Download it for Linux or macOS from the [releases page](https://github.com/matthart1983/netmark/releases). On Linux with an Intel or AMD processor:

```
curl -LO https://github.com/matthart1983/netmark/releases/download/v0.1.0-rc.1/netmark-linux-x86_64.tar.gz
tar xzf netmark-linux-x86_64.tar.gz
./netmark-linux-x86_64/netmark
```

The Linux files run on any distribution. Both machines need netmark.

## Test your network

Run `netmark` on both machines.

Each shows its address and a code. On one of them, type what the other one shows, or paste the command under it, and press Enter. The test starts at once. Only if the traffic would cross the internet does it stop and ask first.

`netmark 192.168.1.20 --code 4821-7730` skips that screen, and `netmark serve --plain` waits without one.

While the opening screen is up, netmark listens on port 28470 so that the other machine can connect. It accepts private addresses only and needs the code. It stops listening when you start a test or leave, and after 10 idle minutes.

After about 100 seconds you get:

- **Download and upload:** how fast data really arrives.
- **Idle delay:** how long a round trip takes when nothing else is running.
- **Delay while downloading and uploading:** what happens to calls and games while a big copy runs.
- **Lost probes:** small packets that never came back.
- **What probably limited it:** the link, a slower link on the way, a CPU core, or packet loss. If the tool can't tell, it says so.

Press `r` to run the same test again. It shows how much changed, so you can swap a cable and see if it helped.

Leaving the window prints the result as plain text, so it stays in your scrollback. This example is from a simulated 100 Mbit/s link with 20 ms round trips:

```
Download            94.1 Mbit/s    3 runs, all 94.1 Mbit/s           rough
  To this machine. A 1 GB file takes about 85 s.
  Likely limited by: a 100 Mbit/s link somewhere between the two machines.

Idle delay          20.1 ms        3 runs, all 20.1 ms               rough
  A round trip with nothing else running. The slowest took 20.4 ms.

Delay, downloading  32.0 ms        3 runs, 31.3 to 32.2 ms           rough
  The transfer adds 11.9 ms to every round trip. 99 in 100 took 34.3 ms or less.
```

"Rough" means `--quick`, which runs three rounds instead of five.

| Option | What it does |
|---|---|
| `--quick` | 3 rounds, about a minute |
| `--careful` | 10 rounds, over 3 minutes |
| `--single` | One connection instead of four |
| `--json` | Print JSON instead of text |
| `--plain` | Print text as it goes, with no window |
| `--theme` | `dark`, `light` or `terminal`. `NETMARK_THEME` sets it for good, and `NO_COLOR` turns colour off |
| `--no-save` | Don't write `net-<date>.json` in this folder |

The window needs at least 80 by 24 characters. When output goes to a pipe or a file you get plain text without asking, and the test starts at once.

Only have one machine to hand? On Linux, `scripts/try.sh --quick` runs the real test between two ends of a pretend 100 Mbit/s link, so you can see every screen.

`netmark self-check`, or **Check this machine alone** on the opening screen, shows how much one machine can push through itself. It is not a network speed.

## Before you run it

- It fills the link. The default run moves about 8.75 GB at 1 Gbit/s, and `--quick` about 5.25 GB.
- Both machines need the same version of netmark.
- Allow port 28470, TCP and UDP, in the firewall of the machine whose address you type.
- Use a cable at both ends if you want to test anything but Wi-Fi.
- One machine can connect at a time. The test traffic is filler and isn't encrypted.
- Saved results leave out hostnames, IP addresses and interface names. They do include your CPU model and kernel version.

## Build

```
cargo build --release
```

Tested on Linux. On macOS the automated tests pass, but nobody has tried the full-screen view there yet. Windows is not supported.

How each number is measured, and how it compares with iperf3: [docs/net.md](docs/net.md).

MIT licence.
