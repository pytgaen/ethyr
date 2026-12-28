use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use chrono::DateTime;

use crate::config::expand_tilde;

use super::client::compute_speed_eta;
use super::{
    FileEntry, FileTotal, FollowDelta, PreserveAttrs, SftpSort, TransferDirection,
    TransferProgress, TransferSize, format_unix_mode, sort_entries,
};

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

/// Read up to the last `max_bytes` of a local file (used when enabling Follow / `tail -f`).
/// Returns `(bytes, current_offset, from_tail)`.
pub fn read_tail_preview(path: &Path, max_bytes: usize) -> anyhow::Result<(Vec<u8>, u64, bool)> {
    let mut file = File::open(path)
        .with_context(|| format!("Failed to open local file {}", path.display()))?;
    let len = file.metadata()?.len();
    let max_u64 = max_bytes as u64;
    let (start, from_tail) = if len > max_u64 {
        (len - max_u64, true)
    } else {
        (0, false)
    };
    if start > 0 {
        file.seek(SeekFrom::Start(start))?;
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.read_to_end(&mut buf)?;
    // If we jumped into the middle of a line, drop the partial leading fragment.
    if from_tail && let Some(nl) = buf.iter().position(|&b| b == b'\n') {
        buf.drain(..=nl);
    }
    let new_offset = start + (len - start);
    Ok((buf, new_offset, from_tail))
}

/// Poll a local file for appended bytes or truncation/rotation since `offset`.
pub fn read_follow_delta(
    path: &Path,
    offset: u64,
    max_bytes: usize,
) -> anyhow::Result<FollowDelta> {
    let mut file = File::open(path)
        .with_context(|| format!("Failed to open local file {}", path.display()))?;
    let len = file.metadata()?.len();
    if len == offset {
        return Ok(FollowDelta::Unchanged);
    }
    if len < offset {
        let (bytes, new_offset, _) = read_tail_preview(path, max_bytes)?;
        return Ok(FollowDelta::Truncated { bytes, new_offset });
    }
    let to_read = (len - offset).min(max_bytes as u64) as usize;
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = vec![0u8; to_read];
    let mut read_total = 0;
    while read_total < to_read {
        let n = file.read(&mut bytes[read_total..])?;
        if n == 0 {
            break;
        }
        read_total += n;
    }
    bytes.truncate(read_total);
    Ok(FollowDelta::Appended {
        bytes,
        new_offset: offset + read_total as u64,
    })
}

/// Read an entire local file up to `max_bytes` (bails cleanly if larger).
pub fn read_file_limited(path: &Path, max_bytes: usize) -> anyhow::Result<Vec<u8>> {
    let meta = fs::metadata(path)
        .with_context(|| format!("Failed to inspect local file {}", path.display()))?;
    if meta.len() > max_bytes as u64 {
        bail!(
            "'{}' is too large ({} > {} limit)",
            path.display(),
            super::format_size(meta.len()),
            super::format_size(max_bytes as u64)
        );
    }
    fs::read(path).with_context(|| format!("Failed to read local file {}", path.display()))
}

/// Compute recursive apparent byte size of a local directory without following symlinks.
pub fn dir_size(path: &Path, cancel: &AtomicBool) -> anyhow::Result<u64> {
    let mut total: u64 = 0;
    let mut stack = vec![path.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            bail!("Directory size calculation cancelled");
        }
        let Ok(rd) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in rd.flatten() {
            if cancel.load(Ordering::Relaxed) {
                bail!("Directory size calculation cancelled");
            }
            let p = entry.path();
            let Ok(meta) = fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                stack.push(p);
            } else {
                total = total.saturating_add(meta.len());
            }
        }
    }
    Ok(total)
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

/// Validate that a user-provided single filename/directory name cannot traverse directories.
fn validate_single_name(name: &str) -> anyhow::Result<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed == "."
        || trimmed == ".."
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('\0')
    {
        bail!("Invalid entry name '{name}'");
    }
    let mut comps = Path::new(trimmed).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(trimmed),
        _ => bail!("Invalid entry name '{name}'"),
    }
}

pub fn mkdir(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let trimmed = validate_single_name(name)?;
    let target = dir.join(trimmed);
    fs::create_dir(&target)
        .with_context(|| format!("Failed to create directory {}", target.display()))?;
    Ok(target)
}

pub fn create_file(dir: &Path, name: &str) -> anyhow::Result<PathBuf> {
    let trimmed = validate_single_name(name)?;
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
    let trimmed = validate_single_name(new_name)?;
    let parent = old_path.parent().unwrap_or_else(|| Path::new("."));
    let new_path = parent.join(trimmed);
    if new_path == old_path {
        return Ok(new_path);
    }
    if fs::symlink_metadata(&new_path).is_ok() {
        bail!("'{trimmed}' already exists");
    }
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
    // Check symlink_metadata so a symlink pointing to a directory is unlinked rather than
    // recursively traversed or failing `remove_dir_all`.
    let is_symlink = fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if is_dir && !is_symlink {
        fs::remove_dir_all(path)
            .with_context(|| format!("Failed to remove directory {}", path.display()))?;
    } else {
        fs::remove_file(path)
            .with_context(|| format!("Failed to remove file {}", path.display()))?;
    }
    Ok(())
}

static COPY_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Copy local files and/or directories into `dest_dir`, optionally preserving permissions and timestamps.
/// Uses atomic temporary-file writes for regular files and supports cancellation & live progress.
pub fn copy_items(
    items: &[FileEntry],
    dest_dir: &Path,
    direction: TransferDirection,
    preserve: PreserveAttrs,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(TransferProgress),
) -> anyhow::Result<Vec<String>> {
    let dest_canon = fs::canonicalize(dest_dir)
        .with_context(|| format!("Destination directory not found: {}", dest_dir.display()))?;
    if !dest_canon.is_dir() {
        bail!("{} is not a directory", dest_dir.display());
    }

    // Validate before touching disk so we never partially copy a directory onto itself.
    for item in items {
        let src = PathBuf::from(&item.path);
        if let Some(parent) = src.parent()
            && fs::canonicalize(parent).ok().as_ref() == Some(&dest_canon)
        {
            bail!("Source and destination are the same directory");
        }
        if item.is_dir
            && let Ok(src_canon) = fs::canonicalize(&src)
            && dest_canon.starts_with(&src_canon)
        {
            bail!("Cannot copy directory '{}' into itself", item.name);
        }
    }

    let mut total = FileTotal::default();
    for item in items {
        if cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
        count_tree(&PathBuf::from(&item.path), &mut total, cancel)?;
    }

    let started = Instant::now();
    let mut copied = FileTotal::default();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    for item in items {
        if cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
        let safe_name = validate_single_name(&item.name)?;
        let src = PathBuf::from(&item.path);
        let dst = dest_dir.join(safe_name);
        copy_node(
            &src,
            &dst,
            &item.name,
            direction,
            preserve,
            total,
            started,
            &mut copied,
            &mut last_emit,
            cancel,
            &mut on_progress,
        )?;
    }

    Ok(Vec::new())
}

fn count_tree(path: &Path, total: &mut FileTotal, cancel: &AtomicBool) -> anyhow::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("Transfer cancelled");
    }
    let meta = fs::symlink_metadata(path)
        .with_context(|| format!("Failed to read metadata for {}", path.display()))?;
    if meta.file_type().is_symlink() {
        total.add(0);
    } else if meta.is_dir() {
        for entry in fs::read_dir(path)
            .with_context(|| format!("Failed to read directory {}", path.display()))?
        {
            let entry = entry?;
            count_tree(&entry.path(), total, cancel)?;
        }
    } else {
        total.add(meta.len());
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn copy_node(
    src: &Path,
    dst: &Path,
    display_name: &str,
    direction: TransferDirection,
    preserve: PreserveAttrs,
    total: FileTotal,
    started: Instant,
    copied: &mut FileTotal,
    last_emit: &mut Instant,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(TransferProgress),
) -> anyhow::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("Transfer cancelled");
    }
    let sym_meta = fs::symlink_metadata(src)
        .with_context(|| format!("Failed to read metadata for {}", src.display()))?;

    if sym_meta.file_type().is_symlink() {
        let target = fs::read_link(src)
            .with_context(|| format!("Failed to read symlink {}", src.display()))?;
        if fs::symlink_metadata(dst).is_ok() {
            if dst.is_dir()
                && !fs::symlink_metadata(dst)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
            {
                fs::remove_dir_all(dst)?;
            } else {
                fs::remove_file(dst)?;
            }
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, dst)
            .with_context(|| format!("Failed to create symlink {}", dst.display()))?;
        #[cfg(not(unix))]
        bail!("Copying symlinks is not supported on this platform");
        copied.add(0);
        return Ok(());
    }

    if sym_meta.is_dir() {
        fs::create_dir_all(dst)
            .with_context(|| format!("Failed to create directory {}", dst.display()))?;
        let mut children: Vec<PathBuf> = fs::read_dir(src)
            .with_context(|| format!("Failed to read directory {}", src.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        children.sort();
        for child in children {
            let child_name = child
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let rel_name = format!("{display_name}/{child_name}");
            copy_node(
                &child,
                &dst.join(&child_name),
                &rel_name,
                direction,
                preserve,
                total,
                started,
                copied,
                last_emit,
                cancel,
                on_progress,
            )?;
        }
        if preserve.permissions {
            let _ = fs::set_permissions(dst, sym_meta.permissions());
        }
        if preserve.timestamps
            && let Ok(mtime) = sym_meta.modified()
            && let Ok(dir_handle) = File::open(dst)
        {
            let _ = dir_handle.set_modified(mtime);
        }
        return Ok(());
    }

    // Regular file: stream into a sibling temporary file, then rename atomically.
    let file_size = sym_meta.len();
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let seq = COPY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".ethyr-copy-{}-{seq}.tmp", std::process::id()));

    let result = (|| -> anyhow::Result<()> {
        let mut reader =
            File::open(src).with_context(|| format!("Failed to open {}", src.display()))?;
        let mut writer = File::create(&tmp_path)
            .with_context(|| format!("Failed to create temp file {}", tmp_path.display()))?;
        let mut buf = [0u8; 64 * 1024];
        let mut file_done = 0u64;

        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("Transfer cancelled");
            }
            let n = reader
                .read(&mut buf)
                .with_context(|| format!("Failed to read {}", src.display()))?;
            if n == 0 {
                break;
            }
            writer
                .write_all(&buf[..n])
                .with_context(|| format!("Failed to write {}", dst.display()))?;
            file_done += n as u64;
            copied.bytes += n as u64;

            if last_emit.elapsed() >= Duration::from_millis(60) {
                *last_emit = Instant::now();
                let (bytes_per_sec, eta_secs) =
                    compute_speed_eta(started, copied.bytes, Some(total.bytes));
                on_progress(TransferProgress {
                    direction,
                    file_name: display_name.to_string(),
                    transferred: file_done,
                    total: file_size,
                    copied: *copied,
                    size: TransferSize::Known(total),
                    bytes_per_sec,
                    eta_secs,
                });
            }
        }
        writer.flush()?;
        if preserve.timestamps
            && let Ok(mtime) = sym_meta.modified()
        {
            let _ = writer.set_modified(mtime);
        }
        drop(writer);
        if preserve.permissions {
            let _ = fs::set_permissions(&tmp_path, sym_meta.permissions());
        }
        fs::rename(&tmp_path, dst)
            .with_context(|| format!("Failed to finalize copy to {}", dst.display()))?;
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
        return result;
    }

    copied.files += 1;
    let (bytes_per_sec, eta_secs) = compute_speed_eta(started, copied.bytes, Some(total.bytes));
    on_progress(TransferProgress {
        direction,
        file_name: display_name.to_string(),
        transferred: file_size,
        total: file_size,
        copied: *copied,
        size: TransferSize::Known(total),
        bytes_per_sec,
        eta_secs,
    });
    Ok(())
}

/// Move local files and/or directories into `dest_dir`.
/// Uses atomic `fs::rename` when on the same filesystem, falling back to `copy_node` + `remove`
/// across filesystems or when replacing a non-empty destination directory.
pub fn move_items(
    items: &[FileEntry],
    dest_dir: &Path,
    direction: TransferDirection,
    preserve: PreserveAttrs,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(TransferProgress),
) -> anyhow::Result<Vec<String>> {
    let dest_canon = fs::canonicalize(dest_dir)
        .with_context(|| format!("Destination directory not found: {}", dest_dir.display()))?;
    if !dest_canon.is_dir() {
        bail!("{} is not a directory", dest_dir.display());
    }

    for item in items {
        let src = PathBuf::from(&item.path);
        if let Some(parent) = src.parent()
            && fs::canonicalize(parent).ok().as_ref() == Some(&dest_canon)
        {
            bail!("Source and destination are the same directory");
        }
        if item.is_dir
            && let Ok(src_canon) = fs::canonicalize(&src)
            && dest_canon.starts_with(&src_canon)
        {
            bail!("Cannot move directory '{}' into itself", item.name);
        }
    }

    let mut total = FileTotal::default();
    for item in items {
        if cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
        total.add(item.size);
    }

    let started = Instant::now();
    let mut copied = FileTotal::default();
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    for item in items {
        if cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
        let safe_name = validate_single_name(&item.name)?;
        let src = PathBuf::from(&item.path);
        let dst = dest_dir.join(safe_name);

        // If destination exists with a mismatched type (dir vs file), remove it first
        // (overwrite was already approved by OverwriteGuard).
        if let Ok(dst_meta) = fs::symlink_metadata(&dst) {
            let dst_is_real_dir = dst_meta.is_dir() && !dst_meta.file_type().is_symlink();
            let src_is_real_dir = fs::symlink_metadata(&src)
                .map(|m| m.is_dir() && !m.file_type().is_symlink())
                .unwrap_or(item.is_dir);
            if dst_is_real_dir != src_is_real_dir {
                remove(&dst, dst_is_real_dir)?;
            }
        }

        match fs::rename(&src, &dst) {
            Ok(()) => {
                copied.add(item.size);
                let (bytes_per_sec, eta_secs) =
                    compute_speed_eta(started, copied.bytes, Some(total.bytes));
                on_progress(TransferProgress {
                    direction,
                    file_name: item.name.clone(),
                    transferred: item.size,
                    total: item.size,
                    copied,
                    size: TransferSize::Known(total),
                    bytes_per_sec,
                    eta_secs,
                });
            }
            Err(_) => {
                // Cross-device move (EXDEV) or replacing a non-empty directory:
                // copy atomically first, then remove the source only on full success.
                let mut sub_total = FileTotal::default();
                count_tree(&src, &mut sub_total, cancel)?;
                let mut sub_copied = FileTotal::default();
                copy_node(
                    &src,
                    &dst,
                    &item.name,
                    direction,
                    preserve,
                    sub_total,
                    started,
                    &mut sub_copied,
                    &mut last_emit,
                    cancel,
                    &mut on_progress,
                )?;
                let src_is_real_dir = fs::symlink_metadata(&src)
                    .map(|m| m.is_dir() && !m.file_type().is_symlink())
                    .unwrap_or(item.is_dir);
                remove(&src, src_is_real_dir)?;
                copied.add(item.size);
            }
        }
    }

    Ok(Vec::new())
}

/// Tab-complete a local directory path input (used by `g` Go to Local Directory).
/// Returns the completed path string if at least one matching directory exists.
pub fn complete_dir_path(current_dir: &Path, input: &str) -> Option<String> {
    let trimmed = input.trim();
    let uses_tilde = trimmed.starts_with('~');
    let home = dirs::home_dir();

    let expanded = if uses_tilde {
        expand_tilde(trimmed)
    } else if trimmed.is_empty() {
        current_dir.to_path_buf()
    } else {
        let p = PathBuf::from(trimmed);
        if p.is_absolute() {
            p
        } else {
            current_dir.join(p)
        }
    };

    let (search_dir, prefix, display_prefix) = if trimmed.is_empty() {
        (current_dir.to_path_buf(), String::new(), String::new())
    } else if trimmed.ends_with('/') {
        (expanded, String::new(), trimmed.to_string())
    } else {
        let parent = expanded
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(current_dir)
            .to_path_buf();
        let file_prefix = expanded
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let disp_parent = match trimmed.rfind('/') {
            Some(idx) => trimmed[..=idx].to_string(),
            None => String::new(),
        };
        (parent, file_prefix, disp_parent)
    };

    let show_hidden = prefix.starts_with('.');
    let mut matches: Vec<String> = fs::read_dir(&search_dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if !show_hidden && name.starts_with('.') {
                return None;
            }
            if !name.starts_with(&prefix) {
                return None;
            }
            let is_dir = fs::metadata(e.path()).map(|m| m.is_dir()).unwrap_or(false);
            is_dir.then_some(name)
        })
        .collect();
    if matches.is_empty() {
        return None;
    }
    matches.sort();

    let completed_name = if matches.len() == 1 {
        format!("{}/", matches[0])
    } else {
        let first: Vec<char> = matches[0].chars().collect();
        let mut common_len = first.len();
        for other in &matches[1..] {
            let o: Vec<char> = other.chars().collect();
            let mut k = 0;
            while k < common_len && k < o.len() && first[k] == o[k] {
                k += 1;
            }
            common_len = k;
        }
        let common: String = first[..common_len].iter().collect();
        if common.len() <= prefix.len() {
            return None;
        }
        common
    };

    let result = format!("{display_prefix}{completed_name}");
    if uses_tilde && home.is_some() && !result.starts_with('~') {
        Some(format!("~/{result}"))
    } else {
        Some(result)
    }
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

    #[test]
    fn copy_items_copies_files_and_dirs_and_rejects_self_copy() {
        let root = tempfile::tempdir().unwrap();
        let left = root.path().join("left");
        let right = root.path().join("right");
        let nested = left.join("sub");
        fs::create_dir_all(&nested).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(left.join("hello.txt"), b"hello world").unwrap();
        fs::write(nested.join("inner.txt"), b"nested").unwrap();

        let entries = list_dir(&left, false, SftpSort::Name).unwrap();
        let items: Vec<FileEntry> = entries.into_iter().filter(|e| !e.is_parent).collect();
        let cancel = AtomicBool::new(false);

        // Copying into the same directory is rejected cleanly.
        assert!(
            copy_items(
                &items,
                &left,
                TransferDirection::LocalLeftToRight,
                PreserveAttrs::default(),
                &cancel,
                |_| {}
            )
            .is_err()
        );

        // Copying a directory into a subdirectory of itself is rejected cleanly.
        let sub_only: Vec<FileEntry> = items.iter().filter(|e| e.name == "sub").cloned().collect();
        let sub_child = nested.join("deep");
        fs::create_dir(&sub_child).unwrap();
        assert!(
            copy_items(
                &sub_only,
                &sub_child,
                TransferDirection::LocalLeftToRight,
                PreserveAttrs::default(),
                &cancel,
                |_| {}
            )
            .is_err()
        );

        // Copying into a distinct local directory copies files and subtrees completely.
        let mut saw_progress = false;
        copy_items(
            &items,
            &right,
            TransferDirection::LocalLeftToRight,
            PreserveAttrs::default(),
            &cancel,
            |p| {
                saw_progress = true;
                assert_eq!(p.direction, TransferDirection::LocalLeftToRight);
            },
        )
        .unwrap();
        assert!(saw_progress);
        assert_eq!(fs::read(right.join("hello.txt")).unwrap(), b"hello world");
        assert_eq!(
            fs::read(right.join("sub").join("inner.txt")).unwrap(),
            b"nested"
        );

        // With preserve disabled, neither executable bits nor an old timestamp are copied.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            use std::time::{Duration, UNIX_EPOCH};

            let src_file = left.join("script.sh");
            fs::write(&src_file, b"#!/bin/sh\n").unwrap();
            let old_time = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
            File::options()
                .write(true)
                .open(&src_file)
                .unwrap()
                .set_modified(old_time)
                .unwrap();
            fs::set_permissions(&src_file, fs::Permissions::from_mode(0o755)).unwrap();

            let script_entry: Vec<FileEntry> = list_dir(&left, false, SftpSort::Name)
                .unwrap()
                .into_iter()
                .filter(|e| e.name == "script.sh")
                .collect();

            let right_no_preserve = root.path().join("right_no_preserve");
            fs::create_dir(&right_no_preserve).unwrap();
            copy_items(
                &script_entry,
                &right_no_preserve,
                TransferDirection::LocalLeftToRight,
                PreserveAttrs {
                    permissions: false,
                    timestamps: false,
                },
                &cancel,
                |_| {},
            )
            .unwrap();
            let dst_meta = fs::metadata(right_no_preserve.join("script.sh")).unwrap();
            assert_eq!(dst_meta.permissions().mode() & 0o111, 0);
            assert!(dst_meta.modified().unwrap() > old_time + Duration::from_secs(60));
        }
    }

    #[test]
    fn move_items_moves_files_and_dirs_and_removes_source() {
        let root = tempfile::tempdir().unwrap();
        let left = root.path().join("left");
        let right = root.path().join("right");
        fs::create_dir_all(left.join("sub")).unwrap();
        fs::create_dir_all(&right).unwrap();
        fs::write(left.join("a.txt"), b"alpha").unwrap();
        fs::write(left.join("sub").join("b.txt"), b"beta").unwrap();

        let items: Vec<FileEntry> = list_dir(&left, false, SftpSort::Name)
            .unwrap()
            .into_iter()
            .filter(|e| !e.is_parent)
            .collect();
        let cancel = AtomicBool::new(false);
        move_items(
            &items,
            &right,
            TransferDirection::LocalLeftToRight,
            PreserveAttrs::default(),
            &cancel,
            |_| {},
        )
        .unwrap();

        assert!(!left.join("a.txt").exists());
        assert!(!left.join("sub").exists());
        assert_eq!(fs::read(right.join("a.txt")).unwrap(), b"alpha");
        assert_eq!(fs::read(right.join("sub").join("b.txt")).unwrap(), b"beta");
    }

    #[test]
    fn complete_dir_path_completes_unique_and_common_prefix() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("alpha_one")).unwrap();
        fs::create_dir(root.path().join("alpha_two")).unwrap();
        fs::create_dir(root.path().join("beta")).unwrap();
        fs::write(root.path().join("betray.txt"), b"file").unwrap();

        assert_eq!(
            complete_dir_path(root.path(), "al").as_deref(),
            Some("alpha_")
        );
        assert_eq!(
            complete_dir_path(root.path(), "be").as_deref(),
            Some("beta/")
        );
        assert_eq!(complete_dir_path(root.path(), "zzz"), None);
    }

    #[test]
    fn tail_follow_and_dir_size_work_accurately() {
        let root = tempfile::tempdir().unwrap();
        let log = root.path().join("app.log");
        fs::write(&log, "line1\nline2\n").unwrap();

        let (bytes, offset, from_tail) = read_tail_preview(&log, 64).unwrap();
        assert!(!from_tail);
        assert_eq!(bytes, b"line1\nline2\n");
        assert_eq!(offset, 12);
        assert_eq!(
            read_follow_delta(&log, offset, 64).unwrap(),
            FollowDelta::Unchanged
        );

        // Append more log lines.
        let mut f = fs::OpenOptions::new().append(true).open(&log).unwrap();
        f.write_all(b"line3\n").unwrap();
        drop(f);
        assert_eq!(
            read_follow_delta(&log, offset, 64).unwrap(),
            FollowDelta::Appended {
                bytes: b"line3\n".to_vec(),
                new_offset: 18,
            }
        );

        // Truncate/rotate log file.
        fs::write(&log, "new\n").unwrap();
        assert_eq!(
            read_follow_delta(&log, 18, 64).unwrap(),
            FollowDelta::Truncated {
                bytes: b"new\n".to_vec(),
                new_offset: 4,
            }
        );

        // Directory size sums nested files.
        let sub = root.path().join("nested");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("a.bin"), vec![0u8; 100]).unwrap();
        fs::write(sub.join("b.bin"), vec![0u8; 250]).unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(dir_size(&sub, &cancel).unwrap(), 350);
    }

    #[test]
    fn mkdir_and_rename_reject_path_traversal_and_clobber() {
        let root = tempfile::tempdir().unwrap();
        assert!(mkdir(root.path(), "../escape").is_err());
        assert!(mkdir(root.path(), "/tmp/abs").is_err());
        assert!(mkdir(root.path(), "a/b").is_err());
        assert!(mkdir(root.path(), "..").is_err());
        assert!(mkdir(root.path(), "ok_dir").is_ok());

        let f1 = create_file(root.path(), "a.txt").unwrap();
        let f2 = create_file(root.path(), "b.txt").unwrap();
        fs::write(&f1, "one").unwrap();
        fs::write(&f2, "two").unwrap();

        assert!(rename(&f1, "../escape.txt").is_err());
        assert!(rename(&f1, "sub/c.txt").is_err());
        assert!(rename(&f1, "/tmp/abs.txt").is_err());
        // Must refuse silently overwriting an existing sibling file.
        assert!(rename(&f1, "b.txt").is_err());
        assert_eq!(fs::read_to_string(&f2).unwrap(), "two");
        // Clean rename still works.
        let f3 = rename(&f1, "c.txt").unwrap();
        assert_eq!(fs::read_to_string(&f3).unwrap(), "one");
    }

    #[cfg(unix)]
    #[test]
    fn remove_unlinks_symlink_to_directory_without_deleting_target() {
        let root = tempfile::tempdir().unwrap();
        let target_dir = root.path().join("real_dir");
        fs::create_dir(&target_dir).unwrap();
        let sentinel = target_dir.join("keep.txt");
        fs::write(&sentinel, "precious").unwrap();

        let link = root.path().join("link_dir");
        std::os::unix::fs::symlink(&target_dir, &link).unwrap();

        remove(&link, true).unwrap();
        assert!(fs::symlink_metadata(&link).is_err());
        assert!(
            sentinel.exists(),
            "target directory contents must be untouched"
        );
    }
}
