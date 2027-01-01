use std::collections::{HashMap, HashSet};

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Cell, Gauge, Paragraph, Row, Table, TableState, Wrap};

use crate::actions::ActionId;
use crate::app::{App, ConnectFailure, SftpPane};
use crate::git::{GitFileBadge, GitRadar};
use crate::sftp::sync::{DiffStatus, PaneDiffSummary};
use crate::sftp::sync_run::SyncState;
use crate::sftp::{
    FileEntry, FileTotal, TransferOp, TransferProgress, TransferSize, entry_disk_usage, format_size,
};
use crate::ui::text::{column_widths, from_home, truncate_middle, width};
use crate::ui::{one_line_bar, theme};

pub fn render_sftp(frame: &mut Frame, area: Rect, app: &mut App) {
    let has_progress = app.sftp.transfer.is_some()
        || long_sync_copy(app).is_some()
        || app.sftp.busy_label.is_some();
    let constraints = [
        Constraint::Length(1),
        Constraint::Min(6),
        Constraint::Length(if has_progress { 3 } else { 1 }),
    ];

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let dual_pane = app.sftp.is_dual_pane();
    let local_dual = app.sftp.is_local_dual_pane();
    if !dual_pane {
        app.sftp.active_pane = SftpPane::Local;
    }

    let diff_summary = if app.sftp.diff_mode && (app.sftp.remote_client.is_some() || local_dual) {
        Some(app.sftp.pane_diff_cached().clone())
    } else {
        None
    };

    render_sftp_toolbar(frame, chunks[0], app, diff_summary.as_ref(), dual_pane);

    let local_entries = app.sftp.visible_local_entries();
    let local_sel_badge = if app.sftp.local_marked.is_empty() {
        String::new()
    } else {
        format!(" [{} marked]", app.sftp.local_marked.len())
    };

    let local_staged_paths: HashSet<String> = if app.sftp.has_left_remote() {
        let left_alias = app.sftp.pane_remote_alias(SftpPane::Local);
        if app
            .sftp
            .remote_staged_origin
            .as_ref()
            .is_some_and(|(a, _)| Some(a.as_str()) == left_alias)
        {
            app.sftp
                .remote_staged
                .iter()
                .map(|e| e.path.clone())
                .collect()
        } else {
            HashSet::new()
        }
    } else {
        app.sftp
            .local_staged
            .iter()
            .map(|e| e.path.clone())
            .collect()
    };
    let remote_staged_paths: HashSet<String> = if local_dual {
        local_staged_paths.clone()
    } else if app.sftp.remote_staged_origin.is_none()
        || app
            .sftp
            .remote_staged_origin
            .as_ref()
            .is_some_and(|(a, _)| Some(a.as_str()) == app.sftp.remote_alias.as_deref())
    {
        app.sftp
            .remote_staged
            .iter()
            .map(|e| e.path.clone())
            .collect()
    } else {
        HashSet::new()
    };

    if dual_pane {
        let remote_entries = app.sftp.visible_remote_entries();
        let remote_sel_badge = if app.sftp.remote_marked.is_empty() {
            String::new()
        } else {
            format!(" [{} marked]", app.sftp.remote_marked.len())
        };
        let narrow = chunks[1].width < 80;
        let pane_width = if narrow {
            chunks[1].width
        } else {
            chunks[1].width / 2
        };
        let local_hidden_state = app.sftp.hidden_pending_and_unmeasured(SftpPane::Local);
        let remote_hidden_state = app.sftp.hidden_pending_and_unmeasured(SftpPane::Remote);
        let local_whale_badge = whale_badge(
            app.sftp.whale_mode,
            &local_entries,
            &app.sftp.local_dir_sizes,
            &app.sftp.local_dir_size_pending,
            local_hidden_state,
        );
        let remote_whale_badge = whale_badge(
            app.sftp.whale_mode,
            &remote_entries,
            &app.sftp.remote_dir_sizes,
            &app.sftp.remote_dir_size_pending,
            remote_hidden_state,
        );
        let local_git_badge = app
            .sftp
            .local_git
            .as_ref()
            .map(GitRadar::pane_badge)
            .unwrap_or_default();
        let remote_git_badge = app
            .sftp
            .remote_git
            .as_ref()
            .map(GitRadar::pane_badge)
            .unwrap_or_default();
        let local_badge_full = format!("{local_git_badge}{local_sel_badge}{local_whale_badge}");
        let remote_badge_full = format!("{remote_git_badge}{remote_sel_badge}{remote_whale_badge}");

        let remote_title = if let Some(pv) = &app.sftp.remote_panelized {
            let prefix = if local_dual {
                " Local (Right) "
            } else {
                " Remote "
            };
            panelized_title(prefix, pv, &remote_badge_full, pane_width)
        } else if local_dual {
            pane_title(
                if narrow {
                    " [Tab→Left] Local (R): "
                } else {
                    " Local (Right): "
                },
                &from_home(&app.sftp.right_local_dir),
                &remote_badge_full,
                pane_width,
            )
        } else {
            let prod_badge = if app.sftp.connection_lost() {
                " ✗ connection lost"
            } else if app.is_sftp_remote_prod() {
                " ⚠ PROTECTED"
            } else {
                ""
            };
            match &app.sftp.remote_alias {
                Some(alias) if app.sftp.connecting => format!(" Remote ({alias}): connecting... "),
                Some(alias) if app.sftp.remote_client.is_some() => pane_title(
                    &if narrow {
                        format!(" [Tab→Local] Remote ({alias}{prod_badge}): ")
                    } else {
                        format!(" Remote ({alias}{prod_badge}): ")
                    },
                    &app.sftp.remote_dir,
                    &remote_badge_full,
                    pane_width,
                ),
                Some(alias) => format!(" Remote ({alias}): not connected "),
                None => " Remote: not connected ".to_string(),
            }
        };
        let local_empty_hint: Option<Paragraph> = if let Some(left) = &app.sftp.left_remote
            && let Some(failure) = &left.failure
        {
            Some(connect_failure(failure, Some(&left.alias)))
        } else if local_entries.is_empty() {
            if !app.sftp.local_filter.trim().is_empty() {
                Some(hint(&format!(
                    "No files match filter '{}' — press Esc to clear.",
                    app.sftp.local_filter.trim()
                )))
            } else if app.sftp.local_panelized.is_some() {
                Some(hint(
                    "Find returned 0 matches — press Esc or Bksp to exit Find view.",
                ))
            } else {
                Some(hint("Directory is empty."))
            }
        } else {
            None
        };
        let remote_empty_hint: Option<Paragraph> = if let Some(failure) = &app.sftp.remote_failure {
            Some(connect_failure(failure, app.sftp.remote_alias.as_deref()))
        } else if app.sftp.connecting {
            Some(hint("Connecting via `ssh -T <host> -s sftp`..."))
        } else if remote_entries.is_empty() {
            if !app.sftp.remote_filter.trim().is_empty() {
                Some(hint(&format!(
                    "No files match filter '{}' — press Esc to clear.",
                    app.sftp.remote_filter.trim()
                )))
            } else if app.sftp.remote_panelized.is_some() {
                Some(hint(
                    "Find returned 0 matches — press Esc or Bksp to exit Find view.",
                ))
            } else if app.sftp.remote_client.is_some() || local_dual {
                Some(hint("Directory is empty."))
            } else {
                None
            }
        } else {
            None
        };

        // Spec §8: below 80 columns, show a single SFTP pane at a time; Tab toggles active pane.
        if narrow {
            match app.sftp.active_pane {
                SftpPane::Local => {
                    app.ui_rects.sftp_local = chunks[1];
                    app.ui_rects.sftp_remote = Rect::default();
                    let local_title = if let Some(pv) = &app.sftp.local_panelized {
                        let prefix = if app.sftp.has_left_remote() {
                            " Remote (L) "
                        } else {
                            " Local "
                        };
                        panelized_title(prefix, pv, &local_badge_full, chunks[1].width)
                    } else if let Some(left) = &app.sftp.left_remote {
                        let prod_badge = if app.sftp.pane_connection_lost(SftpPane::Local) {
                            " ✗ connection lost"
                        } else if app.is_protected_alias(&left.alias) {
                            " ⚠ PROTECTED"
                        } else {
                            ""
                        };
                        if left.connecting {
                            format!(" Remote ({}): connecting... ", left.alias)
                        } else if left.failure.is_some() {
                            format!(" Remote ({}): not connected ", left.alias)
                        } else {
                            pane_title(
                                &format!(" Remote ({}{prod_badge}) [Tab→Right]: ", left.alias),
                                &left.dir,
                                &local_badge_full,
                                chunks[1].width,
                            )
                        }
                    } else {
                        pane_title(
                            if local_dual {
                                " Local (L) [Tab→Right]: "
                            } else {
                                " Local [Tab→Remote]: "
                            },
                            &from_home(&app.sftp.local_dir),
                            &local_badge_full,
                            chunks[1].width,
                        )
                    };
                    app.ui_rects.sftp_local_offset = render_pane(
                        frame,
                        chunks[1],
                        &local_title,
                        &local_entries,
                        &app.sftp.local_marked,
                        &local_staged_paths,
                        &app.sftp.local_dir_sizes,
                        &app.sftp.local_dir_size_pending,
                        local_hidden_state,
                        diff_summary.as_ref().map(|d| &d.local),
                        app.sftp.local_git.as_ref(),
                        app.sftp.whale_mode,
                        app.sftp.local_selected,
                        app.ui_rects.sftp_local_offset,
                        true,
                        local_empty_hint,
                    );
                    app.ui_rects.sftp_remote_offset = 0;
                }
                SftpPane::Remote => {
                    app.ui_rects.sftp_local = Rect::default();
                    app.ui_rects.sftp_remote = chunks[1];
                    app.ui_rects.sftp_remote_offset = render_pane(
                        frame,
                        chunks[1],
                        &remote_title,
                        &remote_entries,
                        &app.sftp.remote_marked,
                        &remote_staged_paths,
                        &app.sftp.remote_dir_sizes,
                        &app.sftp.remote_dir_size_pending,
                        remote_hidden_state,
                        diff_summary.as_ref().map(|d| &d.remote),
                        app.sftp.remote_git.as_ref(),
                        app.sftp.whale_mode,
                        app.sftp.remote_selected,
                        app.ui_rects.sftp_remote_offset,
                        true,
                        remote_empty_hint,
                    );
                    app.ui_rects.sftp_local_offset = 0;
                }
            }
        } else {
            let panes = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Fill(50), Constraint::Fill(50)])
                .spacing(-1)
                .split(chunks[1]);

            app.ui_rects.sftp_local = panes[0];
            app.ui_rects.sftp_remote = panes[1];

            let local_title = if let Some(pv) = &app.sftp.local_panelized {
                let prefix = if app.sftp.has_left_remote() {
                    " Remote (Left) "
                } else if local_dual {
                    " Local (Left) "
                } else {
                    " Local "
                };
                panelized_title(prefix, pv, &local_badge_full, panes[0].width)
            } else if let Some(left) = &app.sftp.left_remote {
                let prod_badge = if app.sftp.pane_connection_lost(SftpPane::Local) {
                    " ✗ connection lost"
                } else if app.is_protected_alias(&left.alias) {
                    " ⚠ PROTECTED"
                } else {
                    ""
                };
                if left.connecting {
                    format!(" Remote ({}): connecting... ", left.alias)
                } else if left.failure.is_some() {
                    format!(" Remote ({}): not connected ", left.alias)
                } else {
                    pane_title(
                        &format!(" Remote ({}{prod_badge}): ", left.alias),
                        &left.dir,
                        &local_badge_full,
                        panes[0].width,
                    )
                }
            } else {
                pane_title(
                    if local_dual {
                        " Local (Left): "
                    } else {
                        " Local: "
                    },
                    &from_home(&app.sftp.local_dir),
                    &local_badge_full,
                    panes[0].width,
                )
            };
            let local_offset = render_pane(
                frame,
                panes[0],
                &local_title,
                &local_entries,
                &app.sftp.local_marked,
                &local_staged_paths,
                &app.sftp.local_dir_sizes,
                &app.sftp.local_dir_size_pending,
                local_hidden_state,
                diff_summary.as_ref().map(|d| &d.local),
                app.sftp.local_git.as_ref(),
                app.sftp.whale_mode,
                app.sftp.local_selected,
                app.ui_rects.sftp_local_offset,
                app.sftp.active_pane == SftpPane::Local,
                local_empty_hint,
            );

            let remote_offset = render_pane(
                frame,
                panes[1],
                &remote_title,
                &remote_entries,
                &app.sftp.remote_marked,
                &remote_staged_paths,
                &app.sftp.remote_dir_sizes,
                &app.sftp.remote_dir_size_pending,
                remote_hidden_state,
                diff_summary.as_ref().map(|d| &d.remote),
                app.sftp.remote_git.as_ref(),
                app.sftp.whale_mode,
                app.sftp.remote_selected,
                app.ui_rects.sftp_remote_offset,
                app.sftp.active_pane == SftpPane::Remote,
                remote_empty_hint,
            );

            app.ui_rects.sftp_local_offset = local_offset;
            app.ui_rects.sftp_remote_offset = remote_offset;
            let active = match app.sftp.active_pane {
                SftpPane::Local => panes[0],
                SftpPane::Remote => panes[1],
            };
            theme::light_up(frame.buffer_mut(), active);
        }
    } else {
        // Standalone local explorer mode: use 100% width when no remote host is connected.
        app.ui_rects.sftp_local = chunks[1];
        app.ui_rects.sftp_remote = Rect::default();
        app.ui_rects.sftp_remote_offset = 0;

        let local_hidden_state = app.sftp.hidden_pending_and_unmeasured(SftpPane::Local);
        let whale_badge = whale_badge(
            app.sftp.whale_mode,
            &local_entries,
            &app.sftp.local_dir_sizes,
            &app.sftp.local_dir_size_pending,
            local_hidden_state,
        );
        let local_git_badge = app
            .sftp
            .local_git
            .as_ref()
            .map(GitRadar::pane_badge)
            .unwrap_or_default();
        let badge_full = format!("{local_git_badge}{local_sel_badge}{whale_badge}");
        let local_title = if let Some(pv) = &app.sftp.local_panelized {
            panelized_title(" Local Files ", pv, &badge_full, chunks[1].width)
        } else {
            pane_title(
                " Local Files: ",
                &from_home(&app.sftp.local_dir),
                &badge_full,
                chunks[1].width,
            )
        };
        let standalone_empty_hint: Option<Paragraph> = if local_entries.is_empty() {
            if !app.sftp.local_filter.trim().is_empty() {
                Some(hint(&format!(
                    "No files match filter '{}' — press Esc to clear.",
                    app.sftp.local_filter.trim()
                )))
            } else if app.sftp.local_panelized.is_some() {
                Some(hint(
                    "Find returned 0 matches — press Esc or Bksp to exit Find view.",
                ))
            } else {
                Some(hint("Directory is empty."))
            }
        } else {
            None
        };
        let local_offset = render_pane(
            frame,
            chunks[1],
            &local_title,
            &local_entries,
            &app.sftp.local_marked,
            &local_staged_paths,
            &app.sftp.local_dir_sizes,
            &app.sftp.local_dir_size_pending,
            local_hidden_state,
            None,
            app.sftp.local_git.as_ref(),
            app.sftp.whale_mode,
            app.sftp.local_selected,
            app.ui_rects.sftp_local_offset,
            true,
            standalone_empty_hint,
        );
        app.ui_rects.sftp_local_offset = local_offset;
    }

    if has_progress {
        render_transfer_bar(frame, chunks[2], app);
    } else {
        render_selected_entry_bar(frame, chunks[2], app);
    }
}

/// Said in a pane that has no file to show.
fn hint(text: &str) -> Paragraph<'static> {
    let text = Span::styled(format!("  {text}"), theme::muted_style());
    Paragraph::new(vec![Line::raw(""), Line::from(text)]).wrap(Wrap { trim: false })
}

/// Said in the pane of a host that could not be reached.
fn connect_failure(failure: &ConnectFailure, alias: Option<&str>) -> Paragraph<'static> {
    let error = Style::default()
        .fg(theme::accent_red())
        .add_modifier(Modifier::BOLD);
    let text = Style::default().fg(theme::text_primary());
    let title = format!("✗ No connection to {}", alias.unwrap_or("this host"));
    let mut lines = vec![Line::from(Span::styled(title, error)), Line::raw("")];
    let reason = failure.message.lines().map(str::trim_end);
    lines.extend(reason.map(|line| Line::from(Span::styled(line.to_string(), text))));
    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled("Enter", theme::key_badge_style()),
        Span::styled(" try again   ", theme::muted_style()),
        Span::styled("Esc", theme::key_badge_style()),
        Span::styled(" close this pane", theme::muted_style()),
    ]));
    Paragraph::new(lines).wrap(Wrap { trim: false })
}

/// Title of a pane, its path shortened in the middle: the end is where the user is.
fn pane_title(label: &str, path: &str, badge: &str, pane_width: u16) -> String {
    let room = (pane_width as usize).saturating_sub(width(label) + width(badge) + 3);
    format!("{label}{}{badge} ", truncate_middle(path, room))
}

fn panelized_title(
    prefix: &str,
    pv: &crate::sftp::find::PanelizedView,
    badge: &str,
    pane_width: u16,
) -> String {
    let plus = if pv.truncated { "+" } else { "" };
    let count = format!("({}{plus})", pv.entries.len());
    let tail = format!(" {count} — Esc:exit]{badge} ");
    let head = format!("{prefix}[FIND: ");
    let room = (pane_width as usize).saturating_sub(width(&head) + width(&tail) + 3);
    format!("{head}{}{tail}", truncate_middle(&pv.label, room))
}

fn render_sftp_toolbar(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    diff: Option<&PaneDiffSummary>,
    dual_pane: bool,
) {
    let local_dual = app.sftp.is_local_dual_pane();
    let pane_name = match app.sftp.active_pane {
        SftpPane::Local if local_dual => "Local (L)",
        SftpPane::Local => "Local",
        SftpPane::Remote if local_dual => "Local (R)",
        SftpPane::Remote => "Remote",
    };
    let hidden_label = if app.sftp.show_hidden { "On" } else { "Off" };
    let kb = &app.settings.keybindings;
    let k = |id: ActionId| kb.label_for(id);
    let mut settings = vec![
        format!(
            "Sort [{}]: {}",
            k(ActionId::FilesSort),
            app.sftp.sort.label()
        ),
        format!(
            "Dotfiles [{}]: {hidden_label}",
            k(ActionId::FilesToggleHidden)
        ),
    ];

    if dual_pane {
        settings.push(match diff {
            Some(d) => format!(
                "Diff [{}]: ON (+{}L / +{}R / ≠{})",
                k(ActionId::FilesToggleDiff),
                d.local_only,
                d.remote_only,
                d.changed
            ),
            None => format!("Diff [{}]: Off", k(ActionId::FilesToggleDiff)),
        });
    } else {
        settings.push(format!("Dual [{}]: Off", k(ActionId::FilesToggleDualPane)));
        settings.push("[1] Hosts → f: connect remote".to_string());
    }
    let staged_total = app.sftp.local_staged.len() + app.sftp.remote_staged.len();
    if staged_total > 0 {
        settings.insert(
            0,
            format!(
                "★ Basket [{}]: {staged_total}",
                k(ActionId::FilesOpenStaging)
            ),
        );
    }
    let active_query = app.sftp.active_filter();

    let lead = if app.sftp.filter_active {
        vec![
            Span::styled(" / ", Style::default().fg(theme::accent_yellow())),
            Span::styled(
                format!("{active_query}▌"),
                Style::default().fg(theme::text_primary()),
            ),
        ]
    } else if active_query.is_empty() {
        vec![
            Span::styled(
                format!(" {}", k(ActionId::FilesFilter)),
                theme::key_badge_style(),
            ),
            Span::styled(format!(" Filter {pane_name}"), theme::muted_style()),
        ]
    } else {
        vec![
            Span::styled(
                format!(" {pane_name} filter: {active_query}"),
                Style::default().fg(theme::accent_teal()),
            ),
            Span::styled(" (Esc to clear)", theme::muted_style()),
        ]
    };
    let bar = one_line_bar(area.width, lead, &settings);
    frame.render_widget(Paragraph::new(bar), area);
}

/// The longest size: `1023.9 KB`.
const SIZE_WIDTH: u16 = 9;

/// Digits line up, away from what follows as long as there is room.
fn size_cell(text: &str) -> Cell<'static> {
    let gap = if width(text) < SIZE_WIDTH as usize {
        " "
    } else {
        ""
    };
    Cell::from(Line::from(format!("{text}{gap}")).right_aligned())
}

/// `partial`: some directories are not counted in `bytes`.
fn usage_size(bytes: u64, partial: bool) -> String {
    let size = format_size(bytes);
    if !partial {
        return size;
    }
    let size = format!("≥{size}");
    if width(&size) > SIZE_WIDTH as usize {
        size.replace(' ', "")
    } else {
        size
    }
}

fn whale_badge(
    whale_mode: bool,
    entries: &[&FileEntry],
    dir_sizes: &HashMap<String, u64>,
    pending: &HashSet<String>,
    (hidden_pending, hidden_unmeasured): (bool, bool),
) -> String {
    if !whale_mode {
        return String::new();
    }
    let total: u64 = entries.iter().map(|e| entry_disk_usage(e, dir_sizes)).sum();
    let any_pending = hidden_pending
        || entries
            .iter()
            .any(|e| e.is_dir && !e.is_special() && !e.is_symlink && pending.contains(&e.path));
    let suffix = if any_pending { "…" } else { "" };
    let partial = hidden_unmeasured && entries.iter().any(|e| e.is_hidden_summary);
    let total = usage_size(total, partial && !any_pending);
    format!(" [USAGE • {total}{suffix}]")
}

#[allow(clippy::too_many_arguments)]
fn render_pane(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    entries: &[&FileEntry],
    marked: &HashSet<String>,
    staged: &HashSet<String>,
    dir_sizes: &HashMap<String, u64>,
    dir_size_pending: &HashSet<String>,
    hidden_state: (bool, bool),
    diff_map: Option<&HashMap<String, DiffStatus>>,
    git: Option<&GitRadar>,
    whale_mode: bool,
    selected: usize,
    prev_offset: usize,
    active: bool,
    instead: Option<Paragraph>,
) -> usize {
    let block = theme::panel(active).title(title);

    if let Some(text) = instead {
        frame.render_widget(text.block(block), area);
        return 0;
    }

    let (hidden_pending, hidden_unmeasured) = hidden_state;
    let show_modified = area.width >= 60;
    let show_whale_bar = whale_mode && area.width >= 48;
    let show_perms = !whale_mode && area.width >= 48;
    let show_size = area.width >= 36;
    let pane_total_bytes: u64 = if show_whale_bar {
        entries.iter().map(|e| entry_disk_usage(e, dir_sizes)).sum()
    } else {
        0
    };

    let mut header_cells = vec![Cell::from(" "), Cell::from("Name")];
    let mut widths = vec![Constraint::Length(2), Constraint::Fill(1)];
    if show_whale_bar {
        header_cells.push(Cell::from("Usage"));
        widths.push(Constraint::Length(14));
    }
    if show_size {
        header_cells.push(size_cell("Size"));
        widths.push(Constraint::Length(SIZE_WIDTH));
    }
    if show_perms {
        header_cells.push(Cell::from("Perms"));
        widths.push(Constraint::Length(10));
    }
    if show_modified {
        header_cells.push(Cell::from("Modified"));
        widths.push(Constraint::Length(16));
    }

    let highlight = if active { "▸" } else { " " };
    let columns = column_widths(&widths, area.width.saturating_sub(2), highlight);
    let name_width = columns[1] as usize;

    let header = Row::new(header_cells).style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    );

    let visible_rows = area.height.saturating_sub(3).max(1) as usize;
    let clamped_sel = selected.min(entries.len().saturating_sub(1));
    let mut offset = prev_offset.min(entries.len().saturating_sub(visible_rows));
    if clamped_sel < offset {
        offset = clamped_sel;
    } else if clamped_sel >= offset + visible_rows {
        offset = clamped_sel + 1 - visible_rows;
    }
    let end = (offset + visible_rows).min(entries.len());

    let rows: Vec<Row> = entries[offset..end]
        .iter()
        .map(|e| {
            let is_marked = !e.is_special() && marked.contains(&e.path);
            let is_staged = !e.is_special() && staged.contains(&e.path);
            let diff_status = if e.is_special() {
                None
            } else {
                diff_map.and_then(|m| m.get(&e.path).copied())
            };
            let git_badge = if e.is_special() {
                None
            } else {
                git.and_then(|g| g.badge_for_path(&e.path))
            };

            let mark_cell = if is_marked {
                Cell::from("✓").style(
                    Style::default()
                        .fg(theme::accent_green())
                        .add_modifier(Modifier::BOLD),
                )
            } else if is_staged {
                Cell::from("★").style(
                    Style::default()
                        .fg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD),
                )
            } else if let Some(ds) = diff_status {
                let col = match ds {
                    DiffStatus::OnlyHere => theme::accent_green(),
                    DiffStatus::Newer => theme::accent_yellow(),
                    DiffStatus::Older => theme::accent_blue(),
                    DiffStatus::DiffSize => theme::accent_mauve(),
                    DiffStatus::Same => theme::border_inactive(),
                };
                Cell::from(ds.symbol()).style(Style::default().fg(col))
            } else if let Some(gb) = git_badge {
                let col = match gb {
                    GitFileBadge::Modified | GitFileBadge::DirDirty => theme::accent_yellow(),
                    GitFileBadge::Added => theme::accent_green(),
                    GitFileBadge::Untracked => theme::accent_teal(),
                    GitFileBadge::Deleted | GitFileBadge::Conflicted => theme::accent_red(),
                    GitFileBadge::Renamed => theme::accent_mauve(),
                };
                Cell::from(gb.symbol()).style(Style::default().fg(col).add_modifier(
                    if gb == GitFileBadge::DirDirty {
                        Modifier::empty()
                    } else {
                        Modifier::BOLD
                    },
                ))
            } else {
                Cell::from(" ")
            };

            let (display_name, mut name_style) = if e.is_parent {
                (
                    "↩ ..".to_string(),
                    Style::default().fg(theme::accent_yellow()),
                )
            } else if e.is_hidden_summary {
                (
                    format!(
                        "▸ {}",
                        truncate_middle(&e.name, name_width.saturating_sub(2))
                    ),
                    Style::default()
                        .fg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD),
                )
            } else if e.is_dir {
                (
                    format!(
                        "▸ {}/",
                        truncate_middle(&e.name, name_width.saturating_sub(3))
                    ),
                    Style::default()
                        .fg(theme::accent_blue())
                        .add_modifier(Modifier::BOLD),
                )
            } else if e.is_symlink {
                (
                    format!(
                        "↪ {}",
                        truncate_middle(&e.name, name_width.saturating_sub(2))
                    ),
                    Style::default().fg(theme::accent_teal()),
                )
            } else {
                (
                    format!(
                        "  {}",
                        truncate_middle(&e.name, name_width.saturating_sub(2))
                    ),
                    Style::default().fg(theme::text_primary()),
                )
            };

            if is_marked {
                name_style = name_style
                    .fg(theme::accent_green())
                    .add_modifier(Modifier::BOLD);
            } else if let Some(ds) = diff_status {
                match ds {
                    DiffStatus::OnlyHere => name_style = name_style.fg(theme::accent_green()),
                    DiffStatus::Newer => name_style = name_style.fg(theme::accent_yellow()),
                    DiffStatus::DiffSize => name_style = name_style.fg(theme::accent_mauve()),
                    DiffStatus::Older | DiffStatus::Same => {}
                }
            }

            let (size_str, size_style) = if e.is_parent {
                ("<DIR>".to_string(), theme::muted_style())
            } else if e.is_hidden_summary {
                if hidden_pending {
                    ("…".to_string(), Style::default().fg(theme::accent_yellow()))
                } else if e.size == 0 && hidden_unmeasured {
                    ("—".to_string(), theme::muted_style())
                } else {
                    (
                        usage_size(e.size, hidden_unmeasured),
                        Style::default().fg(theme::accent_teal()),
                    )
                }
            } else if e.is_symlink {
                if whale_mode {
                    (
                        format_size(entry_disk_usage(e, dir_sizes)),
                        theme::muted_style(),
                    )
                } else if e.is_dir {
                    ("<DIR>".to_string(), theme::muted_style())
                } else {
                    (format_size(e.size), theme::muted_style())
                }
            } else if e.is_dir {
                if let Some(&sz) = dir_sizes.get(&e.path) {
                    (format_size(sz), Style::default().fg(theme::accent_teal()))
                } else if dir_size_pending.contains(&e.path) {
                    ("…".to_string(), Style::default().fg(theme::accent_yellow()))
                } else {
                    ("<DIR>".to_string(), theme::muted_style())
                }
            } else if whale_mode {
                (
                    format_size(entry_disk_usage(e, dir_sizes)),
                    theme::muted_style(),
                )
            } else {
                (format_size(e.size), theme::muted_style())
            };

            let mod_str = e
                .modified
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "—".to_string());

            let mut cells = vec![mark_cell, Cell::from(display_name).style(name_style)];
            if show_whale_bar {
                let usage_cell = if e.is_parent {
                    Cell::from("").style(theme::muted_style())
                } else if e.is_hidden_summary && hidden_pending {
                    Cell::from("counting…").style(Style::default().fg(theme::accent_yellow()))
                } else if e.is_hidden_summary && hidden_unmeasured {
                    let label = if e.size == 0 { "—" } else { "incomplete" };
                    Cell::from(label).style(theme::muted_style())
                } else if e.is_symlink {
                    Cell::from("symlink").style(theme::muted_style())
                } else if e.is_dir && dir_size_pending.contains(&e.path) {
                    Cell::from("counting…").style(Style::default().fg(theme::accent_yellow()))
                } else if e.is_dir && !dir_sizes.contains_key(&e.path) {
                    Cell::from("—").style(theme::muted_style())
                } else {
                    let sz = entry_disk_usage(e, dir_sizes);
                    let ratio = if pane_total_bytes > 0 {
                        (sz as f64 / pane_total_bytes as f64).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let pct = (ratio * 100.0).round() as u8;
                    let filled = ((ratio * 8.0).round() as usize).min(8);
                    let bar = format!(
                        "{}{} {:>3}%",
                        "█".repeat(filled),
                        "░".repeat(8 - filled),
                        pct
                    );
                    let bar_color = if pct >= 50 {
                        theme::accent_mauve()
                    } else if pct >= 20 {
                        theme::accent_yellow()
                    } else {
                        theme::accent_teal()
                    };
                    Cell::from(bar).style(Style::default().fg(bar_color))
                };
                cells.push(usage_cell);
            }
            if show_size {
                cells.push(size_cell(&size_str).style(size_style));
            }
            if show_perms {
                cells.push(Cell::from(e.permissions.clone()).style(theme::muted_style()));
            }
            if show_modified {
                cells.push(Cell::from(mod_str).style(theme::muted_style()));
            }
            Row::new(cells)
        })
        .collect();

    let table = Table::new(rows, columns.iter().map(|w| Constraint::Length(*w)))
        .header(header)
        .block(block)
        .row_highlight_style(theme::selected_row_style(active))
        .highlight_symbol(highlight);

    let mut state = TableState::default();
    if !entries.is_empty() {
        state.select(Some(clamped_sel - offset));
    }
    frame.render_stateful_widget(table, area, &mut state);
    offset
}

/// What to say about a transfer: in the gauge, and about the current file when there are several.
pub fn transfer_labels(prog: &TransferProgress) -> (String, Option<String>) {
    transfer_labels_for(prog, TransferOp::Copy)
}

pub fn transfer_labels_for(prog: &TransferProgress, op: TransferOp) -> (String, Option<String>) {
    let percent = |ratio: f64| (ratio * 100.0) as u16;
    let copied = format_size(prog.copied.bytes);
    let speed = prog.speed_label();
    let files = prog.copied.files;
    let label = match prog.size {
        TransferSize::Known(FileTotal { files: 1, bytes }) => {
            let label = format!(
                "{} {} — {copied} / {} ({}%)  •  {speed}  •  ETA {}",
                prog.direction.arrow_for(op),
                prog.file_name,
                format_size(bytes),
                percent(prog.ratio()),
                prog.eta_label(),
            );
            return (label, None);
        }
        TransferSize::Known(size) => format!(
            "{files}/{} files — {copied} / {} ({}%)  •  {speed}  •  ETA {}",
            size.files,
            format_size(size.bytes),
            percent(prog.ratio()),
            prog.eta_label(),
        ),
        TransferSize::Counting => {
            format!("{files} files — {copied}  •  {speed}  •  counting the rest…")
        }
        TransferSize::Unknown => format!("{files} files — {copied}  •  {speed}"),
    };
    // rsync does not say how far it is in the current file.
    let done = match prog.total {
        0 => String::new(),
        _ => format!(" ({}%)", percent(prog.file_ratio())),
    };
    (label, Some(done))
}

fn render_gauge(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    prog: &TransferProgress,
    op: TransferOp,
) {
    // The gauge is about everything there is to copy; the current file goes to the title.
    let (label, file_done) = transfer_labels_for(prog, op);
    let current = file_done.map_or_else(String::new, |done| {
        let start = format!(" {} ", prog.direction.arrow_for(op));
        let taken = width(title) + width(&start) + width(&done) + 4;
        let room = (area.width as usize).saturating_sub(taken);
        format!("{start}{}{done} ", truncate_middle(&prog.file_name, room))
    });
    let gauge = Gauge::default()
        .block(
            theme::window()
                .title(title)
                .title(Line::from(current).right_aligned())
                .title_style(theme::title_style())
                .border_style(Style::default().fg(theme::accent_teal())),
        )
        .gauge_style(
            Style::default()
                .fg(theme::accent_teal())
                .bg(theme::bg_highlight()),
        )
        .ratio(prog.ratio())
        .label(label);
    frame.render_widget(gauge, area);
}

fn long_sync_copy(app: &App) -> Option<&SyncState> {
    app.sync.as_ref().filter(|sync| sync.is_long_copy())
}

fn render_transfer_bar(frame: &mut Frame, area: Rect, app: &App) {
    let cancel_key = app.settings.keybindings.label_for(ActionId::FilesCancelOp);
    if let Some(prog) = &app.sftp.transfer {
        let title = format!(" Active Transfer ({cancel_key} to cancel) ");
        render_gauge(frame, area, &title, prog, app.sftp.transfer_op);
    } else if let Some(prog) = long_sync_copy(app).and_then(SyncState::transfer) {
        let sync_key = app.settings.keybindings.label_for(ActionId::FilesRsyncSync);
        let title = format!(" Sync ({sync_key} shows it, {cancel_key} stops it) ");
        render_gauge(frame, area, &title, &prog, TransferOp::Copy);
    } else if let Some(busy) = &app.sftp.busy_label {
        let block = theme::window()
            .title(" File Activity ")
            .border_style(Style::default().fg(theme::accent_yellow()));
        let p = Paragraph::new(Span::styled(
            format!(" ⟳ {busy}"),
            Style::default().fg(theme::accent_yellow()),
        ))
        .block(block);
        frame.render_widget(p, area);
    }
}

fn render_selected_entry_bar(frame: &mut Frame, area: Rect, app: &App) {
    let local_dual = app.sftp.is_local_dual_pane();
    let (pane_label, entry, dir_sizes, (hidden_pending, hidden_unmeasured)) =
        match app.sftp.active_pane {
            SftpPane::Local if local_dual => (
                "Local (L)",
                app.sftp.selected_local(),
                &app.sftp.local_dir_sizes,
                app.sftp.hidden_pending_and_unmeasured(SftpPane::Local),
            ),
            SftpPane::Local => (
                "Local",
                app.sftp.selected_local(),
                &app.sftp.local_dir_sizes,
                app.sftp.hidden_pending_and_unmeasured(SftpPane::Local),
            ),
            SftpPane::Remote if local_dual => (
                "Local (R)",
                app.sftp.selected_remote(),
                &app.sftp.remote_dir_sizes,
                app.sftp.hidden_pending_and_unmeasured(SftpPane::Remote),
            ),
            SftpPane::Remote => (
                "Remote",
                app.sftp.selected_remote(),
                &app.sftp.remote_dir_sizes,
                app.sftp.hidden_pending_and_unmeasured(SftpPane::Remote),
            ),
        };

    let line = if let Some(e) = entry {
        if e.is_hidden_summary {
            let size = if hidden_pending {
                "counting…".to_string()
            } else {
                usage_size(e.size, hidden_unmeasured)
            };
            let label = format!(" {pane_label}: ");
            let details = format!("  •  {size}  •  Enter or '.' to show hidden files");
            Line::from(vec![
                Span::styled(
                    label,
                    Style::default()
                        .fg(theme::accent_blue())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(e.name.clone(), Style::default().fg(theme::accent_yellow())),
                Span::styled(details, theme::muted_style()),
            ])
        } else {
            let size = if e.is_parent {
                "<DIR>".to_string()
            } else if e.is_dir && !e.is_symlink {
                dir_sizes
                    .get(&e.path)
                    .map(|&sz| format_size(sz))
                    .unwrap_or_else(|| "<DIR>".to_string())
            } else if app.sftp.whale_mode {
                format_size(entry_disk_usage(e, dir_sizes))
            } else {
                format_size(e.size)
            };
            let modified = e
                .modified
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "—".to_string());
            let label = format!(" {pane_label}: ");
            let details = format!("  •  {size}  •  {}  •  {modified}", e.permissions);
            let room = (area.width as usize).saturating_sub(width(&label) + width(&details));
            Line::from(vec![
                Span::styled(
                    label,
                    Style::default()
                        .fg(theme::accent_blue())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    truncate_middle(&e.path, room.max(12)),
                    Style::default().fg(theme::text_primary()),
                ),
                Span::styled(details, theme::muted_style()),
            ])
        }
    } else {
        Line::from(Span::styled(
            format!(" {pane_label}: (empty)"),
            theme::muted_style(),
        ))
    };

    frame.render_widget(Paragraph::new(line), area);
}
