//! `netmark serve`: one client at a time, on this terminal, until idle.

use super::proto::{self, ClientMsg, Direction, Phase, ServerMsg, Token};
use super::{probe, transfer};
use crate::host::{self, System};
use anyhow::{anyhow, bail, Context, Result};
use socket2::{Domain, Protocol, SockAddr, Socket, Type};
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);
/// A client silent this long between steps has gone.
const SESSION_IDLE: Duration = Duration::from_secs(30);
const SESSION_MAX: Duration = Duration::from_secs(15 * 60);
const STREAMS_TIMEOUT: Duration = Duration::from_secs(10);
/// After a wrong code, every new attempt is refused for this long.
const WRONG_CODE_PAUSE: Duration = Duration::from_secs(1);
const MAX_HANDSHAKES: usize = 32;

#[derive(Debug, Clone)]
pub struct Config {
    /// `None` listens on every address.
    pub bind: Option<IpAddr>,
    pub port: u16,
    pub allow_public: bool,
    pub idle_exit: Duration,
    pub log: Log,
}

/// What the server does with news about itself.
#[derive(Debug, Clone)]
pub enum Log {
    Quiet,
    Print,
    Send(mpsc::Sender<News>),
}

#[derive(Debug, Clone)]
pub enum News {
    Refused(IpAddr),
    Testing(IpAddr),
    /// A transfer started, or (`None`) ended.
    Phase(Option<Direction>),
    Finished(IpAddr),
    EndedEarly(IpAddr, String),
}

struct Active {
    token: Token,
    peer: IpAddr,
    phase: u32,
    streams: SyncSender<TcpStream>,
}

struct Shared {
    config: Config,
    code: String,
    active: Mutex<Option<Active>>,
    wrong_code_at: Mutex<Option<Instant>>,
    last_used: Mutex<Instant>,
    handshakes: AtomicUsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct Server {
    listener: TcpListener,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
}

fn listen(addr: SocketAddr) -> std::io::Result<TcpListener> {
    let s = Socket::new(Domain::for_address(addr), Type::STREAM, Some(Protocol::TCP))?;
    if addr.ip() == IpAddr::V6(Ipv6Addr::UNSPECIFIED) {
        s.set_only_v6(false)?;
    }
    // Unix only: lets a restart reuse a port whose old connections are closing.
    s.set_reuse_address(true)?;
    s.bind(&SockAddr::from(addr))?;
    s.listen(64)?;
    s.set_nonblocking(true)?;
    Ok(s.into())
}

impl Server {
    pub fn bind(config: Config) -> Result<Self> {
        let port = config.port;
        let listener = match config.bind {
            Some(ip) => listen((ip, port).into()),
            None => listen((Ipv6Addr::UNSPECIFIED, port).into()).or_else(|e| match e.kind() {
                ErrorKind::AddrInUse => Err(e),
                // No IPv6 on this machine.
                _ => listen((Ipv4Addr::UNSPECIFIED, port).into()),
            }),
        }
        .with_context(|| format!("could not listen on port {port}"))?;
        Ok(Self {
            listener,
            stop: Arc::default(),
            shared: Arc::new(Shared {
                config,
                code: proto::new_code()?,
                active: Mutex::new(None),
                wrong_code_at: Mutex::new(None),
                last_used: Mutex::new(Instant::now()),
                handshakes: AtomicUsize::new(0),
            }),
        })
    }

    pub fn code(&self) -> &str {
        &self.shared.code
    }

    pub fn port(&self) -> u16 {
        self.listener
            .local_addr()
            .map_or(self.shared.config.port, |a| a.port())
    }

    /// Set to true to make `run` return.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    /// Serves until idle for `idle_exit` or told to stop.
    pub fn run(self) -> Result<()> {
        while !self.stop.load(Relaxed) {
            match self.listener.accept() {
                Ok((stream, from)) => self.shared.clone().accept(stream, from.ip().to_canonical()),
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    let quiet_for = lock(&self.shared.last_used).elapsed();
                    if lock(&self.shared.active).is_none()
                        && quiet_for >= self.shared.config.idle_exit
                    {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                // One failed accept, such as a client that already left.
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
        Ok(())
    }
}

impl Shared {
    fn accept(self: Arc<Self>, stream: TcpStream, peer: IpAddr) {
        if !self.config.allow_public && !proto::is_local_network(peer) {
            self.say(News::Refused(peer));
            return;
        }
        if self.handshakes.fetch_add(1, Relaxed) >= MAX_HANDSHAKES {
            self.handshakes.fetch_sub(1, Relaxed);
            return;
        }
        std::thread::spawn(move || {
            let greeted = greet(stream);
            // Control connections stop counting once greeted: a session is
            // limited by the single slot instead.
            self.handshakes.fetch_sub(1, Relaxed);
            let Ok((kind, stream)) = greeted else { return };
            match kind {
                proto::KIND_CONTROL => {
                    if let Err(e) = self.control(stream, peer) {
                        self.say(News::EndedEarly(peer, format!("{e:#}")));
                    }
                }
                proto::KIND_DATA => {
                    let _ = self.data(stream, peer);
                }
                _ => {}
            }
        });
    }

    fn say(&self, news: News) {
        match &self.config.log {
            Log::Quiet => {}
            Log::Send(tx) => drop(tx.send(news)),
            Log::Print => match news {
                News::Refused(peer) => println!(
                    "Refused {peer}: not a private address. Use --allow-public to accept it."
                ),
                News::Testing(peer) => println!("Testing with {peer}"),
                News::Finished(peer) => println!("Finished with {peer}"),
                News::EndedEarly(peer, why) => println!("Session with {peer} ended early: {why}"),
                News::Phase(_) => {}
            },
        }
    }

    /// Hands a data connection to the phase that is waiting for it.
    fn data(&self, mut stream: TcpStream, peer: IpAddr) -> Result<()> {
        let mut head = [0u8; 20];
        stream.read_exact(&mut head)?;
        let phase = u32::from_be_bytes(head[16..].try_into()?);
        if let Some(a) = lock(&self.active).as_ref() {
            if a.peer == peer && a.phase == phase && proto::same(&a.token, &head[..16]) {
                // Full means more connections than the phase asked for.
                let _ = a.streams.try_send(stream);
            }
        }
        Ok(())
    }

    fn check_code(&self, code: &str) -> std::result::Result<(), &'static str> {
        let mut wrong_at = lock(&self.wrong_code_at);
        if wrong_at.is_some_and(|t| t.elapsed() < WRONG_CODE_PAUSE) {
            return Err(proto::TOO_SOON);
        }
        let (given, ours) = (proto::code_digits(code), proto::code_digits(&self.code));
        if proto::same(given.as_bytes(), ours.as_bytes()) {
            return Ok(());
        }
        *wrong_at = Some(Instant::now());
        Err(proto::WRONG_CODE)
    }

    fn control(&self, mut c: TcpStream, peer: IpAddr) -> Result<()> {
        let refuse = |c: &mut TcpStream, why: &str| -> Result<()> {
            let _ = proto::send(
                c,
                &ServerMsg::Error {
                    message: why.into(),
                },
            );
            bail!("{why}")
        };
        let ClientMsg::Hello { code } = proto::recv(&mut c)? else {
            return refuse(&mut c, "expected a hello");
        };
        if let Err(why) = self.check_code(&code) {
            return refuse(&mut c, why);
        }

        let token: Token = proto::random()?;
        let (tx, rx) = mpsc::sync_channel(proto::MAX_STREAMS.into());
        {
            let mut slot = lock(&self.active);
            if slot.is_some() {
                drop(slot);
                return refuse(&mut c, proto::BUSY);
            }
            *slot = Some(Active {
                token,
                peer,
                phase: 0,
                streams: tx,
            });
        }
        // Frees the slot however this function ends.
        struct Release<'a>(&'a Shared);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                *lock(&self.0.active) = None;
                *lock(&self.0.last_used) = Instant::now();
            }
        }
        let _release = Release(self);

        // UDP is open only while an approved client is connected, and on the
        // address that client used, so replies come from where it expects.
        let mut local = c.local_addr()?;
        local.set_ip(local.ip().to_canonical());
        let udp = UdpSocket::bind(local).context("could not open the UDP port")?;

        self.say(News::Testing(peer));
        proto::send(
            &mut c,
            &ServerMsg::Welcome {
                token: proto::hex(&token),
                system: System::read(),
                link: host::link_for(local.ip()),
            },
        )?;
        c.set_read_timeout(Some(SESSION_IDLE))?;

        let stop = AtomicBool::new(false);
        let result = std::thread::scope(|s| {
            s.spawn(|| probe::echo(&udp, &token, peer, &stop));
            let r = self.phases(&mut c, &rx);
            stop.store(true, Relaxed);
            r
        });
        if result.is_ok() {
            self.say(News::Finished(peer));
        }
        result
    }

    fn phases(&self, c: &mut TcpStream, rx: &Receiver<TcpStream>) -> Result<()> {
        let started = Instant::now();
        let mut last_id = 0;
        loop {
            // A clean close between phases is how a client says goodbye.
            if c.peek(&mut [0u8]).context("client went quiet")? == 0 {
                return Ok(());
            }
            let ClientMsg::Start(phase) = proto::recv(c)? else {
                bail!("expected a phase")
            };
            let allowed = phase.validate().and_then(|()| {
                if phase.id <= last_id {
                    bail!("phase numbers must increase");
                }
                if started.elapsed() > SESSION_MAX {
                    bail!("this session has run too long");
                }
                Ok(())
            });
            if let Err(e) = allowed {
                proto::send(
                    c,
                    &ServerMsg::Error {
                        message: e.to_string(),
                    },
                )?;
                return Err(e);
            }
            last_id = phase.id;
            match self.phase(c, rx, &phase) {
                Ok(report) => proto::send(c, &ServerMsg::Done(report))?,
                Err(e) => {
                    let _ = proto::send(
                        c,
                        &ServerMsg::Error {
                            message: e.to_string(),
                        },
                    );
                    return Err(e);
                }
            }
        }
    }

    fn phase(
        &self,
        c: &mut TcpStream,
        rx: &Receiver<TcpStream>,
        phase: &Phase,
    ) -> Result<proto::EndReport> {
        while rx.try_recv().is_ok() {}
        if let Some(a) = lock(&self.active).as_mut() {
            a.phase = phase.id;
        }
        proto::send(c, &ServerMsg::Ready)?;
        let deadline = Instant::now() + STREAMS_TIMEOUT;
        let mut streams = Vec::new();
        while streams.len() < phase.streams.into() {
            let left = deadline.saturating_duration_since(Instant::now());
            streams.push(
                rx.recv_timeout(left)
                    .map_err(|_| anyhow!("the client's connections did not arrive"))?,
            );
        }
        proto::send(c, &ServerMsg::Go)?;
        self.say(News::Phase(Some(phase.direction)));
        let result = match phase.direction {
            Direction::Download => Ok(transfer::send(streams, phase)),
            Direction::Upload => {
                let ms = |d: Duration| u32::try_from(d.as_millis()).unwrap_or(u32::MAX);
                let live = |s: transfer::Sample| {
                    let _ = proto::send(
                        c,
                        &ServerMsg::Live {
                            at_ms: ms(s.at),
                            over_ms: ms(s.over),
                            bytes: s.bytes,
                        },
                    );
                };
                transfer::receive(streams, phase, Some(live))
            }
        };
        self.say(News::Phase(None));
        result
    }
}

/// Reads the magic and connection kind, and answers with our own magic so an
/// older or newer client can say which versions disagree.
fn greet(mut stream: TcpStream) -> Result<(u8, TcpStream)> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_nodelay(true)?;
    let mut head = [0u8; 9];
    stream.read_exact(&mut head)?;
    if head[..7] != proto::MAGIC[..7] {
        bail!("not a netmark client");
    }
    if head[8] == proto::KIND_CONTROL {
        stream.write_all(&proto::MAGIC)?;
    }
    if head[7] != proto::MAGIC[7] {
        bail!("different protocol version");
    }
    Ok((head[8], stream))
}
