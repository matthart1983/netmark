//! Both ends in one process over loopback. Checks behaviour, never speed.

use netmark::net::client::{Client, Plan};
use netmark::net::live::{problem, Feed, Problem, Reading, Step};
use netmark::net::proto::{self, ClientMsg, Direction, Phase, ServerMsg};
use netmark::net::server::{Config, Log, Server};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, TcpStream, UdpSocket};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Running {
    port: u16,
    code: String,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<anyhow::Result<()>>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.thread.take().unwrap().join();
    }
}

fn server_with(idle_exit: Duration) -> Running {
    let s = Server::bind(Config {
        bind: Some(Ipv4Addr::LOCALHOST.into()),
        port: 0,
        allow_public: false,
        idle_exit,
        log: Log::Quiet,
    })
    .unwrap();
    let (port, code, stop) = (s.port(), s.code().to_string(), s.stop_flag());
    Running {
        port,
        code,
        stop,
        thread: Some(std::thread::spawn(move || s.run())),
    }
}

fn server() -> Running {
    server_with(Duration::from_secs(60))
}

fn short(rounds: u32) -> Plan {
    let ms = Duration::from_millis;
    Plan {
        warmup: ms(100),
        measure: ms(300),
        idle: ms(300),
        gap: ms(20),
        ..Plan::new(rounds, 4)
    }
}

fn connect(s: &Running) -> anyhow::Result<Client> {
    Client::connect("127.0.0.1", s.port, &s.code)
}

/// Retries while the server is still tidying up the last session.
fn connect_soon(s: &Running) -> Client {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match connect(s) {
            Ok(c) => return c,
            Err(e) if Instant::now() > deadline => panic!("server never freed up: {e:#}"),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

fn raw(s: &Running, kind: u8) -> TcpStream {
    let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut head = proto::MAGIC.to_vec();
    head.push(kind);
    c.write_all(&head).unwrap();
    c
}

/// A hand-driven control connection that has passed the code check.
fn raw_session(s: &Running) -> (TcpStream, proto::Token) {
    let mut c = raw(s, proto::KIND_CONTROL);
    c.read_exact(&mut [0u8; 8]).unwrap();
    proto::send(
        &mut c,
        &ClientMsg::Hello {
            code: s.code.clone(),
        },
    )
    .unwrap();
    let ServerMsg::Welcome { token, .. } = proto::recv(&mut c).unwrap() else {
        panic!("no welcome")
    };
    (c, proto::unhex(&token).unwrap())
}

#[test]
fn full_run_then_a_second_client() {
    let s = server();
    for _ in 0..2 {
        let mut c = connect_soon(&s);
        let rounds = c.run(&short(2), |_, _| {}).unwrap();
        assert_eq!(rounds.len(), 2);
        for r in rounds {
            assert_eq!(r.idle.sent, 20);
            assert_eq!(r.download.probes.sent, 30);
            assert!(r.idle.rtt_ms.len() > 10);
            for t in [&r.download, &r.upload] {
                assert!(t.mbps > 1.0);
                let secs = t.receiver.measured_ns.unwrap() as f64 / 1e9;
                assert!((0.29..1.0).contains(&secs), "window was {secs}");
                assert!(
                    t.sender.received_bytes.is_none(),
                    "only receivers count bytes"
                );
            }
        }
    }
}

#[test]
fn wrong_code_is_refused_and_slows_guessing() {
    let s = server();
    let try_code = |code: &str| match Client::connect("127.0.0.1", s.port, code) {
        Ok(_) => panic!("accepted {code}"),
        Err(e) => format!("{e:#}"),
    };
    let wrong = if s.code.starts_with('0') {
        "1111-1111"
    } else {
        "0000-0000"
    };
    assert!(try_code(wrong).contains("wrong code"));
    // Even the right code waits, or guessing would not be slowed.
    assert!(try_code(&s.code).contains("wait a second"));
    std::thread::sleep(Duration::from_millis(1100));
    assert!(try_code("").contains("wrong code"));
    std::thread::sleep(Duration::from_millis(1100));
    connect(&s).unwrap();
}

#[test]
fn one_client_at_a_time_and_a_vanished_client_frees_the_slot() {
    let s = server();
    let first = connect(&s).unwrap();
    let e = format!("{:#}", connect(&s).err().unwrap());
    assert!(e.contains("busy"), "{e}");
    drop(first);
    connect_soon(&s);
}

#[test]
fn client_that_dies_mid_transfer_frees_the_slot() {
    let s = server();
    let (mut c, token) = raw_session(&s);
    let phase = Phase {
        id: 1,
        direction: Direction::Download,
        streams: 1,
        warmup_ms: 0,
        measure_ms: 1000,
    };
    proto::send(&mut c, &ClientMsg::Start(phase)).unwrap();
    assert!(matches!(proto::recv(&mut c).unwrap(), ServerMsg::Ready));
    let mut d = raw(&s, proto::KIND_DATA);
    d.write_all(&token).unwrap();
    d.write_all(&1u32.to_be_bytes()).unwrap();
    assert!(matches!(proto::recv(&mut c).unwrap(), ServerMsg::Go));
    drop((c, d));
    connect_soon(&s);
}

#[test]
fn hostile_input_does_not_stop_the_server() {
    let s = server();
    // Not our protocol at all.
    let mut c = TcpStream::connect(("127.0.0.1", s.port)).unwrap();
    c.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    assert_eq!(
        c.read(&mut [0u8; 64]).unwrap_or(0),
        0,
        "strangers get no reply"
    );
    // A 4 GiB message announced before the code was given.
    let mut c = raw(&s, proto::KIND_CONTROL);
    c.read_exact(&mut [0u8; 8]).unwrap();
    c.write_all(&[0xff; 64]).unwrap();
    assert_eq!(c.read(&mut [0u8; 64]).unwrap_or(0), 0);
    // A data connection with a made-up token.
    let mut c = raw(&s, proto::KIND_DATA);
    c.write_all(&[0; 20]).unwrap();
    assert_eq!(c.read(&mut [0u8; 64]).unwrap_or(0), 0);
    connect(&s).unwrap();
}

#[test]
fn server_enforces_its_own_limits() {
    let ok = Phase {
        id: 1,
        direction: Direction::Download,
        streams: 1,
        warmup_ms: 0,
        measure_ms: 100,
    };
    for bad in [
        Phase { streams: 200, ..ok },
        Phase {
            measure_ms: 3_600_000,
            ..ok
        },
        Phase { id: 0, ..ok },
    ] {
        let s = server();
        let (mut c, _) = raw_session(&s);
        proto::send(&mut c, &ClientMsg::Start(bad)).unwrap();
        assert!(
            matches!(proto::recv(&mut c).unwrap(), ServerMsg::Error { .. }),
            "{bad:?}"
        );
    }
}

#[test]
fn udp_answers_only_an_approved_session_and_never_grows() {
    let s = server();
    let u = UdpSocket::bind("127.0.0.1:0").unwrap();
    u.connect(("127.0.0.1", s.port)).unwrap();
    u.set_read_timeout(Some(Duration::from_millis(300)))
        .unwrap();
    let mut buf = [0u8; 2048];
    let _ = u.send(&proto::probe(&[0; 16], 1));
    assert!(u.recv(&mut buf).is_err(), "answered with no session");

    let (_c, token) = raw_session(&s);
    let good = proto::probe(&token, 7);
    let mut long = good.to_vec();
    long.extend_from_slice(&[0; 900]);
    for bad in [&proto::probe(&[0; 16], 1)[..], &good[..40], &long[..]] {
        let _ = u.send(bad);
        assert!(
            u.recv(&mut buf).is_err(),
            "answered a {}-byte bad probe",
            bad.len()
        );
    }
    u.send(&good).unwrap();
    let n = u.recv(&mut buf).unwrap();
    assert_eq!(&buf[..n], &good[..]);
}

#[test]
fn idle_server_exits() {
    let mut s = server_with(Duration::from_millis(200));
    let t = s.thread.take().unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !t.is_finished() {
        assert!(Instant::now() < deadline, "still running");
        std::thread::sleep(Duration::from_millis(20));
    }
    s.thread = Some(t);
}

#[test]
fn live_readings_agree_with_the_result() {
    let s = server();
    let mut c = connect(&s).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    c.feed = Feed(Some(tx));
    let rounds = c.run(&short(1), |_, _| {}).unwrap();
    drop(c);
    let (mut steps, mut speeds, mut echoes, mut done) = (vec![], vec![0], 0, vec![]);
    for r in rx {
        match r {
            Reading::Step { step, .. } => {
                steps.push(step);
                speeds.push(0);
            }
            Reading::Speed { bytes, over, .. } => {
                assert!(over > Duration::ZERO);
                *speeds.last_mut().unwrap() += bytes;
            }
            Reading::Delay { .. } => echoes += 1,
            Reading::Done { mbps, .. } => done.push(mbps),
            _ => {}
        }
    }
    let both = [Direction::Download, Direction::Upload].map(Step::Transfer);
    assert_eq!(steps, [Step::Idle, both[0], both[1]]);
    // The upload is counted on the far side and sent back while it runs.
    assert!(speeds[2] > 0 && speeds[3] > 0, "{speeds:?}");
    assert!(echoes > 30, "{echoes}");
    let r = &rounds[0];
    assert_eq!(done, [None, Some(r.download.mbps), Some(r.upload.mbps)]);
}

#[test]
fn a_screen_can_tell_the_problems_apart() {
    let why = |r: anyhow::Result<Client>| problem(&r.err().unwrap(), false);
    let s = server();
    let first = connect(&s).unwrap();
    assert_eq!(why(connect(&s)), Some(Problem::Busy));
    drop(first);
    drop(connect_soon(&s));
    let wrong = if s.code.starts_with('0') {
        "1111-1111"
    } else {
        "0000-0000"
    };
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        why(Client::connect("127.0.0.1", s.port, wrong)),
        Some(Problem::WrongCode)
    );
    assert_eq!(why(connect(&s)), Some(Problem::TooSoon));
    let port = s.port;
    drop(s);
    let gone = Client::connect("127.0.0.1", port, "1");
    assert_eq!(why(gone), Some(Problem::NothingListening));
}

#[test]
fn a_server_killed_mid_test_is_reported_as_lost() {
    struct Kill(std::process::Child);
    impl Drop for Kill {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut served = Command::new(env!("CARGO_BIN_EXE_netmark"))
        .args(["serve", "--bind", "127.0.0.1", "--port", "0"])
        .env("NETMARK_ALLOW_DEBUG", "1")
        .stdout(Stdio::piped())
        .spawn()
        .map(Kill)
        .unwrap();
    let after = |text: &str, flag: &str| {
        let mut words = text.split_whitespace().skip_while(|w| *w != flag);
        words.nth(1).map(str::to_string)
    };
    let (mut port, mut code) = (None, None);
    // Kept open: the server prints more after these lines.
    let mut out = BufReader::new(served.0.stdout.take().unwrap()).lines();
    for line in out.by_ref() {
        let line = line.unwrap();
        (port, code) = (after(&line, "--port"), after(&line, "--code"));
        if code.is_some() {
            break;
        }
    }
    let port = port.unwrap().parse().unwrap();
    let mut c = Client::connect("127.0.0.1", port, &code.unwrap()).unwrap();
    let plan = Plan {
        measure: Duration::from_secs(5),
        ..short(1)
    };
    let killer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1200));
        drop(served);
    });
    let began = Instant::now();
    let e = c.run(&plan, |_, _| {}).expect_err("it went on alone");
    killer.join().unwrap();
    assert_eq!(problem(&e, true), Some(Problem::Lost), "{e:#}");
    let took = began.elapsed();
    assert!(took < Duration::from_millis(2500), "took {took:?}");
}

#[test]
fn options_can_come_before_or_after_the_command() {
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_netmark"))
            .args(args)
            .env("NETMARK_ALLOW_DEBUG", "1")
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    // The address can't be bound, so a command that was understood fails there.
    for args in [
        ["--plain", "serve", "--bind", "192.0.2.1"],
        ["serve", "--plain", "--bind", "192.0.2.1"],
    ] {
        let said = run(&args);
        assert!(said.starts_with("netmark: "), "{args:?}: {said}");
    }
    for args in [
        &["10.0.0.1", "serve"][..],
        &["--quick", "serve"],
        &["--port", "9000", "self-check"],
    ] {
        let said = run(args);
        assert!(said.contains("don't go with a command"), "{args:?}: {said}");
    }
}
