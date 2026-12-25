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

        // Detect collisions across simultaneously active scopes
        let mut scope_key_to_action: HashMap<(ActionScope, KeyCombo), ActionId> = HashMap::new();
        let specs = all_actions();
        for (idx, a) in specs.iter().enumerate() {
            let Some(&key_a) = action_to_key.get(&a.id) else {
                continue;
            };
            scope_key_to_action.insert((a.scope, key_a), a.id);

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
        assert_eq!(map.label_for(ActionId::ToggleInspector), "I");
        assert_eq!(map.label_for(ActionId::OpenBookmarks), "b");
        assert_eq!(map.label_for(ActionId::AddBookmark), "Ctrl+B");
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
    }
}
