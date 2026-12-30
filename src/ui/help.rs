use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use crate::actions::search::match_words;
use crate::actions::{ActionId, ActionScope, KeyBindingMap, all_actions};
use crate::app::{ActiveTab, App, HelpState, Modal};
use crate::ui::{text, theme, window_keys};

/// Keys handled by the tabs themselves, which cannot be rebound.
fn fixed_keys(scope: ActionScope) -> &'static [(&'static str, &'static str)] {
    match scope {
        ActionScope::Global => &[
            ("Ctrl+C", "Quit (copies the selection in the editor)"),
            ("F1", "Show Keybindings & Help (same as ?)"),
            ("F7", "Open Command Palette (same as Ctrl+P)"),
            ("F9", "Open Settings & Keybindings (same as ,)"),
        ],
        ActionScope::Hosts => &[
            ("↑/↓ or k/j", "Select a host"),
            ("Home/End", "Jump to first / last host"),
            ("PgUp/PgDn", "Page through hosts"),
            ("s", "Connect via SSH (same key as in Files)"),
            ("t", "Open Tunnels tab"),
            ("A", "Attach remote tmux (same key as in Files)"),
            ("F4", "Edit selected SSH host (same as e)"),
            ("F6", "Toggle Host Inspector panel (same as I)"),
            ("Esc", "Clear search, tag filter, then marks"),
        ],
        ActionScope::Files => &[
            ("↑/↓ or k/j", "Select an entry"),
            ("Home/End", "Jump to first / last entry"),
            ("PgUp/PgDn", "Page through entries"),
            ("Tab, h/l, ←→", "Switch between panes"),
            ("Enter", "Open directory, or preview file"),
            ("Bksp", "Parent directory"),
            ("Space", "Mark / Unmark entry"),
            ("u", "Upload / Download too"),
            ("n", "Create new file (same as a)"),
            (":", "Open File Actions picker (same as !)"),
            ("F2", "Rename selected entry (same as r)"),
            ("F4 / Shift+F4", "Edit built-in / external $EDITOR (e / E)"),
            ("F6", "Toggle dual-pane layout (same as p)"),
            ("Esc", "Clear filter, Find view, then marks"),
        ],
        ActionScope::Tunnels => &[
            ("↑/↓ or k/j", "Select a tunnel"),
            ("Home/End", "Jump to first / last tunnel"),
            ("PgUp/PgDn", "Page through tunnels"),
            ("Space", "Start / Stop selected tunnel"),
        ],
        ActionScope::Snippets => &[
            ("↑/↓ or k/j", "Select a snippet, or scroll the output"),
            ("Home/End", "Jump to first / last item"),
            ("PgUp/PgDn", "Page the output"),
            ("Tab", "Switch between the list and the output"),
            ("J/K", "Scroll the output"),
            ("F4", "Edit selected snippet (same as e)"),
        ],
    }
}

/// A key of a tab.
enum Key {
    Action(ActionId),
    /// One of [`fixed_keys`].
    Fixed(&'static str),
}

/// The keys of a tab that has many: what to learn first, then by task.
fn groups(scope: ActionScope) -> &'static [(&'static str, &'static [Key])] {
    use ActionId as Id;
    use Key::{Action, Fixed};
    match scope {
        ActionScope::Hosts => &[
            (
                "essential keys",
                &[
                    Action(Id::HostConnect),
                    Action(Id::HostSftp),
                    Action(Id::HostAttach),
                    Action(Id::HostSessions),
                    Action(Id::HostSearch),
                    Action(Id::HostTagFilter),
                    Action(Id::HostMark),
                    Action(Id::HostPing),
                    Action(Id::HostManage),
                ],
            ),
            (
                "connect",
                &[
                    Action(Id::HostUserOverride),
                    Action(Id::HostTmuxWindow),
                    Action(Id::HostTmuxSplit),
                    Action(Id::HostCopyKey),
                    Action(Id::HostOpenSnippets),
                    Action(Id::HostGlobalRoute),
                    Action(Id::HostPerHostRoute),
                    Action(Id::HostTailscaleAuth),
                    Action(Id::HostKeyPolicy),
                    Fixed("s"),
                    Fixed("t"),
                    Fixed("A"),
                ],
            ),
            (
                "watch",
                &[
                    Action(Id::HostPingAll),
                    Action(Id::HostTelemetry),
                    Action(Id::ToggleInspector),
                    Fixed("F6"),
                ],
            ),
            (
                "arrange the list",
                &[
                    Action(Id::HostPin),
                    Action(Id::HostSort),
                    Action(Id::HostGroupToggle),
                    Action(Id::HostToggleGit),
                    Action(Id::HostToggleTailscaleAll),
                    Action(Id::HostReload),
                    Fixed("Esc"),
                ],
            ),
            (
                "~/.ssh/config",
                &[
                    Action(Id::HostEdit),
                    Action(Id::HostAdd),
                    Action(Id::HostDelete),
                    Action(Id::HostEditRawConfig),
                    Fixed("F4"),
                ],
            ),
        ],
        ActionScope::Files => &[
            (
                "essential keys",
                &[
                    Fixed("Enter"),
                    Fixed("Bksp"),
                    Fixed("Space"),
                    Action(Id::FilesFilter),
                    Action(Id::FilesFind),
                    Action(Id::FilesToggleDualPane),
                    Fixed("Tab, h/l, ←→"),
                    Action(Id::FilesTransfer),
                    Action(Id::FilesMiniEdit),
                    Action(Id::FilesGitTower),
                ],
            ),
            (
                "open and edit",
                &[
                    Action(Id::FilesPreview),
                    Action(Id::FilesExternalEdit),
                    Action(Id::FilesContentDiff),
                    Action(Id::FilesRunAction),
                    Fixed("F4 / Shift+F4"),
                    Fixed(":"),
                    Action(Id::FilesGitRevokeTrust),
                ],
            ),
            (
                "select",
                &[
                    Action(Id::FilesInvertSelection),
                    Action(Id::FilesSelectAll),
                    Action(Id::FilesSelectPattern),
                    Action(Id::FilesUnselectPattern),
                    Action(Id::FilesStageToggle),
                    Action(Id::FilesOpenStaging),
                    Fixed("Esc"),
                ],
            ),
            (
                "copy, move, create",
                &[
                    Action(Id::FilesTransferOptions),
                    Action(Id::FilesMove),
                    Action(Id::FilesRsyncSync),
                    Action(Id::FilesNewFile),
                    Action(Id::FilesMkdir),
                    Action(Id::FilesRename),
                    Action(Id::FilesDelete),
                    Action(Id::FilesChmod),
                    Action(Id::FilesCopyPath),
                    Action(Id::FilesCancelOp),
                    Fixed("u"),
                    Fixed("n"),
                    Fixed("F2"),
                ],
            ),
            (
                "go somewhere",
                &[
                    Action(Id::FilesGotoPath),
                    Action(Id::OpenBookmarks),
                    Action(Id::AddBookmark),
                    Action(Id::FilesEqualizePanes),
                    Action(Id::FilesSwapPanes),
                    Action(Id::FilesQuitCd),
                ],
            ),
            (
                "what is shown",
                &[
                    Action(Id::FilesSort),
                    Action(Id::FilesToggleHidden),
                    Action(Id::FilesWhaleMode),
                    Action(Id::FilesDirSize),
                    Action(Id::FilesToggleDiff),
                    Action(Id::FilesExitFind),
                    Action(Id::FilesRefresh),
                    Fixed("F6"),
                ],
            ),
            (
                "the host of the pane",
                &[
                    Action(Id::FilesConnectPane),
                    Action(Id::FilesSsh),
                    Action(Id::FilesAttach),
                    Action(Id::FilesSplit),
                    Action(Id::FilesDisconnect),
                ],
            ),
        ],
        ActionScope::Global | ActionScope::Tunnels | ActionScope::Snippets => &[],
    }
}

struct Entry {
    id: Option<ActionId>,
    key: String,
    description: &'static str,
}

impl Entry {
    fn is(&self, key: &Key) -> bool {
        match key {
            Key::Action(id) => self.id == Some(*id),
            Key::Fixed(key) => self.id.is_none() && self.key == *key,
        }
    }

    /// A single character is a key, with its case; anything longer is looked for in the text.
    fn answers(&self, query: &str, section: &str) -> bool {
        if query.chars().count() == 1 {
            return self
                .key
                .split([' ', ',', '/'])
                .chain([self.key.as_str()])
                .any(|key| key == query);
        }
        let around = format!("{} {section}", self.key);
        match_words(query, self.description, &around).is_some()
    }
}

/// Every key of a tab: first the ones that can be rebound.
fn entries(scope: ActionScope, kb: &KeyBindingMap) -> Vec<Entry> {
    let actions = all_actions().iter().filter(|a| a.scope == scope);
    let actions = actions.map(|spec| Entry {
        id: Some(spec.id),
        key: kb.label_for(spec.id),
        description: spec.label,
    });
    let mut entries: Vec<Entry> = actions.filter(|entry| !entry.key.is_empty()).collect();
    for &(key, description) in fixed_keys(scope) {
        if entries.iter().all(|entry| entry.key != key) {
            entries.push(Entry {
                id: None,
                key: key.to_string(),
                description,
            });
        }
    }
    entries
}

fn section_title(scope: ActionScope) -> &'static str {
    match scope {
        ActionScope::Global => "Everywhere",
        ActionScope::Hosts => "[1] Hosts",
        ActionScope::Files => "[2] Files",
        ActionScope::Tunnels => "[3] Tunnels",
        ActionScope::Snippets => "[4] Snippets",
    }
}

type Section = (String, Vec<Entry>);

/// The keys of every tab, the current one first.
fn tab_sections(tab: ActiveTab, kb: &KeyBindingMap) -> Vec<Section> {
    let current = ActionScope::from_tab(tab);
    let others = [
        ActionScope::Global,
        ActionScope::Hosts,
        ActionScope::Files,
        ActionScope::Tunnels,
        ActionScope::Snippets,
    ];
    let scopes = std::iter::once(current).chain(others.into_iter().filter(|s| *s != current));

    let mut sections = Vec::new();
    for scope in scopes {
        let title = section_title(scope);
        let here = if scope == current { " (this tab)" } else { "" };
        let mut left = entries(scope, kb);
        for (task, keys) in groups(scope) {
            let mut group = Vec::new();
            for key in *keys {
                let position = left.iter().position(|entry| entry.is(key));
                group.extend(position.map(|position| left.remove(position)));
            }
            sections.push((format!("{title}{here} — {task}"), group));
        }
        let title = if groups(scope).is_empty() {
            format!("{title}{here}")
        } else {
            format!("{title}{here} — move")
        };
        sections.push((title, left));
    }
    sections
}

/// What the list is about: the open window, or else the tabs.
fn sections(app: &App) -> Vec<Section> {
    let Some(window) = window_keys::of(&app.modal, app) else {
        return tab_sections(app.active_tab, &app.settings.keybindings);
    };
    let title = window.title.to_string();
    let entries = window.all().into_iter().map(|key| Entry {
        id: None,
        key: key.key.to_string(),
        description: key.what,
    });
    vec![(title, entries.collect())]
}

/// One key per line, those that answer the query.
fn help_lines(sections: Vec<Section>, query: &str) -> Vec<Line<'static>> {
    let query = query.trim();
    let keys = sections.iter().flat_map(|(_, entries)| entries);
    let column = keys.map(|entry| text::width(&entry.key)).max();
    let column = column.unwrap_or(0).max(12);
    let mut lines = Vec::new();
    for (title, mut entries) in sections {
        if !query.is_empty() {
            // Not the task: looking for "copy" is not about everything filed next to it.
            let tab = title.split(" — ").next().unwrap_or(&title);
            entries.retain(|entry| entry.answers(query, tab));
        }
        if entries.is_empty() {
            continue;
        }
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        lines.push(Line::from(Span::styled(
            format!(" {title}"),
            Style::default()
                .fg(theme::accent_mauve())
                .add_modifier(Modifier::BOLD),
        )));
        lines.extend(entries.into_iter().map(|entry| {
            Line::from(vec![
                Span::styled(
                    format!("   {:<column$} ", entry.key),
                    theme::key_badge_style(),
                ),
                Span::styled(
                    entry.description,
                    Style::default().fg(theme::text_primary()),
                ),
            ])
        }));
    }
    if lines.is_empty() {
        lines.push(Line::from(Span::styled(
            format!(" No key or action matches '{query}'."),
            theme::muted_style(),
        )));
    }
    lines
}

fn help_area(screen: Rect) -> Rect {
    let width = screen.width.min(76);
    let height = screen
        .height
        .saturating_sub(2)
        .clamp(10, 40)
        .min(screen.height);
    Rect {
        x: screen.x + (screen.width - width) / 2,
        y: screen.y + (screen.height - height) / 2,
        width,
        height,
    }
}

/// Last useful scroll offset of the help on a screen of this size.
pub fn max_scroll(screen: Rect, state: &HelpState, app: &App) -> usize {
    let visible = help_area(screen).height.saturating_sub(2) as usize;
    help_lines(sections(app), &state.query)
        .len()
        .saturating_sub(visible)
}

pub fn render_help_modal(frame: &mut Frame, state: &HelpState, app: &App) {
    let area = help_area(frame.area());
    frame.render_widget(Clear, area);

    let lines = help_lines(sections(app), &state.query);
    let visible = area.height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(visible);
    let scroll = state.scroll.min(max_scroll);
    let below = max_scroll - scroll;
    let more = if below > 0 {
        format!(" ↓ {below} more ")
    } else {
        String::new()
    };

    let title = if state.typing {
        format!(" Keys — / {}▌ a word, or a key ", state.query)
    } else if state.query.is_empty() {
        " Keys — / search • ↑↓ scroll • Esc close ".to_string()
    } else {
        format!(" Keys — {} (Esc to show all) ", state.query)
    };
    // Not from a window: the palette is about the tabs.
    let palette = if matches!(app.modal, Modal::Help(_)) {
        let key = app.settings.keybindings.label_for(ActionId::CommandPalette);
        format!(" {key}: search and run any action ")
    } else {
        String::new()
    };
    let block = theme::window()
        .title(title)
        .title_style(theme::title_style())
        .title_bottom(Line::from(more).right_aligned())
        .title_bottom(palette)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), inner);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered(tab: ActiveTab, query: &str) -> Vec<String> {
        help_lines(tab_sections(tab, &KeyBindingMap::default()), query)
            .iter()
            .map(|line| line.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn essential_keys_come_first_and_nothing_is_lost_or_repeated() {
        for tab in [ActiveTab::Hosts, ActiveTab::Sftp] {
            let scope = ActionScope::from_tab(tab);
            let lines = rendered(tab, "");
            let end = lines.iter().position(String::is_empty).unwrap();
            assert!(lines[0].ends_with("(this tab) — essential keys"));
            assert_eq!(end - 1, groups(scope)[0].1.len(), "{:?}", &lines[..end]);
            for entry in entries(scope, &KeyBindingMap::default()) {
                let (key, what) = (format!("   {} ", entry.key), entry.description);
                let shown = |l: &&String| l.starts_with(&key) && l.ends_with(what);
                assert!(lines.iter().any(|l| shown(&l)), "{key}{what} is missing");
            }
        }
        let lines = rendered(ActiveTab::Sftp, "");
        let marks: Vec<_> = lines.iter().filter(|l| l.contains("Mark /")).collect();
        assert_eq!(
            marks,
            [
                "   Space         Mark / Unmark entry",
                "   Space         Mark / Unmark host"
            ]
        );
    }

    /// An action added later must be filed under a task.
    #[test]
    fn every_action_of_a_tab_with_groups_is_in_one() {
        for scope in [ActionScope::Hosts, ActionScope::Files] {
            for spec in all_actions().iter().filter(|a| a.scope == scope) {
                let keys = groups(scope).iter().flat_map(|(_, keys)| *keys);
                let times = keys
                    .filter(|key| matches!(key, Key::Action(id) if *id == spec.id))
                    .count();
                assert_eq!(times, 1, "{:?}", spec.id);
            }
        }
        // Only the keys that move are left for the last section.
        let kb = KeyBindingMap::default();
        for (title, entries) in tab_sections(ActiveTab::Sftp, &kb) {
            if title.ends_with("— move") {
                let left: Vec<_> = entries.iter().map(|entry| entry.key.as_str()).collect();
                assert_eq!(left, ["↑/↓ or k/j", "Home/End", "PgUp/PgDn"], "{title}");
            }
        }
    }

    #[test]
    fn searching_finds_words_and_single_keys() {
        let copies = rendered(ActiveTab::Sftp, "copy");
        assert!(copies.iter().any(|l| l.contains("Copy / Transfer")));
        assert!(!copies.iter().any(|l| l.contains("Rename")));

        // `G` is not `g`.
        let tower = rendered(ActiveTab::Sftp, "G");
        assert!(tower.iter().any(|l| l.contains("Git Control Tower")));
        assert!(!tower.iter().any(|l| l.contains("Go to directory")));
        // One of several keys of a line.
        let panes = rendered(ActiveTab::Sftp, "Tab");
        assert!(panes.iter().any(|l| l.contains("Switch between panes")));

        let none = rendered(ActiveTab::Sftp, "zzz");
        assert_eq!(none, [" No key or action matches 'zzz'."]);
    }
}
