//! Bulk TCP, one blocking thread per connection. The receiver owns the
//! measured window, so bytes sitting in a sender's buffer never count.

use super::live::{Failure, Problem, SAMPLE};
use super::proto::{EndReport, Phase};
use super::sys;
use crate::host::CpuTicks;
use anyhow::{bail, Result};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

const BUFFER: usize = 128 * 1024;
/// How often a stalled read or write looks up to see whether it should stop.
const TICK: Duration = Duration::from_millis(200);
/// Senders run past the window so the receiver is never starved inside it.
const OVERRUN: Duration = Duration::from_millis(500);

fn retryable(k: ErrorKind) -> bool {
    matches!(
        k,
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}

/// Data that links and VPNs cannot compress.
fn filler() -> Vec<u8> {
    let mut x = 0x9e37_79b9_7f4a_7c15u64;
    let mut out = Vec::with_capacity(BUFFER);
    while out.len() < BUFFER {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        out.extend_from_slice(&x.to_le_bytes());
    }
    out
}

fn sleep_until(t: Instant) {
    std::thread::sleep(t.saturating_duration_since(Instant::now()));
}

fn busiest(before: &[u64], after: &[u64], took: Duration) -> Option<f64> {
    before
        .iter()
        .zip(after)
        .map(|(b, a)| a.saturating_sub(*b) as f64 / took.as_nanos() as f64)
        .max_by(f64::total_cmp)
}

struct Meter {
    bytes: Vec<AtomicU64>,
    cpu: Vec<AtomicU64>,
}

impl Meter {
    fn new(n: usize) -> Self {
        let zeros = || (0..n).map(|_| AtomicU64::new(0)).collect();
        Self {
            bytes: zeros(),
            cpu: zeros(),
        }
    }
    fn total(&self) -> u64 {
        self.bytes.iter().map(|b| b.load(Relaxed)).sum()
    }
    fn cpu(&self) -> Vec<u64> {
        self.cpu.iter().map(|c| c.load(Relaxed)).collect()
    }
}

/// Bytes that arrived in the last `over`, `at` after the start.
pub struct Sample {
    pub at: Duration,
    pub over: Duration,
    pub bytes: u64,
}

/// Reads from every stream and reports what arrived inside the window.
/// `live` hears about progress; the result never depends on it.
pub fn receive(
    streams: Vec<TcpStream>,
    phase: &Phase,
    mut live: Option<impl FnMut(Sample) + Send>,
) -> Result<EndReport> {
    let start = Instant::now();
    let meter = Meter::new(streams.len());
    let stop = AtomicBool::new(false);
    let ended_early = AtomicUsize::new(0);

    std::thread::scope(|s| {
        for (i, mut stream) in streams.into_iter().enumerate() {
            let (meter, stop, ended_early) = (&meter, &stop, &ended_early);
            s.spawn(move || {
                let _ = stream.set_read_timeout(Some(TICK));
                let mut buf = vec![0u8; BUFFER];
                let mut clock = sys::ThreadClock::start();
                while !stop.load(Relaxed) {
                    match stream.read(&mut buf) {
                        Ok(n) if n > 0 => {
                            meter.bytes[i].fetch_add(n as u64, Relaxed);
                            meter.cpu[i].store(clock.tick(), Relaxed);
                        }
                        Err(e) if retryable(e.kind()) => {}
                        _ => {
                            if !stop.load(Relaxed) {
                                ended_early.fetch_add(1, Relaxed);
                            }
                            return;
                        }
                    }
                }
                // Dropping a socket with unread data resets it, which also
                // tells the sender to stop.
            });
        }

        if let Some(live) = &mut live {
            let (meter, stop) = (&meter, &stop);
            s.spawn(move || {
                let (mut then, mut before) = (start, 0);
                loop {
                    // Counted from the last reading. On a fixed schedule, a
                    // late wake-up is followed by readings that cover no time.
                    sleep_until(then + SAMPLE);
                    if stop.load(Relaxed) {
                        return;
                    }
                    let (now, total) = (Instant::now(), meter.total());
                    live(Sample {
                        at: now - start,
                        over: now - then,
                        bytes: total - before,
                    });
                    (then, before) = (now, total);
                }
            });
        }

        // A dropped connection spoils the test, so there is nothing to wait for.
        let wait_until = |t: Instant| {
            while ended_early.load(Relaxed) == 0 && Instant::now() < t {
                sleep_until(t.min(Instant::now() + TICK));
            }
        };
        wait_until(start + Duration::from_millis(phase.warmup_ms.into()));
        let (t0, b0, c0, h0) = (Instant::now(), meter.total(), meter.cpu(), CpuTicks::now());
        wait_until(t0 + Duration::from_millis(phase.measure_ms.into()));
        let (b1, took, c1, h1) = (meter.total(), t0.elapsed(), meter.cpu(), CpuTicks::now());
        let early = ended_early.load(Relaxed);
        stop.store(true, Relaxed);

        if early > 0 {
            bail!(Failure::new(Problem::Lost, format!("{early} of {} connections dropped during the test. Did the other machine stop or lose its network?", meter.bytes.len())));
        }
        let host = h1.busy_since(&h0);
        Ok(EndReport {
            received_bytes: Some(b1 - b0),
            measured_ns: Some(took.as_nanos() as u64),
            busiest_thread: busiest(&c0, &c1, took),
            busiest_cpu: host.map(|h| h.0),
            busiest_cpu_ours: h1.busiest_ours(&h0),
            all_cpus: host.map(|h| h.1),
            ..EndReport::default()
        })
    })
}

/// Fills every stream until the window has passed or the receiver hangs up.
/// Errors are not reported here: the receiver knows whether it was cut short.
pub fn send(streams: Vec<TcpStream>, phase: &Phase) -> EndReport {
    let start = Instant::now();
    let window = Duration::from_millis(phase.measure_ms.into());
    let end = start + Duration::from_millis(phase.warmup_ms.into()) + window;
    let deadline = end + OVERRUN;
    let meter = Meter::new(streams.len());
    let data = filler();

    std::thread::scope(|s| {
        let workers: Vec<_> = streams
            .into_iter()
            .enumerate()
            .map(|(i, mut stream)| {
                let (meter, data) = (&meter, &data);
                s.spawn(move || {
                    let _ = stream.set_write_timeout(Some(TICK));
                    let mut offset = 0;
                    let mut clock = sys::ThreadClock::start();
                    let mut counters = sys::tcp_counters(&stream);
                    let mut next_look = start + TICK;
                    loop {
                        let now = Instant::now();
                        if now >= deadline {
                            break;
                        }
                        if now >= next_look && now < end {
                            // Read before the receiver resets the connection.
                            counters = sys::tcp_counters(&stream).or(counters);
                            next_look = now + TICK;
                        }
                        match stream.write(&data[offset..]) {
                            Ok(n) if n > 0 => offset = (offset + n) % data.len(),
                            Err(e) if retryable(e.kind()) => {}
                            _ => break,
                        }
                        meter.cpu[i].store(clock.tick(), Relaxed);
                    }
                    let _ = stream.shutdown(Shutdown::Both);
                    counters
                })
            })
            .collect();

        sleep_until(end - window);
        let (t0, c0, h0) = (Instant::now(), meter.cpu(), CpuTicks::now());
        sleep_until(end);
        let (took, c1, h1) = (t0.elapsed(), meter.cpu(), CpuTicks::now());

        let counters: Option<Vec<_>> = workers
            .into_iter()
            .map(|w| w.join().ok().flatten())
            .collect();
        let host = h1.busy_since(&h0);
        EndReport {
            retransmits: counters
                .as_ref()
                .map(|c| c.iter().map(|x| u64::from(x.0)).sum()),
            segments_sent: counters
                .as_ref()
                .map(|c| c.iter().map(|x| u64::from(x.1)).sum()),
            mss: counters.as_ref().and_then(|c| c.iter().map(|x| x.2).min()),
            busiest_thread: busiest(&c0, &c1, took),
            busiest_cpu: host.map(|h| h.0),
            busiest_cpu_ours: h1.busiest_ours(&h0),
            all_cpus: host.map(|h| h.1),
            ..EndReport::default()
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_reading_is_not_followed_by_one_that_covers_no_time() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut sender = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (stream, _) = listener.accept().unwrap();
        std::thread::spawn(move || while sender.write_all(&[0; 4096]).is_ok() {});
        let phase = Phase {
            id: 1,
            direction: crate::net::proto::Direction::Download,
            streams: 1,
            warmup_ms: 100,
            measure_ms: 900,
        };
        let mut over = Vec::new();
        let live = |s: Sample| {
            over.push(s.over);
            // The machine is busy once, so the second reading is late.
            if over.len() == 1 {
                std::thread::sleep(SAMPLE * 5 / 2);
            }
        };
        receive(vec![stream], &phase, Some(live)).unwrap();
        assert!(over.len() > 1);
        assert!(over.iter().all(|o| *o >= SAMPLE), "{over:?}");
    }
}
