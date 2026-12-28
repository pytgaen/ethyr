use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use chrono::Utc;
use serde::{Deserialize, Serialize};

use super::store;
use crate::git::TrustedRepos;
use crate::ssh::options::HostKeyPolicy;
use crate::ssh::route::RoutePolicy;
use crate::ui::theme::ThemeName;

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct LocalState {
    pub pinned: HashSet<String>,
    /// Unix timestamp (seconds) of the last connection per host alias.
    pub last_connected: HashMap<String, i64>,
    /// Global default route policy for dual-route (config + Tailscale) hosts.
    pub route_policy: RoutePolicy,
    /// Per-host explicit route policy overrides (keyed by host alias).
    pub host_route_policies: HashMap<String, RoutePolicy>,
    /// Host key policy chosen in the TUI, absent until then.
    ///
    /// Earlier versions wrote their `accept-new` default as `host_key_checking` on the first
    /// connection, whether or not anyone had chosen it. That key is ignored on purpose: kept, it
    /// would go on overriding `~/.ssh/config`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_key_policy: Option<HostKeyPolicy>,
    /// Active TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`).
    pub theme: ThemeName,
    /// Hide Git forge hosts (`User git`, e.g. github.com/gitlab.com) in the Hosts table.
    pub hide_git_hosts: bool,
    /// Git repositories whose own filter commands the user accepted.
    #[serde(skip_serializing_if = "TrustedRepos::is_empty")]
    pub trusted_repos: TrustedRepos,
}

/// Tracks which preference keys were explicitly present in `state.json`
/// so settings resolution can distinguish `state.json` from built-in defaults.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct StatePresence {
    pub route_policy: bool,
    pub theme: bool,
    pub hide_git_hosts: bool,
}

impl LocalState {
    pub fn state_path() -> PathBuf {
        crate::fsutil::ethyr_config_dir().join("state.json")
    }

    pub fn load_with_presence() -> (Self, StatePresence) {
        let path = Self::state_path();
        let presence = store::load::<serde_json::Map<String, serde_json::Value>>(&path)
            .map(|obj| StatePresence {
                route_policy: obj.contains_key("route_policy"),
                theme: obj.contains_key("theme"),
                hide_git_hosts: obj.contains_key("hide_git_hosts"),
            })
            .unwrap_or_default();
        let state = store::load(&path).unwrap_or_default();
        (state, presence)
    }

    pub fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = store::save::<Self>(&Self::state_path(), &json);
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

    pub fn set_host_key_policy(&mut self, policy: HostKeyPolicy) {
        self.host_key_policy = Some(policy);
        self.save();
    }

    pub fn trust_repo(&mut self, key: String, commands: Vec<String>) {
        self.trusted_repos.trust(key, commands);
        self.save();
    }

    pub fn revoke_repo_trust(&mut self, key: &str) -> bool {
        let revoked = self.trusted_repos.revoke(key);
        if revoked {
            self.save();
        }
        revoked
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
            host_key_policy: Some(HostKeyPolicy::Ask),
            ..Default::default()
        };
        st.host_route_policies
            .insert("lab1-server01".into(), RoutePolicy::ForceConfig);

        let json = serde_json::to_string(&st).unwrap();
        let loaded: LocalState = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.route_policy, RoutePolicy::AutoTsFirst);
        assert_eq!(loaded.host_key_policy, Some(HostKeyPolicy::Ask));
        assert_eq!(
            loaded.effective_route_policy("lab1-server01"),
            RoutePolicy::ForceConfig
        );
        assert_eq!(
            loaded.effective_route_policy("other"),
            RoutePolicy::AutoTsFirst
        );
    }

    #[test]
    fn host_key_policy_is_only_stored_once_chosen() {
        let json = serde_json::to_string(&LocalState::default()).unwrap();
        assert!(!json.contains("host_key"), "{json}");

        // Written by an earlier version without anyone choosing it.
        let old: LocalState =
            serde_json::from_str(r#"{"host_key_checking":"accept-new","theme":"nord"}"#).unwrap();
        assert_eq!(old.host_key_policy, None);
        assert_eq!(old.theme, ThemeName::Nord);
    }
}
