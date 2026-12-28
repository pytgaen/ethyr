use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::app::{App, ModalListRect, SettingsModalState};
use crate::config::settings::{SettingKind, SettingSource};
use crate::ui::modals::centered_rect;
use crate::ui::theme;

pub fn render_settings_modal(
    frame: &mut Frame,
    app: &App,
    state: &SettingsModalState,
) -> ModalListRect {
    let full = frame.area();
    let pct_x = if full.width < 80 { 96 } else { 86 };
    let height = full.height.saturating_sub(2).clamp(14, 34);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let title = format!(" Settings · {} ", app.settings.config_path.display());
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 8 || inner.width < 24 {
        return ModalListRect::default();
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2), // filter bar + divider
            Constraint::Min(3),    // scrollable settings list
            Constraint::Length(5), // divider + detail inspector + footer
        ])
        .split(inner);

    // 1. Filter bar
    let filter_line = if state.filter_active {
        Line::from(vec![
            Span::styled(
                " / ",
                Style::default()
                    .fg(theme::accent_yellow())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}▌", state.filter),
                Style::default().fg(theme::text_primary()),
            ),
            Span::styled("   (Enter/Esc done)", theme::muted_style()),
        ])
    } else if !state.filter.is_empty() {
        Line::from(vec![
            Span::styled(" Filter: ", Style::default().fg(theme::accent_teal())),
            Span::styled(&state.filter, Style::default().fg(theme::text_primary())),
            Span::styled("   (Esc to clear, / to edit)", theme::muted_style()),
        ])
    } else {
        Line::from(vec![
            Span::styled(" / ", theme::key_badge_style()),
            Span::styled(
                "filter settings & keybindings  •  changes save cleanly to config.toml",
                theme::muted_style(),
            ),
        ])
    };
    frame.render_widget(
        Paragraph::new(vec![
            filter_line,
            Line::from(Span::styled(
                "─".repeat(chunks[0].width as usize),
                Style::default().fg(theme::border_inactive()),
            )),
        ]),
        chunks[0],
    );

    // 2. Grouped list of settings
    let visible = app.filtered_settings(state);
    let selected_pos = state.selected.min(visible.len().saturating_sub(1));

    // Build visual rows (category headers + item rows) and track selected visual row
    let mut visual_rows: Vec<Line> = Vec::new();
    let mut visual_row_map: Vec<Option<usize>> = Vec::new();
    let mut selected_visual_row = 0usize;
    let mut last_cat: Option<&str> = None;
    let total_w = chunks[1].width as usize;

    for (pos, desc) in visible.iter().enumerate() {
        if last_cat != Some(desc.category) {
            last_cat = Some(desc.category);
            visual_rows.push(Line::from(Span::styled(
                format!(" ▾ {}", desc.category),
                Style::default()
                    .fg(theme::accent_mauve())
                    .add_modifier(Modifier::BOLD),
            )));
            visual_row_map.push(None);
        }

        let is_sel = pos == selected_pos;
        if is_sel {
            selected_visual_row = visual_rows.len();
        }
        visual_row_map.push(Some(pos));

        let (val_str, source) = app.settings.display_value_and_source(&desc.id);
        let bg = if is_sel {
            theme::bg_highlight()
        } else {
            theme::bg_surface()
        };

        let marker = if is_sel { "  ▸ " } else { "    " };
        let badge = match source {
            SettingSource::ConfigToml => "[custom]",
            SettingSource::Cli => "[cli]",
            SettingSource::StateJson => "[state]",
            SettingSource::Default => "[default]",
        };
        let badge_color = match source {
            SettingSource::ConfigToml => theme::accent_yellow(),
            SettingSource::Cli => theme::accent_mauve(),
            SettingSource::StateJson => theme::accent_teal(),
            SettingSource::Default => theme::border_inactive(),
        };

        let (value_display, value_color) = if is_sel && let Some(buf) = &state.editing_buffer {
            (format!("{buf}▌"), theme::accent_yellow())
        } else {
            match desc.kind {
                SettingKind::Bool => {
                    if val_str == "true" {
                        ("[x] true".to_string(), theme::accent_green())
                    } else {
                        ("[ ] false".to_string(), theme::text_muted())
                    }
                }
                SettingKind::Choice(_) => (format!("◀ {val_str} ▶"), theme::accent_teal()),
                _ => (
                    val_str.clone(),
                    if source == SettingSource::ConfigToml {
                        theme::accent_yellow()
                    } else {
                        theme::text_primary()
                    },
                ),
            }
        };

        let label_w = if total_w >= 86 { 30 } else { 22 };
        let badge_w = 10usize;
        let marker_w = 4usize;
        let val_w = total_w.saturating_sub(marker_w + label_w + badge_w + 2);

        let label_fit = truncate_pad(&desc.label, label_w);
        let val_fit = truncate_pad(&value_display, val_w);

        visual_rows.push(Line::from(vec![
            Span::styled(
                marker,
                Style::default()
                    .fg(if is_sel {
                        theme::accent_blue()
                    } else {
                        theme::text_muted()
                    })
                    .bg(bg),
            ),
            Span::styled(
                label_fit,
                Style::default()
                    .fg(theme::text_primary())
                    .bg(bg)
                    .add_modifier(if is_sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(" ", Style::default().bg(bg)),
            Span::styled(
                val_fit,
                Style::default()
                    .fg(value_color)
                    .bg(bg)
                    .add_modifier(if is_sel {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ),
            Span::styled(" ", Style::default().bg(bg)),
            Span::styled(
                format!("{badge:>width$}", width = badge_w),
                Style::default().fg(badge_color).bg(bg),
            ),
        ]));
    }

    if visible.is_empty() {
        visual_rows.push(Line::from(Span::styled(
            "   No matching settings.",
            theme::muted_style(),
        )));
    }

    let list_h = chunks[1].height as usize;
    let scroll = if selected_visual_row >= list_h {
        selected_visual_row + 1 - list_h
    } else {
        0
    };

    let visible_slice: Vec<Line> = visual_rows.into_iter().skip(scroll).take(list_h).collect();
    let row_map: Vec<Option<usize>> = visual_row_map
        .into_iter()
        .skip(scroll)
        .take(list_h)
        .collect();
    frame.render_widget(Paragraph::new(visible_slice), chunks[1]);

    // 3. Bottom detail inspector + feedback + hints
    let mut detail_lines = vec![Line::from(Span::styled(
        "─".repeat(chunks[2].width as usize),
        Style::default().fg(theme::border_inactive()),
    ))];

    if let Some(desc) = visible.get(selected_pos) {
        detail_lines.push(Line::from(vec![
            Span::styled(
                format!(" {} ", desc.key),
                Style::default()
                    .fg(theme::accent_blue())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("— ", theme::muted_style()),
            Span::styled(desc.description, Style::default().fg(theme::text_primary())),
        ]));
        detail_lines.push(Line::from(vec![
            Span::styled(" Default: ", theme::muted_style()),
            Span::styled(
                &desc.default_display,
                Style::default()
                    .fg(theme::accent_green())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("   •   Values: ", theme::muted_style()),
            Span::styled(
                desc.possible_values,
                Style::default().fg(theme::accent_teal()),
            ),
        ]));
    } else {
        detail_lines.push(Line::raw(""));
        detail_lines.push(Line::raw(""));
    }

    if let Some(err) = &state.error {
        detail_lines.push(Line::from(Span::styled(
            format!(" ✗ {err}"),
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )));
    } else if let Some(msg) = &state.feedback {
        detail_lines.push(Line::from(Span::styled(
            format!(" ✓ {msg}"),
            Style::default().fg(theme::accent_green()),
        )));
    } else {
        detail_lines.push(Line::raw(""));
    }

    let hints = if state.editing_buffer.is_some() {
        Line::from(vec![
            Span::styled(" Enter", theme::key_badge_style()),
            Span::styled(" Save value  ", theme::muted_style()),
            Span::styled("Ctrl+U", theme::key_badge_style()),
            Span::styled(" Clear  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" Cancel edit", theme::muted_style()),
        ])
    } else {
        Line::from(vec![
            Span::styled(" ←/→/Space", theme::key_badge_style()),
            Span::styled(" Change  ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" Edit  ", theme::muted_style()),
            Span::styled("Bksp/r", theme::key_badge_style()),
            Span::styled(" Reset default  ", theme::muted_style()),
            Span::styled("/", theme::key_badge_style()),
            Span::styled(" Filter  ", theme::muted_style()),
            Span::styled("E", theme::key_badge_style()),
            Span::styled(" Raw TOML  ", theme::muted_style()),
            Span::styled("Esc/q", theme::key_badge_style()),
            Span::styled(" Close", theme::muted_style()),
        ])
    };
    detail_lines.push(hints);

    frame.render_widget(Paragraph::new(detail_lines), chunks[2]);
    ModalListRect {
        list_area: chunks[1],
        row_map,
    }
}

fn truncate_pad(text: &str, max_width: usize) -> String {
    if max_width == 0 {
        return String::new();
    }
    let truncated = crate::ui::text::truncate_end(text, max_width);
    let w = crate::ui::text::width(&truncated);
    format!("{truncated}{}", " ".repeat(max_width.saturating_sub(w)))
}
