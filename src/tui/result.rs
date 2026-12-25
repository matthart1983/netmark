//! The finished test: the answer on one screen, and the details behind it.

use super::draw::*;
use super::theme::Role;
use crate::host::LinkKind;
use crate::net::proto::Direction::{self, Download, Upload};
use crate::net::proto::EndReport;
use crate::report::{count, Delay, Report, Speed, Verdict};
use crate::stats::{median, Stability, Summary};
use ratatui::layout::Rect;

/// A finished run, as the screen needs it.
pub struct Finished {
    pub report: Report,
    /// When it started, as shown.
    pub when: String,
    /// The file's name, or `Err` if it could not be written. `None`: not asked.
    pub saved: Option<Result<String, ()>>,
    pub port: u16,
    /// 1, or more after "run again".
    pub run: u32,
    /// The same test, one run earlier.
    pub before: Option<Past>,
}

/// What a later run is compared with.
#[derive(Clone)]
pub struct Past {
    download: Summary,
    upload: Summary,
    /// Set when one thing limited both directions.
    limit: Option<String>,
}

/// One row of the first panel, in pieces: text, look and boldness.
type Row = Vec<(String, Role, bool)>;

impl Finished {
    /// A self-check: both ends are this machine.
    fn alone(&self) -> bool {
        self.report.local.link.kind == LinkKind::Loopback
    }
    fn title(&self) -> String {
        let r = &self.report;
        let run = match self.run {
            0 | 1 => String::new(),
            n => format!("run {n}, "),
        };
        let mode = match r.mode {
            "default" => "",
            _ if self.alone() => "",
            "quick" => "quick, ",
            _ => "careful, ",
        };
        format!("{run}{} rounds, {mode}{}", r.params.rounds, self.when)
    }
    fn speed(&self, d: Direction) -> &Speed {
        match d {
            Download => &self.report.download,
            Upload => &self.report.upload,
        }
    }
    fn wrong(&self, d: Direction) -> bool {
        self.speed(d).limit.verdict == Verdict::FasterThanLink
    }
    pub fn past(&self) -> Option<Past> {
        // A figure that cannot be right is nothing to compare with.
        if self.wrong(Download) || self.wrong(Upload) {
            return None;
        }
        let (d, u) = (&self.report.download, &self.report.upload);
        Some(Past {
            download: d.summary.clone(),
            upload: u.summary.clone(),
            limit: (d.limit.text == u.limit.text).then(|| d.limit.text.clone()),
        })
    }

    /// What the panels do not say themselves.
    fn notes(&self) -> Vec<Shown> {
        let said = ["do not trust", "no delay"];
        self.report
            .warnings
            .iter()
            .filter(|w| !said.contains(&w.label))
            .map(|w| Shown {
                label: w.label,
                text: w.text.clone(),
                bad: false,
            })
            .collect()
    }

    fn link_rate(&self) -> Option<u32> {
        let links = [&self.report.local.link, &self.report.remote.link];
        links.iter().filter_map(|l| l.speed_mbps).min()
    }

    /// The mark and sentence for one direction's limit.
    fn verdict(&self, d: Direction) -> (&'static str, Role, String) {
        let s = self.speed(d);
        let l = &s.limit;
        match l.verdict {
            Verdict::LinkSpeed => ("✓", Role::Good, capital(&l.text)),
            Verdict::SlowerLinkInPath => ("→", Role::Text, capital(&l.text)),
            Verdict::CpuCore => {
                let ends = if l.text.contains("sending") {
                    &s.sender
                } else {
                    &s.receiver
                };
                let of = |f: fn(&EndReport) -> Option<f64>| {
                    median(&ends.iter().filter_map(f).collect::<Vec<_>>()).unwrap_or(0.0)
                };
                let busy = of(|e| e.busiest_thread).max(of(|e| e.busiest_cpu_ours));
                let says = format!("{} It was {:.0}% busy.", capital(&l.text), busy * 100.0);
                ("▲", Role::Warn, says)
            }
            Verdict::PacketLoss => {
                let lost = share(s.retransmit_share, 2);
                let says = format!("The network path. {lost} of the data was lost and sent again.");
                ("▲", Role::Warn, says)
            }
            Verdict::FasterThanLink => {
                let rate = self.link_rate().unwrap_or(0);
                let says = format!(
                    "{} is faster than the {rate} Mbit/s link, which cannot be right.",
                    capital(name(d))
                );
                ("✕", Role::Bad, says)
            }
            Verdict::NotKnown => ("?", Role::Text, "Not known. We could not tell.".into()),
        }
    }

    /// What to do about it. True if it is something to try.
    fn advice(&self, d: Direction) -> Option<(bool, String)> {
        let l = &self.speed(d).limit;
        let ends = [&self.report.local.link, &self.report.remote.link];
        let any = |k: LinkKind| ends.iter().any(|l| l.kind == k);
        let try_this = |says: &str| Some((true, says.to_string()));
        match l.verdict {
            Verdict::LinkSpeed => Some((
                false,
                "Nothing to fix. More speed needs a faster link on both machines.".into(),
            )),
            Verdict::SlowerLinkInPath => {
                let rate = l.text.split(" link").next().unwrap_or("");
                let rate = rate.trim_start_matches("a ");
                try_this(&format!(
                    "another cable or switch port. One may be limited to {rate}."
                ))
            }
            Verdict::CpuCore => Some((
                false,
                "The network may be faster than this. That machine is the limit.".into(),
            )),
            Verdict::PacketLoss | Verdict::NotKnown if any(LinkKind::Wifi) => {
                try_this("a cable instead of Wi-Fi.")
            }
            Verdict::NotKnown if any(LinkKind::Vpn) => try_this("again without the VPN."),
            Verdict::PacketLoss => {
                try_this("another cable or port, and stop other traffic on the way.")
            }
            Verdict::NotKnown if l.text.contains("Another program") => {
                try_this("closing the program that keeps a CPU core busy.")
            }
            Verdict::NotKnown => None,
            Verdict::FasterThanLink => Some((
                false,
                "If it repeats, your system may misreport the link's speed.".into(),
            )),
        }
    }

    /// The first panel: what limits the speed, then what to do.
    fn limits(&self) -> Vec<Row> {
        let mut rows: Vec<Row> = Vec::new();
        let same = self.speed(Download).limit.text == self.speed(Upload).limit.text
            && !self.wrong(Download);
        if same {
            let (mark, look, says) = self.verdict(Download);
            rows.push(vec![
                (format!("{mark} "), look, true),
                (says, Role::Text, true),
            ]);
            let l = [Download, Upload].map(|d| &self.speed(d).limit);
            let evidence = match l[0].verdict {
                Verdict::SlowerLinkInPath | Verdict::LinkSpeed => {
                    "Both directions carry all that such a link can."
                }
                Verdict::NotKnown => "No link, CPU core or packet loss explains the speed.",
                _ => "It holds back both directions.",
            };
            rows.push(vec![(format!("  {evidence}"), Role::Second, false)]);
        } else {
            for d in [Download, Upload] {
                let (mark, look, says) = self.verdict(d);
                rows.push(vec![
                    (format!("{} ", arrow(d)), role(d), true),
                    (format!("{mark} "), look, true),
                    (says, Role::Text, true),
                ]);
            }
        }
        let pad = if same { "  " } else { "    " };
        let unstable =
            [Download, Upload].map(|d| self.speed(d).summary.stability == Stability::Unstable);
        let which = match unstable {
            [true, true] => Some("the rounds"),
            [true, _] => Some("the download rounds"),
            [_, true] => Some("the upload rounds"),
            _ => None,
        };
        // Advice, and whose it is when the two directions differ.
        let mut told: Vec<(Option<Direction>, bool, String)> = Vec::new();
        if let Some(which) = which {
            let says = format!("running it again: {which} disagree too much to compare.");
            told.push((None, true, says));
        } else {
            let all = [Download, Upload].map(|d| self.advice(d).map(|a| (d, a)));
            match all {
                [Some((_, a)), Some((_, b))] if a == b => told.push((None, a.0, a.1)),
                all => told.extend(all.into_iter().flatten().map(|(d, a)| (Some(d), a.0, a.1))),
            }
        }
        for (whose, act, says) in told {
            let mut row: Row = match whose {
                Some(d) => vec![(format!("{}   ", arrow(d)), role(d), true)],
                None => vec![(pad.into(), Role::Text, false)],
            };
            if act {
                row.push(("Try ".into(), Role::Key, true));
            }
            row.push((says, if act { Role::Text } else { Role::Second }, false));
            rows.push(row);
        }
        // The last run's limit, when this one's is something else.
        let was = self.before.as_ref().and_then(|b| b.limit.as_ref());
        if let Some(was) = was.filter(|w| same && **w != self.speed(Download).limit.text) {
            let was = was.split(". ").next().unwrap_or(was).trim_end_matches('.');
            let says = format!("{pad}Last run: {was}.");
            rows.push(vec![(says, Role::Second, false)]);
        }
        rows
    }
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn took(s: f64) -> String {
    match s {
        v if v < 0.095 => format!("{v:.2} s"),
        v if v < 9.95 => format!("{v:.1} s"),
        v if v < 120.0 => format!("{v:.0} s"),
        v if v < 5400.0 => format!("{:.0} min", v / 60.0),
        v => format!("{:.1} h", v / 3600.0),
    }
}

/// How one run compares with the last. Ranges that touch are the same speed.
fn change(now: &Summary, was: &Summary) -> (String, Role) {
    let r = now.median / was.median;
    let apart = now.min > was.max || now.max < was.min;
    if !apart || (0.97..=1.03).contains(&r) {
        return ("about the same".into(), Role::Second);
    }
    let (times, word, look) = if r > 1.0 {
        (r, "faster", Role::Good)
    } else {
        (1.0 / r, "slower", Role::Warn)
    };
    let much = match times {
        t if t >= 9.95 => format!("{t:.0} times"),
        t if t >= 1.95 => format!("{t:.1} times").replace(".0 ", " "),
        _ => format!("{:.0}%", (r - 1.0).abs() * 100.0),
    };
    (format!("{much} {word}"), look)
}

fn limits(p: &mut Pen, rows: &[Row], a: Rect) {
    p.panel(a, "what probably limits it", "");
    let y = a.y + 1 + (a.height - 2 - rows.len() as u16) / 2;
    for (y, row) in (y..).zip(rows) {
        let mut x = 2;
        for (text, look, bold) in row {
            let look = if *bold { p.bold(*look) } else { p.s(*look) };
            x = p.put_to(x, y, a.right() - 2, text, look);
        }
    }
}

fn speeds(p: &mut Pen, f: &Finished, a: Rect, big: bool) {
    p.panel(a, "speed", "");
    let small = a.width < 100;
    let tall = if big { 5 } else { 3 };
    let extra = u16::from(f.before.is_some());
    // Air above, and between the number and what it says.
    let air = u16::from(a.height >= 2 + 4 + tall + 2 + extra);
    for (d, x, end) in [
        (Download, 3, a.width / 2 + 1),
        (Upload, a.width / 2 + 2, a.width - 1),
    ] {
        let s = &f.speed(d).summary;
        let scale = Scale::of(s.median);
        let look = if f.wrong(d) { Role::Bad } else { role(d) };
        let mut y = a.y + 1 + air;
        let head = format!("{} {}", arrow(d), name(d));
        p.put(x, y, &head, p.bold(role(d)));
        let number = scale.show(s.median);
        let next = if big {
            p.digits_big(x, y + 1, &number, p.s(look))
        } else {
            p.digits(x, y + 1, &number, p.s(look))
        };
        y += tall;
        p.put(next + 2, y, scale.unit, p.bold(Role::Text));
        y += 1 + air;
        if f.wrong(d) {
            let says = "✕ do not trust this figure";
            p.put_to(x, y, end, says, p.s(Role::Bad));
            continue;
        }
        let (says, look) = agreement(s, scale, small);
        p.put_to(x, y, end, &says, p.s(look));
        let time = took(8000.0 / s.median);
        let says = match d {
            Download => format!("1 GB arrives in {time}"),
            Upload => format!("1 GB leaves in {time}"),
        };
        p.put(x, y + 1, &says, p.s(Role::Second));
        if let Some(b) = &f.before {
            let was = if d == Download {
                &b.download
            } else {
                &b.upload
            };
            let then = Scale::of(was.median);
            let unit = if then.unit == scale.unit {
                String::new()
            } else {
                format!(" {}", then.unit)
            };
            let says = format!("was {}{unit}  ", then.show(was.median));
            let next = p.put(x, y + 2, &says, p.s(Role::Label));
            let (says, look) = change(s, was);
            p.put_to(next, y + 2, end, &says, p.bold(look));
        }
    }
}

/// How far the rounds agree, in words.
fn agreement(s: &Summary, scale: Scale, small: bool) -> (String, Role) {
    let n = s.repeats.len();
    let (low, high) = (scale.show(s.min), scale.show(s.max));
    let range = format!("{low} to {high}");
    let slowed = s.worsened_steadily;
    match s.stability {
        Stability::Unstable if slowed && small => {
            (format!("▲ {range}: unstable, slowed"), Role::Warn)
        }
        Stability::Unstable if slowed => {
            (format!("▲ {range}: unstable, slowed as it ran"), Role::Warn)
        }
        Stability::Unstable => (format!("▲ {range}: unstable"), Role::Warn),
        _ if slowed => (format!("▲ {range}: slowed as it ran"), Role::Warn),
        _ if low == high => (format!("all {n} rounds {low}"), Role::Second),
        Stability::Rough => (format!("{range} in {n} rounds"), Role::Second),
        other => (format!("{range}, {}", other.label()), Role::Second),
    }
}

fn delay_panel(p: &mut Pen, f: &Finished, a: Rect) {
    p.panel(a, "delay, there and back", "");
    let (second, bold) = (p.s(Role::Second), p.bold(Role::Text));
    let r = &f.report;
    let inner = a.height - 2;
    let pad = u16::from(inner >= 9);
    let mut y = a.y + 1 + pad;
    let Some(idle) = &r.idle_delay else {
        p.put(3, y, "No delay results: no small packet came back.", bold);
        let why = "The firewall may be blocking UDP on the same port. The speeds are not affected.";
        let y = p.para(3, y + 1, a.width - 6, why, second) + u16::from(inner > 4);
        let says = format!(
            "Allow UDP on port {} on the other machine, then press ",
            f.port
        );
        let x = p.put(3, y, &says, second);
        p.put(x, y, "r", p.bold(Role::Key));
        return;
    };
    let quiet = idle.summary.median;
    let rows = [
        ("idle", Some(idle)),
        ("downloading", r.download.delay_when_busy.as_ref()),
        ("uploading", r.upload.delay_when_busy.as_ref()),
    ];
    let top = rows
        .iter()
        .filter_map(|r| r.1)
        .map(|d| d.summary.median)
        .fold(0.0, f64::max);
    let step = match inner {
        13.. => 3,
        9.. => 2,
        _ => 1,
    };
    // Room after the longest bar for `1800 ms  +1790`.
    let room = f64::from(a.width - 16 - 18);
    let long = |ms: f64| (ms / top * room).round() as u16;
    let mut adds = false;
    for (what, d) in rows {
        p.put(3, y, what, second);
        if let Some(d) = d {
            let ms = d.summary.median;
            let base = long(ms.min(quiet)).max(1);
            let more = long(ms).saturating_sub(base);
            let x = p.put(16, y, &"━".repeat(base.into()), p.s(Role::Idle));
            let x = p.put(x, y, &"━".repeat(more.into()), p.s(Role::Added));
            let x = p.put(x + 1, y, &format!("{} ms", short_delay(ms)), bold);
            if ms > quiet && short_delay(ms) != short_delay(quiet) {
                adds = true;
                let says = format!("+{}", short_delay(ms - quiet));
                p.put(x + 2, y, &says, p.s(Role::Text));
            }
        } else {
            p.put(16, y, "—", p.s(Role::Label));
        }
        y += step;
    }
    let end = a.bottom() - 1;
    if y + 1 < end {
        let says = if adds {
            "The + figure is what a big transfer adds. Calls and games feel it."
        } else {
            "A big transfer adds no delay."
        };
        p.put(3, y, says, second);
        y += 1;
    }
    if y < end {
        let (says, look) = lost(r);
        p.put(3, y, &says, p.s(look));
    }
}

fn lost(r: &Report) -> (String, Role) {
    let busy = |g: fn(&Speed) -> usize| g(&r.download) + g(&r.upload);
    let (il, is) = (r.idle_probes_lost, r.idle_probes_sent);
    let (bl, bs) = (busy(|s| s.probes_lost), busy(|s| s.probes_sent));
    let says = match (il, bl) {
        (0, 0) => return ("No small packets lost.".into(), Role::Second),
        (0, _) => format!(
            "{} of {} small packets lost while busy.",
            count(bl),
            count(bs)
        ),
        _ => format!(
            "Small packets lost: {} of {} idle, {} of {} busy.",
            count(il),
            count(is),
            count(bl),
            count(bs)
        ),
    };
    // One in a thousand, as for the speed. Fewer than that is ordinary.
    if (il + bl) * 1000 >= is + bs {
        (format!("▲ {says}"), Role::Warn)
    } else {
        (says, Role::Second)
    }
}

/// Rows for notes on the result. The details show them all if there are more.
fn notes_shown(size: Size) -> usize {
    if size == Size::Small {
        1
    } else {
        2
    }
}

pub fn draw(p: &mut Pen, f: &Finished, copied: Option<&str>) {
    let (w, h, size) = (p.w(), p.h(), p.size());
    p.header("result", &f.title());
    let y = p.notes(1, notes_shown(size), &f.notes(), ", press d");
    let mut rows = f.limits();
    let extra = u16::from(f.before.is_some());
    // The delay panel needs seven rows, and the footer one.
    let left = h - 1 - y - 7;
    while rows.len() as u16 + 2 + 8 + extra > left && rows.len() > 2 {
        rows.pop();
    }
    let mut limited = rows.len() as u16 + 2;
    let fits = |speed: u16| limited + speed + extra <= left;
    let (speed, big) = match size {
        Size::Big if fits(13) => (13, true),
        _ if fits(11) => (11, false),
        _ => (8, false),
    };
    let speed = speed + extra;
    if big && limited + 2 + speed <= left {
        limited += 2;
    }
    limits(p, &rows, Rect::new(0, y, w, limited));
    speeds(p, f, Rect::new(0, y + limited, w, speed), big);
    let y = y + limited + speed;
    delay_panel(p, f, Rect::new(0, y, w, h - 1 - y));
    let (says, look) = saved(f, copied);
    let keys = [
        ("q", "quit"),
        ("d", "details"),
        (
            "r",
            if size == Size::Small {
                "again"
            } else {
                "run again"
            },
        ),
        ("c", "copy"),
        ("esc", "back"),
        ("?", "help"),
    ];
    p.footer_saying(&keys, &says, look);
}

fn saved(f: &Finished, copied: Option<&str>) -> (String, Role) {
    match (copied, &f.saved) {
        (Some(c), _) => (format!("✓ {c}"), Role::Good),
        (_, Some(Ok(name))) => (format!("✓ saved {name}"), Role::Good),
        (_, Some(Err(()))) => ("▲ could not save here. c copies it".into(), Role::Warn),
        _ => (String::new(), Role::Good),
    }
}

/// The fullest CPU core of one machine in one round.
fn core(f: &Finished, round: usize, ours: bool) -> Option<f64> {
    let r = &f.report;
    let ends = if ours {
        [&r.download.receiver[round], &r.upload.sender[round]]
    } else {
        [&r.download.sender[round], &r.upload.receiver[round]]
    };
    ends.iter().filter_map(|e| e.busiest_cpu).reduce(f64::max)
}

/// Everything measured that is not in the table: a name and its figures.
fn measured(f: &Finished) -> Vec<(&'static str, String)> {
    let r = &f.report;
    let delays = [
        ("idle", r.idle_delay.as_ref()),
        ("downloading", r.download.delay_when_busy.as_ref()),
        ("uploading", r.upload.delay_when_busy.as_ref()),
    ];
    let each = |g: &dyn Fn(&Delay) -> Option<f64>| {
        let v = delays.map(|(what, d)| {
            let ms = d.and_then(g).map_or("—".into(), |v| delay(v) + " ms");
            format!("{what} {ms}")
        });
        v.join(", ")
    };
    let again = [&r.download, &r.upload].map(|s| share(s.retransmit_share, 2));
    let linux = if r.download.retransmit_share.is_none() || r.upload.retransmit_share.is_none() {
        " (Linux only)"
    } else {
        " of the data"
    };
    let busy = |g: fn(&Speed) -> usize| count(g(&r.download) + g(&r.upload));
    let mut out = vec![
        (
            "sent again",
            format!("↓ {}   ↑ {}{linux}", again[0], again[1]),
        ),
        (
            "lost packets",
            format!(
                "idle {} of {}, busy {} of {}",
                count(r.idle_probes_lost),
                count(r.idle_probes_sent),
                busy(|s| s.probes_lost),
                busy(|s| s.probes_sent)
            ),
        ),
        ("99 in 100 within", each(&|d| d.p99_ms)),
        ("jitter", each(&|d| d.jitter_ms)),
    ];
    let why = [&r.download, &r.upload].map(|s| capital(&s.limit.evidence));
    if why[0] == why[1] {
        out.push(("why that limit", format!("{}.", why[0])));
    } else {
        out.push(("why that limit", format!("↓ {}.", why[0])));
        out.push(("", format!("↑ {}.", why[1])));
    }
    out
}

/// The details repeat the notes when the result had no room for them all.
fn notes_in_details(f: &Finished, size: Size) -> usize {
    let n = f.notes().len();
    if n > notes_shown(size) {
        n
    } else {
        0
    }
}

/// Rows of the table that are not rounds: borders, headings and the middle.
const TABLE: u16 = 5;
/// Borders and a row for each machine.
const MACHINES: u16 = 4;

/// How many rounds the details can show at once.
pub fn details_rows(f: &Finished, size: Size, h: u16) -> usize {
    let others = notes_in_details(f, size) + measured(f).len() + 2;
    let room = h.saturating_sub(2 + TABLE + MACHINES + others as u16);
    usize::from(room).clamp(1, f.report.params.rounds as usize)
}

pub fn details(p: &mut Pen, f: &Finished, scroll: usize, copied: Option<&str>) {
    let (w, h, size) = (p.w(), p.h(), p.size());
    p.header("details", &f.title());
    let (text, second, label) = (p.s(Role::Text), p.s(Role::Second), p.s(Role::Label));
    let bold = p.bold(Role::Text);
    let above = notes_in_details(f, size);
    p.notes(1, above, &f.notes(), "");
    let r = &f.report;
    let n = r.params.rounds as usize;
    let rows = details_rows(f, size, h);
    let scroll = scroll.min(n - rows);

    // Each round.
    let a = Rect::new(0, 1 + above as u16, w, rows as u16 + TABLE);
    let right = if rows < n {
        format!(
            "rounds {} to {} of {n}, ↑↓ scroll",
            scroll + 1,
            scroll + rows
        )
    } else {
        "the result is the middle row".into()
    };
    p.panel(a, "each round", &right);
    let ends: [u16; 7] = if w < 100 {
        [8, 20, 32, 42, 53, 64, 77]
    } else {
        [8, 24, 36, 50, 62, 74, 94]
    };
    let [d, u] = [&r.download, &r.upload].map(|s| s.summary.median);
    // One unit for both, so the columns compare.
    let shared = Scale::of(d.min(u));
    let scales = [d, u].map(|v| {
        let own = Scale::of(v);
        if own.unit == shared.unit {
            own
        } else {
            shared
        }
    });
    p.put(
        ends[1] - 6,
        a.y + 1,
        &format!("speed, {}", shared.unit),
        label,
    );
    p.put(ends[3] - 4, a.y + 1, "delay, ms", label);
    p.right(ends[6], a.y + 1, "fullest core", label);
    let who = if f.alone() {
        "both ends"
    } else {
        "this, other"
    };
    let heads = ["round", "↓ down", "↑ up", "idle", "↓ busy", "↑ busy", who];
    for (i, (head, end)) in heads.iter().zip(ends).enumerate() {
        let look = match i {
            1 | 4 => p.s(Role::Down),
            2 | 5 => p.s(Role::Up),
            _ => label,
        };
        p.right(end, a.y + 2, head, look);
    }
    let delays = [
        r.idle_delay.as_ref(),
        r.download.delay_when_busy.as_ref(),
        r.upload.delay_when_busy.as_ref(),
    ];
    for i in 0..=rows {
        let round = (i < rows).then_some(scroll + i);
        let y = a.y + 3 + i as u16;
        let look = if round.is_some() { text } else { bold };
        let who = round.map_or("middle".into(), |r| (r + 1).to_string());
        p.right(
            ends[0],
            y,
            &who,
            if round.is_some() { second } else { bold },
        );
        for ((d, scale), end) in [Download, Upload].into_iter().zip(scales).zip(&ends[1..3]) {
            let s = &f.speed(d).summary;
            let v = round.map_or(s.median, |r| s.repeats[r]);
            // A round that far from the middle is why it says unstable.
            let odd = (v / s.median - 1.0).abs() > 0.10;
            let look = if odd { p.bold(Role::Warn) } else { look };
            p.right(*end, y, &scale.show(v), look);
        }
        for (d, end) in delays.into_iter().zip(&ends[3..6]) {
            // A round whose probes were all lost has no delay, so rounds would shift.
            let v = match (d, round) {
                (Some(d), None) => delay(d.summary.median),
                (Some(d), Some(r)) if d.summary.repeats.len() == n => delay(d.summary.repeats[r]),
                _ => "—".into(),
            };
            p.right(*end, y, &v, look);
        }
        if let Some(round) = round {
            let [ours, theirs] = [true, false].map(|o| share(core(f, round, o), 0));
            p.right(ends[6], y, &format!("{ours} {theirs:>5}"), second);
        }
    }

    // The rest.
    let measured = measured(f);
    let b = Rect::new(0, a.bottom(), w, measured.len() as u16 + 2);
    p.panel(b, "also measured", "");
    for (y, (what, says)) in (b.y + 1..).zip(&measured) {
        p.put(3, y, what, label);
        p.put_to(21, y, w - 2, says, text);
    }

    let c = Rect::new(0, b.bottom(), w, h - 1 - b.bottom());
    let alone = f.alone();
    p.panel(
        c,
        if alone {
            "both ends are this machine"
        } else {
            "the two machines"
        },
        "",
    );
    let who = if alone {
        ["this end", "other end"]
    } else {
        ["this", "other"]
    };
    // One row a machine, or its parts below each other if there is room.
    let parts = |e: &crate::report::End| {
        [
            format!("{}, {}", cpu(&e.system), cores(&e.system)),
            os(&e.system),
            link(&e.link),
        ]
    };
    let ours = [parts(&r.local), parts(&r.remote)];
    let wide = |i: usize| ours.iter().map(|m| cells(&m[i])).max().unwrap_or(0) + 3;
    let one_row = 14 + wide(0) + wide(1) + wide(2) <= w;
    let mut y = c.y + 1;
    for (who, m) in who.iter().zip(&ours) {
        p.put(3, y, who, label);
        if one_row {
            p.put(14, y, &m[0], second);
            p.put(14 + wide(0), y, &m[1], second);
            p.put(14 + wide(0) + wide(1), y, &m[2], second);
            y += 1;
        } else if c.height >= 2 + 6 {
            for part in m {
                p.put_to(14, y, w - 2, part, second);
                y += 1;
            }
        } else {
            // The link says the most about a network test.
            let end = w - 3 - cells(&m[2]);
            p.put_to(14, y, end - 1, &m[0], second);
            p.put(end, y, &m[2], second);
            y += 1;
        }
    }
    let keys = [("esc", "back"), ("q", "quit"), ("c", "copy"), ("?", "help")];
    let (says, look) = match (copied, &f.saved) {
        (None, Some(Ok(name))) => (format!("✓ all in {name}"), Role::Good),
        _ => saved(f, copied),
    };
    p.footer_saying(&keys, &says, look);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_only_named_when_the_runs_are_apart() {
        let s = |v: &[f64]| Summary::new("Mbit/s", true, v).unwrap();
        let slow = s(&[94.1, 94.1, 94.0]);
        let says = |now: &Summary, was: &Summary| change(now, was).0;
        assert_eq!(says(&s(&[941.0; 3]), &slow), "10 times faster");
        assert_eq!(says(&slow, &s(&[941.0; 3])), "10 times slower");
        assert_eq!(says(&s(&[94.2; 3]), &slow), "about the same");
        assert_eq!(says(&s(&[120.0; 3]), &slow), "28% faster");
        assert_eq!(says(&s(&[47.0; 3]), &slow), "2 times slower");
        assert_eq!(says(&s(&[80.0; 3]), &slow), "15% slower");
        // Rounds that overlap prove nothing.
        assert_eq!(says(&s(&[90.0, 130.0, 140.0]), &slow), "about the same");
    }
}
