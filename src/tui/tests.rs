use super::draw::{Pen, Shown};
use super::pages::{self, Message};
use super::result::{self, Finished};
use super::start::{self, Choice, Showing};
use super::theme::{Theme, ThemeName};
use super::{fixture, live, text};
use crate::host::{LinkKind, Note};
use crate::net::live::Problem;
use crate::net::proto::Direction;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::time::Instant;

const DARK: Theme = Theme::Named(ThemeName::Dark);

fn screen(w: u16, h: u16, f: impl FnOnce(&mut Pen)) -> Buffer {
    let mut b = Buffer::empty(Rect::new(0, 0, w, h));
    f(&mut Pen::new(&mut b, DARK));
    b
}

fn showing(addrs: &[(&str, LinkKind)]) -> Showing {
    Showing {
        addrs: addrs
            .iter()
            .map(|(a, k)| (a.parse().unwrap(), k.clone()))
            .collect(),
        port: 28470,
        code: "4821-7730".into(),
        until: "08:22".into(),
        news: None,
    }
}
fn open(p: &mut Pen, s: Result<&Showing, &str>, typed: &str, chosen: Choice, copied: Option<&str>) {
    let defaults = start::FormDefaults {
        length: 1,
        single: false,
        save: true,
    };
    let mut entry = start::Entry::new(typed.into(), &defaults);
    if !typed.is_empty() {
        entry.missing = entry.options().err();
    }
    let all = [Choice::Test, Choice::Alone, Choice::Listen];
    let view = start::View {
        showing: s,
        entry: &entry,
        chosen,
        choices: if s.is_ok() { &all[..2] } else { &all },
        copied,
    };
    start::draw(p, &view);
}
fn message(problem: Option<Problem>, at: Option<(u32, u32)>) -> Message {
    Message {
        problem,
        target: "192.168.1.20".into(),
        port: 28470,
        detail: "the other machine said: something new".into(),
        at,
        code: "482177".into(),
        typed: true,
    }
}

const PROBLEMS: [Option<Problem>; 10] = [
    Some(Problem::NothingListening),
    Some(Problem::Unreachable),
    Some(Problem::NotAllowed),
    Some(Problem::WrongCode),
    Some(Problem::TooSoon),
    Some(Problem::Busy),
    Some(Problem::Versions),
    Some(Problem::SameMachine),
    Some(Problem::Lost),
    None,
];

/// Every screen at one size, by name.
fn all(w: u16, h: u16) -> Vec<(String, Buffer)> {
    let mut out: Vec<(String, Buffer)> = Vec::new();
    let mut add = |name: &str, f: &dyn Fn(&mut Pen)| out.push((name.into(), screen(w, h, f)));
    let one = [("192.168.1.20", LinkKind::Wired)];
    let long = [
        ("192.168.100.200", LinkKind::Wired),
        ("192.168.1.37", LinkKind::Wifi),
        ("100.84.12.6", LinkKind::Vpn),
    ];
    let test = Choice::Test;
    add("open", &|p| open(p, Ok(&showing(&one)), "", test, None));
    let mut many = showing(&long);
    many.port = 9000;
    many.news = Some(Shown {
        label: "refused",
        text: "192.168.1.34 sent a wrong code.".into(),
        bad: false,
    });
    add("open-many", &|p| {
        open(p, Ok(&many), "192.168.1.37:9000 4821-77", test, None)
    });
    let six = showing(&[("fd12:3456:789a:bcde:f012:3456:789a:bcde", LinkKind::Wired)]);
    let name = "a-rather-long-name-for-a-machine.".repeat(4) + "example.com 48217730";
    add("open-six", &|p| open(p, Ok(&six), &name, test, None));
    let used = "Not listening: port 28470 is in use, perhaps by another netmark.";
    add("open-used", &|p| {
        open(p, Err(used), "4821-7730", Choice::Listen, None)
    });
    let client = "192.168.1.34".parse().unwrap();
    add("serving", &|p| {
        pages::serving(
            p,
            client,
            Some(Direction::Download),
            Some(Direction::Download),
        )
    });
    let mut public = fixture::wired();
    public.public = true;
    public.mode = "quick";
    public.plan.rounds = 3;
    add("ask", &|p| pages::ask(p, &public, "203.0.113.40"));
    let now = Instant::now();
    let running = live::tests::sample(fixture::setup(), now);
    add("live", &|p| live::draw(p, &running, "192.168.1.20", now));
    for (name, times) in [("0.001", 0.001), ("0.01", 0.01), ("5", 5.0), ("40", 40.0)] {
        let l = live::tests::slower(live::tests::sample(fixture::setup(), now), times);
        add(&format!("live-delay-{name}"), &|p| {
            live::draw(p, &l, "192.168.1.20", now)
        });
    }
    let mut alone = fixture::slower_link();
    let setup = crate::session::self_check_setup();
    (alone.report.local, alone.report.remote) = (setup.local, setup.remote);
    add("details-self-check", &|p| {
        result::details(p, &alone, 0, None)
    });
    add("quit", &|p| {
        live::draw(p, &running, "192.168.1.20", now);
        pages::quit_box(p, false);
    });
    let runs: [(&str, Finished); 8] = [
        ("again", fixture::again()),
        ("slower-link", fixture::slower_link()),
        ("uneven", fixture::uneven()),
        ("wrong", fixture::wrong()),
        ("fast", fixture::plain(104_000.0, 98_200.0)),
        ("careful", fixture::careful()),
        ("slow", fixture::plain(1.04, 10.0)),
        ("off-the-scale", fixture::plain(400_000.0, 0.2)),
    ];
    for (name, f) in &runs {
        add(&format!("result-{name}"), &|p| result::draw(p, f, None));
        add(&format!("details-{name}"), &|p| {
            result::details(p, f, 0, None)
        });
    }
    let mut noted = fixture::slower_link();
    noted.report.idle_delay = None;
    for label in ["Wi-Fi", "battery", "busy", "VPN"] {
        noted.report.warnings.push(Note::new(
            label,
            "A sentence about it, as long as these are.",
        ));
    }
    add("result-notes", &|p| result::draw(p, &noted, None));
    add("details-notes", &|p| result::details(p, &noted, 9, None));
    add("help", &pages::help);
    for (i, problem) in PROBLEMS.iter().enumerate() {
        let at = (i % 2 == 0).then_some((4, 5));
        add(&format!("message-{i}"), &|p| {
            pages::message(p, &message(*problem, at))
        });
    }
    let alone = live::tests::sample(crate::session::self_check_setup(), now);
    add("self-check-live", &|p| live::draw(p, &alone, "itself", now));
    add("self-check", &|p| {
        pages::self_check(
            p,
            &fixture::plain(38_400.0, 39_000.0).report,
            "25 Dec 2026 08:20",
            None,
        )
    });
    out
}

/// Writes every screen for a person or a script to look at.
#[test]
#[ignore = "writes files; run with NETMARK_SCREENS=folder"]
fn dump() {
    let to = std::env::var("NETMARK_SCREENS").expect("a folder");
    for (w, h) in [
        (80, 24),
        (100, 28),
        (100, 30),
        (120, 30),
        (145, 42),
        (171, 41),
    ] {
        for (name, b) in all(w, h) {
            std::fs::write(format!("{to}/{name}-{w}x{h}.txt"), text(&b)).unwrap();
            let look: Vec<_> = b
                .content
                .iter()
                .map(|c| (c.symbol(), format!("{:?}", c.fg), c.modifier.bits()))
                .collect();
            let json = serde_json::to_string(&(w, h, look)).unwrap();
            std::fs::write(format!("{to}/{name}-{w}x{h}.json"), json).unwrap();
        }
    }
}

#[test]
fn borders_are_whole_at_every_size() {
    for w in [80, 81, 99, 100, 119, 144, 145, 171, 240] {
        for h in [24, 25, 27, 28, 30, 38, 41, 42, 60] {
            for (name, b) in all(w, h) {
                if name == "quit" {
                    continue;
                }
                let at = |x: u16, y: u16| b[(x, y)].symbol().to_string();
                for y in 1..h - 1 {
                    let (l, r) = (at(0, y), at(w - 1, y));
                    let pair = [("│", "│"), ("╭", "╮"), ("╰", "╯")];
                    let boxed = pair.iter().any(|p| l == p.0);
                    if boxed {
                        assert!(
                            pair.contains(&(l.as_str(), r.as_str())),
                            "{name} {w}x{h} row {y}\n{}",
                            text(&b)
                        );
                    }
                }
                // Panels reach down to the footer.
                assert_eq!(at(0, h - 2), "╰", "{name} {w}x{h}\n{}", text(&b));
            }
        }
    }
}

#[test]
fn copy_messages_never_cover_a_key() {
    let says = "sent to your terminal's clipboard";
    let one = showing(&[("192.168.1.20", LinkKind::Wired)]);
    let f = fixture::slower_link();
    for w in 80..150 {
        for b in [
            screen(w, 24, |p| open(p, Ok(&one), "", Choice::Test, Some(says))),
            screen(w, 24, |p| {
                pages::self_check(p, &f.report, "now", Some(says))
            }),
            screen(w, 24, |p| result::draw(p, &f, Some(says))),
            screen(w, 24, |p| result::details(p, &f, 0, Some(says))),
        ] {
            let t = text(&b);
            let last = t.lines().last().unwrap();
            let (keys, _) = last.split_once("  ✓ ").expect(last);
            assert!(
                keys.contains(" quit") && keys.trim_end().ends_with("? help"),
                "{last}"
            );
            assert!(last.ends_with(says), "{last}");
        }
    }
}

#[test]
fn small_windows_never_panic() {
    for w in 1..80 {
        for h in 1..24 {
            screen(w, h, |p| {
                pages::too_small(p, "live test", Some("round 4 of 5, download, 31 s left"))
            });
        }
    }
}

#[test]
fn a_result_always_shows_what_matters() {
    for (w, h) in [(80, 24), (100, 28), (145, 41), (171, 41)] {
        for f in [fixture::slower_link(), fixture::uneven(), fixture::wrong()] {
            let t = text(&screen(w, h, |p| result::draw(p, &f, None)));
            let d = text(&screen(w, h, |p| result::details(p, &f, 0, None)));
            assert!(d.contains("middle") && d.contains("fullest core"), "{d}");
            for want in [
                "↓ download",
                "↑ upload",
                "what probably limits it",
                "downloading",
                "uploading",
                "small packets",
                "✓ saved",
            ] {
                assert!(t.contains(want), "{want} missing at {w}x{h}\n{t}");
            }
        }
        let t = text(&screen(w, h, |p| result::draw(p, &fixture::wrong(), None)));
        assert!(
            t.contains("do not trust") && !t.contains("1 GB arrives"),
            "{t}"
        );
    }
}

#[test]
fn ansi_theme_never_sends_a_fixed_colour() {
    use ratatui::style::Color;
    let mut b = Buffer::empty(Rect::new(0, 0, 145, 42));
    let f = fixture::uneven();
    for theme in [Theme::Named(ThemeName::Terminal), Theme::Mono] {
        result::draw(&mut Pen::new(&mut b, theme), &f, None);
        assert!(!b
            .content
            .iter()
            .any(|c| matches!(c.fg, Color::Rgb(..)) || matches!(c.bg, Color::Rgb(..))));
    }
}
