use std::collections::{HashMap, HashSet};

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Gauge, Paragraph, Row, Table, TableState};

use crate::actions::ActionId;
use crate::app::{App, SftpPane};
use crate::git::{GitFileBadge, GitRadar};
use crate::sftp::sync::{DiffStatus, PaneDiffSummary};
use crate::sftp::sync_run::SyncState;
use crate::sftp::{
    FileEntry, FileTotal, TransferOp, TransferProgress, TransferSize, effective_entry_size,
    format_size,
};
use crate::ui::text::{column_widths, truncate_middle, width};
use crate::ui::{compact_bar, is_compact, theme};

pub fn render_sftp(frame: &mut Frame, area: Rect, app: &mut App) {
    let has_progress = app.sftp.transfer.is_some()
        || long_sync_copy(app).is_some()
        || app.sftp.busy_label.is_some();
    let constraints = [
        Constraint::Length(if is_compact(frame) { 1 } else { 3 }),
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
        let local_whale_badge = if app.sftp.whale_mode {
            let total: u64 = app
                .sftp
                .local_entries
                .iter()
                .map(|e| effective_entry_size(e, &app.sftp.local_dir_sizes))
                .sum();
            format!(" [WHALE • {}]", format_size(total))
        } else {
            String::new()
        };
        let remote_whale_badge = if app.sftp.whale_mode {
            let total: u64 = app
                .sftp
                .remote_entries
                .iter()
                .map(|e| effective_entry_size(e, &app.sftp.remote_dir_sizes))
                .sum();
            format!(" [WHALE • {}]", format_size(total))
        } else {
            String::new()
        };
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
                &app.sftp.right_local_dir.display().to_string(),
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
                Some(alias) => format!(" Remote ({alias}): disconnected "),
                None => " Remote: not connected ".to_string(),
            }
        };
        let local_empty_hint: Option<String> = if local_entries.is_empty() {
            if !app.sftp.local_filter.trim().is_empty() {
                Some(format!(
                    "No files match filter '{}' — press Esc to clear.",
                    app.sftp.local_filter.trim()
                ))
            } else if app.sftp.local_panelized.is_some() {
                Some("Find returned 0 matches — press Esc or Bksp to exit Find view.".to_string())
            } else {
                Some("Directory is empty.".to_string())
            }
        } else {
            None
        };
        let remote_empty_hint: Option<String> = if app.sftp.connecting {
            Some("Connecting via `ssh -T <host> -s sftp`...".to_string())
        } else if remote_entries.is_empty() {
            if !app.sftp.remote_filter.trim().is_empty() {
                Some(format!(
                    "No files match filter '{}' — press Esc to clear.",
                    app.sftp.remote_filter.trim()
                ))
            } else if app.sftp.remote_panelized.is_some() {
                Some("Find returned 0 matches — press Esc or Bksp to exit Find view.".to_string())
            } else if app.sftp.remote_client.is_some() || local_dual {
                Some("Directory is empty.".to_string())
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
                            &app.sftp.local_dir.display().to_string(),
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
                        &app.sftp.dir_size_pending,
                        diff_summary.as_ref().map(|d| &d.local),
                        app.sftp.local_git.as_ref(),
                        app.sftp.whale_mode,
                        app.sftp.local_selected,
                        app.ui_rects.sftp_local_offset,
                        true,
                        local_empty_hint.as_deref(),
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
                        &app.sftp.dir_size_pending,
                        diff_summary.as_ref().map(|d| &d.remote),
                        app.sftp.remote_git.as_ref(),
                        app.sftp.whale_mode,
                        app.sftp.remote_selected,
                        app.ui_rects.sftp_remote_offset,
                        true,
                        remote_empty_hint.as_deref(),
                    );
                    app.ui_rects.sftp_local_offset = 0;
                }
            }
        } else {
            let panes = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([Constraint::Percentage(50), Constraint::Percentage(50)])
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
                    &app.sftp.local_dir.display().to_string(),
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
                &app.sftp.dir_size_pending,
                diff_summary.as_ref().map(|d| &d.local),
                app.sftp.local_git.as_ref(),
                app.sftp.whale_mode,
                app.sftp.local_selected,
                app.ui_rects.sftp_local_offset,
                app.sftp.active_pane == SftpPane::Local,
                local_empty_hint.as_deref(),
            );

            let remote_offset = render_pane(
                frame,
                panes[1],
                &remote_title,
                &remote_entries,
                &app.sftp.remote_marked,
                &remote_staged_paths,
                &app.sftp.remote_dir_sizes,
                &app.sftp.dir_size_pending,
                diff_summary.as_ref().map(|d| &d.remote),
                app.sftp.remote_git.as_ref(),
                app.sftp.whale_mode,
                app.sftp.remote_selected,
                app.ui_rects.sftp_remote_offset,
                app.sftp.active_pane == SftpPane::Remote,
                remote_empty_hint.as_deref(),
            );

            app.ui_rects.sftp_local_offset = local_offset;
            app.ui_rects.sftp_remote_offset = remote_offset;
        }
    } else {
        // Standalone local explorer mode: use 100% width when no remote host is connected.
        app.ui_rects.sftp_local = chunks[1];
        app.ui_rects.sftp_remote = Rect::default();
        app.ui_rects.sftp_remote_offset = 0;

        let whale_badge = if app.sftp.whale_mode {
            let total: u64 = app
                .sftp
                .local_entries
                .iter()
                .map(|e| effective_entry_size(e, &app.sftp.local_dir_sizes))
                .sum();
            format!(" [WHALE • {}]", format_size(total))
        } else {
            String::new()
        };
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
                &app.sftp.local_dir.display().to_string(),
                &badge_full,
                chunks[1].width,
            )
        };
        let standalone_empty_hint: Option<String> = if local_entries.is_empty() {
            if !app.sftp.local_filter.trim().is_empty() {
                Some(format!(
                    "No files match filter '{}' — press Esc to clear.",
                    app.sftp.local_filter.trim()
                ))
            } else if app.sftp.local_panelized.is_some() {
                Some("Find returned 0 matches — press Esc or Bksp to exit Find view.".to_string())
            } else {
                Some("Directory is empty.".to_string())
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
            &app.sftp.dir_size_pending,
            None,
            app.sftp.local_git.as_ref(),
            app.sftp.whale_mode,
            app.sftp.local_selected,
            app.ui_rects.sftp_local_offset,
            true,
            standalone_empty_hint.as_deref(),
        );
        app.ui_rects.sftp_local_offset = local_offset;
    }

    if has_progress {
        render_transfer_bar(frame, chunks[2], app);
    } else {
        render_selected_entry_bar(frame, chunks[2], app);
    }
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
                "★ Staged [{}]: {staged_total}",
                k(ActionId::FilesOpenStaging)
            ),
        );
    }
    let active_query = app.sftp.active_filter();

    if is_compact(frame) {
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
                Span::styled(" /", theme::key_badge_style()),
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
        let bar = compact_bar(area.width, lead, &settings);
        frame.render_widget(Paragraph::new(bar), area);
        return;
    }

    let title = format!(" Filter {pane_name} (/)  •  {} ", settings.join("  •  "));

    let block = Block::default()
        .title(title)
        .title_style(if app.sftp.filter_active {
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD)
        } else if diff.is_some() {
            Style::default()
                .fg(theme::accent_teal())
                .add_modifier(Modifier::BOLD)
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(app.sftp.filter_active));

    let line = if app.sftp.filter_active {
        Line::from(vec![
            Span::styled(" / ", Style::default().fg(theme::accent_yellow())),
            Span::styled(
                format!("{active_query}▌"),
                Style::default().fg(theme::text_primary()),
            ),
        ])
    } else if !active_query.is_empty() {
        Line::from(vec![
            Span::styled(
                format!(" {pane_name} filter: "),
                Style::default().fg(theme::accent_teal()),
            ),
            Span::styled(active_query, Style::default().fg(theme::text_primary())),
            Span::styled("   (Esc to clear)", theme::muted_style()),
        ])
    } else if dual_pane {
        let mut spans = vec![
            Span::styled(
                format!(" {}", k(ActionId::OpenBookmarks)),
                theme::key_badge_style(),
            ),
            Span::styled(" bookmarks  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesPreview), theme::key_badge_style()),
            Span::styled(" preview  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesMiniEdit), theme::key_badge_style()),
            Span::styled(" edit  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesExternalEdit), theme::key_badge_style()),
            Span::styled(" $EDITOR  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesChmod), theme::key_badge_style()),
            Span::styled(" chmod  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesToggleDiff), theme::key_badge_style()),
            Span::styled(" diff  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesRsyncSync), theme::key_badge_style()),
            Span::styled(" rsync", theme::muted_style()),
        ];
        if local_dual {
            spans.push(Span::styled("  ", theme::muted_style()));
            spans.push(Span::styled(
                k(ActionId::FilesToggleDualPane),
                theme::key_badge_style(),
            ));
            spans.push(Span::styled(" 1-pane", theme::muted_style()));
        }
        Line::from(spans)
    } else {
        Line::from(vec![
            Span::styled(
                format!(" {}", k(ActionId::OpenBookmarks)),
                theme::key_badge_style(),
            ),
            Span::styled(" bookmarks  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesPreview), theme::key_badge_style()),
            Span::styled(" preview  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesMiniEdit), theme::key_badge_style()),
            Span::styled(" edit  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesExternalEdit), theme::key_badge_style()),
            Span::styled(" $EDITOR  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesNewFile), theme::key_badge_style()),
            Span::styled(" file  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesMkdir), theme::key_badge_style()),
            Span::styled(" dir  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesRename), theme::key_badge_style()),
            Span::styled(" rename  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesDelete), theme::key_badge_style()),
            Span::styled(" del  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesGotoPath), theme::key_badge_style()),
            Span::styled(" cd  ", theme::muted_style()),
            Span::styled(k(ActionId::FilesToggleDualPane), theme::key_badge_style()),
            Span::styled(" dual", theme::muted_style()),
        ])
    };

    frame.render_widget(Paragraph::new(line).block(block), area);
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
    diff_map: Option<&HashMap<String, DiffStatus>>,
    git: Option<&GitRadar>,
    whale_mode: bool,
    selected: usize,
    prev_offset: usize,
    active: bool,
    empty_hint: Option<&str>,
) -> usize {
    let block = Block::default()
        .title(title)
        .title_style(if active {
            theme::title_style()
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(active));

    if let Some(hint) = empty_hint {
        let p = Paragraph::new(vec![
            Line::raw(""),
            Line::from(Span::styled(format!("  {hint}"), theme::muted_style())),
        ])
        .block(block);
        frame.render_widget(p, area);
        return 0;
    }

    let show_modified = area.width >= 60;
    let show_whale_bar = whale_mode && area.width >= 48;
    let show_perms = !whale_mode && area.width >= 48;
    let show_size = area.width >= 36;
    let pane_total_bytes: u64 = if show_whale_bar {
        entries
            .iter()
            .map(|e| effective_entry_size(e, dir_sizes))
            .sum()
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
        header_cells.push(Cell::from("Size"));
        widths.push(Constraint::Length(9));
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
            let is_marked = !e.is_parent && marked.contains(&e.path);
            let is_staged = !e.is_parent && staged.contains(&e.path);
            let diff_status = diff_map.and_then(|m| m.get(&e.path).copied());
            let git_badge = if e.is_parent {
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
            } else if e.is_dir {
                if let Some(&sz) = dir_sizes.get(&e.path) {
                    (format_size(sz), Style::default().fg(theme::accent_teal()))
                } else if dir_size_pending.contains(&e.path) {
                    ("…".to_string(), Style::default().fg(theme::accent_yellow()))
                } else {
                    ("<DIR>".to_string(), theme::muted_style())
                }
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
                } else if e.is_dir && dir_size_pending.contains(&e.path) {
                    Cell::from("counting…").style(Style::default().fg(theme::accent_yellow()))
                } else {
                    let sz = effective_entry_size(e, dir_sizes);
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
                        theme::accent_red()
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
                cells.push(Cell::from(size_str).style(size_style));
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
            Block::default()
                .title(title)
                .title(Line::from(current).right_aligned())
                .title_style(theme::title_style())
                .borders(Borders::ALL)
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
        let block = Block::default()
            .title(" File Activity ")
            .borders(Borders::ALL)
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
    let (pane_label, entry) = match app.sftp.active_pane {
        SftpPane::Local if local_dual => ("Local (L)", app.sftp.selected_local()),
        SftpPane::Local => ("Local", app.sftp.selected_local()),
        SftpPane::Remote if local_dual => ("Local (R)", app.sftp.selected_remote()),
        SftpPane::Remote => ("Remote", app.sftp.selected_remote()),
    };

    let line = if let Some(e) = entry {
        let size = if e.is_dir {
            "<DIR>".to_string()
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
    } else {
        Line::from(Span::styled(
            format!(" {pane_label}: (empty)"),
            theme::muted_style(),
        ))
    };

    frame.render_widget(Paragraph::new(line), area);
}
