//! Round-trip probes: one small UDP packet every 10 ms, whatever the replies
//! are doing. Waiting for each reply would hide exactly the stalls we want.

use super::live::{Feed, Reading};
use super::proto::{self, Token, PROBE_LEN};
use anyhow::Result;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

pub const INTERVAL: Duration = Duration::from_millis(10);
/// A reply later than this counts as lost.
pub const LOST_AFTER: Duration = Duration::from_secs(1);

#[derive(Debug, Default, Clone)]
pub struct Probes {
    pub sent: usize,
    /// Round trips in ms, in send order, without the lost ones.
    pub rtt_ms: Vec<f64>,
    /// Probes this machine sent over 5 ms late: it was too busy to keep time.
    pub sent_late: usize,
}

impl Probes {
    pub fn lost(&self) -> usize {
        self.sent - self.rtt_ms.len()
    }
}

/// Probes for `length`, counting only those planned after `skip`.
/// `first_seq` must not repeat within a session.
pub fn run(
    socket: &UdpSocket,
    token: &Token,
    first_seq: u32,
    skip: Duration,
    length: Duration,
    feed: &Feed,
    cut: &AtomicBool,
) -> Result<Probes> {
    let count = (length.as_nanos() / INTERVAL.as_nanos()) as usize;
    let skipped = (skip.as_nanos() / INTERVAL.as_nanos()) as usize;
    // Nanoseconds since `start`, plus one so that zero means "not yet".
    let slots = || (0..count).map(|_| AtomicU64::new(0)).collect::<Vec<_>>();
    let (sent, got) = (slots(), slots());
    let all_sent = AtomicBool::new(false);
    let mut late = 0;
    socket.set_read_timeout(Some(Duration::from_millis(20)))?;
    let start = Instant::now();
    feed.send(Reading::Probing(start));
    let stamp = || start.elapsed().as_nanos() as u64 + 1;

    std::thread::scope(|s| {
        s.spawn(|| {
            let mut buf = [0u8; PROBE_LEN + 1];
            let mut replies = 0;
            let mut finish = None;
            loop {
                // Errors here are timeouts, or an ICMP refusal, which is a loss.
                if let Ok(n) = socket.recv(&mut buf) {
                    let now = stamp();
                    if let Some((i, slot)) = proto::probe_seq(&buf[..n], token)
                        .and_then(|q| q.checked_sub(first_seq))
                        .and_then(|i| Some((i as usize, got.get(i as usize)?)))
                    {
                        if slot.compare_exchange(0, now, Relaxed, Relaxed).is_ok() {
                            replies += 1;
                            feed.send(Reading::Delay {
                                at: start + Duration::from_nanos(now),
                                index: i,
                                ms: now.saturating_sub(sent[i].load(Relaxed)) as f64 / 1e6,
                            });
                        }
                    }
                }
                if all_sent.load(Relaxed) {
                    let end = *finish.get_or_insert_with(|| Instant::now() + LOST_AFTER);
                    if cut.load(Relaxed) || replies == count || Instant::now() >= end {
                        return;
                    }
                }
            }
        });
        for (i, slot) in sent.iter().enumerate() {
            if cut.load(Relaxed) {
                break;
            }
            let planned = start + INTERVAL * i as u32;
            std::thread::sleep(planned.saturating_duration_since(Instant::now()));
            if i >= skipped && planned.elapsed() > Duration::from_millis(5) {
                late += 1;
            }
            let packet = proto::probe(token, first_seq + i as u32);
            slot.store(stamp(), Relaxed);
            let _ = socket.send(&packet);
        }
        all_sent.store(true, Relaxed);
    });

    let rtt_ms = sent
        .iter()
        .zip(&got)
        .skip(skipped)
        .filter_map(|(s, g)| {
            let (s, g) = (s.load(Relaxed), g.load(Relaxed));
            let ns = g.checked_sub(s).filter(|_| g != 0)?;
            (ns <= LOST_AFTER.as_nanos() as u64).then_some(ns as f64 / 1e6)
        })
        .collect();
    Ok(Probes {
        sent: count.saturating_sub(skipped),
        rtt_ms,
        sent_late: late,
    })
}

/// The server's half: send each valid probe straight back.
pub fn echo(socket: &UdpSocket, token: &Token, peer: std::net::IpAddr, stop: &AtomicBool) {
    let _ = socket.set_read_timeout(Some(Duration::from_millis(100)));
    let mut buf = [0u8; PROBE_LEN + 1];
    while !stop.load(Relaxed) {
        if let Ok((n, from)) = socket.recv_from(&mut buf) {
            if from.ip().to_canonical() == peer && proto::probe_seq(&buf[..n], token).is_some() {
                let _ = socket.send_to(&buf[..n], from);
            }
        }
    }
}
