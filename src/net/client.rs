//! The side that runs the test and owns the result.

use super::live::{Failure, Feed, Problem, Reading, Step};
use super::probe::{self, Probes};
use super::proto::{self, ClientMsg, Direction, EndReport, Phase, ServerMsg, Token};
use super::transfer;
use crate::host::{self, Link, System};
use anyhow::{bail, Context, Result};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy)]
pub struct Plan {
    pub rounds: u32,
    pub streams: u8,
    pub idle: Duration,
    /// Start of the idle step that is not counted.
    pub idle_skip: Duration,
    pub warmup: Duration,
    pub measure: Duration,
    pub gap: Duration,
}

impl Plan {
    pub fn new(rounds: u32, streams: u8) -> Self {
        Self {
            rounds,
            streams,
            idle: Duration::from_secs(3),
            idle_skip: Duration::from_millis(100),
            warmup: Duration::from_secs(2),
            measure: Duration::from_secs(5),
            gap: Duration::from_secs(1),
        }
    }

    pub fn length(&self) -> Duration {
        (self.idle + (self.warmup + self.measure) * 2 + self.gap * 3) * self.rounds
    }

    /// Bytes both ways if the path runs at `mbps` throughout.
    pub fn bytes_at(&self, mbps: f64) -> f64 {
        let seconds = (self.warmup + self.measure).as_secs_f64() * 2.0 * f64::from(self.rounds);
        seconds * mbps * 1e6 / 8.0
    }
}

/// One direction of one round.
#[derive(Debug, Clone)]
pub struct Transfer {
    pub mbps: f64,
    pub probes: Probes,
    pub sender: EndReport,
    pub receiver: EndReport,
}

#[derive(Debug, Clone)]
pub struct Round {
    pub idle: Probes,
    pub download: Transfer,
    pub upload: Transfer,
}

pub struct Client {
    control: TcpStream,
    udp: UdpSocket,
    peer: SocketAddr,
    token: Token,
    next_phase: u32,
    next_seq: u32,
    pub local_link: Link,
    pub remote_link: Link,
    pub remote_system: System,
    /// Live readings for a screen. Nobody listens by default.
    pub feed: Feed,
}

/// A refusal from the other machine, as one of ours if we know it.
fn said(message: &str) -> anyhow::Error {
    let text = format!("the other machine said: {}", printable(message));
    let problem = match message {
        proto::WRONG_CODE => Problem::WrongCode,
        proto::TOO_SOON => Problem::TooSoon,
        proto::BUSY => Problem::Busy,
        _ => return anyhow::anyhow!(text),
    };
    Failure::new(problem, text).into()
}

fn connect(addr: &SocketAddr) -> std::io::Result<TcpStream> {
    let s = TcpStream::connect_timeout(addr, CONNECT_TIMEOUT)?;
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(CONNECT_TIMEOUT))?;
    s.set_write_timeout(Some(CONNECT_TIMEOUT))?;
    Ok(s)
}

fn reach(host: &str, port: u16) -> Result<(SocketAddr, TcpStream)> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .with_context(|| format!("could not find {host}"))?
        .collect();
    let mut last = None;
    for a in addrs {
        match connect(&a) {
            Ok(s) => return Ok((a, s)),
            Err(e) => last = Some(e),
        }
    }
    let (problem, hint) = match last.as_ref().map(std::io::Error::kind) {
        Some(ErrorKind::ConnectionRefused) => (
            Problem::NothingListening,
            "Nothing is listening there. Is `netmark serve` running?".into(),
        ),
        _ => (
            Problem::Unreachable,
            format!("Check the address, and that the other machine's firewall allows port {port} (TCP and UDP)."),
        ),
    };
    bail!(Failure::new(
        problem,
        format!("could not reach {host} on port {port}. {hint}")
    ))
}

impl Client {
    pub fn connect(host: &str, port: u16, code: &str) -> Result<Self> {
        let (peer, mut control) = reach(host, port)?;
        let mut head = proto::MAGIC.to_vec();
        head.push(proto::KIND_CONTROL);
        control.write_all(&head)?;
        let mut theirs = [0u8; 8];
        control.read_exact(&mut theirs).map_err(|_| {
            Failure::new(
                Problem::NotAllowed,
                "the other machine closed the connection. If you are not on the same private \
                 network, start it with `netmark serve --allow-public`",
            )
        })?;
        if theirs[..7] != proto::MAGIC[..7] {
            bail!("something else is listening on port {port}, not netmark");
        }
        if theirs[7] != proto::MAGIC[7] {
            bail!(Failure::new(
                Problem::Versions,
                "the two machines run different netmark versions; install the same one on both"
            ));
        }
        proto::send(&mut control, &ClientMsg::Hello { code: code.into() })?;
        let (token, remote_system, remote_link) = match proto::recv(&mut control)? {
            ServerMsg::Welcome {
                token,
                system,
                link,
            } => (token, system.printable(), link),
            ServerMsg::Error { message } => return Err(said(&message)),
            _ => bail!("unexpected reply from the other machine"),
        };
        let token = proto::unhex(&token).context("bad session token")?;

        let mut local = control.local_addr()?;
        let local_link = host::link_for(local.ip());
        local.set_port(0);
        let udp = UdpSocket::bind(local)?;
        udp.connect(peer)?;
        Ok(Self {
            control,
            udp,
            peer,
            token,
            next_phase: 1,
            next_seq: 0,
            local_link,
            remote_link,
            remote_system,
            feed: Feed::default(),
        })
    }

    pub fn peer_ip(&self) -> IpAddr {
        self.peer.ip().to_canonical()
    }

    /// True when both ends are this machine, so no network is involved.
    pub fn is_same_machine(&self) -> bool {
        self.control
            .local_addr()
            .is_ok_and(|l| l.ip() == self.peer.ip())
    }

    fn probes(&mut self, skip: Duration, length: Duration, cut: &AtomicBool) -> Result<Probes> {
        let first = self.next_seq;
        self.next_seq += (length.as_nanos() / probe::INTERVAL.as_nanos()) as u32;
        probe::run(&self.udp, &self.token, first, skip, length, &self.feed, cut)
    }

    fn expect(&mut self) -> Result<ServerMsg> {
        match proto::recv(&mut self.control).context("lost contact with the other machine")? {
            ServerMsg::Error { message } => Err(said(&message)),
            m => Ok(m),
        }
    }

    /// Passes live readings on until the other side reports its result.
    fn wait_done(control: &mut TcpStream, feed: &Feed, go: Instant) -> Result<EndReport> {
        // A phase lasts 30 s at most, so more readings than this is not ours.
        for _ in 0..1000 {
            match proto::recv(control).context("lost contact with the other machine")? {
                ServerMsg::Done(report) => return Ok(report),
                ServerMsg::Error { message } => return Err(said(&message)),
                ServerMsg::Live {
                    at_ms,
                    over_ms,
                    bytes,
                } => feed.send(Reading::Speed {
                    at: go + Duration::from_millis(at_ms.min(proto::MAX_PHASE_MS).into()),
                    over: Duration::from_millis(over_ms.into()),
                    bytes,
                }),
                _ => bail!("expected a result"),
            }
        }
        bail!("expected a result")
    }

    fn transfer(&mut self, plan: &Plan, direction: Direction) -> Result<Transfer> {
        let phase = Phase {
            id: self.next_phase,
            direction,
            streams: plan.streams,
            warmup_ms: plan.warmup.as_millis() as u32,
            measure_ms: plan.measure.as_millis() as u32,
        };
        self.next_phase += 1;
        self.control
            .set_read_timeout(Some(Duration::from_secs(15)))?;
        proto::send(&mut self.control, &ClientMsg::Start(phase))?;
        let ServerMsg::Ready = self.expect()? else {
            bail!("expected ready")
        };

        let mut head = proto::MAGIC.to_vec();
        head.push(proto::KIND_DATA);
        head.extend_from_slice(&self.token);
        head.extend_from_slice(&phase.id.to_be_bytes());
        let mut streams = Vec::new();
        for _ in 0..phase.streams {
            let mut s = connect(&self.peer).context("could not open a test connection")?;
            s.write_all(&head)?;
            streams.push(s);
        }
        let ServerMsg::Go = self.expect()? else {
            bail!("expected go")
        };

        let go = Instant::now();
        self.feed.send(Reading::Go(go));
        let mut control = self.control.try_clone()?;
        let feed = self.feed.clone();
        // Set when the other side goes away, so the probes stop too.
        let cut = AtomicBool::new(false);
        let (ours, probes, theirs) = std::thread::scope(|s| {
            let bulk_feed = feed.clone();
            let bulk = s.spawn(move || match direction {
                Direction::Download => {
                    let live = bulk_feed.0.is_some().then_some(|x: transfer::Sample| {
                        bulk_feed.send(Reading::Speed {
                            at: go + x.at,
                            over: x.over,
                            bytes: x.bytes,
                        });
                    });
                    transfer::receive(streams, &phase, live)
                }
                Direction::Upload => Ok(transfer::send(streams, &phase)),
            });
            let theirs = s.spawn(|| {
                let r = Self::wait_done(&mut control, &feed, go);
                cut.store(r.is_err(), Ordering::Relaxed);
                r
            });
            let probes = self.probes(plan.warmup, plan.warmup + plan.measure, &cut);
            (bulk.join(), probes, theirs.join())
        });
        let failed = |_| anyhow::anyhow!("a test thread failed");
        let (ours, theirs) = (ours.map_err(failed)??, theirs.map_err(failed)??);
        let (sender, receiver) = match direction {
            Direction::Download => (theirs, ours),
            Direction::Upload => (ours, theirs),
        };
        let (Some(bytes), Some(ns)) = (
            receiver.received_bytes,
            receiver.measured_ns.filter(|n| *n > 0),
        ) else {
            bail!("the receiving side reported no data");
        };
        if bytes == 0 {
            bail!("connected, but no data arrived during the test");
        }
        Ok(Transfer {
            mbps: bytes as f64 * 8.0 / (ns as f64 / 1e9) / 1e6,
            probes: probes?,
            sender,
            receiver,
        })
    }

    fn done(&self, mbps: Option<f64>, p: &Probes) {
        self.feed.send(Reading::Done {
            mbps,
            delay_ms: crate::stats::median(&p.rtt_ms),
            sent: p.sent,
            lost: p.lost(),
        });
    }

    /// Runs the plan. `progress` hears about each step as it starts.
    pub fn run(&mut self, plan: &Plan, mut progress: impl FnMut(u32, &str)) -> Result<Vec<Round>> {
        let feed = self.feed.clone();
        let mut progress = |round, step: Step| {
            progress(round, step.name());
            feed.send(Reading::Step { round, step });
        };
        let mut rounds = Vec::new();
        for n in 1..=plan.rounds {
            progress(n, Step::Idle);
            let idle = self.probes(plan.idle_skip, plan.idle, &AtomicBool::new(false))?;
            self.done(None, &idle);
            std::thread::sleep(plan.gap);
            progress(n, Step::Transfer(Direction::Download));
            let download = self.transfer(plan, Direction::Download)?;
            self.done(Some(download.mbps), &download.probes);
            std::thread::sleep(plan.gap);
            progress(n, Step::Transfer(Direction::Upload));
            let upload = self.transfer(plan, Direction::Upload)?;
            self.done(Some(upload.mbps), &upload.probes);
            std::thread::sleep(plan.gap);
            rounds.push(Round {
                idle,
                download,
                upload,
            });
        }
        Ok(rounds)
    }
}

/// Text from the network, safe to print on a terminal.
pub fn printable(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(200).collect()
}
