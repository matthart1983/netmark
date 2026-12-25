//! Colours by role. Colour is never the only sign of anything.

use clap::ValueEnum;
use ratatui::style::{Color, Modifier, Style};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ThemeName {
    Dark,
    Light,
    /// The terminal's own 16 colours
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Down,
    Up,
    Key,
    Good,
    Warn,
    Bad,
    /// Delay above idle.
    Added,
    /// Delay up to idle, and warm-up.
    Idle,
    Text,
    Second,
    Label,
    Border,
}

#[derive(Debug, Clone, Copy)]
pub enum Theme {
    Named(ThemeName),
    /// `NO_COLOR` is set.
    Mono,
}

impl Theme {
    pub fn pick(asked: Option<ThemeName>) -> Self {
        let var = |n| std::env::var(n).unwrap_or_default();
        if let Some(name) = asked {
            Self::Named(name)
        } else if !var("NO_COLOR").is_empty() {
            Self::Mono
        } else if matches!(var("COLORTERM").as_str(), "truecolor" | "24bit") {
            Self::Named(ThemeName::Dark)
        } else {
            Self::Named(ThemeName::Terminal)
        }
    }

    pub fn background(self) -> Style {
        match self {
            Self::Named(ThemeName::Dark) => Style::new().bg(Color::from_u32(0x12131a)),
            Self::Named(ThemeName::Light) => Style::new().bg(Color::from_u32(0xf5f5f2)),
            _ => Style::new(),
        }
    }

    pub fn style(self, role: Role) -> Style {
        use Role::*;
        let rgb = |v| Style::new().fg(Color::from_u32(v));
        match self {
            Self::Named(ThemeName::Dark) => rgb(match role {
                Down => 0x6cb0ff,
                Up => 0xe08cf0,
                Key => 0x3fc6cf,
                Good => 0x4cc274,
                Warn => 0xe5b73b,
                Bad => 0xf4727a,
                Added => 0xf4f5fa,
                Idle => 0x6f7186,
                Text => 0xe6e7ee,
                Second => 0xa9abbb,
                Label => 0x8a8c9e,
                Border => 0x4c4e61,
            }),
            Self::Named(ThemeName::Light) => rgb(match role {
                Down => 0x2a3fc0,
                Up => 0x8a2a9a,
                Key => 0x0064a0,
                Good => 0x006428,
                Warn => 0x785000,
                Bad => 0xb41e1e,
                Added | Text => 0x0d0d0d,
                Idle => 0x767676,
                Second => 0x303030,
                Label => 0x4a4a4a,
                Border => 0xa0a0a0,
            }),
            Self::Named(ThemeName::Terminal) => {
                let s = Style::new().fg(match role {
                    Down => Color::LightBlue,
                    Up => Color::Magenta,
                    Key => Color::Cyan,
                    Good => Color::Green,
                    Warn => Color::Yellow,
                    Bad => Color::LightRed,
                    Added | Text => Color::Reset,
                    Second | Label => Color::Gray,
                    Idle | Border => Color::DarkGray,
                });
                if role == Added {
                    s.add_modifier(Modifier::BOLD)
                } else {
                    s
                }
            }
            Self::Mono => match role {
                Idle | Border => Style::new().add_modifier(Modifier::DIM),
                _ => Style::new(),
            },
        }
    }
}
