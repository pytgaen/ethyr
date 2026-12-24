pub mod bookmarks;
pub mod editor_view;
pub mod history;
pub mod hosts;
pub mod modals;
pub mod palette;
pub mod settings;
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

    if app.standalone_editor
        && let crate::app::Modal::MiniEditor(ed) = &mut app.modal
    {
        app.ui_rects.editor = editor_view::render_mini_editor_fullscreen(frame, ed);
        return;
    }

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
    if let crate::app::Modal::MiniEditor(ed) = &mut app.modal {
        app.ui_rects.editor = editor_view::render_mini_editor(frame, ed);
    } else {
        modals::render_modal(frame, app, &app.modal, app.host_key_policy());
    }
}

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let files_label = match &app.sftp.remote_alias {
        Some(alias) if app.sftp.remote_client.is_some() => format!(" [2] Files ({alias}) "),
        _ => " [2] Files ".to_string(),
    };
    let tunnel_count = app.tunnels.active_count();
    let tunnels_label = if tunnel_count > 0 {
        format!(" [3] Tunnels ({tunnel_count} active) ")
    } else {
        " [3] Tunnels ".to_string()
    };

    let titles = vec![
        Line::from(" [1] Hosts "),
        Line::from(files_label),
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
                .title(" ethyr — SSH, Files, Tunnels & Snippets ")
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
    use crate::actions::ActionId;

    let status_style = match app.status.level {
        StatusLevel::Info => Style::default().fg(theme::accent_teal()),
        StatusLevel::Success => Style::default().fg(theme::accent_green()),
        StatusLevel::Error => Style::default()
            .fg(theme::accent_red())
            .add_modifier(Modifier::BOLD),
    };

    let dual_pane = app.sftp.remote_client.is_some() || app.sftp.connecting;
    let kb = &app.settings.keybindings;
    let k = |id: ActionId| kb.label_for(id);

    let primary: Vec<(String, &'static str)> = match app.active_tab {
        ActiveTab::Hosts => vec![
            (k(ActionId::HostConnect), "SSH"),
            (k(ActionId::HostSftp), "Files"),
            (k(ActionId::HostAttach), "Attach"),
            (k(ActionId::HostAdd), "Add"),
            (k(ActionId::HostEdit), "Edit"),
            (k(ActionId::HostDelete), "Del"),
            (k(ActionId::HostSearch), "Search"),
            (k(ActionId::HostSessions), "Sess"),
            (k(ActionId::HostUserOverride), "User"),
            (k(ActionId::History), "Hist"),
            (k(ActionId::EditEthyrConfig), "Config"),
            (k(ActionId::ToggleInspector), "Insp"),
            (k(ActionId::HostTelemetry), "Stats"),
            (k(ActionId::HostCopyKey), "Key"),
            (k(ActionId::HostMark), "Mark"),
            (k(ActionId::HostPing), "Ping"),
            (k(ActionId::HostEditRawConfig), "ssh_cfg"),
            (k(ActionId::HostTagFilter), "Tag"),
            (k(ActionId::CycleTheme), "Theme"),
        ],
        ActiveTab::Sftp if dual_pane => vec![
            ("Tab".to_string(), "Pane"),
            (k(ActionId::FilesTransfer), "Xfer"),
            (k(ActionId::FilesMiniEdit), "Edit"),
            (k(ActionId::FilesPreview), "View"),
            (k(ActionId::FilesNewFile), "File"),
            (k(ActionId::FilesMkdir), "Dir"),
            (k(ActionId::OpenBookmarks), "Bm"),
            (k(ActionId::AddBookmark), "+Bm"),
            (k(ActionId::FilesRename), "Ren"),
            (k(ActionId::FilesDelete), "Del"),
            (k(ActionId::FilesExternalEdit), "$ED"),
            (k(ActionId::FilesChmod), "chmod"),
            (k(ActionId::FilesToggleDiff), "Diff"),
            (k(ActionId::FilesRsyncSync), "Rsync"),
            (k(ActionId::FilesGotoPath), "cd"),
            (k(ActionId::FilesDisconnect), "Disc"),
            (k(ActionId::EditEthyrConfig), "Config"),
        ],
        ActiveTab::Sftp => vec![
            ("Enter".to_string(), "Open"),
            ("Bksp".to_string(), "Up"),
            (k(ActionId::FilesMiniEdit), "Edit"),
            (k(ActionId::FilesPreview), "View"),
            (k(ActionId::FilesNewFile), "File"),
            (k(ActionId::FilesMkdir), "Dir"),
            (k(ActionId::FilesRename), "Ren"),
            (k(ActionId::FilesDelete), "Del"),
            (k(ActionId::OpenBookmarks), "Bm"),
            (k(ActionId::AddBookmark), "+Bm"),
            (k(ActionId::FilesExternalEdit), "$ED"),
            (k(ActionId::FilesFilter), "Filter"),
            (k(ActionId::FilesGotoPath), "cd"),
            (k(ActionId::FilesChmod), "chmod"),
            (k(ActionId::FilesToggleHidden), "Hidden"),
            (k(ActionId::EditEthyrConfig), "Config"),
            (k(ActionId::TabHosts), "Hosts"),
        ],
        ActiveTab::Tunnels => vec![
            (k(ActionId::TunnelToggle), "Toggle"),
            (k(ActionId::TunnelNew), "New"),
            (k(ActionId::TunnelDelete), "Del"),
            (k(ActionId::TunnelStopAll), "StopAll"),
            (k(ActionId::EditEthyrConfig), "Config"),
            (k(ActionId::History), "Hist"),
            (k(ActionId::CycleTheme), "Theme"),
            (k(ActionId::TabHosts), "Hosts"),
            (k(ActionId::TabFiles), "Files"),
            (k(ActionId::TabSnippets), "Snippets"),
        ],
        ActiveTab::Snippets => vec![
            (k(ActionId::SnippetRun), "Run"),
            (k(ActionId::SnippetCycleScope), "Scope"),
            ("Tab".to_string(), "Output"),
            (k(ActionId::SnippetAdd), "Add"),
            (k(ActionId::SnippetEdit), "Edit"),
            (k(ActionId::SnippetDelete), "Del"),
            ("J/K".to_string(), "Scroll"),
            (k(ActionId::EditEthyrConfig), "Config"),
            (k(ActionId::History), "Hist"),
            (k(ActionId::TabHosts), "Hosts"),
        ],
    };

    let palette_label = if area.width >= 100 { "Palette" } else { "Cmd" };
    let pinned: Vec<(String, &'static str)> = vec![
        (k(ActionId::CommandPalette), palette_label),
        (k(ActionId::Help), "Help"),
        (k(ActionId::Quit), "Quit"),
    ];

    let hints_line = pack_footer_hints(area.width as usize, &primary, &pinned);

    let lines = vec![
        Line::from(vec![
            Span::styled(" ● ", status_style),
            Span::styled(&app.status.text, status_style),
        ]),
        hints_line,
    ];

    frame.render_widget(Paragraph::new(lines), area);
}

/// Dynamically pack as many `(key, label)` hotkey badges as fit into `max_width`,
/// always reserving room for `pinned` essentials (`Ctrl+P:Palette`, `?:Help`, `q:Quit`).
fn pack_footer_hints(
    max_width: usize,
    primary: &[(String, &str)],
    pinned: &[(String, &str)],
) -> Line<'static> {
    let sep = if max_width >= 100 { "  " } else { " " };
    let sep_len = sep.len();
    let item_width = |(k, lbl): &(String, &str)| k.chars().count() + 1 + lbl.chars().count();

    let pinned_width: usize = pinned
        .iter()
        .enumerate()
        .map(|(i, item)| item_width(item) + if i > 0 { sep_len } else { 0 })
        .sum();

    let mut chosen: Vec<(String, String)> = Vec::new();
    let mut used = 1usize; // leading space
    let reserved_right = if pinned_width > 0 {
        pinned_width + sep_len
    } else {
        0
    };

    for item in primary {
        if item.0.is_empty() {
            continue;
        }
        let w = item_width(item) + if chosen.is_empty() { 0 } else { sep_len };
        if used + w + reserved_right <= max_width {
            used += w;
            chosen.push((item.0.clone(), item.1.to_string()));
        }
    }

    for item in pinned {
        if item.0.is_empty() {
            continue;
        }
        chosen.push((item.0.clone(), item.1.to_string()));
    }

    let mut spans: Vec<Span<'static>> = Vec::with_capacity(chosen.len() * 3 + 1);
    spans.push(Span::raw(" "));
    for (idx, (key, label)) in chosen.into_iter().enumerate() {
        if idx > 0 {
            spans.push(Span::raw(sep));
        }
        spans.push(Span::styled(key, theme::key_badge_style()));
        spans.push(Span::styled(format!(":{label}"), theme::muted_style()));
    }
    Line::from(spans)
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

        // Verify Files tab renders adaptive full-width local explorer when disconnected (no empty remote pane).
        app.active_tab = ActiveTab::Sftp;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let files_text = buffer_text(&terminal);
        assert!(
            files_text.contains("[2] Files"),
            "tab header must show [2] Files:\n{files_text}"
        );
        assert!(
            files_text.contains("Local Files:"),
            "disconnected Files tab must render full-width Local Files pane:\n{files_text}"
        );
        assert!(
            !files_text.contains("Remote: not connected"),
            "disconnected Files tab must not render an empty remote half-pane:\n{files_text}"
        );
        assert!(
            files_text.contains("config.local"),
            "config.local must be readable at 80x24:\n{files_text}"
        );
        assert!(
            files_text.contains("config.prod"),
            "config.prod must be readable at 80x24:\n{files_text}"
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

        // Verify built-in MiniEditor renders cleanly in both modal and standalone fullscreen modes at 80x24.
        let mut ed = crate::editor::MiniEditor::from_bytes(
            "config".into(),
            crate::editor::EditorTarget::SshConfig(dir.path().join("config")),
            b"# tags: prod\nHost api-prod\n    HostName 10.0.0.1\n",
        )
        .unwrap();
        ed.word_wrap = true;
        app.modal = Modal::MiniEditor(Box::new(ed));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let ed_text = buffer_text(&terminal);
        assert!(ed_text.contains("[SSH]"));
        assert!(ed_text.contains("[WRAP]"));
        assert!(ed_text.contains("Host api-prod"));
        assert!(ed_text.contains("Save"));

        app.standalone_editor = true;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let standalone_text = buffer_text(&terminal);
        assert!(standalone_text.contains("Host api-prod"));
        assert!(!standalone_text.contains("[1] Hosts"));
    }

    #[test]
    fn renders_all_tabs_and_v02_modals_across_responsive_breakpoints() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(
            &cfg,
            "# tags: prod\n# dir: /srv/application\nHost api-prod\n    HostName 10.0.0.1\n    User deploy\n",
        )
        .unwrap();
        std::fs::write(dir.path().join("app.log"), "hello").unwrap();

        let toml_cfg = crate::config::settings::parse_and_validate_str(
            &dir.path().join("config.toml"),
            "[keybindings.global]\ncommand_palette = \"ctrl+k\"\n",
        )
        .unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.apply_validated_config(&toml_cfg);
        app.sftp.local_dir = dir.path().to_path_buf();
        app.sftp.refresh_local().unwrap();
        app.bookmarks =
            crate::config::bookmarks::BookmarkStore::load_from(dir.path().join("bookmarks.json"));
        app.bookmarks
            .add(crate::config::bookmarks::Bookmark {
                name: "Logs".into(),
                path: "/var/log".into(),
                scope: crate::config::bookmarks::BookmarkScope::Local,
            })
            .unwrap();
        app.history =
            crate::config::history::HistoryStore::load_from(dir.path().join("history.json"));
        app.record_history(
            "api-prod",
            Some("deploy"),
            crate::config::history::ConnectionKind::Sftp,
            None,
        );

        // Spec §11: render all 4 tabs + new modals at 72x24, 80x24, 120x30, 160x40
        for (w, h) in [(72, 24), (80, 24), (120, 30), (160, 40)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();

            for tab in [
                ActiveTab::Hosts,
                ActiveTab::Sftp,
                ActiveTab::Tunnels,
                ActiveTab::Snippets,
            ] {
                app.active_tab = tab;
                app.modal = Modal::None;
                terminal.draw(|f| render(f, &mut app)).unwrap();
                let txt = buffer_text(&terminal);
                assert!(txt.contains("Help"), "missing Help hint at {w}x{h} {tab:?}");
                if tab == ActiveTab::Hosts && w >= 120 {
                    // Inspector shows PROTECTED guard and LandingDir
                    assert!(
                        txt.contains("PROTECTED"),
                        "expected PROTECTED guard at {w}x{h}"
                    );
                    assert!(
                        txt.contains("/srv/application"),
                        "expected LandingDir at {w}x{h}"
                    );
                    // Dynamic footer reveals Add / Edit / Del / Config on wider terminals
                    assert!(
                        txt.contains("Add"),
                        "expected Add in wide footer at {w}x{h}"
                    );
                    assert!(
                        txt.contains("Config"),
                        "expected Config in wide footer at {w}x{h}"
                    );
                }
                if tab == ActiveTab::Hosts && w < 80 {
                    // Below 80 cols, Inspector collapses automatically
                    assert!(
                        !txt.contains("Inspector"),
                        "Inspector must hide below 80 cols"
                    );
                }
            }

            // Palette renders with target header
            app.active_tab = ActiveTab::Hosts;
            app.open_command_palette();
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let pal = buffer_text(&terminal);
            assert!(pal.contains("Command Palette"));
            assert!(pal.contains("deploy@api-prod"));

            // Help modal reflects custom keybinding `Ctrl+K` from config.toml
            app.modal = Modal::Help(0);
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let help = buffer_text(&terminal);
            assert!(
                help.contains("Ctrl+K"),
                "Help must show custom keybinding Ctrl+K:\n{help}"
            );

            // Bookmarks modal
            app.active_tab = ActiveTab::Sftp;
            app.open_bookmarks_modal();
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let bm = buffer_text(&terminal);
            assert!(bm.contains("Bookmarks"));
            assert!(bm.contains("Logs"));

            // History modal
            app.open_history_modal();
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let hist = buffer_text(&terminal);
            assert!(hist.contains("Connection History"));
            assert!(hist.contains("deploy@api-prod"));

            // Settings interactive modal renders cleanly across all breakpoints
            app.open_settings_modal();
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let set_txt = buffer_text(&terminal);
            assert!(set_txt.contains("Settings"));
            assert!(set_txt.contains("Color Theme"));
            assert!(set_txt.contains("Default:"));

            // HostKeyDiag modal
            app.modal = Modal::HostKeyDiag(crate::app::HostKeyDiagModalState {
                diagnostic: crate::ssh::known_hosts::HostKeyDiagnostic {
                    kind: crate::ssh::known_hosts::HostKeyFailureKind::ChangedHostKey,
                    alias: "api-prod".into(),
                    target: "deploy@10.0.0.1".into(),
                    port: 22,
                    known_hosts_path: Some(dir.path().join("known_hosts")),
                    line_number: Some(4),
                    key_type: Some("ED25519".into()),
                    presented_fingerprint: Some("SHA256:testfp".into()),
                    raw_error: "changed".into(),
                },
                verified_out_of_band: false,
            });
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let diag = buffer_text(&terminal);
            assert!(diag.contains("HOST KEY CHANGED"));
            assert!(diag.contains("SHA256:testfp"));
        }
    }
}
