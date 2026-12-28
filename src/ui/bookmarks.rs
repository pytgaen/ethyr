use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::actions::ActionId;
use crate::app::{App, BookmarkFormState, BookmarksModalState, ModalListRect};
use crate::ui::modals::centered_rect;
use crate::ui::text::{truncate_end, truncate_middle, width};
use crate::ui::theme;

pub fn render_bookmarks_modal(
    frame: &mut Frame,
    app: &App,
    state: &BookmarksModalState,
) -> ModalListRect {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 76 };
    let height = full.height.saturating_sub(2).clamp(12, 24);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let title = if let Some(alias) = &state.remote_alias {
        format!(" SFTP Bookmarks · {alias} ")
    } else {
        " Local Directory Bookmarks ".to_string()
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
                    "type to filter bookmarks...".to_string()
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

    let matched_indices = app.filtered_bookmark_indices(state);
    let list_h = chunks[1].height as usize;
    let selected = state.selected.min(matched_indices.len().saturating_sub(1));
    let scroll = if selected >= list_h {
        selected + 1 - list_h
    } else {
        0
    };

    let mut rows = Vec::with_capacity(list_h);
    let mut row_map = Vec::with_capacity(list_h);
    let inner_w = chunks[1].width as usize;
    let add_bm_key = app.settings.keybindings.label_for(ActionId::AddBookmark);
    if matched_indices.is_empty() {
        let msg = if state.query.is_empty() {
            format!("   No bookmarks yet — press Ctrl+A to add one or {add_bm_key} from Files.")
        } else {
            format!(
                "   No bookmarks match '{}' — press Esc or Ctrl+U to clear.",
                state.query
            )
        };
        rows.push(Line::from(Span::styled(msg, theme::muted_style())));
    } else {
        let name_col = 18usize.min(inner_w / 3).max(8);
        let scope_col = 16usize.min(inner_w / 4).max(8);
        let path_col = inner_w.saturating_sub(3 + name_col + 1 + scope_col + 1);
        for (vis_idx, &bm_idx) in matched_indices.iter().enumerate().skip(scroll).take(list_h) {
            row_map.push(Some(vis_idx));
            let bm = &app.bookmarks.bookmarks[bm_idx];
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
            let name_t = truncate_end(&bm.name, name_col);
            let name_pad = " ".repeat(name_col.saturating_sub(width(&name_t)));
            let scope_raw = format!("[{}]", bm.scope.label());
            let scope_t = truncate_end(&scope_raw, scope_col);
            let scope_pad = " ".repeat(scope_col.saturating_sub(width(&scope_t)));
            let path_t = truncate_middle(&bm.path, path_col);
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
                        format!("{name_t}{name_pad} "),
                        Style::default()
                            .fg(theme::text_primary())
                            .bg(bg)
                            .add_modifier(if is_sel {
                                Modifier::BOLD
                            } else {
                                Modifier::empty()
                            }),
                    ),
                    Span::styled(
                        format!("{scope_t}{scope_pad} "),
                        Style::default().fg(theme::accent_mauve()).bg(bg),
                    ),
                    Span::styled(
                        path_t.into_owned(),
                        Style::default().fg(theme::accent_teal()).bg(bg),
                    ),
                ])
                .style(row_style),
            );
        }
    }
    frame.render_widget(Paragraph::new(rows), chunks[1]);

    let footer = vec![
        Line::from(Span::styled(
            "─".repeat(chunks[2].width as usize),
            Style::default().fg(theme::border_inactive()),
        )),
        Line::from(vec![
            Span::styled(" Enter", theme::key_badge_style()),
            Span::styled(" Open  ", theme::muted_style()),
            Span::styled("Ctrl+A", theme::key_badge_style()),
            Span::styled(" Add  ", theme::muted_style()),
            Span::styled("Ctrl+E", theme::key_badge_style()),
            Span::styled(" Edit  ", theme::muted_style()),
            Span::styled("Ctrl+D", theme::key_badge_style()),
            Span::styled(" Del  ", theme::muted_style()),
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
        ]),
    ];
    frame.render_widget(Paragraph::new(footer), chunks[2]);
    ModalListRect {
        list_area: chunks[1],
        row_map,
    }
}

pub fn render_bookmark_form(frame: &mut Frame, form: &BookmarkFormState) {
    let full = frame.area();
    let pct_x = if full.width < 80 { 92 } else { 66 };
    let area = centered_rect(pct_x, 14, full);
    frame.render_widget(Clear, area);

    let title = if form.edit_index.is_some() {
        " Edit Bookmark "
    } else {
        " Add Bookmark "
    };
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let row = |idx: usize, label: &str, value: Span<'static>| {
        let active = form.field_idx == idx;
        let ls = if active {
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD)
        } else {
            theme::muted_style()
        };
        Line::from(vec![
            Span::styled(if active { "▸ " } else { "  " }, ls),
            Span::styled(format!("{label:<10}"), ls),
            value,
        ])
    };

    let text_span = |idx: usize, val: &str, placeholder: &str| {
        if form.field_idx == idx {
            Span::styled(
                format!("{val}▌"),
                Style::default()
                    .fg(theme::text_primary())
                    .bg(theme::bg_highlight()),
            )
        } else if val.is_empty() {
            Span::styled(
                placeholder.to_string(),
                Style::default().fg(theme::border_inactive()),
            )
        } else {
            Span::styled(val.to_string(), Style::default().fg(theme::text_primary()))
        }
    };

    let scope_text = if form.remote_alias.is_some() {
        format!("◀ {} ▶", form.scope.label())
    } else {
        form.scope.label()
    };

    let mut lines = vec![
        row(0, "Name", text_span(0, &form.name, "e.g. App Logs")),
        Line::raw(""),
        row(1, "Path", text_span(1, &form.path, "e.g. /var/log")),
        Line::raw(""),
        row(
            2,
            "Scope",
            Span::styled(scope_text, Style::default().fg(theme::accent_mauve())),
        ),
        Line::raw(""),
    ];

    if let Some(err) = &form.error {
        lines.push(Line::from(Span::styled(
            format!("  ✗ {err}"),
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )));
    } else {
        lines.push(Line::from(vec![
            Span::styled("  Tab/↑↓", theme::key_badge_style()),
            Span::styled(" field  ", theme::muted_style()),
            Span::styled("←/→", theme::key_badge_style()),
            Span::styled(" scope  ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" save  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}
