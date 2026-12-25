//! JSON files in which ethyr keeps its own data: state, snippets, bookmarks and history.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::Context;
use chrono::Local;
use serde::de::DeserializeOwned;

use crate::fsutil::{WriteMode, atomic_write, parent_dir};

/// Files that could not be loaded, with the reason. What they hold must survive the next save,
/// even once the user has repaired them: this process still does not know their content.
static IGNORED: Mutex<BTreeMap<PathBuf, String>> = Mutex::new(BTreeMap::new());

/// Content of `path`, `None` when there is nothing in it yet.
fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err.to_string()),
    };
    if bytes.trim_ascii().is_empty() {
        return Ok(None);
    }
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|err| err.to_string())
}

/// Load `path`. An unusable file counts as absent and is reported by [`warnings`].
pub fn load<T: DeserializeOwned>(path: &Path) -> Option<T> {
    read(path).unwrap_or_else(|reason| {
        if let Ok(mut ignored) = IGNORED.lock() {
            ignored.insert(path.to_path_buf(), reason);
        }
        None
    })
}

/// Replace `path` with `json`, which must load as `T`. A file ethyr could not load is copied next
/// to it first; if that fails nothing is written.
pub fn save<T: DeserializeOwned>(path: &Path, json: &str) -> anyhow::Result<()> {
    fs::create_dir_all(parent_dir(path))?;
    let ignored = IGNORED.lock().is_ok_and(|i| i.contains_key(path));
    if (ignored && path.exists()) || read::<T>(path).is_err() {
        let mut copy = path.as_os_str().to_owned();
        copy.push(Local::now().format(".invalid-%Y%m%d-%H%M%S").to_string());
        fs::copy(path, &copy).with_context(|| {
            format!(
                "{} could not be loaded nor set aside: not overwritten",
                path.display()
            )
        })?;
    }
    atomic_write(path, json.as_bytes(), WriteMode::Keep { new: 0o600 })?;
    if let Ok(mut ignored) = IGNORED.lock() {
        ignored.remove(path);
    }
    Ok(())
}

/// One message for each file that was ignored.
pub fn warnings() -> Vec<String> {
    let Ok(ignored) = IGNORED.lock() else {
        return Vec::new();
    };
    ignored
        .iter()
        .map(|(path, reason)| {
            // The path comes last: it is what a narrow status bar may cut.
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            format!(
                "{name} ignored ({reason}): repair it and restart, or ethyr will set it aside as {name}.invalid-<date> — {}",
                path.display()
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    type Data = BTreeMap<String, u32>;

    fn copies(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap())
            .filter(|e| e.file_name().to_string_lossy().contains(".invalid-"))
            .map(|e| fs::read_to_string(e.path()).unwrap())
            .collect()
    }

    #[test]
    fn a_file_that_does_not_load_is_kept_before_being_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.json");
        let reported = || {
            let path = path.display().to_string();
            warnings().iter().any(|w| w.ends_with(&path))
        };

        // Nothing to keep: no file yet, an empty one, a valid one.
        assert_eq!(load::<Data>(&path), None);
        save::<Data>(&path, r#"{"a": 1}"#).unwrap();
        assert_eq!(load::<Data>(&path).unwrap()["a"], 1);
        save::<Data>(&path, r#"{"a": 2}"#).unwrap();
        fs::write(&path, "").unwrap();
        assert_eq!(load::<Data>(&path), None);
        save::<Data>(&path, r#"{"a": 3}"#).unwrap();
        assert!(copies(dir.path()).is_empty() && !reported());

        // Broken by hand, then repaired while ethyr runs on defaults: the repair is kept.
        fs::write(&path, r#"{"mine": 1,"#).unwrap();
        assert_eq!(load::<Data>(&path), None);
        assert!(reported());
        fs::write(&path, r#"{"mine": 1}"#).unwrap();
        save::<Data>(&path, r#"{"a": 4}"#).unwrap();
        assert_eq!(copies(dir.path()), [r#"{"mine": 1}"#]);
        assert_eq!(load::<Data>(&path).unwrap()["a"], 4);
        assert!(!reported());
    }

    #[test]
    fn a_file_broken_since_it_was_loaded_is_kept_too() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.json");
        save::<Data>(&path, r#"{"a": 1}"#).unwrap();
        fs::write(&path, r#"{"a": "text"}"#).unwrap();
        save::<Data>(&path, r#"{"a": 2}"#).unwrap();
        assert_eq!(copies(dir.path()), [r#"{"a": "text"}"#]);
    }
}
