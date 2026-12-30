use std::collections::{HashMap, HashSet};
use std::fmt;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::registry::{ActionId, ActionScope, all_actions};

/// Normalized key combination that distinguishes uppercase vs lowercase characters
/// and modifier combinations (e.g. `Ctrl+P` vs `p`, `I` vs `i`, `A` vs `a`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct KeyCombo {
    pub code: KeyCode,
    pub modifiers: KeyModifiers,
}

impl KeyCombo {
    pub fn from_key_event(key: KeyEvent) -> Self {
        Self::normalize(key.code, key.modifiers)
    }

    pub fn normalize(code: KeyCode, mut modifiers: KeyModifiers) -> Self {
        // Ignore lock/super noise and normalize SHIFT on characters where the char itself
        // already encodes case/symbol (e.g. 'I', '?', '|', '*').
        modifiers &= KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT;
        if let KeyCode::Char(c) = code {
            if modifiers.contains(KeyModifiers::CONTROL) {
                // Normalize Ctrl+P / Ctrl+p to lowercase char + CONTROL (unless SHIFT explicitly kept?)
                // Terminal sends lowercase 'p' with CONTROL for Ctrl+P.
                return Self {
                    code: KeyCode::Char(c.to_ascii_lowercase()),
                    modifiers: modifiers - KeyModifiers::SHIFT,
                };
            }
            if modifiers.contains(KeyModifiers::SHIFT) && c.is_ascii_lowercase() {
                modifiers.remove(KeyModifiers::SHIFT);
                return Self {
                    code: KeyCode::Char(c.to_ascii_uppercase()),
                    modifiers,
                };
            }
            if !c.is_ascii_control() {
                modifiers.remove(KeyModifiers::SHIFT);
            }
        }
        Self { code, modifiers }
    }

    /// Parse a keybinding string from `config.toml`, e.g. `"ctrl+p"`, `"enter"`, `"I"`, `"?"`, `"f"`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("keybinding cannot be empty".to_string());
        }

        // Handle literal `+` key
        if trimmed == "+" {
            return Ok(Self::normalize(KeyCode::Char('+'), KeyModifiers::NONE));
        }

        let parts: Vec<&str> = trimmed.split('+').collect();
        let mut modifiers = KeyModifiers::NONE;
        let key_part = *parts.last().unwrap_or(&"");
        if key_part.is_empty() {
            return Err(format!("invalid keybinding '{raw}'"));
        }

        for &m in &parts[..parts.len() - 1] {
            match m.trim().to_ascii_lowercase().as_str() {
                "ctrl" | "control" => modifiers |= KeyModifiers::CONTROL,
                "alt" | "meta" => modifiers |= KeyModifiers::ALT,
                "shift" => modifiers |= KeyModifiers::SHIFT,
                other => {
                    return Err(format!(
                        "unknown modifier '{other}' in keybinding '{raw}' (supported: ctrl, alt, shift)"
                    ));
                }
            }
        }

        let key_trimmed = key_part.trim();
        let code = match key_trimmed.to_ascii_lowercase().as_str() {
            "enter" | "return" => KeyCode::Enter,
            "esc" | "escape" => KeyCode::Esc,
            "tab" => KeyCode::Tab,
            "backtab" => KeyCode::BackTab,
            "space" => KeyCode::Char(' '),
            "backspace" | "bksp" => KeyCode::Backspace,
            "delete" | "del" => KeyCode::Delete,
            "up" => KeyCode::Up,
            "down" => KeyCode::Down,
            "left" => KeyCode::Left,
            "right" => KeyCode::Right,
            "home" => KeyCode::Home,
            "end" => KeyCode::End,
            "pageup" | "pgup" => KeyCode::PageUp,
            "pagedown" | "pgdn" => KeyCode::PageDown,
            other
                if other.starts_with('f')
                    && other.len() >= 2
                    && other[1..].chars().all(|c| c.is_ascii_digit()) =>
            {
                let n: u8 = other[1..]
                    .parse()
                    .ok()
                    .filter(|&n| (1..=12).contains(&n))
                    .ok_or_else(|| {
                        format!("unsupported function key '{key_part}' in keybinding '{raw}' (supported: f1..f12)")
                    })?;
                KeyCode::F(n)
            }
            _ => {
                let mut chars = key_trimmed.chars();
                let Some(ch) = chars.next() else {
                    return Err(format!("invalid key '{key_part}' in keybinding '{raw}'"));
                };
                if chars.next().is_some() {
                    return Err(format!(
                        "unsupported key name '{key_part}' in keybinding '{raw}'"
                    ));
                }
                if modifiers.contains(KeyModifiers::SHIFT) && ch.is_ascii_lowercase() {
                    modifiers.remove(KeyModifiers::SHIFT);
                    KeyCode::Char(ch.to_ascii_uppercase())
                } else {
                    KeyCode::Char(ch)
                }
            }
        };

        Ok(Self::normalize(code, modifiers))
    }

    /// Whether this keybinding belongs to the Shift layer (uppercase letter or Shift-modified key).
    pub fn is_shift_layer(self) -> bool {
        self.modifiers.contains(KeyModifiers::SHIFT)
            || matches!(self.code, KeyCode::BackTab)
            || matches!(self.code, KeyCode::Char(c) if c.is_ascii_uppercase())
    }

    /// Format concisely for UI badges (Palette, Help, Footer).
    pub fn display_label(self) -> String {
        let mut prefix = String::new();
        if self.modifiers.contains(KeyModifiers::CONTROL) {
            prefix.push_str("Ctrl+");
        }
        if self.modifiers.contains(KeyModifiers::ALT) {
            prefix.push_str("Alt+");
        }
        if self.modifiers.contains(KeyModifiers::SHIFT) {
            prefix.push_str("Shift+");
        }
        let key = match self.code {
            KeyCode::Enter => "Enter".to_string(),
            KeyCode::Esc => "Esc".to_string(),
            KeyCode::Tab => "Tab".to_string(),
            KeyCode::BackTab => "Shift+Tab".to_string(),
            KeyCode::Backspace => "Bksp".to_string(),
            KeyCode::Delete => "Del".to_string(),
            KeyCode::Up => "↑".to_string(),
            KeyCode::Down => "↓".to_string(),
            KeyCode::Left => "←".to_string(),
            KeyCode::Right => "→".to_string(),
            KeyCode::Home => "Home".to_string(),
            KeyCode::End => "End".to_string(),
            KeyCode::PageUp => "PgUp".to_string(),
            KeyCode::PageDown => "PgDn".to_string(),
            KeyCode::F(n) => format!("F{n}"),
            KeyCode::Char(' ') => "Space".to_string(),
            KeyCode::Char(c) if self.modifiers.contains(KeyModifiers::CONTROL) => {
                c.to_ascii_uppercase().to_string()
            }
            KeyCode::Char(c) => c.to_string(),
            other => format!("{other:?}"),
        };
        format!("{prefix}{key}")
    }
}

impl fmt::Display for KeyCombo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_label())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBindingConflict {
    pub key: KeyCombo,
    pub first: ActionId,
    pub first_scope: ActionScope,
    pub second: ActionId,
    pub second_scope: ActionScope,
}

impl fmt::Display for KeyBindingConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "keybinding collision on '{}': {} ({}) conflicts with {} ({})",
            self.key.display_label(),
            self.first.config_key(),
            self.first_scope.label(),
            self.second.config_key(),
            self.second_scope.label()
        )
    }
}

/// Actions that were given their default key after v0.2. A configuration written before may use
/// that key for something else: it stays valid, and the action is left without a key.
const MOVED_DEFAULTS: [ActionId; 4] = [
    ActionId::HostAttach,
    ActionId::HostManage,
    ActionId::FilesNewFile,
    ActionId::HostGroupToggle,
];

#[derive(Debug, Clone)]
pub struct KeyBindingMap {
    action_to_key: HashMap<ActionId, KeyCombo>,
    overridden: HashSet<ActionId>,
    scope_key_to_action: HashMap<(ActionScope, KeyCombo), ActionId>,
}

impl Default for KeyBindingMap {
    fn default() -> Self {
        Self::with_overrides(&HashMap::new()).expect("default keybindings must never conflict")
    }
}

impl KeyBindingMap {
    /// Build a validated `KeyBindingMap` from defaults plus user overrides keyed by `(scope, action_key)`.
    pub fn with_overrides(
        overrides: &HashMap<(ActionScope, String), String>,
    ) -> Result<Self, Vec<String>> {
        let mut errors = Vec::new();
        let mut action_to_key: HashMap<ActionId, KeyCombo> = HashMap::new();
        let mut overridden: HashSet<ActionId> = HashSet::new();

        for spec in all_actions() {
            if spec.default_key.is_empty() {
                continue;
            }
            let combo = KeyCombo::parse(spec.default_key)
                .unwrap_or_else(|e| panic!("invalid default key for {:?}: {e}", spec.id));
            action_to_key.insert(spec.id, combo);
        }

        // Apply overrides and validate action names + key syntax
        for ((scope, key_name), raw_binding) in overrides {
            let Some(spec) = all_actions()
                .iter()
                .find(|a| a.scope == *scope && a.id.config_key() == key_name.as_str())
            else {
                errors.push(format!(
                    "keybindings.{}.{}: unknown action '{key_name}'",
                    scope.config_section(),
                    key_name
                ));
                continue;
            };
            match KeyCombo::parse(raw_binding) {
                Ok(combo) => {
                    action_to_key.insert(spec.id, combo);
                    overridden.insert(spec.id);
                }
                Err(msg) => {
                    errors.push(format!(
                        "keybindings.{}.{}: {msg}",
                        scope.config_section(),
                        key_name
                    ));
                }
            }
        }

        for id in MOVED_DEFAULTS {
            let scope = |id: ActionId| all_actions().iter().find(|a| a.id == id).map(|a| a.scope);
            let taken = overridden.iter().any(|&other| {
                action_to_key.get(&other) == action_to_key.get(&id)
                    && scope(other)
                        .zip(scope(id))
                        .is_some_and(|(a, b)| scopes_overlap(a, b))
            });
            if taken && !overridden.contains(&id) {
                action_to_key.remove(&id);
            }
        }

        // Detect collisions across simultaneously active scopes (and with fixed non-remappable keys)
        let mut scope_key_to_action: HashMap<(ActionScope, KeyCombo), ActionId> = HashMap::new();
        let specs = all_actions();
        let fixed_scopes = [
            ActionScope::Global,
            ActionScope::Hosts,
            ActionScope::Files,
            ActionScope::Tunnels,
            ActionScope::Snippets,
        ];
        for (idx, a) in specs.iter().enumerate() {
            let Some(&key_a) = action_to_key.get(&a.id) else {
                continue;
            };
            scope_key_to_action.insert((a.scope, key_a), a.id);

            for &fixed_scope in &fixed_scopes {
                if !scopes_overlap(a.scope, fixed_scope) {
                    continue;
                }
                for &(raw_fixed, desc) in fixed_keys_for_scope(fixed_scope) {
                    if let Ok(fixed_combo) = KeyCombo::parse(raw_fixed)
                        && key_a == fixed_combo
                    {
                        errors.push(format!(
                            "keybinding collision on '{}': {} ({}) conflicts with fixed key ({} — {})",
                            key_a.display_label(),
                            a.id.config_key(),
                            a.scope.label(),
                            fixed_scope.label(),
                            desc
                        ));
                    }
                }
            }

            for b in specs.iter().skip(idx + 1) {
                let Some(&key_b) = action_to_key.get(&b.id) else {
                    continue;
                };
                if key_a == key_b && scopes_overlap(a.scope, b.scope) {
                    let conflict = KeyBindingConflict {
                        key: key_a,
                        first: a.id,
                        first_scope: a.scope,
                        second: b.id,
                        second_scope: b.scope,
                    };
                    errors.push(conflict.to_string());
                }
            }
        }

        if !errors.is_empty() {
            return Err(errors);
        }

        Ok(Self {
            action_to_key,
            overridden,
            scope_key_to_action,
        })
    }

    pub fn is_overridden(&self, id: ActionId) -> bool {
        self.overridden.contains(&id)
    }

    pub fn key_for(&self, id: ActionId) -> Option<KeyCombo> {
        self.action_to_key.get(&id).copied()
    }

    pub fn is_shift_layer(&self, id: ActionId) -> bool {
        self.key_for(id).is_some_and(KeyCombo::is_shift_layer)
    }

    pub fn label_for(&self, id: ActionId) -> String {
        self.key_for(id)
            .map(KeyCombo::display_label)
            .unwrap_or_default()
    }

    pub fn lookup(&self, scope: ActionScope, key: KeyEvent) -> Option<ActionId> {
        let combo = KeyCombo::from_key_event(key);
        self.scope_key_to_action.get(&(scope, combo)).copied()
    }

    pub fn lookup_global(&self, key: KeyEvent) -> Option<ActionId> {
        self.lookup(ActionScope::Global, key)
    }
}

pub fn scopes_overlap(a: ActionScope, b: ActionScope) -> bool {
    a == b || a == ActionScope::Global || b == ActionScope::Global
}

/// Non-remappable keys handled directly by each tab/global handler.
/// Included in collision detection so user overrides cannot silently shadow navigation or fixed aliases.
pub fn fixed_keys_for_scope(scope: ActionScope) -> &'static [(&'static str, &'static str)] {
    match scope {
        ActionScope::Global => &[
            ("esc", "cancel / close"),
            ("ctrl+c", "quit"),
            ("f1", "help"),
            ("f7", "command palette"),
            ("f9", "settings"),
        ],
        ActionScope::Hosts => &[
            ("j", "down"),
            ("k", "up"),
            ("down", "down"),
            ("up", "up"),
            ("home", "first"),
            ("end", "last"),
            ("pgup", "page up"),
            ("pgdn", "page down"),
            ("s", "connect SSH alias"),
            ("t", "open Tunnels tab"),
            ("f4", "edit host"),
            ("f6", "toggle inspector"),
        ],
        ActionScope::Files => &[
            ("j", "down"),
            ("k", "up"),
            ("h", "left pane"),
            ("l", "right pane"),
            ("down", "down"),
            ("up", "up"),
            ("left", "left pane"),
            ("right", "right pane"),
            ("home", "first"),
            ("end", "last"),
            ("pgup", "page up"),
            ("pgdn", "page down"),
            ("tab", "switch pane"),
            ("enter", "open directory, preview file"),
            ("backspace", "parent directory"),
            ("space", "mark entry"),
            ("u", "transfer alias"),
            (":", "file actions alias"),
            ("f2", "rename"),
            ("f4", "edit (built-in)"),
            ("shift+f4", "edit ($EDITOR)"),
            ("f6", "toggle dual-pane"),
        ],
        ActionScope::Tunnels => &[
            ("j", "down"),
            ("k", "up"),
            ("down", "down"),
            ("up", "up"),
            ("home", "first"),
            ("end", "last"),
            ("pgup", "page up"),
            ("pgdn", "page down"),
            ("space", "toggle tunnel"),
        ],
        ActionScope::Snippets => &[
            ("j", "down"),
            ("k", "up"),
            ("J", "scroll output down"),
            ("K", "scroll output up"),
            ("down", "down"),
            ("up", "up"),
            ("home", "first"),
            ("end", "last"),
            ("pgup", "page up"),
            ("pgdn", "page down"),
            ("tab", "switch focus"),
            ("f4", "edit snippet"),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_case_and_ctrl_modifiers() {
        let lower_i = KeyCombo::parse("i").unwrap();
        let upper_i = KeyCombo::parse("I").unwrap();
        let ctrl_p = KeyCombo::parse("ctrl+p").unwrap();
        let lower_p = KeyCombo::parse("p").unwrap();

        assert_ne!(lower_i, upper_i);
        assert_ne!(ctrl_p, lower_p);
        assert_eq!(ctrl_p.display_label(), "Ctrl+P");
        assert_eq!(upper_i.display_label(), "I");
        assert_eq!(lower_i.display_label(), "i");

        // Crossterm often sets SHIFT on uppercase chars; normalization must match parsed "I".
        let evt = KeyEvent::new(KeyCode::Char('I'), KeyModifiers::SHIFT);
        assert_eq!(KeyCombo::from_key_event(evt), upper_i);

        // Under Kitty keyboard protocol without alternate key, Shift+i may arrive as ('i', SHIFT).
        let evt_lower = KeyEvent::new(KeyCode::Char('i'), KeyModifiers::SHIFT);
        assert_eq!(KeyCombo::from_key_event(evt_lower), upper_i);

        assert!(!lower_i.is_shift_layer());
        assert!(upper_i.is_shift_layer());
        assert!(!ctrl_p.is_shift_layer());
        assert!(KeyCombo::parse("shift+enter").unwrap().is_shift_layer());
        assert!(KeyCombo::parse("backtab").unwrap().is_shift_layer());
    }

    #[test]
    fn default_keybindings_have_zero_collisions() {
        let map = KeyBindingMap::default();
        assert_eq!(map.label_for(ActionId::CommandPalette), "Ctrl+P");
        assert_eq!(map.label_for(ActionId::History), "Ctrl+R");
        assert_eq!(map.label_for(ActionId::Refresh), "F5");
        assert_eq!(map.label_for(ActionId::ToggleInspector), "I");
        assert_eq!(map.label_for(ActionId::OpenBookmarks), "b");
        assert_eq!(map.label_for(ActionId::AddBookmark), "Ctrl+B");
    }

    #[test]
    fn parses_function_keys() {
        let f5 = KeyCombo::parse("f5").unwrap();
        assert_eq!(f5.code, KeyCode::F(5));
        assert_eq!(f5.modifiers, KeyModifiers::NONE);
        assert_eq!(f5.display_label(), "F5");

        let upper_f12 = KeyCombo::parse("F12").unwrap();
        assert_eq!(upper_f12.code, KeyCode::F(12));
        assert_eq!(upper_f12.display_label(), "F12");

        let shift_f5 = KeyCombo::parse("shift+f5").unwrap();
        assert_eq!(shift_f5.code, KeyCode::F(5));
        assert_eq!(shift_f5.modifiers, KeyModifiers::SHIFT);
        assert_eq!(shift_f5.display_label(), "Shift+F5");
        assert!(shift_f5.is_shift_layer());

        assert!(KeyCombo::parse("f0").is_err());
        assert!(KeyCombo::parse("f13").is_err());

        // Default map resolves F5 globally (Refresh), F8 globally (CycleTheme, freeing 'T'),
        // binds 'r' to FilesRename (never Refresh anywhere), and leaves 'r' unbound elsewhere.
        let map = KeyBindingMap::default();
        let f5_evt = KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE);
        assert_eq!(map.lookup_global(f5_evt), Some(ActionId::Refresh));
        let f8_evt = KeyEvent::new(KeyCode::F(8), KeyModifiers::NONE);
        assert_eq!(map.lookup_global(f8_evt), Some(ActionId::CycleTheme));
        assert_eq!(map.label_for(ActionId::CycleTheme), "F8");
        assert_eq!(map.label_for(ActionId::FilesRename), "r");

        let upper_t = KeyEvent::new(KeyCode::Char('T'), KeyModifiers::SHIFT);
        assert_eq!(map.lookup_global(upper_t), None);

        let r_evt = KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE);
        assert_eq!(map.lookup_global(r_evt), None);
        assert_eq!(map.lookup(ActionScope::Hosts, r_evt), None);
        assert_eq!(
            map.lookup(ActionScope::Files, r_evt),
            Some(ActionId::FilesRename)
        );
        assert_eq!(map.lookup(ActionScope::Tunnels, r_evt), None);
        assert_eq!(map.lookup(ActionScope::Snippets, r_evt), None);
    }

    #[test]
    fn a_configuration_written_before_a_key_moved_stays_valid() {
        let bind = |scope, action: &str, key: &str| ((scope, action.to_string()), key.to_string());
        let config = [
            bind(ActionScope::Hosts, "ping_all", "E"),
            bind(ActionScope::Files, "rename", "a"),
            // The key it had until v0.2.
            bind(ActionScope::Files, "new_file", "n"),
        ];
        let map = KeyBindingMap::with_overrides(&HashMap::from(config)).unwrap();
        assert_eq!(map.label_for(ActionId::HostPingAll), "E");
        assert_eq!(map.label_for(ActionId::HostEditRawConfig), "");
        assert_eq!(map.label_for(ActionId::FilesRename), "a");
        assert_eq!(map.label_for(ActionId::FilesNewFile), "n");
        assert_eq!(map.label_for(ActionId::HostGroupToggle), "O");

        // The keys of v0.2.0, and those that some actions have now.
        for (action, key) in [
            ("attach", "A"),
            ("add", "a"),
            ("delete", "d"),
            ("edit_ssh_config", "E"),
            ("ping", "h"),
        ] {
            let config = [bind(ActionScope::Hosts, action, key)];
            let map = KeyBindingMap::with_overrides(&HashMap::from(config)).unwrap();
            let pressed = KeyCombo::parse(key).unwrap();
            let pressed = KeyEvent::new(pressed.code, pressed.modifiers);
            let found = map.lookup(ActionScope::Hosts, pressed).unwrap();
            assert_eq!(found.config_key(), action);
        }

        // `n` can be given to something else.
        let config = [bind(ActionScope::Files, "rename", "n")];
        let map = KeyBindingMap::with_overrides(&HashMap::from(config)).unwrap();
        let n = KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE);
        assert_eq!(
            map.lookup(ActionScope::Files, n),
            Some(ActionId::FilesRename)
        );
    }

    /// The letters that people learn in one tab and try in another.
    #[test]
    fn letters_shared_by_tabs_mean_the_same_thing() {
        let map = KeyBindingMap::default();
        let key = |id| map.label_for(id);
        for (letter, actions) in [
            (
                "a",
                vec![
                    ActionId::FilesNewFile,
                    ActionId::TunnelNew,
                    ActionId::SnippetAdd,
                ],
            ),
            (
                "e",
                vec![
                    ActionId::HostEdit,
                    ActionId::FilesMiniEdit,
                    ActionId::SnippetEdit,
                ],
            ),
            (
                "d",
                vec![
                    ActionId::FilesDelete,
                    ActionId::TunnelDelete,
                    ActionId::SnippetDelete,
                ],
            ),
            ("o", vec![ActionId::HostSort, ActionId::FilesSort]),
            ("/", vec![ActionId::HostSearch, ActionId::FilesFilter]),
            ("|", vec![ActionId::HostTmuxSplit, ActionId::FilesSplit]),
        ] {
            for action in actions {
                assert_eq!(key(action), letter, "{action:?}");
            }
        }
        // These belong to one tab only.
        for (letter, owner) in [
            ("G", ActionId::FilesGitTower),
            ("C", ActionId::FilesTransferOptions),
            ("H", ActionId::FilesConnectPane),
            ("S", ActionId::HostSessions),
            ("E", ActionId::FilesExternalEdit),
            ("h", ActionId::HostManage),
        ] {
            let owners = all_actions().iter().filter(|spec| key(spec.id) == letter);
            assert_eq!(owners.map(|spec| spec.id).collect::<Vec<_>>(), [owner]);
        }
    }

    #[test]
    fn detects_collisions_in_same_or_global_scope_and_allows_disjoint_tabs() {
        // Same scope collision: Hosts connect & sftp both mapped to 'f'
        let mut same = HashMap::new();
        same.insert((ActionScope::Hosts, "connect".into()), "f".into());
        let err = KeyBindingMap::with_overrides(&same).unwrap_err();
        assert!(err.iter().any(|e| e.contains("collision")), "got: {err:?}");

        // Global vs Tab scope collision: Global help mapped to 'f' (used in Hosts)
        let mut global_hit = HashMap::new();
        global_hit.insert((ActionScope::Global, "help".into()), "f".into());
        let err2 = KeyBindingMap::with_overrides(&global_hit).unwrap_err();
        assert!(
            err2.iter().any(|e| e.contains("collision")),
            "got: {err2:?}"
        );

        // Disjoint tab scopes can share the same key (e.g. 'b' in Files & 'b' in Tunnels)
        let mut disjoint = HashMap::new();
        disjoint.insert((ActionScope::Tunnels, "new_tunnel".into()), "b".into());
        assert!(KeyBindingMap::with_overrides(&disjoint).is_ok());

        // Fixed navigation / reserved keys cannot be shadowed
        let mut fixed_hit = HashMap::new();
        fixed_hit.insert((ActionScope::Hosts, "add".into()), "j".into());
        let err3 = KeyBindingMap::with_overrides(&fixed_hit).unwrap_err();
        assert!(
            err3.iter()
                .any(|e| e.contains("collision") && e.contains("fixed key")),
            "got: {err3:?}"
        );

        let mut global_fixed = HashMap::new();
        global_fixed.insert((ActionScope::Global, "help".into()), "tab".into());
        let err4 = KeyBindingMap::with_overrides(&global_fixed).unwrap_err();
        assert!(
            err4.iter()
                .any(|e| e.contains("collision") && e.contains("fixed key")),
            "got: {err4:?}"
        );
    }
}
