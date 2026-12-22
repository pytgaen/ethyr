use std::sync::atomic::{AtomicU8, Ordering};

use clap::ValueEnum;
use ratatui::style::{Color, Modifier, Style};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeName {
    /// Catppuccin Mocha (default)
    #[default]
    #[value(name = "catppuccin")]
    Catppuccin,
    /// Tokyo Night Storm
    #[value(name = "tokyo-night")]
    TokyoNight,
    /// Gruvbox Dark
    #[value(name = "gruvbox")]
    Gruvbox,
    /// Nord Polar Night
    #[value(name = "nord")]
    Nord,
    /// Dracula
    #[value(name = "dracula")]
    Dracula,
}

impl ThemeName {
    pub fn label(self) -> &'static str {
        match self {
            Self::Catppuccin => "Catppuccin",
            Self::TokyoNight => "Tokyo Night",
            Self::Gruvbox => "Gruvbox",
            Self::Nord => "Nord",
            Self::Dracula => "Dracula",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Catppuccin => Self::TokyoNight,
            Self::TokyoNight => Self::Gruvbox,
            Self::Gruvbox => Self::Nord,
            Self::Nord => Self::Dracula,
            Self::Dracula => Self::Catppuccin,
        }
    }

    fn as_u8(self) -> u8 {
        match self {
            Self::Catppuccin => 0,
            Self::TokyoNight => 1,
            Self::Gruvbox => 2,
            Self::Nord => 3,
            Self::Dracula => 4,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::TokyoNight,
            2 => Self::Gruvbox,
            3 => Self::Nord,
            4 => Self::Dracula,
            _ => Self::Catppuccin,
        }
    }

    pub const fn palette(self) -> Palette {
        match self {
            Self::Catppuccin => Palette {
                bg_surface: Color::Rgb(24, 24, 37),
                bg_highlight: Color::Rgb(49, 50, 68),
                border_inactive: Color::Rgb(88, 91, 112),
                border_active: Color::Rgb(137, 180, 250),
                text_primary: Color::Rgb(205, 214, 244),
                text_muted: Color::Rgb(147, 153, 178),
                accent_blue: Color::Rgb(137, 180, 250),
                accent_mauve: Color::Rgb(203, 166, 247),
                accent_teal: Color::Rgb(148, 226, 213),
                accent_green: Color::Rgb(166, 227, 161),
                accent_yellow: Color::Rgb(249, 226, 175),
                accent_red: Color::Rgb(243, 139, 168),
            },
            Self::TokyoNight => Palette {
                bg_surface: Color::Rgb(26, 27, 38),
                bg_highlight: Color::Rgb(41, 46, 66),
                border_inactive: Color::Rgb(86, 95, 137),
                border_active: Color::Rgb(122, 162, 247),
                text_primary: Color::Rgb(192, 202, 245),
                text_muted: Color::Rgb(115, 122, 162),
                accent_blue: Color::Rgb(122, 162, 247),
                accent_mauve: Color::Rgb(187, 154, 247),
                accent_teal: Color::Rgb(115, 218, 202),
                accent_green: Color::Rgb(158, 206, 106),
                accent_yellow: Color::Rgb(224, 175, 104),
                accent_red: Color::Rgb(247, 118, 142),
            },
            Self::Gruvbox => Palette {
                bg_surface: Color::Rgb(40, 40, 40),
                bg_highlight: Color::Rgb(60, 56, 54),
                border_inactive: Color::Rgb(124, 111, 100),
                border_active: Color::Rgb(250, 189, 47),
                text_primary: Color::Rgb(235, 219, 178),
                text_muted: Color::Rgb(168, 153, 132),
                accent_blue: Color::Rgb(131, 165, 152),
                accent_mauve: Color::Rgb(211, 134, 155),
                accent_teal: Color::Rgb(142, 192, 124),
                accent_green: Color::Rgb(184, 187, 38),
                accent_yellow: Color::Rgb(250, 189, 47),
                accent_red: Color::Rgb(251, 73, 52),
            },
            Self::Nord => Palette {
                bg_surface: Color::Rgb(46, 52, 64),
                bg_highlight: Color::Rgb(67, 76, 94),
                border_inactive: Color::Rgb(76, 86, 106),
                border_active: Color::Rgb(136, 192, 208),
                text_primary: Color::Rgb(236, 239, 244),
                text_muted: Color::Rgb(147, 161, 181),
                accent_blue: Color::Rgb(129, 161, 193),
                accent_mauve: Color::Rgb(180, 142, 173),
                accent_teal: Color::Rgb(143, 188, 187),
                accent_green: Color::Rgb(163, 190, 140),
                accent_yellow: Color::Rgb(235, 203, 139),
                accent_red: Color::Rgb(191, 97, 106),
            },
            Self::Dracula => Palette {
                bg_surface: Color::Rgb(40, 42, 54),
                bg_highlight: Color::Rgb(68, 71, 90),
                border_inactive: Color::Rgb(98, 114, 164),
                border_active: Color::Rgb(189, 147, 249),
                text_primary: Color::Rgb(248, 248, 242),
                text_muted: Color::Rgb(148, 160, 204),
                accent_blue: Color::Rgb(139, 233, 253),
                accent_mauve: Color::Rgb(189, 147, 249),
                accent_teal: Color::Rgb(139, 233, 253),
                accent_green: Color::Rgb(80, 250, 123),
                accent_yellow: Color::Rgb(241, 250, 140),
                accent_red: Color::Rgb(255, 85, 85),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Palette {
    pub bg_surface: Color,
    pub bg_highlight: Color,
    pub border_inactive: Color,
    pub border_active: Color,
    pub text_primary: Color,
    pub text_muted: Color,
    pub accent_blue: Color,
    pub accent_mauve: Color,
    pub accent_teal: Color,
    pub accent_green: Color,
    pub accent_yellow: Color,
    pub accent_red: Color,
}

static ACTIVE_THEME: AtomicU8 = AtomicU8::new(0);

pub fn set_theme(theme: ThemeName) {
    ACTIVE_THEME.store(theme.as_u8(), Ordering::Relaxed);
}

#[inline]
pub fn current_palette() -> Palette {
    ThemeName::from_u8(ACTIVE_THEME.load(Ordering::Relaxed)).palette()
}

#[inline]
pub fn bg_surface() -> Color {
    current_palette().bg_surface
}

#[inline]
pub fn bg_highlight() -> Color {
    current_palette().bg_highlight
}

#[inline]
pub fn border_inactive() -> Color {
    current_palette().border_inactive
}

#[inline]
pub fn border_active() -> Color {
    current_palette().border_active
}

#[inline]
pub fn text_primary() -> Color {
    current_palette().text_primary
}

#[inline]
pub fn text_muted() -> Color {
    current_palette().text_muted
}

#[inline]
pub fn accent_blue() -> Color {
    current_palette().accent_blue
}

#[inline]
pub fn accent_mauve() -> Color {
    current_palette().accent_mauve
}

#[inline]
pub fn accent_teal() -> Color {
    current_palette().accent_teal
}

#[inline]
pub fn accent_green() -> Color {
    current_palette().accent_green
}

#[inline]
pub fn accent_yellow() -> Color {
    current_palette().accent_yellow
}

#[inline]
pub fn accent_red() -> Color {
    current_palette().accent_red
}

pub fn title_style() -> Style {
    Style::default()
        .fg(accent_blue())
        .add_modifier(Modifier::BOLD)
}

pub fn border_style(active: bool) -> Style {
    if active {
        Style::default().fg(border_active())
    } else {
        Style::default().fg(border_inactive())
    }
}

pub fn selected_row_style(active: bool) -> Style {
    if active {
        Style::default()
            .bg(bg_highlight())
            .fg(text_primary())
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(bg_surface()).fg(text_primary())
    }
}

pub fn muted_style() -> Style {
    Style::default().fg(text_muted())
}

pub fn key_badge_style() -> Style {
    Style::default()
        .fg(accent_yellow())
        .add_modifier(Modifier::BOLD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycles_and_serializes_all_themes() {
        let mut t = ThemeName::Catppuccin;
        let mut seen = Vec::new();
        for _ in 0..5 {
            seen.push(t);
            let json = serde_json::to_string(&t).unwrap();
            let restored: ThemeName = serde_json::from_str(&json).unwrap();
            assert_eq!(restored, t);
            t = t.next();
        }
        assert_eq!(t, ThemeName::Catppuccin);
        assert_eq!(seen.len(), 5);
    }
}
