use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::actions::{ActionScope, KeyBindingMap, all_actions};
use crate::app::{ActiveTab, App};
use crate::ui::theme;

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
            ("F4", "Edit selected SSH host (same as e)"),
            ("F6", "Toggle Host Inspector panel (same as I)"),
            ("Space", "Mark / Unmark host (same key as in Files)"),
            ("Esc", "Clear search, tag filter, then marks"),
        ],
        ActionScope::Files => &[
            ("↑/↓ or k/j", "Select an entry"),
            ("Home/End", "Jump to first / last entry"),
            ("PgUp/PgDn", "Page through entries"),
            ("Tab / h,l / ←,→", "Switch between panes"),
            ("Enter", "Open directory"),
            ("Bksp", "Parent directory"),
            ("Space", "Mark / Unmark entry"),
            ("u", "Upload / Download too"),
            (":", "Open File Actions picker (same as !)"),
            ("F2", "Rename selected entry (same as r)"),
            ("F4 / Shift+F4", "Edit built-in / external $EDITOR (e / E)"),
            ("F6", "Toggle dual-pane layout (same as p)"),
            ("Esc", "Clear filter, Find view, marks, then leave"),
        ],
        ActionScope::Tunnels => &[
            ("↑/↓ or k/j", "Select a tunnel"),
            ("Home/End", "Jump to first / last tunnel"),
            ("PgUp/PgDn", "Page through tunnels"),
            ("Space", "Start / Stop selected tunnel"),
            ("Esc", "Back to Hosts"),
        ],
        ActionScope::Snippets => &[
            ("↑/↓ or k/j", "Select a snippet, or scroll the output"),
            ("Home/End", "Jump to first / last item"),
            ("PgUp/PgDn", "Page the output"),
            ("Tab", "Switch between the list and the output"),
            ("J/K", "Scroll the output"),
            ("F4", "Edit selected snippet (same as e)"),
            ("Esc", "Back to Hosts"),
        ],
    }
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

/// One key per line, the current tab first.
fn help_lines(tab: ActiveTab, kb: &KeyBindingMap) -> Vec<Line<'static>> {
    let current = ActionScope::from_tab(tab);
    let others = [
        ActionScope::Global,
        ActionScope::Hosts,
        ActionScope::Files,
        ActionScope::Tunnels,
        ActionScope::Snippets,
    ];
    let scopes = std::iter::once(current).chain(others.into_iter().filter(|s| *s != current));

    let entry = |key: String, description: &'static str| {
        Line::from(vec![
            Span::styled(format!("   {key:<12} "), theme::key_badge_style()),
            Span::styled(description, Style::default().fg(theme::text_primary())),
        ])
    };

    let mut lines = Vec::new();
    for scope in scopes {
        if !lines.is_empty() {
            lines.push(Line::raw(""));
        }
        let note = if scope == current { " (this tab)" } else { "" };
        lines.push(Line::from(Span::styled(
            format!(" {}{note}", section_title(scope)),
            Style::default()
                .fg(theme::accent_mauve())
                .add_modifier(Modifier::BOLD),
        )));
        for spec in all_actions().iter().filter(|a| a.scope == scope) {
            let key = kb.label_for(spec.id);
            if !key.is_empty() {
                lines.push(entry(key, spec.label));
            }
        }
        for (key, description) in fixed_keys(scope) {
            lines.push(entry((*key).to_string(), description));
        }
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
pub fn max_scroll(screen: Rect, app: &App) -> usize {
    let visible = help_area(screen).height.saturating_sub(2) as usize;
    help_lines(app.active_tab, &app.settings.keybindings)
        .len()
        .saturating_sub(visible)
}

pub fn render_help_modal(frame: &mut Frame, scroll: usize, app: &App) {
    let area = help_area(frame.area());
    frame.render_widget(Clear, area);

    let lines = help_lines(app.active_tab, &app.settings.keybindings);
    let visible = area.height.saturating_sub(2) as usize;
    let max_scroll = lines.len().saturating_sub(visible);
    let scroll = scroll.min(max_scroll);
    let below = max_scroll - scroll;
    let more = if below > 0 {
        format!(" ↓ {below} more ")
    } else {
        String::new()
    };

    let palette = app
        .settings
        .keybindings
        .label_for(crate::actions::ActionId::CommandPalette);
    let block = Block::default()
        .title(" Keys — ↑↓ scroll • Esc close ")
        .title_style(theme::title_style())
        .title_bottom(Line::from(more).right_aligned())
        .title_bottom(format!(" {palette}: search and run any action "))
        .borders(Borders::ALL)
        .border_style(theme::border_style(true))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    frame.render_widget(Paragraph::new(lines).scroll((scroll as u16, 0)), inner);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_help_never_documents_m_as_mark() {
        let kb = KeyBindingMap::default();
        let lines = help_lines(ActiveTab::Sftp, &kb);
        let rendered: Vec<String> = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect();
        assert!(
            !rendered.iter().any(|l| l.contains("Space or m")),
            "help must not document `m` as Mark (it triggers Move)"
        );
        assert!(
            rendered
                .iter()
                .any(|l| l.contains("Space") && l.contains("Mark / Unmark entry")),
            "Space should be documented as Mark / Unmark entry"
        );
    }
}
