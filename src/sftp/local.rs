use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use chrono::DateTime;

use crate::config::expand_tilde;

use super::{FileEntry, SftpSort, format_unix_mode, sort_entries};

pub fn list_dir(dir: &Path, show_hidden: bool, sort: SftpSort) -> anyhow::Result<Vec<FileEntry>> {
    let read_dir = fs::read_dir(dir)
        .with_context(|| format!("Failed to read local directory {}", dir.display()))?;

    let mut entries = Vec::new();
    for item in read_dir.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = item.path();
        let sym_meta = fs::symlink_metadata(&path).ok();
        let meta = fs::metadata(&path).ok();
        let is_symlink = sym_meta
            .as_ref()
            .is_some_and(|m| m.file_type().is_symlink());
        let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());
        let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let modified = meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .map(DateTime::from);

        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            meta.as_ref().map(|m| m.permissions().mode()).unwrap_or(0)
        };
        #[cfg(not(unix))]
        let mode = if is_dir { 0o755 } else { 0o644 };

        entries.push(FileEntry {
            name,
            path: path.to_string_lossy().to_string(),
            is_dir,
            is_symlink,
            is_parent: false,
            size,
            modified,
            mode,
            permissions: format_unix_mode(mode, is_dir, is_symlink),
        });
    }

    if let Some(parent) = dir.parent() {
        entries.push(FileEntry {
            name: "..".to_string(),
            path: parent.to_string_lossy().to_string(),
            is_dir: true,
            is_symlink: false,
            is_parent: true,
            size: 0,
            modified: None,
            mode: 0o755,
            permissions: "drwxr-xr-x".to_string(),
        });
    }

    sort_entries(&mut entries, sort);
    Ok(entries)
}

pub fn resolve_dir(current_dir: &Path, input: &str) -> anyhow::Result<PathBuf> {
    let trimmed = input.trim();
    let candidate = if trimmed.starts_with('~') {
        expand_tilde(trimmed)
    } else {
        let p = PathBuf::from(trimmed);
        if p.is_absolute() {
            p
        } else {
            current_dir.join(p)
        }
    };
    let canonical = fs::canonicalize(&candidate)
        .with_context(|| format!("Local path not found: {}", candidate.display()))?;
    if !canonical.is_dir() {
        bail!("{} is not a directory", canonical.display());
    }
    Ok(canonical)
}

pub fn read_preview(path: &Path, max_bytes: usize) -> anyhow::Result<(Vec<u8>, bool)> {
    let mut file = File::open(path)
        .with_context(|| format!("Failed to open local file {}", path.display()))?;
    let mut buf = vec![0u8; max_bytes + 1];
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    let truncated = total > max_bytes;
    buf.truncate(total.min(max_bytes));
    Ok((buf, truncated))
}

pub fn chmod(path: &Path, mode: u32) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777))
            .with_context(|| format!("Failed to chmod {}", path.display()))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
        bail!("chmod is only supported on Unix systems")
    }
}

pub fn mkdir(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let target = dir.join(name);
    fs::create_dir(&target)
        .with_context(|| format!("Failed to create directory {}", target.display()))?;
    Ok(target)
}

pub fn create_file(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        bail!("Invalid file name '{name}'");
    }
    let target = dir.join(trimmed);
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
        .map_err(|err| {
            if err.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow::anyhow!("'{trimmed}' already exists — press 'e' to edit it")
            } else {
                anyhow::Error::new(err)
                    .context(format!("Failed to create file {}", target.display()))
            }
        })?;
    Ok(target)
}

pub fn rename(old_path: &Path, new_name: &str) -> anyhow::Result<PathBuf> {
    let parent = old_path.parent().unwrap_or_else(|| Path::new("."));
    let new_path = parent.join(new_name);
    fs::rename(old_path, &new_path).with_context(|| {
        format!(
            "Failed to rename {} to {}",
            old_path.display(),
            new_path.display()
        )
    })?;
    Ok(new_path)
}

pub fn remove(path: &Path, is_dir: bool) -> anyhow::Result<()> {
    if is_dir {
        fs::remove_dir_all(path)
            .with_context(|| format!("Failed to remove directory {}", path.display()))?;
    } else {
        fs::remove_file(path)
            .with_context(|| format!("Failed to remove file {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_reads_capped_and_detects_truncation() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.log");
        fs::write(&file, "abcdefghij").unwrap();

        let (bytes, trunc) = read_preview(&file, 6).unwrap();
        assert_eq!(bytes, b"abcdef");
        assert!(trunc);

        let (bytes2, trunc2) = read_preview(&file, 64).unwrap();
        assert_eq!(bytes2, b"abcdefghij");
        assert!(!trunc2);
    }

    #[test]
    fn resolves_relative_and_parent_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("nested");
        fs::create_dir(&sub).unwrap();

        let created = create_file(dir.path(), "compose.yml").unwrap();
        assert!(created.is_file());
        // Must never overwrite an existing file
        assert!(create_file(dir.path(), "compose.yml").is_err());
        assert!(create_file(dir.path(), "../escape").is_err());
        assert!(create_file(dir.path(), "sub/file.txt").is_err());

        let resolved = resolve_dir(dir.path(), "nested").unwrap();
        assert_eq!(resolved, fs::canonicalize(&sub).unwrap());

        let parent = resolve_dir(&sub, "..").unwrap();
        assert_eq!(parent, fs::canonicalize(dir.path()).unwrap());
    }
}
