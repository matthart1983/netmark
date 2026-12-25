//! The quieter screens: waiting, serving, before a test, messages and help.

use super::draw::*;
use super::theme::Role;
use crate::net::live::Problem;
use crate::net::proto::Direction::{self, Download, Upload};
use crate::report::{Report, Verdict};
use crate::session::Setup;
use ratatui::layout::Rect;
use std::net::IpAddr;

/// The waiting machine while a test runs. `None` is the idle delay step.
pub fn serving(p: &mut Pen, client: IpAddr, now: Option<Direction>, last: Option<Direction>) {
    let (w, h) = (p.w(), p.h());
    p.header("serving a test", &format!("client {client}"));
    p.panel(Rect::new(0, 1, w, h - 2), "a test is running", "");
    let x = (w - 62) / 2;
    let mut y = (h - 13) / 2;
    let says = match now {
        Some(Download) => "Download: this machine is sending.",
        Some(Upload) => "Upload: this machine is receiving.",
        None => "Idle delay: only small packets.",
    };
    p.put(x, y, says, p.bold(Role::Text));
    let (second, label) = (p.s(Role::Second), p.s(Role::Label));
    let look = "Look at the other machine for the live test and the result.";
    p.put(x, y + 2, look, second);
    y += 5;
    let steps = [
        (None, "idle delay", "small packets, there and back"),
        (Some(Download), "download", "this machine sends"),
        (Some(Upload), "upload", "this machine receives"),
    ];
    // Between two transfers, the first one is done and the next has not begun.
    let at = match (now, last) {
        (Some(Download), _) => 1,
        (Some(Upload), _) => 2,
        _ => 0,
    };
    for (i, (d, what, does)) in steps.into_iter().enumerate() {
        let (mark, style) = match i.cmp(&at) {
            std::cmp::Ordering::Less => ("✓", p.s(Role::Label)),
            std::cmp::Ordering::Greater => ("·", p.s(Role::Label)),
            _ => ("▸", p.bold(d.map_or(Role::Text, role))),
        };
        p.put(x, y, &format!("{mark} {what}"), style);
        p.put(x + 16, y, does, if i == at { second } else { label });
        y += 2;
    }
    let still = "This screen stays still so it does not disturb the test.";
    p.put(x, y + 1, still, p.s(Role::Label));
    p.footer(&[("q", "quit"), ("?", "help")]);
}

/// The only time it stops to ask: the traffic would leave the local network.
pub fn ask(p: &mut Pen, s: &Setup, target: &str) {
    let (w, h) = (p.w(), p.h());
    p.header("ready to start", &format!("going to {target}"));
    p.panel(Rect::new(0, 1, w, h - 2), "this crosses the internet", "");
    let (text, second, label) = (p.s(Role::Text), p.s(Role::Second), p.s(Role::Label));
    let plan = &s.plan;
    let link = f64::from(s.link_mbps().unwrap_or(1000));
    let gb = match plan.bytes_at(link) / 1e9 {
        v if v >= 99.95 => format!("{v:.0}"),
        v if v >= 9.995 => format!("{v:.1}"),
        v => format!("{v:.2}"),
    };
    let y = if h >= 28 { 4 } else { 3 };
    let x = p.digits(3, y, &gb, p.s(Role::Warn)) + 2;
    let says = format!("GB at {}, less if slower", rate(link));
    p.put(x, y, &says, p.bold(Role::Text));
    let says = format!(
        "about half each way, over {} seconds",
        plan.length().as_secs()
    );
    p.put(x, y + 2, &says, second);
    let mut y = y + 5;
    for (says, look) in [
        ("It may cost money or count against a data limit.", text),
        ("The test data is filler. It is not encrypted.", second),
        ("Nothing has been sent yet.", label),
    ] {
        p.put(3, y, says, look);
        y += 2;
    }
    if s.mode == "quick" {
        let says =
            "This is a quick test, the usual length over the internet. --careful runs longer.";
        p.para(3, y, w - 6, says, label);
    }
    p.footer(&[("↵", "start"), ("esc", "cancel"), ("?", "help")]);
}

/// Why a test could not start, or stopped, and what to do about it.
pub struct Message {
    pub problem: Option<Problem>,
    pub target: String,
    pub port: u16,
    /// The plain text, for problems without a page of their own.
    pub detail: String,
    /// Where it stopped, once running.
    pub at: Option<(u32, u32)>,
    /// The code's digits, as shown or typed.
    pub code: String,
    pub typed: bool,
}

impl Message {
    /// Whether a new code could help, so the person can type one.
    pub fn takes_code(&self) -> bool {
        use Problem::*;
        matches!(
            self.problem,
            Some(NothingListening | WrongCode | TooSoon | Lost)
        )
    }
    pub fn can_retry(&self) -> bool {
        !matches!(self.problem, Some(Problem::Versions | Problem::SameMachine))
    }
}

pub fn message(p: &mut Pen, m: &Message) {
    use Problem::*;
    let (w, h) = (p.w(), p.h());
    let what = if m.at.is_some() {
        "test stopped"
    } else {
        "can't start"
    };
    p.header(what, "");
    p.panel(Rect::new(0, 1, w, h - 2), "", "");
    let x = (w - 66) / 2;
    let mut y = h * 3 / 10;
    let (second, bold) = (p.s(Role::Second), p.bold(Role::Text));
    let command = p.bold(Role::Text);
    let target = &m.target;
    let (title, lines): (String, Vec<(String, bool)>) = match m.problem {
        Some(NothingListening) => (
            format!("Nothing is listening at {target}."),
            vec![
                ("Start netmark on that machine first:".into(), false),
                ("netmark".into(), true),
            ],
        ),
        Some(Unreachable) => (
            format!("{target} can't be reached."),
            vec![
                ("Check the address, and that both machines are on the same network.".into(), false),
                (format!("A firewall may be blocking port {}. Allow TCP and UDP on it.", m.port), false),
            ],
        ),
        Some(NotAllowed) => (
            "The other machine closed the connection.".into(),
            vec![
                ("If you are not on the same private network, start it there with:".into(), false),
                ("netmark serve --allow-public".into(), true),
            ],
        ),
        Some(WrongCode) => (
            "That code is wrong.".into(),
            vec![("The other machine's screen shows it.".into(), false)],
        ),
        Some(TooSoon) => (
            "Too soon after a wrong code.".into(),
            vec![("Wait a second, then try again.".into(), false)],
        ),
        Some(Busy) => (
            "The other machine is busy.".into(),
            vec![("It is running a test with another client. Try again when that finishes.".into(), false)],
        ),
        Some(Versions) => (
            "The two machines run different versions.".into(),
            vec![
                (format!("This one has netmark {}. On the other, run:", env!("CARGO_PKG_VERSION")), false),
                ("netmark --version".into(), true),
                ("Install the same version on both, then start again.".into(), false),
            ],
        ),
        Some(SameMachine) => (
            "That address is this same machine.".into(),
            vec![
                ("A network test needs two machines. To see what this one can push through itself, run:".into(), false),
                ("netmark self-check".into(), true),
            ],
        ),
        Some(Lost) => (
            "The other machine stopped, or lost its network.".into(),
            vec![(
                match m.at {
                    Some((n, of)) => format!("The test ended in round {n} of {of}. A test that stops early has no result."),
                    None => "A test that stops early has no result.".into(),
                },
                false,
            )],
        ),
        None => (
            if m.at.is_some() { "The test stopped." } else { "The test could not start." }.into(),
            vec![(m.detail.clone(), false)],
        ),
    };
    let next = p.put(x, y, "✕", p.bold(Role::Bad));
    p.put_to(next + 1, y, w - 2, &title, bold);
    y += 2;
    for (text, is_command) in &lines {
        let look = if *is_command { command } else { second };
        y = p.para(x + 2, y, w - x - 4, text, look) + 1;
    }
    if m.takes_code() {
        let says = match m.problem {
            Some(NothingListening) => "It shows a new code. Type it here:",
            Some(Lost) => "If netmark was restarted there, type its new code:",
            _ => "Type the code here:",
        };
        let next = p.put(x + 2, y, says, second);
        let next = p.put(next + 2, y, &code(&m.code), p.bold(Role::Key));
        p.put(next, y, "│", p.s(Role::Text));
        let does = if m.at.is_some() {
            "run again"
        } else {
            "try this code"
        };
        if m.code.len() == 8 {
            p.footer(&[("↵", does), ("esc", "back"), ("q", "quit"), ("?", "help")]);
        } else {
            p.footer(&[
                ("0-9", "type the code"),
                ("esc", "back"),
                ("q", "quit"),
                ("?", "help"),
            ]);
        }
    } else if m.can_retry() {
        p.footer(&[
            ("r", "try again"),
            ("esc", "back"),
            ("q", "quit"),
            ("?", "help"),
        ]);
    } else {
        p.footer(&[("esc", "back"), ("q", "quit"), ("?", "help")]);
    }
}

/// A short wait, such as while connecting.
pub fn busy(p: &mut Pen, what: &str, title: &str, says: &str) {
    let (w, h) = (p.w(), p.h());
    p.header(what, "");
    p.panel(Rect::new(0, 1, w, h - 2), "", "");
    let (x, y) = ((w - 66) / 2, h * 3 / 10);
    p.put_to(x + 2, y, w - 2, title, p.bold(Role::Text));
    p.para(x + 2, y + 2, w - x - 4, says, p.s(Role::Second));
    p.footer(&[("esc", "back"), ("q", "quit"), ("?", "help")]);
}

pub fn self_check(p: &mut Pen, r: &Report, when: &str, copied: Option<&str>) {
    let (w, h) = (p.w(), p.h());
    p.header("self-check", &format!("{} rounds, {when}", r.params.rounds));
    p.panel(
        Rect::new(0, 1, w, h - 2),
        "this machine, talking to itself",
        "",
    );
    let slow = if r.upload.summary.median < r.download.summary.median {
        &r.upload
    } else {
        &r.download
    };
    let s = &slow.summary;
    let x = if w >= 100 {
        14 + (w - 100) * 24 / 45
    } else {
        4
    };
    let (text, second) = (p.s(Role::Text), p.s(Role::Second));
    let big = w >= 145 && h >= 36;
    let tall = if big { 5 } else { 3 };
    let mut y = if big {
        13
    } else {
        (h.saturating_sub(tall + 13)) / 2
    };
    p.put(x, y, "It is not a network speed.", p.bold(Role::Text));
    y += 2;
    let scale = Scale::of(s.median);
    let number = scale.show(s.median);
    let next = if big {
        p.digits_big(x, y, &number, text) + 6
    } else {
        p.digits(x, y, &number, text) + 3
    };
    y += tall;
    p.put(next, y - 1, scale.unit, p.bold(Role::Text));
    y += if h >= 28 { 2 } else { 1 };
    let says = format!(
        "{} rounds, {} {}",
        r.params.rounds,
        scale.range(s),
        scale.unit
    );
    p.put(x, y, &says, second);
    y += 2;
    p.put(
        x,
        y,
        "This is the most netmark can push through this machine.",
        second,
    );
    p.put(
        x,
        y + 1,
        "A network test from here can't show more than about this.",
        second,
    );
    y += 3;
    if slow.limit.verdict == Verdict::CpuCore {
        let ends = slow.sender.iter().chain(&slow.receiver);
        let core = ends.filter_map(|e| e.busiest_cpu_ours).fold(0.0, f64::max);
        let says = format!(
            "Likely limited by: one CPU core. The busiest one was {:.0}% busy.",
            core * 100.0
        );
        p.put(x, y, &says, second);
        y += 2;
    }
    let mut says = String::from("It is the slower of sending and receiving.");
    if let Some(d) = &r.idle_delay {
        says += &format!(
            " Of any delay netmark reports, about {} ms is this machine and the tool.",
            about(d.summary.median)
        );
    }
    p.para(x, y, 68.min(w - x - 2), &says, second);
    let keys = [
        ("q", "quit"),
        ("d", "details"),
        ("r", "run again"),
        ("c", "copy"),
        ("esc", "back"),
        ("?", "help"),
    ];
    p.footer_saying(&keys, &ticked(copied), Role::Good);
}

fn ticked(copied: Option<&str>) -> String {
    copied.map(|c| format!("✓ {c}")).unwrap_or_default()
}

pub fn quit_box(p: &mut Pen, serving: bool) {
    let (w, h) = (p.w(), p.h());
    let a = Rect::new((w - 44) / 2, if h >= 28 { 6 } else { 5 }, 44, 6);
    p.clear(a);
    p.boxed(a, "Stop the test?", "", Role::Warn);
    let says = if serving {
        "The other machine gets no result."
    } else {
        "A stopped test has no result."
    };
    p.put(a.x + 2, a.y + 1, says, p.s(Role::Second));
    let (key, label) = (p.bold(Role::Key), p.s(Role::Second));
    p.bits(
        a.x + 2,
        a.y + 3,
        &[("y", key), (" / ", label), ("q", key), (" stop", label)],
    );
    p.bits(
        a.x + 2,
        a.y + 4,
        &[("any other key", key), (" keep going", label)],
    );
}

/// `running` is a line about the test in progress, if there is one.
pub fn too_small(p: &mut Pen, what: &str, running: Option<&str>) {
    let (w, h) = (p.w(), p.h());
    p.header(what, "");
    if h < 4 || w < 10 {
        return;
    }
    p.panel(Rect::new(0, 1, w, h - 2), "window too small", "");
    let size = format!("This window is {w}x{h}. netmark needs {}x{}.", MIN.0, MIN.1);
    let mut lines = vec![(size.as_str(), true)];
    if let Some(r) = running {
        lines.push(("The test is still running and is not affected.", false));
        lines.push((r, false));
    }
    lines.push(("Make the window bigger to see it.", false));
    let x = if w >= 60 { 6 } else { 2 };
    let gap = if h >= 14 { 1 } else { 0 };
    let mut y = if h >= 16 { 5 } else { 2 };
    for (text, strong) in lines {
        let look = if strong {
            p.bold(Role::Text)
        } else {
            p.s(Role::Second)
        };
        let rows = wrap(text, w - x - 2);
        for r in rows {
            if y < h - 2 {
                p.put(x, y, &r, look);
            }
            y += 1;
        }
        y += gap;
    }
    p.footer(&[("q", "quit")]);
}

pub fn help(p: &mut Pen) {
    let (w, h) = (p.w(), p.h());
    let small = w < 100 || h < 28;
    p.header("help", concat!("netmark ", env!("CARGO_PKG_VERSION")));
    let left = match w {
        145.. => 46,
        100.. => 34,
        _ => 32,
    };
    p.panel(Rect::new(0, 1, left, h - 2), "keys", "");
    p.panel(
        Rect::new(left, 1, w - left, h - 2),
        "what each number means",
        "",
    );
    let (second, bold) = (p.s(Role::Second), p.bold(Role::Text));
    let bottom = h - 2;
    // Rows apart when the window is tall enough.
    let gap = u16::from(h >= 40);
    let keys = [
        ("q", "quit, asks during a test"),
        ("esc", "back, or leave"),
        ("?", "this help"),
        ("↵", "start, or try a code"),
        ("tab", "shorter or longer test"),
        ("d", "details and results"),
        ("r", "run again and compare"),
        ("c", "copy as text"),
        ("↑↓", "choose, or scroll"),
        ("^y", "copy the command"),
    ];
    let mut y = 2 + gap;
    for (k, does) in keys {
        p.put(2, y, k, p.bold(Role::Key));
        p.put_to(6, y, left - 1, does, second);
        y += 1 + gap;
    }
    y += 1;
    let marks = [
        ("✓", Role::Good, "fine"),
        ("▲", Role::Warn, "needs attention"),
        ("✕", Role::Bad, "failed, or don't trust it"),
        ("?", Role::Second, "we could not tell"),
        ("—", Role::Label, "not measured"),
    ];
    if y + 6 <= bottom {
        p.put(2, y, "marks", bold);
        for (i, (m, look, says)) in marks.into_iter().enumerate() {
            p.put(2, y + 1 + i as u16, m, p.bold(look));
            p.put_to(6, y + 1 + i as u16, left - 1, says, second);
        }
    }

    let long: &[(&str, &str)] = &[
        (
            "download, upload",
            "How fast data moves to this machine, and from it. The middle round of the run.",
        ),
        (
            "steady, unstable",
            "How closely the rounds agree. Unstable means don't compare this figure.",
        ),
        (
            "idle delay",
            "How long a small packet takes, there and back, with nothing else running.",
        ),
        (
            "+12",
            "What a big transfer adds to that delay. Calls and games feel this.",
        ),
        (
            "99 in 100 within",
            "Only one packet in a hundred was slower than this.",
        ),
        (
            "jitter",
            "How much the delay changes from one packet to the next.",
        ),
        ("lost packets", "Small packets that never came back."),
        (
            "what limits it",
            "What is holding the speed back, as far as we can tell.",
        ),
        (
            "sent again",
            "The share of data lost on the way and sent a second time. Linux only.",
        ),
        (
            "fullest core",
            "The CPU core with the most work. Near 100% it can limit the speed.",
        ),
    ];
    let short: &[(&str, &str)] = &[
        ("download, upload", "Speed to here, and from here."),
        ("steady, unstable", "How closely the rounds agree."),
        (
            "idle delay",
            "A small packet, there and back, with nothing running.",
        ),
        ("+12", "Delay a big transfer adds."),
        ("99 in 100 within", "One in a hundred was slower."),
        ("jitter", "Change between two packets."),
        ("lost packets", "Packets that never came back."),
        ("what limits it", "What holds the speed back."),
        ("sent again", "Data lost and sent twice."),
        ("fullest core", "Near 100% it can limit speed."),
    ];
    let x = left + 2;
    let pad = if w >= 145 { 20 } else { 19 };
    let mut y = 2 + gap;
    for (what, says) in if small { short } else { long } {
        let rows = wrap(says, w - x - pad - 2).len() as u16;
        if y + rows > bottom {
            break;
        }
        p.put(x, y, what, bold);
        y = p.para(x + pad, y, w - x - pad - 2, says, second) + gap;
    }
    if gap > 0 {
        for says in [
            "Live numbers are progress readings. Only the result screen shows the result.",
            "Nothing is uploaded. Saved files leave out names and addresses.",
        ] {
            if y + 1 < bottom {
                p.put_to(x, y + 1, w - 1, says, second);
            }
            y += 2;
        }
    }
    p.footer(&[("esc", "back"), ("q", "quit")]);
}
