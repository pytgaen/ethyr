use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use crate::ssh::options::HostKeyPolicy;
use crate::ssh::route::RoutePolicy;
use crate::ui::theme::ThemeName;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct LocalState {
    pub pinned: HashSet<String>,
    /// Unix timestamp (seconds) of the last connection per host alias.
    pub last_connected: HashMap<String, i64>,
    /// Global default route policy for dual-route (config + Tailscale) hosts.
    #[serde(default)]
    pub route_policy: RoutePolicy,
    /// Per-host explicit route policy overrides (keyed by host alias).
    #[serde(default)]
    pub host_route_policies: HashMap<String, RoutePolicy>,
    /// OpenSSH StrictHostKeyChecking policy (`accept-new` by default, or `ask`).
    #[serde(default)]
    pub host_key_checking: HostKeyPolicy,
    /// Active TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`).
    #[serde(default)]
    pub theme: ThemeName,
    /// Hide Git forge hosts (`User git`, e.g. github.com/gitlab.com) in the Hosts table.
    #[serde(default)]
    pub hide_git_hosts: bool,
}

/// Tracks which preference keys were explicitly present in `state.json`
/// so settings resolution can distinguish `state.json` from built-in defaults.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StatePresence {
    pub route_policy: bool,
    pub host_key_checking: bool,
    pub theme: bool,
    pub hide_git_hosts: bool,
}

impl LocalState {
    pub fn state_path() -> PathBuf {
        crate::fsutil::ethyr_config_dir().join("state.json")
    }

    pub fn load_with_presence() -> (Self, StatePresence) {
        let path = Self::state_path();
        let Ok(raw) = fs::read_to_string(path) else {
            return (Self::default(), StatePresence::default());
        };
        let presence = serde_json::from_str::<serde_json::Value>(&raw)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .map(|obj| StatePresence {
                route_policy: obj.contains_key("route_policy"),
                host_key_checking: obj.contains_key("host_key_checking"),
                theme: obj.contains_key("theme"),
                hide_git_hosts: obj.contains_key("hide_git_hosts"),
            })
            .unwrap_or_default();
        let state = serde_json::from_str(&raw).unwrap_or_default();
        (state, presence)
    }

    pub fn save(&self) {
        let path = Self::state_path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = fs::write(path, json);
        }
    }

    pub fn toggle_pin(&mut self, alias: &str) -> bool {
        let pinned = if self.pinned.contains(alias) {
            self.pinned.remove(alias);
            false
        } else {
            self.pinned.insert(alias.to_string());
            true
        };
        self.save();
        pinned
    }

    pub fn record_connection(&mut self, alias: &str) {
        self.last_connected
            .insert(alias.to_string(), Utc::now().timestamp());
        self.save();
    }

    pub fn last_connected_ts(&self, alias: &str) -> i64 {
        self.last_connected.get(alias).copied().unwrap_or(0)
    }

    pub fn set_global_route_policy(&mut self, policy: RoutePolicy) {
        self.route_policy = policy;
        self.save();
    }

    pub fn set_host_key_checking(&mut self, policy: HostKeyPolicy) {
        self.host_key_checking = policy;
        self.save();
    }

    pub fn set_theme(&mut self, theme: ThemeName) {
        self.theme = theme;
        self.save();
    }

    pub fn toggle_hide_git_hosts(&mut self) -> bool {
        self.hide_git_hosts = !self.hide_git_hosts;
        self.save();
        self.hide_git_hosts
    }

    pub fn set_host_route_policy(&mut self, alias: &str, policy: Option<RoutePolicy>) {
        match policy {
            Some(p) => {
                self.host_route_policies.insert(alias.to_string(), p);
            }
            None => {
                self.host_route_policies.remove(alias);
            }
        }
        self.save();
    }

    #[cfg(test)]
    pub fn effective_route_policy(&self, alias: &str) -> RoutePolicy {
        self.host_route_policies
            .get(alias)
            .copied()
            .unwrap_or(self.route_policy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_and_restores_route_policies() {
        let mut st = LocalState {
            route_policy: RoutePolicy::AutoTsFirst,
            host_key_checking: HostKeyPolicy::Ask,
            ..Default::default()
        };
        st.host_route_policies
            .insert("lab1-server01".into(), RoutePolicy::ForceConfig);

        let json = serde_json::to_string(&st).unwrap();
        let loaded: LocalState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.route_policy, RoutePolicy::AutoTsFirst);
        assert_eq!(loaded.host_key_checking, HostKeyPolicy::Ask);
        assert_eq!(
            loaded.effective_route_policy("lab1-server01"),
            RoutePolicy::ForceConfig
        );
        assert_eq!(
            loaded.effective_route_policy("other"),
            RoutePolicy::AutoTsFirst
        );
    }
}
