//! Where the program opens: what this machine shows, and what to do.

use super::draw::*;
use super::theme::Role;
use crate::host::LinkKind;
use crate::net::proto::code_digits;
use crate::net::DEFAULT_PORT;
use crate::session::Options;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use std::net::IpAddr;

/// What the other machine needs to connect to this one.
pub struct Showing {
    pub addrs: Vec<(IpAddr, LinkKind)>,
    pub port: u16,
    pub code: String,
    pub until: String,
    /// The last thing that went wrong, such as a refused client.
    pub news: Option<Shown>,
}

impl Showing {
    pub fn command(&self) -> String {
        let addr = self
            .addrs
            .first()
            .map_or("<this machine's address>".into(), |a| a.0.to_string());
        let port = match self.port {
            DEFAULT_PORT => String::new(),
            port => format!(" --port {port}"),
        };
        format!("netmark {addr}{port} --code {}", self.code)
    }
}

/// An address as the other machine can type it.
pub fn address(host: &str, port: u16) -> String {
    match port {
        DEFAULT_PORT => host.into(),
        port if host.contains(':') => format!("[{host}]:{port}"),
        port => format!("{host}:{port}"),
    }
}

pub struct FormDefaults {
    pub length: usize,
    pub single: bool,
    pub save: bool,
}

/// The other machine's address and code, as typed on one line.
#[derive(Debug, Clone)]
pub struct Entry {
    pub typed: String,
    /// 0 quick, 1 default, 2 careful.
    pub length: usize,
    /// What is missing, after an attempt to start.
    pub missing: Option<&'static str>,
    single: bool,
    save: bool,
}

/// `HOST`, `HOST:PORT` or `[IPV6]:PORT`.
fn target(a: &str) -> Option<(String, u16)> {
    if let Some((host, port)) = a.strip_prefix('[').and_then(|v| v.split_once("]:")) {
        return Some((host.into(), port.parse().ok().filter(|p| *p != 0)?));
    }
    let (host, port) = match a.rsplit_once(':') {
        // More than one colon is an IPv6 address.
        Some((host, port)) if !host.contains(':') => (host, port.parse().ok()?),
        _ => (a, DEFAULT_PORT),
    };
    (!host.is_empty() && !host.starts_with('-') && port != 0).then(|| (host.into(), port))
}

fn looks_like_a_code(s: &str) -> bool {
    code_digits(s).len() == 8 && s.chars().all(|c| c.is_ascii_digit() || c == '-')
}

/// Takes an address and a code, or the whole command the other machine shows.
fn parse(typed: &str) -> Result<(String, u16, String), &'static str> {
    let words: Vec<&str> = typed.split_whitespace().collect();
    let after = |flag: &str| {
        let i = words.iter().position(|w| *w == flag)?;
        words.get(i + 1).copied()
    };
    let Some(first) = words.first() else {
        return Err("Type the address and code the other machine shows.");
    };
    let command = words.contains(&"--code");
    let host = if command {
        match words.get(1) {
            Some(second) if first.ends_with("netmark") => second,
            _ => first,
        }
    } else {
        first
    };
    if looks_like_a_code(host) {
        return Err("Type the address first, then the code.");
    }
    let Some((mut host, mut port)) = target(host) else {
        return Err("That address can't be read. One looks like 192.168.1.37.");
    };
    if let Some(p) = after("--port") {
        port = p.parse().map_err(|_| "That port can't be read.")?;
        host = host.trim_matches(['[', ']']).into();
    }
    let code = if command {
        code_digits(after("--code").unwrap_or(""))
    } else {
        code_digits(&words[1..].concat())
    };
    match code.len() {
        8 => Ok((host, port, code)),
        0 => Err("Now type the 8 digits of its code."),
        _ => Err("The code has 8 digits."),
    }
}

impl Entry {
    pub fn new(typed: String, o: &FormDefaults) -> Self {
        Self {
            typed,
            length: o.length,
            missing: None,
            single: o.single,
            save: o.save,
        }
    }

    pub fn options(&self) -> Result<Options, &'static str> {
        let (host, port, code) = parse(&self.typed)?;
        Ok(Options {
            host,
            port,
            code,
            quick: self.length == 0,
            careful: self.length == 2,
            single: self.single,
            save: self.save,
        })
    }

    /// Enter: a test to start, or what is still missing.
    pub fn start(&mut self) -> Option<Options> {
        match self.options() {
            Ok(o) => return Some(o),
            Err(says) => self.missing = Some(says),
        }
        // After a good address the code comes next, so be ready for it.
        if self.typed.split_whitespace().count() == 1 && !self.typed.ends_with(' ') {
            self.typed.push(' ');
        }
        None
    }

    fn push(&mut self, text: &str) {
        let room = 300usize.saturating_sub(self.typed.len());
        self.typed
            .extend(text.chars().filter(|c| !c.is_control()).take(room));
    }

    /// Something complete replaces what is there. A code goes after an address.
    pub fn paste(&mut self, text: &str) {
        self.missing = None;
        let text = text.trim();
        if parse(text).is_ok() {
            self.typed.clear();
        } else if looks_like_a_code(text) && !self.typed.is_empty() && !self.typed.ends_with(' ') {
            self.typed.push(' ');
        }
        self.push(text);
    }

    /// True if the key belonged to the line being typed.
    pub fn key(&mut self, k: KeyEvent) -> bool {
        let ctrl = k
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match k.code {
            KeyCode::Char('u') if ctrl => self.typed.clear(),
            KeyCode::Char(c) if !ctrl => self.push(c.encode_utf8(&mut [0; 4])),
            KeyCode::Backspace => drop(self.typed.pop()),
            _ => return false,
        }
        self.missing = None;
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Test,
    Alone,
    /// Only while nothing can connect to this machine.
    Listen,
}

pub struct View<'a> {
    /// What this machine shows, or why it can't be reached.
    pub showing: Result<&'a Showing, &'a str>,
    pub entry: &'a Entry,
    pub chosen: Choice,
    pub choices: &'a [Choice],
    pub copied: Option<&'a str>,
}

pub fn draw(p: &mut Pen, v: &View) {
    let (w, h) = (p.w(), p.h());
    let tall = h >= 28;
    let (text, second) = (p.s(Role::Text), p.s(Role::Second));
    let until = v.showing.map_or("not listening".into(), |s| {
        format!("listening until {}", s.until)
    });
    p.header("ready", &until);
    let mut y = 1;
    if let Some(n) = v.showing.ok().and_then(|s| s.news.as_ref()) {
        p.note(1, n);
        y += 1;
    } else if tall {
        y += 1;
    }
    let says = "Run netmark on both machines. On one of them, type what the other one shows.";
    p.put_to(if tall { 3 } else { 1 }, y, w, says, text);
    y += 1 + u16::from(tall);

    let top = this_machine(p, v, y, tall);
    p.panel(Rect::new(0, y, w, top), "this machine shows", "");
    y += top;
    choices(p, v, Rect::new(0, y, w, h - 1 - y), tall, second);
    let keys = [
        ("↵", "start"),
        ("↑↓", "choose"),
        ("tab", "shorter or longer test"),
        ("esc", "quit"),
        ("?", "help"),
    ];
    let says = v.copied.map(|c| format!("✓ {c}")).unwrap_or_default();
    p.footer_saying(&keys, &says, Role::Good);
}

/// Draws the first panel's contents and returns the height it needs.
fn this_machine(p: &mut Pen, v: &View, y: u16, tall: bool) -> u16 {
    let w = p.w();
    let (text, second, label) = (p.s(Role::Text), p.s(Role::Second), p.s(Role::Label));
    let air = u16::from(tall);
    let x = 3;
    let mut row = y + 1 + air;
    let s = match v.showing {
        Ok(s) => s,
        Err(why) => {
            let next = p.put(x, row, "▲ ", p.bold(Role::Warn));
            row = p.para(next, row, w - next - 3, why, p.bold(Role::Text)) + air;
            let says = "The other machine can't connect to this one, but you can still type its address here.";
            return p.para(x, row, w - x - 3, says, second) + air + 1 - y;
        }
    };
    let kind = |k: &LinkKind| match k {
        LinkKind::Wired => "wired",
        LinkKind::Wifi => "Wi-Fi",
        LinkKind::Vpn => "VPN",
        LinkKind::Virtual => "virtual link",
        _ => "other",
    };
    let many = s.addrs.len() > 1;
    let (ip, first) = &s.addrs[0];
    let name = if many {
        format!("address, {}", kind(first))
    } else {
        "address".into()
    };
    let addr = address(&ip.to_string(), s.port);
    let key = p.s(Role::Key);
    let wide = digits_width(&addr);
    let code_at = 56.max(x + wide + 5);
    if ip.is_ipv6() || x + wide + 3 > w {
        p.put(x, row, &name, label);
        p.put(x, row + 1, &addr, p.bold(Role::Text));
        p.put(x, row + 2, "code", label);
        p.digits(x, row + 3, &s.code, key);
        row += 6;
    } else if code_at + digits_width(&s.code) + 2 < w {
        p.put(x, row, &name, label);
        p.digits(x, row + 1, &addr, text);
        p.put(code_at, row, "code", label);
        p.digits(code_at, row + 1, &s.code, key);
        row += 4;
    } else {
        p.put(x, row, &name, label);
        p.digits(x, row + 1, &addr, text);
        p.put(x, row + 4, "code", label);
        p.digits(x, row + 5, &s.code, key);
        row += 8;
    }
    // A command cut short is worse than none. The address and code are above.
    let command = s.command();
    if x + 9 + cells(&command) + 2 <= w {
        let next = p.put(x, row, "or run:  ", label);
        p.put(next, row, &command, second);
        row += 1;
    }
    if many {
        let others: Vec<String> = s.addrs[1..]
            .iter()
            .map(|(a, k)| format!("{} ({})", address(&a.to_string(), s.port), kind(k)))
            .collect();
        let next = p.put(x, row, "also at: ", label);
        p.put_to(next, row, w - 2, &others.join(", "), second);
        row += 1;
    }
    row + 1 - y
}

fn choices(p: &mut Pen, v: &View, a: Rect, tall: bool, second: ratatui::style::Style) {
    let (w, label) = (a.width, p.s(Role::Label));
    p.panel(a, "what do you want to do?", "");
    let mut y = a.y + 1 + u16::from(tall);
    let x = 36;
    for c in v.choices {
        let here = *c == v.chosen;
        if here {
            p.put(3, y, "▸", p.bold(Role::Key));
        }
        let look = p.bold(if here { Role::Key } else { Role::Text });
        let what = match c {
            Choice::Test => "Test with the other machine",
            Choice::Alone => "Check this machine alone",
            Choice::Listen => "Try listening again",
        };
        p.put(5, y, what, look);
        match c {
            Choice::Test => {
                let e = v.entry;
                let mut at = x;
                if w >= 100 || e.typed.is_empty() {
                    at = p.put(x, y, "address and code  ", label);
                }
                // A long line shows its end, where the typing happens.
                let room = usize::from(w - 3 - at);
                let from = e.typed.chars().count().saturating_sub(room);
                let shown: String = e.typed.chars().skip(from).collect();
                let next = p.put(at, y, &shown, p.bold(Role::Text));
                if here {
                    p.put(next, y, "│", p.s(Role::Text));
                }
                match e.missing {
                    Some(says) => {
                        let says = wrap(says, w - x - 4);
                        for (i, l) in says.iter().enumerate() {
                            let mark = if i == 0 { "▲ " } else { "  " };
                            let look = p.s(Role::Warn);
                            p.bits(x, y + 1 + i as u16, &[(mark, look), (l, look)]);
                        }
                        y += says.len() as u16 - 1;
                    }
                    None => {
                        p.put(x, y + 1, "such as 192.168.1.37 6610-0482", label);
                    }
                }
                y += 2;
            }
            Choice::Alone => {
                p.put(x, y, "15 seconds, no network", label);
                y += 1;
            }
            Choice::Listen => {
                p.put(x, y, "so the other machine can connect", label);
                y += 1;
            }
        }
        y += u16::from(tall);
    }
    y += u16::from(tall);
    let end = a.bottom() - 1;
    let length = [
        "Quick test: 3 rounds in 60 s.",
        "Default test: 5 rounds in 100 s.",
        "Careful test: 10 rounds in 200 s.",
    ][v.entry.length];
    let port = v.showing.map_or(DEFAULT_PORT, |s| s.port);
    let fire = format!(
        "Can't connect? Allow port {port}, TCP and UDP, on the machine whose address you type."
    );
    let lines = [
        format!("{length} It fills the link. Nothing is uploaded."),
        fire,
    ];
    for l in lines {
        if y + wrap(&l, w - 6).len() as u16 <= end {
            y = p.para(3, y, w - 6, &l, second) + u16::from(tall);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(typed: &str) -> Entry {
        let o = FormDefaults {
            length: 1,
            single: false,
            save: true,
        };
        Entry::new(typed.into(), &o)
    }
    fn typed(e: &mut Entry, s: &str) {
        for c in s.chars() {
            assert!(e.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)));
        }
    }

    #[test]
    fn typing_an_address_and_a_code_starts_a_test() {
        let mut e = entry("");
        assert!(e.start().is_none() && e.missing.is_some());
        typed(&mut e, "nuc.lan:9000");
        assert!(e.missing.is_none());
        // Enter after the address makes room for the code.
        assert!(e.start().is_none());
        typed(&mut e, "4821-77");
        assert!(e.start().is_none());
        assert_eq!(e.missing, Some("The code has 8 digits."));
        typed(&mut e, "30");
        e.length = 0;
        let o = e.start().unwrap();
        assert_eq!(
            (o.host.as_str(), o.port, o.code.as_str()),
            ("nuc.lan", 9000, "48217730")
        );
        assert!(o.quick && !o.careful && o.save);
    }

    #[test]
    fn a_pasted_command_replaces_what_is_there() {
        for (paste, host, port) in [
            (
                "netmark 192.168.1.20 --code 4821-7730",
                "192.168.1.20",
                DEFAULT_PORT,
            ),
            (
                "./netmark fd00::7 --port 9000 --code 4821-7730",
                "fd00::7",
                9000,
            ),
            ("netmark --code 4821-7730 --port 9000 x", "", 0),
            ("[fd00::7]:9000 4821-7730", "fd00::7", 9000),
            ("10.0.0.2:9000   4821 7730", "10.0.0.2", 9000),
        ] {
            let mut e = entry("10.1.1.1 1111-1111");
            e.paste(&format!("  {paste}\n"));
            if host.is_empty() {
                // The address is not where the command puts it, so nothing is lost.
                assert!(e.typed.starts_with("10.1.1.1"), "{}", e.typed);
                continue;
            }
            assert_eq!(e.typed, paste);
            let o = e.options().unwrap();
            assert_eq!((o.host.as_str(), o.port), (host, port), "{paste}");
            assert_eq!(o.code, "48217730");
        }
    }

    #[test]
    fn an_address_and_a_code_can_be_pasted_one_by_one() {
        let mut e = entry("");
        e.paste("192.168.1.20\n");
        e.paste("4821-7730");
        assert_eq!(e.typed, "192.168.1.20 4821-7730");
    }

    #[test]
    fn odd_lines_are_refused() {
        for bad in [
            "",
            " ",
            ":80 48217730",
            "host:0 48217730",
            "host:99999 48217730",
            "host:x 48217730",
            "4821-7730",
            "4821-7730 10.0.0.1",
            "host 482177301",
            "--code 48217730",
            "host --code",
        ] {
            assert!(entry(bad).options().is_err(), "{bad}");
        }
        assert_eq!(entry("fd00::7 48217730").options().unwrap().host, "fd00::7");
    }

    #[test]
    fn control_keys_are_not_typed() {
        let mut e = entry("abc");
        assert!(!e.key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL)));
        assert_eq!(e.typed, "abc");
        e.key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(e.typed, "");
    }
}
