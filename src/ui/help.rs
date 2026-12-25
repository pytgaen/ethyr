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
        ActionScope::Global => &[("Ctrl+C", "Quit (copies the selection in the editor)")],
        ActionScope::Hosts => &[
            ("↑/↓ or k/j", "Select a host"),
            ("s", "Connect via SSH (same key as in Files)"),
            ("Space", "Mark / Unmark host (same key as in Files)"),
            ("Esc", "Clear search, tag filter, then marks"),
        ],
        ActionScope::Files => &[
            ("↑/↓ or k/j", "Select an entry"),
            ("Tab or h/l", "Switch between local and remote panes"),
            ("Enter", "Open directory"),
            ("Bksp", "Parent directory"),
            ("Space or m", "Mark / Unmark entry"),
            ("a", "Mark / Unmark every entry of the pane"),
            ("u", "Upload / Download too"),
            ("Ctrl+X", "Cancel the running transfer or sync"),
            ("Esc", "Clear filter, then marks, then leave"),
        ],
        ActionScope::Tunnels => &[
            ("↑/↓ or k/j", "Select a tunnel"),
            ("Space", "Start / Stop selected tunnel"),
        ],
        ActionScope::Snippets => &[
            ("↑/↓ or k/j", "Select a snippet, or scroll the output"),
            ("Tab", "Switch between the list and the output"),
            ("J/K", "Scroll the output"),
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
