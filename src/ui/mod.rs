pub mod hosts;
pub mod modals;
pub mod sftp_view;
pub mod snippets;
pub mod theme;
pub mod tunnels;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Tabs};

use crate::app::{ActiveTab, App, StatusLevel};

pub fn render(frame: &mut Frame, app: &mut App) {
    theme::set_theme(app.active_theme());

    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(8),
            Constraint::Length(2),
        ])
        .split(frame.area());

    app.ui_rects.header = layout[0];
    render_header(frame, layout[0], app);

    match app.active_tab {
        ActiveTab::Hosts => hosts::render_hosts(frame, layout[1], app),
        ActiveTab::Sftp => sftp_view::render_sftp(frame, layout[1], app),
        ActiveTab::Tunnels => tunnels::render_tunnels(frame, layout[1], app),
        ActiveTab::Snippets => snippets::render_snippets(frame, layout[1], app),
    }

    render_footer(frame, layout[2], app);
    modals::render_modal(frame, &app.modal, app.host_key_policy());
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let sftp_label = match &app.sftp.remote_alias {
        Some(alias) if app.sftp.remote_client.is_some() => format!(" [2] SFTP ({alias}) "),
        _ => " [2] SFTP ".to_string(),
    };
    let tunnel_count = app.tunnels.active_count();
    let tunnels_label = if tunnel_count > 0 {
        format!(" [3] Tunnels ({tunnel_count} active) ")
    } else {
        " [3] Tunnels ".to_string()
    };

    let titles = vec![
        Line::from(" [1] Hosts "),
        Line::from(sftp_label),
        Line::from(tunnels_label),
        Line::from(" [4] Snippets "),
    ];

    let selected_idx = match app.active_tab {
        ActiveTab::Hosts => 0,
        ActiveTab::Sftp => 1,
        ActiveTab::Tunnels => 2,
        ActiveTab::Snippets => 3,
    };

    let tabs = Tabs::new(titles)
        .block(
            Block::default()
                .title(" ethyr — SSH, SFTP, Tunnels & Snippets ")
                .title_style(
                    Style::default()
                        .fg(theme::accent_mauve())
                        .add_modifier(Modifier::BOLD),
                )
                .borders(Borders::ALL)
                .border_style(theme::border_style(false)),
        )
        .select(selected_idx)
        .style(theme::muted_style())
        .highlight_style(
            Style::default()
                .fg(theme::accent_blue())
                .bg(theme::bg_highlight())
                .add_modifier(Modifier::BOLD),
        )
        .divider("│");

    frame.render_widget(tabs, area);
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    let status_style = match app.status.level {
        StatusLevel::Info => Style::default().fg(theme::accent_teal()),
        StatusLevel::Success => Style::default().fg(theme::accent_green()),
        StatusLevel::Error => Style::default()
            .fg(theme::accent_red())
            .add_modifier(Modifier::BOLD),
    };

    let hints = if area.width < 110 {
        match app.active_tab {
            ActiveTab::Hosts => "Enter:SSH  A:Attach  f:SFTP  /:Search  e:Edit  ?:Help  q:Quit",
            ActiveTab::Sftp => "Tab:Pane  u:Transfer  v:View  e:Edit  D:Diff  ?:Help  q:Quit",
            ActiveTab::Tunnels => "Enter:Toggle  a:New  d:Del  X:StopAll  ?:Help  q:Quit",
            ActiveTab::Snippets => "Enter:Run  t:Scope  Tab:Output  a:Add  ?:Help  q:Quit",
        }
    } else {
        match app.active_tab {
            ActiveTab::Hosts => {
                "Enter:SSH  A:Attach  S:Sessions  f:SFTP  u:User  w/|:Split  i:Stats  c:Key  m:Mark  x:Snippets  g:Tag  L/R:Route  ?:Help"
            }
            ActiveTab::Sftp => {
                "Tab:Pane  m:Mark  a:All  /:Filter  g:cd  o:Sort  D:Diff  S:Rsync  |:Split  u/Space:Transfer  v:Preview  e:$EDITOR  M:chmod  ?:Help"
            }
            ActiveTab::Tunnels => {
                "Enter/Space:Toggle  a:New Tunnel  d:Delete  X:Stop All  1:Hosts  2:SFTP  4:Snippets  ?:Help  q:Quit"
            }
            ActiveTab::Snippets => {
                "Enter/r:Run  t:Target Scope  Tab:Focus Output  J/K:Scroll  a:Add  e:Edit  d:Delete  1:Hosts  ?:Help  q:Quit"
            }
        }
    };

    let lines = vec![
        Line::from(vec![
            Span::styled(" ● ", status_style),
            Span::styled(&app.status.text, status_style),
        ]),
        Line::from(Span::styled(format!(" {hints}"), theme::muted_style())),
    ];

    frame.render_widget(Paragraph::new(lines), area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Modal, OverwriteGuardState};
    use crate::sftp::{FileEntry, TransferDirection};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn buffer_text(terminal: &Terminal<TestBackend>) -> String {
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                out.push_str(buf[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn renders_all_tabs_and_sftp_filenames_cleanly_at_80x24() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(
            &cfg,
            "# tags: prod\nHost api-prod\n    HostName 10.0.0.1\n    User deploy\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("config.local"), "local").unwrap();
        std::fs::write(dir.path().join("config.prod"), "prod").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.sftp.local_dir = dir.path().to_path_buf();
        app.sftp.refresh_local().unwrap();

        let backend = TestBackend::new(80, 24);
        let mut terminal = Terminal::new(backend).unwrap();

        // Render every tab at 80x24 without panicking and keep `?:Help` visible in footer.
        for tab in [
            ActiveTab::Hosts,
            ActiveTab::Sftp,
            ActiveTab::Tunnels,
            ActiveTab::Snippets,
        ] {
            app.active_tab = tab;
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(
                text.contains("?:Help"),
                "footer must keep ?:Help visible at 80x24 for {tab:?}"
            );
        }

        // Verify SFTP filenames are clearly readable at 80x24 (not crushed to 0 chars).
        app.active_tab = ActiveTab::Sftp;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let sftp_text = buffer_text(&terminal);
        assert!(
            sftp_text.contains("config.local"),
            "config.local must be readable at 80x24:\n{sftp_text}"
        );
        assert!(
            sftp_text.contains("config.prod"),
            "config.prod must be readable at 80x24:\n{sftp_text}"
        );

        // Verify Help modal scrolls to expose bottom sections at 80x24.
        app.modal = Modal::Help(20);
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let help_bottom = buffer_text(&terminal);
        assert!(
            help_bottom.contains("Snippets"),
            "scrolled Help modal at 80x24 must reach Snippets section:\n{help_bottom}"
        );

        // Verify OverwriteGuard modal with PROD warning renders cleanly at 80x24.
        app.modal = Modal::OverwriteGuard(OverwriteGuardState {
            direction: TransferDirection::Upload,
            items: vec![FileEntry {
                name: "config.prod".into(),
                path: "/tmp/config.prod".into(),
                is_dir: false,
                is_symlink: false,
                is_parent: false,
                size: 42,
                modified: None,
                mode: 0o644,
                permissions: "-rw-r--r--".into(),
            }],
            conflicts: vec!["config.prod".into()],
            destination_label: "api-prod:/srv/app".into(),
            is_prod_host: true,
        });
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let guard_text = buffer_text(&terminal);
        assert!(guard_text.contains("PROD"));
        assert!(guard_text.contains("config.prod"));
    }
}
