//! One test from options to saved file. The plain and full-screen versions
//! share it, so both run the same test and save the same result.

use crate::host::{self, CpuTicks, Link, LinkKind, Note, System};
use crate::net::client::{Client, Plan, Round};
use crate::net::live::{Failure, Feed, Problem};
use crate::net::proto;
use crate::net::server::{Config, Log, Server};
use crate::net::DEFAULT_PORT;
use crate::report::{End, Report};
use anyhow::{bail, Context, Result};
use jiff::ZonedDateTime;
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// A server with no client stops after this.
pub const IDLE_EXIT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone)]
pub struct Options {
    pub host: String,
    pub port: u16,
    pub code: String,
    pub quick: bool,
    pub careful: bool,
    pub single: bool,
    pub save: bool,
}

/// What is known about a test before it starts.
#[derive(Debug, Clone)]
pub struct Setup {
    pub plan: Plan,
    pub mode: &'static str,
    pub public: bool,
    pub local: End,
    pub remote: End,
}

impl Setup {
    /// The slower negotiated speed, if either end knows one.
    pub fn link_mbps(&self) -> Option<u32> {
        let links = [&self.local.link, &self.remote.link];
        links.iter().filter_map(|l| l.speed_mbps).min()
    }
}

/// How to wait for the other machine.
#[derive(Debug, Clone, Copy)]
pub struct Listen {
    pub port: u16,
    pub bind: Option<IpAddr>,
    pub allow_public: bool,
}

/// A server, and the addresses the other machine can try.
pub fn listen(l: Listen, log: Log) -> Result<(Server, Vec<(IpAddr, LinkKind)>)> {
    let server = Server::bind(Config {
        bind: l.bind,
        port: l.port,
        allow_public: l.allow_public,
        idle_exit: IDLE_EXIT,
        log,
    })?;
    let mut addrs: Vec<(IpAddr, LinkKind)> = match l.bind {
        Some(ip) => vec![(ip, LinkKind::Unknown)],
        None => if_addrs::get_if_addrs()
            .context("could not list this machine's addresses")?
            .iter()
            .map(if_addrs::Interface::ip)
            .filter(|ip| {
                ip.is_ipv4()
                    && !ip.is_loopback()
                    && (l.allow_public || proto::is_local_network(*ip))
            })
            .map(|ip| (ip, host::link_for(ip).kind))
            .collect(),
    };
    // Container bridges are rarely the address the other machine can reach.
    if addrs.iter().any(|a| a.1 != LinkKind::Virtual) {
        addrs.retain(|a| a.1 != LinkKind::Virtual);
    }
    Ok((server, addrs))
}

/// ` --port N`, when it is not the usual one.
pub fn port_arg(server: &Server) -> String {
    match server.port() {
        DEFAULT_PORT => String::new(),
        port => format!(" --port {port}"),
    }
}

pub fn connect(o: &Options) -> Result<(Client, Setup)> {
    let client = Client::connect(&o.host, o.port, &o.code)?;
    if client.is_same_machine() {
        bail!(Failure::new(
            Problem::SameMachine,
            "that address is this same machine, so no network is involved. Try `netmark self-check`."
        ));
    }
    let public = !proto::is_local_network(client.peer_ip());
    let (rounds, mode) = match (o.quick || (public && !o.careful), o.careful) {
        (true, _) => (3, "quick"),
        (_, true) => (10, "careful"),
        _ => (5, "default"),
    };
    let setup = Setup {
        plan: Plan::new(rounds, if o.single { 1 } else { 4 }),
        mode,
        public,
        local: End {
            system: System::read(),
            link: client.local_link.clone(),
        },
        remote: End {
            system: client.remote_system.clone(),
            link: client.remote_link.clone(),
        },
    };
    Ok((client, setup))
}

/// Things worth knowing before the test. Takes a second to see how busy we are.
pub fn notes(setup: &Setup) -> Vec<Note> {
    let any = |k: LinkKind| {
        [&setup.local.link, &setup.remote.link]
            .iter()
            .any(|l| l.kind == k)
    };
    let mut notes = host::power_warnings();
    if any(LinkKind::Wifi) {
        notes.push(Note::new(
            "Wi-Fi",
            "Wi-Fi is in the path, so expect results to vary.",
        ));
    }
    if any(LinkKind::Vpn) {
        notes.push(Note::new(
            "VPN",
            "A VPN is in the path, so this measures the VPN too.",
        ));
    }
    let before = CpuTicks::now();
    std::thread::sleep(Duration::from_secs(1));
    if let Some((_, all)) = CpuTicks::now().busy_since(&before).filter(|b| b.1 > 0.10) {
        notes.push(Note::new(
            "busy",
            format!(
                "This machine was already {:.0}% busy before the test.",
                all * 100.0
            ),
        ));
    }
    notes
}

pub fn report(
    setup: Setup,
    single: bool,
    started: &ZonedDateTime,
    rounds: &[Round],
    notes: Vec<Note>,
) -> Result<Report> {
    Report::new(
        if single {
            "net.lan_single/1"
        } else {
            "net.lan/1"
        },
        setup.mode,
        started.timestamp().to_string(),
        &setup.plan,
        rounds,
        setup.local,
        setup.remote,
        notes,
    )
    .context("no results to report")
}

/// Writes the result in this folder. Never overwrites, and never follows a
/// link someone left there.
pub fn save(report: &Report, started: &ZonedDateTime) -> (PathBuf, std::io::Result<()>) {
    let path = PathBuf::from(started.strftime("net-%Y-%m-%d-%H%M%S.json").to_string());
    let saved = serde_json::to_string_pretty(report)
        .map_err(std::io::Error::other)
        .and_then(|json| writeln!(std::fs::File::create_new(&path)?, "{json}"));
    (path, saved)
}

pub fn self_check_plan() -> Plan {
    Plan {
        warmup: Duration::from_millis(500),
        measure: Duration::from_secs(1),
        idle: Duration::from_secs(1),
        gap: Duration::from_millis(200),
        ..Plan::new(3, 4)
    }
}

/// Both ends of a self-check are this machine.
pub fn self_check_setup() -> Setup {
    let end = || End {
        system: System::read(),
        link: Link {
            kind: LinkKind::Loopback,
            ..Link::default()
        },
    };
    Setup {
        plan: self_check_plan(),
        mode: "quick",
        public: false,
        local: end(),
        remote: end(),
    }
}

/// Both ends on this machine, over loopback.
pub fn self_check(feed: Feed, progress: impl FnMut(u32, &str)) -> Result<Report> {
    let Setup {
        plan,
        local,
        remote,
        ..
    } = self_check_setup();
    let server = Server::bind(Config {
        bind: Some(Ipv4Addr::LOCALHOST.into()),
        port: 0,
        allow_public: false,
        idle_exit: Duration::from_secs(60),
        log: Log::Quiet,
    })?;
    let (code, port, stop) = (server.code().to_string(), server.port(), server.stop_flag());
    let running = std::thread::spawn(move || server.run());
    let result = (|| {
        let mut client = Client::connect("127.0.0.1", port, &code)?;
        client.feed = feed;
        let started = ZonedDateTime::now().timestamp().to_string();
        let rounds = client.run(&plan, progress)?;
        Report::new(
            "net.self_check/1",
            "quick",
            started,
            &plan,
            &rounds,
            local,
            remote,
            host::power_warnings(),
        )
        .context("no results to report")
    })();
    stop.store(true, Ordering::Relaxed);
    let _ = running.join();
    result
}
