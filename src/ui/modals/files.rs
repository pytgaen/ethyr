use super::*;

pub(super) fn render_file_preview_modal(frame: &mut Frame, preview: &FilePreviewState) {
    let full = frame.area();
    let height = full.height.saturating_sub(4).max(10);
    let area = centered_rect(88, height, full);
    frame.render_widget(Clear, area);

    let scope = if preview.is_remote { "Remote" } else { "Local" };
    let trunc_badge = if preview.from_tail {
        " [tail 64 KB]"
    } else if preview.truncated {
        " [first 64 KB]"
    } else {
        ""
    };
    let mode_badge = if preview.hex_mode {
        " [HEX]".to_string()
    } else {
        preview.syntax_badge()
    };
    let follow_badge = if preview.follow {
        if preview.follow_paused {
            " [FOLLOW paused]"
        } else {
            " [FOLLOW ●]"
        }
    } else {
        ""
    };
    let title = format!(
        " Preview ({scope}): {} — {}{mode_badge}{trunc_badge}{follow_badge} ",
        preview.name,
        format_size(preview.size)
    );

    let border_color = if preview.follow && !preview.follow_paused {
        theme::accent_green()
    } else {
        theme::border_active()
    };
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let show_search_bar = preview.search_active || !preview.search_query.is_empty();
    let constraints = if show_search_bar {
        vec![
            Constraint::Min(3),
            Constraint::Length(1),
            Constraint::Length(1),
        ]
    } else {
        vec![Constraint::Min(3), Constraint::Length(1)]
    };
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(inner);

    let visible_rows = chunks[0].height as usize;
    let total_lines = preview.lines.len();
    let start = preview.scroll.min(total_lines.saturating_sub(1));
    let end = (start + visible_rows).min(total_lines);
    let search_lower = preview.search_query.to_lowercase();
    let current_match_line = preview.matches.get(preview.match_cursor).copied();
    let bg = theme::bg_surface();

    let rendered: Vec<Line> = preview.lines[start..end]
        .iter()
        .enumerate()
        .map(|(offset, text)| {
            let line_idx = start + offset;
            let is_active_match = current_match_line == Some(line_idx);
            let line_bg = if is_active_match {
                theme::bg_highlight()
            } else {
                bg
            };
            if preview.hex_mode {
                let spans = highlight_line_spans(
                    text,
                    crate::editor::SyntaxKind::Plain,
                    &search_lower,
                    line_bg,
                );
                let mut out = vec![Span::styled(" ", Style::default().bg(line_bg))];
                out.extend(spans);
                Line::from(out)
            } else {
                let lineno = line_idx + 1;
                let mut out = vec![Span::styled(
                    format!(" {lineno:>4} │ "),
                    Style::default()
                        .fg(if is_active_match {
                            theme::accent_yellow()
                        } else {
                            theme::border_inactive()
                        })
                        .bg(line_bg),
                )];
                out.extend(highlight_line_spans(
                    text,
                    preview.syntax,
                    &search_lower,
                    line_bg,
                ));
                Line::from(out)
            }
        })
        .collect();

    frame.render_widget(Paragraph::new(rendered), chunks[0]);

    if show_search_bar {
        let match_info = if preview.search_query.is_empty() {
            String::new()
        } else if preview.matches.is_empty() {
            "  [no matches]".to_string()
        } else {
            format!("  [{}/{}]", preview.match_cursor + 1, preview.matches.len())
        };
        let cursor = if preview.search_active { "▌" } else { "" };
        let bar = Line::from(vec![
            Span::styled(
                " /",
                Style::default()
                    .fg(theme::accent_yellow())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("{}{cursor}", preview.search_query),
                Style::default().fg(theme::text_primary()),
            ),
            Span::styled(match_info, Style::default().fg(theme::accent_teal())),
            Span::styled(
                if preview.search_active {
                    "   Enter apply  F3/⇧F3 next/prev  Esc clear"
                } else {
                    "   n/N · F3/⇧F3 next/prev  Esc clear"
                },
                theme::muted_style(),
            ),
        ]);
        frame.render_widget(
            Paragraph::new(bar).style(Style::default().bg(theme::bg_highlight())),
            chunks[1],
        );
    }

    let footer_chunk = if show_search_bar {
        chunks[2]
    } else {
        chunks[1]
    };
    let footer = Line::from(vec![
        Span::styled(
            format!(" {}/{total_lines}  ", start + 1),
            Style::default().fg(theme::accent_teal()),
        ),
        Span::styled("/", theme::key_badge_style()),
        Span::styled(" find  ", theme::muted_style()),
        Span::styled("h", theme::key_badge_style()),
        Span::styled(
            if preview.hex_mode {
                " text  "
            } else {
                " hex  "
            },
            theme::muted_style(),
        ),
        Span::styled("f", theme::key_badge_style()),
        Span::styled(
            if preview.follow {
                " stop-follow  "
            } else {
                " follow  "
            },
            theme::muted_style(),
        ),
        Span::styled("g/G", theme::key_badge_style()),
        Span::styled(" top/end  ", theme::muted_style()),
        Span::styled("e/F4", theme::key_badge_style()),
        Span::styled(" edit  ", theme::muted_style()),
        Span::styled("E", theme::key_badge_style()),
        Span::styled(" $ED  ", theme::muted_style()),
        Span::styled("Esc/q", theme::key_badge_style()),
        Span::styled(" close", theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(footer), footer_chunk);
}

pub(super) fn render_file_diff_modal(frame: &mut Frame, diff: &FileDiffState) {
    let full = frame.area();
    let height = full.height.saturating_sub(3).max(12);
    let area = centered_rect(94, height, full);
    frame.render_widget(Clear, area);

    let effective_sbs = diff.side_by_side && area.width >= 100;
    let mode_tag = if effective_sbs {
        "Side-by-Side"
    } else if diff.side_by_side {
        "Unified (width<100)"
    } else {
        "Unified"
    };
    let ctx_tag = if diff.compact_context {
        "Compact"
    } else {
        "Full"
    };
    let summary = if diff.is_identical() {
        "identical".to_string()
    } else {
        format!("+{} -{}", diff.added, diff.removed)
    };
    let title = format!(
        " File Diff: {} ↔ {} ({summary}) [{mode_tag} • {ctx_tag}] ",
        truncate_middle(&diff.left_label, 28),
        truncate_middle(&diff.right_label, 28),
    );

    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(inner);

    let visible_rows = chunks[0].height as usize;

    let (total_rows, start, rendered): (usize, usize, Vec<Line>) = if diff.is_identical() {
        let lines = vec![
            Line::raw(""),
            Line::from(Span::styled(
                "  ✓ Both files are identical.",
                Style::default()
                    .fg(theme::accent_green())
                    .add_modifier(Modifier::BOLD),
            )),
        ];
        (lines.len(), 0, lines)
    } else if effective_sbs {
        let rows = diff.visible_side_by_side_rows();
        let total = rows.len();
        let start = diff.scroll.min(total.saturating_sub(1));
        let end = (start + visible_rows).min(total);
        let half = (chunks[0].width as usize).saturating_sub(3) / 2;
        let text_w = half.saturating_sub(7);

        let lines = rows[start..end]
            .iter()
            .map(|r| {
                if let Some(skipped) = r.gap_skipped {
                    return Line::from(Span::styled(
                        format!("  ··· {skipped} unchanged line(s) ···"),
                        Style::default()
                            .fg(theme::accent_mauve())
                            .add_modifier(Modifier::DIM),
                    ));
                }
                let fmt_half =
                    |no: Option<usize>, txt: &str, kind: &SideKind| -> Vec<Span<'static>> {
                        let num = no
                            .map(|n| format!("{n:>4} "))
                            .unwrap_or_else(|| "     ".into());
                        let (sig, fg) = match kind {
                            SideKind::Equal => (" ", theme::text_primary()),
                            SideKind::Delete => ("-", theme::accent_red()),
                            SideKind::Insert => ("+", theme::accent_green()),
                            SideKind::Empty => (" ", theme::border_inactive()),
                        };
                        let clipped = truncate_end(txt, text_w);
                        let pad = text_w.saturating_sub(width(&clipped));
                        vec![
                            Span::styled(num, Style::default().fg(theme::border_inactive())),
                            Span::styled(
                                format!("{sig} {clipped}{}", " ".repeat(pad)),
                                Style::default().fg(fg),
                            ),
                        ]
                    };
                let mut spans = fmt_half(r.left_no, &r.left_text, &r.left_kind);
                spans.push(Span::styled(
                    " │ ",
                    Style::default().fg(theme::border_inactive()),
                ));
                spans.extend(fmt_half(r.right_no, &r.right_text, &r.right_kind));
                Line::from(spans)
            })
            .collect();
        (total, start, lines)
    } else {
        let rows = diff.visible_unified_rows();
        let total = rows.len();
        let start = diff.scroll.min(total.saturating_sub(1));
        let end = (start + visible_rows).min(total);
        let lines = rows[start..end]
            .iter()
            .map(|r| match r {
                DiffRow::HunkGap { skipped } => Line::from(Span::styled(
                    format!("  ··· {skipped} unchanged line(s) ···"),
                    Style::default()
                        .fg(theme::accent_mauve())
                        .add_modifier(Modifier::DIM),
                )),
                DiffRow::Equal {
                    left_no,
                    right_no,
                    text,
                } => Line::from(vec![
                    Span::styled(
                        format!(" {left_no:>4} {right_no:>4} │ "),
                        Style::default().fg(theme::border_inactive()),
                    ),
                    Span::styled(
                        format!("  {text}"),
                        Style::default().fg(theme::text_primary()),
                    ),
                ]),
                DiffRow::Delete { left_no, text } => Line::from(vec![
                    Span::styled(
                        format!(" {left_no:>4}      │ "),
                        Style::default().fg(theme::accent_red()),
                    ),
                    Span::styled(
                        format!("- {text}"),
                        Style::default().fg(theme::accent_red()),
                    ),
                ]),
                DiffRow::Insert { right_no, text } => Line::from(vec![
                    Span::styled(
                        format!("      {right_no:>4} │ "),
                        Style::default().fg(theme::accent_green()),
                    ),
                    Span::styled(
                        format!("+ {text}"),
                        Style::default().fg(theme::accent_green()),
                    ),
                ]),
            })
            .collect();
        (total, start, lines)
    };

    frame.render_widget(Paragraph::new(rendered), chunks[0]);

    let hunks = diff.hunk_starts().len();
    let footer = Line::from(vec![
        Span::styled(
            format!(
                " Row {}/{total_rows}  ({hunks} hunk{})  ",
                start + 1,
                if hunks == 1 { "" } else { "s" }
            ),
            Style::default().fg(theme::accent_teal()),
        ),
        Span::styled("j/k", theme::key_badge_style()),
        Span::styled(" scroll  ", theme::muted_style()),
        Span::styled("n/N", theme::key_badge_style()),
        Span::styled(" hunk  ", theme::muted_style()),
        Span::styled("s", theme::key_badge_style()),
        Span::styled(" side-by-side  ", theme::muted_style()),
        Span::styled("c", theme::key_badge_style()),
        Span::styled(" context  ", theme::muted_style()),
        Span::styled("Esc/q", theme::key_badge_style()),
        Span::styled(" close", theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(footer), chunks[1]);
}

pub(super) fn render_find_modal(frame: &mut Frame, state: &FindModalState) {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 68 };
    let height = full.height.saturating_sub(2).clamp(10, 15);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let scope = if state.is_remote { "Remote" } else { "Local" };
    let title = format!(" Find / Panelize ({scope}) ");
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_teal()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let root_room = (inner.width as usize).saturating_sub(14);
    let mut lines = vec![
        Line::from(vec![
            Span::styled(" Root:        ", theme::muted_style()),
            Span::styled(
                truncate_middle(&state.root_label, root_room).into_owned(),
                Style::default().fg(theme::accent_teal()),
            ),
        ]),
        Line::raw(""),
    ];

    let text_fields = [
        (
            0usize,
            "Name glob",
            state.query.name_glob.as_str(),
            "e.g. *.conf, nginx, *.{yml,yaml} (empty = all)",
        ),
        (
            1usize,
            "Content",
            state.query.content_query.as_str(),
            "optional grep substring inside files",
        ),
    ];

    for (idx, label, val, placeholder) in text_fields {
        let active = state.field_idx == idx;
        let label_st = if active {
            Style::default()
                .fg(theme::accent_blue())
                .add_modifier(Modifier::BOLD)
        } else {
            theme::muted_style()
        };
        let display = if val.is_empty() && !active {
            Span::styled(placeholder, theme::muted_style())
        } else if active {
            Span::styled(
                format!("{val}▌"),
                Style::default()
                    .fg(theme::text_primary())
                    .bg(theme::bg_highlight()),
            )
        } else {
            Span::styled(val, Style::default().fg(theme::text_primary()))
        };
        lines.push(Line::from(vec![
            Span::styled(format!(" {label:<12}: "), label_st),
            display,
        ]));
    }

    lines.push(Line::raw(""));

    let toggle_span = |idx: usize, on: bool, label: &'static str| -> Vec<Span<'static>> {
        let focused = state.field_idx == idx;
        let mark = if on { "[x]" } else { "[ ]" };
        let st = if focused {
            Style::default()
                .fg(theme::accent_yellow())
                .bg(theme::bg_highlight())
                .add_modifier(Modifier::BOLD)
        } else if on {
            Style::default().fg(theme::accent_green())
        } else {
            theme::muted_style()
        };
        vec![
            Span::styled(format!("{mark} {label}"), st),
            Span::raw("   "),
        ]
    };

    let mut opt_spans = vec![Span::styled(" Options     : ", theme::muted_style())];
    opt_spans.extend(toggle_span(2, state.query.include_hidden, "Hidden"));
    opt_spans.extend(toggle_span(3, state.query.case_sensitive, "Case"));
    opt_spans.extend(toggle_span(
        4,
        state.query.skip_ignored,
        "Skip .git/target/node_modules",
    ));
    lines.push(Line::from(opt_spans));

    if let Some(err) = &state.error {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            format!(" ✗ {err}"),
            Style::default().fg(theme::accent_red()),
        )));
    } else {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            " Results open directly in the active pane (Esc exits panelized view).",
            theme::muted_style(),
        )));
    }

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(" Tab/↑↓", theme::key_badge_style()),
        Span::styled(" field  ", theme::muted_style()),
        Span::styled("Space", theme::key_badge_style()),
        Span::styled(" toggle  ", theme::muted_style()),
        Span::styled("Enter", theme::key_badge_style()),
        Span::styled(" search  ", theme::muted_style()),
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn render_pane_host_picker_modal(
    frame: &mut Frame,
    state: &PaneHostPickerState,
    app: &App,
) -> ModalListRect {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 66 };
    let height = full.height.saturating_sub(4).clamp(12, 22);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let pane_name = match state.pane {
        SftpPane::Local => "Left Pane",
        SftpPane::Remote => "Right Pane",
    };
    let title = format!(" Connect Host on {pane_name} ");
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_teal()))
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

    let query_line = Line::from(vec![
        Span::styled(" Filter: ", theme::muted_style()),
        Span::styled(
            format!("{}▌", state.query),
            Style::default()
                .fg(theme::text_primary())
                .bg(theme::bg_highlight()),
        ),
    ]);
    frame.render_widget(Paragraph::new(query_line), chunks[0]);

    let entries = app.pane_host_picker_entries(state);
    let vis_h = chunks[1].height as usize;
    let sel = state.selected.min(entries.len().saturating_sub(1));
    let start = if sel >= vis_h { sel + 1 - vis_h } else { 0 };
    let mut rows = Vec::with_capacity(vis_h);
    let mut row_map = Vec::with_capacity(vis_h);
    if entries.is_empty() {
        rows.push(Line::from(Span::styled(
            "   No matching hosts",
            theme::muted_style(),
        )));
    } else {
        let max_w = chunks[1].width as usize;
        for (idx, choice) in entries.iter().enumerate().skip(start).take(vis_h) {
            row_map.push(Some(idx));
            let is_sel = idx == sel;
            let marker = if is_sel { " ▸ " } else { "   " };
            let label = match choice {
                None => "[Local filesystem]  — switch pane back to local".to_string(),
                Some(h) => {
                    let target = h.hostname.as_deref().unwrap_or(&h.alias);
                    let user = h
                        .effective_user()
                        .map(|u| format!("{u}@"))
                        .unwrap_or_default();
                    let tags = if h.tags.is_empty() {
                        String::new()
                    } else {
                        format!("  [{}]", h.tags.join(","))
                    };
                    format!("{}  ({user}{target}){tags}", h.alias)
                }
            };
            let text = truncate_end(&format!("{marker}{label}"), max_w).into_owned();
            let style = if is_sel {
                theme::selected_row_style(true)
            } else if choice.is_none() {
                Style::default()
                    .fg(theme::accent_yellow())
                    .bg(theme::bg_surface())
            } else {
                Style::default()
                    .fg(theme::text_primary())
                    .bg(theme::bg_surface())
            };
            rows.push(Line::from(Span::styled(text, style)));
        }
    }
    frame.render_widget(Paragraph::new(rows), chunks[1]);

    let footer = Line::from(vec![
        Span::styled(" ↑↓", theme::key_badge_style()),
        Span::styled(" select  ", theme::muted_style()),
        Span::styled("Enter", theme::key_badge_style()),
        Span::styled(" connect  ", theme::muted_style()),
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(footer), chunks[2]);
    ModalListRect {
        list_area: chunks[1],
        row_map,
    }
}

pub(super) fn render_staging_modal(
    frame: &mut Frame,
    state: &StagingModalState,
    app: &App,
) -> ModalListRect {
    let full = frame.area();
    let height = full.height.saturating_sub(6).clamp(12, 26);
    let area = centered_rect(82, height, full);
    frame.render_widget(Clear, area);

    let items = if state.is_remote {
        &app.sftp.remote_staged
    } else {
        &app.sftp.local_staged
    };
    let scope_label = if state.is_remote {
        let alias = app
            .sftp
            .remote_staged_origin
            .as_ref()
            .map(|(a, _)| a.as_str())
            .or_else(|| app.sftp.active_remote_alias())
            .unwrap_or("disconnected");
        format!("Remote: {alias}")
    } else {
        "Local".to_string()
    };
    let dest_hint = app
        .staging_destination_label(state.is_remote)
        .map(|d| format!(" → {d}"))
        .unwrap_or_default();
    let total_bytes: u64 = items.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
    let title = format!(
        " Staging Area — {} item(s) ({scope_label}, {}){dest_hint} ",
        items.len(),
        format_size(total_bytes)
    );

    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_yellow()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(inner);

    let mut row_map = Vec::new();
    if items.is_empty() {
        let empty = vec![
            Line::raw(""),
            Line::from(Span::styled(
                format!("  No {scope_label} items staged yet."),
                theme::muted_style(),
            )),
            Line::from(vec![
                Span::styled("  Press ", theme::muted_style()),
                Span::styled(
                    app.settings
                        .keybindings
                        .label_for(crate::actions::ActionId::FilesStageToggle),
                    theme::key_badge_style(),
                ),
                Span::styled(
                    " in [2] Files to collect files across directories.",
                    theme::muted_style(),
                ),
            ]),
        ];
        frame.render_widget(Paragraph::new(empty), chunks[0]);
    } else {
        let visible_rows = chunks[0].height as usize;
        let sel = state.selected.min(items.len().saturating_sub(1));
        let start = if sel >= visible_rows {
            sel + 1 - visible_rows
        } else {
            0
        };
        let end = (start + visible_rows).min(items.len());
        row_map.extend((start..end).map(Some));
        let path_room = (chunks[0].width as usize).saturating_sub(16);

        let lines: Vec<Line> = items[start..end]
            .iter()
            .enumerate()
            .map(|(offset, e)| {
                let idx = start + offset;
                let active = idx == sel;
                let prefix = if active { "▸ " } else { "  " };
                let icon = if e.is_dir { "▸ " } else { "  " };
                let size_str = if e.is_dir {
                    "<DIR>".to_string()
                } else {
                    format_size(e.size)
                };
                let bg = if active {
                    theme::bg_highlight()
                } else {
                    theme::bg_surface()
                };
                let row_style = if active {
                    theme::selected_row_style(true)
                } else {
                    Style::default().bg(theme::bg_surface())
                };
                let path_txt = truncate_middle(&e.path, path_room);
                let pad = path_room.saturating_sub(width(&path_txt));
                Line::from(vec![
                    Span::styled(
                        format!("{prefix}{icon}{path_txt}{}", " ".repeat(pad)),
                        Style::default()
                            .fg(if active {
                                theme::accent_yellow()
                            } else if e.is_dir {
                                theme::accent_blue()
                            } else {
                                theme::text_primary()
                            })
                            .bg(bg),
                    ),
                    Span::styled(
                        format!("  {size_str:>8} "),
                        Style::default().fg(theme::text_muted()).bg(bg),
                    ),
                ])
                .style(row_style)
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), chunks[0]);
    }

    let mut footer_spans = vec![
        Span::styled(" c", theme::key_badge_style()),
        Span::styled(" Copy  ", theme::muted_style()),
        Span::styled("m", theme::key_badge_style()),
        Span::styled(" Move  ", theme::muted_style()),
        Span::styled("!", theme::key_badge_style()),
        Span::styled(" Action  ", theme::muted_style()),
        Span::styled("Y", theme::key_badge_style()),
        Span::styled(" Paths  ", theme::muted_style()),
        Span::styled("@", theme::key_badge_style()),
        Span::styled(" @refs  ", theme::muted_style()),
        Span::styled("A", theme::key_badge_style()),
        Span::styled(" AI ctx  ", theme::muted_style()),
        Span::styled("g", theme::key_badge_style()),
        Span::styled(" git diff  ", theme::muted_style()),
        Span::styled("d", theme::key_badge_style()),
        Span::styled(" Unstage  ", theme::muted_style()),
        Span::styled("D", theme::key_badge_style()),
        Span::styled(" Del  ", theme::muted_style()),
        Span::styled("X", theme::key_badge_style()),
        Span::styled(" Clear  ", theme::muted_style()),
    ];
    if app.sftp.has_remote() {
        footer_spans.push(Span::styled("Tab", theme::key_badge_style()));
        footer_spans.push(Span::styled(" L/R  ", theme::muted_style()));
    }
    footer_spans.push(Span::styled("Esc", theme::key_badge_style()));
    footer_spans.push(Span::styled(" Close", theme::muted_style()));
    frame.render_widget(Paragraph::new(Line::from(footer_spans)), chunks[1]);
    ModalListRect {
        list_area: chunks[0],
        row_map,
    }
}

pub(super) fn render_copy_options_modal(
    frame: &mut Frame,
    state: &CopyOptionsState,
) -> Vec<Button> {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 72 };
    let height = full.height.saturating_sub(2).clamp(9, 12);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" Copy Options ({}) ", state.direction.arrow()))
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_teal()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let names: Vec<&str> = state
        .items
        .iter()
        .take(3)
        .map(|e| e.name.as_str())
        .collect();
    let more = if state.items.len() > 3 { ", …" } else { "" };
    let items_summary = format!("{} item(s) ({}{more})", state.items.len(), names.join(", "));
    let room = (inner.width as usize).saturating_sub(13);
    let choice = |on: bool, key: char, what: &'static str, style: Style| {
        Line::from(vec![
            Span::styled(
                if on { " [x] " } else { " [ ] " },
                if on { style } else { theme::muted_style() },
            ),
            Span::styled(key.to_string(), theme::key_badge_style()),
            Span::styled(
                format!("  {what}"),
                if on { style } else { theme::muted_style() },
            ),
        ])
    };
    let on = Style::default().fg(theme::accent_green());

    let rows = [
        (
            Line::from(vec![
                Span::styled(" Items:     ", theme::muted_style()),
                Span::styled(
                    truncate_middle(&items_summary, room).into_owned(),
                    Style::default().fg(theme::accent_teal()),
                ),
            ]),
            None,
        ),
        (
            Line::from(vec![
                Span::styled(" Dest:      ", theme::muted_style()),
                Span::styled(
                    truncate_middle(&state.destination_label, room).into_owned(),
                    Style::default().fg(theme::accent_green()),
                ),
            ]),
            None,
        ),
        (Line::raw(""), None),
        (
            choice(
                state.preserve.permissions,
                'p',
                "Preserve permissions (chmod)",
                on,
            ),
            Some(KeyCode::Char('p')),
        ),
        (
            choice(
                state.preserve.timestamps,
                't',
                "Preserve timestamps (modified time)",
                on,
            ),
            Some(KeyCode::Char('t')),
        ),
    ];

    let mut buttons = Vec::new();
    let mut left = inner;
    for (line, key) in rows {
        let row = Rect { height: 1, ..left }.intersection(left);
        frame.render_widget(Paragraph::new(line), row);
        buttons.extend(key.map(|code| (row, plain_key(code))));
        left.y += row.height;
        left.height -= row.height;
    }

    let bar = Rect {
        y: left.bottom().saturating_sub(1),
        height: left.height.min(1),
        ..left
    };
    buttons.extend(render_key_bar(
        frame,
        bar,
        &[
            ("Enter", "copy", Some(plain_key(KeyCode::Enter))),
            ("Esc", "cancel", Some(plain_key(KeyCode::Esc))),
        ],
    ));
    buttons
}

pub(super) fn render_sync_confirm_modal(
    frame: &mut Frame,
    job: &RsyncJob,
    host_is_protected: bool,
) -> Vec<Button> {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 76 };
    let height = full.height.saturating_sub(2).clamp(14, 20);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let title = if job.is_local() {
        " Rsync Directory Sync (Local) ".to_string()
    } else {
        format!(" Rsync Directory Sync ({}) ", job.host_alias)
    };
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_teal()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let right = if job.is_local() {
        job.remote_dir.clone()
    } else {
        format!("{}:{}", job.ssh_target, job.remote_dir)
    };
    let (src, dst) = match job.direction {
        SyncDirection::LocalToRemote => (job.local_dir.clone(), right),
        SyncDirection::RemoteToLocal => (right, job.local_dir.clone()),
    };
    let path = |path: &str| {
        let room = (inner.width as usize).saturating_sub(13);
        truncate_middle(path, room).into_owned()
    };
    let choice = |on: bool, key: char, what: &'static str, style: Style| {
        Line::from(vec![
            Span::styled(
                if on { " [x] " } else { " [ ] " },
                if on { style } else { theme::muted_style() },
            ),
            Span::styled(key.to_string(), theme::key_badge_style()),
            Span::styled(
                format!("  {what}"),
                if on { style } else { theme::muted_style() },
            ),
        ])
    };
    let on = Style::default().fg(theme::accent_yellow());
    let danger = Style::default()
        .fg(theme::accent_red())
        .add_modifier(Modifier::BOLD);

    let rows = [
        (
            Line::from(vec![
                Span::styled(" Direction: ", theme::muted_style()),
                Span::styled(
                    format!("◀ {} ▶", job.direction.label_for(job.is_local())),
                    Style::default()
                        .fg(theme::accent_mauve())
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Some(KeyCode::Tab),
        ),
        (
            Line::from(vec![
                Span::styled(" Source:    ", theme::muted_style()),
                Span::styled(path(&src), Style::default().fg(theme::accent_teal())),
            ]),
            None,
        ),
        (
            Line::from(vec![
                Span::styled(" Dest:      ", theme::muted_style()),
                Span::styled(path(&dst), Style::default().fg(theme::accent_green())),
            ]),
            None,
        ),
        (
            if host_is_protected && job.direction == SyncDirection::LocalToRemote {
                Line::from(Span::styled(
                    format!(" ⚠ Writes to '{}', a protected host", job.host_alias),
                    danger,
                ))
            } else {
                Line::raw("")
            },
            None,
        ),
        (
            choice(job.dry_run, 'n', "Dry run: only show what would change", on),
            Some(KeyCode::Char('n')),
        ),
        (
            choice(
                job.keep_newer,
                'u',
                "Keep the files that are newer at the destination",
                Style::default().fg(theme::accent_green()),
            ),
            Some(KeyCode::Char('u')),
        ),
        (
            choice(
                job.delete_extra,
                'x',
                "Delete everything the source does not have",
                danger,
            ),
            Some(KeyCode::Char('x')),
        ),
        (
            choice(
                job.preserve_permissions,
                'p',
                "Preserve permissions (chmod)",
                Style::default().fg(theme::accent_green()),
            ),
            Some(KeyCode::Char('p')),
        ),
        (
            choice(
                job.preserve_timestamps,
                't',
                "Preserve timestamps (modified time)",
                Style::default().fg(theme::accent_green()),
            ),
            Some(KeyCode::Char('t')),
        ),
        (
            choice(job.watch, 'w', "Watch: sync again after every change", on),
            Some(KeyCode::Char('w')),
        ),
    ];

    let mut buttons = Vec::new();
    let mut left = inner;
    for (line, key) in rows {
        let row = Rect { height: 1, ..left }.intersection(left);
        frame.render_widget(Paragraph::new(line), row);
        buttons.extend(key.map(|code| (row, plain_key(code))));
        left.y += row.height;
        left.height -= row.height;
    }

    let bar = Rect {
        y: left.bottom().saturating_sub(1),
        height: left.height.min(1),
        ..left
    };
    let command = Rect {
        y: left.y + left.height.min(1),
        height: left.height.saturating_sub(3),
        ..left
    };
    let text = Span::styled(format!(" $ {}", job.short_command()), theme::muted_style());
    frame.render_widget(Paragraph::new(text).wrap(Wrap { trim: false }), command);
    buttons.extend(render_key_bar(
        frame,
        bar,
        &[
            ("Enter", "start", Some(plain_key(KeyCode::Enter))),
            ("Tab", "flip", Some(plain_key(KeyCode::Tab))),
            ("Esc", "cancel", Some(plain_key(KeyCode::Esc))),
        ],
    ));
    buttons
}
