use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BookmarkScope {
    Local,
    RemoteHost { alias: String },
    RemoteGlobal,
}

impl BookmarkScope {
    pub fn label(&self) -> String {
        match self {
            Self::Local => "Local".to_string(),
            Self::RemoteHost { alias } => format!("Host:{alias}"),
            Self::RemoteGlobal => "Remote (all hosts)".to_string(),
        }
    }

    pub fn is_remote(&self) -> bool {
        !matches!(self, Self::Local)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    pub name: String,
    pub path: String,
    pub scope: BookmarkScope,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct BookmarkStore {
    #[serde(default)]
    pub bookmarks: Vec<Bookmark>,
    #[serde(skip)]
    path_override: Option<PathBuf>,
}

impl BookmarkStore {
    pub fn default_path() -> PathBuf {
        crate::fsutil::ethyr_config_dir().join("bookmarks.json")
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
        let json = serde_json::to_string_pretty(&self.bookmarks)?;
        // Store wrapped format matching `BookmarkStore`
        let wrapper = format!("{{\n  \"bookmarks\": {json}\n}}\n");
        write_atomic(&path, &wrapper)?;
        Ok(())
    }

    /// Return indices into `self.bookmarks` visible for the local pane.
    pub fn indices_for_local(&self) -> Vec<usize> {
        self.bookmarks
            .iter()
            .enumerate()
            .filter(|(_, b)| matches!(b.scope, BookmarkScope::Local))
            .map(|(i, _)| i)
            .collect()
    }

    /// Return indices into `self.bookmarks` visible for a remote host (host-specific first, then global).
    pub fn indices_for_remote(&self, host_alias: &str) -> Vec<usize> {
        let mut host_specific = Vec::new();
        let mut global = Vec::new();
        for (i, b) in self.bookmarks.iter().enumerate() {
            match &b.scope {
                BookmarkScope::RemoteHost { alias } if alias.eq_ignore_ascii_case(host_alias) => {
                    host_specific.push(i);
                }
                BookmarkScope::RemoteGlobal => global.push(i),
                _ => {}
            }
        }
        host_specific.extend(global);
        host_specific
    }

    pub fn add(&mut self, bookmark: Bookmark) -> Result<usize, String> {
        let name = bookmark.name.trim();
        let path = bookmark.path.trim();
        if name.is_empty() {
            return Err("Bookmark name cannot be empty".to_string());
        }
        if path.is_empty() {
            return Err("Bookmark path cannot be empty".to_string());
        }
        if self.has_duplicate(name, &bookmark.scope, None) {
            return Err(format!(
                "Bookmark '{name}' already exists in scope {}",
                bookmark.scope.label()
            ));
        }
        self.bookmarks.push(Bookmark {
            name: name.to_string(),
            path: path.to_string(),
            scope: bookmark.scope,
        });
        let idx = self.bookmarks.len() - 1;
        let _ = self.save();
        Ok(idx)
    }

    pub fn update(&mut self, index: usize, updated: Bookmark) -> Result<(), String> {
        if index >= self.bookmarks.len() {
            return Err("Bookmark index out of bounds".to_string());
        }
        let name = updated.name.trim();
        let path = updated.path.trim();
        if name.is_empty() {
            return Err("Bookmark name cannot be empty".to_string());
        }
        if path.is_empty() {
            return Err("Bookmark path cannot be empty".to_string());
        }
        if self.has_duplicate(name, &updated.scope, Some(index)) {
            return Err(format!(
                "Bookmark '{name}' already exists in scope {}",
                updated.scope.label()
            ));
        }
        self.bookmarks[index] = Bookmark {
            name: name.to_string(),
            path: path.to_string(),
            scope: updated.scope,
        };
        let _ = self.save();
        Ok(())
    }

    pub fn remove(&mut self, index: usize) -> Option<Bookmark> {
        if index < self.bookmarks.len() {
            let removed = self.bookmarks.remove(index);
            let _ = self.save();
            Some(removed)
        } else {
            None
        }
    }

    fn has_duplicate(&self, name: &str, scope: &BookmarkScope, skip_index: Option<usize>) -> bool {
        self.bookmarks.iter().enumerate().any(|(i, b)| {
            Some(i) != skip_index && b.scope == *scope && b.name.eq_ignore_ascii_case(name)
        })
    }
}

fn write_atomic(path: &Path, content: &str) -> anyhow::Result<()> {
    use std::io::Write;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".ethyr-bm-")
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
    fn bookmarks_persist_enforce_scoped_uniqueness_and_filter_by_host() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("bookmarks.json");

        let mut store = BookmarkStore::load_from(path.clone());
        store
            .add(Bookmark {
                name: "Logs".into(),
                path: "/var/log".into(),
                scope: BookmarkScope::RemoteGlobal,
            })
            .unwrap();
        // Duplicate in same scope fails
        assert!(
            store
                .add(Bookmark {
                    name: "logs".into(),
                    path: "/var/log/nginx".into(),
                    scope: BookmarkScope::RemoteGlobal,
                })
                .is_err()
        );
        // Same name in different scope succeeds
        store
            .add(Bookmark {
                name: "Logs".into(),
                path: "/srv/api/logs".into(),
                scope: BookmarkScope::RemoteHost {
                    alias: "api-prod".into(),
                },
            })
            .unwrap();
        store
            .add(Bookmark {
                name: "Downloads".into(),
                path: "/home/dev/Downloads".into(),
                scope: BookmarkScope::Local,
            })
            .unwrap();

        // Reload from disk
        let reloaded = BookmarkStore::load_from(path);
        assert_eq!(reloaded.bookmarks.len(), 3);
        assert_eq!(reloaded.indices_for_local().len(), 1);
        let prod_indices = reloaded.indices_for_remote("api-prod");
        assert_eq!(prod_indices.len(), 2);
        // Host-specific bookmark appears first
        assert_eq!(reloaded.bookmarks[prod_indices[0]].path, "/srv/api/logs");
        assert_eq!(reloaded.bookmarks[prod_indices[1]].path, "/var/log");

        // Other host only sees global remote bookmark
        let other_indices = reloaded.indices_for_remote("db-staging");
        assert_eq!(other_indices.len(), 1);
        assert_eq!(reloaded.bookmarks[other_indices[0]].path, "/var/log");
    }
}
