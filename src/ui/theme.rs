use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

use clap::ValueEnum;
use ratatui::buffer::Buffer;
use ratatui::layout::{Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::merge::MergeStrategy;
use ratatui::widgets::{Block, BorderType};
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
    /// Catppuccin Latte (light theme)
    #[value(name = "catppuccin-latte")]
    CatppuccinLatte,
    /// Native 16-color terminal ANSI palette
    #[value(name = "ansi")]
    Ansi,
}

impl ThemeName {
    pub fn label(self) -> &'static str {
        match self {
            Self::Catppuccin => "Catppuccin",
            Self::TokyoNight => "Tokyo Night",
            Self::Gruvbox => "Gruvbox",
            Self::Nord => "Nord",
            Self::Dracula => "Dracula",
            Self::CatppuccinLatte => "Catppuccin Latte",
            Self::Ansi => "ANSI (Terminal)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Catppuccin => Self::TokyoNight,
            Self::TokyoNight => Self::Gruvbox,
            Self::Gruvbox => Self::Nord,
            Self::Nord => Self::Dracula,
            Self::Dracula => Self::CatppuccinLatte,
            Self::CatppuccinLatte => Self::Ansi,
            Self::Ansi => Self::Catppuccin,
        }
    }

    fn as_u8(self) -> u8 {
        match self {
            Self::Catppuccin => 0,
            Self::TokyoNight => 1,
            Self::Gruvbox => 2,
            Self::Nord => 3,
            Self::Dracula => 4,
            Self::CatppuccinLatte => 5,
            Self::Ansi => 6,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::TokyoNight,
            2 => Self::Gruvbox,
            3 => Self::Nord,
            4 => Self::Dracula,
            5 => Self::CatppuccinLatte,
            6 => Self::Ansi,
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
            Self::CatppuccinLatte => Palette {
                bg_surface: Color::Rgb(239, 241, 245),
                bg_highlight: Color::Rgb(204, 208, 218),
                border_inactive: Color::Rgb(156, 160, 176),
                border_active: Color::Rgb(30, 102, 245),
                text_primary: Color::Rgb(76, 79, 105),
                text_muted: Color::Rgb(108, 111, 133),
                accent_blue: Color::Rgb(30, 102, 245),
                accent_mauve: Color::Rgb(136, 57, 239),
                accent_teal: Color::Rgb(23, 146, 153),
                accent_green: Color::Rgb(64, 160, 43),
                accent_yellow: Color::Rgb(223, 142, 29),
                accent_red: Color::Rgb(210, 15, 57),
            },
            Self::Ansi => Palette {
                bg_surface: Color::Reset,
                bg_highlight: Color::Reset,
                border_inactive: Color::DarkGray,
                border_active: Color::Blue,
                text_primary: Color::Reset,
                text_muted: Color::DarkGray,
                accent_blue: Color::Blue,
                accent_mauve: Color::Magenta,
                accent_teal: Color::Cyan,
                accent_green: Color::Green,
                accent_yellow: Color::Yellow,
                accent_red: Color::Red,
            },
        }
    }
}

const NO_COLOR_PALETTE: Palette = Palette {
    bg_surface: Color::Reset,
    bg_highlight: Color::Reset,
    border_inactive: Color::Reset,
    border_active: Color::Reset,
    text_primary: Color::Reset,
    text_muted: Color::Reset,
    accent_blue: Color::Reset,
    accent_mauve: Color::Reset,
    accent_teal: Color::Reset,
    accent_green: Color::Reset,
    accent_yellow: Color::Reset,
    accent_red: Color::Reset,
};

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
// 0 = inspect NO_COLOR env var, 1 = force off, 2 = force on (used by tests)
static NO_COLOR_OVERRIDE: AtomicU8 = AtomicU8::new(0);
static ENV_NO_COLOR: OnceLock<bool> = OnceLock::new();

pub fn is_no_color() -> bool {
    match NO_COLOR_OVERRIDE.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => *ENV_NO_COLOR
            .get_or_init(|| std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty())),
    }
}

pub fn set_theme(theme: ThemeName) {
    ACTIVE_THEME.store(theme.as_u8(), Ordering::Relaxed);
}

#[inline]
pub fn current_theme() -> ThemeName {
    ThemeName::from_u8(ACTIVE_THEME.load(Ordering::Relaxed))
}

#[inline]
pub fn current_palette() -> Palette {
    if is_no_color() {
        return NO_COLOR_PALETTE;
    }
    ThemeName::from_u8(ACTIVE_THEME.load(Ordering::Relaxed)).palette()
}

#[inline]
pub fn bg_surface() -> Color {
    current_palette().bg_surface
}

#[inline]
pub fn has_explicit_bg() -> bool {
    bg_surface() != Color::Reset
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
    if is_no_color() {
        return if active {
            Style::default().add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::DIM)
        };
    }
    if active {
        Style::default().fg(border_active())
    } else {
        Style::default().fg(border_inactive())
    }
}

/// The frame of a window.
pub fn window() -> Block<'static> {
    Block::bordered().border_type(BorderType::Rounded)
}

/// The frame of a part of the screen. Neighbours overlap by one cell, to share their line: see
/// [`light_up`].
pub fn panel(active: bool) -> Block<'static> {
    let title = if active { title_style() } else { muted_style() };
    window()
        .merge_borders(MergeStrategy::Fuzzy)
        .title_style(title)
        .border_style(border_style(active))
}

/// Gives the active panel the color of the lines that it shares, whichever was drawn last.
pub fn light_up(buffer: &mut Buffer, panel: Rect) {
    let inside = panel.inner(Margin::new(1, 1));
    let style = border_style(true).remove_modifier(Modifier::DIM);
    for position in panel.intersection(buffer.area).positions() {
        let cell = &mut buffer[position];
        // Not the titles of the neighbours.
        let is_line = cell
            .symbol()
            .starts_with(|c| ('\u{2500}'..='\u{257F}').contains(&c));
        if is_line && !inside.contains(position) {
            cell.set_style(style);
        }
    }
}

pub fn selected_row_style(active: bool) -> Style {
    if bg_highlight() == Color::Reset {
        return if active {
            Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::REVERSED)
        };
    }
    if active {
        Style::default()
            .bg(bg_highlight())
            .fg(text_primary())
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().bg(bg_surface()).fg(text_primary())
    }
}

pub fn tab_highlight_style() -> Style {
    if bg_highlight() == Color::Reset {
        Style::default()
            .fg(accent_blue())
            .add_modifier(Modifier::REVERSED | Modifier::BOLD)
    } else {
        Style::default()
            .fg(accent_blue())
            .bg(bg_highlight())
            .add_modifier(Modifier::BOLD)
    }
}

pub fn muted_style() -> Style {
    if is_no_color() {
        Style::default().add_modifier(Modifier::DIM)
    } else {
        Style::default().fg(text_muted())
    }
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
        for _ in 0..7 {
            seen.push(t);
            let json = serde_json::to_string(&t).unwrap();
            let restored: ThemeName = serde_json::from_str(&json).unwrap();
            assert_eq!(restored, t);
            t = t.next();
        }
        assert_eq!(t, ThemeName::Catppuccin);
        assert_eq!(seen.len(), 7);
    }

    #[test]
    fn light_and_ansi_and_no_color_palettes_behave_properly() {
        let latte = ThemeName::CatppuccinLatte.palette();
        assert!(matches!(latte.bg_surface, Color::Rgb(r, g, b) if r > 200 && g > 200 && b > 200));

        let ansi = ThemeName::Ansi.palette();
        assert_eq!(ansi.bg_surface, Color::Reset);
        assert_eq!(ansi.bg_highlight, Color::Reset);

        NO_COLOR_OVERRIDE.store(2, Ordering::Relaxed);
        assert!(is_no_color());
        assert_eq!(bg_surface(), Color::Reset);
        assert_eq!(accent_blue(), Color::Reset);
        assert!(
            selected_row_style(true)
                .add_modifier
                .contains(Modifier::REVERSED)
        );
        NO_COLOR_OVERRIDE.store(0, Ordering::Relaxed);
    }
}
