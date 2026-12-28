use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Clear, Padding, Paragraph, Row, Table, TableState, Wrap};

use crate::app::{GitTowerFocus, GitTowerState, GitTowerTab};
use crate::git::{
    CompareKind, GitBranchInfo, GitFileBadge, LaneColor, LaneRow, RemoteState, compact_rel_age,
};
use crate::ui::text::{truncate_end, truncate_middle, width};
use crate::ui::{theme, window_keys};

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
    /// The list that was scrolled to `top_offset`.
    pub top_tab: Option<GitTowerTab>,
    /// Whether the top pane is a `Table` with a 1-row header (false for Graph).
    pub top_has_header: bool,
    /// The row of the top pane that is a title between two groups.
    pub top_divider: Option<usize>,
    /// Bottom-right Changed Files table outer rect (empty on Dirty tab).
    pub files_table: Rect,
    /// Current vertical scroll offset of the Changed Files table.
    pub files_offset: usize,
}

/// The first row to show. A list only scrolls when the selection leaves the screen, so that a click
/// does not move it. A selection that comes from far away is shown in the middle.
fn first_row(previous: Option<usize>, selected: usize, rows: usize, height: usize) -> usize {
    let height = height.max(1);
    let last = rows.saturating_sub(height);
    let before = previous.unwrap_or(0).min(last);
    let below = (selected + 1).saturating_sub(height);
    let nearest = before.clamp(below, selected);
    let is_far = match previous {
        Some(_) => before.abs_diff(nearest) > height,
        None => before != nearest,
    };
    let first = if is_far {
        selected.saturating_sub(height / 2)
    } else {
        nearest
    };
    first.min(last)
}

fn render_scrolled_table(
    frame: &mut Frame,
    area: Rect,
    table: Table,
    selected: usize,
    rows: usize,
    previous: Option<usize>,
    has_header: bool,
) -> usize {
    let around = 2 + u16::from(has_header);
    let height = area.height.saturating_sub(around) as usize;
    let first = first_row(previous, selected, rows, height);
    let mut scroll = TableState::default().with_offset(first);
    scroll.select(Some(selected));
    frame.render_stateful_widget(table, area, &mut scroll);
    scroll.offset()
}

/// Red is for errors, and yellow for `develop`: neither `main` nor any other branch has them.
fn lane_color(color: LaneColor) -> Color {
    match color {
        LaneColor::Main => theme::accent_blue(),
        LaneColor::Develop => theme::accent_yellow(),
        LaneColor::Other(n) => match n % 3 {
            0 => theme::accent_mauve(),
            1 => theme::accent_teal(),
            _ => theme::accent_green(),
        },
    }
}

/// The lanes of one row and a space, in at most `max_width` columns. The commit stays visible even
/// when its lane does not fit.
fn lane_spans(
    row: &LaneRow,
    color: impl Fn(LaneColor) -> Color,
    bg: Color,
    is_head: bool,
    max_width: usize,
) -> (Vec<Span<'static>>, usize) {
    let mut cells = row.cells.clone();
    if is_head {
        cells[row.dot].0 = '◉';
    }
    let max_width = max_width.max(2);
    if cells.len() > max_width {
        let last = if row.dot + 1 >= max_width {
            cells[row.dot]
        } else {
            ('…', cells[max_width - 1].1)
        };
        cells.truncate(max_width - 1);
        cells.push(last);
    }
    let dot = row.dot.min(max_width - 1);
    let used = cells.len() + 1;
    let mut spans: Vec<Span> = cells
        .into_iter()
        .enumerate()
        .map(|(col, (drawn, lane))| {
            let mut style = Style::default().fg(color(lane)).bg(bg);
            if col == dot {
                style = style.add_modifier(Modifier::BOLD);
            }
            Span::styled(drawn.to_string(), style)
        })
        .collect();
    spans.push(Span::styled(" ", Style::default().bg(bg)));
    (spans, used)
}

/// Render decoration string (`HEAD -> develop, tag: v0.2, origin/main`) as distinct colored pills.
/// `[main ≡]` is on the same commit here and on the remote.
/// Returns `(spans, total_display_width)`.
fn decoration_pills(
    decorations: &str,
    lane: Color,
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

    let is_remote = |name: &str| match branches.iter().find(|b| b.name == name) {
        Some(branch) => branch.is_remote,
        None => name.starts_with("origin/") || name.starts_with("upstream/"),
    };
    let tokens: Vec<&str> = decorations
        .split(',')
        .map(str::trim)
        .filter(|token| !token.is_empty() && !token.ends_with("/HEAD"))
        .collect();
    let local_name = |token: &str| -> Option<String> {
        let name = token.strip_prefix("HEAD -> ").unwrap_or(token);
        (token != "HEAD" && !token.starts_with("tag: ") && !is_remote(name))
            .then(|| name.to_string())
    };
    let copy_of = |token: &str| -> Option<String> {
        let (_, name) = token.split_once('/').filter(|_| is_remote(token))?;
        Some(name.to_string())
    };
    let locals: Vec<String> = tokens.iter().filter_map(|t| local_name(t)).collect();
    for token in &tokens {
        if let Some(name) = local_name(token) {
            let pushed = tokens.iter().any(|t| copy_of(t).as_ref() == Some(&name));
            let mark = if pushed { " ≡" } else { "" };
            let text = format!("[{}{mark}]", truncate_middle(&name, 20));
            if token.starts_with("HEAD -> ") {
                push_pill(text, theme::bg_surface(), lane, true);
            } else {
                push_pill(text, lane, bg, true);
            }
        } else if *token == "HEAD" {
            push_pill(
                "[HEAD]".to_string(),
                theme::bg_surface(),
                theme::accent_green(),
                true,
            );
        } else if let Some(tag) = token.strip_prefix("tag: ") {
            push_pill(
                format!("[# {}]", truncate_middle(tag.trim(), 16)),
                theme::accent_yellow(),
                bg,
                true,
            );
        } else if !copy_of(token).is_some_and(|name| locals.contains(&name)) {
            push_pill(
                format!("[{}]", truncate_middle(token, 20)),
                theme::text_muted(),
                bg,
                false,
            );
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

fn up(count: usize) -> Span<'static> {
    Span::styled(
        format!("↑{count}"),
        Style::default()
            .fg(theme::accent_green())
            .add_modifier(Modifier::BOLD),
    )
}

/// What is left to push and to pull.
fn remote_cell(branch: &GitBranchInfo) -> Line<'static> {
    let muted = |text: &'static str| Span::styled(text, theme::muted_style());
    let pull = |count: usize, text: &str| {
        Span::styled(
            format!("↓{count}{text}"),
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD),
        )
    };
    Line::from(match branch.remote {
        RemoteState::Same => vec![Span::styled("≡", Style::default().fg(theme::accent_teal()))],
        RemoteState::NotPushed if branch.is_done() => vec![muted("not pushed")],
        RemoteState::NotPushed => vec![Span::styled(
            "not pushed",
            Style::default().fg(theme::accent_yellow()),
        )],
        RemoteState::Deleted => vec![Span::styled(
            "deleted",
            Style::default().fg(theme::accent_yellow()),
        )],
        RemoteState::DiffersSomehow => vec![muted("differs")],
        RemoteState::OnlyThere => vec![muted("only there")],
        RemoteState::Other => vec![muted("—")],
        RemoteState::Differs { ahead, behind: 0 } => vec![up(ahead), muted(" to push")],
        RemoteState::Differs { ahead: 0, behind } => vec![pull(behind, " to pull")],
        RemoteState::Differs { ahead, behind } => vec![up(ahead), Span::raw(" "), pull(behind, "")],
    })
}

/// What a branch adds to the one it was started from. The tree tells which one that is, unless
/// `name_parent`.
fn own_work_cell(branch: &GitBranchInfo, name_parent: bool) -> Line<'static> {
    let muted = |text: String| Span::styled(text, theme::muted_style());
    let Some(parent) = &branch.parent else {
        return Line::from(muted("—".to_string()));
    };
    let teal = |text: String| {
        Line::from(Span::styled(
            text,
            Style::default().fg(theme::accent_teal()),
        ))
    };
    let mut spans = match branch.apart {
        Some((0, 0)) => return teal(format!("= {}", parent.name)),
        Some((0, _)) => return teal(format!("✓ in {}", parent.name)),
        Some((ahead, 0)) => vec![up(ahead)],
        Some((ahead, behind)) => vec![up(ahead), muted(format!(" ↓{behind}"))],
        None => vec![muted("?".to_string())],
    };
    if name_parent {
        spans.push(muted(format!(" vs {}", parent.name)));
    }
    Line::from(spans)
}

pub fn render_git_tower_modal(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    previous: &GitTowerLayoutRect,
) -> GitTowerLayoutRect {
    let mut layout = GitTowerLayoutRect {
        top_tab: Some(state.tab),
        ..GitTowerLayoutRect::default()
    };
    let scrolled = (previous.top_tab == layout.top_tab).then_some(previous.top_offset);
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
    frame.render_widget(
        Block::default().style(Style::default().bg(theme::bg_surface())),
        area,
    );
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(10),
            Constraint::Length(1),
        ])
        .split(area);
    let title = truncate_middle(&title, area.width as usize).into_owned();
    frame.render_widget(Paragraph::new(title).style(theme::title_style()), chunks[0]);

    let (tabs, filter_pill) = render_tab_and_filter_bar(frame, chunks[1], state, wt_count);
    layout.tabs = tabs;
    layout.filter_pill = filter_pill;

    if state.tab == GitTowerTab::Dirty {
        layout.top_pane = chunks[2];
        layout.top_has_header = true;
        layout.top_offset = render_dirty_table(frame, chunks[2], state, scrolled);
    } else {
        // Full-width Top / Bottom split (tig / keifu style):
        // Top = 58% full width for Graph / Branches / Worktrees / Tags
        // Bottom = 42% split into Left (Commit Details or Divergence Mini-Graph) + Right (Changed Files)
        let vertical = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Fill(58), Constraint::Fill(42)])
            .spacing(-1)
            .split(chunks[2]);

        layout.top_pane = vertical[0];
        layout.top_has_header = state.tab != GitTowerTab::Graph;
        (layout.top_offset, layout.top_divider) =
            render_top_pane(frame, vertical[0], state, scrolled);

        let bottom = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Fill(48), Constraint::Fill(52)])
            .spacing(-1)
            .split(vertical[1]);

        render_bottom_context_pane(frame, bottom[0], state);
        layout.files_table = bottom[1];
        layout.files_offset =
            render_changed_files_table(frame, bottom[1], state, previous.files_offset);
        let focused = match state.focus {
            GitTowerFocus::Left => vertical[0],
            GitTowerFocus::Files => bottom[1],
        };
        theme::light_up(frame.buffer_mut(), focused);
    }

    render_footer(frame, chunks[3], state);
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
    let room = area.right().saturating_sub(x) as usize;
    let fits = |text: &String| width(text) <= room;
    let (filter_txt, filter_style) = if state.filter_active {
        let shown = truncate_middle(&state.filter, room.saturating_sub(5));
        (
            format!(" / {shown}▌ "),
            Style::default()
                .fg(theme::bg_surface())
                .bg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD),
        )
    } else if !state.filter.is_empty() {
        let shown = truncate_middle(&state.filter, room.saturating_sub(2));
        let whole = format!(" Filter: {} (Esc clear) ", state.filter);
        (
            Some(whole)
                .filter(fits)
                .unwrap_or_else(|| format!(" {shown} ")),
            Style::default()
                .fg(theme::accent_yellow())
                .bg(theme::bg_highlight()),
        )
    } else {
        let whole = "[/] filter".to_string();
        let text = Some(whole).filter(fits).unwrap_or("[/]".to_string());
        (text, theme::muted_style())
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

/// Returns the first visible row, and the row that is a title.
fn render_top_pane(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    scrolled: Option<usize>,
) -> (usize, Option<usize>) {
    let offset = match state.tab {
        GitTowerTab::Graph => render_graph_pane(frame, area, state, scrolled),
        GitTowerTab::Branches => return render_branches_table(frame, area, state, scrolled),
        GitTowerTab::Worktrees => render_worktrees_table(frame, area, state, scrolled),
        GitTowerTab::Tags => render_tags_table(frame, area, state, scrolled),
        GitTowerTab::Dirty => render_dirty_table(frame, area, state, scrolled),
    };
    (offset, None)
}

fn is_on_head(decorations: &str) -> bool {
    decorations
        .split(',')
        .map(str::trim)
        .any(|token| token == "HEAD" || token.starts_with("HEAD -> "))
}

fn render_graph_pane(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    scrolled: Option<usize>,
) -> usize {
    let focused = state.focus == GitTowerFocus::Left;
    let scope = if state.graph_all_branches {
        "all branches — 'a': current only"
    } else {
        "current branch — 'a': all branches"
    };
    let block = theme::panel(focused).title(format!(" Commit Graph ({scope}) "));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let vis = state.visible_graph_indices();
    if vis.is_empty() {
        let msg = if state.loading {
            "  Loading commit graph…"
        } else if !state.filter.is_empty() {
            "  No commits match the active filter."
        } else if state.bundle.branches.is_empty() {
            "  No commits yet."
        } else {
            "  Git cannot read the commits. `git log --all` tells why."
        };
        let mut lines = vec![Line::from(Span::styled(msg, theme::muted_style()))];
        lines.extend(older_commits_line(state));
        frame.render_widget(Paragraph::new(lines), inner);
        return 0;
    }

    let visible_rows = inner.height as usize;
    let w = inner.width as usize;
    let sel = state.selected.min(vis.len().saturating_sub(1));
    let older = older_commits_line(state);
    // On the last commit, tell what comes next.
    let is_last = older.is_some() && sel + 1 == vis.len();
    let start = first_row(
        scrolled,
        sel + usize::from(is_last),
        vis.len() + usize::from(older.is_some()),
        visible_rows,
    );
    let end = (start + visible_rows).min(vis.len());

    // Right columns: Age (4) + Author (11) + SHA (7 or more, by the size of the repository) +
    // spacing
    let show_author = w >= 78;
    let sha_w = state.bundle.graph.iter().map(|g| g.sha.len()).max();
    let sha_w = sha_w.unwrap_or(0).clamp(7, 12);
    let right_cols_w = if show_author { 19 } else { 7 } + sha_w;

    let mut rows: Vec<Line> = vis[start..end]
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
            let is_head = is_on_head(&g.decorations);
            let is_base = state.base_ref.as_deref() == Some(g.sha.as_str());

            let mut spans = vec![Span::styled(
                if is_sel { "▸ " } else { "  " },
                Style::default()
                    .fg(theme::accent_yellow())
                    .bg(bg)
                    .add_modifier(Modifier::BOLD),
            )];
            let mut used = 2usize;

            // A filter leaves commits out: lines between them would lie.
            let lanes_room = if state.filter.is_empty() { w / 3 } else { 0 };
            let (lanes, lanes_w) = if lanes_room > 0 {
                lane_spans(&g.lanes, lane_color, bg, is_head, lanes_room)
            } else {
                let mut alone = g.lanes.clone();
                alone.cells = vec![alone.cells[alone.dot]];
                alone.dot = 0;
                lane_spans(&alone, lane_color, bg, is_head, 2)
            };
            spans.extend(lanes);
            used += lanes_w;

            // Decoration pills (branch / tag / wt / BASE)
            let max_dec = w.saturating_sub(used + right_cols_w + 18);
            let (dec_spans, dec_w) = decoration_pills(
                &g.decorations,
                lane_color(g.lanes.color),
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
                    } else if g.is_merge {
                        // What matters is in the commits it brings.
                        theme::text_muted()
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
            spans.push(Span::styled(
                format!("{:>sha_w$} ", truncate_end(&g.sha, sha_w)),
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
    if end == vis.len() {
        rows.extend(older);
    }

    frame.render_widget(Paragraph::new(rows), inner);
    start
}

/// What comes after the last commit that was read.
fn older_commits_line(state: &GitTowerState) -> Option<Line<'static>> {
    let text = if state.reading_older {
        "  Reading older commits…".to_string()
    } else if state.loading || !state.bundle.has_older {
        return None;
    } else if state.filter.is_empty() {
        "  ↓ older commits".to_string()
    } else {
        let count = state.bundle.graph.len();
        format!("  Searched in the last {count} commits — ↓ to search older ones")
    };
    Some(Line::from(Span::styled(text, theme::muted_style())))
}

fn render_branches_table(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    scrolled: Option<usize>,
) -> (usize, Option<usize>) {
    let focused = state.focus == GitTowerFocus::Left;
    let block = theme::panel(focused).title(" Branches ");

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
        return (0, None);
    }

    let title = |text: String| {
        Cell::from(text).style(
            Style::default()
                .fg(theme::accent_blue())
                .add_modifier(Modifier::BOLD),
        )
    };
    // Without a remote there is nothing to say about it.
    let remote = state.bundle.remote_name.as_ref();
    let mut header = vec![title("Branch".to_string())];
    header.extend(remote.map(|name| {
        title(match name {
            Some(name) => format!("On {}", truncate_end(name, 9)),
            None => "On remote".to_string(),
        })
    }));
    header.extend(["Own work", "Age", "Last commit"].map(|text| title(text.to_string())));

    let as_tree = state.filter.is_empty();
    let shown = || vis.iter().filter_map(|&idx| state.bundle.branches.get(idx));
    // Names take what they need, up to nearly half of the room.
    let room = area.width.saturating_sub(4) as usize;
    let remote_w = if remote.is_some() { 12 } else { 0 };
    let own_work_w = if area.width < 100 { 14 } else { 20 };
    let prefix_w = |branch: &GitBranchInfo| {
        if as_tree {
            width(&branch.tree_prefix)
        } else {
            0
        }
    };
    let name_w = shown()
        .map(|branch| prefix_w(branch) + width(&branch.name) + 4)
        .max()
        .unwrap_or(0)
        .clamp(20, (room * 2 / 5).max(20));
    let subject_w = room.saturating_sub(name_w + remote_w + own_work_w + 4 + 4);
    let mut rows: Vec<Row> = Vec::with_capacity(vis.len() + 1);
    let mut divider = None;
    for branch in shown() {
        if branch.is_remote && divider.is_none() {
            divider = Some(rows.len());
            let count = shown().filter(|branch| branch.is_remote).count();
            rows.push(Row::new([title(match remote {
                Some(Some(name)) => format!("Only on {name} ({count})"),
                _ => format!("Other remote branches ({count})"),
            })]));
        }
        let is_base = state.base_ref.as_deref() == Some(branch.name.as_str());
        let done = branch.is_done();
        let color = lane_color(branch.color);
        let (mark, mark_color) = if branch.is_current {
            ("◉ ", color)
        } else if branch.worktree_path.is_some() {
            ("wt ", theme::accent_yellow())
        } else if done {
            ("✓ ", theme::accent_teal())
        } else if branch.is_remote {
            ("○ ", color)
        } else {
            ("● ", color)
        };
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let mut name = Vec::new();
        if as_tree {
            name.push(Span::styled(
                branch.tree_prefix.clone(),
                theme::muted_style(),
            ));
        }
        name.push(Span::styled(mark, bold.fg(mark_color)));
        let base_mark = if is_base { " [BASE]" } else { "" };
        let taken = prefix_w(branch) + width(mark) + width(base_mark);
        name.push(Span::styled(
            truncate_middle(&branch.name, name_w.saturating_sub(taken)).into_owned(),
            if is_base {
                bold.fg(theme::accent_mauve())
            } else if branch.is_current {
                bold.fg(color)
            } else if done || branch.is_remote {
                theme::muted_style()
            } else {
                Style::default().fg(color)
            },
        ));
        name.push(Span::styled(base_mark, bold.fg(theme::accent_mauve())));

        let mut cells = vec![Cell::from(Line::from(name))];
        if remote.is_some() {
            cells.push(Cell::from(remote_cell(branch)));
        }
        cells.extend([
            Cell::from(own_work_cell(branch, !(as_tree && branch.under_parent))),
            Cell::from(compact_rel_age(&branch.rel_date))
                .style(Style::default().fg(theme::accent_teal())),
            Cell::from(truncate_end(&branch.subject, subject_w).into_owned()).style(if done {
                theme::muted_style()
            } else {
                Style::default().fg(theme::text_primary())
            }),
        ]);
        rows.push(Row::new(cells));
    }

    let mut widths = vec![Constraint::Length(name_w as u16)];
    if remote.is_some() {
        widths.push(Constraint::Length(remote_w as u16));
    }
    widths.extend([
        Constraint::Length(own_work_w as u16),
        Constraint::Length(4),
        Constraint::Fill(1),
    ]);
    let table = Table::new(rows, widths)
        .header(Row::new(header))
        .block(block)
        .row_highlight_style(
            Style::default()
                .bg(theme::bg_highlight())
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol(if focused { "▸ " } else { "  " });

    let selected = state.selected.min(vis.len().saturating_sub(1));
    let title_above = divider.is_some_and(|title| selected >= title);
    let row = selected + usize::from(title_above);
    let rows = vis.len() + usize::from(divider.is_some());
    let first = render_scrolled_table(frame, area, table, row, rows, scrolled, true);
    (first, divider)
}

fn render_worktrees_table(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    scrolled: Option<usize>,
) -> usize {
    let focused = state.focus == GitTowerFocus::Left;
    let block =
        theme::panel(focused).title(" Worktrees (Enter: jump • =: dual-pane diff • d: remove) ");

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

    let selected = state.selected.min(vis.len().saturating_sub(1));
    render_scrolled_table(frame, area, table, selected, vis.len(), scrolled, true)
}

fn render_tags_table(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    scrolled: Option<usize>,
) -> usize {
    let focused = state.focus == GitTowerFocus::Left;
    let block = theme::panel(focused)
        .title(" Tags & Checkpoints [CP] (K: new checkpoint • R: restore file • d: del CP) ");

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

    let selected = state.selected.min(vis.len().saturating_sub(1));
    render_scrolled_table(frame, area, table, selected, vis.len(), scrolled, true)
}

fn render_bottom_context_pane(frame: &mut Frame, area: Rect, state: &GitTowerState) {
    let d = &state.ref_diff;

    if let Some(meta) = &d.commit_meta {
        let block = theme::panel(false)
            .title(format!(" Commit Details ({}) ", meta.sha))
            .padding(Padding::horizontal(1));
        let inner = block.inner(area);
        frame.render_widget(block, area);

        let mut lines = vec![Line::from(vec![
            Span::styled(
                format!("{} ", meta.sha),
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
                Span::styled("Refs: ", theme::muted_style()),
                Span::styled(
                    meta.decorations.clone(),
                    Style::default()
                        .fg(theme::accent_green())
                        .add_modifier(Modifier::BOLD),
                ),
            ]));
        }
        let row = state.bundle.graph.iter().find(|g| g.sha == meta.sha);
        if let Some(row) = row
            && let Some(branch) = &row.lanes.branch
        {
            let mut line = vec![
                Span::styled("Branch: ", theme::muted_style()),
                Span::styled(
                    branch.clone(),
                    Style::default()
                        .fg(lane_color(row.lanes.color))
                        .add_modifier(Modifier::BOLD),
                ),
            ];
            if let Some((into, merge)) = &row.lanes.merged_into {
                line.push(Span::styled(format!(" → {into} "), theme::muted_style()));
                line.push(Span::styled(
                    format!("({merge})"),
                    Style::default().fg(theme::accent_yellow()),
                ));
            }
            lines.push(Line::from(line));
        }
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            meta.subject.clone(),
            Style::default()
                .fg(theme::text_primary())
                .add_modifier(Modifier::BOLD),
        )));
        for body_line in meta.body.iter().take(6) {
            lines.push(Line::from(Span::styled(
                body_line.clone(),
                theme::muted_style(),
            )));
        }
        frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
        return;
    }

    if d.label.is_empty() {
        // Nothing is selected.
        frame.render_widget(theme::panel(false).title(" Details "), area);
        return;
    }

    // Mini-Graph of divergence (`left...right` with merge-base boundary `○`)
    let title = format!(" {} ", d.label);
    let block = theme::panel(false)
        .title(truncate_middle(&title, area.width.saturating_sub(2) as usize).into_owned());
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
                match d.kind {
                    CompareKind::Commit => "  Git cannot read this commit.",
                    CompareKind::Versions | CompareKind::SinceFork => {
                        "  Branches point to the same commit (no divergence)."
                    }
                },
                Style::default().fg(theme::accent_teal()),
            ))),
            inner,
        );
        return;
    }

    let w = inner.width as usize;
    let bg = theme::bg_surface();
    // The branch keeps the colour it has everywhere else.
    let branch = state.bundle.branches.iter().find(|b| match &*d.right_ref {
        "HEAD" => b.is_current,
        name => b.name == name,
    });
    let elsewhere = branch.map(|b| b.color);
    let here = d.mini_graph.iter().find_map(|m| {
        let name = m.lanes.branch.as_ref()?;
        (*name == branch?.name).then_some(m.lanes.color)
    });
    let color = |lane: LaneColor| {
        lane_color(match (here, elsewhere) {
            (Some(here), Some(elsewhere)) if lane == here => elsewhere,
            (Some(here), Some(elsewhere)) if lane == elsewhere => here,
            _ => lane,
        })
    };
    let lines: Vec<Line> = d
        .mini_graph
        .iter()
        .take(inner.height as usize)
        .map(|m| {
            let lane = color(m.lanes.color);
            let mut spans = vec![Span::raw(" ")];
            let (lanes, lanes_w) =
                lane_spans(&m.lanes, color, bg, is_on_head(&m.decorations), w / 3);
            spans.extend(lanes);
            let mut used = 1 + lanes_w;
            if m.is_merge_base {
                let mark = "(merge-base) ";
                spans.push(Span::styled(mark, Style::default().fg(lane)));
                used += width(mark);
            }
            let (dec_spans, dec_w) = decoration_pills(
                &m.decorations,
                lane,
                None,
                false,
                &state.bundle.branches,
                bg,
                w.saturating_sub(used + 12),
            );
            spans.extend(dec_spans);
            used += dec_w;
            let age = compact_rel_age(&m.rel_date);
            let room = w.saturating_sub(used + width(&age) + 2);
            let subject = truncate_end(&m.subject, room).into_owned();
            let gap = room.saturating_sub(width(&subject)) + 1;
            spans.push(Span::styled(
                subject,
                Style::default().fg(if m.is_merge_base {
                    theme::text_muted()
                } else {
                    theme::text_primary()
                }),
            ));
            if room > 4 {
                spans.push(Span::styled(
                    format!("{}{age}", " ".repeat(gap)),
                    Style::default().fg(theme::accent_teal()),
                ));
            }
            Line::from(spans)
        })
        .collect();

    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_changed_files_table(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    scrolled: usize,
) -> usize {
    let focused = state.focus == GitTowerFocus::Files;
    let d = &state.ref_diff;
    let title = if d.loading {
        format!(" Compare: {} ⟳ ", d.label)
    } else if d.label.is_empty() {
        " Changed Files (Tab to focus • F diff) ".to_string()
    } else {
        let what = match d.kind {
            CompareKind::SinceFork => "What it adds".to_string(),
            CompareKind::Commit | CompareKind::Versions => format!("Compare: {}", d.label),
        };
        format!(
            " {what} ({} file{} — Tab/F diff) ",
            d.files.len(),
            if d.files.len() == 1 { "" } else { "s" }
        )
    };
    let block = theme::panel(focused)
        .title(truncate_middle(&title, area.width.saturating_sub(2) as usize).into_owned());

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

    let (selected, rows) = (state.file_selected, d.files.len());
    let selected = selected.min(rows.saturating_sub(1));
    render_scrolled_table(frame, area, table, selected, rows, Some(scrolled), false)
}

fn render_dirty_table(
    frame: &mut Frame,
    area: Rect,
    state: &GitTowerState,
    scrolled: Option<usize>,
) -> usize {
    let block = theme::panel(true)
        .title(" Working Tree — AI Review (Enter/F: diff HEAD • e: edit • s: stage • u: revert • p: show in Files) ");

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

    let selected = state.selected.min(vis.len().saturating_sub(1));
    render_scrolled_table(frame, area, table, selected, vis.len(), scrolled, true)
}

fn render_footer(frame: &mut Frame, area: Rect, state: &GitTowerState) {
    let keys = window_keys::git(state).line(None, area.width);
    frame.render_widget(Paragraph::new(keys), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_scrolls_only_as_much_as_needed() {
        for (previous, selected, expected, why) in [
            (Some(20), 25, 20, "already on the screen"),
            (Some(20), 20, 20, "the first one"),
            (Some(20), 29, 20, "the last one"),
            (Some(20), 30, 21, "one below"),
            (Some(20), 19, 19, "one above"),
            (Some(20), 60, 55, "far below"),
            (Some(60), 20, 15, "far above"),
            (Some(20), 99, 90, "the end"),
            (Some(60), 0, 0, "the start"),
            (Some(95), 95, 90, "the list became shorter"),
            (None, 5, 0, "another list, already on the screen"),
            (None, 12, 7, "another list"),
        ] {
            assert_eq!(first_row(previous, selected, 100, 10), expected, "{why}");
        }
        assert_eq!(first_row(Some(3), 2, 4, 10), 0, "everything fits");
        for selected in 0..4 {
            assert_eq!(
                first_row(Some(9), selected, 4, 0),
                selected,
                "no room at all"
            );
        }
        assert_eq!(first_row(None, 0, 0, 0), 0);
    }

    #[test]
    fn a_commit_stays_visible_when_its_lane_does_not_fit() {
        let color = LaneColor::Main;
        let row = |cells: &str| LaneRow {
            cells: cells.chars().map(|c| (c, color)).collect(),
            dot: cells.chars().position(|c| c == '●').unwrap(),
            color,
            branch: None,
            merged_into: None,
        };
        let drawn = |cells: &str, is_head, max_width| {
            let (spans, used) =
                lane_spans(&row(cells), lane_color, Color::Reset, is_head, max_width);
            let text: String = spans.iter().map(|span| span.content.as_ref()).collect();
            assert_eq!(width(&text), used, "{text}");
            text
        };
        assert_eq!(drawn("│ ●─╯", false, 6), "│ ●─╯ ");
        assert_eq!(drawn("│ ●─╯", true, 6), "│ ◉─╯ ");
        assert_eq!(drawn("● │ │ │ │", false, 6), "● │ │… ");
        assert_eq!(drawn("│ │ │ │ ●", false, 6), "│ │ │● ");
    }
}
