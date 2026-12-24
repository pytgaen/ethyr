use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::actions::{ActionId, KeyBindingMap};
use crate::app::{
    App, CopyKeyModalState, FilePreviewState, HostFormState, HostKeyDiagModalState,
    InteractiveAuthModalState, Modal, OverwriteGuardState, RemoteTmuxModalState, SnippetFormState,
    TunnelFormState,
};
use crate::sftp::format_size;
use crate::sftp::sync::{RsyncJob, SyncDirection, build_rsync_args};
use crate::ssh::options::HostKeyPolicy;
use crate::ui::{bookmarks, history, palette, settings, theme};

pub fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(height.min(area.height)),
            Constraint::Fill(1),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

pub fn render_modal(frame: &mut Frame, app: &App, modal: &Modal, host_key_policy: HostKeyPolicy) {
    match modal {
        Modal::None => {}
        Modal::Help(scroll) => render_help_modal(frame, *scroll, &app.settings.keybindings),
        Modal::Palette(state) => palette::render_palette(frame, app, state),
        Modal::Settings(state) => settings::render_settings_modal(frame, app, state),
        Modal::Bookmarks(state) => bookmarks::render_bookmarks_modal(frame, app, state),
        Modal::BookmarkForm(form) => bookmarks::render_bookmark_form(frame, form),
        Modal::History(state) => history::render_history_modal(frame, app, state),
        Modal::InteractiveAuthRetry(state) => render_interactive_auth_modal(frame, state),
        Modal::HostKeyDiag(state) => render_host_key_diag_modal(frame, state),
        Modal::HostForm(form) => render_host_form(frame, form),
        Modal::TunnelForm(form) => render_tunnel_form(frame, form),
        Modal::CopyKey(state) => render_copy_key_modal(frame, state),
        Modal::FilePreview(preview) => render_file_preview_modal(frame, preview),
        Modal::SnippetForm(form) => render_snippet_form(frame, form),
        Modal::SyncConfirm(job) => render_sync_confirm_modal(frame, job, host_key_policy),
        Modal::OverwriteGuard(state) => render_overwrite_guard_modal(frame, state),
        Modal::MiniEditor(_) => {}
        Modal::RemoteTmux(state) => render_remote_tmux_modal(frame, state),
        Modal::Confirm { title, message, .. } => render_confirm_modal(frame, title, message),
        Modal::Input {
            title,
            prompt,
            value,
            ..
        } => render_input_modal(frame, title, prompt, value),
    }
}

fn render_host_form(frame: &mut Frame, form: &HostFormState) {
    let area = centered_rect(68, 23, frame.area());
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
        lines.push(Line::raw(""));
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

fn render_tunnel_form(frame: &mut Frame, form: &TunnelFormState) {
    let area = centered_rect(64, 15, frame.area());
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

fn render_copy_key_modal(frame: &mut Frame, state: &CopyKeyModalState) {
    let height = (state.keys.len() as u16 + 10).clamp(12, 22);
    let area = centered_rect(70, height, frame.area());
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
        for (idx, key) in state.keys.iter().enumerate() {
            let active = idx == state.selected;
            let row_bg = if active {
                theme::bg_highlight()
            } else {
                theme::bg_surface()
            };
            let row_style = if active {
                Style::default()
                    .bg(row_bg)
                    .fg(theme::text_primary())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().bg(row_bg).fg(theme::text_primary())
            };

            let marker = if active { " ▸ " } else { "   " };
            let badge = if key.is_host_identity { " ★" } else { "" };
            let comment = if key.comment.is_empty() {
                String::new()
            } else {
                format!("  ({})", key.comment)
            };

            lines.push(Line::from(vec![
                Span::styled(marker, row_style),
                Span::styled(format!("{:<24}", key.name), row_style),
                Span::styled(
                    format!(" [{}]", key.key_type),
                    Style::default().fg(theme::accent_mauve()).bg(row_bg),
                ),
                Span::styled(comment, Style::default().fg(theme::text_muted()).bg(row_bg)),
                Span::styled(
                    badge,
                    Style::default().fg(theme::accent_yellow()).bg(row_bg),
                ),
            ]));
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
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_file_preview_modal(frame: &mut Frame, preview: &FilePreviewState) {
    let full = frame.area();
    let height = full.height.saturating_sub(4).max(10);
    let area = centered_rect(86, height, full);
    frame.render_widget(Clear, area);

    let scope = if preview.is_remote { "Remote" } else { "Local" };
    let trunc_badge = if preview.truncated {
        " [first 64 KB]"
    } else {
        ""
    };
    let kind_badge = if preview.is_binary { " [binary]" } else { "" };
    let title = format!(
        " Preview ({scope}): {} — {}{kind_badge}{trunc_badge} ",
        preview.name,
        format_size(preview.size)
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
    let total_lines = preview.lines.len();
    let start = preview.scroll.min(total_lines.saturating_sub(1));
    let end = (start + visible_rows).min(total_lines);

    let rendered: Vec<Line> = preview.lines[start..end]
        .iter()
        .enumerate()
        .map(|(offset, text)| {
            if preview.is_binary {
                Line::from(Span::styled(
                    format!(" {text}"),
                    Style::default().fg(theme::text_primary()),
                ))
            } else {
                let lineno = start + offset + 1;
                Line::from(vec![
                    Span::styled(
                        format!(" {lineno:>4} │ "),
                        Style::default().fg(theme::border_inactive()),
                    ),
                    Span::styled(text.as_str(), Style::default().fg(theme::text_primary())),
                ])
            }
        })
        .collect();

    frame.render_widget(Paragraph::new(rendered), chunks[0]);

    let footer = Line::from(vec![
        Span::styled(
            format!(" Line {}/{total_lines}   ", start + 1),
            Style::default().fg(theme::accent_teal()),
        ),
        Span::styled("j/k", theme::key_badge_style()),
        Span::styled(" scroll  ", theme::muted_style()),
        Span::styled("PgUp/PgDn", theme::key_badge_style()),
        Span::styled(" page  ", theme::muted_style()),
        Span::styled("g/G", theme::key_badge_style()),
        Span::styled(" top/end  ", theme::muted_style()),
        Span::styled("e", theme::key_badge_style()),
        Span::styled(" mini-edit  ", theme::muted_style()),
        Span::styled("E", theme::key_badge_style()),
        Span::styled(" $EDITOR  ", theme::muted_style()),
        Span::styled("Esc/q", theme::key_badge_style()),
        Span::styled(" close", theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(footer), chunks[1]);
}

fn render_snippet_form(frame: &mut Frame, form: &SnippetFormState) {
    let area = centered_rect(68, 13, frame.area());
    frame.render_widget(Clear, area);

    let title = if form.edit_index.is_some() {
        " Edit Snippet "
    } else {
        " New Snippet "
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
        ("Name*", &form.name, "e.g. Nginx Status"),
        (
            "Command*",
            &form.command,
            "e.g. systemctl status nginx --no-pager",
        ),
        ("Description", &form.description, "optional short note"),
    ];

    let mut lines: Vec<Line> = Vec::new();
    for (idx, (label, val, placeholder)) in fields.iter().enumerate() {
        let active = idx == form.field_idx;
        let ls = if active {
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD)
        } else {
            theme::muted_style()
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
        lines.push(Line::from(vec![
            Span::styled(if active { "▸ " } else { "  " }, ls),
            Span::styled(format!("{label:<14}"), ls),
            value_span,
        ]));
        lines.push(Line::raw(""));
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
            Span::styled(" field  ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" save  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ]));
    }

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_sync_confirm_modal(frame: &mut Frame, job: &RsyncJob, host_key_policy: HostKeyPolicy) {
    let area = centered_rect(76, 15, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" Rsync Directory Sync ({}) ", job.host_alias))
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_teal()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let (src, dst) = match job.direction {
        SyncDirection::LocalToRemote => (
            job.local_dir.clone(),
            format!("{}:{}", job.ssh_target, job.remote_dir),
        ),
        SyncDirection::RemoteToLocal => (
            format!("{}:{}", job.ssh_target, job.remote_dir),
            job.local_dir.clone(),
        ),
    };

    let preview_cmd = format!(
        "rsync {}",
        build_rsync_args(None, job, host_key_policy).join(" ")
    );

    let dry_check = if job.dry_run {
        Span::styled(
            " [x] --dry-run (preview changes without modifying files)",
            Style::default().fg(theme::accent_yellow()),
        )
    } else {
        Span::styled(
            " [ ] --dry-run (press 'n' to toggle dry-run preview)",
            theme::muted_style(),
        )
    };
    let del_check = if job.delete_extra {
        Span::styled(
            " [x] --delete (WARNING: removes extra files in destination!)",
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(
            " [ ] --delete (press 'x' to toggle deletion of extra files)",
            theme::muted_style(),
        )
    };

    let lines = vec![
        Line::from(vec![
            Span::styled(" Direction: ", theme::muted_style()),
            Span::styled(
                format!("◀ {} ▶", job.direction.label()),
                Style::default()
                    .fg(theme::accent_mauve())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("  (Tab/d to flip)", theme::muted_style()),
        ]),
        Line::from(vec![
            Span::styled(" Source:    ", theme::muted_style()),
            Span::styled(src, Style::default().fg(theme::accent_teal())),
        ]),
        Line::from(vec![
            Span::styled(" Dest:      ", theme::muted_style()),
            Span::styled(dst, Style::default().fg(theme::accent_green())),
        ]),
        Line::raw(""),
        Line::from(dry_check),
        Line::from(del_check),
        Line::raw(""),
        Line::from(Span::styled(
            format!(" $ {preview_cmd}"),
            theme::muted_style(),
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled(" Enter", theme::key_badge_style()),
            Span::styled(" run rsync  ", theme::muted_style()),
            Span::styled("d/Tab", theme::key_badge_style()),
            Span::styled(" flip  ", theme::muted_style()),
            Span::styled("n", theme::key_badge_style()),
            Span::styled(" dry-run  ", theme::muted_style()),
            Span::styled("x", theme::key_badge_style()),
            Span::styled(" --delete  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ]),
    ];

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_remote_tmux_modal(frame: &mut Frame, state: &RemoteTmuxModalState) {
    let height = (state.sessions.len() as u16 + 9).clamp(11, 22);
    let area = centered_rect(72, height, frame.area());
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

        for (idx, sess) in state.sessions.iter().enumerate() {
            let active = idx == state.selected;
            let bg = if active {
                theme::bg_highlight()
            } else {
                theme::bg_surface()
            };
            let name_style = if active {
                Style::default()
                    .bg(bg)
                    .fg(theme::text_primary())
                    .add_modifier(Modifier::BOLD)
            } else {
                Style::default().bg(bg).fg(theme::text_primary())
            };
            let (state_lbl, state_col) = if sess.attached {
                ("● attached", theme::accent_green())
            } else {
                ("○ detached", theme::text_muted())
            };

            lines.push(Line::from(vec![
                Span::styled(if active { "▸ " } else { "  " }, name_style),
                Span::styled(format!("{:<22}", sess.name), name_style),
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
            ]));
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
        Span::styled("R", theme::key_badge_style()),
        Span::styled(" rename  ", theme::muted_style()),
        Span::styled("d", theme::key_badge_style()),
        Span::styled(" kill  ", theme::muted_style()),
        Span::styled("r", theme::key_badge_style()),
        Span::styled(" refresh  ", theme::muted_style()),
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" close", theme::muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_confirm_modal(frame: &mut Frame, title: &str, message: &str) {
    let area = centered_rect(54, 9, frame.area());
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

    let mut lines: Vec<Line> = message
        .lines()
        .map(|l| Line::from(Span::styled(l, Style::default().fg(theme::text_primary()))))
        .collect();
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("y / Enter", theme::key_badge_style()),
        Span::styled(" confirm    ", theme::muted_style()),
        Span::styled("n / Esc", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }), inner);
}

fn render_input_modal(frame: &mut Frame, title: &str, prompt: &str, value: &str) {
    let area = centered_rect(52, 8, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" {title} "))
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let lines = vec![
        Line::from(Span::styled(prompt, theme::muted_style())),
        Line::raw(""),
        Line::from(Span::styled(
            format!(" {value}▌"),
            Style::default()
                .fg(theme::text_primary())
                .bg(theme::bg_highlight()),
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" confirm   ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" cancel", theme::muted_style()),
        ]),
    ];

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_overwrite_guard_modal(frame: &mut Frame, state: &OverwriteGuardState) {
    let preview_count = state.conflicts.len().min(5);
    let extra_prod = if state.is_prod_host { 2 } else { 0 };
    let height = (10 + preview_count + extra_prod).min(20) as u16;
    let area = centered_rect(68, height, frame.area());
    frame.render_widget(Clear, area);

    let border_color = if state.is_prod_host {
        theme::accent_red()
    } else {
        theme::accent_yellow()
    };
    let title = if state.is_prod_host {
        " ⚠ PROD — Destination Already Exists "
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
    if state.is_prod_host {
        lines.push(Line::from(Span::styled(
            " ⚠ WARNING: Uploading to a host tagged 'prod'!",
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )));
        lines.push(Line::raw(""));
    }

    lines.push(Line::from(vec![
        Span::styled(
            format!(" {} ", state.direction.arrow()),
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

    lines.push(Line::from(vec![
        Span::styled(" o/Enter", theme::key_badge_style()),
        Span::styled(" overwrite (atomic)   ", theme::muted_style()),
        Span::styled("s", theme::key_badge_style()),
        Span::styled(skip_label, theme::muted_style()),
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]));

    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_interactive_auth_modal(frame: &mut Frame, state: &InteractiveAuthModalState) {
    let pct_x = if frame.area().width < 80 { 92 } else { 72 };
    let area = centered_rect(pct_x, 12, frame.area());
    frame.render_widget(Clear, area);

    let block = Block::default()
        .title(format!(" Interactive SFTP Auth — {} ", state.alias))
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_yellow()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let lines = vec![
        Line::from(Span::styled(
            format!(
                " Non-interactive SFTP auth was refused for '{}'.",
                state.target
            ),
            Style::default().fg(theme::text_primary()),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            format!(" Detail: {}", state.error_summary),
            theme::muted_style(),
        )),
        Line::raw(""),
        Line::from(Span::styled(
            " OpenSSH can authenticate interactively (password / passphrase / 2FA) via an isolated ControlMaster socket.",
            Style::default().fg(theme::accent_teal()),
        )),
        Line::raw(""),
        Line::from(vec![
            Span::styled(" Enter/y", theme::key_badge_style()),
            Span::styled(" Authenticate in OpenSSH   ", theme::muted_style()),
            Span::styled("Esc/n", theme::key_badge_style()),
            Span::styled(" Cancel", theme::muted_style()),
        ]),
    ];
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
}

fn render_host_key_diag_modal(frame: &mut Frame, state: &HostKeyDiagModalState) {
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

fn render_help_modal(frame: &mut Frame, scroll: usize, kb: &KeyBindingMap) {
    let height = frame.area().height.saturating_sub(2).clamp(10, 34);
    let area = centered_rect(82, height, frame.area());
    frame.render_widget(Clear, area);

    let entry = |k: String, desc: &'static str| {
        Line::from(vec![
            Span::styled(format!("  {k:<17}"), theme::key_badge_style()),
            Span::styled(desc, Style::default().fg(theme::text_primary())),
        ])
    };
    let section = |title: &'static str| {
        Line::from(Span::styled(
            format!(" {title}"),
            Style::default()
                .fg(theme::accent_mauve())
                .add_modifier(Modifier::BOLD),
        ))
    };

    let k = |id: ActionId| kb.label_for(id);

    let lines = vec![
        section("Global"),
        entry(
            format!(
                "{} / {} / {}",
                k(ActionId::CommandPalette),
                k(ActionId::History),
                k(ActionId::EditEthyrConfig)
            ),
            "Command Palette  |  Connection History  |  Settings",
        ),
        entry(
            format!(
                "{} / {} / {} / {}",
                k(ActionId::TabHosts),
                k(ActionId::TabFiles),
                k(ActionId::TabTunnels),
                k(ActionId::TabSnippets)
            ),
            "Switch tabs: Hosts / Files / Tunnels / Snippets",
        ),
        entry(
            format!(
                "{} / {} / {}",
                k(ActionId::CycleTheme),
                k(ActionId::Help),
                k(ActionId::Quit)
            ),
            "Cycle theme  |  Toggle help  |  Quit ethyr",
        ),
        Line::raw(""),
        section("Hosts [1]"),
        entry(
            format!(
                "{} / {} / {}",
                k(ActionId::HostConnect),
                k(ActionId::HostAttach),
                k(ActionId::HostSftp)
            ),
            "SSH  |  Attach (1 host or marked/tag panes)  |  Files (SFTP)",
        ),
        entry(
            format!(
                "{} / {} / {} / {}",
                k(ActionId::HostSessions),
                k(ActionId::ToggleInspector),
                k(ActionId::HostTmuxWindow),
                k(ActionId::HostTmuxSplit)
            ),
            "Remote sessions | Inspector | Local window / vertical split",
        ),
        entry(
            format!(
                "{} / {} / {} / {} / {}",
                k(ActionId::HostTelemetry),
                k(ActionId::HostUserOverride),
                k(ActionId::HostCopyKey),
                k(ActionId::HostMark),
                k(ActionId::HostOpenSnippets)
            ),
            "Telemetry | User override | Copy Key | Mark | Snippets",
        ),
        entry(
            format!(
                "{} / {} / {} / {}",
                k(ActionId::HostSearch),
                k(ActionId::HostTagFilter),
                k(ActionId::HostGroupToggle),
                k(ActionId::HostSort)
            ),
            "Search (tag:,user:,host:,ts:) | Tag | Group | Sort",
        ),
        entry(
            format!(
                "{} / {} / {} / {}",
                k(ActionId::HostAdd),
                k(ActionId::HostEdit),
                k(ActionId::HostEditRawConfig),
                k(ActionId::HostDelete)
            ),
            "Add / Edit (Import TS) / Raw ssh_config / Delete host",
        ),
        entry(
            format!(
                "{}/{}/{}/{}/{}/{}/{}/{}",
                k(ActionId::HostPing),
                k(ActionId::HostPingAll),
                k(ActionId::HostPin),
                k(ActionId::HostToggleTailscaleAll),
                k(ActionId::HostToggleGit),
                k(ActionId::HostGlobalRoute),
                k(ActionId::HostPerHostRoute),
                k(ActionId::HostKeyPolicy)
            ),
            "Ping|All|Pin|TS-All|HideGit|Route|HostKey",
        ),
        Line::raw(""),
        section("Files [2] (Local / Dual-Pane SFTP)"),
        entry(
            format!(
                "{} / {} / {}",
                k(ActionId::OpenBookmarks),
                k(ActionId::AddBookmark),
                k(ActionId::FilesDisconnect)
            ),
            "Open Bookmarks  |  Add current dir bookmark  |  Disconnect",
        ),
        entry(
            "Tab / h / l".to_string(),
            "Switch Local/Remote panes (when connected)",
        ),
        entry(
            "Enter / Bksp".to_string(),
            "Open directory / Go to parent directory",
        ),
        entry(
            "m / a".to_string(),
            "Mark/unmark item  |  Select/deselect all in pane",
        ),
        entry(
            format!(
                "{} / {} / {}",
                k(ActionId::FilesFilter),
                k(ActionId::FilesGotoPath),
                k(ActionId::FilesSort)
            ),
            "Filter pane  |  Jump to path (cd)  |  Cycle sort",
        ),
        entry(
            format!(
                "{} / {} / {}",
                k(ActionId::FilesToggleDiff),
                k(ActionId::FilesRsyncSync),
                k(ActionId::FilesSplit)
            ),
            "Toggle Diff  |  Rsync sync  |  SSH tmux split",
        ),
        entry(
            format!("{} / Space", k(ActionId::FilesTransfer)),
            "Upload/Download (overwrite guard, atomic, Ctrl+x cancel)",
        ),
        entry(
            format!(
                "{} / {} / {} / {}",
                k(ActionId::FilesPreview),
                k(ActionId::FilesMiniEdit),
                k(ActionId::FilesExternalEdit),
                k(ActionId::FilesChmod)
            ),
            "Preview  |  Mini-editor  |  $EDITOR  |  chmod (octal)",
        ),
        entry(
            format!(
                "{} / {} / {} / {}",
                k(ActionId::FilesNewFile),
                k(ActionId::FilesMkdir),
                k(ActionId::FilesRename),
                k(ActionId::FilesDelete)
            ),
            "New file  |  Mkdir  |  Rename  |  Delete",
        ),
        entry(k(ActionId::FilesToggleHidden), "Toggle dotfiles"),
        Line::raw(""),
        section("Tunnels [3] & Snippets [4]"),
        entry(
            "Tunnels".to_string(),
            "Enter/Space: Toggle  |  a: New  |  d: Del  |  X: Stop all",
        ),
        entry(
            "Snippets".to_string(),
            "Enter: Run multi-host  |  t: Target scope  |  a/e/d: CRUD  |  Tab: Scroll",
        ),
    ];

    let inner_height = area.height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(inner_height);
    let effective_scroll = scroll.min(max_scroll);

    let title = if max_scroll > 0 {
        format!(
            " ethyr — Keybindings ({}/{}) • ↑↓/j/k scroll • Esc close ",
            effective_scroll + 1,
            max_scroll + 1
        )
    } else {
        " ethyr — Keybindings (Esc/? close) ".to_string()
    };

    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    frame.render_widget(
        Paragraph::new(lines).scroll((effective_scroll as u16, 0)),
        inner,
    );
}
