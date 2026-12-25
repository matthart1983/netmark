//! Shared pieces: text, panels, big digits, header, footer and formats.

use super::theme::{Role, Theme};
use crate::host::{Link, LinkKind, System};
use crate::net::proto::Direction;
use crate::stats::Summary;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

/// The layouts, by window size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Size {
    TooSmall,
    Small,
    Normal,
    /// Room for digits twice the size.
    Big,
}

pub const MIN: (u16, u16) = (80, 24);

pub struct Pen<'a> {
    pub b: &'a mut Buffer,
    pub t: Theme,
}

/// A piece of text and its look.
pub type Bit<'a> = (&'a str, Style);

pub fn cells(s: &str) -> u16 {
    s.chars().count() as u16
}

impl<'a> Pen<'a> {
    pub fn new(b: &'a mut Buffer, t: Theme) -> Self {
        let area = b.area;
        b.reset();
        b.set_style(area, t.style(Role::Text).patch(t.background()));
        Self { b, t }
    }
    pub fn w(&self) -> u16 {
        self.b.area.width
    }
    pub fn h(&self) -> u16 {
        self.b.area.height
    }
    pub fn size(&self) -> Size {
        match (self.w(), self.h()) {
            (w, h) if w >= 145 && h >= 36 => Size::Big,
            (w, h) if w >= 100 && h >= 28 => Size::Normal,
            (w, h) if w >= MIN.0 && h >= MIN.1 => Size::Small,
            _ => Size::TooSmall,
        }
    }
    pub fn s(&self, r: Role) -> Style {
        self.t.style(r)
    }
    pub fn bold(&self, r: Role) -> Style {
        self.s(r).add_modifier(Modifier::BOLD)
    }

    /// Writes text, cut off at the window's edge, and returns the next column.
    pub fn put(&mut self, x: u16, y: u16, text: &str, style: Style) -> u16 {
        if x >= self.w() || y >= self.h() {
            return x;
        }
        self.b
            .set_stringn(x, y, text, (self.w() - x) as usize, style)
            .0
    }
    /// As `put`, but stops before column `end`.
    pub fn put_to(&mut self, x: u16, y: u16, end: u16, text: &str, style: Style) -> u16 {
        let room = end.saturating_sub(x) as usize;
        let cut: String = if text.chars().count() > room {
            let mut c: String = text.chars().take(room.saturating_sub(1)).collect();
            if room > 0 {
                c.push('…');
            }
            c
        } else {
            text.into()
        };
        self.put(x, y, &cut, style)
    }
    pub fn bits(&mut self, mut x: u16, y: u16, bits: &[Bit]) -> u16 {
        for (text, style) in bits {
            x = self.put(x, y, text, *style);
        }
        x
    }
    /// Text whose last cell is just before column `end`.
    pub fn right(&mut self, end: u16, y: u16, text: &str, style: Style) {
        self.put(end.saturating_sub(cells(text)), y, text, style);
    }

    pub fn clear(&mut self, a: Rect) {
        let style = self.s(Role::Text).patch(self.t.background());
        for y in a.y..a.bottom().min(self.h()) {
            for x in a.x..a.right().min(self.w()) {
                self.b[(x, y)].reset();
                self.b[(x, y)].set_style(style);
            }
        }
    }

    pub fn panel(&mut self, a: Rect, title: &str, right: &str) {
        self.boxed(a, title, right, Role::Border);
    }
    pub fn boxed(&mut self, a: Rect, title: &str, right: &str, border: Role) {
        if a.width < 4 || a.height < 2 {
            return;
        }
        let line = self.s(border);
        let bar = "─".repeat(a.width as usize - 2);
        self.put(a.x, a.y, &format!("╭{bar}╮"), line);
        self.put(a.x, a.bottom() - 1, &format!("╰{bar}╯"), line);
        for y in a.y + 1..a.bottom() - 1 {
            self.put(a.x, y, "│", line);
            self.put(a.right() - 1, y, "│", line);
        }
        if !title.is_empty() {
            let title = format!(" {title} ");
            self.put_to(a.x + 1, a.y, a.right() - 1, &title, self.bold(Role::Text));
        }
        // When both do not fit, the title stays.
        if !right.is_empty() && cells(title) + cells(right) + 7 <= a.width {
            let right = format!(" {right} ");
            self.right(a.right() - 1, a.y, &right, self.s(Role::Label));
        }
    }

    pub fn header(&mut self, what: &str, right: &str) {
        let (key, text) = (self.bold(Role::Key), self.bold(Role::Text));
        let x = self.bits(1, 0, &[("◉ netmark", key), ("  ", text), (what, text)]);
        let end = self.w() - 1;
        if x + 2 + cells(right) <= end {
            self.right(end, 0, right, self.s(Role::Label));
        }
    }

    pub fn footer(&mut self, keys: &[(&str, &str)]) -> u16 {
        let y = self.h() - 1;
        let mut x = 1;
        for (key, does) in keys {
            x = self.put(x, y, key, self.bold(Role::Key));
            x = self.put(x + 1, y, does, self.s(Role::Label)) + 2;
        }
        x
    }

    /// Keys on the left and a message on the right. The message always fits:
    /// keys that help also explains go first.
    pub fn footer_saying(&mut self, keys: &[(&str, &str)], says: &str, look: Role) {
        let mut keys = keys.to_vec();
        let end = self.w() - 1;
        for drop in ["tab", "esc", "c", "r"] {
            let long: u16 = keys.iter().map(|k| cells(k.0) + cells(k.1) + 3).sum();
            if !says.is_empty() && 1 + long + cells(says) > end {
                keys.retain(|k| k.0 != drop);
            }
        }
        self.footer(&keys);
        self.right(end, self.h() - 1, says, self.s(look));
    }

    /// Words wrapped to `width`; returns the row after the last one.
    pub fn para(&mut self, x: u16, y: u16, width: u16, text: &str, style: Style) -> u16 {
        let lines = wrap(text, width);
        for (i, l) in lines.iter().enumerate() {
            self.put(x, y + i as u16, l, style);
        }
        y + lines.len() as u16
    }

    /// Digits three rows high, one cell a pixel wide.
    pub fn digits(&mut self, x: u16, y: u16, text: &str, style: Style) -> u16 {
        let mut x = x;
        for c in text.chars() {
            let (w, px) = glyph(c);
            for row in 0..3 {
                let line: String = (0..w)
                    .map(|i| {
                        let on = |r: usize| px[r] >> (w - 1 - i) & 1 == 1;
                        // Six half rows: an empty one, then the five of the glyph.
                        let (top, bottom) = (row > 0 && on(row * 2 - 1), on(row * 2));
                        match (top, bottom) {
                            (true, true) => '█',
                            (true, false) => '▀',
                            (false, true) => '▄',
                            _ => ' ',
                        }
                    })
                    .collect();
                self.put(x, y + row as u16, &line, style);
            }
            x += w + 1;
        }
        x - 1
    }

    /// The same digits at double size, five rows high.
    pub fn digits_big(&mut self, x: u16, y: u16, text: &str, style: Style) -> u16 {
        let mut x = x;
        for c in text.chars() {
            let (w, px) = glyph(c);
            for (row, bits) in px.iter().enumerate() {
                let line: String = (0..w)
                    .map(|i| {
                        if bits >> (w - 1 - i) & 1 == 1 {
                            "██"
                        } else {
                            "  "
                        }
                    })
                    .collect();
                self.put(x, y + row as u16, &line, style);
            }
            x += w * 2 + 2;
        }
        x - 2
    }

    /// One row of a note under the header.
    pub fn note(&mut self, y: u16, n: &Shown) {
        let role = if n.bad { Role::Bad } else { Role::Warn };
        let mark = if n.bad { "✕ " } else { "▲ " };
        let x = self.bits(
            1,
            y,
            &[
                ("▌ ", self.s(role)),
                (mark, self.bold(role)),
                (n.label, self.bold(role)),
            ],
        );
        self.put_to(x + 2, y, self.w() - 1, &n.text, self.s(Role::Text));
    }

    /// Up to `room` notes from row `y`. The last says how many are left out.
    pub fn notes(&mut self, y: u16, room: usize, notes: &[Shown], more: &str) -> u16 {
        for (i, n) in notes.iter().take(room).enumerate() {
            self.note(y + i as u16, n);
        }
        if notes.len() > room && room > 0 {
            let text = format!("  and {} more{more} ", notes.len() - room);
            self.right(
                self.w() - 1,
                y + room as u16 - 1,
                &text,
                self.s(Role::Label),
            );
        }
        y + notes.len().min(room) as u16
    }
}

pub struct Shown {
    pub label: &'static str,
    pub text: String,
    pub bad: bool,
}

/// Three columns by five rows, one bit a pixel.
fn glyph(c: char) -> (u16, [u8; 5]) {
    let px = match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 7, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 1, 1, 1],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        '-' => [0, 0, 7, 0, 0],
        '.' => return (1, [0, 0, 0, 0, 1]),
        ':' => return (1, [0, 1, 0, 1, 0]),
        _ => [0; 5],
    };
    (3, px)
}

pub fn digits_width(text: &str) -> u16 {
    text.chars().map(|c| glyph(c).0 + 1).sum::<u16>().max(1) - 1
}

pub fn wrap(text: &str, width: u16) -> Vec<String> {
    let mut out = vec![String::new()];
    for word in text.split_whitespace() {
        let last = out.last_mut().unwrap();
        if last.is_empty() {
            last.push_str(word);
        } else if cells(last) + 1 + cells(word) <= width {
            last.push(' ');
            last.push_str(word);
        } else {
            out.push(word.into());
        }
    }
    out
}

pub fn arrow(d: Direction) -> &'static str {
    match d {
        Direction::Download => "↓",
        Direction::Upload => "↑",
    }
}
pub fn name(d: Direction) -> &'static str {
    match d {
        Direction::Download => "download",
        Direction::Upload => "upload",
    }
}
pub fn role(d: Direction) -> Role {
    match d {
        Direction::Download => Role::Down,
        Direction::Upload => Role::Up,
    }
}

/// How speeds in one group are written: the middle one picks unit and decimals.
#[derive(Clone, Copy)]
pub struct Scale {
    pub unit: &'static str,
    per: f64,
    decimals: usize,
}

impl Scale {
    pub fn of(mbps: f64) -> Self {
        let (unit, per) = if mbps >= 999.5 {
            ("Gbit/s", 1000.0)
        } else {
            ("Mbit/s", 1.0)
        };
        let decimals = match mbps / per {
            v if v >= 99.95 => 0,
            v if v >= 9.995 => 1,
            _ => 2,
        };
        Self {
            unit,
            per,
            decimals,
        }
    }
    pub fn show(self, mbps: f64) -> String {
        format!("{:.*}", self.decimals, mbps / self.per)
    }
    pub fn range(self, s: &Summary) -> String {
        let (low, high) = (self.show(s.min), self.show(s.max));
        if low == high {
            format!("all {low}")
        } else {
            format!("{low} to {high}")
        }
    }
}

/// A delay in ms, to about three figures.
pub fn delay(ms: f64) -> String {
    match ms {
        v if v >= 99.95 => format!("{v:.0}"),
        v if v >= 0.995 => format!("{v:.1}"),
        v if v >= 0.0995 => format!("{v:.2}"),
        v => format!("{v:.3}"),
    }
}

/// The same without decimals from 10 ms up, for reading at a glance.
pub fn short_delay(ms: f64) -> String {
    if ms >= 9.95 {
        format!("{ms:.0}")
    } else {
        delay(ms)
    }
}

/// Two figures at most, so nobody quotes a progress reading as a result.
pub fn about(v: f64) -> String {
    if v <= 0.0 {
        return "0".into();
    }
    let step = 10f64.powf(v.log10().floor() - 1.0);
    let v = (v / step).round() * step;
    let decimals = (1.0 - v.log10().floor()).clamp(0.0, 4.0) as usize;
    format!("{v:.decimals$}")
}
pub fn about_speed(mbps: f64) -> (String, &'static str) {
    if mbps >= 995.0 {
        (about(mbps / 1000.0), "Gbit/s")
    } else {
        (about(mbps), "Mbit/s")
    }
}

pub fn rate(mbps: f64) -> String {
    if mbps >= 1000.0 {
        format!("{} Gbit/s", mbps / 1000.0)
    } else {
        format!("{mbps} Mbit/s")
    }
}

pub fn share(v: Option<f64>, decimals: usize) -> String {
    v.map_or("—".into(), |v| format!("{:.decimals$}%", v * 100.0))
}

/// CPU model without the maker's decoration.
pub fn cpu(s: &System) -> String {
    let model = s.cpu_model.as_deref().unwrap_or("unknown CPU");
    let model = model
        .replace("(R)", "")
        .replace("(TM)", "")
        .replace("(tm)", "");
    let model = model.split(" w/").next().unwrap_or("");
    let model = model.split(" @").next().unwrap_or("");
    let words: Vec<_> = model
        .split_whitespace()
        .filter(|w| *w != "CPU" && *w != "Processor" && !w.ends_with("-Core"))
        .collect();
    words.join(" ")
}
pub fn cores(s: &System) -> String {
    format!("{} cores", s.cpus)
}
pub fn os(s: &System) -> String {
    let os = match s.os.as_str() {
        "linux" => "Linux",
        "macos" => "macOS",
        other => other,
    };
    match &s.kernel {
        // 6.12.9-200.fc41.x86_64 is more than anyone needs here.
        Some(k) => {
            let short: Vec<_> = k.split(['.', '-']).take(2).collect();
            format!("{os}, kernel {}", short.join("."))
        }
        None => os.into(),
    }
}
pub fn link(l: &Link) -> String {
    let kind = match l.kind {
        LinkKind::Wired => "wired",
        LinkKind::Wifi => "Wi-Fi",
        LinkKind::Vpn => "VPN",
        LinkKind::Virtual => "virtual link",
        LinkKind::Loopback => "loopback",
        LinkKind::Unknown => return "not known".into(),
    };
    match l.speed_mbps {
        Some(s) => format!("{kind}, {s} Mbit/s"),
        None => kind.into(),
    }
}

/// `48217` as `4821-7`.
pub fn code(digits: &str) -> String {
    if digits.len() > 4 {
        format!("{}-{}", &digits[..4], &digits[4..])
    } else {
        digits.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_keep_their_figures() {
        let show = |v: f64| {
            let s = Scale::of(v);
            format!("{} {}", s.show(v), s.unit)
        };
        assert_eq!(show(94.1), "94.1 Mbit/s");
        assert_eq!(show(941.4), "941 Mbit/s");
        assert_eq!(show(999.7), "1.00 Gbit/s");
        assert_eq!(show(104_000.0), "104 Gbit/s");
        assert_eq!(
            [0.05, 0.41, 4.1, 20.1, 164.2].map(delay),
            ["0.050", "0.41", "4.1", "20.1", "164"]
        );
        assert_eq!(
            [0.0, 0.14, 9.96, 94.4, 912.0].map(about),
            ["0", "0.14", "10", "94", "910"]
        );
        assert_eq!(about_speed(2354.0), ("2.4".into(), "Gbit/s"));
    }

    #[test]
    fn code_as_typed() {
        assert_eq!(
            ["", "482", "4821", "48217", "48217730"].map(code),
            ["", "482", "4821", "4821-7", "4821-7730"]
        );
    }
}
