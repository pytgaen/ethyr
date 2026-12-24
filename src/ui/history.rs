use chrono::Utc;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::app::{App, HistoryModalState};
use crate::config::history::ConnectionKind;
use crate::ui::modals::centered_rect;
use crate::ui::theme;

pub fn render_history_modal(frame: &mut Frame, app: &App, state: &HistoryModalState) {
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
        return;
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
    if matched.is_empty() {
        rows.push(Line::from(Span::styled(
            "   No recorded connections yet.",
            theme::muted_style(),
        )));
    } else {
        for (vis_idx, &entry_idx) in matched.iter().enumerate().skip(scroll).take(list_h) {
            let entry = &app.history.entries[entry_idx];
            let is_sel = vis_idx == selected;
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

            rows.push(Line::from(vec![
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
                    format!("{:<12} ", kind_badge),
                    Style::default()
                        .fg(kind_color)
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:<28} ", target),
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
            ]));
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
    } else {
        Line::from(vec![
            Span::styled(" Enter", theme::key_badge_style()),
            Span::styled(" Reconnect  ", theme::muted_style()),
            Span::styled("f", theme::key_badge_style()),
            Span::styled(" SFTP  ", theme::muted_style()),
            Span::styled("d", theme::key_badge_style()),
            Span::styled(" Del  ", theme::muted_style()),
            Span::styled("X", theme::key_badge_style()),
            Span::styled(" Clear All  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" Close", theme::muted_style()),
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
}
