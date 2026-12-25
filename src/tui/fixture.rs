//! Made-up runs for the screen tests. The figures are the design's examples.

use super::result::Finished;
use crate::host::{Link, LinkKind, Note, System};
use crate::net::client::Plan;
use crate::net::proto::EndReport;
use crate::report::{Delay, End, Limit, Params, Report, Speed, Verdict};
use crate::session::Setup;
use crate::stats::Summary;

fn system(cpu: &str, cpus: usize) -> System {
    System {
        os: "linux".into(),
        arch: "x86_64".into(),
        kernel: Some("6.12.9-200.fc41.x86_64".into()),
        cpu_model: Some(cpu.into()),
        cpus,
        tcp_congestion: Some("cubic".into()),
    }
}
fn ends(kind: LinkKind, speed: Option<u32>) -> (End, End) {
    let link = Link {
        kind,
        speed_mbps: speed,
        mtu: Some(1500),
    };
    (
        End {
            system: system("AMD Ryzen 7 5700X 8-Core Processor", 8),
            link: link.clone(),
        },
        End {
            system: system("Intel(R) N100", 4),
            link,
        },
    )
}

pub fn setup() -> Setup {
    let (local, remote) = ends(LinkKind::Virtual, None);
    Setup {
        plan: Plan::new(5, 4),
        mode: "default",
        public: false,
        local,
        remote,
    }
}
pub fn wired() -> Setup {
    let (local, remote) = ends(LinkKind::Wired, Some(1000));
    Setup {
        local,
        remote,
        ..setup()
    }
}

fn delay(ms: &[f64], p99: Option<f64>, max: f64, jitter: f64) -> Option<Delay> {
    Some(Delay {
        summary: Summary::new("ms", false, ms)?,
        p99_ms: p99,
        max_ms: max,
        jitter_ms: Some(jitter),
        probes_sent: 1000,
        probes_lost: 0,
        probes_sent_late: 0,
    })
}
/// core, test, thread, all, in percent, for each round.
fn load(rounds: &[[u32; 4]]) -> Vec<EndReport> {
    let of = |v: u32| Some(f64::from(v) / 100.0);
    let one = |r: &[u32; 4]| EndReport {
        retransmits: Some(0),
        segments_sent: Some(1000),
        busiest_cpu: of(r[0]),
        busiest_cpu_ours: of(r[1]),
        busiest_thread: of(r[2]),
        all_cpus: of(r[3]),
        ..EndReport::default()
    };
    rounds.iter().map(one).collect()
}
const OURS: [[u32; 4]; 3] = [[14, 11, 9, 4], [13, 11, 9, 3], [15, 11, 9, 4]];
const THEIRS: [[u32; 4]; 3] = [[22, 18, 15, 9], [23, 18, 15, 9], [22, 17, 15, 9]];

pub fn limit(verdict: Verdict, text: &str, evidence: &str) -> Limit {
    Limit {
        verdict,
        text: text.into(),
        evidence: evidence.into(),
    }
}
pub fn speed(mbps: &[f64], delay: Option<Delay>, limit: Limit, sent: usize, lost: usize) -> Speed {
    let n = mbps.len();
    let cycle = |r: [[u32; 4]; 3]| load(&(0..n).map(|i| r[i % 3]).collect::<Vec<_>>());
    Speed {
        summary: Summary::new("Mbit/s", true, mbps).unwrap(),
        retransmit_share: Some(0.0),
        delay_when_busy: delay,
        probes_lost: lost,
        probes_sent: sent,
        limit,
        sender: cycle(THEIRS),
        receiver: cycle(OURS),
    }
}

fn finish(
    rounds: u32,
    ends: (End, End),
    idle: Option<Delay>,
    down: Speed,
    mut up: Speed,
) -> Finished {
    // Uploading, this machine is the sender.
    std::mem::swap(&mut up.sender, &mut up.receiver);
    Finished {
        report: Report {
            schema_version: 1,
            netmark_version: "0.1.0",
            test: "net.lan/1",
            started: "2026-12-25T08:12:04Z".into(),
            mode: if rounds == 3 { "quick" } else { "default" },
            params: Params {
                rounds,
                streams: 4,
                warmup_s: 2.0,
                measure_s: 5.0,
                idle_s: 3.0,
                probe_bytes: 64,
                probe_interval_ms: 10.0,
            },
            local: ends.0,
            remote: ends.1,
            warnings: vec![],
            idle_delay: idle,
            idle_probes_sent: 290 * rounds as usize,
            idle_probes_lost: 0,
            download: down,
            upload: up,
        },
        when: "25 Dec 2026 08:12".into(),
        saved: Some(Ok("net-2026-12-25-081204.json".into())),
        port: 28470,
        run: 1,
        before: None,
    }
}

/// The real sample: 100 Mbit/s and 20 ms, in quick mode.
pub fn slower_link() -> Finished {
    let why = || {
        limit(
            Verdict::SlowerLinkInPath,
            "a 100 Mbit/s link somewhere between the two machines.",
            "steady at 100% of what a 100 Mbit/s link can carry",
        )
    };
    finish(
        3,
        ends(LinkKind::Virtual, None),
        delay(&[20.1; 3], None, 20.4, 0.1),
        speed(
            &[94.1; 3],
            delay(&[31.3, 32.2, 32.0], Some(34.3), 40.0, 0.5),
            why(),
            1500,
            0,
        ),
        speed(
            &[94.0; 3],
            delay(&[31.4, 32.1, 31.8], Some(34.1), 40.0, 0.5),
            why(),
            1500,
            0,
        ),
    )
}

/// Download disagrees and slows down; upload is a tenth of it.
pub fn uneven() -> Finished {
    let mut f = finish(
        5,
        ends(LinkKind::Virtual, None),
        delay(&[4.1; 5], Some(6.2), 9.0, 0.2),
        speed(
            &[941.0, 938.0, 912.0, 905.0, 655.0],
            delay(&[96.2; 5], Some(164.0), 180.0, 3.0),
            limit(
                Verdict::CpuCore,
                "one CPU core on the sending machine.",
                "busiest core 100% busy, busiest test thread 61%",
            ),
            2500,
            20,
        ),
        speed(
            &[84.2, 86.0, 88.4, 90.0, 91.0],
            delay(&[31.5; 5], Some(52.0), 80.0, 2.0),
            limit(
                Verdict::PacketLoss,
                "the network path. Packets were lost and sent again.",
                "0.50% of segments sent again",
            ),
            2500,
            11,
        ),
    );
    f.report.upload.retransmit_share = Some(0.005);
    for e in &mut f.report.download.sender {
        (e.busiest_cpu, e.busiest_cpu_ours, e.busiest_thread) = (Some(1.0), Some(1.0), Some(0.61));
    }
    f
}

/// The slow link again, after someone swapped the cable.
pub fn again() -> Finished {
    let why = || {
        limit(
            Verdict::SlowerLinkInPath,
            "a 1 Gbit/s link somewhere between the two machines.",
            "steady at 100% of what a 1000 Mbit/s link can carry",
        )
    };
    let busy = || delay(&[11.3; 3], Some(12.0), 13.0, 0.5);
    let mut f = finish(
        3,
        ends(LinkKind::Virtual, None),
        delay(&[0.71; 3], None, 0.9, 0.1),
        speed(&[941.0; 3], busy(), why(), 1500, 0),
        speed(&[941.0; 3], busy(), why(), 1500, 0),
    );
    f.run = 2;
    f.before = slower_link().past();
    f
}

/// Both at the link's speed, except that download claims to be above it.
pub fn wrong() -> Finished {
    let mut f = finish(
        5,
        ends(LinkKind::Wired, Some(1000)),
        delay(&[0.41; 5], Some(0.52), 0.9, 0.02),
        speed(
            &[1370.0, 1375.0, 1380.0, 1390.0, 1400.0],
            delay(&[0.63; 5], Some(0.91), 2.0, 0.1),
            limit(
                Verdict::FasterThanLink,
                "not known.",
                "138% of the negotiated 1000 Mbit/s",
            ),
            2500,
            0,
        ),
        speed(
            &[940.0, 941.0, 941.0, 941.0, 941.0],
            delay(&[0.66; 5], Some(0.94), 2.0, 0.1),
            limit(
                Verdict::LinkSpeed,
                "the 1 Gbit/s link. This is as fast as it goes.",
                "94% of the negotiated 1000 Mbit/s",
            ),
            2500,
            0,
        ),
    );
    f.report.warnings = vec![Note::new("do not trust", "x")];
    f
}

/// Ten rounds, as `--careful` runs.
pub fn careful() -> Finished {
    let mut f = plain(941.0, 940.0);
    for s in [&mut f.report.download, &mut f.report.upload] {
        s.summary = Summary::new("Mbit/s", true, &[s.summary.median; 10]).unwrap();
        s.sender = [s.sender.clone(), s.sender.clone()].concat();
        s.receiver = [s.receiver.clone(), s.receiver.clone()].concat();
    }
    f.report.params.rounds = 10;
    f
}

/// Any speeds, with a delay that does not rise.
pub fn plain(down: f64, up: f64) -> Finished {
    let none = || {
        limit(
            Verdict::NotKnown,
            "not known. We could not tell.",
            "no rule matched",
        )
    };
    finish(
        5,
        ends(LinkKind::Wifi, None),
        delay(&[0.05; 5], Some(0.061), 0.2, 0.01),
        speed(
            &[down; 5],
            delay(&[0.05; 5], Some(0.07), 0.2, 0.01),
            none(),
            2500,
            0,
        ),
        speed(
            &[up; 5],
            delay(&[620.0; 5], Some(1800.0), 2000.0, 9.0),
            none(),
            2500,
            0,
        ),
    )
}
