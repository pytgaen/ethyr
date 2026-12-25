use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState, Wrap};

use crate::app::App;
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
        render_host_table(frame, main_split[0], app, true);
        render_host_details(frame, main_split[1], app);
    } else {
        app.ui_rects.hosts_table = chunks[1];
        render_host_table(frame, chunks[1], app, false);
    }
}

fn render_search_bar(frame: &mut Frame, area: Rect, app: &App) {
    let tag_badge = app.tag_filter.as_deref().unwrap_or("All");
    let sort_label = app.sort_order.label();
    let group_label = if app.group_by_host { "Host" } else { "Flat" };
    let route_label = app.global_route_policy().short_label();
    let hk_label = app.host_key_policy().short_label();

    let settings = [
        format!("Tag [g]: {tag_badge}"),
        format!("Sort [o]: {sort_label}"),
        format!("Group [G]: {group_label}"),
        format!("Route [L]: {route_label}"),
        format!("HostKey: {hk_label}"),
    ];

    if is_compact(frame) {
        let accent = Style::default().fg(theme::accent_yellow());
        let lead = if app.search_active {
            vec![
                Span::styled(" / ", accent),
                Span::styled(
                    format!("{}▌", app.search_query),
                    Style::default().fg(theme::text_primary()),
                ),
            ]
        } else if app.search_query.is_empty() {
            vec![
                Span::styled(" /", theme::key_badge_style()),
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

    let title = format!(" Search (/)  •  {} ", settings.join("  •  "));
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

        let longest = |cell: &dyn Fn(&crate::config::SshHost) -> usize| {
            app.hosts.iter().map(cell).max().unwrap_or(0) as u16
        };
        let fixed = BORDERS + width(HIGHLIGHT) as u16 + PIN_WIDTH + PING_WIDTH + SPACING;
        let room = table_width.saturating_sub(fixed).max(12);
        // Room for the tree branch or the Tailscale mark in front of the name.
        let alias = (longest(&|h| width(&h.alias)) + 3).clamp(8, room * 3 / 5 + 1);
        let others = room - alias;
        let tags = longest(&|h| width(&h.tags.join(", "))).clamp(4, (others * 2 / 5).max(4));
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

    let mut group_counts: std::collections::HashMap<String, usize> =
        std::collections::HashMap::new();
    if app.group_by_host {
        for &idx in &filtered {
            if let Some(h) = app.hosts.get(idx) {
                *group_counts.entry(h.group_key()).or_insert(0) += 1;
            }
        }
    }

    let mut rows: Vec<Row> = Vec::new();
    let mut row_map: Vec<Option<usize>> = Vec::new();
    let mut visual_selected: Option<usize> = None;
    let mut current_group: Option<(String, usize, usize)> = None;

    for (pos, &idx) in filtered.iter().enumerate() {
        let Some(host) = app.hosts.get(idx) else {
            continue;
        };

        let key = host.group_key();
        let group_total = if app.group_by_host {
            group_counts.get(&key).copied().unwrap_or(1)
        } else {
            1
        };

        let tree_prefix = if group_total >= 2 {
            let need_header = current_group.as_ref().is_none_or(|(k, _, _)| k != &key);
            if need_header {
                let ts_mark = if host.tailscale.is_some() { "◈ " } else { "" };
                let header_label = format!("▾ {ts_mark}{} ({group_total})", host.group_label());
                rows.push(
                    row_of(
                        Cell::from(" "),
                        Cell::from(truncate_middle(&header_label, alias_width).into_owned()).style(
                            Style::default()
                                .fg(theme::accent_blue())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Cell::from(""),
                        Cell::from(""),
                        Cell::from(""),
                    )
                    .style(Style::default().bg(theme::bg_surface())),
                );
                row_map.push(None);
                current_group = Some((key.clone(), 0, group_total));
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
        let ts_prefix = if host.tailscale.is_some() && group_total < 2 {
            "◈ "
        } else {
            ""
        };
        let tunnels = if active_tunnels > 0 {
            format!(" [T:{active_tunnels}]")
        } else {
            String::new()
        };
        let room =
            alias_width.saturating_sub(width(tree_prefix) + width(ts_prefix) + width(&tunnels));
        let alias_text = format!(
            "{tree_prefix}{ts_prefix}{}{tunnels}",
            truncate_middle(&host.alias, room)
        );

        let tags_str = if host.tags.is_empty() {
            "—".to_string()
        } else {
            host.tags.join(", ")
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

        let addr_display = if group_total >= 2 && host.alias_group().is_none() {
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
            Cell::from(alias_text).style(Style::default().fg(theme::text_primary())),
            Cell::from(address).style(Style::default().fg(theme::accent_teal())),
            Cell::from(truncate_end(&tags_str, columns.tags as usize).into_owned())
                .style(Style::default().fg(theme::accent_mauve())),
            Cell::from(ping_text).style(ping_style),
        ));
        row_map.push(Some(pos));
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
    app.ui_rects.hosts_row_map = row_map;
    app.ui_rects.hosts_scroll_offset = state.offset();
}

fn render_host_details(frame: &mut Frame, area: Rect, app: &App) {
    let block = Block::default()
        .title(" Inspector ")
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(false));

    let Some(host) = app.selected_host() else {
        let empty = Paragraph::new(vec![
            Line::raw(""),
            Line::from(Span::styled("  No host selected.", theme::muted_style())),
            Line::raw(""),
            Line::from(vec![
                Span::styled("  Press ", theme::muted_style()),
                Span::styled("a", theme::key_badge_style()),
                Span::styled(" to add your first SSH host.", theme::muted_style()),
            ]),
        ])
        .block(block);
        frame.render_widget(empty, area);
        return;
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
                (Some(su), _) => format!("{su} (session override [u])"),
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
            lines.push(kv(
                "TS SSH",
                "Enabled (keyless)".to_string(),
                theme::accent_green(),
            ));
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
    let src_label = if host.is_tailscale_discovered() {
        "tailscale (press 'e' to save to ~/.ssh/config)".to_string()
    } else {
        host.source_file.display().to_string()
    };
    lines.push(kv("Source", src_label, theme::text_muted()));

    lines.push(Line::raw(""));
    lines.push(Line::from(vec![
        Span::styled(" Enter", theme::key_badge_style()),
        Span::styled(" SSH  ", theme::muted_style()),
        Span::styled("A", theme::key_badge_style()),
        Span::styled(" Attach  ", theme::muted_style()),
        Span::styled("f", theme::key_badge_style()),
        Span::styled(" Files  ", theme::muted_style()),
        Span::styled("i", theme::key_badge_style()),
        Span::styled(" Stats  ", theme::muted_style()),
        Span::styled("c", theme::key_badge_style()),
        Span::styled(" Key", theme::muted_style()),
    ]));

    frame.render_widget(
        Paragraph::new(lines)
            .block(block)
            .wrap(Wrap { trim: false }),
        area,
    );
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
