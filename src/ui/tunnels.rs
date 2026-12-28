use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Paragraph, Row, Table, TableState};

use crate::actions::ActionId;
use crate::app::App;
use crate::ssh::tunnel::TunnelStatus;
use crate::ui::text::{column_widths, truncate_middle};
use crate::ui::theme;

pub fn render_tunnels(frame: &mut Frame, area: Rect, app: &mut App) {
    app.ui_rects.tunnels_table = area;
    let entries = app.tunnels.entries(&app.hosts);
    let title = format!(
        " SSH Tunnels & Port Forwarding ({} active / {} total) ",
        app.tunnels.active_count(),
        entries.len()
    );

    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(theme::border_style(true));

    if entries.is_empty() {
        let kb = &app.settings.keybindings;
        let guidance = if app.hosts.is_empty() {
            Line::from(vec![
                Span::styled("  Add an SSH host in ", theme::muted_style()),
                Span::styled(kb.label_for(ActionId::TabHosts), theme::key_badge_style()),
                Span::styled(
                    " [1] Hosts first, then create Local (-L), Remote (-R), or SOCKS (-D) tunnels.",
                    theme::muted_style(),
                ),
            ])
        } else {
            Line::from(vec![
                Span::styled("  Press ", theme::muted_style()),
                Span::styled(kb.label_for(ActionId::TunnelNew), theme::key_badge_style()),
                Span::styled(
                    " to create a Local (-L), Remote (-R), or SOCKS (-D) tunnel.",
                    theme::muted_style(),
                ),
            ])
        };
        let p = Paragraph::new(vec![
            Line::raw(""),
            Line::from(Span::styled(
                "  No port-forwarding rules configured yet.",
                theme::muted_style(),
            )),
            Line::raw(""),
            guidance,
        ])
        .block(block);
        frame.render_widget(p, area);
        return;
    }

    let header = Row::new([
        Cell::from("State"),
        Cell::from("Host"),
        Cell::from("Type"),
        Cell::from("Forward Spec"),
        Cell::from("Source"),
        Cell::from("Details"),
    ])
    .style(
        Style::default()
            .fg(theme::accent_blue())
            .add_modifier(Modifier::BOLD),
    );

    const HIGHLIGHT: &str = "▸ ";
    let columns = column_widths(
        &[
            Constraint::Length(8),
            Constraint::Percentage(22),
            Constraint::Length(12),
            Constraint::Percentage(28),
            Constraint::Length(13),
            Constraint::Fill(1),
        ],
        area.width.saturating_sub(2),
        HIGHLIGHT,
    );
    let [host_width, spec_width] = [1, 3].map(|i| columns[i] as usize);

    let rows: Vec<Row> = entries
        .iter()
        .map(|entry| {
            let (dot, state_style) = match &entry.status {
                TunnelStatus::Running { .. } => (
                    "● ON",
                    Style::default()
                        .fg(theme::accent_green())
                        .add_modifier(Modifier::BOLD),
                ),
                TunnelStatus::Stopped => ("○ OFF", theme::muted_style()),
                TunnelStatus::Failed(_) => ("✗ ERR", Style::default().fg(theme::accent_red())),
            };

            let src = if entry.from_config {
                "~/.ssh/config"
            } else {
                "ad-hoc"
            };

            Row::new([
                Cell::from(dot).style(state_style),
                Cell::from(truncate_middle(&entry.key.host_alias, host_width).into_owned())
                    .style(Style::default().fg(theme::accent_teal())),
                Cell::from(entry.key.rule.kind.label())
                    .style(Style::default().fg(theme::accent_mauve())),
                Cell::from(truncate_middle(&entry.key.rule.spec, spec_width).into_owned())
                    .style(Style::default().fg(theme::text_primary())),
                Cell::from(src).style(theme::muted_style()),
                Cell::from(entry.status.label()).style(state_style),
            ])
        })
        .collect();

    let table = Table::new(rows, columns.iter().map(|w| Constraint::Length(*w)))
        .header(header)
        .block(block)
        .row_highlight_style(theme::selected_row_style(true))
        .highlight_symbol(HIGHLIGHT);

    let mut state = TableState::default();
    state.select(Some(app.tunnel_selected.min(entries.len() - 1)));
    frame.render_stateful_widget(table, area, &mut state);
    app.ui_rects.tunnels_offset = state.offset();
}
