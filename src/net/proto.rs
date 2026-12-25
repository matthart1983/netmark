//! The wire format. Everything a peer sends is bounded before it is read.
//!
//! A TCP connection starts with an 8-byte magic and a kind byte. Control
//! connections then carry length-prefixed JSON. Data connections carry the
//! session token and phase number, then filler. UDP probes are 64 bytes and
//! are echoed unchanged, so a reply is never larger than its request.

use crate::host::{Link, System};
use anyhow::{bail, Context, Result};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::IpAddr;

/// The last byte is the protocol version. Both ends must match exactly.
pub const MAGIC: [u8; 8] = *b"NETMARK\x02";
pub const KIND_CONTROL: u8 = 1;
pub const KIND_DATA: u8 = 2;
pub const MAX_MESSAGE: usize = 4096;
pub const MAX_STREAMS: u8 = 16;
/// Refusals the client explains in its own words.
pub const WRONG_CODE: &str = "wrong code";
pub const TOO_SOON: &str = "a wrong code was just tried; wait a second and try again";
pub const BUSY: &str = "busy with another client";
/// Warm-up plus measured time in one phase.
pub const MAX_PHASE_MS: u32 = 30_000;
pub const PROBE_LEN: usize = 64;

pub type Token = [u8; 16];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// Server to client.
    Download,
    Upload,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Phase {
    pub id: u32,
    pub direction: Direction,
    pub streams: u8,
    pub warmup_ms: u32,
    pub measure_ms: u32,
}

impl Phase {
    pub fn validate(&self) -> Result<()> {
        if self.streams == 0 || self.streams > MAX_STREAMS {
            bail!("streams must be 1 to {MAX_STREAMS}");
        }
        let total = self.warmup_ms.checked_add(self.measure_ms);
        if self.measure_ms == 0 || total.is_none_or(|t| t > MAX_PHASE_MS) {
            bail!("a phase may last at most {} s", MAX_PHASE_MS / 1000);
        }
        Ok(())
    }
}

/// What one end saw during a phase. Byte counts come from the receiver only.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EndReport {
    pub received_bytes: Option<u64>,
    pub measured_ns: Option<u64>,
    /// Sender side, Linux only: segments resent, segments sent, segment size.
    pub retransmits: Option<u64>,
    pub segments_sent: Option<u64>,
    pub mss: Option<u32>,
    /// Shares of one CPU, 0 to 1.
    pub busiest_thread: Option<f64>,
    pub busiest_cpu: Option<f64>,
    /// The busiest CPU whose work was mostly this test's.
    pub busiest_cpu_ours: Option<f64>,
    pub all_cpus: Option<f64>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientMsg {
    Hello { code: String },
    Start(Phase),
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome {
        token: String,
        system: System,
        link: Link,
    },
    /// Open the data connections now.
    Ready,
    /// All connections are in; the clock starts.
    Go,
    /// Upload only, while it runs: bytes that arrived in the `over_ms` up to
    /// `at_ms` after the start. For the screen, never for the result.
    Live {
        at_ms: u32,
        over_ms: u32,
        bytes: u64,
    },
    Done(EndReport),
    Error {
        message: String,
    },
}

pub fn send<T: Serialize>(w: &mut impl Write, msg: &T) -> Result<()> {
    let body = serde_json::to_vec(msg)?;
    if body.len() > MAX_MESSAGE {
        bail!("message too long to send");
    }
    let mut frame = (body.len() as u32).to_be_bytes().to_vec();
    frame.extend_from_slice(&body);
    w.write_all(&frame)?;
    Ok(())
}

pub fn recv<T: DeserializeOwned>(r: &mut impl Read) -> Result<T> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len > MAX_MESSAGE {
        bail!("message of {len} bytes is over the {MAX_MESSAGE} limit");
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    serde_json::from_slice(&body).context("could not understand the other side's message")
}

pub fn hex(token: &Token) -> String {
    token.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(s: &str) -> Option<Token> {
    let s = s.as_bytes();
    if s.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (o, pair) in out.iter_mut().zip(s.chunks(2)) {
        let hi = (pair[0] as char).to_digit(16)?;
        let lo = (pair[1] as char).to_digit(16)?;
        *o = (hi * 16 + lo) as u8;
    }
    Some(out)
}

/// Equality that takes the same time wherever the first difference is.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

pub fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no random numbers from the OS: {e}"))?;
    Ok(b)
}

/// Eight digits, shown as `4821-7730`.
pub fn new_code() -> Result<String> {
    let n = u64::from_be_bytes(random()?) % 100_000_000;
    Ok(format!("{:04}-{:04}", n / 10_000, n % 10_000))
}

/// A code as typed: digits only, so `48217730` and `4821 7730` work too.
pub fn code_digits(s: &str) -> String {
    s.chars().filter(char::is_ascii_digit).collect()
}

pub fn probe(token: &Token, seq: u32) -> [u8; PROBE_LEN] {
    let mut p = [0u8; PROBE_LEN];
    p[..8].copy_from_slice(&MAGIC);
    p[8..24].copy_from_slice(token);
    p[24..28].copy_from_slice(&seq.to_be_bytes());
    p
}

/// The sequence number, if this is one of our session's probes.
pub fn probe_seq(p: &[u8], token: &Token) -> Option<u32> {
    (p.len() == PROBE_LEN && p[..8] == MAGIC && same(&p[8..24], token))
        .then(|| u32::from_be_bytes(p[24..28].try_into().unwrap()))
}

/// Addresses that do not cross the internet: private, link-local, loopback.
pub fn is_local_network(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(a) => a.is_private() || a.is_link_local() || a.is_loopback(),
        IpAddr::V6(a) => a.is_unique_local() || a.is_unicast_link_local() || a.is_loopback(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_message_is_refused_before_allocation() {
        let mut wire: &[u8] = &[0xff, 0xff, 0xff, 0xff, b'{'];
        let err = recv::<ClientMsg>(&mut wire).unwrap_err().to_string();
        assert!(err.contains("over the"), "{err}");
    }

    #[test]
    fn token_round_trip() {
        let t: Token = random().unwrap();
        assert_eq!(unhex(&hex(&t)), Some(t));
        assert_eq!(unhex("zz"), None);
        assert_eq!(unhex(&"é".repeat(16)), None);
    }

    #[test]
    fn probes_need_the_right_token() {
        let p = probe(&[7; 16], 42);
        assert_eq!(probe_seq(&p, &[7; 16]), Some(42));
        assert_eq!(probe_seq(&p, &[8; 16]), None);
        assert_eq!(probe_seq(&p[..63], &[7; 16]), None);
    }

    #[test]
    fn local_addresses() {
        for ip in [
            "10.1.2.3",
            "192.168.0.9",
            "172.16.0.1",
            "169.254.1.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(is_local_network(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "8.8.8.8",
            "172.32.0.1",
            "100.64.0.1",
            "2606:4700::1",
            "::ffff:8.8.8.8",
        ] {
            assert!(!is_local_network(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn phase_limits() {
        let ok = Phase {
            id: 1,
            direction: Direction::Upload,
            streams: 4,
            warmup_ms: 2000,
            measure_ms: 5000,
        };
        assert!(ok.validate().is_ok());
        assert!(Phase { streams: 0, ..ok }.validate().is_err());
        assert!(Phase { streams: 17, ..ok }.validate().is_err());
        assert!(Phase {
            measure_ms: 0,
            ..ok
        }
        .validate()
        .is_err());
        assert!(Phase {
            measure_ms: 30_000,
            ..ok
        }
        .validate()
        .is_err());
        assert!(Phase {
            warmup_ms: u32::MAX,
            ..ok
        }
        .validate()
        .is_err());
    }

    #[test]
    fn codes() {
        let c = new_code().unwrap();
        assert_eq!(c.len(), 9);
        assert_eq!(code_digits(&c).len(), 8);
    }
}
