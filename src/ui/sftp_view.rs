use std::collections::{HashMap, HashSet};

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Gauge, Paragraph, Row, Table, TableState};

use crate::app::{App, SftpPane};
use crate::sftp::sync::{DiffStatus, PaneDiffSummary, compute_pane_diff};
use crate::sftp::{FileEntry, format_size};
use crate::ui::theme;

pub fn render_sftp(frame: &mut Frame, area: Rect, app: &mut App) {
    let has_progress = app.sftp.transfer.is_some() || app.sftp.busy_label.is_some();
    let constraints = if has_progress {
        vec![
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(3),
        ]
    } else {
        vec![
            Constraint::Length(3),
            Constraint::Min(6),
            Constraint::Length(1),
        ]
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);

    let dual_pane = app.sftp.remote_client.is_some() || app.sftp.connecting;
    if !dual_pane {
        app.sftp.active_pane = SftpPane::Local;
    }

    let diff_summary = if app.sftp.diff_mode && app.sftp.remote_client.is_some() {
        Some(compute_pane_diff(
            &app.sftp.local_entries,
            &app.sftp.remote_entries,
        ))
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

    if dual_pane {
        let remote_entries = app.sftp.visible_remote_entries();
        let remote_sel_badge = if app.sftp.remote_marked.is_empty() {
            String::new()
        } else {
            format!(" [{} marked]", app.sftp.remote_marked.len())
        };
        let prod_badge = if app.is_sftp_remote_prod() {
            " ⚠ PROTECTED"
        } else {
            ""
        };
        let remote_title = match &app.sftp.remote_alias {
            Some(alias) if app.sftp.connecting => format!(" Remote ({alias}): connecting... "),
            Some(alias) if app.sftp.remote_client.is_some() => {
                format!(
                    " Remote ({alias}{prod_badge}): {}{remote_sel_badge} ",
                    app.sftp.remote_dir
                )
            }
            Some(alias) => format!(" Remote ({alias}): disconnected "),
            None => " Remote: not connected ".to_string(),
        };
        let empty_hint = if app.sftp.connecting {
            Some("Connecting via `ssh -T <host> -s sftp`...")
        } else {
            None
        };

        // Spec §8: below 80 columns, show a single SFTP pane at a time; Tab toggles active pane.
        if chunks[1].width < 80 {
            match app.sftp.active_pane {
                SftpPane::Local => {
                    app.ui_rects.sftp_local = chunks[1];
                    app.ui_rects.sftp_remote = Rect::default();
                    let local_title = format!(
                        " Local [Tab→Remote]: {}{local_sel_badge} ",
                        app.sftp.local_dir.display()
                    );
                    app.ui_rects.sftp_local_offset = render_pane(
                        frame,
                        chunks[1],
                        &local_title,
                        &local_entries,
                        &app.sftp.local_marked,
                        diff_summary.as_ref().map(|d| &d.local),
                        app.sftp.local_selected,
                        true,
                        None,
                    );
                    app.ui_rects.sftp_remote_offset = 0;
                }
                SftpPane::Remote => {
                    app.ui_rects.sftp_local = Rect::default();
                    app.ui_rects.sftp_remote = chunks[1];
                    let narrow_remote_title = format!(" [Tab→Local]{remote_title}");
                    app.ui_rects.sftp_remote_offset = render_pane(
                        frame,
                        chunks[1],
                        &narrow_remote_title,
                        &remote_entries,
                        &app.sftp.remote_marked,
                        diff_summary.as_ref().map(|d| &d.remote),
                        app.sftp.remote_selected,
                        true,
                        empty_hint,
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

            let local_title = format!(" Local: {}{local_sel_badge} ", app.sftp.local_dir.display());
            let local_offset = render_pane(
                frame,
                panes[0],
                &local_title,
                &local_entries,
                &app.sftp.local_marked,
                diff_summary.as_ref().map(|d| &d.local),
                app.sftp.local_selected,
                app.sftp.active_pane == SftpPane::Local,
                None,
            );

            let remote_offset = render_pane(
                frame,
                panes[1],
                &remote_title,
                &remote_entries,
                &app.sftp.remote_marked,
                diff_summary.as_ref().map(|d| &d.remote),
                app.sftp.remote_selected,
                app.sftp.active_pane == SftpPane::Remote,
                empty_hint,
            );

            app.ui_rects.sftp_local_offset = local_offset;
            app.ui_rects.sftp_remote_offset = remote_offset;
        }
    } else {
        // Standalone local explorer mode: use 100% width when no remote host is connected.
        app.ui_rects.sftp_local = chunks[1];
        app.ui_rects.sftp_remote = Rect::default();
        app.ui_rects.sftp_remote_offset = 0;

        let local_title = format!(
            " Local Files: {}{local_sel_badge} ",
            app.sftp.local_dir.display()
        );
        let local_offset = render_pane(
            frame,
            chunks[1],
            &local_title,
            &local_entries,
            &app.sftp.local_marked,
            None,
            app.sftp.local_selected,
            true,
            None,
        );
        app.ui_rects.sftp_local_offset = local_offset;
    }

    if has_progress {
        render_transfer_bar(frame, chunks[2], app);
    } else {
        render_selected_entry_bar(frame, chunks[2], app);
    }
}

fn render_sftp_toolbar(
    frame: &mut Frame,
    area: Rect,
    app: &App,
    diff: Option<&PaneDiffSummary>,
    dual_pane: bool,
) {
    let pane_name = match app.sftp.active_pane {
        SftpPane::Local => "Local",
        SftpPane::Remote => "Remote",
    };
    let hidden_label = if app.sftp.show_hidden { "On" } else { "Off" };
    let title = if dual_pane {
        let diff_label = match diff {
            Some(d) => format!(
                "ON (+{}L / +{}R / ≠{})",
                d.local_only, d.remote_only, d.changed
            ),
            None => "Off".to_string(),
        };
        format!(
            " Filter {pane_name} (/)  •  Sort [o]: {}  •  Dotfiles [.]: {hidden_label}  •  Diff [D]: {diff_label} ",
            app.sftp.sort.label()
        )
    } else if area.width >= 96 {
        format!(
            " Filter (/)  •  Sort [o]: {}  •  Dotfiles [.]: {hidden_label}  •  [1] Hosts → f: connect remote ",
            app.sftp.sort.label()
        )
    } else {
        format!(
            " Filter (/)  •  Sort [o]: {}  •  Dotfiles [.]: {hidden_label} ",
            app.sftp.sort.label()
        )
    };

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

    let active_query = app.sftp.active_filter();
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
        Line::from(vec![
            Span::styled(" b", theme::key_badge_style()),
            Span::styled(" bookmarks  ", theme::muted_style()),
            Span::styled("v", theme::key_badge_style()),
            Span::styled(" preview  ", theme::muted_style()),
            Span::styled("e", theme::key_badge_style()),
            Span::styled(" edit  ", theme::muted_style()),
            Span::styled("E", theme::key_badge_style()),
            Span::styled(" $EDITOR  ", theme::muted_style()),
            Span::styled("M", theme::key_badge_style()),
            Span::styled(" chmod  ", theme::muted_style()),
            Span::styled("D", theme::key_badge_style()),
            Span::styled(" diff  ", theme::muted_style()),
            Span::styled("S", theme::key_badge_style()),
            Span::styled(" rsync", theme::muted_style()),
        ])
    } else {
        Line::from(vec![
            Span::styled(" b", theme::key_badge_style()),
            Span::styled(" bookmarks  ", theme::muted_style()),
            Span::styled("v", theme::key_badge_style()),
            Span::styled(" preview  ", theme::muted_style()),
            Span::styled("e", theme::key_badge_style()),
            Span::styled(" edit  ", theme::muted_style()),
            Span::styled("E", theme::key_badge_style()),
            Span::styled(" $EDITOR  ", theme::muted_style()),
            Span::styled("n", theme::key_badge_style()),
            Span::styled(" file  ", theme::muted_style()),
            Span::styled("N", theme::key_badge_style()),
            Span::styled(" dir  ", theme::muted_style()),
            Span::styled("R", theme::key_badge_style()),
            Span::styled(" rename  ", theme::muted_style()),
            Span::styled("d", theme::key_badge_style()),
            Span::styled(" del  ", theme::muted_style()),
            Span::styled("g", theme::key_badge_style()),
            Span::styled(" cd", theme::muted_style()),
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
    diff_map: Option<&HashMap<String, DiffStatus>>,
    selected: usize,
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
    let show_perms = area.width >= 48;
    let show_size = area.width >= 36;

    let mut header_cells = vec![Cell::from(" "), Cell::from("Name")];
    let mut widths = vec![Constraint::Length(2), Constraint::Fill(1)];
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

    let header = Row::new(header_cells).style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = entries
        .iter()
        .map(|e| {
            let is_marked = !e.is_parent && marked.contains(&e.path);
            let diff_status = diff_map.and_then(|m| m.get(&e.path).copied());

            let mark_cell = if is_marked {
                Cell::from("✓").style(
                    Style::default()
                        .fg(theme::accent_green())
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
                    format!("▸ {}/", e.name),
                    Style::default()
                        .fg(theme::accent_blue())
                        .add_modifier(Modifier::BOLD),
                )
            } else if e.is_symlink {
                (
                    format!("↪ {}", e.name),
                    Style::default().fg(theme::accent_teal()),
                )
            } else {
                (
                    format!("  {}", e.name),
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

            let size_str = if e.is_dir {
                "<DIR>".to_string()
            } else {
                format_size(e.size)
            };

            let mod_str = e
                .modified
                .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "—".to_string());

            let mut cells = vec![mark_cell, Cell::from(display_name).style(name_style)];
            if show_size {
                cells.push(Cell::from(size_str).style(theme::muted_style()));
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

    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .row_highlight_style(theme::selected_row_style(active))
        .highlight_symbol(if active { "▸" } else { " " });

    let mut state = TableState::default();
    if !entries.is_empty() {
        state.select(Some(selected.min(entries.len() - 1)));
    }
    frame.render_stateful_widget(table, area, &mut state);
    state.offset()
}

fn render_transfer_bar(frame: &mut Frame, area: Rect, app: &App) {
    if let Some(prog) = &app.sftp.transfer {
        let pct = (prog.ratio() * 100.0) as u16;
        let batch_prefix = if prog.item_count > 1 {
            format!("[{}/{}] ", prog.item_index, prog.item_count)
        } else {
            String::new()
        };
        let label = format!(
            "{batch_prefix}{} {} — {} / {} ({pct}%)  •  {}  •  ETA {}",
            prog.direction.arrow(),
            prog.file_name,
            format_size(prog.transferred),
            format_size(prog.total),
            prog.speed_label(),
            prog.eta_label(),
        );
        let gauge = Gauge::default()
            .block(
                Block::default()
                    .title(" Active Transfer (Ctrl+x to cancel) ")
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
    } else if let Some(busy) = &app.sftp.busy_label {
        let block = Block::default()
            .title(" SFTP Activity ")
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
    let (pane_label, entry) = match app.sftp.active_pane {
        SftpPane::Local => ("Local", app.sftp.selected_local()),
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
        Line::from(vec![
            Span::styled(
                format!(" {pane_label}: "),
                Style::default()
                    .fg(theme::accent_blue())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(&e.path, Style::default().fg(theme::text_primary())),
            Span::styled(
                format!("  •  {size}  •  {}  •  {modified}", e.permissions),
                theme::muted_style(),
            ),
        ])
    } else {
        Line::from(Span::styled(
            format!(" {pane_label}: (empty)"),
            theme::muted_style(),
        ))
    };

    frame.render_widget(Paragraph::new(line), area);
}
