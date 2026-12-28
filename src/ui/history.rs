use chrono::Utc;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::app::{App, HistoryModalState, ModalListRect};
use crate::config::history::ConnectionKind;
use crate::ui::modals::centered_rect;
use crate::ui::text::{truncate_end, truncate_middle, width};
use crate::ui::theme;

pub fn render_history_modal(
    frame: &mut Frame,
    app: &App,
    state: &HistoryModalState,
) -> ModalListRect {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 78 };
    let height = full.height.saturating_sub(2).clamp(12, 24);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let title = if app.settings.history_enabled.value {
        format!(" Connection History ({}) ", app.history.entries.len())
    } else {
        format!(
            " Connection History (recording disabled · {} stored) ",
            app.history.entries.len()
        )
    };

    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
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

    let search_lines = vec![
        Line::from(vec![
            Span::styled(" / ", Style::default().fg(theme::accent_yellow())),
            Span::styled(
                if state.query.is_empty() {
                    "filter by alias, user, or type (ssh/sftp/tmux)...".to_string()
                } else {
                    format!("{}▌", state.query)
                },
                if state.query.is_empty() {
                    theme::muted_style()
                } else {
                    Style::default().fg(theme::text_primary())
                },
            ),
        ]),
        Line::from(Span::styled(
            "─".repeat(chunks[0].width as usize),
            Style::default().fg(theme::border_inactive()),
        )),
    ];
    frame.render_widget(Paragraph::new(search_lines), chunks[0]);

    let matched = app.filtered_history_indices(state);
    let list_h = chunks[1].height as usize;
    let selected = state.selected.min(matched.len().saturating_sub(1));
    let scroll = if selected >= list_h {
        selected + 1 - list_h
    } else {
        0
    };
    let now_ts = Utc::now().timestamp();

    let mut rows = Vec::with_capacity(list_h);
    let mut row_map = Vec::with_capacity(list_h);
    if matched.is_empty() {
        let msg = if state.query.is_empty() {
            "   No recorded connections yet.".to_string()
        } else {
            format!(
                "   No history entries match '{}' — press Esc or Ctrl+U to clear.",
                state.query
            )
        };
        rows.push(Line::from(Span::styled(msg, theme::muted_style())));
    } else {
        let inner_w = chunks[1].width as usize;
        let kind_col = 12usize.min(inner_w / 4).max(6);
        let elapsed_col = 10usize;
        let target_col = inner_w
            .saturating_sub(3 + kind_col + 1 + elapsed_col + 1)
            .max(8);
        for (vis_idx, &entry_idx) in matched.iter().enumerate().skip(scroll).take(list_h) {
            row_map.push(Some(vis_idx));
            let entry = &app.history.entries[entry_idx];
            let is_sel = vis_idx == selected;
            let row_style = if is_sel {
                theme::selected_row_style(true)
            } else {
                Style::default().bg(theme::bg_surface())
            };
            let bg = if is_sel {
                theme::bg_highlight()
            } else {
                theme::bg_surface()
            };
            let marker = if is_sel { " ▸ " } else { "   " };
            let kind_color = match entry.kind {
                ConnectionKind::Ssh => theme::accent_green(),
                ConnectionKind::Sftp => theme::accent_teal(),
                ConnectionKind::Tmux => theme::accent_mauve(),
            };
            let kind_badge = match (&entry.kind, &entry.tmux_session) {
                (ConnectionKind::Tmux, Some(sess)) => format!("tmux:{sess}"),
                _ => entry.kind.label().to_string(),
            };
            let target = match &entry.user {
                Some(u) => format!("{u}@{}", entry.alias),
                None => entry.alias.clone(),
            };
            let elapsed = entry.elapsed_label(now_ts);
            let kind_t = truncate_end(&kind_badge, kind_col);
            let kind_pad = " ".repeat(kind_col.saturating_sub(width(&kind_t)));
            let target_t = truncate_middle(&target, target_col);
            let target_pad = " ".repeat(target_col.saturating_sub(width(&target_t)));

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
                            .bg(bg),
                    ),
                    Span::styled(
                        format!("{kind_t}{kind_pad} "),
                        Style::default()
                            .fg(kind_color)
                            .bg(bg)
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{target_t}{target_pad} "),
                        Style::default()
                            .fg(theme::text_primary())
                            .bg(bg)
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(elapsed, Style::default().fg(theme::text_muted()).bg(bg)),
                ])
                .style(row_style),
            );
        }
    }
    frame.render_widget(Paragraph::new(rows), chunks[1]);

    let footer_hint = if state.confirm_clear {
        Line::from(vec![
            Span::styled(
                " Clear ALL history entries? ",
                Style::default()
                    .fg(theme::accent_red())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("y", theme::key_badge_style()),
            Span::styled(" confirm  ", theme::muted_style()),
            Span::styled("n/Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ])
    } else if let Some(entry_idx) = state.confirm_delete {
        let alias = app
            .history
            .entries
            .get(entry_idx)
            .map(|e| e.alias.as_str())
            .unwrap_or("entry");
        Line::from(vec![
            Span::styled(
                format!(" Delete '{alias}' from history? "),
                Style::default()
                    .fg(theme::accent_red())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("y", theme::key_badge_style()),
            Span::styled(" confirm  ", theme::muted_style()),
            Span::styled("n/Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ])
    } else {
        Line::from(vec![
            Span::styled(" Enter", theme::key_badge_style()),
            Span::styled(" Reconnect  ", theme::muted_style()),
            Span::styled("Ctrl+F", theme::key_badge_style()),
            Span::styled(" SFTP  ", theme::muted_style()),
            Span::styled("Ctrl+D", theme::key_badge_style()),
            Span::styled(" Del  ", theme::muted_style()),
            Span::styled("Ctrl+X", theme::key_badge_style()),
            Span::styled(" Clear  ", theme::muted_style()),
            Span::styled("Ctrl+U", theme::key_badge_style()),
            Span::styled(" Reset  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(
                if state.query.is_empty() {
                    " Close"
                } else {
                    " Clear"
                },
                theme::muted_style(),
            ),
        ])
    };

    let footer = vec![
        Line::from(Span::styled(
            "─".repeat(chunks[2].width as usize),
            Style::default().fg(theme::border_inactive()),
        )),
        footer_hint,
    ];
    frame.render_widget(Paragraph::new(footer), chunks[2]);
    ModalListRect {
        list_area: chunks[1],
        row_map,
    }
}
