use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::actions::ActionAvailability;
use crate::app::{App, ModalListRect, PaletteCommand, PaletteState};
use crate::ui::modals::centered_rect;
use crate::ui::text::{truncate_end, width};
use crate::ui::theme;

pub fn render_palette(frame: &mut Frame, app: &App, state: &PaletteState) -> ModalListRect {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 72 };
    let height = full.height.saturating_sub(2).clamp(12, 24);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let title = if let Some(target) = &state.target_header {
        format!(" Command Palette · {target} ")
    } else {
        " Command Palette ".to_string()
    };

    let block = theme::window()
        .title(title)
        .title_style(theme::title_style())
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 4 || inner.width < 16 {
        return ModalListRect::default();
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(1),
            Constraint::Length(2),
        ])
        .split(inner);

    // Search input line + divider
    let search_lines = vec![
        Line::from(vec![
            Span::styled(
                " > ",
                Style::default()
                    .fg(theme::accent_yellow())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}▌", state.query),
                Style::default().fg(theme::text_primary()),
            ),
            Span::styled(
                if state.query.is_empty() {
                    " an action, or the name of a host"
                } else {
                    ""
                },
                theme::muted_style(),
            ),
        ]),
        Line::from(Span::styled(
            "─".repeat(chunks[0].width as usize),
            Style::default().fg(theme::border_inactive()),
        )),
    ];
    frame.render_widget(Paragraph::new(search_lines), chunks[0]);

    // Results list
    let items = app.palette_filtered_items(state);
    let list_height = chunks[1].height as usize;
    let selected = state.selected.min(items.len().saturating_sub(1));
    let scroll = if selected >= list_height {
        selected + 1 - list_height
    } else {
        0
    };

    let mut rows: Vec<Line> = Vec::with_capacity(list_height);
    let mut row_map: Vec<Option<usize>> = Vec::with_capacity(list_height);
    if items.is_empty() {
        rows.push(Line::from(Span::styled(
            "   No action or host has this name",
            theme::muted_style(),
        )));
    } else {
        let total_w = chunks[1].width as usize;
        for (idx, item) in items.iter().enumerate().skip(scroll).take(list_height) {
            row_map.push(Some(idx));
            let is_sel = idx == selected;
            let key_label = match &item.command {
                PaletteCommand::Action(spec) => app.settings.keybindings.label_for(spec.id),
                PaletteCommand::Ssh(_) | PaletteCommand::Files(_) => String::new(),
            };
            let available = item.availability.is_available();

            let label_text = &item.label;
            let sub_note = match &item.availability {
                ActionAvailability::Available { .. } => None,
                ActionAvailability::Unavailable { reason } => Some(reason.as_str()),
            };

            let marker = if is_sel { " ▸ " } else { "   " };
            let key_col = format!(" {key_label} ");
            let cat_tag = format!("[{}] ", item.category());

            let reserved = width(marker) + width(&key_col) + 1;
            let max_left = total_w.saturating_sub(reserved);

            let full_left = if let Some(reason) = sub_note {
                format!("⊘ {cat_tag}{label_text} — {reason}")
            } else {
                format!("{cat_tag}{label_text}")
            };

            let truncated_left = truncate_end(&full_left, max_left).into_owned();
            let pad = max_left.saturating_sub(width(&truncated_left));
            let row_style = if is_sel {
                theme::selected_row_style(true)
            } else {
                Style::default().bg(theme::bg_surface())
            };
            let row_bg = if is_sel {
                theme::bg_highlight()
            } else {
                theme::bg_surface()
            };

            let text_style = if !available {
                Style::default()
                    .fg(if is_sel {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    })
                    .bg(row_bg)
            } else if is_sel {
                Style::default()
                    .fg(theme::text_primary())
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme::text_primary()).bg(row_bg)
            };

            let key_style = if !available {
                Style::default()
                    .fg(if is_sel {
                        theme::text_primary()
                    } else {
                        theme::text_muted()
                    })
                    .bg(row_bg)
            } else {
                Style::default()
                    .fg(theme::accent_yellow())
                    .bg(row_bg)
                    .add_modifier(Modifier::BOLD)
            };

            rows.push(
                Line::from(vec![
                    Span::styled(
                        marker,
                        Style::default()
                            .fg(if is_sel {
                                theme::accent_blue()
                            } else {
                                theme::text_muted()
                            })
                            .bg(row_bg),
                    ),
                    Span::styled(truncated_left, text_style),
                    Span::styled(" ".repeat(pad), Style::default().bg(row_bg)),
                    Span::styled(key_col, key_style),
                ])
                .style(row_style),
            );
        }
    }
    frame.render_widget(Paragraph::new(rows), chunks[1]);

    // Footer + optional stale-target warning or selected unavailability reason
    let selected_unavail = items
        .get(selected)
        .and_then(|item| match &item.availability {
            ActionAvailability::Unavailable { reason } => Some(reason.as_str()),
            ActionAvailability::Available { .. } => None,
        });
    let footer_hint = if let Some(warn) = &state.warning {
        Line::from(Span::styled(
            format!(" ⚠ {warn}"),
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        ))
    } else if let Some(reason) = selected_unavail {
        let msg = truncate_end(
            &format!(" ⊘ Unavailable: {reason}"),
            chunks[2].width as usize,
        )
        .into_owned();
        Line::from(Span::styled(
            msg,
            Style::default().fg(theme::accent_yellow()),
        ))
    } else {
        Line::from(vec![
            Span::styled(" ↑↓", theme::key_badge_style()),
            Span::styled(" Navigate   ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" Execute   ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" Close", theme::muted_style()),
        ])
    };
    let footer_lines = vec![
        Line::from(Span::styled(
            "─".repeat(chunks[2].width as usize),
            Style::default().fg(theme::border_inactive()),
        )),
        footer_hint,
    ];
    frame.render_widget(Paragraph::new(footer_lines), chunks[2]);
    ModalListRect {
        list_area: chunks[1],
        row_map,
    }
}
