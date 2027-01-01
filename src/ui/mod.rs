pub mod bookmarks;
pub mod editor_syntax;
pub mod editor_view;
pub mod git_tower;
pub mod help;
pub mod history;
pub mod hosts;
pub mod modals;
pub mod palette;
pub mod settings;
pub mod sftp_view;
pub mod snippets;
mod sync;
pub mod text;
pub mod theme;
pub mod tunnels;
pub mod window_keys;

use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph, Tabs, Wrap};

use crate::app::{ActiveTab, App, SftpPane, StatusLevel};

/// A bar of one line: `lead`, then as many `extras` as fit.
fn one_line_bar(width: u16, lead: Vec<Span<'static>>, extras: &[String]) -> Line<'static> {
    let mut line = Line::from(lead);
    for extra in extras {
        let extra = format!("  {extra}");
        if line.width() + text::width(&extra) > width as usize {
            break;
        }
        line.push_span(Span::styled(extra, theme::muted_style()));
    }
    line
}

/// Rows the status message needs: long errors hold paths the user must be able to read.
fn status_rows(app: &App, width: u16) -> u16 {
    text::wrapped_rows(&format!(" ● {}", app.status.text), width as usize).min(3) as u16
}

/// A row for the keys of the tab, that large windows cover: they show their own.
fn keys_rows(app: &App) -> u16 {
    use crate::app::Modal;
    let covered = matches!(
        app.modal,
        Modal::MiniEditor(_) | Modal::GitTower(_) | Modal::FilePreview(_) | Modal::FileDiff(_)
    );
    u16::from(!covered)
}

pub fn render(frame: &mut Frame, app: &mut App) {
    theme::set_theme(app.active_theme());

    // Paint an explicit surface background + primary text for RGB themes so dark themes stay
    // legible on light terminals (and light themes on dark terminals), while leaving ANSI/NO_COLOR
    // transparent to the user's native terminal palette.
    if theme::has_explicit_bg() {
        frame.render_widget(
            Block::default().style(
                Style::default()
                    .bg(theme::bg_surface())
                    .fg(theme::text_primary()),
            ),
            frame.area(),
        );
    }

    if app.standalone_editor
        && let crate::app::Modal::MiniEditor(ed) = &mut app.modal
    {
        app.ui_rects.editor = editor_view::render_mini_editor(frame, frame.area(), ed);
        render_window_help(frame, app);
        return;
    }

    let footer_rows = status_rows(app, frame.area().width) + keys_rows(app);
    let layout = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1),
            Constraint::Min(8),
            Constraint::Length(footer_rows),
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
    app.ui_rects.buttons.clear();
    app.ui_rects.modal_list = crate::app::ModalListRect::default();
    // Large windows cover everything but the messages.
    let above_footer = layout[0].union(layout[1]);
    if let crate::app::Modal::MiniEditor(ed) = &mut app.modal {
        app.ui_rects.editor = editor_view::render_mini_editor(frame, above_footer, ed);
    } else if let crate::app::Modal::GitTower(state) = &app.modal {
        let previous = &app.ui_rects.git_tower;
        app.ui_rects.git_tower =
            git_tower::render_git_tower_modal(frame, above_footer, state, previous);
    } else {
        if let crate::app::Modal::Help(help) = &app.modal {
            app.ui_rects.help_max_scroll = help::max_scroll(frame.area(), help, app);
        }
        if matches!(app.modal, crate::app::Modal::SyncRun) {
            app.ui_rects.sync_max_scroll = sync::max_scroll(frame.area(), app);
        }
        let (buttons, modal_list) = modals::render_modal(frame, above_footer, app, &app.modal);
        app.ui_rects.buttons = buttons;
        app.ui_rects.modal_list = modal_list;
    }
    render_window_help(frame, app);
}

/// The keys of the open window, over it.
fn render_window_help(frame: &mut Frame, app: &mut App) {
    if let Some(help) = &app.window_help
        && !matches!(app.modal, crate::app::Modal::None)
    {
        app.ui_rects.help_max_scroll = help::max_scroll(frame.area(), help, app);
        help::render_help_modal(frame, help, app);
    }
}

const NAME: &str = "ethyr ";

fn render_header(frame: &mut Frame, area: Rect, app: &App) {
    let selected_idx = match app.active_tab {
        ActiveTab::Hosts => 0,
        ActiveTab::Sftp => 1,
        ActiveTab::Tunnels => 2,
        ActiveTab::Snippets => 3,
    };

    let labels = app.tab_labels();
    // Each label has a space on both sides, then a divider.
    let used: usize = labels.iter().map(|label| text::width(label) + 3).sum();
    let tabs = Tabs::new(labels)
        .select(selected_idx)
        .style(theme::muted_style())
        .highlight_style(theme::tab_highlight_style())
        .divider("│");

    frame.render_widget(tabs, area);
    if area.width as usize > used + text::width(NAME) {
        let name = Line::from(Span::styled(NAME, theme::title_style())).right_aligned();
        frame.render_widget(name, area);
    }
}

struct FooterHint {
    key: String,
    label: &'static str,
    shift: bool,
    /// Shown whether Shift is held or not.
    always: bool,
}

impl FooterHint {
    fn fixed(key: &str, label: &'static str) -> Self {
        Self {
            key: key.to_string(),
            label,
            shift: false,
            always: false,
        }
    }
}

/// The keys of the current tab.
fn tab_hints(app: &App) -> Vec<FooterHint> {
    use crate::actions::ActionId;

    let remote_dual = app.sftp.has_remote();
    let local_dual = app.sftp.is_local_dual_pane();
    let dual = remote_dual || local_dual;
    let kb = &app.settings.keybindings;
    let act = |id: ActionId, label: &'static str| FooterHint {
        key: kb.label_for(id),
        label,
        shift: kb.is_shift_layer(id),
        always: false,
    };

    let mut hints = match app.active_tab {
        ActiveTab::Hosts => vec![
            act(ActionId::HostConnect, "SSH"),
            act(ActionId::HostSftp, "Files"),
            act(ActionId::HostAttach, "Attach"),
            act(ActionId::HostSessions, "Sess"),
            act(ActionId::HostSearch, "Search"),
            act(ActionId::HostTagFilter, "Tag"),
            act(ActionId::HostMark, "Mark"),
            act(ActionId::HostManage, "Manage"),
            act(ActionId::EditEthyrConfig, "Config"),
            act(ActionId::HostPing, "Ping"),
            act(ActionId::History, "Hist"),
            act(ActionId::HostUserOverride, "User"),
            act(ActionId::HostTelemetry, "Stats"),
            act(ActionId::ToggleInspector, "Insp"),
            act(ActionId::HostPingAll, "PingAll"),
            act(ActionId::HostEdit, "Edit"),
            act(ActionId::HostCopyKey, "Key"),
            act(ActionId::HostGroupToggle, "Group"),
            act(ActionId::HostSort, "Sort"),
            act(ActionId::HostToggleGit, "Git"),
            act(ActionId::HostToggleTailscaleAll, "TSAll"),
            act(ActionId::HostGlobalRoute, "Route"),
            act(ActionId::HostPerHostRoute, "HostRt"),
            act(ActionId::HostPin, "Pin"),
            act(ActionId::Refresh, "Reload"),
            act(ActionId::CycleTheme, "Theme"),
        ],
        ActiveTab::Sftp if remote_dual => vec![
            FooterHint::fixed("Tab", "Pane"),
            act(ActionId::FilesTransfer, "Copy"),
            act(ActionId::FilesMove, "Move"),
            FooterHint::fixed("Space", "Mark"),
            act(ActionId::FilesRsyncSync, "Rsync"),
            act(ActionId::FilesFind, "Find"),
            act(ActionId::FilesMiniEdit, "Edit"),
            act(ActionId::FilesPreview, "View"),
            act(ActionId::FilesMkdir, "Dir"),
            act(ActionId::FilesRunAction, "Act"),
            act(ActionId::FilesWhaleMode, "Usage"),
            act(ActionId::FilesSsh, "SSH"),
            act(ActionId::FilesNewFile, "File"),
            act(ActionId::FilesTransferOptions, "Copy…"),
            act(ActionId::OpenBookmarks, "Bm"),
            act(ActionId::AddBookmark, "+Bm"),
            act(ActionId::FilesRename, "Ren"),
            act(ActionId::FilesDelete, "Del"),
            act(ActionId::FilesExternalEdit, "$ED"),
            act(ActionId::FilesChmod, "chmod"),
            act(ActionId::FilesToggleDiff, "Diff"),
            act(ActionId::FilesContentDiff, "FDiff"),
            act(ActionId::FilesGitTower, "Git"),
            act(ActionId::FilesDirSize, "Size"),
            act(ActionId::FilesCopyPath, "Path"),
            act(ActionId::FilesAttach, "Attach"),
            act(ActionId::FilesGotoPath, "cd"),
            act(ActionId::FilesFilter, "Filter"),
            act(ActionId::FilesToggleHidden, "Hidden"),
            act(ActionId::Refresh, "Refr"),
            act(ActionId::FilesDisconnect, "Disc"),
            act(ActionId::EditEthyrConfig, "Config"),
            act(ActionId::CycleTheme, "Theme"),
        ],
        ActiveTab::Sftp if local_dual => vec![
            FooterHint::fixed("Tab", "Pane"),
            act(ActionId::FilesTransfer, "Copy"),
            act(ActionId::FilesMove, "Move"),
            FooterHint::fixed("Space", "Mark"),
            act(ActionId::FilesRsyncSync, "Rsync"),
            act(ActionId::FilesToggleDualPane, "1-Pane"),
            act(ActionId::FilesFind, "Find"),
            act(ActionId::FilesWhaleMode, "Usage"),
            act(ActionId::FilesRunAction, "Act"),
            act(ActionId::FilesMiniEdit, "Edit"),
            act(ActionId::FilesPreview, "View"),
            act(ActionId::FilesNewFile, "File"),
            act(ActionId::FilesMkdir, "Dir"),
            act(ActionId::FilesTransferOptions, "Copy…"),
            act(ActionId::OpenBookmarks, "Bm"),
            act(ActionId::AddBookmark, "+Bm"),
            act(ActionId::FilesRename, "Ren"),
            act(ActionId::FilesDelete, "Del"),
            act(ActionId::FilesExternalEdit, "$ED"),
            act(ActionId::FilesChmod, "chmod"),
            act(ActionId::FilesToggleDiff, "Diff"),
            act(ActionId::FilesContentDiff, "FDiff"),
            act(ActionId::FilesGitTower, "Git"),
            act(ActionId::FilesDirSize, "Size"),
            act(ActionId::FilesCopyPath, "Path"),
            act(ActionId::FilesGotoPath, "cd"),
            act(ActionId::FilesFilter, "Filter"),
            act(ActionId::FilesToggleHidden, "Hidden"),
            act(ActionId::Refresh, "Refr"),
            act(ActionId::EditEthyrConfig, "Config"),
            act(ActionId::TabHosts, "Hosts"),
            act(ActionId::CycleTheme, "Theme"),
        ],
        ActiveTab::Sftp => vec![
            FooterHint::fixed("Enter", "Open"),
            FooterHint::fixed("Bksp", "Up"),
            FooterHint::fixed("Space", "Mark"),
            act(ActionId::FilesToggleDualPane, "Dual"),
            act(ActionId::FilesFind, "Find"),
            act(ActionId::FilesWhaleMode, "Usage"),
            act(ActionId::FilesRunAction, "Act"),
            act(ActionId::FilesMiniEdit, "Edit"),
            act(ActionId::FilesPreview, "View"),
            act(ActionId::FilesNewFile, "File"),
            act(ActionId::FilesMkdir, "Dir"),
            act(ActionId::FilesRename, "Ren"),
            act(ActionId::FilesDelete, "Del"),
            act(ActionId::OpenBookmarks, "Bm"),
            act(ActionId::AddBookmark, "+Bm"),
            act(ActionId::FilesExternalEdit, "$ED"),
            act(ActionId::FilesGitTower, "Git"),
            act(ActionId::FilesDirSize, "Size"),
            act(ActionId::FilesCopyPath, "Path"),
            act(ActionId::FilesFilter, "Filter"),
            act(ActionId::FilesGotoPath, "cd"),
            act(ActionId::FilesChmod, "chmod"),
            act(ActionId::FilesToggleHidden, "Hidden"),
            act(ActionId::Refresh, "Refr"),
            act(ActionId::EditEthyrConfig, "Config"),
            act(ActionId::TabHosts, "Hosts"),
            act(ActionId::CycleTheme, "Theme"),
        ],
        ActiveTab::Tunnels => vec![
            act(ActionId::TunnelToggle, "Toggle"),
            act(ActionId::TunnelNew, "New"),
            act(ActionId::TunnelDelete, "Del"),
            act(ActionId::TunnelStopAll, "StopAll"),
            act(ActionId::Refresh, "Refresh"),
            act(ActionId::EditEthyrConfig, "Config"),
            act(ActionId::History, "Hist"),
            act(ActionId::CycleTheme, "Theme"),
            act(ActionId::TabHosts, "Hosts"),
            act(ActionId::TabFiles, "Files"),
            act(ActionId::TabSnippets, "Snippets"),
        ],
        ActiveTab::Snippets => vec![
            act(ActionId::SnippetRun, "Run"),
            act(ActionId::SnippetCycleScope, "Scope"),
            FooterHint::fixed("Tab", "Output"),
            act(ActionId::SnippetAdd, "Add"),
            act(ActionId::SnippetEdit, "Edit"),
            act(ActionId::SnippetDelete, "Del"),
            act(ActionId::Refresh, "Refresh"),
            FooterHint {
                shift: true,
                ..FooterHint::fixed("J/K", "Scroll")
            },
            act(ActionId::EditEthyrConfig, "Config"),
            act(ActionId::History, "Hist"),
            act(ActionId::TabHosts, "Hosts"),
            act(ActionId::CycleTheme, "Theme"),
        ],
    };

    if app.active_tab == ActiveTab::Sftp {
        let (repository, marked, found, entry) = match app.sftp.active_pane {
            SftpPane::Local => (
                app.sftp.local_git.is_some(),
                !app.sftp.local_marked.is_empty(),
                app.sftp.local_panelized.is_some(),
                app.sftp.selected_local(),
            ),
            SftpPane::Remote => (
                app.sftp.remote_git.is_some(),
                !app.sftp.remote_marked.is_empty(),
                app.sftp.remote_panelized.is_some(),
                app.sftp.selected_remote(),
            ),
        };
        let git = repository.then(|| FooterHint {
            always: true,
            ..act(ActionId::FilesGitTower, "Git")
        });
        let copy = act(ActionId::FilesTransfer, "Copy");
        let move_away = act(ActionId::FilesMove, "Move");
        let to_other_pane = [copy, move_away].into_iter().filter(|_| dual);

        // What can be done now with the marks, or else with the entry under the cursor.
        let mut first: Vec<FooterHint> = Vec::new();
        if marked {
            first.extend(to_other_pane);
            first.push(act(ActionId::FilesDelete, "Del"));
            first.push(act(ActionId::FilesStageToggle, "Basket"));
            first.push(FooterHint::fixed("Esc", "Unmark"));
            first.extend(git);
        } else {
            first.extend(git);
            match entry {
                Some(_) if found => first.push(FooterHint::fixed("Enter", "Go there")),
                Some(entry) if !entry.is_dir => {
                    first.push(FooterHint::fixed("Enter", "View"));
                    first.push(act(ActionId::FilesMiniEdit, "Edit"));
                }
                _ => first.push(FooterHint::fixed("Enter", "Open")),
            }
        }
        hints.retain(|hint| first.iter().all(|other| other.key != hint.key));
        first.append(&mut hints);
        return first;
    }
    hints
}

fn render_footer(frame: &mut Frame, area: Rect, app: &App) {
    use crate::actions::ActionId;
    use crate::app::Modal;

    let status_style = match app.status.level {
        StatusLevel::Info => Style::default().fg(theme::accent_teal()),
        StatusLevel::Success => Style::default().fg(theme::accent_green()),
        StatusLevel::Error => Style::default()
            .fg(theme::accent_red())
            .add_modifier(Modifier::BOLD),
    };

    // Only keys that work right now: a window or a text field takes all of them. Windows show their
    // own keys, so that there is nothing to add here.
    let kb = &app.settings.keybindings;
    let in_window = !matches!(app.modal, Modal::None);
    let typing = !in_window && app.is_inline_text_input();
    let all_hints = if in_window {
        Vec::new()
    } else if typing {
        vec![
            FooterHint::fixed("Enter", "Apply"),
            FooterHint::fixed("Esc", "Clear"),
            FooterHint::fixed("↑↓", "Select"),
        ]
    } else if app.active_tab == ActiveTab::Sftp
        && app.sftp.pane_failure(app.sftp.active_pane).is_some()
    {
        vec![
            FooterHint::fixed("Enter", "Retry"),
            FooterHint::fixed("Esc", "Close pane"),
            FooterHint::fixed("Tab", "Pane"),
        ]
    } else {
        tab_hints(app)
    };

    let has_shift_hints = all_hints.iter().any(|h| h.shift && !h.key.is_empty());
    let show_shift_layer = app.shift_held && !in_window && !typing;

    let primary: Vec<(String, &'static str)> = if show_shift_layer {
        all_hints
            .into_iter()
            .filter(|h| h.shift || h.always)
            .map(|h| (h.key, h.label))
            .collect()
    } else if app.keyboard_enhanced && has_shift_hints {
        all_hints
            .into_iter()
            .filter(|h| !h.shift || h.always)
            .map(|h| (h.key, h.label))
            .collect()
    } else {
        all_hints.into_iter().map(|h| (h.key, h.label)).collect()
    };

    let palette_label = if area.width >= 100 { "Palette" } else { "Cmd" };
    let mut pinned: Vec<(String, &'static str)> = Vec::new();
    if in_window {
    } else if typing {
        pinned.push((kb.label_for(ActionId::CommandPalette), palette_label));
        pinned.push(("Ctrl+C".to_string(), "Quit"));
    } else if show_shift_layer {
        pinned.push((kb.label_for(ActionId::Help), "Help"));
    } else {
        if app.keyboard_enhanced && has_shift_hints {
            let shift_key = if area.width >= 100 { "Shift" } else { "⇧" };
            pinned.push((shift_key.to_string(), "More"));
        }
        pinned.push((kb.label_for(ActionId::CommandPalette), palette_label));
        pinned.push((kb.label_for(ActionId::Help), "Help"));
        pinned.push((kb.label_for(ActionId::Quit), "Quit"));
    }

    let leading_badge = show_shift_layer.then_some(" ⇧ SHIFT ");
    let hints_line = pack_footer_hints(area.width as usize, leading_badge, &primary, &pinned);

    let [status_area, hints_area] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(keys_rows(app))]).areas(area);
    let status = if app.status.text.is_empty() {
        Line::default()
    } else {
        Line::from(vec![
            Span::styled(" ● ", status_style),
            Span::styled(&app.status.text, status_style),
        ])
    };
    frame.render_widget(
        Paragraph::new(status).wrap(Wrap { trim: false }),
        status_area,
    );
    frame.render_widget(Paragraph::new(hints_line), hints_area);
}

/// Dynamically pack as many `(key, label)` hotkey badges as fit into `max_width`,
/// always reserving room for `pinned` essentials (`Ctrl+P:Palette`, `?:Help`, `q:Quit`),
/// showing a compact `…` overflow marker when primary hints are hidden, and safely dropping
/// lower-priority pinned badges on ultra-narrow terminals (`<35` cols) instead of clipping.
fn pack_footer_hints(
    max_width: usize,
    leading_badge: Option<&'static str>,
    primary: &[(String, &str)],
    pinned: &[(String, &str)],
) -> Line<'static> {
    let sep = if max_width >= 100 { "  " } else { " " };
    let sep_len = sep.len();
    let item_width = |(k, lbl): &(String, &str)| text::width(k) + 1 + text::width(lbl);

    let mut used = match leading_badge {
        Some(badge) => text::width(badge) + 1,
        None => 1usize, // leading space
    };

    // Select pinned badges from right to left (highest priority: Quit, Help, Palette, More)
    // so ultra-narrow terminals (<35 cols) never clip a badge in half.
    let mut kept_pinned: Vec<(String, String)> = Vec::new();
    let mut pinned_width = 0usize;
    for item in pinned.iter().rev() {
        if item.0.is_empty() {
            continue;
        }
        let w = item_width(item) + if kept_pinned.is_empty() { 0 } else { sep_len };
        if used + pinned_width + w <= max_width {
            pinned_width += w;
            kept_pinned.push((item.0.clone(), item.1.to_string()));
        }
    }
    kept_pinned.reverse();

    let mut chosen: Vec<(String, String)> = Vec::new();
    let reserved_right = if pinned_width > 0 {
        pinned_width + sep_len
    } else {
        0
    };

    let mut skipped_primary = false;
    for item in primary {
        if item.0.is_empty() {
            continue;
        }
        let w = item_width(item) + if chosen.is_empty() { 0 } else { sep_len };
        if used + w + reserved_right <= max_width {
            used += w;
            chosen.push((item.0.clone(), item.1.to_string()));
        } else {
            skipped_primary = true;
        }
    }

    let overflow_marker = if skipped_primary {
        let marker_w = 1 + if chosen.is_empty() { 0 } else { sep_len };
        used + marker_w + reserved_right <= max_width
    } else {
        false
    };

    let mut spans: Vec<Span<'static>> =
        Vec::with_capacity((chosen.len() + kept_pinned.len()) * 3 + 4);
    if let Some(badge) = leading_badge {
        spans.push(Span::styled(
            badge,
            Style::default()
                .fg(theme::bg_surface())
                .bg(theme::accent_yellow())
                .add_modifier(Modifier::BOLD),
        ));
        if !chosen.is_empty() || !kept_pinned.is_empty() {
            spans.push(Span::raw(" "));
        }
    } else {
        spans.push(Span::raw(" "));
    }
    let mut printed = 0usize;
    for (key, label) in chosen {
        if printed > 0 {
            spans.push(Span::raw(sep));
        }
        spans.push(Span::styled(key, theme::key_badge_style()));
        spans.push(Span::styled(format!(":{label}"), theme::muted_style()));
        printed += 1;
    }
    if overflow_marker {
        if printed > 0 {
            spans.push(Span::raw(sep));
        }
        spans.push(Span::styled("…", theme::muted_style()));
        printed += 1;
    }
    for (key, label) in kept_pinned {
        if printed > 0 {
            spans.push(Span::raw(sep));
        }
        spans.push(Span::styled(key, theme::key_badge_style()));
        spans.push(Span::styled(format!(":{label}"), theme::muted_style()));
        printed += 1;
    }
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{Modal, OverwriteGuardState};
    use crate::sftp::{FileEntry, TransferDirection};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    #[test]
    fn clicks_find_the_branch_below_the_title_of_the_remote_ones() {
        use crate::app::GitTowerState;
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(&cfg, "Host web\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        let bundle = crate::git::parse_tower_bundle(
            "ROOT\t/srv/app\n---BRANCHES---\n\
             *\trefs/heads/feature/ours\tfeature/ours\tbbb2222\t\t\t\t1 day ago\tours\n \
             \trefs/heads/main\tmain\taaa1111\torigin/main\t[behind 2]\t\t2 days ago\tfirst\n \
             \trefs/remotes/origin/main\torigin/main\teee5555\t\t\t\t1 day ago\tthird\n \
             \trefs/remotes/origin/theirs\torigin/theirs\tccc3333\t\t\t\t1 day ago\ttheirs\n\
             ---TOPOLOGY---\nbbb2222 aaa1111\nccc3333 ddd4444\neee5555 ddd4444\n\
             ddd4444 aaa1111\naaa1111\n",
        );
        let target = crate::git::GitTarget::Local {
            dir: dir.path().to_string_lossy().into_owned(),
        };
        let mut tower = GitTowerState::new(SftpPane::Local, target, Default::default());
        tower.bundle = bundle;
        app.modal = Modal::GitTower(Box::new(tower));
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        let selected = |app: &App| match &app.modal {
            Modal::GitTower(tower) => tower.selected_branch().unwrap().name.clone(),
            _ => panic!("the window was closed"),
        };
        assert_eq!(
            selected(&app),
            "feature/ours",
            "the current branch comes first"
        );

        for width in [80, 120] {
            let mut terminal = Terminal::new(TestBackend::new(width, 30)).unwrap();
            for (needle, expected) in [
                ("origin/theirs", "origin/theirs"),
                ("Only on origin (1)", "origin/theirs"),
                ("● main", "main"),
                ("Only on origin (1)", "main"),
                ("feature/ours", "feature/ours"),
            ] {
                terminal.draw(|f| render(f, &mut app)).unwrap();
                let row = buffer_text(&terminal)
                    .lines()
                    .position(|line| line.contains(needle))
                    .unwrap();
                app.handle_mouse(MouseEvent {
                    kind: MouseEventKind::Down(MouseButton::Left),
                    column: 10,
                    row: row as u16,
                    modifiers: KeyModifiers::NONE,
                });
                assert_eq!(selected(&app), expected, "{needle}");
            }
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let text = buffer_text(&terminal);
            assert!(text.contains("↓2 to pull"), "{text}");
            assert!(text.contains("↑1 ↓1 vs main"), "{text}");
            assert!(text.contains("└─ ◉ feature/ours"), "{text}");
        }
    }

    /// What the window asks Git for in the background.
    fn compare_selection(tower: &mut crate::app::GitTowerState, repo: &std::path::Path) {
        let what = tower.comparison_spec().unwrap();
        let payload = crate::git::fetch_local_ref_changes_blocking(repo, &what).unwrap();
        tower.ref_diff = crate::git::GitRefDiffSummary {
            label: what.label,
            kind: what.kind,
            left_ref: payload.resolved_left,
            right_ref: what.right,
            files: payload.files,
            commit_meta: payload.commit_meta,
            mini_graph: payload.mini_graph,
            loading: false,
            error: None,
        };
    }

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

        // Help starts with the current tab and scrolls down to the last section.
        app.modal = Modal::Help(Default::default());
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let help_top = buffer_text(&terminal);
        assert!(help_top.contains("[2] Files (this tab)"), "{help_top}");
        app.handle_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let help_bottom = buffer_text(&terminal);
        assert!(help_bottom.contains("[4] Snippets"), "{help_bottom}");
        assert!(help_bottom.contains("Scroll the output"), "{help_bottom}");

        // Verify OverwriteGuard modal with PROD warning renders cleanly at 80x24.
        app.modal = Modal::OverwriteGuard(OverwriteGuardState {
            direction: TransferDirection::Upload,
            op: crate::sftp::TransferOp::Copy,
            items: vec![FileEntry {
                name: "config.prod".into(),
                path: "/tmp/config.prod".into(),
                is_dir: false,
                is_symlink: false,
                is_parent: false,
                is_hidden_summary: false,
                size: 42,
                disk_usage: None,
                modified: None,
                mode: 0o644,
                permissions: "-rw-r--r--".into(),
            }],
            conflicts: vec!["config.prod".into()],
            destination_label: "api-prod:/srv/app".into(),
            protected_alias: Some("api-prod".into()),
            typed: String::new(),
            preserve: crate::sftp::PreserveAttrs::default(),
        });
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let guard_text = buffer_text(&terminal);
        assert!(guard_text.contains("'api-prod' is a protected host"));
        assert!(guard_text.contains("Type api-prod to confirm"));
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
        assert!(ed_text.contains("Ctrl+S save"));

        app.standalone_editor = true;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let standalone_text = buffer_text(&terminal);
        assert!(standalone_text.contains("Host api-prod"));
        assert!(!standalone_text.contains("[1] Hosts"));
    }

    #[test]
    fn the_transfer_gauge_is_about_the_whole_directory() {
        use crate::sftp::{FileTotal, TransferDirection, TransferProgress, TransferSize};
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = dir.path().to_path_buf();
        let mut shown = |size, copied, file: &str| {
            app.sftp.transfer = Some(TransferProgress {
                direction: TransferDirection::Download,
                file_name: file.into(),
                transferred: 3 << 20,
                total: 4 << 20,
                copied,
                size,
                bytes_per_sec: 100.0 * 1024.0 * 1024.0,
                eta_secs: Some(3599),
            });
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal.draw(|f| render(f, &mut app)).unwrap();
            buffer_text(&terminal)
        };
        let total = |files, bytes| FileTotal { files, bytes };
        let long = "a-rather-long-file-name-that-cannot-fit-here.tar.gz";

        // Widest case at 80 columns: nothing is cut, the current file is still told apart.
        let known = TransferSize::Known(total(3456, 1023 << 20));
        let text = shown(known, total(1234, 512 << 20), long);
        for part in [
            "Active Transfer (Ctrl+X to cancel)",
            "↓ Download a-r",
            "tar.gz (75%)",
            "1234/3456 files — 512.0 MB / 1023.0 MB (50%)  •  100.0 MB/s  •  ETA 59m59s",
        ] {
            assert!(text.contains(part), "{part:?} missing:\n{text}");
        }

        let text = shown(TransferSize::Counting, total(12, 5 << 20), "a.txt");
        assert!(text.contains("12 files — 5.0 MB"), "{text}");
        assert!(text.contains("counting the rest…"), "{text}");

        let text = shown(
            TransferSize::Known(total(1, 4 << 20)),
            total(0, 3 << 20),
            "a.txt",
        );
        assert!(
            text.contains("↓ Download a.txt — 3.0 MB / 4.0 MB (75%)"),
            "{text}"
        );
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
                    let footer = txt.lines().last().unwrap();
                    assert!(footer.contains("a:Attach"), "{w}x{h}: {footer}");
                    assert!(footer.contains("h:Manage"), "{w}x{h}: {footer}");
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
            app.modal = Modal::Help(Default::default());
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

    #[test]
    fn footer_switches_to_shift_layer_when_shift_is_held_and_shows_y_for_rsync() {
        use crossterm::event::{KeyEventKind, ModifierKeyCode};

        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.keyboard_enhanced = true;

        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();

        // Hosts tab: normal layer hides Shift-only shortcuts and shows Shift:More.
        app.active_tab = ActiveTab::Hosts;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let hosts_base = buffer_text(&terminal);
        let footer = hosts_base.lines().last().unwrap();
        assert!(footer.contains("Enter:SSH"), "footer: {footer}");
        assert!(footer.contains("Shift:More"), "footer: {footer}");
        assert!(footer.contains("a:Attach"), "footer: {footer}");
        assert!(!footer.contains("P:PingAll"), "footer: {footer}");

        // Press LeftShift -> footer flips to Shift layer.
        app.handle_key_event(KeyEvent::new_with_kind(
            KeyCode::Modifier(ModifierKeyCode::LeftShift),
            KeyModifiers::SHIFT,
            KeyEventKind::Press,
        ));
        assert!(app.shift_held);
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let hosts_shift = buffer_text(&terminal);
        let footer = hosts_shift.lines().last().unwrap();
        assert!(footer.contains("⇧ SHIFT"), "footer: {footer}");
        assert!(!footer.contains("a:Attach"), "footer: {footer}");
        assert!(footer.contains("S:Sess"), "footer: {footer}");
        assert!(footer.contains("P:PingAll"), "footer: {footer}");
        assert!(footer.contains("I:Insp"), "footer: {footer}");
        assert!(!footer.contains("Enter:SSH"), "footer: {footer}");

        // Holding RightShift too, then releasing LeftShift keeps Shift layer active.
        app.handle_key_event(KeyEvent::new_with_kind(
            KeyCode::Modifier(ModifierKeyCode::RightShift),
            KeyModifiers::SHIFT,
            KeyEventKind::Press,
        ));
        app.handle_key_event(KeyEvent::new_with_kind(
            KeyCode::Modifier(ModifierKeyCode::LeftShift),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ));
        assert!(app.shift_held);

        // Inline search active suppresses the Shift layer flip while typing uppercase text.
        app.search_active = true;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let footer = buffer_text(&terminal).lines().last().unwrap().to_string();
        assert!(!footer.contains("⇧ SHIFT"), "footer: {footer}");
        app.search_active = false;

        // Releasing RightShift restores the normal layer.
        app.handle_key_event(KeyEvent::new_with_kind(
            KeyCode::Modifier(ModifierKeyCode::RightShift),
            KeyModifiers::NONE,
            KeyEventKind::Release,
        ));
        assert!(!app.shift_held);

        // Dual-pane SFTP tab: y:Rsync is in the base layer; E:$ED / N:Dir / D:Diff are in Shift.
        app.active_tab = ActiveTab::Sftp;
        app.sftp.connecting = true;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let sftp_base = buffer_text(&terminal);
        let footer = sftp_base.lines().last().unwrap();
        assert!(footer.contains("y:Rsync"), "footer: {footer}");
        assert!(footer.contains("Shift:More"), "footer: {footer}");
        assert!(!footer.contains("D:Diff"), "footer: {footer}");
        app.handle_key_event(KeyEvent::new_with_kind(
            KeyCode::Modifier(ModifierKeyCode::LeftShift),
            KeyModifiers::SHIFT,
            KeyEventKind::Press,
        ));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let footer = buffer_text(&terminal).lines().last().unwrap().to_string();
        assert!(footer.contains("⇧ SHIFT"), "footer: {footer}");
        assert!(footer.contains("N:Dir"), "footer: {footer}");
        assert!(footer.contains("D:Diff"), "footer: {footer}");
        assert!(footer.contains("E:$ED"), "footer: {footer}");
        assert!(!footer.contains("y:Rsync"), "footer: {footer}");

        // Focus loss clears Shift cleanly.
        app.clear_modifier_state();
        assert!(!app.shift_held);

        // Fallback when terminal does not support Kitty keyboard protocol: mixed bar, no Shift:More.
        app.keyboard_enhanced = false;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let footer = buffer_text(&terminal).lines().last().unwrap().to_string();
        assert!(footer.contains("y:Rsync"), "footer: {footer}");
        assert!(!footer.contains("Shift:More"), "footer: {footer}");
    }

    #[test]
    fn local_dual_pane_toggles_navigates_diffs_and_prepares_local_rsync() {
        let root = tempfile::tempdir().unwrap();
        let left = root.path().join("left");
        let right = root.path().join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("only-left.txt"), "left").unwrap();
        std::fs::write(right.join("only-right.txt"), "right").unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = left.clone();
        app.sftp.refresh_local().unwrap();

        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();

        // Single-pane mode shows p:Dual in footer.
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let single = buffer_text(&terminal);
        assert!(single.contains("Local Files:"), "{single}");
        assert!(single.contains("p:Dual"), "{single}");

        // Press 'p' to open local dual-pane initialized to the same directory.
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(app.sftp.is_local_dual_pane());
        assert_eq!(app.sftp.right_local_dir, left);

        // Move right pane to `right` and render.
        app.sftp.right_local_dir = right.clone();
        app.sftp.refresh_right_local().unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::NONE));
        assert!(app.sftp.diff_mode);

        terminal.draw(|f| render(f, &mut app)).unwrap();
        let dual = buffer_text(&terminal);
        assert!(dual.contains("Local (Left):"), "{dual}");
        assert!(dual.contains("Local (Right):"), "{dual}");
        assert!(dual.contains("only-left.txt"), "{dual}");
        assert!(dual.contains("only-right.txt"), "{dual}");
        assert!(dual.contains("p:1-Pane"), "{dual}");
        assert!(dual.contains("y:Rsync"), "{dual}");

        // Tab switches focus to the right local pane; pressing 'y' opens local RsyncConfirm.
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        assert_eq!(app.sftp.active_pane, crate::app::SftpPane::Remote);
        app.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE));
        let Modal::SyncConfirm(job) = &app.modal else {
            panic!("expected SyncConfirm modal for local dual-pane rsync");
        };
        assert!(job.is_local());
        assert!(job.preserve_permissions && job.preserve_timestamps);
        assert_eq!(
            job.direction,
            crate::sftp::sync::SyncDirection::RemoteToLocal
        );
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let modal_txt = buffer_text(&terminal);
        assert!(
            modal_txt.contains("Rsync Directory Sync (Local)"),
            "{modal_txt}"
        );
        assert!(modal_txt.contains("Right → Left"), "{modal_txt}");
        assert!(
            modal_txt.contains("Preserve permissions (chmod)"),
            "{modal_txt}"
        );
        assert!(
            modal_txt.contains("Preserve timestamps (modified time)"),
            "{modal_txt}"
        );
        assert!(modal_txt.contains("$ rsync -a "), "{modal_txt}");

        // Toggling 'p' and 't' inside RsyncConfirm updates flags live (-a -> -rlt -> -rl).
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("$ rsync -rlt "));
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("$ rsync -rl "));

        // Closing Rsync modal and pressing 'C' opens Copy Options modal (default preserve ON).
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        // Select the file entry (`only-right.txt`, index 1 after `..`).
        app.sftp.remote_selected = app
            .sftp
            .visible_remote_entries()
            .iter()
            .position(|e| e.name == "only-right.txt")
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char('C'), KeyModifiers::SHIFT));
        assert!(matches!(app.modal, Modal::CopyOptions(_)));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let copy_txt = buffer_text(&terminal);
        assert!(copy_txt.contains("Copy Options (← Copy)"), "{copy_txt}");
        assert!(
            copy_txt.contains("[x] p  Preserve permissions (chmod)"),
            "{copy_txt}"
        );
        assert!(
            copy_txt.contains("[x] t  Preserve timestamps (modified time)"),
            "{copy_txt}"
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        let Modal::CopyOptions(state) = &app.modal else {
            panic!("expected CopyOptions");
        };
        assert!(!state.preserve.permissions && !state.preserve.timestamps);

        // Closing modal and pressing 'p' folds back to single pane.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(!app.sftp.is_local_dual_pane());
        assert_eq!(app.sftp.active_pane, crate::app::SftpPane::Local);

        // Config option `sftp.local_dual_pane = true` activates local dual-pane automatically.
        let toml_cfg = crate::config::settings::parse_and_validate_str(
            &root.path().join("config.toml"),
            "[sftp]\nlocal_dual_pane = true\n",
        )
        .unwrap();
        app.apply_validated_config(&toml_cfg);
        assert!(app.sftp.is_local_dual_pane());
    }

    #[test]
    fn lot1_goto_preselect_commander_actions_and_glob_selection() {
        let root = tempfile::tempdir().unwrap();
        let left = root.path().join("left");
        let right = root.path().join("right");
        let sub = left.join("sub_folder");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("a.log"), "1").unwrap();
        std::fs::write(left.join("b.log"), "2").unwrap();
        std::fs::write(left.join("c.txt"), "3").unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = left.clone();
        app.sftp.refresh_local().unwrap();

        // 'g' opens pre-selected input; typing replaces all immediately (fast erase).
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        let Modal::Input(st) = &app.modal else {
            panic!("expected Input modal");
        };
        assert!(st.selected_all);
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        let Modal::Input(st) = &app.modal else {
            panic!("expected Input modal");
        };
        assert!(!st.selected_all);
        assert_eq!(st.value, "/");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        // 'g' then Right arrow keeps pre-filled text and moves cursor to end for appending + Tab completes.
        app.handle_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        let Modal::Input(st) = &app.modal else {
            panic!("expected Input modal");
        };
        assert!(st.value.ends_with("/sub_folder/"), "got: {}", st.value);
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        // '+' glob selects *.log, '*' inverts, '-' unselects *.txt.
        app.handle_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE));
        for ch in "*.log".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.sftp.local_marked.len(), 2);

        app.handle_key(KeyEvent::new(KeyCode::Char('*'), KeyModifiers::NONE));
        // Now c.txt and sub_folder are marked (2 items), logs unmarked.
        assert_eq!(app.sftp.local_marked.len(), 2);
        assert!(
            app.sftp
                .local_marked
                .contains(&left.join("c.txt").display().to_string())
        );

        app.handle_key(KeyEvent::new(KeyCode::Char('-'), KeyModifiers::NONE));
        for ch in "*.txt".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(app.sftp.local_marked.len(), 1);

        // Dual-pane: swap (Ctrl+u) and equalize (=).
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        app.sftp.right_local_dir = right.clone();
        app.sftp.refresh_right_local().unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(app.sftp.local_dir, right);
        assert_eq!(app.sftp.right_local_dir, left);

        app.handle_key(KeyEvent::new(KeyCode::Char('='), KeyModifiers::NONE));
        assert_eq!(app.sftp.right_local_dir, right);
    }

    #[test]
    fn lot2_preview_boost_dir_size_and_file_diff_render_cleanly() {
        let root = tempfile::tempdir().unwrap();
        let left = root.path().join("left");
        let right = root.path().join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        let left_file = left.join("app.toml");
        let right_file = right.join("app.toml");
        std::fs::write(&left_file, "[server]\nport = 8080\nhost = \"localhost\"\n").unwrap();
        std::fs::write(
            &right_file,
            "[server]\nport = 9090\nhost = \"localhost\"\nworkers = 4\n",
        )
        .unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = left.clone();
        app.sftp.refresh_local().unwrap();
        app.sftp.local_selected = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "app.toml")
            .unwrap();

        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();

        // Open Preview ('v'): syntax badge [TOML], search '/', toggle hex 'h', follow 'f'.
        app.handle_key(KeyEvent::new(KeyCode::Char('v'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let preview_txt = buffer_text(&terminal);
        assert!(preview_txt.contains("[TOML]"), "{preview_txt}");
        assert!(preview_txt.contains("port = 8080"), "{preview_txt}");

        // Search inside preview.
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        for ch in "port".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("[1/1]"));

        // Toggle hex mode.
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("[HEX]"));

        // Toggle back to text and enable Follow mode ('f').
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("[FOLLOW ●]"));

        // Append to file and verify follow picks it up.
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .open(&left_file)
                .unwrap();
            writeln!(f, "appended = true").unwrap();
        }
        if let Modal::FilePreview(p) = &mut app.modal {
            p.last_poll = std::time::Instant::now() - std::time::Duration::from_secs(2);
        }
        app.on_tick();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("appended = true"));

        // Close preview (first Esc clears search, second closes modal).
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::None));

        // Open dual-pane and run File Diff ('F').
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        app.sftp.right_local_dir = right.clone();
        app.sftp.refresh_right_local().unwrap();
        app.sftp.remote_selected = app
            .sftp
            .visible_remote_entries()
            .iter()
            .position(|e| e.name == "app.toml")
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char('F'), KeyModifiers::SHIFT));
        assert!(matches!(app.modal, Modal::FileDiff(_)));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let diff_txt = buffer_text(&terminal);
        assert!(diff_txt.contains("File Diff:"), "{diff_txt}");
        assert!(diff_txt.contains("[Unified"), "{diff_txt}");
        assert!(diff_txt.contains("port = 8080"), "{diff_txt}");
        assert!(diff_txt.contains("port = 9090"), "{diff_txt}");

        // Toggle side-by-side ('s').
        app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("[Side-by-Side"));
    }

    #[test]
    fn lot3_find_modal_panelization_jump_and_esc_exit() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("etc").join("nginx");
        std::fs::create_dir_all(&nested).unwrap();
        let target_file = nested.join("api.conf");
        std::fs::write(&target_file, "proxy_pass http://127.0.0.1:8080;\n").unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = root.path().to_path_buf();
        app.sftp.refresh_local().unwrap();

        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();

        // Press 'f' to open Find / Panelize modal.
        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::Find(_)));
        for ch in "*.conf".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let modal_txt = buffer_text(&terminal);
        assert!(modal_txt.contains("Find Files (Local)"), "{modal_txt}");
        assert!(modal_txt.contains("*.conf"), "{modal_txt}");

        // Close modal and simulate async FindFinished result into the active pane.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        let entries = crate::sftp::find::local_find(
            root.path(),
            &crate::sftp::find::FindQuery {
                name_glob: "*.conf".into(),
                ..Default::default()
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        app.handle_async_event(crate::app::AppEvent::FindFinished {
            pane: crate::app::SftpPane::Local,
            label: "*.conf".into(),
            result: Ok(entries),
        });
        assert!(app.sftp.local_panelized.is_some());

        terminal.draw(|f| render(f, &mut app)).unwrap();
        let panel_txt = buffer_text(&terminal);
        assert!(
            panel_txt.contains("[FIND: *.conf (1) — Esc:exit]"),
            "{panel_txt}"
        );
        assert!(panel_txt.contains("etc/nginx/api.conf"), "{panel_txt}");

        // Pressing Enter on a panelized file jumps straight to its parent directory & selects it.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.sftp.local_panelized.is_none());
        assert_eq!(app.sftp.local_dir, nested);
        assert_eq!(
            app.sftp.selected_local().map(|e| e.name.as_str()),
            Some("api.conf")
        );

        // Re-panelize and verify Esc exits panelized view cleanly.
        let entries2 = crate::sftp::find::local_find(
            root.path(),
            &crate::sftp::find::FindQuery {
                name_glob: "*.conf".into(),
                ..Default::default()
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        app.handle_async_event(crate::app::AppEvent::FindFinished {
            pane: crate::app::SftpPane::Local,
            label: "*.conf".into(),
            result: Ok(entries2),
        });
        assert!(app.sftp.local_panelized.is_some());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.sftp.local_panelized.is_none());
        assert_eq!(app.active_tab, ActiveTab::Sftp);
    }

    #[test]
    fn a_long_path_hides_nothing_of_the_editor_title() {
        let mut ed = crate::editor::MiniEditor::from_bytes(
            "config".into(),
            crate::editor::EditorTarget::SshConfig(
                format!("/var/{}/ssh_config", "long folder/".repeat(12)).into(),
            ),
            b"Host web\n",
        )
        .unwrap();
        ed.word_wrap = true;
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal
            .draw(|f| {
                editor_view::render_mini_editor(f, f.area(), &mut ed);
            })
            .unwrap();
        let text = buffer_text(&terminal);
        for part in [
            "Edit: SSH Config (/var",
            "/ssh_config)",
            "[SSH]",
            "[WRAP]",
            "Ln 1, Col 1",
        ] {
            assert!(text.contains(part), "{part}: {text}");
        }
    }

    #[test]
    fn editor_renders_live_diagnostics_error_badge_and_search_counter() {
        let root = tempfile::tempdir().unwrap();
        let bad_json = root.path().join("broken.json");
        std::fs::write(&bad_json, "{\n  \"host\": \"a\"\n  \"port\": 80\n}\n").unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        let bytes = std::fs::read(&bad_json).unwrap();
        let ed = crate::editor::MiniEditor::from_bytes(
            "broken.json".into(),
            crate::editor::EditorTarget::LocalFile(bad_json),
            &bytes,
        )
        .unwrap();
        app.modal = Modal::MiniEditor(Box::new(ed));

        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let txt = buffer_text(&terminal);
        assert!(txt.contains("[✗ 1 err]"), "{txt}");
        assert!(txt.contains("✗ L3:"), "{txt}");
        assert!(txt.contains("Alt+E"), "{txt}");

        // Open Search (Ctrl+f), type "host", toggle Case (Alt+c) and Whole-word (Alt+w).
        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::CONTROL));
        for ch in "host".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::ALT));
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::ALT));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let search_txt = buffer_text(&terminal);
        assert!(search_txt.contains("[1/1]"), "{search_txt}");
        assert!(search_txt.contains("[Aa]"), "{search_txt}");
        assert!(search_txt.contains("[W]"), "{search_txt}");
    }

    #[test]
    fn broot_whale_mode_boosted_fuzzy_filter_and_quit_cd_work() {
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("huge_logs");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(root.path().join("nginx.conf"), vec![b'a'; 100]).unwrap();
        std::fs::write(root.path().join("big.bin"), vec![b'b'; 5000]).unwrap();
        std::fs::write(root.path().join("app.log"), vec![b'c'; 200]).unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = root.path().to_path_buf();
        app.sftp.refresh_local().unwrap();

        // Filter prefixes: `f: >1K` keeps only big.bin, `f: !.log` excludes app.log, fuzzy ranks nginx.conf first.
        app.sftp.local_filter = "f: >1K".to_string();
        let vis = app.sftp.visible_local_entries();
        assert_eq!(vis.len(), 1);
        assert_eq!(vis[0].name, "big.bin");

        app.sftp.local_filter = "d:".to_string();
        let vis = app.sftp.visible_local_entries();
        assert_eq!(vis.len(), 1);
        assert_eq!(vis[0].name, "huge_logs");

        app.sftp.local_filter = "f: !.log".to_string();
        let vis = app.sftp.visible_local_entries();
        assert!(!vis.iter().any(|e| e.name == "app.log"));
        app.sftp.local_filter.clear();

        // Whale mode ('w') + dir size computed sorts huge_logs above big.bin and renders Usage bars.
        app.sftp
            .local_dir_sizes
            .insert(sub.display().to_string(), 15_000);
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));
        assert!(app.sftp.whale_mode);
        assert_eq!(app.sftp.sort, crate::sftp::SftpSort::SizeDesc);

        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let txt = buffer_text(&terminal);
        assert!(txt.contains("[USAGE •"), "{txt}");
        assert!(txt.contains("Usage"), "{txt}");
        assert!(txt.contains("%"), "{txt}");

        // Alt+Enter sets exit_cd_dir and quits cleanly.
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT));
        assert_eq!(app.exit_cd_dir.as_deref(), Some(root.path()));
        assert!(app.should_quit);
    }

    #[test]
    fn staging_area_collects_across_directories_and_renders_modal() {
        let root = tempfile::tempdir().unwrap();
        let dir_a = root.path().join("dir_a");
        let dir_b = root.path().join("dir_b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("one.conf"), "alpha").unwrap();
        std::fs::write(dir_b.join("two.conf"), "beta").unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = dir_a.clone();
        app.sftp.refresh_local().unwrap();
        app.sftp.local_selected = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "one.conf")
            .unwrap();

        // Press 't' in dir_a -> stages one.conf.
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        assert_eq!(app.sftp.local_staged.len(), 1);

        // Navigate to dir_b -> staged item persists! Stage two.conf as well.
        app.sftp.local_dir = dir_b.clone();
        app.sftp.refresh_local().unwrap();
        app.sftp.local_selected = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "two.conf")
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        assert_eq!(app.sftp.local_staged.len(), 2);

        // Open Staging Area modal (Ctrl+t) and verify rendering + remove ('d') + clear ('X').
        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let main_txt = buffer_text(&terminal);
        assert!(main_txt.contains("Basket [Ctrl+T]: 2"), "{main_txt}");

        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert!(matches!(app.modal, Modal::Staging(_)));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let modal_txt = buffer_text(&terminal);
        assert!(
            modal_txt.contains("Basket — 2 item(s) (Local"),
            "{modal_txt}"
        );
        assert!(modal_txt.contains("one.conf"), "{modal_txt}");
        assert!(modal_txt.contains("two.conf"), "{modal_txt}");

        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE));
        assert_eq!(app.sftp.local_staged.len(), 1);
        app.handle_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::SHIFT));
        assert!(app.sftp.local_staged.is_empty());
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn unified_snippets_and_file_actions_picker_renders_and_filters() {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("backup.tar.gz");
        std::fs::write(&archive, "fake-tar").unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.snippets = crate::ssh::snippets::SnippetStore::default_presets();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = root.path().to_path_buf();
        app.sftp.refresh_local().unwrap();
        app.sftp.local_selected = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "backup.tar.gz")
            .unwrap();

        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();

        // Press '!' on backup.tar.gz -> opens unified File Action / Snippet picker with archive actions!
        app.handle_key(KeyEvent::new(KeyCode::Char('!'), KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::FileActionPicker(_)));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let picker_txt = buffer_text(&terminal);
        assert!(
            picker_txt.contains("Run Action / Snippet (Local — backup.tar.gz)"),
            "{picker_txt}"
        );
        assert!(picker_txt.contains("Extract archive"), "{picker_txt}");
        assert!(picker_txt.contains("Resolved: $"), "{picker_txt}");
        // TLS cert action is hidden for .tar.gz until Tab toggles all ext.
        assert!(!picker_txt.contains("Inspect TLS cert"), "{picker_txt}");

        app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("Inspect TLS cert"));

        // Typing `!echo {name}` previews the resolved ad-hoc command.
        for ch in "!echo {name}".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("echo 'backup.tar.gz'"));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        // Tab [4] Snippets displays unified [Host] / [File] / [Any] kinds and 'f' cycles kind filter.
        app.active_tab = ActiveTab::Snippets;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let snip_txt = buffer_text(&terminal);
        assert!(snip_txt.contains("Snippets & Actions"), "{snip_txt}");
        assert!(snip_txt.contains("[Host]"), "{snip_txt}");
        assert!(snip_txt.contains("[File]"), "{snip_txt}");

        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
        assert_eq!(app.snippet_kind_filter, crate::app::SnippetKindFilter::Host);
        app.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE));
        assert_eq!(app.snippet_kind_filter, crate::app::SnippetKindFilter::File);
    }

    #[test]
    fn git_radar_filter_and_ai_review_tower_render_cleanly() {
        let root = tempfile::tempdir().unwrap();
        let init = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(root.path())
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        init(&["init", "-b", "main"]);
        std::fs::write(root.path().join("app.rs"), "fn main() {}\n").unwrap();
        std::fs::write(root.path().join("clean.txt"), "unchanged\n").unwrap();
        init(&["add", "."]);
        init(&["commit", "-m", "initial"]);
        init(&["tag", "v0.1"]);

        // Create an AI agent branch off main with a commit so branch tree & divergence mini-graph appear
        init(&["checkout", "-b", "agent/ui"]);
        std::fs::write(root.path().join("ui.rs"), "// agent ui work\n").unwrap();
        init(&["add", "ui.rs"]);
        init(&["commit", "-m", "agent ui refactor"]);
        init(&["checkout", "main"]);

        // Simulate an AI agent modifying app.rs and dropping a sensitive .env file
        std::fs::write(
            root.path().join("app.rs"),
            "fn main() { println!(\"hi\"); }\n",
        )
        .unwrap();
        std::fs::write(root.path().join(".env"), "API_KEY=secret\n").unwrap();

        let cfg = root.path().join("ssh_config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.show_hidden = true;
        app.sftp.local_dir = root.path().to_path_buf();
        app.sftp.refresh_local().unwrap();
        app.sftp.local_git = crate::git::fetch_local_git_radar_blocking(root.path());

        let mut terminal = Terminal::new(TestBackend::new(120, 32)).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let main_txt = buffer_text(&terminal);
        assert!(main_txt.contains("[main *"), "{main_txt}");
        assert!(main_txt.contains("v0.1"), "{main_txt}");

        // Filter with `g:` isolates only Git-dirty files (excludes clean.txt)
        app.sftp.local_filter = "g:".to_string();
        let vis: Vec<&str> = app
            .sftp
            .visible_local_entries()
            .into_iter()
            .map(|e| e.name.as_str())
            .collect();
        assert!(vis.contains(&"app.rs"), "{vis:?}");
        assert!(vis.contains(&".env"), "{vis:?}");
        assert!(!vis.contains(&"clean.txt"), "{vis:?}");

        // Press 'G' -> opens redesigned full-width Git Control Tower
        app.sftp.local_filter.clear();
        app.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
        assert!(matches!(app.modal, Modal::GitTower(_)));

        // Inject loaded tower bundle + ref diff payload (sync test helper)
        let bundle = crate::git::fetch_local_tower_bundle_blocking(root.path()).unwrap();
        if let Modal::GitTower(ref mut tower) = app.modal {
            tower.bundle = bundle;
            tower.loading = false;
            tower.clamp_selection();
            compare_selection(tower, root.path());
        }
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let graph_txt = buffer_text(&terminal);
        assert!(graph_txt.contains("Git Control Tower"), "{graph_txt}");
        assert!(graph_txt.contains("[1] Graph"), "{graph_txt}");
        assert!(graph_txt.contains("Commit Details"), "{graph_txt}");
        assert!(graph_txt.contains("agent ui refactor"), "{graph_txt}");

        // What its actions answer stays readable below the window, however small the terminal.
        app.set_error("Git action failed: no such remote");
        for (width, height) in [(80, 24), (60, 20), (160, 50)] {
            let mut small = Terminal::new(TestBackend::new(width, height)).unwrap();
            small.draw(|f| render(f, &mut app)).unwrap();
            let text = buffer_text(&small);
            assert!(
                text.contains("● Git action failed: no such remote"),
                "{text}"
            );
            assert!(text.contains(" Git Control Tower — "), "{text}");
        }

        // Switch to [2] Branches -> verify branch tree, divergence gauge (+1), and Mini-Graph
        app.handle_key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        if let Modal::GitTower(ref mut tower) = app.modal {
            compare_selection(tower, root.path());
        }
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let br_txt = buffer_text(&terminal);
        assert!(br_txt.contains("Own work"), "{br_txt}");
        assert!(br_txt.contains("└─ ● agent/ui"), "{br_txt}");
        assert!(br_txt.contains("↑1"), "{br_txt}");
        assert!(br_txt.contains("agent/ui → main"), "{br_txt}");
        assert!(br_txt.contains("What it adds (1 file"), "{br_txt}");
        assert!(br_txt.contains("ui.rs"), "{br_txt}");

        // Test live '/' filter on Branches
        app.handle_key(KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE));
        for ch in "agent".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        if let Modal::GitTower(ref tower) = app.modal {
            assert_eq!(tower.visible_branch_indices().len(), 1);
        }
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)); // clears filter

        app.handle_key(KeyEvent::new(KeyCode::Char('3'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("Worktrees"));

        app.handle_key(KeyEvent::new(KeyCode::Char('4'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        assert!(buffer_text(&terminal).contains("v0.1"));
        app.handle_key(KeyEvent::new(KeyCode::Char('b'), KeyModifiers::NONE));
        if let Modal::GitTower(ref tower) = app.modal {
            assert_eq!(tower.base_ref.as_deref(), Some("v0.1"));
        }

        app.handle_key(KeyEvent::new(KeyCode::Char('5'), KeyModifiers::NONE));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let dirty_txt = buffer_text(&terminal);
        assert!(dirty_txt.contains("SENSITIVE"), "{dirty_txt}");

        // Press 'p' on Dirty -> panelizes dirty files into [2] Files
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::None));
        assert!(app.sftp.local_panelized.is_some());

        // Stage app.rs and verify AI Context actions ('@' and 'A') in Staging modal
        app.sftp.local_panelized = None;
        app.sftp.refresh_local().unwrap();
        app.sftp.local_selected = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "app.rs")
            .unwrap();
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::CONTROL));
        assert!(matches!(app.modal, Modal::Staging(_)));
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let st_txt = buffer_text(&terminal);
        assert!(st_txt.contains("A AI context"), "{st_txt}");
        app.handle_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT));
        assert!(
            app.status.text.contains("Copied AI context"),
            "{}",
            app.status.text
        );
    }

    #[test]
    fn git_tower_and_header_tabs_switch_with_mouse() {
        use crate::app::{GitTowerFocus, GitTowerTab, Modal};
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

        let root = tempfile::tempdir().unwrap();
        let cfg = root.path().join("ssh_config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        let backend = TestBackend::new(130, 36);
        let mut terminal = Terminal::new(backend).unwrap();

        let click = |app: &mut App, col: u16, row: u16| {
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: col,
                row,
                modifiers: KeyModifiers::NONE,
            });
        };

        // 1. Verify clicking all 4 main header tabs (including right edge of [4] Snippets)
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let find_text = |term: &Terminal<TestBackend>, needle: &str| -> (u16, u16) {
            let buf = term.backend().buffer();
            for y in 0..buf.area.height {
                let mut line = String::new();
                for x in 0..buf.area.width {
                    line.push_str(buf[(x, y)].symbol());
                }
                if let Some(byte_idx) = line.find(needle) {
                    let col = crate::ui::text::width(&line[..byte_idx]) as u16;
                    return (col, y);
                }
            }
            panic!("text {needle:?} not found in rendered buffer");
        };

        for (needle, expected) in [
            ("[2] Files", ActiveTab::Sftp),
            ("[3] Tunnels", ActiveTab::Tunnels),
            ("[4] Snippets", ActiveTab::Snippets),
            ("[1] Hosts", ActiveTab::Hosts),
        ] {
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let (col, row) = find_text(&terminal, needle);
            // Click both the start and the end of the tab label
            click(&mut app, col, row);
            assert_eq!(app.active_tab, expected, "clicking start of {needle:?}");
            app.active_tab = if expected == ActiveTab::Hosts {
                ActiveTab::Sftp
            } else {
                ActiveTab::Hosts
            };
            terminal.draw(|f| render(f, &mut app)).unwrap();
            click(&mut app, col + needle.len() as u16 - 1, row);
            assert_eq!(app.active_tab, expected, "clicking end of {needle:?}");
        }

        // 2. Clicking Target Scope bar in [4] Snippets cycles scope
        app.active_tab = ActiveTab::Snippets;
        let initial_scope = app.snippet_scope;
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let scope_bar = app.ui_rects.snippets_scope_bar;
        click(&mut app, scope_bar.x + 2, scope_bar.y);
        assert_ne!(app.snippet_scope, initial_scope);

        // 3. Git Control Tower: clicking all 5 tabs, filter pill, top rows, and files rows
        let repo = tempfile::tempdir().unwrap();
        let run_git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .args(args)
                .current_dir(repo.path())
                .env("GIT_AUTHOR_NAME", "Tester")
                .env("GIT_AUTHOR_EMAIL", "tester@example.com")
                .env("GIT_COMMITTER_NAME", "Tester")
                .env("GIT_COMMITTER_EMAIL", "tester@example.com")
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .expect("git command");
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&["init", "-b", "main"]);
        std::fs::write(repo.path().join("a.rs"), "fn a() {}\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "initial"]);
        run_git(&["checkout", "-b", "feat/mouse"]);
        std::fs::write(repo.path().join("b.rs"), "fn b() {}\n").unwrap();
        run_git(&["add", "."]);
        run_git(&["commit", "-m", "add b"]);

        let radar = crate::git::fetch_local_git_radar_blocking(repo.path()).unwrap();
        let bundle = crate::git::fetch_local_tower_bundle_blocking(repo.path()).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = repo.path().to_path_buf();
        app.sftp.local_git = Some(radar);
        app.handle_key(KeyEvent::new(KeyCode::Char('G'), KeyModifiers::SHIFT));
        if let Modal::GitTower(ref mut tower) = app.modal {
            tower.bundle = bundle;
            tower.loading = false;
            tower.filter_active = true; // Tab clicks must still work even while filtering!
            tower.ref_diff = crate::git::GitRefDiffSummary {
                label: "HEAD~1..HEAD".to_string(),
                kind: crate::git::CompareKind::Versions,
                left_ref: "HEAD~1".to_string(),
                right_ref: "HEAD".to_string(),
                files: vec![
                    crate::git::GitRefFileChange {
                        status: 'A',
                        rel_path: "b.rs".to_string(),
                        added: Some(1),
                        removed: Some(0),
                        sensitive: false,
                    },
                    crate::git::GitRefFileChange {
                        status: 'M',
                        rel_path: "a.rs".to_string(),
                        added: Some(2),
                        removed: Some(1),
                        sensitive: false,
                    },
                ],
                commit_meta: None,
                mini_graph: Vec::new(),
                loading: false,
                error: None,
            };
        }

        for (needle, expected_tab) in [
            ("[2] Branches", GitTowerTab::Branches),
            ("[3] Worktrees", GitTowerTab::Worktrees),
            ("[4] Tags/CP", GitTowerTab::Tags),
            ("[5] Dirty", GitTowerTab::Dirty),
            ("[1] Graph", GitTowerTab::Graph),
            ("[2] Branches", GitTowerTab::Branches),
        ] {
            terminal.draw(|f| render(f, &mut app)).unwrap();
            let (col, row) = find_text(&terminal, needle);
            click(&mut app, col + 2, row);
            if let Modal::GitTower(ref tower) = app.modal {
                assert_eq!(tower.tab, expected_tab, "clicking {needle:?}");
                assert!(!tower.filter_active);
            } else {
                panic!("expected GitTower modal");
            }
        }

        // Click filter pill -> activates filter
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let fp = app.ui_rects.git_tower.filter_pill;
        click(&mut app, fp.x + 1, fp.y);
        if let Modal::GitTower(ref tower) = app.modal {
            assert!(tower.filter_active);
        }

        // Click second row in Branches table -> exits filter, focuses Left, selects row 1
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let top = app.ui_rects.git_tower.top_pane;
        click(&mut app, top.x + 4, top.y + 3); // top border (0), header (1), row 0 (2), row 1 (3)
        if let Modal::GitTower(ref tower) = app.modal {
            assert!(!tower.filter_active);
            assert_eq!(tower.focus, GitTowerFocus::Left);
            assert_eq!(tower.selected, 1);
        }

        // Populate ref_diff files after branch click triggered async reload, then click Changed Files row 1
        if let Modal::GitTower(ref mut tower) = app.modal {
            tower.ref_diff.loading = false;
            tower.ref_diff.files = vec![
                crate::git::GitRefFileChange {
                    status: 'A',
                    rel_path: "b.rs".to_string(),
                    added: Some(1),
                    removed: Some(0),
                    sensitive: false,
                },
                crate::git::GitRefFileChange {
                    status: 'M',
                    rel_path: "a.rs".to_string(),
                    added: Some(2),
                    removed: Some(1),
                    sensitive: false,
                },
            ];
        }
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let files = app.ui_rects.git_tower.files_table;
        click(&mut app, files.x + 4, files.y + 2); // top border (0), row 0 (1), row 1 (2)
        if let Modal::GitTower(ref tower) = app.modal {
            assert_eq!(tower.focus, GitTowerFocus::Files);
            assert_eq!(tower.file_selected, 1);
        }

        // Hover-scroll up over Changed Files moves file_selected back to 0 without changing top selection
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: files.x + 4,
            row: files.y + 2,
            modifiers: KeyModifiers::NONE,
        });
        if let Modal::GitTower(ref tower) = app.modal {
            assert_eq!(tower.focus, GitTowerFocus::Files);
            assert_eq!(tower.file_selected, 0);
            assert_eq!(tower.selected, 1);
        }
    }

    #[test]
    fn empty_states_and_narrow_footer_and_forms_render_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("empty_ssh_config");
        std::fs::write(&cfg, "").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();

        // Empty Hosts tab guides to add host or open Files.
        let mut t80 = Terminal::new(TestBackend::new(80, 24)).unwrap();
        t80.draw(|f| render(f, &mut app)).unwrap();
        let hosts_txt = buffer_text(&t80);
        assert!(
            hosts_txt.contains("No SSH hosts configured yet"),
            "{hosts_txt}"
        );
        assert!(hosts_txt.contains("browse local files"), "{hosts_txt}");

        // Empty Tunnels tab with 0 hosts guides to [1] Hosts instead of failing 'a'.
        app.active_tab = ActiveTab::Tunnels;
        t80.draw(|f| render(f, &mut app)).unwrap();
        let tunnels_txt = buffer_text(&t80);
        assert!(tunnels_txt.contains("[1] Hosts"), "{tunnels_txt}");

        // Narrow terminal (32x18) never panics and preserves Quit/Help without clipping.
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_filter = "definitely-no-such-file-xyz".to_string();
        let mut t32 = Terminal::new(TestBackend::new(32, 18)).unwrap();
        t32.draw(|f| render(f, &mut app)).unwrap();
        let narrow_txt = buffer_text(&t32);
        assert!(narrow_txt.contains("No files match filter"), "{narrow_txt}");
        assert!(narrow_txt.contains("q:Quit"), "{narrow_txt}");
        assert!(narrow_txt.contains("?:Help"), "{narrow_txt}");

        // HostForm on 72x20 switches to compact spacing without clipping fields.
        app.modal = Modal::HostForm(crate::app::HostFormState::new_host());
        let mut t72 = Terminal::new(TestBackend::new(72, 20)).unwrap();
        t72.draw(|f| render(f, &mut app)).unwrap();
        let form_txt = buffer_text(&t72);
        assert!(form_txt.contains("Landing Dir"), "{form_txt}");
        assert!(form_txt.contains("Esc"), "{form_txt}");
    }

    #[test]
    fn modal_list_clicks_and_hosts_inspector_scroll_work_with_mouse() {
        use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("ssh_config");
        std::fs::write(
            &cfg,
            "# tags: prod, web, api, backend\n\
             # dir: /srv/app\n\
             # note: primary production server with many directives\n\
             Host prod-1\n\
                 HostName 10.0.0.1\n\
                 User deploy\n\
                 Port 2222\n\
                 IdentityFile ~/.ssh/id_ed25519\n\
                 ProxyJump bastion\n\
                 LocalForward 8080 127.0.0.1:80\n\
                 LocalForward 5432 127.0.0.1:5432\n\
                 ServerAliveInterval 30\n\
                 ForwardAgent yes\n\
                 Compression yes\n",
        )
        .unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.show_inspector = true;

        // 1. Short terminal makes Hosts Inspector overflow; scrolling over Inspector updates host_inspector_scroll
        let mut term = Terminal::new(TestBackend::new(100, 14)).unwrap();
        term.draw(|f| render(f, &mut app)).unwrap();
        assert!(app.ui_rects.hosts_inspector_max_scroll > 0);
        let insp = app.ui_rects.hosts_inspector;
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::ScrollDown,
            column: insp.x + 2,
            row: insp.y + 2,
            modifiers: KeyModifiers::NONE,
        });
        assert!(app.host_inspector_scroll > 0);

        // 2. Clicking a row in Palette selects that item
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        let mut term24 = Terminal::new(TestBackend::new(100, 24)).unwrap();
        term24.draw(|f| render(f, &mut app)).unwrap();
        let area = app.ui_rects.modal_list.list_area;
        assert!(app.ui_rects.modal_list.row_map.len() >= 3);
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: area.x + 4,
            row: area.y + 2,
            modifiers: KeyModifiers::NONE,
        });
        if let Modal::Palette(ref st) = app.modal {
            assert_eq!(st.selected, 2);
        } else {
            panic!("expected Palette modal");
        }
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));

        // 3. Clicking an item row in Settings selects that setting (ignoring category header rows)
        app.handle_key(KeyEvent::new(KeyCode::Char(','), KeyModifiers::NONE));
        term24.draw(|f| render(f, &mut app)).unwrap();
        let s_area = app.ui_rects.modal_list.list_area;
        let click_row = app
            .ui_rects
            .modal_list
            .row_map
            .iter()
            .position(|entry| *entry == Some(2))
            .expect("setting row 2 visible");
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: s_area.x + 4,
            row: s_area.y + click_row as u16,
            modifiers: KeyModifiers::NONE,
        });
        if let Modal::Settings(ref st) = app.modal {
            assert_eq!(st.selected, 2);
        } else {
            panic!("expected Settings modal");
        }
    }

    fn footer(app: &mut App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(140, 30)).unwrap();
        terminal.draw(|f| render(f, app)).unwrap();
        buffer_text(&terminal).lines().last().unwrap().to_string()
    }

    #[test]
    fn footer_only_shows_keys_that_work_now() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.keyboard_enhanced = true;
        assert!(footer(&mut app).contains("Enter:SSH"));

        app.search_active = true;
        let typing = footer(&mut app);
        assert!(typing.contains("Enter:Apply  Esc:Clear"), "{typing}");
        assert!(typing.contains("Ctrl+P:Palette"), "{typing}");
        assert!(!typing.contains("q:Quit"), "it is typed: {typing}");
        app.search_active = false;

        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = dir.path().to_path_buf();
        // Git comes first in a repository, held Shift or not.
        assert!(!footer(&mut app).contains(":Git"));
        app.sftp.local_git = Some(crate::git::GitRadar::default());
        for held in [false, true] {
            app.shift_held = held;
            let shown = footer(&mut app);
            assert!(shown.contains(" G:Git  "), "{shown}");
            assert_eq!(shown.matches(":Git").count(), 1, "{shown}");
        }
        app.shift_held = false;

        // What the cursor is on, then what is marked.
        app.sftp.refresh_local().unwrap();
        app.sftp.local_selected = 0;
        assert!(footer(&mut app).contains(" G:Git  Enter:Open  Bksp:Up"));
        app.sftp.local_selected = 1;
        let on_file = footer(&mut app);
        assert!(on_file.contains(" G:Git  Enter:View  e:Edit"), "{on_file}");
        app.handle_key(KeyEvent::new(KeyCode::Char(' '), KeyModifiers::NONE));
        let marked = footer(&mut app);
        let first = " d:Del  t:Basket  Esc:Unmark  G:Git";
        assert!(marked.starts_with(first), "{marked}");
        // `*` marks everything when nothing is.
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        app.handle_key(KeyEvent::new(KeyCode::Char('*'), KeyModifiers::NONE));
        let all = app.sftp.visible_local_entries();
        let all = all.iter().filter(|entry| !entry.is_parent).count();
        assert_eq!(app.sftp.local_marked.len(), all);
        app.handle_key(KeyEvent::new(KeyCode::Char('*'), KeyModifiers::NONE));
        assert!(app.sftp.local_marked.is_empty());
        app.handle_key(KeyEvent::new(KeyCode::Char('*'), KeyModifiers::NONE));
        // Copying needs somewhere to copy to.
        assert!(!marked.contains("c:Copy"), "{marked}");
        app.execute_action(crate::actions::ActionId::FilesToggleDualPane);
        let two_panes = footer(&mut app);
        assert!(
            two_panes.starts_with(" c:Copy  m:Move  d:Del"),
            "{two_panes}"
        );
        app.execute_action(crate::actions::ActionId::FilesToggleDualPane);

        app.modal = crate::app::Modal::Help(Default::default());
        assert_eq!(footer(&mut app).trim(), "");

        app.modal = crate::app::Modal::MiniEditor(Box::new(
            crate::editor::MiniEditor::from_bytes(
                "a.txt".into(),
                crate::editor::EditorTarget::LocalFile(dir.path().join("a.txt")),
                b"text",
            )
            .unwrap(),
        ));
        // The window goes down to the messages.
        let mut screen = Terminal::new(TestBackend::new(120, 30)).unwrap();
        app.set_info("Saved");
        screen.draw(|frame| render(frame, &mut app)).unwrap();
        let text = buffer_text(&screen);
        let last: Vec<&str> = text.lines().skip(27).map(str::trim).collect();
        assert!(last[0].contains("Esc close"), "{last:?}");
        assert!(last[1].starts_with('╰') && last[2] == "● Saved", "{last:?}");
    }

    #[test]
    fn neighbours_share_a_line_that_shows_the_active_one() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(&config, "Host web\n    HostName 10.0.0.1\n").unwrap();
        let mut app = App::new(Some(config)).unwrap();
        app.open_local_files(dir.path().to_path_buf(), None);
        app.execute_action(crate::actions::ActionId::FilesToggleDualPane);
        for tab in [ActiveTab::Hosts, ActiveTab::Sftp, ActiveTab::Snippets] {
            app.active_tab = tab;
            for width in [100, 121, 160] {
                let mut terminal = Terminal::new(TestBackend::new(width, 30)).unwrap();
                terminal.draw(|frame| render(frame, &mut app)).unwrap();
                let text = buffer_text(&terminal);
                assert!(!text.contains("││") && !text.contains("╮╭"), "{text}");
                let top = text.lines().find(|line| line.starts_with('╭')).unwrap();
                assert!(top.contains('┬') && top.ends_with('╮'), "{text}");
            }
        }

        // The file of the host is readable in the usual terminal.
        app.active_tab = ActiveTab::Hosts;
        app.hosts[0].source_file = dirs::home_dir().unwrap().join(".ssh/config");
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| render(frame, &mut app)).unwrap();
        let text = buffer_text(&terminal);
        assert!(text.contains("~/.ssh/config"), "{text}");

        // The same line belongs to the pane that has the keys.
        app.active_tab = ActiveTab::Sftp;
        for _ in 0..2 {
            let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
            terminal.draw(|frame| render(frame, &mut app)).unwrap();
            let buffer = terminal.backend().buffer().clone();
            let row = 10 * 120;
            let line = |cell: &&ratatui::buffer::Cell| cell.symbol() == "│";
            let lines: Vec<_> = buffer.content[row..row + 120].iter().filter(line).collect();
            let active = |cell: &ratatui::buffer::Cell| cell.fg == theme::border_active();
            let colors: Vec<bool> = lines.iter().map(|cell| active(cell)).collect();
            let left = app.sftp.active_pane == crate::app::SftpPane::Local;
            assert_eq!(colors, [left, true, !left]);
            app.handle_key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        }
    }

    #[test]
    fn protected_hosts_stand_out_and_the_group_title_stays() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        let mut hosts = String::new();
        for (group, tag) in [("dev", "dev"), ("shop", "prod")] {
            for n in 10..40 {
                hosts.push_str(&format!(
                    "# tags: {tag}\nHost {group}--api-{n}\n    HostName 10.0.0.{n}\n\n"
                ));
            }
        }
        std::fs::write(&cfg, hosts).unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        let mut terminal = Terminal::new(TestBackend::new(140, 30)).unwrap();
        let mut screen = |app: &mut App| {
            terminal.draw(|f| render(f, app)).unwrap();
            let buffer = terminal.backend().buffer().clone();
            (buffer_text(&terminal), buffer)
        };

        let (top, _) = screen(&mut app);
        assert!(top.contains("★  Alias"), "{top}");
        assert!(top.contains("▾ dev (30)") && top.contains("├─ api-10"));
        assert!(!top.contains('⚠'), "{top}");

        app.host_selected = 59;
        let (bottom, buffer) = screen(&mut app);
        assert!(bottom.contains("└─ ⚠ api-39"), "{bottom}");
        // The title has scrolled out.
        let header = bottom.lines().find(|l| l.contains('★')).unwrap();
        assert!(header.contains("★  ▾ shop (30)"), "{header}");
        assert!(header.contains("Address"), "{header}");
        // Red is for what went wrong.
        let sign = buffer.content.iter().find(|c| c.symbol() == "⚠").unwrap();
        assert_eq!(sign.fg, theme::accent_yellow());
        let red = |cell: &&ratatui::buffer::Cell| cell.fg == theme::accent_red();
        assert_eq!(buffer.content.iter().filter(red).count(), 0);

        // Without the guard nothing is protected.
        app.settings.prod_guard.value = false;
        assert!(!screen(&mut app).0.contains('⚠'));
    }

    #[test]
    fn hosts_grouping_cycles_and_renders_logical_hostname_auto_and_flat() {
        use crate::config::HostGroupBy;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let root = tempfile::tempdir().unwrap();
        let cfg = root.path().join("ssh_config");
        std::fs::write(
            &cfg,
            concat!(
                "# tags: prod, shared\nHost truc-bidule\n    HostName 10.0.0.1\n    User devops\n\n",
                "# tags: shared, admin\nHost truc-bidule--root\n    HostName 10.0.0.9\n    User root\n\n",
                "Host other-box\n    HostName 10.0.0.1\n    User ops\n",
            ),
        )
        .unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        assert_eq!(app.group_by, HostGroupBy::Logical);

        let backend = TestBackend::new(140, 30);
        let mut terminal = Terminal::new(backend).unwrap();

        // 1. Default Logical mode: groups `truc-bidule` + `truc-bidule--root`, strips redundant
        // `<logical>--` prefix on child (`└─ root`), hoists shared tag to header, preserves full addresses.
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let logical_txt = buffer_text(&terminal);
        assert!(logical_txt.contains("Group [O]: Logical"), "{logical_txt}");
        assert!(logical_txt.contains("▾ truc-bidule (2)"), "{logical_txt}");
        assert!(logical_txt.contains("└─ root"), "{logical_txt}");
        assert!(
            !logical_txt.contains("└─ truc-bidule--root"),
            "{logical_txt}"
        );
        assert!(logical_txt.contains("devops@10.0.0.1"), "{logical_txt}");
        assert!(logical_txt.contains("root@10.0.0.9"), "{logical_txt}");
        assert!(!logical_txt.contains("▾ 10.0.0.1 (2)"), "{logical_txt}");
        // Shared tag appears on header line, child-only tags stay on their rows
        let header_line = logical_txt
            .lines()
            .find(|l| l.contains("▾ truc-bidule (2)"))
            .expect("logical group header");
        assert!(header_line.contains("shared"), "{header_line}");
        let child_line = logical_txt
            .lines()
            .find(|l| l.contains("└─ root"))
            .expect("logical child row");
        assert!(child_line.contains("admin"), "{child_line}");
        assert!(!child_line.contains("shared"), "{child_line}");

        // 2. Press 'O' -> Hostname mode: groups `truc-bidule` + `other-box` under 10.0.0.1
        app.handle_key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
        assert_eq!(app.group_by, HostGroupBy::Hostname);
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let host_txt = buffer_text(&terminal);
        assert!(host_txt.contains("Group [O]: Host"), "{host_txt}");
        assert!(host_txt.contains("▾ 10.0.0.1 (2)"), "{host_txt}");
        assert!(!host_txt.contains("▾ truc-bidule (2)"), "{host_txt}");

        // 3. Press 'O' -> Auto mode: unifies `truc-bidule` + `truc-bidule--root` logically
        app.handle_key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
        assert_eq!(app.group_by, HostGroupBy::Auto);
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let auto_txt = buffer_text(&terminal);
        assert!(auto_txt.contains("Group [O]: Auto"), "{auto_txt}");
        assert!(auto_txt.contains("▾ truc-bidule (2)"), "{auto_txt}");

        // 4. Press 'O' -> None (Flat) mode: no group headers
        app.handle_key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
        assert_eq!(app.group_by, HostGroupBy::None);
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let flat_txt = buffer_text(&terminal);
        assert!(flat_txt.contains("Group [O]: Flat"), "{flat_txt}");
        assert!(!flat_txt.contains("▾ truc-bidule"), "{flat_txt}");
        assert!(!flat_txt.contains("▾ 10.0.0.1"), "{flat_txt}");

        // 5. Press 'O' -> wraps back to Logical
        app.handle_key(KeyEvent::new(KeyCode::Char('O'), KeyModifiers::SHIFT));
        assert_eq!(app.group_by, HostGroupBy::Logical);
    }

    #[tokio::test]
    async fn tailscale_auth_modal_traps_check_mode_renders_url_and_resumes_on_approval() {
        use crate::app::{AppEvent, Modal, SftpPane, TailscaleAuthStatus};
        use crate::ssh::route::SshTarget;
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

        let root = tempfile::tempdir().unwrap();
        let cfg = root.path().join("ssh_config");
        std::fs::write(
            &cfg,
            "Host lab1-server01\n    HostName lab1-server01.my-tailnet.ts.net\n    User devops\n",
        )
        .unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        let target = SshTarget::new("lab1-server01");

        // Simulate SFTP failing with Tailscale check-mode banner
        app.handle_async_event(AppEvent::SftpConnected {
            pane: SftpPane::Remote,
            attempt_id: app.sftp.connect_gen,
            alias: "lab1-server01".into(),
            target: target.clone(),
            port: 22,
            user: Some("devops".into()),
            initial_path: None,
            allow_interactive_retry: true,
            result: Err(
                "SFTP handshake failed: # Tailscale SSH requires an additional check.\n# To authenticate, visit: https://login.tailscale.com/a/stale123\nPermission denied (tailscale).".into(),
            ),
        });

        let session_id = match &app.modal {
            Modal::TailscaleAuth(st) => {
                assert_eq!(st.alias, "lab1-server01");
                assert_eq!(st.status, TailscaleAuthStatus::RequestingUrl);
                assert!(app.needs_periodic_tick());
                st.session_id
            }
            _ => panic!("expected Modal::TailscaleAuth"),
        };

        // Live session emits fresh check-mode URL
        let live_url = "https://login.tailscale.com/a/live9999abcdef";
        app.handle_async_event(AppEvent::TailscaleAuthUrl {
            session_id,
            url: live_url.into(),
        });

        let backend = TestBackend::new(100, 28);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let rendered = buffer_text(&terminal);
        assert!(rendered.contains("Tailscale SSH Re-auth"), "{rendered}");
        assert!(rendered.contains(live_url), "{rendered}");
        assert!(rendered.contains("Open in browser"), "{rendered}");
        assert!(rendered.contains("Copy URL"), "{rendered}");

        // Press 'c' -> copies URL and shows feedback note
        app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE));
        if let Modal::TailscaleAuth(ref st) = app.modal {
            assert_eq!(
                st.browser_note.as_deref(),
                Some("Copied auth URL to clipboard")
            );
        } else {
            panic!("modal should remain open after copying URL");
        }

        // Simulate browser approval completing -> closes modal and reports success
        app.handle_async_event(AppEvent::TailscaleAuthFinished {
            session_id,
            result: Ok(()),
        });
        assert!(matches!(app.modal, Modal::None));
        assert!(app.tailscale_auth_task.is_none());
        assert!(
            app.status.text.contains("Tailscale SSH authenticated")
                || app.status.text.contains("Connecting SFTP"),
            "{}",
            app.status.text
        );
    }

    #[cfg(unix)]
    #[test]
    fn whale_mode_renders_hidden_rollup_symlink_unmeasured_dash_and_filtered_total() {
        let root = tempfile::tempdir().unwrap();
        let measured = root.path().join("measured_dir");
        let unmeasured = root.path().join("unmeasured_dir");
        let hidden_dir = root.path().join(".cache");
        std::fs::create_dir(&measured).unwrap();
        std::fs::create_dir(&unmeasured).unwrap();
        std::fs::create_dir(&hidden_dir).unwrap();
        std::fs::write(root.path().join("plain.txt"), vec![b'x'; 4096]).unwrap();
        std::os::unix::fs::symlink(&measured, root.path().join("alias_dir")).unwrap();

        let cfg = root.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = root.path().to_path_buf();
        app.sftp.refresh_local().unwrap();

        app.sftp
            .local_dir_sizes
            .insert(measured.display().to_string(), 200 * 1024);
        app.sftp
            .local_dir_sizes
            .insert(hidden_dir.display().to_string(), 100 * 1024);
        app.handle_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE));

        // Select `measured_dir` to also verify the bottom selected-entry bar shows its measured size.
        let measured_idx = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "measured_dir")
            .unwrap();
        app.sftp.local_selected = measured_idx;

        let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let txt = buffer_text(&terminal);
        assert!(txt.contains("[hidden] (1)"), "{txt}");
        assert!(txt.contains("symlink"), "{txt}");
        assert!(txt.contains("200.0 KB"), "{txt}");
        assert!(txt.contains("100.0 KB"), "{txt}");
        // Unmeasured dir shows `—` in Usage instead of a misleading `0%`.
        assert!(
            txt.contains("unmeasured_dir/") && txt.contains("—"),
            "{txt}"
        );
        // Bottom bar shows measured size instead of `<DIR>`.
        let bottom_line = txt.lines().rev().nth(2).unwrap_or("");
        assert!(
            bottom_line.contains("200.0 KB") && !bottom_line.contains("<DIR>"),
            "bottom bar should display measured dir size: {bottom_line}\nfull:\n{txt}"
        );

        // `[hidden]` says when something in it is not counted.
        let uncounted = root.path().join(".uncounted");
        std::fs::create_dir(&uncounted).unwrap();
        app.sftp.refresh_local().unwrap();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let partial_txt = buffer_text(&terminal);
        assert!(partial_txt.contains("≥100.0 KB"), "{partial_txt}");
        assert!(partial_txt.contains("incomplete"), "{partial_txt}");
        assert!(partial_txt.contains("[USAGE • ≥"), "{partial_txt}");
        std::fs::remove_dir(&uncounted).unwrap();
        app.sftp.refresh_local().unwrap();

        // With an active filter, `[USAGE • ...]` matches only filtered rows and omits `[hidden]`.
        app.sftp.local_filter = "measured".to_string();
        terminal.draw(|f| render(f, &mut app)).unwrap();
        let filtered_txt = buffer_text(&terminal);
        assert!(
            filtered_txt.contains("[USAGE • 200.0 KB]"),
            "{filtered_txt}"
        );
        assert!(!filtered_txt.contains("[hidden]"), "{filtered_txt}");
    }
}
