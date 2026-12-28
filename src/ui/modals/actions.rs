use super::*;

pub(super) fn render_file_action_picker_modal(
    frame: &mut Frame,
    state: &FileActionPickerState,
    app: &App,
) {
    let full = frame.area();
    let height = full.height.saturating_sub(6).clamp(15, 26);
    let area = centered_rect(84, height, full);
    frame.render_widget(Clear, area);

    let scope = if state.ctx.is_remote {
        format!(
            "Remote: {}",
            state.ctx.host_alias.as_deref().unwrap_or("remote")
        )
    } else {
        "Local".to_string()
    };
    let target_label = if state.ctx.files.len() > 1 {
        format!("{} items", state.ctx.files.len())
    } else {
        state.ctx.primary_name.clone()
    };
    let title = format!(" Run Action / Snippet ({scope} — {target_label}) ");
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_mauve()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(4),
            Constraint::Length(2),
            Constraint::Length(1),
        ])
        .split(inner);

    let ext_badge = if state.show_all_ext {
        "[all ext]"
    } else {
        "[matching ext]"
    };
    let query_line = Line::from(vec![
        Span::styled(
            " > ",
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!("{}▌", state.query),
            Style::default()
                .fg(theme::text_primary())
                .bg(theme::bg_highlight()),
        ),
        Span::styled(
            format!("   {ext_badge}  (filter or type !cmd for ad-hoc)"),
            theme::muted_style(),
        ),
    ]);
    frame.render_widget(Paragraph::new(query_line), chunks[0]);

    let matches = app.filtered_file_actions(state);
    let ad_hoc = state.query.trim().strip_prefix('!').map(str::trim);

    let resolved_preview = if let Some(cmd) = ad_hoc
        && !cmd.is_empty()
    {
        expand_file_command(cmd, &state.ctx)
    } else if let Some(&idx) = matches.get(state.selected.min(matches.len().saturating_sub(1)))
        && let Some(snip) = app.snippets.snippets.get(idx)
    {
        expand_file_command(&snip.command, &state.ctx)
    } else if !state.query.trim().is_empty() {
        expand_file_command(state.query.trim(), &state.ctx)
    } else {
        String::new()
    };

    if matches.is_empty() {
        let mut empty_lines = vec![Line::from(Span::styled(
            "  No matching File/Any actions.",
            theme::muted_style(),
        ))];
        if !state.query.trim().is_empty() {
            empty_lines.push(Line::from(vec![
                Span::styled("  Press ", theme::muted_style()),
                Span::styled("Ctrl+R", theme::key_badge_style()),
                Span::styled(
                    " (or prefix with '!' + Enter) to run your typed command directly.",
                    theme::muted_style(),
                ),
            ]));
        } else {
            empty_lines.push(Line::from(vec![
                Span::styled("  Press ", theme::muted_style()),
                Span::styled("Ctrl+N", theme::key_badge_style()),
                Span::styled(" to add a new File action, or ", theme::muted_style()),
                Span::styled("Tab", theme::key_badge_style()),
                Span::styled(" to show all extensions.", theme::muted_style()),
            ]));
        }
        frame.render_widget(Paragraph::new(empty_lines), chunks[1]);
    } else {
        let visible_rows = chunks[1].height as usize;
        let sel = state.selected.min(matches.len().saturating_sub(1));
        let start = if sel >= visible_rows {
            sel + 1 - visible_rows
        } else {
            0
        };
        let end = (start + visible_rows).min(matches.len());
        let cmd_room = (chunks[1].width as usize).saturating_sub(36);

        let rows: Vec<Line> = matches[start..end]
            .iter()
            .enumerate()
            .filter_map(|(off, &idx)| {
                let s = app.snippets.snippets.get(idx)?;
                let is_sel = start + off == sel;
                let bg = if is_sel {
                    theme::bg_highlight()
                } else {
                    theme::bg_surface()
                };
                let kind_col = match s.kind {
                    SnippetKind::File => theme::accent_teal(),
                    SnippetKind::Any => theme::accent_mauve(),
                    SnippetKind::Host => theme::accent_blue(),
                };
                let prefix = if is_sel { "▸ " } else { "  " };
                let name_trunc = truncate_middle(&s.name, 24);
                let pad = 24usize.saturating_sub(width(&name_trunc));
                let cmd_trunc = truncate_middle(&s.command, cmd_room);
                let row_style = if is_sel {
                    theme::selected_row_style(true)
                } else {
                    Style::default().bg(theme::bg_surface())
                };
                Some(
                    Line::from(vec![
                        Span::styled(prefix, Style::default().fg(theme::accent_yellow()).bg(bg)),
                        Span::styled(
                            format!("[{}] ", s.kind.label()),
                            Style::default().fg(kind_col).bg(bg),
                        ),
                        Span::styled(
                            format!("{name_trunc}{}  ", " ".repeat(pad)),
                            Style::default()
                                .fg(if is_sel {
                                    theme::accent_yellow()
                                } else {
                                    theme::text_primary()
                                })
                                .bg(bg)
                                .add_modifier(if is_sel {
                                    Modifier::BOLD
                                } else {
                                    Modifier::empty()
                                }),
                        ),
                        Span::styled(
                            cmd_trunc.into_owned(),
                            Style::default().fg(theme::text_muted()).bg(bg),
                        ),
                    ])
                    .style(row_style),
                )
            })
            .collect();
        frame.render_widget(Paragraph::new(rows), chunks[1]);
    }

    let preview_room = (chunks[2].width as usize).saturating_sub(14);
    let preview_line = Line::from(vec![
        Span::styled(" Resolved: $ ", Style::default().fg(theme::accent_green())),
        Span::styled(
            truncate_middle(&resolved_preview, preview_room).into_owned(),
            Style::default().fg(theme::accent_teal()),
        ),
    ]);
    frame.render_widget(Paragraph::new(preview_line), chunks[2]);

    let footer = Line::from(vec![
        Span::styled(" Enter", theme::key_badge_style()),
        Span::styled(" run  ", theme::muted_style()),
        Span::styled("Ctrl+R", theme::key_badge_style()),
        Span::styled(" run ad-hoc  ", theme::muted_style()),
        Span::styled("Tab", theme::key_badge_style()),
        Span::styled(" ext filter  ", theme::muted_style()),
        Span::styled("Ctrl+N", theme::key_badge_style()),
        Span::styled(" new action  ", theme::muted_style()),
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(footer), chunks[3]);
}

pub(super) fn render_action_output_modal(frame: &mut Frame, state: &ActionOutputState) {
    let full = frame.area();
    let height = full.height.saturating_sub(4).max(12);
    let area = centered_rect(88, height, full);
    frame.render_widget(Clear, area);

    let (status_badge, border_col) = match &state.status {
        SnippetExecStatus::Running => (" [Running…]".to_string(), theme::accent_yellow()),
        SnippetExecStatus::Done {
            exit_code: 0,
            duration_ms,
            ..
        } => (
            format!(" [✓ exit 0 • {duration_ms}ms]"),
            theme::accent_green(),
        ),
        SnippetExecStatus::Done {
            exit_code,
            duration_ms,
            ..
        } => (
            format!(" [✗ exit {exit_code} • {duration_ms}ms]"),
            theme::accent_red(),
        ),
        SnippetExecStatus::Error { duration_ms, .. } => {
            (format!(" [✗ error • {duration_ms}ms]"), theme::accent_red())
        }
    };
    let title = format!(
        " Action Output ({}): {}{status_badge} ",
        state.scope_label, state.name
    );
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_col))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(2),
            Constraint::Min(3),
            Constraint::Length(1),
        ])
        .split(inner);

    let cmd_room = (chunks[0].width as usize).saturating_sub(5);
    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(" $ ", Style::default().fg(theme::accent_green())),
            Span::styled(
                truncate_middle(&state.command, cmd_room).into_owned(),
                Style::default().fg(theme::accent_teal()),
            ),
        ])),
        chunks[0],
    );

    let body_text = match &state.status {
        SnippetExecStatus::Running => "Running command…".to_string(),
        SnippetExecStatus::Done { output, .. } => output.clone(),
        SnippetExecStatus::Error { message, .. } => message.clone(),
    };
    let all_lines: Vec<&str> = body_text.lines().collect();
    let visible_rows = chunks[1].height as usize;
    let start = state.scroll.min(all_lines.len().saturating_sub(1));
    let end = (start + visible_rows).min(all_lines.len());
    let rendered: Vec<Line> = all_lines[start..end]
        .iter()
        .map(|l| {
            Line::from(Span::styled(
                format!(" {l}"),
                Style::default().fg(theme::text_primary()),
            ))
        })
        .collect();
    frame.render_widget(Paragraph::new(rendered), chunks[1]);

    let footer = Line::from(vec![
        Span::styled(
            format!(" Line {}/{}  ", start + 1, all_lines.len().max(1)),
            Style::default().fg(theme::accent_teal()),
        ),
        Span::styled("j/k", theme::key_badge_style()),
        Span::styled(" scroll  ", theme::muted_style()),
        Span::styled("Y", theme::key_badge_style()),
        Span::styled(" copy output  ", theme::muted_style()),
        Span::styled("Esc/q", theme::key_badge_style()),
        Span::styled(" close", theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(footer), chunks[2]);
}
