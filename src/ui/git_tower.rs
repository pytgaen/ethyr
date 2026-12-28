use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};

use crate::app::{GitTowerFocus, GitTowerState, GitTowerTab};
use crate::git::{GitBranchInfo, GitFileBadge, compact_rel_age};
use crate::ui::modals::centered_rect;
use crate::ui::text::{truncate_end, truncate_middle, width};
use crate::ui::theme;

/// Hit-test geometry produced when rendering the Git Control Tower modal.
#[derive(Debug, Default, Clone)]
pub struct GitTowerLayoutRect {
    /// Clickable tab pills `[1]..[5]` in the modal header bar.
    pub tabs: Vec<(Rect, GitTowerTab)>,
    /// Clickable filter pill (`[/] filter` / active filter / clear filter).
    pub filter_pill: Rect,
    /// Top pane outer rect (Graph / Branches / Worktrees / Tags / Dirty).
    pub top_pane: Rect,
    /// Current vertical scroll offset of the top pane.
    pub top_offset: usize,
    /// Whether the top pane is a `Table` with a 1-row header (false for Graph).
    pub top_has_header: bool,
    /// Bottom-right Changed Files table outer rect (empty on Dirty tab).
    pub files_table: Rect,
    /// Current vertical scroll offset of the Changed Files table.
    pub files_offset: usize,
}

fn lane_color(col: usize) -> Color {
    match (col / 2) % 6 {
        0 => theme::accent_green(),
        1 => theme::accent_blue(),
        2 => theme::accent_yellow(),
        3 => theme::accent_mauve(),
        4 => theme::accent_teal(),
        _ => theme::accent_red(),
    }
}

/// Convert raw ASCII `git log --graph` prefix (`* | \ /`) into crisp Unicode colored lane spans.
fn graph_lane_spans(
    prefix: &str,
    bg: Color,
    is_head: bool,
    is_boundary: bool,
    side_override: Option<Color>,
) -> Vec<Span<'static>> {
    prefix
        .chars()
        .enumerate()
        .map(|(col, ch)| {
            let base_col = side_override.unwrap_or_else(|| lane_color(col));
            match ch {
                '*' => {
                    if is_boundary {
                        Span::styled(
                            "○",
                            Style::default()
                                .fg(theme::accent_yellow())
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else if is_head {
                        Span::styled(
                            "◉",
                            Style::default()
                                .fg(theme::accent_green())
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        )
                    } else {
                        Span::styled(
                            "●",
                            Style::default()
                                .fg(base_col)
                                .bg(bg)
                                .add_modifier(Modifier::BOLD),
                        )
                    }
                }
                'o' | '-' if is_boundary => Span::styled(
                    "○",
                    Style::default()
                        .fg(theme::accent_yellow())
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ),
                '|' => Span::styled("│", Style::default().fg(base_col).bg(bg)),
                '/' => Span::styled("╱", Style::default().fg(base_col).bg(bg)),
                '\\' => Span::styled("╲", Style::default().fg(base_col).bg(bg)),
                '_' | '-' => Span::styled("─", Style::default().fg(base_col).bg(bg)),
                other => Span::styled(other.to_string(), Style::default().fg(base_col).bg(bg)),
            }
        })
        .collect()
}

/// Render decoration string (`HEAD -> develop, tag: v0.2, origin/main`) as distinct colored pills.
/// Returns `(spans, total_display_width)`.
fn decoration_pills(
    decorations: &str,
    worktree_hint: Option<&str>,
    is_base: bool,
    branches: &[GitBranchInfo],
    bg: Color,
    max_width: usize,
) -> (Vec<Span<'static>>, usize) {
    let mut spans = Vec::new();
    let mut used = 0usize;

    let mut push_pill = |text: String, fg: Color, pill_bg: Color, bold: bool| {
        let w = width(&text);
        if used + w + 1 > max_width {
            return;
        }
        let mut st = Style::default().fg(fg).bg(pill_bg);
        if bold {
            st = st.add_modifier(Modifier::BOLD);
        }
        spans.push(Span::styled(text, st));
        spans.push(Span::styled(" ", Style::default().bg(bg)));
        used += w + 1;
    };

    if is_base {
        push_pill(
            "[BASE]".to_string(),
            theme::bg_surface(),
            theme::accent_mauve(),
            true,
        );
    }

    for raw_tok in decorations.split(',') {
        let tok = raw_tok.trim();
        if tok.is_empty() {
            continue;
        }
        if let Some(br) = tok.strip_prefix("HEAD -> ") {
            push_pill(
                format!("[{}]", truncate_middle(br.trim(), 20)),
                theme::bg_surface(),
                theme::accent_green(),
                true,
            );
        } else if tok == "HEAD" {
            push_pill(
                "[HEAD]".to_string(),
                theme::bg_surface(),
                theme::accent_green(),
                true,
            );
        } else if let Some(tag) = tok.strip_prefix("tag: ") {
            push_pill(
                format!("[# {}]", truncate_middle(tag.trim(), 16)),
                theme::accent_yellow(),
                bg,
                true,
            );
        } else {
            let is_known_remote = branches.iter().any(|b| b.is_remote && b.name == tok);
            let is_known_local = branches.iter().any(|b| !b.is_remote && b.name == tok);
            let treat_as_remote = if is_known_remote {
                true
            } else if is_known_local {
                false
            } else {
                tok.starts_with("origin/") || tok.starts_with("upstream/")
            };
            if treat_as_remote {
                push_pill(
                    format!("[{}]", truncate_middle(tok, 18)),
                    theme::text_muted(),
                    bg,
                    false,
                );
            } else {
                push_pill(
                    format!("[{}]", truncate_middle(tok, 20)),
                    theme::accent_blue(),
                    bg,
                    true,
                );
            }
        }
    }

    if let Some(wt) = worktree_hint {
        push_pill(
            format!("[wt:{}]", truncate_middle(wt, 14)),
            theme::bg_surface(),
            theme::accent_yellow(),
            true,
        );
    }

    (spans, used)
}

/// Standard bi-colored Git ahead/behind indicator relative to `HEAD`.
fn divergence_cell(b: &GitBranchInfo) -> Cell<'static> {
    if b.is_current {
        return Cell::from("● HEAD").style(
            Style::default()
                .fg(theme::accent_green())
                .add_modifier(Modifier::BOLD),
        );
    }
    if b.ahead_head == 0 && b.behind_head == 0 {
        return Cell::from("= same").style(Style::default().fg(theme::accent_teal()));
    }
    if b.merged_into_head && b.ahead_head == 0 {
        let mut spans = vec![Span::styled(
            "✓ merged",
            Style::default().fg(theme::accent_teal()),
        )];
        if b.behind_head > 0 {
            spans.push(Span::styled(
                format!(" ↓{}", b.behind_head),
                Style::default().fg(theme::text_muted()),
            ));
        }
        return Cell::from(Line::from(spans));
    }

    let mut spans = Vec::new();
    if b.ahead_head > 0 {
        spans.push(Span::styled(
            format!("↑{}", b.ahead_head),
            Style::default()
                .fg(theme::accent_green())
                .add_modifier(Modifier::BOLD),
        ));
    }
    if b.behind_head > 0 {
        if !spans.is_empty() {
            spans.push(Span::raw(" "));
        }
        let col = if b.ahead_head > 0 {
            theme::accent_yellow()
        } else {
            theme::text_muted()
        };
        spans.push(Span::styled(
            format!("↓{}", b.behind_head),
            Style::default().fg(col),
        ));
    }
    Cell::from(Line::from(spans))
}

/// `available` leaves out the status line: it says how the actions of this window went.
pub fn render_git_tower_modal(
    frame: &mut Frame,
    available: Rect,
    state: &GitTowerState,
) -> GitTowerLayoutRect {
    let mut layout = GitTowerLayoutRect::default();
    let pct_x = if available.width < 80 { 98 } else { 95 };
    let area = centered_rect(pct_x, available.height, available);
    frame.render_widget(Clear, area);

    let r = &state.radar;
    let loading_tag = if state.loading { " ⟳" } else { "" };
    let base_tag = state
        .base_ref
        .as_deref()
        .map(|b| format!(" • Base: {b}"))
        .unwrap_or_default();
    let wt_count = state.bundle.worktrees.len().max(r.worktree_count);
    let title = format!(
        " Git Control Tower — {} ({} • {} @{} • *{} dirty • {} wt • {} br • {} tags){base_tag}{loading_tag} ",
        r.repo_name,
        state.target.scope_label(),
        r.branch,
        r.head_short,
        r.dirty_count(),
        wt_count,
        r.branch_count,
        r.tag_count,
    );
    let block = Block::default()
        .title(truncate_middle(&title, area.width.saturating_sub(2) as usize).into_owned())
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_mauve()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(10),
            Constraint::Length(1),
        ])
        .split(inner);

    let (tabs, filter_pill) = render_tab_and_filter_bar(frame, chunks[0], state, wt_count);
    layout.tabs = tabs;
    layout.filter_pill = filter_pill;

    if state.tab == GitTowerTab::Dirty {
        layout.top_pane = chunks[1];
        layout.top_has_header = true;
        layout.top_offset = render_dirty_table(frame, chunks[1], state);
    } else {
        // Full-width Top / Bottom split (tig / keifu style):
        // Top = 58% full width for Graph / Branches / Worktrees / Tags
        // Bottom = 42% split into Left (Commit Details or Divergence Mini-Graph) + Right (Changed Files)
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Percentage(58), Constraint::Percentage(42)])
            .split(chunks[1]);

        layout.top_pane = vertical[0];
        layout.top_has_header = state.tab != GitTowerTab::Graph;
        layout.top_offset = render_top_pane(frame, vertical[0], state);

        let bottom = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(48), Constraint::Percentage(52)])
            .split(vertical[1]);

        render_bottom_context_pane(frame, bottom[0], state);
        layout.files_table = bottom[1];
        layout.files_offset = render_changed_files_table(frame, bottom[1], state);
    }

    render_footer(frame, chunks[2], state);
    layout
}

fn render_tab_and_filter_bar(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    wt_count: usize,
) -> (Vec<(Rect, GitTowerTab)>, Rect) {
    let r = &state.radar;
    let tab_pill = |tab: GitTowerTab, text: String| -> Span<'static> {
        if state.tab == tab {
            Span::styled(
                text,
                Style::default()
                    .fg(theme::bg_surface())
                    .bg(theme::accent_mauve())
                    .add_modifier(Modifier::BOLD),
            )
        } else {
            Span::styled(text, theme::muted_style())
        }
    };

    let compact_tabs = area.width < 82;
    let tab_items = if compact_tabs {
        [
            (GitTowerTab::Graph, "[1]Gr".to_string()),
            (
                GitTowerTab::Branches,
                format!("[2]Br({})", state.bundle.branches.len().max(r.branch_count)),
            ),
            (GitTowerTab::Worktrees, format!("[3]Wt({wt_count})")),
            (
                GitTowerTab::Tags,
                format!("[4]Tg({})", state.bundle.tags.len().max(r.tag_count)),
            ),
            (GitTowerTab::Dirty, format!("[5]*{}", r.dirty_count())),
        ]
    } else {
        [
            (
                GitTowerTab::Graph,
                format!("[1] {}", GitTowerTab::Graph.label()),
            ),
            (
                GitTowerTab::Branches,
                format!(
                    "[2] {} ({})",
                    GitTowerTab::Branches.label(),
                    state.bundle.branches.len().max(r.branch_count)
                ),
            ),
            (
                GitTowerTab::Worktrees,
                format!("[3] {} ({})", GitTowerTab::Worktrees.label(), wt_count),
            ),
            (
                GitTowerTab::Tags,
                format!(
                    "[4] {} ({})",
                    GitTowerTab::Tags.label(),
                    state.bundle.tags.len().max(r.tag_count)
                ),
            ),
            (
                GitTowerTab::Dirty,
                format!("[5] {} (*{})", GitTowerTab::Dirty.label(), r.dirty_count()),
            ),
        ]
    };

    let mut x = area.x;
    let mut spans = Vec::new();
    let mut tab_rects = Vec::with_capacity(tab_items.len());

    spans.push(Span::raw(" "));
    x = x.saturating_add(1);

    for (idx, (tab, label)) in tab_items.into_iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw(" "));
            x = x.saturating_add(1);
        }
        let text = format!(" {label} ");
        let w = width(&text) as u16;
        let rect = Rect {
            x,
            y: area.y,
            width: w,
            height: 1,
        }
        .intersection(area);
        tab_rects.push((rect, tab));
        x = x.saturating_add(w);
        spans.push(tab_pill(tab, text));
    }

    if let Some(base) = &state.base_ref {
        let base_txt = format!("  [Base: {base}]");
        x = x.saturating_add(width(&base_txt) as u16);
        spans.push(Span::styled(
            base_txt,
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD),
        ));
    }

    // Filter pill on the right
    spans.push(Span::raw("   "));
    x = x.saturating_add(3);
    let (filter_txt, filter_style) = if state.filter_active {
        (
            format!(" / {}▌ ", state.filter),
            Style::default()
                .fg(theme::bg_surface())
                .bg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD),
        )
    } else if !state.filter.is_empty() {
        (
            format!(" Filter: {} (Esc clear) ", state.filter),
            Style::default()
                .fg(theme::accent_yellow())
                .bg(theme::bg_highlight()),
        )
    } else {
        ("[/] filter".to_string(), theme::muted_style())
    };
    let filter_w = width(&filter_txt) as u16;
    let filter_rect = Rect {
        x,
        y: area.y,
        width: filter_w,
        height: 1,
    }
    .intersection(area);
    spans.push(Span::styled(filter_txt, filter_style));

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    (tab_rects, filter_rect)
}

fn render_top_pane(frame: &mut Frame, area: Rect, state: &GitTowerState) -> usize {
    match state.tab {
        GitTowerTab::Graph => render_graph_pane(frame, area, state),
        GitTowerTab::Branches => render_branches_table(frame, area, state),
        GitTowerTab::Worktrees => render_worktrees_table(frame, area, state),
        GitTowerTab::Tags => render_tags_table(frame, area, state),
        GitTowerTab::Dirty => render_dirty_table(frame, area, state),
    }
}

fn render_graph_pane(frame: &mut Frame, area: Rect, state: &GitTowerState) -> usize {
    let focused = state.focus == GitTowerFocus::Left;
    let scope = if state.graph_all_branches {
        "all branches — 'a': current only"
    } else {
        "current branch — 'a': all branches"
    };
    let block = Block::default()
        .title(format!(" Commit Graph ({scope}) "))
        .title_style(if focused {
            theme::title_style()
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(focused));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let vis = state.visible_graph_indices();
    if vis.is_empty() {
        let msg = if state.loading {
            "  Loading commit graph…"
        } else if !state.filter.is_empty() {
            "  No commits match the active filter."
        } else {
            "  No commits yet."
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, theme::muted_style()))),
            inner,
        );
        return 0;
    }

    let visible_rows = inner.height as usize;
    let w = inner.width as usize;
    let sel = state.selected.min(vis.len().saturating_sub(1));
    let start = if sel >= visible_rows {
        sel + 1 - visible_rows
    } else {
        0
    };
    let end = (start + visible_rows).min(vis.len());

    // Fixed right columns: Age (4) + Author (11) + SHA (7) + spacing = 26 cols
    let show_author = w >= 78;
    let right_cols_w = if show_author { 26 } else { 14 };

    let rows: Vec<Line> = vis[start..end]
        .iter()
        .enumerate()
        .filter_map(|(off, &idx)| {
            let g = state.bundle.graph.get(idx)?;
            let is_sel = start + off == sel;
            let bg = if is_sel {
                theme::bg_highlight()
            } else {
                theme::bg_surface()
            };
            let is_head = g.decorations.contains("HEAD");
            let is_base = g
                .sha
                .as_deref()
                .is_some_and(|s| state.base_ref.as_deref() == Some(s));

            let mut spans = vec![Span::styled(
                if is_sel { "▸ " } else { "  " },
                Style::default()
                    .fg(theme::accent_yellow())
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            )];
            let mut used = 2usize;

            // Colored Unicode lanes (skip graph lanes if filtered to flat commits)
            if state.filter.is_empty() {
                spans.extend(graph_lane_spans(&g.graph_prefix, bg, is_head, false, None));
                used += width(&g.graph_prefix);
            } else {
                spans.push(Span::styled(
                    if is_head { "◉ " } else { "● " },
                    Style::default()
                        .fg(if is_head {
                            theme::accent_green()
                        } else {
                            theme::accent_blue()
                        })
                        .bg(bg)
                        .add_modifier(Modifier::BOLD),
                ));
                used += 2;
            }

            if g.sha.is_none() {
                // Graph connector line — pad full width cleanly.
                let pad = w.saturating_sub(used);
                if pad > 0 {
                    spans.push(Span::styled(" ".repeat(pad), Style::default().bg(bg)));
                }
                return Some(Line::from(spans));
            }

            // Decoration pills (branch / tag / wt / BASE)
            let max_dec = w.saturating_sub(used + right_cols_w + 18);
            let (dec_spans, dec_w) = decoration_pills(
                &g.decorations,
                g.worktree_hint.as_deref(),
                is_base,
                &state.bundle.branches,
                bg,
                max_dec,
            );
            spans.extend(dec_spans);
            used += dec_w;

            // Subject fills remaining space before right-aligned Age / Author / SHA
            let subj_room = w.saturating_sub(used + right_cols_w + 1);
            let subj = truncate_end(&g.subject, subj_room).into_owned();
            let subj_w = width(&subj);
            spans.push(Span::styled(
                subj,
                Style::default()
                    .fg(if is_sel {
                        theme::accent_yellow()
                    } else {
                        theme::text_primary()
                    })
                    .bg(bg)
                    .add_modifier(if is_sel || is_head {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ));
            used += subj_w;

            let gap = w.saturating_sub(used + right_cols_w);
            if gap > 0 {
                spans.push(Span::styled(" ".repeat(gap), Style::default().bg(bg)));
            }

            let age = compact_rel_age(&g.rel_date);
            spans.push(Span::styled(
                format!("{:>4} ", truncate_end(&age, 4)),
                Style::default().fg(theme::accent_teal()).bg(bg),
            ));
            if show_author {
                let auth = truncate_end(&g.author, 10);
                let apad = 10usize.saturating_sub(width(&auth));
                spans.push(Span::styled(
                    format!(" {auth}{} ", " ".repeat(apad)),
                    Style::default().fg(theme::text_muted()).bg(bg),
                ));
            }
            let sha = g.sha.as_deref().unwrap_or("");
            spans.push(Span::styled(
                format!("{:>7} ", truncate_end(sha, 7)),
                Style::default()
                    .fg(if is_base {
                        theme::accent_mauve()
                    } else {
                        theme::accent_yellow()
                    })
                    .bg(bg),
            ));

            Some(Line::from(spans))
        })
        .collect();

    frame.render_widget(Paragraph::new(rows), inner);
    start
}

fn render_branches_table(frame: &mut Frame, area: Rect, state: &GitTowerState) -> usize {
    let focused = state.focus == GitTowerFocus::Left;
    let block = Block::default()
        .title(" Branches (Tree & Divergence vs HEAD — n: new • c: checkout • d: del) ")
        .title_style(if focused {
            theme::title_style()
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(focused));

    let vis = state.visible_branch_indices();
    if vis.is_empty() {
        let msg = if state.loading {
            "  Loading branches…"
        } else if !state.filter.is_empty() {
            "  No branches match the active filter."
        } else {
            "  No branches found."
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, theme::muted_style()))).block(block),
            area,
        );
        return 0;
    }

    let header = Row::new([
        Cell::from("Tree / Branch"),
        Cell::from("↑Ahead ↓Behind"),
        Cell::from("Age"),
        Cell::from("SHA"),
        Cell::from("Last Commit"),
    ])
    .style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = vis
        .iter()
        .filter_map(|&idx| {
            let b = state.bundle.branches.get(idx)?;
            let is_base = state.base_ref.as_deref() == Some(b.name.as_str());

            let mut name_spans = Vec::new();
            if state.filter.is_empty() && !b.tree_prefix.is_empty() {
                name_spans.push(Span::styled(
                    b.tree_prefix.clone(),
                    Style::default().fg(theme::accent_teal()),
                ));
            }
            if b.is_current {
                name_spans.push(Span::styled(
                    "◉ ",
                    Style::default()
                        .fg(theme::accent_green())
                        .add_modifier(Modifier::BOLD),
                ));
            } else if b.worktree_path.is_some() {
                name_spans.push(Span::styled(
                    "wt ",
                    Style::default()
                        .fg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD),
                ));
            } else if b.is_remote {
                name_spans.push(Span::styled("○ ", Style::default().fg(theme::text_muted())));
            } else if b.merged_into_head {
                name_spans.push(Span::styled(
                    "✓ ",
                    Style::default().fg(theme::accent_teal()),
                ));
            } else {
                name_spans.push(Span::styled(
                    "● ",
                    Style::default().fg(theme::accent_blue()),
                ));
            }

            let name_col = if b.is_current {
                theme::accent_green()
            } else if is_base {
                theme::accent_mauve()
            } else if b.is_remote {
                theme::text_muted()
            } else {
                theme::accent_blue()
            };
            name_spans.push(Span::styled(
                b.name.clone(),
                Style::default()
                    .fg(name_col)
                    .add_modifier(if b.is_current || is_base {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
            ));
            if is_base {
                name_spans.push(Span::styled(
                    " [BASE]",
                    Style::default()
                        .fg(theme::accent_mauve())
                        .add_modifier(Modifier::BOLD),
                ));
            }

            let age = compact_rel_age(&b.rel_date);
            Some(Row::new([
                Cell::from(Line::from(name_spans)),
                divergence_cell(b),
                Cell::from(age).style(Style::default().fg(theme::accent_teal())),
                Cell::from(b.sha.clone()).style(Style::default().fg(theme::accent_yellow())),
                Cell::from(b.subject.clone()).style(Style::default().fg(theme::text_primary())),
            ]))
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Fill(3),
            Constraint::Length(14),
            Constraint::Length(5),
            Constraint::Length(8),
            Constraint::Fill(4),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(
        Style::default()
            .bg(theme::bg_highlight())
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol(if focused { "▸ " } else { "  " });

    let mut ts = TableState::default();
    ts.select(Some(state.selected.min(vis.len().saturating_sub(1))));
    frame.render_stateful_widget(table, area, &mut ts);
    ts.offset()
}

fn render_worktrees_table(frame: &mut Frame, area: Rect, state: &GitTowerState) -> usize {
    let focused = state.focus == GitTowerFocus::Left;
    let block = Block::default()
        .title(" Worktrees (Enter: jump • =: dual-pane diff • d: remove) ")
        .title_style(if focused {
            theme::title_style()
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(focused));

    let vis = state.visible_worktree_indices();
    if vis.is_empty() {
        let msg = if state.loading {
            "  Loading worktrees…"
        } else {
            "  No worktrees found."
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, theme::muted_style()))).block(block),
            area,
        );
        return 0;
    }

    let header = Row::new([
        Cell::from("Branch"),
        Cell::from("Status"),
        Cell::from("SHA"),
        Cell::from("Path"),
    ])
    .style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = vis
        .iter()
        .filter_map(|&idx| {
            let wt = state.bundle.worktrees.get(idx)?;
            let br_label = if wt.is_current {
                format!("◉ {}", wt.branch)
            } else {
                format!("● {}", wt.branch)
            };
            let br_style = Style::default()
                .fg(if wt.is_current {
                    theme::accent_green()
                } else {
                    theme::accent_blue()
                })
                .add_modifier(Modifier::BOLD);
            let status_cell = match wt.dirty_count {
                Some(0) => Cell::from("✓ clean").style(Style::default().fg(theme::accent_green())),
                Some(n) => Cell::from(format!("*{n} dirty")).style(
                    Style::default()
                        .fg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD),
                ),
                None => Cell::from("-").style(theme::muted_style()),
            };
            Some(Row::new([
                Cell::from(br_label).style(br_style),
                status_cell,
                Cell::from(wt.head_short.clone()).style(Style::default().fg(theme::accent_teal())),
                Cell::from(wt.path.clone()).style(Style::default().fg(theme::text_primary())),
            ]))
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Fill(2),
            Constraint::Length(12),
            Constraint::Length(8),
            Constraint::Fill(4),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(
        Style::default()
            .bg(theme::bg_highlight())
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol(if focused { "▸ " } else { "  " });

    let mut ts = TableState::default();
    ts.select(Some(state.selected.min(vis.len().saturating_sub(1))));
    frame.render_stateful_widget(table, area, &mut ts);
    ts.offset()
}

fn render_tags_table(frame: &mut Frame, area: Rect, state: &GitTowerState) -> usize {
    let focused = state.focus == GitTowerFocus::Left;
    let block = Block::default()
        .title(" Tags & Checkpoints [CP] (K: new checkpoint • R: restore file • d: del CP) ")
        .title_style(if focused {
            theme::title_style()
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(focused));

    let vis = state.visible_tag_indices();
    if vis.is_empty() {
        let msg = if state.loading {
            "  Loading tags & checkpoints…"
        } else {
            "  No tags or checkpoints yet — press 'K' to save a checkpoint."
        };
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(msg, theme::muted_style()))).block(block),
            area,
        );
        return 0;
    }

    let header = Row::new([
        Cell::from("Kind"),
        Cell::from("Name"),
        Cell::from("SHA"),
        Cell::from("Date"),
        Cell::from("Message"),
    ])
    .style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = vis
        .iter()
        .filter_map(|&idx| {
            let t = state.bundle.tags.get(idx)?;
            let ref_key = if t.is_checkpoint {
                t.full_ref.as_str()
            } else {
                t.name.as_str()
            };
            let is_base = state.base_ref.as_deref() == Some(ref_key);
            let kind_cell = if t.is_checkpoint {
                Cell::from("[CP]").style(
                    Style::default()
                        .fg(theme::accent_mauve())
                        .add_modifier(Modifier::BOLD),
                )
            } else {
                Cell::from("[tag]").style(Style::default().fg(theme::accent_yellow()))
            };
            let name_txt = if is_base {
                format!("{} [BASE]", t.name)
            } else {
                t.name.clone()
            };
            Some(Row::new([
                kind_cell,
                Cell::from(name_txt).style(
                    Style::default()
                        .fg(if is_base || t.is_checkpoint {
                            theme::accent_mauve()
                        } else {
                            theme::accent_yellow()
                        })
                        .add_modifier(Modifier::BOLD),
                ),
                Cell::from(t.sha.clone()).style(Style::default().fg(theme::accent_teal())),
                Cell::from(compact_rel_age(&t.date)).style(theme::muted_style()),
                Cell::from(t.subject.clone()).style(Style::default().fg(theme::text_primary())),
            ]))
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(6),
            Constraint::Fill(2),
            Constraint::Length(8),
            Constraint::Length(11),
            Constraint::Fill(4),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(
        Style::default()
            .bg(theme::bg_highlight())
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol(if focused { "▸ " } else { "  " });

    let mut ts = TableState::default();
    ts.select(Some(state.selected.min(vis.len().saturating_sub(1))));
    frame.render_stateful_widget(table, area, &mut ts);
    ts.offset()
}

fn render_bottom_context_pane(frame: &mut Frame, area: Rect, state: &GitTowerState) {
    let d = &state.ref_diff;

    if let Some(meta) = &d.commit_meta {
        let block = Block::default()
            .title(format!(" Commit Details ({}) ", meta.sha))
            .title_style(theme::muted_style())
            .borders(Borders::ALL)
            .border_style(theme::border_style(false));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!(" {} ", meta.sha),
                Style::default()
                    .fg(theme::accent_yellow())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("• ", theme::muted_style()),
            Span::styled(
                meta.author.clone(),
                Style::default().fg(theme::accent_blue()),
            ),
            Span::styled(
                format!(" • {}", meta.rel_date),
                Style::default().fg(theme::accent_teal()),
            ),
        ])];
        if !meta.decorations.is_empty() {
            lines.push(Line::from(vec![
                Span::styled(" Refs: ", theme::muted_style()),
                Span::styled(
                    meta.decorations.clone(),
                    Style::default()
                        .fg(theme::accent_green())
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
        }
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            format!(" {}", meta.subject),
            Style::default()
                .fg(theme::text_primary())
                .add_modifier(Modifier::BOLD),
        )));
        for body_line in meta.body.iter().take(6) {
            lines.push(Line::from(Span::styled(
                format!(" {body_line}"),
                theme::muted_style(),
            )));
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }

    // Mini-Graph of divergence (`left...right` with merge-base boundary `○`)
    let title = if d.label.is_empty() {
        " Divergence Mini-Graph ".to_string()
    } else {
        format!(" Mini-Graph: {} ", d.label)
    };
    let block = Block::default()
        .title(truncate_middle(&title, area.width.saturating_sub(2) as usize).into_owned())
        .title_style(theme::muted_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(false));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if d.loading {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  Loading divergence mini-graph…",
                theme::muted_style(),
            ))),
            inner,
        );
        return;
    }
    if d.mini_graph.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  Branches point to the same commit (no divergence).",
                Style::default().fg(theme::accent_teal()),
            ))),
            inner,
        );
        return;
    }

    let w = inner.width as usize;
    let max_lines = inner.height as usize;
    let bg = theme::bg_surface();
    let lines: Vec<Line> = d
        .mini_graph
        .iter()
        .take(max_lines)
        .map(|m| {
            let is_boundary = m.side == '-';
            let side_col = match m.side {
                '<' => Some(theme::accent_green()),
                '>' => Some(theme::accent_blue()),
                '-' => Some(theme::accent_yellow()),
                _ => None,
            };
            let mut spans = vec![Span::raw(" ")];
            spans.extend(graph_lane_spans(
                &m.graph_prefix,
                bg,
                m.decorations.contains("HEAD"),
                is_boundary,
                side_col,
            ));
            let mut used = 1 + width(&m.graph_prefix);
            if let Some(sha) = &m.sha {
                spans.push(Span::styled(
                    format!("{sha} "),
                    Style::default()
                        .fg(if is_boundary {
                            theme::accent_yellow()
                        } else {
                            side_col.unwrap_or(theme::accent_yellow())
                        })
                        .add_modifier(Modifier::BOLD),
                ));
                used += width(sha) + 1;
                if is_boundary {
                    let mb = "(merge-base) ";
                    spans.push(Span::styled(
                        mb,
                        Style::default()
                            .fg(theme::accent_yellow())
                            .add_modifier(Modifier::BOLD),
                    ));
                    used += width(mb);
                } else if !m.decorations.is_empty() {
                    let (dec_spans, dec_w) = decoration_pills(
                        &m.decorations,
                        None,
                        false,
                        &state.bundle.branches,
                        bg,
                        w.saturating_sub(used + 12),
                    );
                    spans.extend(dec_spans);
                    used += dec_w;
                }
                let age = compact_rel_age(&m.rel_date);
                let age_w = if age.is_empty() { 0 } else { width(&age) + 2 };
                let room = w.saturating_sub(used + age_w);
                spans.push(Span::styled(
                    truncate_end(&m.subject, room).into_owned(),
                    Style::default().fg(if is_boundary {
                        theme::text_muted()
                    } else {
                        theme::text_primary()
                    }),
                ));
                if !age.is_empty() && room > 4 {
                    spans.push(Span::styled(
                        format!("  {age}"),
                        Style::default().fg(theme::accent_teal()),
                    ));
                }
            }
            Line::from(spans)
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_changed_files_table(frame: &mut Frame, area: Rect, state: &GitTowerState) -> usize {
    let focused = state.focus == GitTowerFocus::Files;
    let d = &state.ref_diff;
    let title = if d.loading {
        format!(" Compare: {} ⟳ ", d.label)
    } else if d.label.is_empty() {
        " Changed Files (Tab to focus • F diff) ".to_string()
    } else {
        format!(
            " Compare: {} ({} files — Tab/F diff) ",
            d.label,
            d.files.len()
        )
    };
    let block = Block::default()
        .title(truncate_middle(&title, area.width.saturating_sub(2) as usize).into_owned())
        .title_style(if focused {
            theme::title_style()
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(focused));

    if let Some(err) = &d.error {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!("  {err}"),
                Style::default().fg(theme::accent_red()),
            )))
            .block(block),
            area,
        );
        return 0;
    }
    if d.loading {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  Computing changed files…",
                theme::muted_style(),
            )))
            .block(block),
            area,
        );
        return 0;
    }
    if d.files.is_empty() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  No file differences for this selection.",
                theme::muted_style(),
            )))
            .block(block),
            area,
        );
        return 0;
    }

    let rows: Vec<Row> = d
        .files
        .iter()
        .map(|f| {
            let st_col = match f.status {
                'A' => theme::accent_green(),
                'D' => theme::accent_red(),
                'R' | 'C' => theme::accent_mauve(),
                _ => theme::accent_yellow(),
            };
            let stats = match (f.added, f.removed) {
                (Some(a), Some(r)) => format!("+{a}/-{r}"),
                _ => String::new(),
            };
            let warn = if f.sensitive { "⚠" } else { "" };
            Row::new([
                Cell::from(f.status.to_string())
                    .style(Style::default().fg(st_col).add_modifier(Modifier::BOLD)),
                Cell::from(f.rel_path.clone()).style(Style::default().fg(theme::text_primary())),
                Cell::from(stats).style(Style::default().fg(theme::accent_teal())),
                Cell::from(warn).style(
                    Style::default()
                        .fg(theme::accent_red())
                        .add_modifier(Modifier::BOLD),
                ),
            ])
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(2),
            Constraint::Fill(1),
            Constraint::Length(12),
            Constraint::Length(2),
        ],
    )
    .block(block)
    .row_highlight_style(
        Style::default()
            .bg(if focused {
                theme::bg_highlight()
            } else {
                theme::bg_surface()
            })
            .fg(theme::accent_yellow())
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol(if focused { "▸ " } else { "· " });

    let mut ts = TableState::default();
    ts.select(Some(
        state.file_selected.min(d.files.len().saturating_sub(1)),
    ));
    frame.render_stateful_widget(table, area, &mut ts);
    ts.offset()
}

fn render_dirty_table(frame: &mut Frame, area: Rect, state: &GitTowerState) -> usize {
    let block = Block::default()
        .title(" Working Tree — AI Review (Enter/F: diff HEAD • e: edit • s: stage • u: revert • p: panelize) ")
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true));

    let vis = state.visible_dirty_indices();
    if vis.is_empty() {
        let msg = if !state.filter.is_empty() {
            "  No dirty files match the active filter."
        } else {
            "  ✓ Working tree is clean — no uncommitted changes."
        };
        frame.render_widget(
            Paragraph::new(vec![
                Line::raw(""),
                Line::from(Span::styled(
                    msg,
                    Style::default().fg(theme::accent_green()),
                )),
                Line::from(Span::styled(
                    "  Press 1: Graph  2: Branches  3: Worktrees  4: Tags/CP  Esc: close",
                    theme::muted_style(),
                )),
            ])
            .block(block),
            area,
        );
        return 0;
    }

    let header = Row::new([
        Cell::from("St"),
        Cell::from("Idx"),
        Cell::from("File"),
        Cell::from("Changes"),
        Cell::from("Alert"),
    ])
    .style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    );

    let rows: Vec<Row> = vis
        .iter()
        .filter_map(|&idx| {
            let f = state.radar.dirty_files.get(idx)?;
            let badge_col = match f.badge {
                GitFileBadge::Modified | GitFileBadge::DirDirty => theme::accent_yellow(),
                GitFileBadge::Added => theme::accent_green(),
                GitFileBadge::Untracked => theme::accent_teal(),
                GitFileBadge::Deleted | GitFileBadge::Conflicted => theme::accent_red(),
                GitFileBadge::Renamed => theme::accent_mauve(),
            };
            let stats = match (f.added_lines, f.removed_lines) {
                (Some(a), Some(d)) => format!("+{a}/-{d}"),
                _ => String::new(),
            };
            Some(Row::new([
                Cell::from(f.badge.symbol())
                    .style(Style::default().fg(badge_col).add_modifier(Modifier::BOLD)),
                Cell::from(if f.staged { "[S]" } else { "" })
                    .style(Style::default().fg(theme::accent_green())),
                Cell::from(f.rel_path.clone()).style(Style::default().fg(theme::text_primary())),
                Cell::from(stats).style(Style::default().fg(theme::accent_teal())),
                Cell::from(if f.sensitive { "⚠ SENSITIVE" } else { "" }).style(
                    Style::default()
                        .fg(theme::accent_red())
                        .add_modifier(Modifier::BOLD),
                ),
            ]))
        })
        .collect();

    let table = Table::new(
        rows,
        [
            Constraint::Length(3),
            Constraint::Length(4),
            Constraint::Fill(1),
            Constraint::Length(12),
            Constraint::Length(12),
        ],
    )
    .header(header)
    .block(block)
    .row_highlight_style(
        Style::default()
            .bg(theme::bg_highlight())
            .add_modifier(Modifier::BOLD),
    )
    .highlight_symbol("▸ ");

    let mut ts = TableState::default();
    ts.select(Some(state.selected.min(vis.len().saturating_sub(1))));
    frame.render_stateful_widget(table, area, &mut ts);
    ts.offset()
}

fn render_footer(frame: &mut Frame, area: Rect, state: &GitTowerState) {
    let footer = if state.filter_active {
        Line::from(vec![
            Span::styled(" Type", theme::key_badge_style()),
            Span::styled(" filter  ", theme::muted_style()),
            Span::styled("Enter", theme::key_badge_style()),
            Span::styled(" lock filter  ", theme::muted_style()),
            Span::styled("Ctrl+U", theme::key_badge_style()),
            Span::styled(" clear  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" exit filter", theme::muted_style()),
        ])
    } else {
        match state.tab {
            GitTowerTab::Graph => Line::from(vec![
                Span::styled(" 1-5", theme::key_badge_style()),
                Span::styled(" tabs  ", theme::muted_style()),
                Span::styled("/", theme::key_badge_style()),
                Span::styled(" filter  ", theme::muted_style()),
                Span::styled("f", theme::key_badge_style()),
                Span::styled(" fetch  ", theme::muted_style()),
                Span::styled("P", theme::key_badge_style()),
                Span::styled(" pull ff  ", theme::muted_style()),
                Span::styled("F5", theme::key_badge_style()),
                Span::styled(" refresh  ", theme::muted_style()),
                Span::styled("F", theme::key_badge_style()),
                Span::styled(" diff  ", theme::muted_style()),
                Span::styled("b/B", theme::key_badge_style()),
                Span::styled(" base  ", theme::muted_style()),
                Span::styled("K", theme::key_badge_style()),
                Span::styled(" cp  ", theme::muted_style()),
                Span::styled("Esc", theme::key_badge_style()),
                Span::styled(" close", theme::muted_style()),
            ]),
            GitTowerTab::Branches => Line::from(vec![
                Span::styled(" 1-5", theme::key_badge_style()),
                Span::styled(" tabs  ", theme::muted_style()),
                Span::styled("c", theme::key_badge_style()),
                Span::styled(" switch  ", theme::muted_style()),
                Span::styled("f", theme::key_badge_style()),
                Span::styled(" fetch  ", theme::muted_style()),
                Span::styled("P", theme::key_badge_style()),
                Span::styled(" pull ff  ", theme::muted_style()),
                Span::styled("n", theme::key_badge_style()),
                Span::styled(" new  ", theme::muted_style()),
                Span::styled("d", theme::key_badge_style()),
                Span::styled(" del  ", theme::muted_style()),
                Span::styled("F5", theme::key_badge_style()),
                Span::styled(" refresh  ", theme::muted_style()),
                Span::styled("F", theme::key_badge_style()),
                Span::styled(" diff  ", theme::muted_style()),
                Span::styled("Esc", theme::key_badge_style()),
                Span::styled(" close", theme::muted_style()),
            ]),
            GitTowerTab::Worktrees => Line::from(vec![
                Span::styled(" 1-5", theme::key_badge_style()),
                Span::styled(" tabs  ", theme::muted_style()),
                Span::styled("Enter", theme::key_badge_style()),
                Span::styled(" jump  ", theme::muted_style()),
                Span::styled("=", theme::key_badge_style()),
                Span::styled(" dual-pane  ", theme::muted_style()),
                Span::styled("d", theme::key_badge_style()),
                Span::styled(" remove  ", theme::muted_style()),
                Span::styled("f/P", theme::key_badge_style()),
                Span::styled(" fetch/pull  ", theme::muted_style()),
                Span::styled("F5", theme::key_badge_style()),
                Span::styled(" refresh  ", theme::muted_style()),
                Span::styled("Esc", theme::key_badge_style()),
                Span::styled(" close", theme::muted_style()),
            ]),
            GitTowerTab::Tags => Line::from(vec![
                Span::styled(" 1-5", theme::key_badge_style()),
                Span::styled(" tabs  ", theme::muted_style()),
                Span::styled("/", theme::key_badge_style()),
                Span::styled(" filter  ", theme::muted_style()),
                Span::styled("K", theme::key_badge_style()),
                Span::styled(" +cp  ", theme::muted_style()),
                Span::styled("R", theme::key_badge_style()),
                Span::styled(" restore  ", theme::muted_style()),
                Span::styled("d", theme::key_badge_style()),
                Span::styled(" del cp  ", theme::muted_style()),
                Span::styled("f", theme::key_badge_style()),
                Span::styled(" fetch  ", theme::muted_style()),
                Span::styled("F5", theme::key_badge_style()),
                Span::styled(" refresh  ", theme::muted_style()),
                Span::styled("Esc", theme::key_badge_style()),
                Span::styled(" close", theme::muted_style()),
            ]),
            GitTowerTab::Dirty => Line::from(vec![
                Span::styled(" 1-5", theme::key_badge_style()),
                Span::styled(" tabs  ", theme::muted_style()),
                Span::styled("Enter/F", theme::key_badge_style()),
                Span::styled(" diff  ", theme::muted_style()),
                Span::styled("e", theme::key_badge_style()),
                Span::styled(" edit  ", theme::muted_style()),
                Span::styled("s/Space", theme::key_badge_style()),
                Span::styled(" stage  ", theme::muted_style()),
                Span::styled("u", theme::key_badge_style()),
                Span::styled(" revert  ", theme::muted_style()),
                Span::styled("f/P", theme::key_badge_style()),
                Span::styled(" fetch/pull  ", theme::muted_style()),
                Span::styled("F5", theme::key_badge_style()),
                Span::styled(" refresh  ", theme::muted_style()),
                Span::styled("Esc", theme::key_badge_style()),
                Span::styled(" close", theme::muted_style()),
            ]),
        }
    };
    frame.render_widget(Paragraph::new(footer), area);
}
