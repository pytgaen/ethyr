use super::*;

pub(super) fn render_host_form(frame: &mut Frame, form: &HostFormState) {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 68 };
    let height = full.height.saturating_sub(2).clamp(12, 23);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let title = if let Some(orig) = &form.original_alias {
        format!(" Edit SSH Host: {orig} ")
    } else {
        " Add SSH Host ".to_string()
    };

    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let fields = [
        ("Alias*", &form.draft.alias, "e.g. prod-web"),
        (
            "HostName",
            &form.draft.hostname,
            "e.g. 10.0.1.25 or app.example.com",
        ),
        ("User", &form.draft.user, "e.g. deploy"),
        ("Port", &form.draft.port, "default 22"),
        (
            "IdentityFile",
            &form.draft.identity_file,
            "e.g. ~/.ssh/id_ed25519",
        ),
        ("ProxyJump", &form.draft.proxy_jump, "e.g. bastion"),
        ("Tags", &form.draft.tags, "comma-separated, e.g. prod, web"),
        (
            "Landing Dir",
            &form.draft.landing_dir,
            "optional # dir:, e.g. /srv/app or ~/work",
        ),
    ];

    let spaced = inner.height >= 18;
    let mut lines: Vec<Line> = Vec::new();
    for (idx, (label, val, placeholder)) in fields.iter().enumerate() {
        let active = idx == form.field_idx;
        let label_style = if active {
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::text_muted())
        };

        let value_span = if val.is_empty() && !active {
            Span::styled(*placeholder, Style::default().fg(theme::border_inactive()))
        } else if active {
            Span::styled(
                format!("{val}▌"),
                Style::default()
                    .fg(theme::text_primary())
                    .bg(theme::bg_highlight()),
            )
        } else {
            Span::styled((*val).clone(), Style::default().fg(theme::text_primary()))
        };

        let marker = if active { "▸ " } else { "  " };
        let mut row_spans = vec![
            Span::styled(marker, label_style),
            Span::styled(format!("{label:<14}"), label_style),
            value_span,
        ];
        if idx == 4 && active && !form.key_choices.is_empty() {
            row_spans.push(Span::styled(
                format!("   ◀ ▶ pick ({} in ~/.ssh/)", form.key_choices.len()),
                Style::default().fg(theme::accent_teal()),
            ));
        }
        lines.push(Line::from(row_spans));
        if spaced {
            lines.push(Line::raw(""));
        }
    }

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
            Span::styled(" navigate  ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" save (auto-backup)  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn render_tunnel_form(frame: &mut Frame, form: &TunnelFormState) {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 64 };
    let height = full.height.saturating_sub(2).clamp(10, 15);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(" New SSH Tunnel ")
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let host_label = form.selected_host().unwrap_or("<none>");
    let placeholder = match form.kind {
        crate::config::ForwardKind::Local => "8080:127.0.0.1:80  (or 8080 127.0.0.1:80)",
        crate::config::ForwardKind::Remote => "9000:127.0.0.1:3000",
        crate::config::ForwardKind::Dynamic => "1080  (or 127.0.0.1:1080)",
    };

    let row = |idx: usize, label: &str, value: Span<'static>| {
        let active = form.field_idx == idx;
        let ls = if active {
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(theme::text_muted())
        };
        Line::from(vec![
            Span::styled(if active { "▸ " } else { "  " }, ls),
            Span::styled(format!("{label:<14}"), ls),
            value,
        ])
    };

    let spec_span = if form.spec.is_empty() && form.field_idx != 2 {
        Span::styled(
            placeholder.to_string(),
            Style::default().fg(theme::border_inactive()),
        )
    } else if form.field_idx == 2 {
        Span::styled(
            format!("{}▌", form.spec),
            Style::default()
                .fg(theme::text_primary())
                .bg(theme::bg_highlight()),
        )
    } else {
        Span::styled(
            form.spec.clone(),
            Style::default().fg(theme::text_primary()),
        )
    };

    let mut lines = vec![
        row(
            0,
            "Host",
            Span::styled(
                format!("◀ {host_label} ▶"),
                Style::default().fg(theme::accent_teal()),
            ),
        ),
        Line::raw(""),
        row(
            1,
            "Type",
            Span::styled(
                format!("◀ {} ▶", form.kind.label()),
                Style::default().fg(theme::accent_mauve()),
            ),
        ),
        Line::raw(""),
        row(2, "Spec", spec_span),
        Line::raw(""),
        row(
            3,
            "Persist",
            Span::styled(
                if form.persist_to_config {
                    "[x] Save to ~/.ssh/config"
                } else {
                    "[ ] Session only (ad-hoc)"
                }
                .to_string(),
                Style::default().fg(theme::accent_green()),
            ),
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
            Span::styled(" cycle  ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" start  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn render_copy_key_modal(frame: &mut Frame, state: &CopyKeyModalState) {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 70 };
    let max_h = full.height.saturating_sub(2).max(10);
    let height = (state.keys.len() as u16 + 10).clamp(10, 22).min(max_h);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(
            " Copy SSH Key (ssh-copy-id) → {} ",
            state.host_alias
        ))
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    lines.push(Line::from(Span::styled(
        " Select a public key from ~/.ssh/ to authorize on the remote host:",
        theme::muted_style(),
    )));
    lines.push(Line::raw(""));

    if state.keys.is_empty() {
        lines.push(Line::from(Span::styled(
            "   No *.pub keys found in ~/.ssh/",
            Style::default().fg(theme::accent_yellow()),
        )));
        lines.push(Line::from(vec![
            Span::styled("   Press ", theme::muted_style()),
            Span::styled("g", theme::key_badge_style()),
            Span::styled(" to generate a new ed25519 keypair.", theme::muted_style()),
        ]));
    } else {
        let inner_w = inner.width as usize;
        let name_col = 24usize.min(inner_w / 2).max(10);
        for (idx, key) in state.keys.iter().enumerate() {
            let active = idx == state.selected;
            let row_bg = if active {
                theme::bg_highlight()
            } else {
                theme::bg_surface()
            };
            let row_style = if active {
                theme::selected_row_style(true)
            } else {
                Style::default().bg(row_bg).fg(theme::text_primary())
            };

            let marker = if active { " ▸ " } else { "   " };
            let badge = if key.is_host_identity { " ★" } else { "" };
            let name_t = truncate_end(&key.name, name_col);
            let name_pad = " ".repeat(name_col.saturating_sub(width(&name_t)));
            let type_str = format!(" [{}]", key.key_type);
            let used = 3 + name_col + width(&type_str) + width(badge);
            let comment_room = inner_w.saturating_sub(used + 2);
            let comment = if key.comment.is_empty() || comment_room < 4 {
                String::new()
            } else {
                format!(
                    "  ({})",
                    truncate_end(&key.comment, comment_room.saturating_sub(2))
                )
            };

            lines.push(
                Line::from(vec![
                    Span::styled(marker, row_style),
                    Span::styled(format!("{name_t}{name_pad}"), row_style),
                    Span::styled(
                        type_str,
                        Style::default().fg(theme::accent_mauve()).bg(row_bg),
                    ),
                    Span::styled(comment, Style::default().fg(theme::text_muted()).bg(row_bg)),
                    Span::styled(
                        badge,
                        Style::default().fg(theme::accent_yellow()).bg(row_bg),
                    ),
                ])
                .style(row_style),
            );
        }
    }

    lines.push(Line::raw(""));
    let checkbox = if state.host_read_only {
        Span::styled(
            " [–] Host not in main ~/.ssh/config (IdentityFile won't be modified)",
            theme::muted_style(),
        )
    } else if state.update_identity_file {
        Span::styled(
            " [x] Set IdentityFile in ~/.ssh/config after copy (Space to toggle)",
            Style::default().fg(theme::accent_green()),
        )
    } else {
        Span::styled(
            " [ ] Set IdentityFile in ~/.ssh/config after copy (Space to toggle)",
            theme::muted_style(),
        )
    };
    lines.push(Line::from(checkbox));

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(" Enter", theme::key_badge_style()),
        Span::styled(" ssh-copy-id  ", theme::muted_style()),
        Span::styled("g", theme::key_badge_style()),
        Span::styled(" new ed25519 key  ", theme::muted_style()),
        Span::styled("Space", theme::key_badge_style()),
        Span::styled(" IdentityFile  ", theme::muted_style()),
        Span::styled("Esc/q", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn render_snippet_form(frame: &mut Frame, form: &SnippetFormState) {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 74 };
    let height = full.height.saturating_sub(2).clamp(12, 19);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let title = if form.edit_index.is_some() {
        " Edit Snippet / File Action "
    } else {
        " New Snippet / File Action "
    };
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let spaced = inner.height >= 15;
    let mut lines: Vec<Line> = Vec::new();
    let draw_text = |lines: &mut Vec<Line>, idx: usize, label: &str, val: &str, ph: &str| {
        let active = idx == form.field_idx;
        let ls = if active {
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD)
        } else {
            theme::muted_style()
        };
        let value_span = if val.is_empty() && !active {
            Span::styled(
                ph.to_string(),
                Style::default().fg(theme::border_inactive()),
            )
        } else if active {
            Span::styled(
                format!("{val}▌"),
                Style::default()
                    .fg(theme::text_primary())
                    .bg(theme::bg_highlight()),
            )
        } else {
            Span::styled(val.to_string(), Style::default().fg(theme::text_primary()))
        };
        lines.push(Line::from(vec![
            Span::styled(if active { "▸ " } else { "  " }, ls),
            Span::styled(format!("{label:<14}"), ls),
            value_span,
        ]));
        if spaced {
            lines.push(Line::raw(""));
        }
    };

    draw_text(
        &mut lines,
        0,
        "Name*",
        &form.name,
        "e.g. Compress (.tar.gz)",
    );
    draw_text(
        &mut lines,
        1,
        "Command*",
        &form.command,
        "e.g. tar -czf {stem}.tar.gz {files}",
    );

    // Field 2: Kind selector
    let kind_active = form.field_idx == 2;
    let kind_ls = if kind_active {
        Style::default()
            .fg(theme::accent_yellow())
            .add_modifier(Modifier::BOLD)
    } else {
        theme::muted_style()
    };
    lines.push(Line::from(vec![
        Span::styled(if kind_active { "▸ " } else { "  " }, kind_ls),
        Span::styled(format!("{:<14}", "Kind"), kind_ls),
        Span::styled(
            format!("◀ {} ▶", form.kind.label()),
            Style::default()
                .fg(theme::accent_mauve())
                .bg(if kind_active {
                    theme::bg_highlight()
                } else {
                    theme::bg_surface()
                })
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled("  (←/→: Host / File / Any)", theme::muted_style()),
    ]));
    lines.push(Line::raw(""));

    draw_text(
        &mut lines,
        3,
        "Extensions",
        &form.ext_filter,
        "optional for File actions, e.g. tar.gz,tgz,zip",
    );

    // Field 4: Confirm checkbox
    let conf_active = form.field_idx == 4;
    let conf_ls = if conf_active {
        Style::default()
            .fg(theme::accent_yellow())
            .add_modifier(Modifier::BOLD)
    } else {
        theme::muted_style()
    };
    lines.push(Line::from(vec![
        Span::styled(if conf_active { "▸ " } else { "  " }, conf_ls),
        Span::styled(format!("{:<14}", "Confirm"), conf_ls),
        Span::styled(
            if form.confirm {
                "[x] Ask before running"
            } else {
                "[ ] Run immediately"
            },
            Style::default()
                .fg(if form.confirm {
                    theme::accent_yellow()
                } else {
                    theme::text_primary()
                })
                .bg(if conf_active {
                    theme::bg_highlight()
                } else {
                    theme::bg_surface()
                }),
        ),
        Span::styled("  (Space)", theme::muted_style()),
    ]));
    lines.push(Line::raw(""));

    draw_text(
        &mut lines,
        5,
        "Description",
        &form.description,
        "optional short note",
    );

    lines.push(Line::from(Span::styled(
        "  File placeholders: {path} {name} {stem} {dir} {other_dir} {files}",
        Style::default().fg(theme::accent_teal()),
    )));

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
            Span::styled("←/→/Space", theme::key_badge_style()),
            Span::styled(" toggle  ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" save  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn render_remote_tmux_modal(frame: &mut Frame, state: &RemoteTmuxModalState) {
    let full = frame.area();
    let pct_x = if full.width < 80 { 94 } else { 72 };
    let max_h = full.height.saturating_sub(2).max(10);
    let height = (state.sessions.len() as u16 + 9).clamp(10, 22).min(max_h);
    let area = centered_rect(pct_x, height, full);
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" Remote Sessions — {} ", state.host_alias))
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines: Vec<Line> = Vec::new();
    if state.loading {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            format!("  ⟳ Querying tmux sessions on '{}'...", state.host_alias),
            Style::default().fg(theme::accent_yellow()),
        )));
    } else if let Some(err) = &state.error {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            format!("  ✗ {err}"),
            Style::default().fg(theme::accent_red()),
        )));
    } else if state.sessions.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            "  No active tmux sessions on this host.",
            theme::muted_style(),
        )));
        lines.push(Line::from(vec![
            Span::styled("  Press ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" or ", theme::muted_style()),
            Span::styled("a", theme::key_badge_style()),
            Span::styled(" to start 'main', or ", theme::muted_style()),
            Span::styled("n", theme::key_badge_style()),
            Span::styled(" for a named session.", theme::muted_style()),
        ]));
    } else {
        lines.push(Line::from(Span::styled(
            format!(
                "  {:<22} {:<10} {:<12} {}",
                "Session", "Windows", "State", "Last Activity"
            ),
            Style::default()
                .fg(theme::accent_blue())
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::raw(""));

        let inner_w = inner.width as usize;
        let sess_col = 22usize.min(inner_w / 3).max(8);
        for (idx, sess) in state.sessions.iter().enumerate() {
            let active = idx == state.selected;
            let bg = if active {
                theme::bg_highlight()
            } else {
                theme::bg_surface()
            };
            let row_style = if active {
                theme::selected_row_style(true)
            } else {
                Style::default().bg(bg).fg(theme::text_primary())
            };
            let (state_lbl, state_col) = if sess.attached {
                ("● attached", theme::accent_green())
            } else {
                ("○ detached", theme::text_muted())
            };
            let sess_t = truncate_end(&sess.name, sess_col);
            let sess_pad = " ".repeat(sess_col.saturating_sub(width(&sess_t)));

            lines.push(
                Line::from(vec![
                    Span::styled(if active { "▸ " } else { "  " }, row_style),
                    Span::styled(format!("{sess_t}{sess_pad}"), row_style),
                    Span::styled(
                        format!(" {:<10}", format!("{} win", sess.windows)),
                        Style::default().bg(bg).fg(theme::accent_teal()),
                    ),
                    Span::styled(
                        format!(" {:<12}", state_lbl),
                        Style::default().bg(bg).fg(state_col),
                    ),
                    Span::styled(
                        format!(" {}", sess.activity_label()),
                        Style::default().bg(bg).fg(theme::text_muted()),
                    ),
                ])
                .style(row_style),
            );
        }
    }

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(" Enter", theme::key_badge_style()),
        Span::styled(" attach  ", theme::muted_style()),
        Span::styled("a", theme::key_badge_style()),
        Span::styled(" main  ", theme::muted_style()),
        Span::styled("n", theme::key_badge_style()),
        Span::styled(" new  ", theme::muted_style()),
        Span::styled("r/F2", theme::key_badge_style()),
        Span::styled(" rename  ", theme::muted_style()),
        Span::styled("d", theme::key_badge_style()),
        Span::styled(" kill  ", theme::muted_style()),
        Span::styled("F5", theme::key_badge_style()),
        Span::styled(" refresh  ", theme::muted_style()),
        Span::styled("Esc/q", theme::key_badge_style()),
        Span::styled(" close", theme::muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines), inner);
}
