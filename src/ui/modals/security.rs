use super::*;

/// "Type the alias" line shared by every confirmation concerning a protected host.
pub(super) fn typed_alias_lines(expected: &str, typed: &str) -> Vec<Line<'static>> {
    let matches = typed.trim() == expected;
    vec![
        Line::from(vec![
            Span::styled("Type ", theme::muted_style()),
            Span::styled(
                expected.to_string(),
                Style::default()
                    .fg(theme::accent_yellow())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" to confirm:", theme::muted_style()),
        ]),
        Line::from(Span::styled(
            format!(" {typed}▌"),
            Style::default()
                .fg(if matches {
                    theme::accent_green()
                } else {
                    theme::text_primary()
                })
                .bg(theme::bg_highlight()),
        )),
    ]
}

pub(super) fn render_confirm_modal(
    frame: &mut Frame,
    title: &str,
    message: &str,
    guard: &ConfirmGuard,
) -> Vec<Button> {
    let mut lines: Vec<Line> = message
        .lines()
        .map(|l| Line::from(Span::styled(l, Style::default().fg(theme::text_primary()))))
        .collect();
    lines.push(Line::raw(""));
    let (accept_label, accept, refuse_label) = match guard {
        ConfirmGuard::EnterOrY => ("y / Enter", KeyCode::Enter, "n / Esc"),
        ConfirmGuard::YOnly => ("y", KeyCode::Char('y'), "n / Esc"),
        ConfirmGuard::TypeAlias { expected, typed } => {
            lines.extend(typed_alias_lines(expected, typed));
            lines.push(Line::raw(""));
            ("Enter", KeyCode::Enter, "Esc")
        }
    };

    let width = (frame.area().width * 54 / 100).max(64);
    let inner_width = width.min(frame.area().width).saturating_sub(2);
    let rows: usize = lines
        .iter()
        .map(|line| wrapped_rows(&line.to_string(), inner_width as usize))
        .sum();
    let height = (rows as u16 + 3).max(8);
    let area = centered_box(width, height, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" {title} "))
        .title_style(
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_red()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    let bar = Rect {
        y: inner.y + (rows as u16).min(inner.height.saturating_sub(1)),
        height: inner.height.min(1),
        ..inner
    };
    render_key_bar(
        frame,
        bar,
        &[
            (accept_label, "confirm  ", Some(plain_key(accept))),
            (refuse_label, "cancel", Some(plain_key(KeyCode::Esc))),
        ],
    )
}

pub(super) fn render_input_modal(frame: &mut Frame, state: &InputModalState) {
    let is_local_goto = matches!(state.action, InputAction::GoToLocalPath(_));
    let width_pct = if matches!(
        state.action,
        InputAction::GoToLocalPath(_) | InputAction::GoToRemotePath(_)
    ) {
        64
    } else {
        54
    };
    let area = centered_rect(width_pct, 8, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" {} ", state.title))
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let input_line = if state.selected_all && !state.value.is_empty() {
        Line::from(vec![
            Span::styled(" ", Style::default().bg(theme::bg_highlight())),
            Span::styled(
                state.value.as_str(),
                Style::default()
                    .fg(theme::bg_surface())
                    .bg(theme::accent_teal())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(" ", Style::default().bg(theme::bg_highlight())),
        ])
    } else {
        let chars: Vec<char> = state.value.chars().collect();
        let cur = state.cursor.min(chars.len());
        let before: String = chars[..cur].iter().collect();
        let after: String = chars[cur..].iter().collect();
        let bg = Style::default()
            .fg(theme::text_primary())
            .bg(theme::bg_highlight());
        Line::from(vec![
            Span::styled(format!(" {before}"), bg),
            Span::styled(
                "▌",
                Style::default()
                    .fg(theme::accent_teal())
                    .bg(theme::bg_highlight()),
            ),
            Span::styled(format!("{after} "), bg),
        ])
    };

    let mut hints = Vec::new();
    if state.selected_all && !state.value.is_empty() {
        hints.push(Span::styled("Type/Bksp", theme::key_badge_style()));
        hints.push(Span::styled(" clear  ", theme::muted_style()));
        hints.push(Span::styled("→/End", theme::key_badge_style()));
        hints.push(Span::styled(" edit  ", theme::muted_style()));
    } else {
        hints.push(Span::styled("←/→", theme::key_badge_style()));
        hints.push(Span::styled(" move  ", theme::muted_style()));
        hints.push(Span::styled("Ctrl+U", theme::key_badge_style()));
        hints.push(Span::styled(" clear  ", theme::muted_style()));
    }
    if is_local_goto {
        hints.push(Span::styled("Tab", theme::key_badge_style()));
        hints.push(Span::styled(" complete  ", theme::muted_style()));
    }
    hints.push(Span::styled("Enter", theme::key_badge_style()));
    hints.push(Span::styled(" ok  ", theme::muted_style()));
    hints.push(Span::styled("Esc", theme::key_badge_style()));
    hints.push(Span::styled(" cancel", theme::muted_style()));

    let lines = vec![
        Line::from(Span::styled(state.prompt.as_str(), theme::muted_style())),
        Line::raw(""),
        input_line,
        Line::raw(""),
        Line::from(hints),
    ];

    frame.render_widget(Paragraph::new(lines), inner);
}

pub(super) fn render_overwrite_guard_modal(frame: &mut Frame, state: &OverwriteGuardState) {
    let preview_count = state.conflicts.len().min(5);
    let is_protected = state.protected_alias.is_some();
    let extra = if is_protected { 5 } else { 0 };
    let full = frame.area();
    let height = (8 + preview_count + extra)
        .min(20)
        .min(full.height.saturating_sub(2).max(8) as usize) as u16;
    let width = if full.width < 80 {
        full.width.saturating_sub(4).max(32)
    } else {
        (full.width * 68 / 100)
            .max(74)
            .min(full.width.saturating_sub(2))
    };
    let area = centered_box(width, height, full);
    frame.render_widget(Clear, area);

    let border_color = if is_protected {
        theme::accent_red()
    } else {
        theme::accent_yellow()
    };
    let title = if is_protected {
        " ⚠ Protected Host — Destination Already Exists "
    } else {
        " Destination Already Exists "
    };

    let block = Block::default()
        .title(title)
        .title_style(
            Style::default()
                .fg(border_color)
                .add_modifier(Modifier::BOLD),
        )
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = Vec::new();
    if let Some(alias) = &state.protected_alias {
        lines.push(Line::from(Span::styled(
            format!(" ⚠ '{alias}' is a protected host"),
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::raw(""));
    }

    lines.push(Line::from(vec![
        Span::styled(
            format!(" {} ", state.direction.arrow_for(state.op)),
            Style::default()
                .fg(theme::accent_teal())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                "{} of {} item(s) already exist in {}:",
                state.conflicts.len(),
                state.items.len(),
                state.destination_label
            ),
            Style::default().fg(theme::text_primary()),
        ),
    ]));
    for name in state.conflicts.iter().take(5) {
        lines.push(Line::from(Span::styled(
            format!("   • {name}"),
            Style::default().fg(theme::accent_yellow()),
        )));
    }
    if state.conflicts.len() > 5 {
        lines.push(Line::from(Span::styled(
            format!("   … and {} more", state.conflicts.len() - 5),
            theme::muted_style(),
        )));
    }
    lines.push(Line::raw(""));

    let new_count = state.items.len().saturating_sub(state.conflicts.len());
    let skip_label = if new_count > 0 {
        format!(" skip existing ({new_count} new)   ")
    } else {
        " skip all   ".to_string()
    };

    let (overwrite_key, skip_key) = if let Some(alias) = &state.protected_alias {
        lines.extend(typed_alias_lines(alias, &state.typed));
        lines.push(Line::raw(""));
        (" Enter", "Tab")
    } else {
        (" o", "s")
    };
    lines.push(Line::from(vec![
        Span::styled(overwrite_key, theme::key_badge_style()),
        Span::styled(" overwrite   ", theme::muted_style()),
        Span::styled(skip_key, theme::key_badge_style()),
        Span::styled(skip_label, theme::muted_style()),
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

pub(super) fn render_interactive_auth_modal(frame: &mut Frame, state: &InteractiveAuthModalState) {
    let pct_x = if frame.area().width < 80 { 92 } else { 72 };
    let area = centered_rect(pct_x, 12, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(if state.unknown_key {
            format!(" First Connection — {} ", state.alias)
        } else {
            format!(" Interactive SFTP Auth — {} ", state.alias)
        })
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_yellow()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let (problem, detail, remedy, accept) = if state.unknown_key {
        (
            format!(" '{}' is not in known_hosts yet.", state.target),
            " Compare its fingerprint with one you got another way before you accept it."
                .to_string(),
            " OpenSSH shows it and asks, then authenticates if needed.",
            " Verify in OpenSSH   ",
        )
    } else {
        (
            format!(
                " Non-interactive SFTP auth was refused for '{}'.",
                state.target
            ),
            format!(" Detail: {}", state.error_summary),
            " OpenSSH can authenticate interactively (password / passphrase / 2FA) via an isolated ControlMaster socket.",
            " Authenticate in OpenSSH   ",
        )
    };
    let lines = vec![
        Line::from(Span::styled(
            problem,
            Style::default().fg(theme::text_primary()),
        )),
        Line::raw(""),
        Line::from(Span::styled(detail, theme::muted_style())),
        Line::raw(""),
        Line::from(Span::styled(
            remedy,
            Style::default().fg(theme::accent_teal()),
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled(" Enter/y", theme::key_badge_style()),
            Span::styled(accept, theme::muted_style()),
            Span::styled("Esc/n", theme::key_badge_style()),
            Span::styled(" Cancel", theme::muted_style()),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

pub(super) fn render_tailscale_auth_modal(frame: &mut Frame, state: &TailscaleAuthModalState) {
    const SPINNER: &[&str] = &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let spin = SPINNER[state.spinner_tick % SPINNER.len()];

    let pct_x = if frame.area().width < 80 { 94 } else { 76 };
    let height = if state.browser_note.is_some() { 15 } else { 14 };
    let area = centered_rect(pct_x, height, frame.area());
    frame.render_widget(Clear, area);

    let border_color = match state.status {
        TailscaleAuthStatus::Failed(_) => theme::accent_red(),
        TailscaleAuthStatus::WaitingApproval => theme::accent_teal(),
        TailscaleAuthStatus::RequestingUrl => theme::accent_yellow(),
    };

    let block = Block::default()
        .title(format!(" ◈ Tailscale SSH Re-auth — {} ", state.alias))
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut lines = vec![
        Line::from(Span::styled(
            format!(
                " Tailscale SSH requires a fresh browser check for '{}'.",
                state.target
            ),
            Style::default().fg(theme::text_primary()),
        )),
        Line::raw(""),
    ];

    if let Some(url) = &state.url {
        lines.push(Line::from(Span::styled(" Auth URL:", theme::muted_style())));
        lines.push(Line::from(Span::styled(
            format!(" {url}"),
            Style::default()
                .fg(theme::accent_teal())
                .add_modifier(Modifier::BOLD),
        )));
    } else {
        lines.push(Line::from(Span::styled(
            format!(" {spin} Requesting check-mode URL from Tailscale SSH…"),
            Style::default().fg(theme::accent_yellow()),
        )));
    }

    lines.push(Line::raw(""));

    match &state.status {
        TailscaleAuthStatus::RequestingUrl => {
            lines.push(Line::from(Span::styled(
                " Waiting for Tailscale to provide the verification link.",
                theme::muted_style(),
            )));
        }
        TailscaleAuthStatus::WaitingApproval => {
            lines.push(Line::from(Span::styled(
                format!(" {spin} Waiting for browser approval — ethyr will resume automatically."),
                Style::default().fg(theme::accent_green()),
            )));
        }
        TailscaleAuthStatus::Failed(err) => {
            lines.push(Line::from(Span::styled(
                format!(" Error: {err}"),
                Style::default().fg(theme::accent_red()),
            )));
        }
    }

    if let Some(note) = &state.browser_note {
        lines.push(Line::from(Span::styled(
            format!(" {note}"),
            Style::default().fg(theme::accent_yellow()),
        )));
    }

    lines.push(Line::raw(""));

    let mut footer = Vec::new();
    if state.url.is_some() {
        footer.extend([
            Span::styled(" Enter/o", theme::key_badge_style()),
            Span::styled(" Open in browser   ", theme::muted_style()),
            Span::styled("c", theme::key_badge_style()),
            Span::styled(" Copy URL   ", theme::muted_style()),
        ]);
    }
    if matches!(state.status, TailscaleAuthStatus::Failed(_)) {
        footer.extend([
            Span::styled(" r", theme::key_badge_style()),
            Span::styled(" Retry   ", theme::muted_style()),
        ]);
    }
    footer.extend([
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" Cancel", theme::muted_style()),
    ]);
    lines.push(Line::from(footer));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

pub(super) fn render_host_key_diag_modal(frame: &mut Frame, state: &HostKeyDiagModalState) {
    let pct_x = if frame.area().width < 80 { 94 } else { 78 };
    let area = centered_rect(pct_x, 19, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" ⚠ HOST KEY CHANGED — {} ", state.diagnostic.alias))
        .title_style(
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_red()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let diag = &state.diagnostic;
    let kh_label = match (&diag.known_hosts_path, diag.line_number) {
        (Some(p), Some(line)) => format!("{}:{line}", p.display()),
        (Some(p), None) => format!("{} (line unknown)", p.display()),
        (None, _) => "(not identified — manual inspection required)".to_string(),
    };
    let fp_label = diag
        .presented_fingerprint
        .as_deref()
        .unwrap_or("(not reported by OpenSSH)");
    let kt_label = diag.key_type.as_deref().unwrap_or("unknown");

    let mut lines = vec![
        Line::from(Span::styled(
            " Connection aborted: the server's SSH host key differs from known_hosts!",
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled(" Target:       ", theme::muted_style()),
            Span::styled(
                format!("{} (port {})", diag.target, diag.port),
                Style::default().fg(theme::text_primary()),
            ),
        ]),
        Line::from(vec![
            Span::styled(" known_hosts:  ", theme::muted_style()),
            Span::styled(kh_label, Style::default().fg(theme::accent_yellow())),
        ]),
        Line::from(vec![
            Span::styled(" Fingerprint:  ", theme::muted_style()),
            Span::styled(
                format!("{kt_label}  {fp_label}"),
                Style::default().fg(theme::accent_teal()),
            ),
        ]),
        Line::raw(""),
        Line::from(Span::styled(
            format!(" {}", diag.verification_hint()),
            theme::muted_style(),
        )),
        Line::raw(""),
    ];

    if diag.can_safely_remove() {
        let check_box = if state.verified_out_of_band {
            "[x]"
        } else {
            "[ ]"
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!(" {check_box} "),
                Style::default()
                    .fg(if state.verified_out_of_band {
                        theme::accent_green()
                    } else {
                        theme::accent_yellow()
                    })
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                "I verified the new fingerprint via an independent channel (Space to toggle)",
                Style::default().fg(theme::text_primary()),
            ),
        ]));
        lines.push(Line::raw(""));
        if state.verified_out_of_band {
            lines.push(Line::from(vec![
                Span::styled(" Esc", theme::key_badge_style()),
                Span::styled(" Cancel (default)   ", theme::muted_style()),
                Span::styled("r/Enter", theme::key_badge_style()),
                Span::styled(
                    " Backup known_hosts & remove offending entry",
                    Style::default().fg(theme::accent_red()),
                ),
            ]));
        } else {
            lines.push(Line::from(vec![
                Span::styled(" Esc", theme::key_badge_style()),
                Span::styled(" Cancel (default)   ", theme::muted_style()),
                Span::styled("Space", theme::key_badge_style()),
                Span::styled(
                    " confirm out-of-band verification first",
                    theme::muted_style(),
                ),
            ]));
        }
    } else {
        lines.push(Line::from(Span::styled(
            " Offending entry is ambiguous — ethyr will NOT modify known_hosts automatically.",
            Style::default().fg(theme::accent_yellow()),
        )));
        lines.push(Line::raw(""));
        lines.push(Line::from(vec![
            Span::styled(" Esc/Enter", theme::key_badge_style()),
            Span::styled(" Close & cancel", theme::muted_style()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}
