//! Turns raw rounds into the saved result and the printed report.

use crate::host::{Link, LinkKind, Note, System};
use crate::net::client::{Plan, Round, Transfer};
use crate::net::proto::EndReport;
use crate::stats::{self, Summary};
use serde::Serialize;
use std::fmt::Write;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize)]
pub struct Limit {
    pub verdict: Verdict,
    pub text: String,
    pub evidence: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    LinkSpeed,
    /// Above what the link says it can carry, so something is misreported.
    FasterThanLink,
    SlowerLinkInPath,
    CpuCore,
    PacketLoss,
    NotKnown,
}

#[derive(Debug, Clone, Serialize)]
pub struct Delay {
    /// Each repeat is that round's median.
    pub summary: Summary,
    /// From all rounds' probes together; absent below 1,000 samples.
    pub p99_ms: Option<f64>,
    pub max_ms: f64,
    pub jitter_ms: Option<f64>,
    pub probes_sent: usize,
    pub probes_lost: usize,
    pub probes_sent_late: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Speed {
    pub summary: Summary,
    /// Share of segments the sender had to send again. Linux senders only.
    pub retransmit_share: Option<f64>,
    pub delay_when_busy: Option<Delay>,
    pub probes_lost: usize,
    pub probes_sent: usize,
    pub limit: Limit,
    pub sender: Vec<EndReport>,
    pub receiver: Vec<EndReport>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Params {
    pub rounds: u32,
    pub streams: u8,
    pub warmup_s: f64,
    pub measure_s: f64,
    pub idle_s: f64,
    pub probe_bytes: usize,
    pub probe_interval_ms: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct End {
    pub system: System,
    pub link: Link,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub schema_version: u32,
    pub netmark_version: &'static str,
    pub test: &'static str,
    pub started: String,
    pub mode: &'static str,
    pub params: Params,
    pub local: End,
    pub remote: End,
    pub warnings: Vec<Note>,
    pub idle_delay: Option<Delay>,
    pub idle_probes_sent: usize,
    pub idle_probes_lost: usize,
    pub download: Speed,
    pub upload: Speed,
}

fn delay<'a>(
    rounds: impl Iterator<Item = &'a crate::net::probe::Probes>,
) -> (Option<Delay>, usize, usize) {
    let sets: Vec<_> = rounds.collect();
    let sent = sets.iter().map(|p| p.sent).sum();
    let lost = sets.iter().map(|p| p.lost()).sum();
    let late = sets.iter().map(|p| p.sent_late).sum();
    let all: Vec<f64> = sets.iter().flat_map(|p| p.rtt_ms.iter().copied()).collect();
    let medians: Vec<f64> = sets
        .iter()
        .filter_map(|p| stats::median(&p.rtt_ms))
        .collect();
    // Within a round only: the step between two rounds is not jitter.
    let steps: Vec<f64> = sets
        .iter()
        .flat_map(|p| p.rtt_ms.windows(2).map(|w| (w[1] - w[0]).abs()))
        .collect();
    let d = Summary::new("ms", false, &medians).map(|summary| Delay {
        summary,
        p99_ms: stats::percentile(&all, 0.99),
        max_ms: all.iter().copied().fold(0.0, f64::max),
        jitter_ms: (!steps.is_empty()).then(|| steps.iter().sum::<f64>() / steps.len() as f64),
        probes_sent: sent,
        probes_lost: lost,
        probes_sent_late: late,
    });
    (d, sent, lost)
}

/// Best possible TCP payload rate on Ethernet of `link` Mbit/s, for the MSS seen.
fn ceiling(link: f64, mss: u32) -> f64 {
    // Headers and options (52) plus Ethernet framing, preamble and gap (38).
    let mss = f64::from(mss.max(500));
    link * mss / (mss + 90.0)
}

fn top(reports: &[EndReport], f: impl Fn(&EndReport) -> Option<f64>) -> f64 {
    stats::median(&reports.iter().filter_map(f).collect::<Vec<_>>()).unwrap_or(0.0)
}

/// A full CPU that the test did not fill.
fn others_busy(e: &EndReport) -> bool {
    e.busiest_cpu.is_some_and(|c| c >= 0.95) && e.busiest_cpu_ours.is_none_or(|c| c < 0.95)
}

fn limit(
    speed: &Summary,
    retrans: Option<f64>,
    sender: &[EndReport],
    receiver: &[EndReport],
    links: [&Link; 2],
) -> Limit {
    let mbps = speed.median;
    if let Some(rate) = links.iter().filter_map(|l| l.speed_mbps).min() {
        if mbps > f64::from(rate) {
            return Limit {
                verdict: Verdict::FasterThanLink,
                text: format!(
                    "not known. It is faster than the {rate} Mbit/s link, which cannot be right."
                ),
                evidence: format!(
                    "{:.0}% of the negotiated {rate} Mbit/s",
                    mbps / f64::from(rate) * 100.0
                ),
            };
        }
        if mbps >= 0.9 * f64::from(rate) {
            return Limit {
                verdict: Verdict::LinkSpeed,
                text: format!("the {} link. This is as fast as it goes.", rate_name(rate)),
                evidence: format!(
                    "{:.0}% of the negotiated {rate} Mbit/s",
                    mbps / f64::from(rate) * 100.0
                ),
            };
        }
    }
    let any = |k: LinkKind| links.iter().any(|l| l.kind == k);
    let mss = sender.iter().filter_map(|s| s.mss).min();
    if let (Some(mss), false) = (mss, any(LinkKind::Wifi) || any(LinkKind::Loopback)) {
        for rate in [10u32, 100, 1000, 2500, 5000, 10_000] {
            let best = ceiling(rate.into(), mss);
            if mbps <= best * 1.005 && mbps >= best * 0.97 && speed.cov.is_none_or(|c| c < 0.02) {
                return Limit {
                    verdict: Verdict::SlowerLinkInPath,
                    text: format!(
                        "a {} link somewhere between the two machines.",
                        rate_name(rate)
                    ),
                    evidence: format!(
                        "steady at {:.0}% of what a {rate} Mbit/s link can carry",
                        mbps / best * 100.0
                    ),
                };
            }
        }
    }
    for (who, r) in [("sending", sender), ("receiving", receiver)] {
        let (thread, cpu) = (top(r, |e| e.busiest_thread), top(r, |e| e.busiest_cpu_ours));
        if thread >= 0.95 || cpu >= 0.95 {
            return Limit {
                verdict: Verdict::CpuCore,
                text: format!("one CPU core on the {who} machine."),
                evidence: format!(
                    "busiest core {:.0}% busy, busiest test thread {:.0}%",
                    cpu * 100.0,
                    thread * 100.0
                ),
            };
        }
    }
    if let Some(r) = retrans.filter(|r| *r >= 0.001) {
        return Limit {
            verdict: Verdict::PacketLoss,
            text: "the network path. Packets were lost and sent again.".into(),
            evidence: format!("{:.2}% of segments sent again", r * 100.0),
        };
    }
    let text = if any(LinkKind::Wifi) {
        "not known. Wi-Fi is in the path, so try again with a cable."
    } else if any(LinkKind::Vpn) {
        "not known. A VPN is in the path, so try again without it."
    } else if sender.iter().chain(receiver).any(others_busy) {
        "not known. Another program was keeping a CPU core busy, so close it and try again."
    } else {
        "not known. We could not tell."
    };
    Limit {
        verdict: Verdict::NotKnown,
        text: text.into(),
        evidence: "no rule matched".into(),
    }
}

fn speed<'a>(transfers: impl Iterator<Item = &'a Transfer>, links: [&Link; 2]) -> Option<Speed> {
    let t: Vec<_> = transfers.collect();
    let summary = Summary::new(
        "Mbit/s",
        true,
        &t.iter().map(|x| x.mbps).collect::<Vec<_>>(),
    )?;
    let sender: Vec<_> = t.iter().map(|x| x.sender.clone()).collect();
    let receiver: Vec<_> = t.iter().map(|x| x.receiver.clone()).collect();
    let sum = |f: fn(&EndReport) -> Option<u64>| sender.iter().map(f).sum::<Option<u64>>();
    let retransmit_share = match (sum(|s| s.retransmits), sum(|s| s.segments_sent)) {
        (Some(r), Some(s)) if s > 0 => Some(r as f64 / s as f64),
        _ => None,
    };
    let (delay_when_busy, probes_sent, probes_lost) = delay(t.iter().map(|x| &x.probes));
    let limit = limit(&summary, retransmit_share, &sender, &receiver, links);
    Some(Speed {
        summary,
        retransmit_share,
        delay_when_busy,
        probes_lost,
        probes_sent,
        limit,
        sender,
        receiver,
    })
}

impl Report {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        test: &'static str,
        mode: &'static str,
        started: String,
        plan: &Plan,
        rounds: &[Round],
        local: End,
        remote: End,
        mut warnings: Vec<Note>,
    ) -> Option<Self> {
        let links = [&local.link, &remote.link];
        let (idle_delay, idle_probes_sent, idle_probes_lost) =
            delay(rounds.iter().map(|r| &r.idle));
        let download = speed(rounds.iter().map(|r| &r.download), links)?;
        let upload = speed(rounds.iter().map(|r| &r.upload), links)?;
        if let Some(rate) = links.iter().filter_map(|l| l.speed_mbps).min() {
            for (name, s) in [("Download", &download), ("Upload", &upload)] {
                if s.summary.median > f64::from(rate) {
                    warnings.push(Note::new("do not trust", format!(
                        "{name} is faster than the {rate} Mbit/s link, which cannot be right. Do not trust it."
                    )));
                }
            }
        }
        if idle_delay.is_none() {
            warnings.push(Note::new(
                "no delay",
                "No delay results: no probe came back. The firewall may be blocking UDP on the same port.",
            ));
        }
        Some(Self {
            schema_version: SCHEMA_VERSION,
            netmark_version: env!("CARGO_PKG_VERSION"),
            test,
            started,
            mode,
            params: Params {
                rounds: plan.rounds,
                streams: plan.streams,
                warmup_s: plan.warmup.as_secs_f64(),
                measure_s: plan.measure.as_secs_f64(),
                idle_s: plan.idle.as_secs_f64(),
                probe_bytes: crate::net::proto::PROBE_LEN,
                probe_interval_ms: 10.0,
            },
            local,
            remote,
            warnings,
            idle_delay,
            idle_probes_sent,
            idle_probes_lost,
            download,
            upload,
        })
    }

    pub fn text(&self) -> String {
        let mut o = String::new();
        for w in &self.warnings {
            let _ = writeln!(o, "Note: {}", w.text);
        }
        if !self.warnings.is_empty() {
            o.push('\n');
        }
        for (name, what, s) in [
            ("Download", "To this machine.", &self.download),
            ("Upload", "From this machine.", &self.upload),
        ] {
            let _ = writeln!(o, "{}", headline(name, &s.summary, mbps));
            let _ = writeln!(
                o,
                "  {what} A 1 GB file takes {}.",
                seconds(8000.0 / s.summary.median)
            );
            if s.summary.worsened_steadily {
                let _ = writeln!(o, "  It slowed down as it ran.");
            }
            let _ = writeln!(o, "  Likely limited by: {}\n", s.limit.text);
        }
        if let Some(idle) = &self.idle_delay {
            let _ = writeln!(o, "{}", headline("Idle delay", &idle.summary, ms));
            let _ = writeln!(
                o,
                "  A round trip with nothing else running. {}\n",
                tail(idle)
            );
            for (name, s) in [
                ("Delay, downloading", &self.download),
                ("Delay, uploading", &self.upload),
            ] {
                let Some(d) = &s.delay_when_busy else {
                    continue;
                };
                let _ = writeln!(o, "{}", headline(name, &d.summary, ms));
                let added = d.summary.median - idle.summary.median;
                let what = if added > 0.0 {
                    format!("The transfer adds {} to every round trip.", ms(added))
                } else {
                    "The transfer adds no delay.".into()
                };
                let _ = writeln!(o, "  {what} {}\n", tail(d));
            }
            let busy = |f: fn(&Speed) -> usize| f(&self.download) + f(&self.upload);
            let _ = writeln!(
                o,
                "Lost probes   {} of {} when idle, {} of {} when busy",
                count(self.idle_probes_lost),
                count(self.idle_probes_sent),
                count(busy(|s| s.probes_lost)),
                count(busy(|s| s.probes_sent)),
            );
        }
        o
    }
}

pub fn self_check_text(r: &Report) -> String {
    let best = r.download.summary.median.min(r.upload.summary.median);
    let mut o = format!("This machine can pass {} through itself.\n", mbps(best));
    o.push_str("It is not a network speed. It means a link well below that will not be held back by this machine.\n");
    if let Some(d) = &r.idle_delay {
        let _ = writeln!(
            o,
            "Of any delay it reports, about {:.3} ms is this machine and the tool.",
            d.summary.median
        );
    }
    o
}

fn headline(name: &str, s: &Summary, f: fn(f64) -> String) -> String {
    format!(
        "{name:<20}{:<15}{} runs, {:<26}{}",
        f(s.median),
        s.repeats.len(),
        range(&f(s.min), &f(s.max)),
        s.stability.label()
    )
}

/// `940 to 941 Mbit/s`, naming the unit once when both ends share it.
fn range(low: &str, high: &str) -> String {
    match (low.split_once(' '), high.split_once(' ')) {
        _ if low == high => format!("all {low}"),
        (Some((l, a)), Some((_, b))) if a == b => format!("{l} to {high}"),
        _ => format!("{low} to {high}"),
    }
}

fn tail(d: &Delay) -> String {
    match d.p99_ms {
        Some(p) => format!("99 in 100 took {} or less.", ms(p)),
        None => format!("The slowest took {}.", ms(d.max_ms)),
    }
}

pub fn mbps(v: f64) -> String {
    match v {
        v if v >= 10_000.0 => format!("{:.1} Gbit/s", v / 1000.0),
        v if v >= 1_000.0 => format!("{:.2} Gbit/s", v / 1000.0),
        v if v >= 100.0 => format!("{v:.0} Mbit/s"),
        v => format!("{v:.1} Mbit/s"),
    }
}

fn ms(v: f64) -> String {
    match v {
        v if v < 1.0 => format!("{v:.3} ms"),
        v if v < 10.0 => format!("{v:.2} ms"),
        v if v < 100.0 => format!("{v:.1} ms"),
        v => format!("{v:.0} ms"),
    }
}

fn seconds(v: f64) -> String {
    match v {
        v if v < 0.1 => "under 0.1 s".into(),
        v if v < 10.0 => format!("about {v:.1} s"),
        v if v < 120.0 => format!("about {v:.0} s"),
        v => format!("about {:.0} minutes", v / 60.0),
    }
}

fn rate_name(mbps: u32) -> String {
    if mbps >= 1000 {
        format!("{} Gbit/s", f64::from(mbps) / 1000.0)
    } else {
        format!("{mbps} Mbit/s")
    }
}

pub fn count(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn end(mss: u32, cpu: f64) -> Vec<EndReport> {
        vec![
            EndReport {
                mss: Some(mss),
                busiest_cpu: Some(cpu),
                busiest_cpu_ours: Some(cpu),
                busiest_thread: Some(0.1),
                ..EndReport::default()
            };
            5
        ]
    }
    fn verdict(mbps: f64, link: Link, cpu: f64, retrans: f64) -> Verdict {
        let s = Summary::new("Mbit/s", true, &[mbps; 5]).unwrap();
        limit(
            &s,
            Some(retrans),
            &end(1448, cpu),
            &end(1448, 0.1),
            [&link, &Link::default()],
        )
        .verdict
    }
    fn wired(speed: u32) -> Link {
        Link {
            kind: LinkKind::Wired,
            speed_mbps: Some(speed),
            mtu: Some(1500),
        }
    }

    #[test]
    fn gigabit_ceiling_matches_arithmetic() {
        assert_eq!(ceiling(1000.0, 1448).round(), 941.0);
        assert_eq!(ceiling(2500.0, 1448).round(), 2354.0);
    }

    #[test]
    fn limits() {
        assert_eq!(verdict(941.0, wired(1000), 0.2, 0.0), Verdict::LinkSpeed);
        assert_eq!(
            verdict(1380.0, wired(1000), 0.2, 0.0),
            Verdict::FasterThanLink
        );
        assert_eq!(
            verdict(940.0, wired(2500), 0.2, 0.0),
            Verdict::SlowerLinkInPath
        );
        assert_eq!(verdict(1700.0, wired(2500), 0.99, 0.0), Verdict::CpuCore);
        assert_eq!(verdict(600.0, wired(1000), 0.2, 0.02), Verdict::PacketLoss);
        assert_eq!(verdict(600.0, wired(1000), 0.2, 0.0), Verdict::NotKnown);
        // A core that another program filled is not the test's doing.
        let others = |thread: f64, retrans: f64| {
            let s = Summary::new("Mbit/s", true, &[600.0; 5]).unwrap();
            let mut e = end(1448, 1.0);
            for r in &mut e {
                (r.busiest_cpu_ours, r.busiest_thread) = (Some(0.0), Some(thread));
            }
            limit(&s, Some(retrans), &e, &e, [&wired(1000), &Link::default()])
        };
        assert_eq!(others(0.1, 0.005).verdict, Verdict::PacketLoss);
        assert_eq!(others(0.99, 0.005).verdict, Verdict::CpuCore);
        let unknown = others(0.1, 0.0);
        assert_eq!(unknown.verdict, Verdict::NotKnown);
        assert!(unknown.text.contains("Another program"), "{}", unknown.text);
        let wifi = Link {
            kind: LinkKind::Wifi,
            ..Link::default()
        };
        assert_eq!(verdict(940.0, wifi, 0.2, 0.0), Verdict::NotKnown);
    }

    #[test]
    fn formatting() {
        assert_eq!(count(1450), "1,450");
        assert_eq!(count(5), "5");
        assert_eq!(mbps(941.4), "941 Mbit/s");
        assert_eq!(rate_name(2500), "2.5 Gbit/s");
        assert_eq!(range("940 Mbit/s", "941 Mbit/s"), "940 to 941 Mbit/s");
        assert_eq!(range("941 Mbit/s", "941 Mbit/s"), "all 941 Mbit/s");
        assert_eq!(
            range("990 Mbit/s", "1.01 Gbit/s"),
            "990 Mbit/s to 1.01 Gbit/s"
        );
    }
}
