//! The test while it runs: what has been read so far, and how it is drawn.

use super::draw::*;
use super::theme::Role;
use crate::host::LinkKind;
use crate::net::client::Plan;
use crate::net::live::{Reading, Step};
use crate::net::probe::{INTERVAL, LOST_AFTER};
use crate::net::proto::Direction::{self, Download, Upload};
use crate::report::count;
use crate::session::Setup;
use crate::stats;
use ratatui::layout::Rect;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Both graphs show this much, which is one round.
const WINDOW: f64 = 20.0;

struct Speed {
    /// Seconds since the test began, at the middle of the reading.
    at: f64,
    /// How long it covers.
    over: f64,
    mbps: f64,
    direction: Direction,
    warm_up: bool,
}

#[derive(Default, Clone)]
struct Row {
    idle: Option<f64>,
    /// Download, then upload.
    speed: [Option<f64>; 2],
    sent: usize,
    lost: usize,
}

pub struct Live {
    pub setup: Setup,
    began: Instant,
    round: u32,
    step: Step,
    step_at: Instant,
    /// When the current transfer's data started.
    go: Option<Instant>,
    probing: Option<Instant>,
    speeds: VecDeque<Speed>,
    delays: VecDeque<(f64, f64)>,
    /// When each transfer ran, so a late reading is a gap and not a zero.
    ran: VecDeque<(f64, f64)>,
    rows: Vec<Row>,
    /// This step's counted probes: which came back.
    back: Vec<bool>,
    step_delays: Vec<f64>,
    peak: [f64; 2],
    any_delay: bool,
}

fn slot(d: Direction) -> usize {
    match d {
        Download => 0,
        Upload => 1,
    }
}

impl Live {
    pub fn new(setup: Setup, now: Instant) -> Self {
        Self {
            setup,
            began: now,
            round: 1,
            step: Step::Idle,
            step_at: now,
            go: None,
            probing: None,
            speeds: VecDeque::new(),
            delays: VecDeque::new(),
            ran: VecDeque::new(),
            rows: vec![Row::default()],
            back: Vec::new(),
            step_delays: Vec::new(),
            peak: [0.0; 2],
            any_delay: false,
        }
    }

    /// A self-check: both ends are this machine.
    fn alone(&self) -> bool {
        self.setup.local.link.kind == LinkKind::Loopback
    }
    fn plan(&self) -> &Plan {
        &self.setup.plan
    }
    fn since_began(&self, t: Instant) -> f64 {
        t.saturating_duration_since(self.began).as_secs_f64()
    }
    /// The part of this step's probes that does not count.
    fn skipped(&self) -> usize {
        let skip = match self.step {
            Step::Idle => self.plan().idle_skip,
            Step::Transfer(_) => self.plan().warmup,
        };
        (skip.as_nanos() / INTERVAL.as_nanos()) as usize
    }

    pub fn hear(&mut self, r: Reading) {
        match r {
            Reading::Step { round, step } => {
                (self.round, self.step, self.step_at) = (round, step, Instant::now());
                (self.go, self.probing) = (None, None);
                self.back.clear();
                self.step_delays.clear();
                self.rows.resize(round as usize, Row::default());
            }
            Reading::Go(at) => {
                self.go = Some(at);
                self.step_at = at;
                let length = (self.plan().warmup + self.plan().measure).as_secs_f64();
                let from = self.since_began(at);
                self.ran.push_back((from, from + length));
            }
            Reading::Speed { at, over, bytes } => self.speed(at, over, bytes),
            Reading::Probing(at) => self.probing = Some(at),
            Reading::Delay { at, index, ms } => {
                self.any_delay = true;
                self.delays.push_back((self.since_began(at), ms));
                if let Some(i) = index.checked_sub(self.skipped()) {
                    if self.back.len() <= i {
                        self.back.resize(i + 1, false);
                    }
                    self.back[i] = true;
                    self.step_delays.push(ms);
                }
            }
            Reading::Done {
                mbps,
                delay_ms,
                sent,
                lost,
            } => {
                let step = self.step;
                let row = self.rows.last_mut().expect("there is always a row");
                match step {
                    Step::Idle => row.idle = delay_ms,
                    Step::Transfer(d) => row.speed[slot(d)] = mbps,
                }
                row.sent += sent;
                row.lost += lost;
                self.back.clear();
                self.probing = None;
            }
        }
    }

    fn speed(&mut self, at: Instant, over: Duration, bytes: u64) {
        let Step::Transfer(direction) = self.step else {
            return;
        };
        let Some(go) = self.go.filter(|_| !over.is_zero()) else {
            return;
        };
        let middle = at - over / 2;
        self.speeds.push_back(Speed {
            at: self.since_began(middle),
            over: over.as_secs_f64(),
            mbps: bytes as f64 * 8.0 / over.as_secs_f64() / 1e6,
            direction,
            warm_up: middle.saturating_duration_since(go) < self.plan().warmup,
        });
        // Half a second at a time, so one burst does not set the scale.
        let last: Vec<f64> = self
            .speeds
            .iter()
            .rev()
            .take(5)
            .take_while(|s| s.direction == direction)
            .map(|s| s.mbps)
            .collect();
        if last.len() == 5 {
            let peak = &mut self.peak[slot(direction)];
            *peak = peak.max(last.iter().sum::<f64>() / 5.0);
        }
    }

    /// Forgets what has left the graphs.
    pub fn tick(&mut self, now: Instant) {
        let old = self.since_began(now) - WINDOW - 1.0;
        while self.speeds.front().is_some_and(|s| s.at < old) {
            self.speeds.pop_front();
        }
        while self.delays.front().is_some_and(|d| d.0 < old) {
            self.delays.pop_front();
        }
        while self.ran.front().is_some_and(|r| r.1 < old) {
            self.ran.pop_front();
        }
    }

    /// Sent and lost so far. A probe counts once it is back or a second old.
    fn probes(&self, now: Instant) -> (usize, usize) {
        let (sent, lost) = self
            .rows
            .iter()
            .fold((0, 0), |s, r| (s.0 + r.sent, s.1 + r.lost));
        let (s, l) = self.step_probes(now);
        (sent + s, lost + l)
    }
    fn step_probes(&self, now: Instant) -> (usize, usize) {
        let Some(from) = self.probing else {
            return (0, 0);
        };
        let age = now
            .saturating_duration_since(from)
            .saturating_sub(LOST_AFTER);
        let (length, skip) = match self.step {
            Step::Idle => (self.plan().idle, self.plan().idle_skip),
            Step::Transfer(_) => (self.plan().warmup + self.plan().measure, self.plan().warmup),
        };
        let all = (length.saturating_sub(skip).as_nanos() / INTERVAL.as_nanos()) as usize;
        let old = ((age.as_nanos() / INTERVAL.as_nanos()) as usize)
            .saturating_sub(self.skipped())
            .min(all);
        let back = self.back.iter().filter(|b| **b).count();
        let lost = (0..old)
            .filter(|i| !self.back.get(*i).copied().unwrap_or(false))
            .count();
        (back + lost, lost)
    }

    /// Idle delay of this run so far.
    fn idle(&self) -> Option<f64> {
        let done: Vec<f64> = self.rows.iter().filter_map(|r| r.idle).collect();
        stats::median(&done).or_else(|| match self.step {
            Step::Idle => stats::median(&self.step_delays),
            Step::Transfer(_) => None,
        })
    }

    /// Seconds from the start of a round to the start of a step, and its length.
    fn step_span(&self) -> (f64, f64) {
        let p = self.plan();
        let bulk = p.warmup + p.measure;
        let (from, long) = match self.step {
            Step::Idle => (Duration::ZERO, p.idle),
            Step::Transfer(Download) => (p.idle + p.gap, bulk),
            Step::Transfer(Upload) => (p.idle + p.gap * 2 + bulk, bulk),
        };
        (from.as_secs_f64(), (long + p.gap).as_secs_f64())
    }
    /// Seconds into the plan. It waits at a step's end if the step runs over.
    fn progress(&self, now: Instant) -> f64 {
        let (from, long) = self.step_span();
        let into = now.saturating_duration_since(self.step_at).as_secs_f64();
        f64::from(self.round - 1) * self.round_length() + from + into.min(long)
    }
    fn round_length(&self) -> f64 {
        self.plan().length().as_secs_f64() / f64::from(self.plan().rounds)
    }
    pub fn seconds_left(&self, now: Instant) -> u64 {
        (self.plan().length().as_secs_f64() - self.progress(now))
            .round()
            .max(0.0) as u64
    }
    /// The round now running, and how many there are.
    pub fn round(&self) -> (u32, u32) {
        (self.round, self.plan().rounds)
    }
    pub fn summary(&self, now: Instant) -> String {
        format!(
            "round {} of {}, {}, {} s left",
            self.round,
            self.plan().rounds,
            self.step.name(),
            self.seconds_left(now)
        )
    }

    /// What the full height of the speed graph stands for.
    fn top(&self, d: Direction) -> Option<f64> {
        let peak = self.peak[slot(d)];
        match self.setup.link_mbps().map(f64::from) {
            Some(link) if peak <= link => Some(link),
            _ if peak > 0.0 => Some(round_up(peak)),
            _ => None,
        }
    }
}

/// The next round figure: 94 gives 100, 2354 gives 2500.
fn round_up(v: f64) -> f64 {
    let ten = 10f64.powf(v.log10().floor());
    let steps = [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0];
    let step = steps.iter().find(|s| v <= *s * ten);
    step.unwrap_or(&10.0) * ten
}

/// Braille with `left` and `right` dots filled from the bottom, 0 to 4.
fn bar(left: usize, right: usize) -> char {
    const L: [u32; 5] = [0, 0x40, 0x44, 0x46, 0x47];
    const R: [u32; 5] = [0, 0x80, 0xa0, 0xb0, 0xb8];
    match L[left.min(4)] + R[right.min(4)] {
        0 => ' ',
        dots => char::from_u32(0x2800 + dots).unwrap_or(' '),
    }
}
/// Dots to fill in the cell `row` rows above the bottom, for a bar this high.
fn fill(height: f64, row: usize) -> usize {
    let dots = (height * 4.0).round().max(0.0) as usize;
    dots.saturating_sub(row * 4).min(4)
}

/// Step boundaries stay put as time moves, so the bars slide and never flicker.
struct Columns {
    last: i64,
    count: i64,
    per: f64,
}
impl Columns {
    fn new(width: u16, now: f64) -> Self {
        let count = i64::from(width) * 2;
        let per = WINDOW / count as f64;
        Self {
            last: (now / per).floor() as i64,
            count,
            per,
        }
    }
    fn at(&self, t: f64) -> Option<usize> {
        let i = (t / self.per).floor() as i64 - (self.last - self.count + 1);
        (0..self.count).contains(&i).then_some(i as usize)
    }
    /// The middle of column `i`, in seconds.
    fn time(&self, i: usize) -> f64 {
        ((self.last - self.count + 1 + i as i64) as f64 + 0.5) * self.per
    }
}

pub fn draw(p: &mut Pen, live: &Live, target: &str, now: Instant) {
    let (w, h) = (p.w(), p.h());
    if live.alone() {
        p.header("self-check", "this machine, not a network");
    } else {
        p.header("live test", &format!("testing {target}"));
    }
    status(p, live, now);
    // Both graphs have the same width, so the same moment is above itself.
    let body = h - 3;
    let top = (body * 5).div_ceil(9);
    speed(p, live, Rect::new(0, 2, w, top), now);
    delays(p, live, Rect::new(0, 2 + top, w, body - top), now);
    p.footer(&[("q", "quit"), ("?", "help")]);
}

fn status(p: &mut Pen, live: &Live, now: Instant) {
    let text = p.bold(Role::Text);
    let round = format!("round {} of {}", live.round, live.plan().rounds);
    let x = p.put(1, 1, &round, text) + 2;
    let left = format!("{} s left", live.seconds_left(now));
    let end = p.w() - 1;
    p.right(end, 1, &left, text);
    let long = end - 12 - x;
    let done = live.progress(now) / live.plan().length().as_secs_f64();
    let full = (done.clamp(0.0, 1.0) * f64::from(long)) as u16;
    let next = p.put(x, 1, &"━".repeat(full.into()), p.s(Role::Text));
    p.put(
        next,
        1,
        &"─".repeat((long - full).into()),
        p.s(Role::Border),
    );
}

/// The big number with two lines beside it. Returns where they start.
fn number(p: &mut Pen, y: u16, figure: Option<&str>, unit: &str, look: Role) -> u16 {
    let next = match figure {
        Some(f) => p.digits(3, y, f, p.s(look)),
        None => p.put(3, y + 1, "—", p.s(Role::Label)),
    };
    let x = 12.max(next + 2);
    p.put(x, y + 2, unit, p.bold(Role::Text));
    x
}

fn speed(p: &mut Pen, live: &Live, a: Rect, now: Instant) {
    let (second, label) = (p.s(Role::Second), p.s(Role::Label));
    let t = live.since_began(now);
    p.panel(a, "speed", "last 20 s");
    let air = u16::from(p.h() >= 28);
    let y = a.y + 1 + air;
    match live.step {
        Step::Idle => {
            p.put(3, y, "nothing big is moving", p.bold(Role::Text));
            p.put(3, y + 1, "Only small packets, for", second);
            p.put(3, y + 2, "the idle delay.", second);
        }
        Step::Transfer(d) => {
            let recent: Vec<f64> = live
                .speeds
                .iter()
                .rev()
                .take_while(|s| s.direction == d && t - s.at < 1.2)
                .map(|s| s.mbps)
                .collect();
            let shown = (!recent.is_empty())
                .then(|| about_speed(recent.iter().sum::<f64>() / recent.len() as f64));
            let (figure, unit) = match &shown {
                Some((f, u)) => (Some(f.as_str()), *u),
                None => (None, ""),
            };
            let x = number(p, y, figure, unit, role(d));
            let head = format!("{} {}, now", arrow(d), name(d));
            p.put(x, y, &head, p.bold(role(d)));
            let warm = live
                .go
                .is_none_or(|g| now.saturating_duration_since(g) < live.plan().warmup);
            if warm {
                p.put(x, y + 1, "warm-up, not counted", second);
            }
        }
    }
    // What is already measured.
    let x = a.width / 2;
    p.put(x, y, "finished rounds", label);
    for (d, y) in [(Download, y + 1), (Upload, y + 2)] {
        let next = p.put(x, y, arrow(d), p.bold(role(d))) + 1;
        let done: Vec<f64> = live.rows.iter().filter_map(|r| r.speed[slot(d)]).collect();
        let Some(mid) = stats::median(&done) else {
            p.put(next, y, "—", label);
            continue;
        };
        let scale = Scale::of(mid);
        let mut says = scale.unit.to_string();
        for v in done.iter().rev() {
            let longer = format!("{}  {says}", scale.show(*v));
            // Older rounds go first when there is no room.
            if next + cells(&longer) + 2 > a.right() - 1 {
                break;
            }
            says = longer;
        }
        p.put(next, y, &says, second);
    }

    // The graph.
    let (left, width) = (a.x + 2, a.width - 4);
    let first = y + 3 + air;
    let axis = a.bottom() - 2;
    let graph = axis - first;
    let cols = Columns::new(width, t);
    let mut sums = vec![(0.0, 0u32, None); cols.count as usize];
    for s in &live.speeds {
        // On a very wide window one reading covers more than one column. A bit
        // of overlap keeps rounding from leaving a gap between two readings.
        let from = cols.at(s.at - s.over / 2.0 + cols.per * 0.4);
        let to = cols.at(s.at + s.over / 2.0 - cols.per * 0.4);
        let middle = cols.at(s.at);
        for i in from
            .or(middle)
            .into_iter()
            .flat_map(|a| a..=to.or(middle).unwrap_or(a).max(a))
        {
            let top = live.top(s.direction).unwrap_or(s.mbps.max(1.0));
            sums[i].0 += (s.mbps / top).min(1.0);
            sums[i].1 += 1;
            sums[i].2 = Some(if s.warm_up {
                Role::Idle
            } else {
                role(s.direction)
            });
        }
    }
    let height = |i: usize| match sums[i] {
        (sum, n, Some(_)) => (sum / f64::from(n) * f64::from(graph)).max(0.25),
        _ => 0.0,
    };
    for cell in 0..width as usize {
        let (l, r) = (cell * 2, cell * 2 + 1);
        let what = sums[r].2.or(sums[l].2);
        for row in 0..graph as usize {
            let (x, y) = (left + cell as u16, axis - 1 - row as u16);
            if let Some(role) = what {
                let c = bar(fill(height(l), row), fill(height(r), row));
                p.put(x, y, c.encode_utf8(&mut [0; 4]), p.s(role));
            } else if row == 0 {
                let running = |i| live.ran.iter().any(|r| (r.0..r.1).contains(&cols.time(i)));
                if !running(l) && !running(r) {
                    p.put(x, y, "⣀", p.s(Role::Border));
                }
            }
        }
    }
    let scale = match (live.top(Download), live.top(Upload)) {
        (Some(d), Some(u)) if d != u => format!("full height ↓ {}  ↑ {}", rate(d), rate(u)),
        (Some(d), _) | (None, Some(d)) => format!("0 to {}", rate(d)),
        _ => String::new(),
    };
    p.put(left, axis, &scale, label);
    p.right(left + width, axis, "now", label);
}

fn delays(p: &mut Pen, live: &Live, a: Rect, now: Instant) {
    let (text, second) = (p.bold(Role::Text), p.s(Role::Second));
    let title = "delay, there and back";
    let air = u16::from(p.h() >= 28);
    let y = a.y + 1 + air;
    if !live.any_delay && live.since_began(now) > 1.5 {
        p.panel(a, title, "last 20 s");
        p.put(3, y, "No small packet has come back yet.", text);
        let more =
            "The firewall may be blocking UDP. The speed test carries on, with no delay figures.";
        p.para(3, y + 1, a.width - 6, more, second);
        return;
    }
    let t = live.since_began(now);
    let (left, width) = (a.x + 2, a.width - 4);
    let bottom = a.bottom() - 2;
    let rows = (bottom + 1 - (y + 3 + air)) as usize;
    let cols = Columns::new(width, t);
    // The slowest packet in each step, so a spike is never averaged away.
    let mut worst = vec![0.0f64; cols.count as usize];
    for (at, ms) in &live.delays {
        if let Some(i) = cols.at(*at) {
            worst[i] = worst[i].max(*ms);
        }
    }
    let peak = worst.iter().copied().fold(0.0, f64::max);
    let idle = live.idle().filter(|i| *i > 0.0);
    // Idle ends on a row's edge: `under` rows for idle, the rest for more.
    let (under, top) = match idle {
        Some(i) => (1..rows)
            .rev()
            .map(|k| (k, i * rows as f64 / k as f64))
            .find(|(_, top)| *top >= peak * 1.02)
            .unwrap_or((1, round_up(peak.max(i * 1.01)))),
        None => (rows, round_up(peak.max(0.001))),
    };
    let height = |ms: f64| {
        if ms <= 0.0 {
            return 0.0;
        }
        let high = match idle {
            Some(i) if ms > i => under as f64 + (ms - i) / (top - i) * (rows - under) as f64,
            Some(i) => ms / i * under as f64,
            None => ms / top * rows as f64,
        };
        high.max(0.25)
    };
    for cell in 0..width as usize {
        let (l, r) = (height(worst[cell * 2]), height(worst[cell * 2 + 1]));
        for row in 0..rows {
            let c = bar(fill(l, row), fill(r, row));
            let role = if row >= under {
                Role::Added
            } else {
                Role::Idle
            };
            let (x, y) = (left + cell as u16, bottom - row as u16);
            if c != ' ' {
                p.put(x, y, c.encode_utf8(&mut [0; 4]), p.s(role));
            } else if row == 0 {
                p.put(x, y, "⣀", p.s(Role::Border));
            }
        }
    }
    let scale = if peak > 0.0 {
        format!("the same 20 s, 0 to {} ms", short_delay(top))
    } else {
        "the same 20 s".into()
    };
    p.panel(a, title, &scale);

    let last: Vec<f64> = live
        .delays
        .iter()
        .rev()
        .take_while(|d| t - d.0 < 1.0)
        .map(|d| d.1)
        .collect();
    let mid = stats::median(&last);
    let figure = mid.map(about);
    let unit = if mid.is_some() { "ms" } else { "" };
    let x = number(p, y, figure.as_deref(), unit, Role::Text);
    let says = match (live.step, mid, idle) {
        (Step::Idle, _, _) => "nothing else running".into(),
        // Below a tenth of idle it is noise, not something the transfer did.
        (_, Some(m), Some(i)) if m > i * 1.1 => format!("{} more than idle", about(m - i)),
        (_, Some(_), Some(_)) => "about the same as idle".into(),
        _ => String::new(),
    };
    p.put(x, y, &says, text);
    let x = a.width / 2;
    if let Some(i) = idle {
        p.put(x, y, &format!("idle  {} ms", delay(i)), second);
    }
    let (sent, lost) = live.probes(now);
    let says = format!("lost  {} of {} packets", count(lost), count(sent));
    p.put(x, y + 2, &says, second);
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Round 4 of 5 on a 100 Mbit/s link, 31 s before the end.
    pub fn slower(mut l: Live, times: f64) -> Live {
        for d in &mut l.delays {
            d.1 *= times;
        }
        for r in &mut l.rows {
            r.idle = r.idle.map(|v| v * times);
        }
        l
    }

    pub fn sample(setup: Setup, now: Instant) -> Live {
        let mut l = Live::new(setup, now - Duration::from_secs(69));
        l.any_delay = true;
        for i in 0..4 {
            let done = i < 3;
            l.rows.resize(i + 1, Row::default());
            l.rows[i] = Row {
                idle: Some(20.1),
                speed: [done.then_some(94.1), done.then_some(94.0)],
                sent: if done { 1290 } else { 290 },
                lost: 0,
            };
        }
        l.round = 4;
        l.step = Step::Transfer(Download);
        let go = now - Duration::from_millis(4600);
        (l.go, l.step_at) = (Some(go), go);
        l.peak = [94.4, 94.3];
        // 20 s back: download, a pause, upload, a pause, idle, a pause, now.
        let end = l.since_began(now);
        let ago = |s: f64| end - s;
        for (from, to, d) in [
            (24.6, 17.6, Download),
            (16.6, 9.6, Upload),
            (4.6, 0.0, Download),
        ] {
            l.ran.push_back((ago(from), ago(to)));
            let mut s = from;
            while s > to {
                let warm = from - s;
                let speed = if warm < 0.5 {
                    94.0 * (warm + 0.1)
                } else {
                    94.2
                };
                l.speeds.push_back(Speed {
                    at: ago(s),
                    over: 0.1,
                    mbps: speed,
                    direction: d,
                    warm_up: warm < 2.0,
                });
                l.delays
                    .push_back((ago(s), 20.1 + 12.0 * (warm * 2.0).min(1.0)));
                s -= 0.1;
            }
            if d == Upload {
                for i in 0..30 {
                    l.delays.push_back((ago(8.6 - f64::from(i) * 0.1), 20.1));
                }
            }
        }
        l
    }

    #[test]
    fn round_figures() {
        assert_eq!(
            [94.0, 100.0, 101.0, 912.0, 2354.0].map(round_up),
            [100.0, 100.0, 150.0, 1000.0, 2500.0]
        );
    }

    #[test]
    fn bars_fill_from_the_bottom() {
        assert_eq!((bar(0, 0), bar(4, 4), bar(1, 1)), (' ', '⣿', '⣀'));
        assert_eq!([0, 1, 2].map(|r| fill(1.5, r)), [4, 2, 0]);
    }

    #[test]
    fn a_very_wide_graph_has_no_gaps() {
        use super::super::theme::{Theme, ThemeName};
        let now = Instant::now();
        let l = sample(super::super::fixture::setup(), now);
        let mut b = ratatui::buffer::Buffer::empty(Rect::new(0, 0, 400, 50));
        draw(
            &mut Pen::new(&mut b, Theme::Named(ThemeName::Dark)),
            &l,
            "x",
            now,
        );
        // Upload ran from 16.6 to 9.6 s ago, in a graph 396 cells wide.
        for x in 100..200 {
            assert_eq!(b[(x, 12)].symbol(), "⣿", "column {x}");
        }
    }

    #[test]
    fn a_probe_is_lost_only_after_a_second() {
        let now = Instant::now();
        let mut l = sample(super::super::fixture::setup(), now - Duration::from_secs(1));
        l.hear(Reading::Step {
            round: 5,
            step: Step::Idle,
        });
        l.hear(Reading::Probing(now - Duration::from_millis(1500)));
        for i in 10..100 {
            if i != 20 && i != 90 {
                l.hear(Reading::Delay {
                    at: now,
                    index: i,
                    ms: 20.0,
                });
            }
        }
        // 500 ms are old enough: probes 10 to 49, of which number 20 is missing.
        assert_eq!(l.step_probes(now), (89, 1));
    }
}
