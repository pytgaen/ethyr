use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph, Wrap};

use crate::app::{
    ActionOutputState, App, Button, ConfirmGuard, CopyKeyModalState, CopyOptionsState,
    FileActionPickerState, FilePreviewState, FindModalState, HostFormState, HostKeyDiagModalState,
    InputAction, InputModalState, InteractiveAuthModalState, Modal, OverwriteGuardState,
    RemoteTmuxModalState, SnippetFormState, StagingModalState, TunnelFormState,
};
use crate::sftp::diff::{DiffRow, FileDiffState, SideKind};
use crate::sftp::format_size;
use crate::sftp::sync::{RsyncJob, SyncDirection};
use crate::ssh::snippets::{SnippetExecStatus, SnippetKind, expand_file_command};
use crate::ui::editor_view::highlight_line_spans;
use crate::ui::text::{truncate_middle, width, wrapped_rows};
use crate::ui::{bookmarks, help, history, palette, settings, sync, theme};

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

/// Fixed-size box in the middle of `area`, shrunk to fit.
fn centered_box(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

pub fn plain_key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Draw the keys of a dialog. Clicking on one is the same as pressing it.
pub fn render_key_bar(
    frame: &mut Frame,
    area: Rect,
    keys: &[(&str, &str, Option<KeyEvent>)],
) -> Vec<Button> {
    let mut spans = Vec::new();
    let mut buttons = Vec::new();
    let mut x = area.x;
    for (label, what, key) in keys {
        let (label, what) = (format!(" {label}"), format!(" {what} "));
        let button = Rect {
            x,
            width: (width(&label) + width(&what)) as u16,
            ..area
        };
        x += button.width;
        buttons.extend(key.map(|key| (button.intersection(area), key)));
        spans.push(Span::styled(label, theme::key_badge_style()));
        spans.push(Span::styled(what, theme::muted_style()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    buttons
}

/// Returns what can be clicked.
pub fn render_modal(frame: &mut Frame, app: &App, modal: &Modal) -> Vec<Button> {
    match modal {
        Modal::None => {}
        Modal::Help(scroll) => help::render_help_modal(frame, *scroll, app),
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
        Modal::FileDiff(diff) => render_file_diff_modal(frame, diff),
        Modal::Find(state) => render_find_modal(frame, state),
        Modal::Staging(state) => render_staging_modal(frame, state, app),
        Modal::GitTower(_) => {}
        Modal::FileActionPicker(state) => render_file_action_picker_modal(frame, state, app),
        Modal::ActionOutput(state) => render_action_output_modal(frame, state),
        Modal::SnippetForm(form) => render_snippet_form(frame, form),
        Modal::SyncConfirm(job) => {
            return render_sync_confirm_modal(frame, job, app.is_protected_alias(&job.host_alias));
        }
        Modal::SyncRun => return sync::render_sync_run(frame, app),
        Modal::CopyOptions(state) => return render_copy_options_modal(frame, state),
        Modal::OverwriteGuard(state) => render_overwrite_guard_modal(frame, state),
        Modal::MiniEditor(_) => {}
        Modal::RemoteTmux(state) => render_remote_tmux_modal(frame, state),
        Modal::Confirm {
            title,
            message,
            guard,
            ..
        } => return render_confirm_modal(frame, title, message, guard),
        Modal::Input(state) => render_input_modal(frame, state),
    }
    Vec::new()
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
                    "   Enter apply  Esc clear"
                } else {
                    "   n/N next/prev  Esc clear"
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
        Span::styled("e", theme::key_badge_style()),
        Span::styled(" edit  ", theme::muted_style()),
        Span::styled("E", theme::key_badge_style()),
        Span::styled(" $ED  ", theme::muted_style()),
        Span::styled("Esc/q", theme::key_badge_style()),
        Span::styled(" close", theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(footer), footer_chunk);
}

fn render_file_diff_modal(frame: &mut Frame, diff: &FileDiffState) {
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
                        let clipped: String = txt.chars().take(text_w).collect();
                        let pad = text_w.saturating_sub(clipped.chars().count());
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

fn render_find_modal(frame: &mut Frame, state: &FindModalState) {
    let area = centered_rect(68, 15, frame.area());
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

fn render_staging_modal(frame: &mut Frame, state: &StagingModalState, app: &App) {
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
        format!(
            "Remote: {}",
            app.sftp.remote_alias.as_deref().unwrap_or("disconnected")
        )
    } else {
        "Local".to_string()
    };
    let total_bytes: u64 = items.iter().filter(|e| !e.is_dir).map(|e| e.size).sum();
    let title = format!(
        " Staging Area — {} item(s) ({scope_label}, {}) ",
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

    if items.is_empty() {
        let empty = vec![
            Line::raw(""),
            Line::from(Span::styled(
                format!("  No {scope_label} items staged yet."),
                theme::muted_style(),
            )),
            Line::from(vec![
                Span::styled("  Press ", theme::muted_style()),
                Span::styled("t", theme::key_badge_style()),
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
}

fn render_file_action_picker_modal(frame: &mut Frame, state: &FileActionPickerState, app: &App) {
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
                Span::styled("Ctrl+r", theme::key_badge_style()),
                Span::styled(
                    " (or prefix with '!' + Enter) to run your typed command directly.",
                    theme::muted_style(),
                ),
            ]));
        } else {
            empty_lines.push(Line::from(vec![
                Span::styled("  Press ", theme::muted_style()),
                Span::styled("Ctrl+n", theme::key_badge_style()),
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
                Some(Line::from(vec![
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
                ]))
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
        Span::styled("Ctrl+r", theme::key_badge_style()),
        Span::styled(" run ad-hoc  ", theme::muted_style()),
        Span::styled("Tab", theme::key_badge_style()),
        Span::styled(" ext filter  ", theme::muted_style()),
        Span::styled("Ctrl+n", theme::key_badge_style()),
        Span::styled(" new action  ", theme::muted_style()),
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" cancel", theme::muted_style()),
    ]);
    frame.render_widget(Paragraph::new(footer), chunks[3]);
}

fn render_action_output_modal(frame: &mut Frame, state: &ActionOutputState) {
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

fn render_snippet_form(frame: &mut Frame, form: &SnippetFormState) {
    let area = centered_rect(74, 19, frame.area());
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
        lines.push(Line::raw(""));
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

fn render_copy_options_modal(frame: &mut Frame, state: &CopyOptionsState) -> Vec<Button> {
    let area = centered_rect(72, 12, frame.area());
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

fn render_sync_confirm_modal(
    frame: &mut Frame,
    job: &RsyncJob,
    host_is_protected: bool,
) -> Vec<Button> {
    let area = centered_rect(76, 20, frame.area());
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

/// "Type the alias" line shared by every confirmation concerning a protected host.
fn typed_alias_lines(expected: &str, typed: &str) -> Vec<Line<'static>> {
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

fn render_confirm_modal(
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

fn render_input_modal(frame: &mut Frame, state: &InputModalState) {
    let is_local_goto = matches!(state.action, InputAction::GoToLocalPath(_));
    let width_pct = if matches!(
        state.action,
        InputAction::GoToLocalPath(_) | InputAction::GoToRemotePath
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

fn render_overwrite_guard_modal(frame: &mut Frame, state: &OverwriteGuardState) {
    let preview_count = state.conflicts.len().min(5);
    let is_protected = state.protected_alias.is_some();
    let extra = if is_protected { 5 } else { 0 };
    let height = (8 + preview_count + extra).min(20) as u16;
    let width = (frame.area().width * 68 / 100).max(74);
    let area = centered_box(width, height, frame.area());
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
