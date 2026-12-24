use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionKind {
    Ssh,
    Sftp,
    Tmux,
}

impl ConnectionKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ssh => "SSH",
            Self::Sftp => "SFTP",
            Self::Tmux => "tmux",
        }
    }
}

/// A single recorded connection event.
/// Strictly excludes executed commands, outputs, and secrets (Spec §7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub timestamp: i64,
    pub alias: String,
    #[serde(default)]
    pub user: Option<String>,
    pub kind: ConnectionKind,
    #[serde(default)]
    pub tmux_session: Option<String>,
}

impl HistoryEntry {
    pub fn elapsed_label(&self, now_ts: i64) -> String {
        let diff = (now_ts - self.timestamp).max(0);
        if diff < 60 {
            format!("{diff}s ago")
        } else if diff < 3600 {
            format!("{}m ago", diff / 60)
        } else if diff < 86_400 {
            format!("{}h ago", diff / 3600)
        } else {
            format!("{}d ago", diff / 86_400)
        }
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct HistoryStore {
    /// Stored newest-first.
    #[serde(default)]
    pub entries: Vec<HistoryEntry>,
    #[serde(skip)]
    path_override: Option<PathBuf>,
}

impl HistoryStore {
    pub fn default_path() -> PathBuf {
        crate::fsutil::ethyr_config_dir().join("history.json")
    }

    pub fn load() -> Self {
        Self::load_from(Self::default_path())
    }

    pub fn load_from(path: PathBuf) -> Self {
        let mut store: Self = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).ok())
            .unwrap_or_default();
        store.path_override = Some(path);
        store
    }

    fn path(&self) -> PathBuf {
        self.path_override
            .clone()
            .unwrap_or_else(Self::default_path)
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = self.path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(&self.entries)?;
        let wrapper = format!("{{\n  \"entries\": {json}\n}}\n");
        write_atomic(&path, &wrapper)?;
        Ok(())
    }

    /// Record a new connection event if `enabled` is true, pruning oldest entries beyond `max_entries`.
    pub fn record(
        &mut self,
        enabled: bool,
        max_entries: usize,
        alias: &str,
        user: Option<&str>,
        kind: ConnectionKind,
        tmux_session: Option<&str>,
    ) {
        if !enabled {
            return;
        }
        self.entries.insert(
            0,
            HistoryEntry {
                timestamp: Utc::now().timestamp(),
                alias: alias.to_string(),
                user: user.filter(|u| !u.is_empty()).map(ToString::to_string),
                kind,
                tmux_session: tmux_session
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
            },
        );
        let cap = max_entries.max(1);
        if self.entries.len() > cap {
            self.entries.truncate(cap);
        }
        let _ = self.save();
    }

    pub fn remove(&mut self, index: usize) -> Option<HistoryEntry> {
        if index < self.entries.len() {
            let removed = self.entries.remove(index);
            let _ = self.save();
            Some(removed)
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        let _ = self.save();
    }
}

fn write_atomic(path: &Path, content: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".ethyr-hist-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    tmp.write_all(content.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_persists_prunes_oldest_and_respects_disabled_flag() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.json");

        let mut store = HistoryStore::load_from(path.clone());
        store.record(true, 3, "h1", Some("root"), ConnectionKind::Ssh, None);
        store.record(true, 3, "h2", Some("deploy"), ConnectionKind::Sftp, None);
        store.record(
            true,
            3,
            "h3",
            Some("dev"),
            ConnectionKind::Tmux,
            Some("main"),
        );
        store.record(true, 3, "h4", None, ConnectionKind::Ssh, None);

        // Oldest ("h1") pruned; newest ("h4") first
        assert_eq!(store.entries.len(), 3);
        assert_eq!(store.entries[0].alias, "h4");
        assert_eq!(store.entries[1].alias, "h3");
        assert_eq!(store.entries[2].alias, "h2");

        // Disabled history records nothing
        store.record(false, 3, "h5", None, ConnectionKind::Ssh, None);
        assert_eq!(store.entries.len(), 3);
        assert_eq!(store.entries[0].alias, "h4");

        // Reload from disk & delete/clear
        let mut reloaded = HistoryStore::load_from(path.clone());
        assert_eq!(reloaded.entries.len(), 3);
        assert_eq!(reloaded.entries[1].tmux_session.as_deref(), Some("main"));
        reloaded.remove(0);
        assert_eq!(reloaded.entries.len(), 2);

        // Clear still works even when history is disabled
        reloaded.clear();
        let after_clear = HistoryStore::load_from(path);
        assert!(after_clear.entries.is_empty());
    }
}
