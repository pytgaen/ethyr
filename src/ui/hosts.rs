use std::collections::{HashMap, HashSet};

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Wrap};

use crate::actions::ActionId;
use crate::app::App;
use crate::config::{HostGroupBy, HostGroupKind, active_logical_groups};
use crate::ssh::ping::PingStatus;
use crate::ssh::route::{self, RouteKind};
use crate::ssh::telemetry::{self, TelemetryState};
use crate::ui::text::{truncate_end, truncate_middle, width};
use crate::ui::{compact_bar, is_compact, theme};

pub fn render_hosts(frame: &mut Frame, area: Rect, app: &mut App) {
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(if is_compact(frame) { 1 } else { 3 }),
            Constraint::Min(6),
        ])
        .split(area);

    render_search_bar(frame, chunks[0], app);

    let show_inspector = app.show_inspector && area.width >= 80;
    if show_inspector {
        let (table_pct, insp_pct) = if area.width >= 140 {
            (58, 42)
        } else {
            (65, 35)
        };
        let main_split = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([
                Constraint::Percentage(table_pct),
                Constraint::Percentage(insp_pct),
            ])
            .split(chunks[1]);

        app.ui_rects.hosts_table = main_split[0];
        app.ui_rects.hosts_inspector = main_split[1];
        render_host_table(frame, main_split[0], app, true);
        let selected_alias = app.selected_host().map(|h| h.alias.clone());
        if app.host_inspector_alias != selected_alias {
            app.host_inspector_alias = selected_alias;
            app.host_inspector_scroll = 0;
        }
        let (max_scroll, clamped_scroll) = render_host_details(frame, main_split[1], app);
        app.ui_rects.hosts_inspector_max_scroll = max_scroll;
        app.host_inspector_scroll = clamped_scroll;
    } else {
        app.ui_rects.hosts_table = chunks[1];
        app.ui_rects.hosts_inspector = Rect::default();
        app.ui_rects.hosts_inspector_max_scroll = 0;
        render_host_table(frame, chunks[1], app, false);
    }
}

fn render_search_bar(frame: &mut Frame, area: Rect, app: &App) {
    let kb = &app.settings.keybindings;
    let search_key = kb.label_for(ActionId::HostSearch);
    let tag_key = kb.label_for(ActionId::HostTagFilter);
    let sort_key = kb.label_for(ActionId::HostSort);
    let group_key = kb.label_for(ActionId::HostGroupToggle);
    let route_key = kb.label_for(ActionId::HostGlobalRoute);

    let tag_badge = app.tag_filter.as_deref().unwrap_or("All");
    let sort_label = app.sort_order.label();
    let group_label = app.group_by.short_label();
    let route_label = app.global_route_policy().short_label();
    let hk_label = app.host_key_policy().short_label();

    let settings = [
        format!("Tag [{tag_key}]: {tag_badge}"),
        format!("Sort [{sort_key}]: {sort_label}"),
        format!("Group [{group_key}]: {group_label}"),
        format!("Route [{route_key}]: {route_label}"),
        format!("HostKey: {hk_label}"),
    ];

    if is_compact(frame) {
        let accent = Style::default().fg(theme::accent_yellow());
        let lead = if app.search_active {
            vec![
                Span::styled(format!(" {search_key} "), accent),
                Span::styled(
                    format!("{}▌", app.search_query),
                    Style::default().fg(theme::text_primary()),
                ),
            ]
        } else if app.search_query.is_empty() {
            vec![
                Span::styled(format!(" {search_key}"), theme::key_badge_style()),
                Span::styled(" Search", theme::muted_style()),
            ]
        } else {
            vec![
                Span::styled(
                    format!(" Filter: {}", app.search_query),
                    Style::default().fg(theme::accent_teal()),
                ),
                Span::styled(" (Esc to clear)", theme::muted_style()),
            ]
        };
        let bar = compact_bar(area.width, lead, &settings);
        frame.render_widget(Paragraph::new(bar), area);
        return;
    }

    let title = format!(" Search ({search_key})  •  {} ", settings.join("  •  "));
    let block = Block::default()
        .title(title)
        .title_style(if app.search_active {
            Style::default()
                .fg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD)
        } else {
            theme::muted_style()
        })
        .borders(Borders::ALL)
        .border_style(theme::border_style(app.search_active));

    let text = if app.search_active {
        Line::from(vec![
            Span::styled(" / ", Style::default().fg(theme::accent_yellow())),
            Span::styled(
                format!("{}▌", app.search_query),
                Style::default().fg(theme::text_primary()),
            ),
        ])
    } else if app.search_query.is_empty() {
        Line::from(Span::styled(
            " Press '/' to search (supports tag:prod, user:root, host:192.168, ts:on)...",
            theme::muted_style(),
        ))
    } else {
        Line::from(vec![
            Span::styled(" Filter: ", Style::default().fg(theme::accent_teal())),
            Span::styled(
                &app.search_query,
                Style::default().fg(theme::text_primary()),
            ),
            Span::styled("   (Esc to clear)", theme::muted_style()),
        ])
    };

    frame.render_widget(Paragraph::new(text).block(block), area);
}

const HIGHLIGHT: &str = "▸ ";
/// In front of the hosts that ethyr asks a confirmation for.
const PROTECTED: &str = "⚠ ";
const PIN_WIDTH: u16 = 2;
const PING_WIDTH: u16 = 8;

/// Widths of the text columns of the host table.
struct HostColumns {
    alias: u16,
    /// `None` when there is no room to show it usefully next to the inspector, which has it.
    address: Option<u16>,
    tags: u16,
}

impl HostColumns {
    /// The alias is what tells hosts apart, so it is served first. Widths depend on the whole
    /// inventory, not on the search, so that columns do not move while typing.
    fn new(table_width: u16, app: &App, beside_inspector: bool) -> Self {
        const BORDERS: u16 = 2;
        const SPACING: u16 = 4;
        const USEFUL_ADDRESS: u16 = 15;

        let max_alias = app.hosts.iter().map(|h| width(&h.alias)).max().unwrap_or(0) as u16;
        let any_protected = app.hosts.iter().any(|h| app.is_protected_host(h));
        let protected_mark = if any_protected { width(PROTECTED) } else { 0 } as u16;
        let max_tags = app
            .hosts
            .iter()
            .map(|h| {
                if h.tags.is_empty() {
                    0
                } else {
                    h.tags.iter().map(|t| width(t)).sum::<usize>() + (h.tags.len() - 1) * 2
                }
            })
            .max()
            .unwrap_or(0) as u16;
        let fixed = BORDERS + width(HIGHLIGHT) as u16 + PIN_WIDTH + PING_WIDTH + SPACING;
        let room = table_width.saturating_sub(fixed).max(12);
        // Room for the tree branch or the Tailscale mark in front of the name.
        let alias = (max_alias + 3 + protected_mark).clamp(8, room * 3 / 5 + 1);
        let others = room - alias;
        let tags = max_tags.clamp(4, (others * 2 / 5).max(4));
        let address = others.saturating_sub(tags);
        if beside_inspector && address < USEFUL_ADDRESS {
            return Self {
                alias,
                address: None,
                tags: others + 1,
            };
        }
        Self {
            alias,
            address: Some(address),
            tags,
        }
    }

    fn constraints(&self) -> impl Iterator<Item = Constraint> {
        [
            Some(PIN_WIDTH),
            Some(self.alias),
            self.address,
            Some(self.tags),
            Some(PING_WIDTH),
        ]
        .into_iter()
        .flatten()
        .map(Constraint::Length)
    }
}

fn render_host_table(frame: &mut Frame, area: Rect, app: &mut App, beside_inspector: bool) {
    let filtered = app.filtered_host_indices();
    if filtered.is_empty() {
        let kb = &app.settings.keybindings;
        let title = if app.hosts.is_empty() {
            " Hosts (0) ".to_string()
        } else {
            format!(" Hosts (0 / {}) ", app.hosts.len())
        };
        let block = Block::default()
            .title(title)
            .title_style(theme::title_style())
            .borders(Borders::ALL)
            .border_style(theme::border_style(true));
        let lines = if app.hosts.is_empty() {
            vec![
                Line::raw(""),
                Line::from(Span::styled(
                    "  No SSH hosts configured yet.",
                    Style::default()
                        .fg(theme::text_primary())
                        .add_modifier(Modifier::BOLD),
                )),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("  • Press ", theme::muted_style()),
                    Span::styled(kb.label_for(ActionId::HostAdd), theme::key_badge_style()),
                    Span::styled(
                        " to add your first SSH host to ~/.ssh/config",
                        theme::muted_style(),
                    ),
                ]),
                Line::from(vec![
                    Span::styled("  • Press ", theme::muted_style()),
                    Span::styled(kb.label_for(ActionId::TabFiles), theme::key_badge_style()),
                    Span::styled(
                        " to browse local files & Git repos without SSH",
                        theme::muted_style(),
                    ),
                ]),
            ]
        } else {
            let mut filter_desc = Vec::new();
            if !app.search_query.trim().is_empty() {
                filter_desc.push(format!("search '{}'", app.search_query.trim()));
            }
            if let Some(tag) = &app.tag_filter {
                filter_desc.push(format!("tag '{tag}'"));
            }
            if app.hide_git_hosts() && filter_desc.is_empty() {
                filter_desc.push("Git hosts hidden".to_string());
            }
            let detail = if filter_desc.is_empty() {
                "No hosts match the current view.".to_string()
            } else {
                format!("No hosts match {}.", filter_desc.join(" & "))
            };
            let mut out = vec![
                Line::raw(""),
                Line::from(Span::styled(format!("  {detail}"), theme::muted_style())),
                Line::raw(""),
            ];
            if !app.search_query.is_empty() || app.tag_filter.is_some() {
                out.push(Line::from(vec![
                    Span::styled("  Press ", theme::muted_style()),
                    Span::styled("Esc", theme::key_badge_style()),
                    Span::styled(" to clear active filters.", theme::muted_style()),
                ]));
            } else if app.hide_git_hosts() {
                out.push(Line::from(vec![
                    Span::styled("  Press ", theme::muted_style()),
                    Span::styled(
                        kb.label_for(ActionId::HostToggleGit),
                        theme::key_badge_style(),
                    ),
                    Span::styled(" to show hidden Git hosts.", theme::muted_style()),
                ]));
            }
            out
        };
        frame.render_widget(
            Paragraph::new(lines)
                .block(block)
                .wrap(Wrap { trim: false }),
            area,
        );
        app.ui_rects.hosts_row_map.clear();
        app.ui_rects.hosts_scroll_offset = 0;
        return;
    }

    let columns = HostColumns::new(area.width, app, beside_inspector);
    let alias_width = columns.alias as usize;
    let row_of = |pin: Cell<'static>,
                  alias: Cell<'static>,
                  address: Cell<'static>,
                  tags: Cell<'static>,
                  ping: Cell<'static>| {
        let address = columns.address.map(|_| address);
        Row::new(
            [Some(pin), Some(alias), address, Some(tags), Some(ping)]
                .into_iter()
                .flatten(),
        )
    };
    let header = row_of(
        Cell::from("★"),
        Cell::from("Alias"),
        Cell::from("Address"),
        Cell::from("Tags"),
        Cell::from("Ping"),
    )
    .style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    )
    .height(1);

    let active_logical = if app.group_by == HostGroupBy::Auto {
        active_logical_groups(filtered.iter().filter_map(|&idx| app.hosts.get(idx)))
    } else {
        HashSet::new()
    };

    struct GroupStats {
        count: usize,
        all_tailscale: bool,
        common_tags: Vec<String>,
    }

    let mut group_stats: HashMap<String, GroupStats> = HashMap::new();
    if app.group_by != HostGroupBy::None {
        for &idx in &filtered {
            if let Some(h) = app.hosts.get(idx)
                && let Some(group) = h.resolve_group(app.group_by, &active_logical)
            {
                group_stats
                    .entry(group.key)
                    .and_modify(|st| {
                        st.count += 1;
                        st.all_tailscale &= h.tailscale.is_some();
                        st.common_tags
                            .retain(|t| h.tags.iter().any(|ht| ht.eq_ignore_ascii_case(t)));
                    })
                    .or_insert_with(|| GroupStats {
                        count: 1,
                        all_tailscale: h.tailscale.is_some(),
                        common_tags: h.tags.clone(),
                    });
            }
        }
    }

    let mut rows: Vec<Row> = Vec::new();
    let mut row_map: Vec<Option<usize>> = Vec::new();
    let mut visual_selected: Option<usize> = None;
    let mut current_group: Option<(String, usize, usize)> = None;
    let mut group_titles: Vec<Line<'static>> = Vec::new();
    // The title each row is under, `None` for the titles themselves and for hosts on their own.
    let mut titles_of_rows: Vec<Option<usize>> = Vec::new();

    for (pos, &idx) in filtered.iter().enumerate() {
        let Some(host) = app.hosts.get(idx) else {
            continue;
        };

        let group = host.resolve_group(app.group_by, &active_logical);
        let stats = group.as_ref().and_then(|g| group_stats.get(&g.key));
        let group_total = stats.map_or(1, |s| s.count);
        let is_hostname_group = group
            .as_ref()
            .is_some_and(|g| g.kind == HostGroupKind::Hostname);
        let header_has_ts = group_total >= 2
            && stats.is_some_and(|s| {
                s.all_tailscale || (is_hostname_group && host.tailscale.is_some())
            });

        let tree_prefix = if group_total >= 2
            && let Some(group) = group.as_ref()
        {
            let need_header = current_group
                .as_ref()
                .is_none_or(|(k, _, _)| k != &group.key);
            if need_header {
                let ts_mark = if header_has_ts { "◈ " } else { "" };
                let count_suffix = format!(" ({group_total})");
                let label_room =
                    alias_width.saturating_sub(width("▾ ") + width(ts_mark) + width(&count_suffix));
                let header_label = truncate_middle(&group.label, label_room).into_owned();
                let mut header_spans = vec![Span::styled(
                    "▾ ",
                    Style::default()
                        .fg(theme::accent_blue())
                        .add_modifier(Modifier::BOLD),
                )];
                if !ts_mark.is_empty() {
                    header_spans.push(Span::styled(
                        ts_mark,
                        Style::default().fg(theme::accent_teal()),
                    ));
                }
                header_spans.push(Span::styled(
                    header_label,
                    Style::default()
                        .fg(theme::accent_blue())
                        .add_modifier(Modifier::BOLD),
                ));
                header_spans.push(Span::styled(count_suffix, theme::muted_style()));

                let header_tags = stats
                    .map(|s| s.common_tags.as_slice())
                    .filter(|t| !t.is_empty())
                    .map(|t| truncate_end(&t.join(", "), columns.tags as usize).into_owned())
                    .unwrap_or_default();

                let title = Line::from(header_spans);
                titles_of_rows.push(None);
                group_titles.push(title.clone());
                rows.push(
                    row_of(
                        Cell::from(" "),
                        Cell::from(title),
                        Cell::from(""),
                        Cell::from(header_tags).style(Style::default().fg(theme::accent_mauve())),
                        Cell::from(""),
                    )
                    .style(Style::default().bg(theme::bg_surface())),
                );
                row_map.push(None);
                current_group = Some((group.key.clone(), 0, group_total));
            }
            if let Some((_, seen, total)) = current_group.as_mut() {
                *seen += 1;
                if *seen == *total {
                    "└─ "
                } else {
                    "├─ "
                }
            } else {
                ""
            }
        } else {
            current_group = None;
            ""
        };

        if pos == app.host_selected {
            visual_selected = Some(rows.len());
        }

        let is_marked = app.marked_hosts.contains(&host.alias);
        let pin_cell = if is_marked {
            Cell::from("✓").style(
                Style::default()
                    .fg(theme::accent_green())
                    .add_modifier(Modifier::BOLD),
            )
        } else if app.is_pinned(host) {
            Cell::from("★").style(Style::default().fg(theme::accent_yellow()))
        } else {
            Cell::from(" ")
        };

        let active_tunnels = app.tunnels.active_count_for_host(&host.alias);
        let ts_prefix = if host.tailscale.is_some() && !header_has_ts {
            "◈ "
        } else {
            ""
        };
        let tunnels = if active_tunnels > 0 {
            format!(" [T:{active_tunnels}]")
        } else {
            String::new()
        };
        let display_name = if group_total >= 2 && !is_hostname_group {
            host.alias_profile().unwrap_or(host.alias.as_str())
        } else {
            host.alias.as_str()
        };
        let (protected, name_color) = if app.is_protected_host(host) {
            (PROTECTED, theme::accent_red())
        } else {
            ("", theme::text_primary())
        };
        let room = alias_width.saturating_sub(
            width(tree_prefix) + width(ts_prefix) + width(protected) + width(&tunnels),
        );
        let mut alias_spans = Vec::new();
        if !tree_prefix.is_empty() {
            alias_spans.push(Span::styled(tree_prefix, theme::muted_style()));
        }
        if !ts_prefix.is_empty() {
            alias_spans.push(Span::styled(
                ts_prefix,
                Style::default().fg(theme::accent_teal()),
            ));
        }
        let name_style = Style::default().fg(name_color);
        if !protected.is_empty() {
            alias_spans.push(Span::styled(
                protected,
                name_style.add_modifier(Modifier::BOLD),
            ));
        }
        alias_spans.push(Span::styled(
            truncate_middle(display_name, room).into_owned(),
            name_style,
        ));
        if !tunnels.is_empty() {
            alias_spans.push(Span::styled(
                tunnels,
                Style::default().fg(theme::accent_yellow()),
            ));
        }

        let common_tags: &[String] = if group_total >= 2 {
            stats.map_or(&[], |s| s.common_tags.as_slice())
        } else {
            &[]
        };
        let visible_tags: Vec<&str> = host
            .tags
            .iter()
            .filter(|t| !common_tags.iter().any(|ct| ct.eq_ignore_ascii_case(t)))
            .map(String::as_str)
            .collect();
        let tags_str = if visible_tags.is_empty() {
            if common_tags.is_empty() {
                "—".to_string()
            } else {
                String::new()
            }
        } else {
            visible_tags.join(", ")
        };

        let ping_status = app
            .pings
            .get(&host.alias)
            .cloned()
            .unwrap_or(PingStatus::Unknown);
        let (ping_text, ping_style) = match &ping_status {
            PingStatus::Online(_) | PingStatus::OnlineTailscale(_) => (
                ping_status.display_short(),
                Style::default().fg(theme::accent_green()),
            ),
            PingStatus::Offline(_) => (
                ping_status.display_short(),
                Style::default().fg(theme::accent_red()),
            ),
            PingStatus::Checking => (
                ping_status.display_short(),
                Style::default().fg(theme::accent_yellow()),
            ),
            PingStatus::Unknown => match &host.tailscale {
                Some(ts) if ts.online => (
                    "ts:on".to_string(),
                    Style::default().fg(theme::accent_green()),
                ),
                Some(_) => (
                    "ts:off".to_string(),
                    Style::default().fg(theme::border_inactive()),
                ),
                None => (ping_status.display_short(), theme::muted_style()),
            },
        };

        let addr_display = if group_total >= 2 && is_hostname_group {
            let u = host.effective_user().unwrap_or("(default)");
            match host.port.filter(|&p| p != 22) {
                Some(p) => format!("{u} (:{p})"),
                None => u.to_string(),
            }
        } else {
            host.display_address()
        };

        // The machine matters more than the user and port when all do not fit.
        let address_width = columns.address.unwrap_or(0) as usize;
        let address = if width(&addr_display) > address_width && group_total < 2 {
            truncate_middle(host.effective_host(), address_width).into_owned()
        } else {
            truncate_middle(&addr_display, address_width).into_owned()
        };

        rows.push(row_of(
            pin_cell,
            Cell::from(Line::from(alias_spans)),
            Cell::from(address).style(Style::default().fg(theme::accent_teal())),
            Cell::from(truncate_end(&tags_str, columns.tags as usize).into_owned())
                .style(Style::default().fg(theme::accent_mauve())),
            Cell::from(ping_text).style(ping_style),
        ));
        row_map.push(Some(pos));
        let under_title = current_group.is_some() && group_total >= 2;
        titles_of_rows.push(under_title.then(|| group_titles.len() - 1));
    }

    let ts_count = app.visible_tailscale_count();
    let ts_badge = if ts_count > 0 || !app.tailscale_peers.is_empty() {
        if app.show_all_tailscale {
            format!(" • ◈ TS-ALL:{ts_count}")
        } else {
            format!(" • ◈ TS-SSH:{ts_count}")
        }
    } else {
        String::new()
    };
    let mark_badge = if !app.marked_hosts.is_empty() {
        format!(" • ✓ {}", app.marked_hosts.len())
    } else {
        String::new()
    };
    let hidden_git = app.hidden_git_host_count();
    let git_badge = if hidden_git > 0 {
        format!(" • Git:-{hidden_git} [H]")
    } else {
        String::new()
    };
    let count_title = format!(
        " SSH Hosts ({}/{}){ts_badge}{mark_badge}{git_badge} ",
        filtered.len(),
        app.hosts.len()
    );
    let table = Table::new(rows, columns.constraints())
        .header(header)
        .block(
            Block::default()
                .title(count_title)
                .title_style(theme::title_style())
                .borders(Borders::ALL)
                .border_style(theme::border_style(!app.search_active)),
        )
        .row_highlight_style(theme::selected_row_style(true))
        .highlight_symbol(HIGHLIGHT);

    let mut state = TableState::default();
    if let Some(sel) = visual_selected {
        state.select(Some(sel));
    }
    frame.render_stateful_widget(table, area, &mut state);

    // Once a group title is scrolled out, it replaces the one of the column: `api-1` alone does
    // not say of what.
    let title = titles_of_rows.get(state.offset()).copied().flatten();
    if let Some(title) = title.and_then(|idx| group_titles.get(idx)) {
        let selection = state.selected().map_or(0, |_| width(HIGHLIGHT) as u16);
        let place = Rect {
            x: area.x + 1 + selection + PIN_WIDTH + 1,
            y: area.y + 1,
            width: columns.alias,
            height: 1,
        }
        .intersection(area);
        frame.render_widget(Clear, place);
        frame.render_widget(title, place);
    }
    app.ui_rects.hosts_row_map = row_map;
    app.ui_rects.hosts_scroll_offset = state.offset();
}

fn render_host_details(frame: &mut Frame, area: Rect, app: &App) -> (usize, usize) {
    let kb = &app.settings.keybindings;
    let Some(host) = app.selected_host() else {
        let block = Block::default()
            .title(" Inspector ")
            .title_style(theme::title_style())
            .borders(Borders::ALL)
            .border_style(theme::border_style(false));
        let empty = if app.hosts.is_empty() {
            vec![
                Line::raw(""),
                Line::from(Span::styled("  No host selected.", theme::muted_style())),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("  Press ", theme::muted_style()),
                    Span::styled(kb.label_for(ActionId::HostAdd), theme::key_badge_style()),
                    Span::styled(" to add your first SSH host.", theme::muted_style()),
                ]),
            ]
        } else {
            vec![
                Line::raw(""),
                Line::from(Span::styled(
                    "  No host matches the active filter.",
                    theme::muted_style(),
                )),
                Line::raw(""),
                Line::from(vec![
                    Span::styled("  Press ", theme::muted_style()),
                    Span::styled("Esc", theme::key_badge_style()),
                    Span::styled(" to clear filters.", theme::muted_style()),
                ]),
            ]
        };
        frame.render_widget(Paragraph::new(empty).block(block), area);
        return (0, 0);
    };

    let kv = |k: &'static str, v: String, color| {
        Line::from(vec![
            Span::styled(format!(" {k:<13}"), theme::muted_style()),
            Span::styled(v, Style::default().fg(color)),
        ])
    };

    let mut lines = vec![
        kv("Alias", host.alias.clone(), theme::accent_blue()),
        kv(
            "HostName",
            host.hostname.clone().unwrap_or_else(|| host.alias.clone()),
            theme::text_primary(),
        ),
        kv(
            "User",
            match (&host.session_user, &host.user) {
                (Some(su), _) => format!(
                    "{su} (session override [{}])",
                    kb.label_for(ActionId::HostUserOverride)
                ),
                (None, Some(u)) => u.clone(),
                (None, None) => "(default)".into(),
            },
            if host.session_user.is_some() {
                theme::accent_yellow()
            } else {
                theme::text_primary()
            },
        ),
        kv(
            "Port",
            host.effective_port().to_string(),
            theme::text_primary(),
        ),
    ];

    if let Some(id) = &host.identity_file {
        lines.push(kv("IdentityFile", id.clone(), theme::accent_teal()));
    }
    if let Some(pj) = &host.proxy_jump {
        lines.push(kv("ProxyJump", pj.clone(), theme::accent_yellow()));
    }
    if !host.tags.is_empty() {
        lines.push(kv("Tags", host.tags.join(", "), theme::accent_mauve()));
    }
    if app.is_protected_host(host) {
        lines.push(kv(
            "Guard",
            "⚠ PROTECTED (prod guard active)".to_string(),
            theme::accent_red(),
        ));
    }
    if let Some(dir) = &host.landing_dir {
        lines.push(kv("LandingDir", dir.clone(), theme::accent_teal()));
    }
    if host.has_remote_command() && host.landing_dir.is_some() {
        lines.push(kv(
            "Warning",
            "RemoteCommand set — # dir: will not override it".to_string(),
            theme::accent_yellow(),
        ));
    }
    if let Some(note) = &host.note {
        lines.push(kv("Note", note.clone(), theme::accent_yellow()));
    }

    if let Some(ping) = app.pings.get(&host.alias) {
        let (txt, col) = match ping {
            PingStatus::Online(ms) => (format!("Online ({ms} ms)"), theme::accent_green()),
            PingStatus::OnlineTailscale(ms) => (
                format!("Online via Tailscale ({ms} ms)"),
                theme::accent_green(),
            ),
            PingStatus::Offline(reason) => (format!("Offline ({reason})"), theme::accent_red()),
            PingStatus::Checking => ("Checking...".into(), theme::accent_yellow()),
            PingStatus::Unknown => ("Unknown".into(), theme::text_muted()),
        };
        lines.push(kv("Status", txt, col));
    }

    if route::has_distinct_tailscale_route(host) {
        let policy = app.route_policy_for(&host.alias);
        let scope = if app.cli_route_override.is_some() {
            "cli"
        } else if app
            .local_state
            .host_route_policies
            .contains_key(&host.alias)
        {
            "host"
        } else {
            "global"
        };
        let (route_txt, route_col) = match policy {
            route::RoutePolicy::ForceConfig => (
                format!("Config / LAN (forced • {scope})"),
                theme::accent_green(),
            ),
            route::RoutePolicy::ForceTailscale => (
                format!("Tailscale (forced • {scope})"),
                theme::accent_teal(),
            ),
            route::RoutePolicy::AutoTsFirst => {
                let ts_on = host.tailscale.as_ref().is_some_and(|t| t.online);
                let active = if ts_on { "Tailscale" } else { "Config / LAN" };
                let col = if ts_on {
                    theme::accent_teal()
                } else {
                    theme::accent_green()
                };
                (format!("{active} (TS→LAN • {scope})"), col)
            }
            route::RoutePolicy::AutoLanFirst => match app.route_cache.get(&host.alias) {
                Some(kind @ RouteKind::Config) => (
                    format!("{} (LAN→TS • {scope})", kind.label()),
                    theme::accent_green(),
                ),
                Some(kind @ RouteKind::TailscaleFallback) => (
                    format!("{} (LAN→TS • {scope})", kind.label()),
                    theme::accent_teal(),
                ),
                None => (
                    format!("Probing LAN… (LAN→TS • {scope})"),
                    theme::accent_yellow(),
                ),
            },
        };
        lines.push(kv("Route [R]", route_txt, route_col));
    }

    if let Some(telem) = app.telemetry.get(&host.alias) {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            " ◉ Telemetry [i]",
            Style::default()
                .fg(theme::accent_green())
                .add_modifier(Modifier::BOLD),
        )));
        match telem {
            TelemetryState::Loading => {
                lines.push(kv(
                    "Status",
                    "Fetching...".to_string(),
                    theme::accent_yellow(),
                ));
            }
            TelemetryState::Error(err) => {
                lines.push(kv("Error", err.clone(), theme::accent_red()));
            }
            TelemetryState::Ready(data) => {
                lines.push(kv("Kernel", data.kernel.clone(), theme::text_primary()));
                lines.push(kv(
                    "Uptime",
                    data.uptime_pretty.clone(),
                    theme::accent_teal(),
                ));
                let load_txt = match data.cpu_cores {
                    Some(c) => format!("{} ({c} cores)", data.load_avg),
                    None => data.load_avg.clone(),
                };
                lines.push(kv("Load", load_txt, theme::text_primary()));

                if let Some(pct) = data.mem_pct() {
                    let col = meter_color(pct);
                    lines.push(kv(
                        "RAM",
                        format!("{} {}", telemetry::render_bar(pct, 8), data.mem_summary()),
                        col,
                    ));
                }
                if let Some(pct) = data.disk_pct {
                    let col = meter_color(pct);
                    lines.push(kv(
                        "Disk /",
                        format!("{} {}", telemetry::render_bar(pct, 8), data.disk_summary()),
                        col,
                    ));
                }
                if !data.tmux_sessions.is_empty() {
                    lines.push(kv(
                        "Tmux",
                        format!(
                            "{} ({})",
                            data.tmux_sessions.len(),
                            data.tmux_sessions.join(", ")
                        ),
                        theme::accent_mauve(),
                    ));
                }
            }
        }
    }

    if let Some(ts) = &host.tailscale {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            " ◈ Tailscale",
            Style::default()
                .fg(theme::accent_teal())
                .add_modifier(Modifier::BOLD),
        )));
        let state_txt = if ts.online { "Online" } else { "Offline" };
        let state_col = if ts.online {
            theme::accent_green()
        } else {
            theme::accent_red()
        };
        lines.push(kv("Node", state_txt.to_string(), state_col));
        lines.push(kv("OS", ts.os.clone(), theme::text_primary()));
        if let Some(ip) = &ts.tailscale_ip {
            lines.push(kv("TS IP", ip.clone(), theme::accent_teal()));
        }
        if !ts.dns_name.is_empty() {
            lines.push(kv("MagicDNS", ts.dns_name.clone(), theme::text_primary()));
        }
        if ts.tailscale_ssh {
            let ssh_note =
                if route::has_distinct_tailscale_route(host) && host.effective_port() != 22 {
                    "Enabled (keyless, port 22)"
                } else {
                    "Enabled (keyless)"
                };
            lines.push(kv("TS SSH", ssh_note.to_string(), theme::accent_green()));
        }
    }

    if !host.forwards.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            " Port Forwards",
            Style::default()
                .fg(theme::accent_mauve())
                .add_modifier(Modifier::BOLD),
        )));
        for fwd in &host.forwards {
            lines.push(Line::from(vec![
                Span::styled(
                    format!("  [{}] ", fwd.kind.short()),
                    Style::default().fg(theme::accent_yellow()),
                ),
                Span::styled(&fwd.spec, Style::default().fg(theme::text_primary())),
            ]));
        }
    }

    if !host.extra_options.is_empty() {
        lines.push(Line::raw(""));
        lines.push(Line::from(Span::styled(
            " Extra Directives",
            Style::default()
                .fg(theme::text_muted())
                .add_modifier(Modifier::BOLD),
        )));
        for (k, v) in host.extra_options.iter().take(6) {
            lines.push(Line::from(vec![
                Span::styled(format!("  {k} "), theme::muted_style()),
                Span::styled(v, Style::default().fg(theme::text_primary())),
            ]));
        }
    }

    lines.push(Line::raw(""));
    let edit_key = kb.label_for(ActionId::HostEdit);
    let src_label = if host.is_tailscale_discovered() {
        format!("tailscale (press '{edit_key}' to save to ~/.ssh/config)")
    } else {
        host.source_file.display().to_string()
    };
    lines.push(kv("Source", src_label, theme::text_muted()));

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(
            format!(" {}", kb.label_for(ActionId::HostConnect)),
            theme::key_badge_style(),
        ),
        Span::styled(" SSH  ", theme::muted_style()),
        Span::styled(kb.label_for(ActionId::HostAttach), theme::key_badge_style()),
        Span::styled(" Attach  ", theme::muted_style()),
        Span::styled(kb.label_for(ActionId::HostSftp), theme::key_badge_style()),
        Span::styled(" Files  ", theme::muted_style()),
        Span::styled(
            kb.label_for(ActionId::HostTelemetry),
            theme::key_badge_style(),
        ),
        Span::styled(" Stats  ", theme::muted_style()),
        Span::styled(
            kb.label_for(ActionId::HostCopyKey),
            theme::key_badge_style(),
        ),
        Span::styled(" Key", theme::muted_style()),
    ]));

    let inner_w = area.width.saturating_sub(2) as usize;
    let inner_h = area.height.saturating_sub(2) as usize;
    let total_rows: usize = lines
        .iter()
        .map(|l| {
            let text: String = l.spans.iter().map(|s| s.content.as_ref()).collect();
            crate::ui::text::wrapped_rows(&text, inner_w.max(1))
        })
        .sum();
    let max_scroll = total_rows.saturating_sub(inner_h);
    let clamped_scroll = app.host_inspector_scroll.min(max_scroll);

    let title = if max_scroll > 0 {
        format!(" Inspector ({clamped_scroll}/{max_scroll}) ")
    } else {
        " Inspector ".to_string()
    };
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(false));

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false })
            .scroll((clamped_scroll as u16, 0)),
        area,
    );
    (max_scroll, clamped_scroll)
}

fn meter_color(pct: u8) -> ratatui::style::Color {
    if pct >= 85 {
        theme::accent_red()
    } else if pct >= 70 {
        theme::accent_yellow()
    } else {
        theme::accent_green()
    }
}
