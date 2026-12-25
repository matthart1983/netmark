# How the network test works

The sizes, times and thresholds here are this project's choices unless a source is given. They have been checked on simulated links, not yet on a range of real ones.

## One round

| Step | What happens | Time |
|---|---|---|
| Idle delay | One 64-byte UDP packet every 10 ms, echoed back. The first 10 are dropped | 3 s |
| Download | 4 TCP connections, one thread each, 128 KiB buffers, while the UDP packets continue | 2 s ignored, 5 s measured |
| Upload | The same, the other way | 2 s ignored, 5 s measured |

There is a 1 s pause after each step. Five rounds take 100 s.

## What the numbers mean

- **Speed** is payload bytes that arrived, divided by the measured time, counted by the receiving machine. Bytes waiting in the sender's buffers never count. 1 Mbit is 1,000,000 bits.
- **Delay** is a round trip. Probes leave on a fixed schedule whether or not earlier ones came back, so a stall can't hide itself. Each is timed from the moment it was sent. If this machine sent any more than 5 ms late, `probes_sent_late` in the JSON counts them.
- **The headline** is the median of the rounds, with the lowest and highest beside it. For delay, each round contributes its own median.
- **"99 in 100"** uses the probes from every round together. It needs 1,000 of them. Below that the plain text gives the slowest one instead.
- **Lost** means no reply within 1 s. It is shown as a count because 0 of 1,450 doesn't prove zero loss.
- **Steady, some variation, unstable** mean the standard deviation is up to 5%, up to 10%, or more than 10% of the mean.

The delay under load is in milliseconds and is not "RPM", which is a [specific method](https://datatracker.ietf.org/doc/draft-ietf-ippm-responsiveness/).

## "Likely limited by"

The first rule that matches wins.

| Verdict | Rule |
|---|---|
| Not known | Faster than the negotiated link speed, so that speed must be wrong |
| The link | At least 90% of the slower machine's negotiated link speed |
| A slower link on the way | Steady, and within 3% of what a 10, 100, 1000, 2500, 5000 or 10000 Mbit/s Ethernet link can carry. Not used over Wi-Fi |
| One CPU core | A test thread at least 95% busy, or a core that is and spent at least 80% of its time on this test and on interrupts |
| The network path | At least 0.1% of TCP segments sent again |
| Not known | None of the above |

The CPU rule adds up the time the test's own threads spend on each core. A core filled by another program doesn't count, whenever that program starts. Interrupts can't be told apart, so heavy network or disk traffic from something else still could.

The second rule is a guess from the number alone. A provider or a traffic shaper set to the same speed looks identical.

Ethernet overhead means a 1 Gbit/s link carries at most 941 Mbit/s of data with ordinary 1500-byte packets.

## The live view

The figures on screen during a test are progress, not the result. They come from the receiving machine's byte count, read every 100 ms. During an upload the other machine sends its count back over the control connection, about 10 small messages a second. The result still comes from the 5 s window alone.

The screen is redrawn at most 4 times a second during a test. The other machine draws only when a step changes.

"Run again" compares the middle speeds of two runs. It says "about the same" when the rounds of the two overlap, or when the middles are within 3%.

Two simulated links, `--quick`, one run with the live view and one with `--plain`, 25 December 2026:

| Simulated link | With the live view, down / up | `--plain`, down / up |
|---|---|---|
| 1 Gbit/s, 0.4 ms | 941 / 941 | 941 / 941 |
| No speed limit | 326,000 / 314,000 | 318,000 / 313,000 |

All figures are Mbit/s. Single runs can't show a difference of a few percent, but the live view did not visibly slow either one.

## Checked against iperf3

`scripts/lab.sh` builds a pretend network with a known speed and delay. iperf3 3.22.2 ran straight after netmark with `-P 4 -O 2 -t 10`. All figures are received data, netmark in `--quick` mode, 24 December 2026.

| Simulated link | netmark down / up | iperf3 down / up |
|---|---|---|
| 100 Mbit/s, 20 ms | 94.1 / 94.0 | 94.1 / 94.1 |
| 1 Gbit/s, 0.4 ms | 941 / 941 | 942 / 942 |
| 2.5 Gbit/s, 0.2 ms | 2,350 / 2,350 | 2,350 / 2,350 |
| 1 Gbit/s, 10 ms, 0.5% loss each way | 70.4 / 69.4 | 71.2 / 69.7 |

With no speed limit the two disagree: about 190 Gbit/s here against 119 to 128 for iperf3. At that point both measure this machine's CPU and memory, not a link.

To repeat one:

```
scripts/lab.sh 1gbit 0.2ms 1000 0% scripts/lab-compare.sh --quick
```

## The connection

The client opens every connection, to one port. A control connection sends the code and gets back a random session token. Each data connection and UDP probe must carry that token. The server checks every length before reading, answers UDP only during a session, and never sends a UDP reply larger than the request. After a wrong code it refuses all codes for one second.

The code keeps out casual use. It is sent in the clear, so it is no protection against someone who can read your network traffic.
