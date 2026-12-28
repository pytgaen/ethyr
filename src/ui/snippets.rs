use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState, Wrap};

use crate::actions::ActionId;
use crate::app::{App, SnippetFocus};
use crate::ssh::snippets::{SnippetExecStatus, SnippetKind};
use crate::ui::text::{truncate_end, truncate_middle, width};
use crate::ui::{compact_bar, is_compact, theme};

pub fn render_snippets(frame: &mut Frame, area: Rect, app: &mut App) {
    let outer = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(if is_compact(frame) { 1 } else { 3 }),
            Constraint::Min(6),
        ])
        .split(area);

    app.ui_rects.snippets_scope_bar = outer[0];
    render_target_bar(frame, outer[0], app);

    let split = if outer[1].width < 80 {
        Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(45), Constraint::Percentage(55)])
            .split(outer[1])
    } else {
        Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(38), Constraint::Percentage(62)])
            .split(outer[1])
    };

    app.ui_rects.snippets_list = split[0];
    app.ui_rects.snippets_output = split[1];
    render_snippet_list(frame, split[0], app);
    render_snippet_output(frame, split[1], app);
}

fn render_target_bar(frame: &mut Frame, area: Rect, app: &App) {
    let targets = app.snippet_target_hosts();
    let names_preview: String = if targets.is_empty() {
        "(none)".to_string()
    } else {
        let joined: Vec<&str> = targets.iter().take(6).map(|h| h.alias.as_str()).collect();
        if targets.len() > 6 {
            format!("{}, +{} more", joined.join(", "), targets.len() - 6)
        } else {
            joined.join(", ")
        }
    };

    let scope_style = Style::default()
        .fg(theme::bg_surface())
        .bg(theme::accent_mauve())
        .add_modifier(Modifier::BOLD);
    let scope = format!(" {} ({}) ", app.snippet_scope.label(), targets.len());

    let scope_key = app
        .settings
        .keybindings
        .label_for(ActionId::SnippetCycleScope);

    if is_compact(frame) {
        let lead = vec![
            Span::styled(format!(" {scope_key}"), theme::key_badge_style()),
            Span::styled(" Targets: ", theme::muted_style()),
            Span::styled(scope, scope_style),
        ];
        let used = Line::from(lead.clone()).width() + 2;
        let room = (area.width as usize).saturating_sub(used);
        let names = truncate_end(&names_preview, room).into_owned();
        frame.render_widget(
            Paragraph::new(compact_bar(area.width, lead, &[names])),
            area,
        );
        return;
    }

    let block = Block::default()
        .title(format!(" Multi-Host Target Scope [{scope_key} to cycle] "))
        .title_style(theme::muted_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(false));

    let line = Line::from(vec![
        Span::styled(scope, scope_style),
        Span::raw("  "),
        Span::styled(names_preview, Style::default().fg(theme::accent_teal())),
    ]);

    frame.render_widget(Paragraph::new(line).block(block), area);
}

fn render_snippet_list(frame: &mut Frame, area: Rect, app: &mut App) {
    let active = app.snippet_focus == SnippetFocus::List;
    let visible = app.visible_snippet_indices();
    let filter_tag = app.snippet_kind_filter.label();
    let kb = &app.settings.keybindings;
    let filter_key = kb.label_for(ActionId::SnippetFilterKind);
    let add_key = kb.label_for(ActionId::SnippetAdd);
    let block = Block::default()
        .title(format!(
            " Snippets & Actions ({}) [{filter_key}: {filter_tag}] ",
            visible.len()
        ))
        .title_style(if active {
            theme::title_style()
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(active));

    if visible.is_empty() {
        let p = Paragraph::new(vec![
            Line::raw(""),
            Line::from(Span::styled(
                "  No snippets match this filter.",
                theme::muted_style(),
            )),
            Line::from(vec![
                Span::styled("  Press ", theme::muted_style()),
                Span::styled(add_key, theme::key_badge_style()),
                Span::styled(" to add one or ", theme::muted_style()),
                Span::styled(filter_key, theme::key_badge_style()),
                Span::styled(" to change filter.", theme::muted_style()),
            ]),
        ])
        .block(block);
        frame.render_widget(p, area);
        return;
    }

    let header = Row::new([
        Cell::from("Kind"),
        Cell::from("Name"),
        Cell::from("Command"),
    ])
    .style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    );

    let highlight = if active { "▸ " } else { "  " };
    // The command of the selected snippet is shown in full on the right.
    let room = (area.width.saturating_sub(11)) as usize;
    let longest = visible
        .iter()
        .filter_map(|&idx| app.snippets.snippets.get(idx))
        .map(|s| width(&s.name))
        .max();
    let name_width = longest.unwrap_or(0).clamp(4, room.max(4));
    let command_width = room.saturating_sub(name_width + 1);

    let rows: Vec<Row> = visible
        .iter()
        .filter_map(|&idx| app.snippets.snippets.get(idx))
        .map(|s| {
            let kind_color = match s.kind {
                SnippetKind::Host => theme::accent_blue(),
                SnippetKind::File => theme::accent_teal(),
                SnippetKind::Any => theme::accent_mauve(),
            };
            Row::new([
                Cell::from(format!("[{}]", s.kind.label())).style(Style::default().fg(kind_color)),
                Cell::from(truncate_middle(&s.name, name_width).into_owned())
                    .style(Style::default().fg(theme::text_primary())),
                Cell::from(truncate_end(&s.command, command_width).into_owned())
                    .style(theme::muted_style()),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(6),
            Constraint::Length(name_width as u16),
            Constraint::Length(command_width as u16),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(theme::selected_row_style(active))
    .highlight_symbol(highlight);

    let mut state = TableState::default();
    state.select(Some(
        app.snippet_selected.min(visible.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(table, area, &mut state);
    app.ui_rects.snippets_list_offset = state.offset();
}

fn render_snippet_output(frame: &mut Frame, area: Rect, app: &App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(6), Constraint::Min(6)])
        .split(area);

    // Selected snippet details
    let detail_block = Block::default()
        .title(" Command ")
        .title_style(theme::muted_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(false));

    let kb = &app.settings.keybindings;
    let run_key = kb.label_for(ActionId::SnippetRun);
    let filter_key = kb.label_for(ActionId::SnippetFilterKind);
    let crud_keys = format!(
        "{}/{}/{}",
        kb.label_for(ActionId::SnippetAdd),
        kb.label_for(ActionId::SnippetEdit),
        kb.label_for(ActionId::SnippetDelete),
    );
    let files_act_key = kb.label_for(ActionId::FilesRunAction);
    let host_tag_key = kb.label_for(ActionId::HostTagFilter);

    let detail_lines = if let Some(s) = app.selected_snippet() {
        let mut meta = format!(" Kind: {}", s.kind.label());
        if !s.ext_filter.trim().is_empty() {
            meta.push_str(&format!("  •  Ext: {}", s.ext_filter.trim()));
        }
        if s.confirm {
            meta.push_str("  •  Confirm: yes");
        }
        vec![
            Line::from(vec![
                Span::styled(" $ ", Style::default().fg(theme::accent_green())),
                Span::styled(
                    &s.command,
                    Style::default()
                        .fg(theme::text_primary())
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(Span::styled(
                if s.description.is_empty() {
                    " (no description)"
                } else {
                    s.description.as_str()
                },
                theme::muted_style(),
            )),
            Line::from(Span::styled(
                meta,
                Style::default().fg(theme::accent_teal()),
            )),
            Line::from(vec![
                Span::styled(format!(" {run_key}"), theme::key_badge_style()),
                Span::styled(" run  ", theme::muted_style()),
                Span::styled(filter_key, theme::key_badge_style()),
                Span::styled(" filter  ", theme::muted_style()),
                Span::styled(crud_keys, theme::key_badge_style()),
                Span::styled(" add/edit/del  ", theme::muted_style()),
                Span::styled(files_act_key, theme::key_badge_style()),
                Span::styled(" use in [2] Files", theme::muted_style()),
            ]),
        ]
    } else {
        vec![Line::from(Span::styled(
            " Select or create a snippet.",
            theme::muted_style(),
        ))]
    };
    frame.render_widget(
        Paragraph::new(detail_lines)
            .block(detail_block)
            .wrap(Wrap { trim: false }),
        chunks[0],
    );

    // Output stream
    let out_active = app.snippet_focus == SnippetFocus::Output;
    let out_title = if let Some(cmd) = &app.snippet_last_command {
        format!(" Execution Output — {} ", cmd)
    } else {
        " Execution Output ".to_string()
    };
    let out_block = Block::default()
        .title(out_title)
        .title_style(if out_active {
            theme::title_style()
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(out_active));

    if app.snippet_results.is_empty() {
        let p = Paragraph::new(vec![
            Line::raw(""),
            Line::from(Span::styled(
                format!("  Press {run_key} to run the selected snippet across your target host(s)."),
                theme::muted_style(),
            )),
            Line::from(Span::styled(
                format!("  Tip: Mark multiple hosts with Space in [1] Hosts or filter by tag with '{host_tag_key}'."),
                theme::muted_style(),
            )),
        ])
        .block(out_block);
        frame.render_widget(p, chunks[1]);
        return;
    }

    let inner_height = chunks[1].height.saturating_sub(2) as usize;
    let total: usize = app
        .snippet_results
        .iter()
        .map(|res| {
            let body_lines = match &res.status {
                SnippetExecStatus::Done { output, .. } => output.lines().count(),
                _ => 0,
            };
            body_lines + 2
        })
        .sum();
    let scroll = app.snippet_output_scroll.min(total.saturating_sub(1));
    let end = (scroll + inner_height).min(total);

    let mut visible: Vec<Line> = Vec::with_capacity(inner_height);
    let mut row_idx = 0usize;
    'outer: for res in &app.snippet_results {
        let block_lines = match &res.status {
            SnippetExecStatus::Done { output, .. } => output.lines().count() + 2,
            _ => 2,
        };
        if row_idx + block_lines <= scroll {
            row_idx += block_lines;
            continue;
        }
        if row_idx >= end {
            break;
        }
        match &res.status {
            SnippetExecStatus::Running => {
                if row_idx >= scroll {
                    visible.push(Line::from(vec![
                        Span::styled(
                            format!(" ⟳ {} ", res.alias),
                            Style::default()
                                .fg(theme::accent_yellow())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("running...", theme::muted_style()),
                    ]));
                }
                row_idx += 1;
            }
            SnippetExecStatus::Done {
                exit_code,
                duration_ms,
                output,
            } => {
                if row_idx >= scroll {
                    let (icon, color) = if *exit_code == 0 {
                        ("✓", theme::accent_green())
                    } else {
                        ("✗", theme::accent_red())
                    };
                    visible.push(Line::from(vec![
                        Span::styled(
                            format!(" {icon} {} ", res.alias),
                            Style::default().fg(color).add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(
                            format!("[exit {exit_code} • {duration_ms} ms]"),
                            theme::muted_style(),
                        ),
                    ]));
                }
                row_idx += 1;
                for out_line in output.lines() {
                    if row_idx >= end {
                        break 'outer;
                    }
                    if row_idx >= scroll {
                        visible.push(Line::from(Span::styled(
                            format!("   {out_line}"),
                            Style::default().fg(theme::text_primary()),
                        )));
                    }
                    row_idx += 1;
                }
            }
            SnippetExecStatus::Error {
                duration_ms,
                message,
            } => {
                if row_idx >= scroll {
                    visible.push(Line::from(vec![
                        Span::styled(
                            format!(" ✗ {} ", res.alias),
                            Style::default()
                                .fg(theme::accent_red())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled(format!("[{duration_ms} ms] "), theme::muted_style()),
                        Span::styled(message.as_str(), Style::default().fg(theme::accent_red())),
                    ]));
                }
                row_idx += 1;
            }
        }
        if row_idx >= end {
            break;
        }
        if row_idx >= scroll {
            visible.push(Line::raw(""));
        }
        row_idx += 1;
    }

    frame.render_widget(Paragraph::new(visible).block(out_block), chunks[1]);
}
