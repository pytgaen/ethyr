use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use chrono::DateTime;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::FileAttributes;
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::UnboundedSender;
use tokio::time::timeout;

use crate::ssh::options::{HostKeyPolicy, enrich_host_key_error};

use super::transport::{SshTransportHandle, spawn_sftp_subsystem};
use super::{
    FileEntry, SftpSort, TransferDirection, TransferProgress, format_unix_mode, join_remote_path,
    parent_remote_path, sort_entries,
};

const CHUNK_SIZE: usize = 64 * 1024;
pub const PREVIEW_MAX_BYTES: usize = 64 * 1024;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_temp_suffix() -> String {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", std::process::id())
}

fn local_temp_path_for(dest: &Path) -> PathBuf {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let stem = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("transfer");
    parent.join(format!(".ethyr-dl-{stem}-{}.tmp", next_temp_suffix()))
}

fn remote_temp_path_for(remote_dest: &str, kind: &str) -> String {
    let parent = parent_remote_path(remote_dest);
    let stem = remote_dest
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("transfer");
    join_remote_path(
        &parent,
        &format!(".ethyr-{kind}-{stem}-{}.tmp", next_temp_suffix()),
    )
}

/// Atomically replace `remote_dest` with a fully written `temp_remote` in the same directory.
///
/// Standard SFTP v3 `RENAME` fails when the destination already exists. In that case we
/// move the existing file aside to a temporary backup name, move `temp_remote` into place,
/// and delete the backup only after the replacement succeeds (restoring the backup on failure).
async fn replace_remote_file_atomic(
    session: &SftpSession,
    temp_remote: &str,
    remote_dest: &str,
) -> anyhow::Result<()> {
    if session.rename(temp_remote, remote_dest).await.is_ok() {
        return Ok(());
    }

    let exists = session.try_exists(remote_dest).await.unwrap_or(false);
    if !exists {
        // Retry once to surface the concrete rename error.
        session
            .rename(temp_remote, remote_dest)
            .await
            .with_context(|| format!("Failed to move uploaded temp file into '{remote_dest}'"))?;
        return Ok(());
    }

    let backup_remote = remote_temp_path_for(remote_dest, "bak");
    session
        .rename(remote_dest, &backup_remote)
        .await
        .with_context(|| format!("Failed to stage existing remote file '{remote_dest}'"))?;

    match session.rename(temp_remote, remote_dest).await {
        Ok(()) => {
            let _ = session.remove_file(&backup_remote).await;
            Ok(())
        }
        Err(err) => {
            // Roll back original file so destination is never lost.
            let _ = session.rename(&backup_remote, remote_dest).await;
            let _ = session.remove_file(temp_remote).await;
            Err(err).with_context(|| {
                format!("Failed to replace remote file '{remote_dest}' (original restored)")
            })
        }
    }
}

pub struct RemoteSftpClient {
    pub alias: String,
    session: Arc<SftpSession>,
    _transport: Arc<SshTransportHandle>,
}

impl Clone for RemoteSftpClient {
    fn clone(&self) -> Self {
        Self {
            alias: self.alias.clone(),
            session: Arc::clone(&self.session),
            _transport: Arc::clone(&self._transport),
        }
    }
}

pub struct BatchTransferContext<'a> {
    pub progress_tx: &'a UnboundedSender<TransferProgress>,
    pub cancel: &'a Arc<AtomicBool>,
    pub item_index: usize,
    pub item_count: usize,
}

impl RemoteSftpClient {
    /// Connect to `alias` over `ssh -T <alias> -s sftp` and initialize the SFTP session.
    /// Returns `(client, initial_remote_dir)`.
    pub async fn connect(
        config_path: Option<&Path>,
        alias: &str,
        host_key_policy: HostKeyPolicy,
    ) -> anyhow::Result<(Self, String)> {
        Self::connect_with_control_path(config_path, alias, host_key_policy, None).await
    }

    pub async fn connect_with_control_path(
        config_path: Option<&Path>,
        alias: &str,
        host_key_policy: HostKeyPolicy,
        control_path: Option<&Path>,
    ) -> anyhow::Result<(Self, String)> {
        let (stream, handle) =
            spawn_sftp_subsystem(config_path, alias, host_key_policy, control_path)?;

        let session = match timeout(Duration::from_secs(12), SftpSession::new(stream)).await {
            Ok(Ok(s)) => s,
            Ok(Err(err)) => {
                tokio::time::sleep(Duration::from_millis(80)).await;
                let stderr = handle.last_stderr();
                if !stderr.is_empty() {
                    let msg = enrich_host_key_error(&stderr, alias, host_key_policy);
                    bail!("SFTP handshake failed for '{alias}': {msg}");
                }
                bail!("SFTP handshake failed for '{alias}': {err}");
            }
            Err(_) => {
                let stderr = handle.last_stderr();
                if !stderr.is_empty() {
                    let msg = enrich_host_key_error(&stderr, alias, host_key_policy);
                    bail!("SFTP connection timed out for '{alias}': {msg}");
                }
                bail!(
                    "SFTP connection timed out for '{alias}' (ensure key auth / ssh-agent or ControlMaster is active)"
                );
            }
        };

        let home_dir = session
            .canonicalize(".")
            .await
            .unwrap_or_else(|_| "/".to_string());

        let client = Self {
            alias: alias.to_string(),
            session: Arc::new(session),
            _transport: Arc::new(handle),
        };
        Ok((client, home_dir))
    }

    pub async fn resolve_dir(&self, current_dir: &str, input: &str) -> anyhow::Result<String> {
        let (dir, preselect) = self.resolve_path_or_parent(current_dir, input).await?;
        if let Some(name) = preselect {
            let full = join_remote_path(&dir, &name);
            bail!("'{full}' is not a directory");
        }
        Ok(dir)
    }

    /// Resolve a remote directory OR file path.
    /// - If `input` is a directory, returns `(canonical_dir, None)`.
    /// - If `input` is a file, returns `(parent_dir, Some(file_name))` so callers can open
    ///   the containing folder and pre-select that file (mirroring local `ethyr file open <file>`).
    pub async fn resolve_path_or_parent(
        &self,
        current_dir: &str,
        input: &str,
    ) -> anyhow::Result<(String, Option<String>)> {
        let trimmed = input.trim();
        let candidate = if trimmed == "~" || trimmed.is_empty() {
            ".".to_string()
        } else if let Some(rest) = trimmed.strip_prefix("~/") {
            let home = self
                .session
                .canonicalize(".")
                .await
                .unwrap_or_else(|_| "/".to_string());
            join_remote_path(&home, rest)
        } else if trimmed.starts_with('/') {
            trimmed.to_string()
        } else {
            join_remote_path(current_dir, trimmed)
        };

        let canonical = self
            .session
            .canonicalize(&candidate)
            .await
            .with_context(|| format!("Remote path not found: '{candidate}'"))?;
        let meta = self
            .session
            .metadata(&canonical)
            .await
            .with_context(|| format!("Cannot stat remote path '{canonical}'"))?;
        if meta.is_dir() {
            Ok((canonical, None))
        } else {
            let parent = parent_remote_path(&canonical);
            let file_name = canonical
                .rsplit('/')
                .next()
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            Ok((parent, file_name))
        }
    }

    pub async fn list_dir(
        &self,
        path: &str,
        show_hidden: bool,
        sort: SftpSort,
    ) -> anyhow::Result<Vec<FileEntry>> {
        let read_dir = self
            .session
            .read_dir(path)
            .await
            .with_context(|| format!("Failed to list remote directory '{path}'"))?;

        let mut entries = Vec::new();
        for item in read_dir {
            let name = item.file_name();
            if !show_hidden && name.starts_with('.') {
                continue;
            }
            let meta = item.metadata();
            let is_symlink = meta.is_symlink();
            let full_path = join_remote_path(path, &name);

            let is_dir = if is_symlink {
                self.session
                    .metadata(&full_path)
                    .await
                    .map(|m| m.is_dir())
                    .unwrap_or(false)
            } else {
                meta.is_dir()
            };

            let mode = meta.permissions.unwrap_or(0);
            let modified = meta.modified().ok().map(DateTime::from);

            entries.push(FileEntry {
                name,
                path: full_path,
                is_dir,
                is_symlink,
                is_parent: false,
                size: meta.len(),
                modified,
                mode,
                permissions: format_unix_mode(mode, is_dir, is_symlink),
            });
        }

        if path != "/" {
            entries.push(FileEntry {
                name: "..".to_string(),
                path: parent_remote_path(path),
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

    pub async fn upload_path(
        &self,
        local_path: &Path,
        remote_dir: &str,
        ctx: &BatchTransferContext<'_>,
    ) -> anyhow::Result<String> {
        if ctx.cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
        let name = local_path
            .file_name()
            .and_then(|n| n.to_str())
            .context("Invalid local filename")?;
        let remote_dest = join_remote_path(remote_dir, name);

        if local_path.is_dir() {
            self.upload_dir_recursive(local_path, &remote_dest, ctx)
                .await?;
        } else {
            self.upload_file(local_path, &remote_dest, ctx).await?;
        }

        Ok(remote_dest)
    }

    pub async fn upload_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        ctx: &BatchTransferContext<'_>,
    ) -> anyhow::Result<()> {
        let meta = fs::metadata(local_path)
            .await
            .with_context(|| format!("Failed to stat local file {}", local_path.display()))?;
        let total = meta.len();
        let file_name = local_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(remote_path)
            .to_string();

        let mut local_file = fs::File::open(local_path)
            .await
            .with_context(|| format!("Failed to open local file {}", local_path.display()))?;

        // Stage upload into a temp file in the same remote directory so an error or
        // cancellation can never truncate or corrupt an existing remote destination.
        let temp_remote = remote_temp_path_for(remote_path, "ul");
        let mut remote_file = self
            .session
            .create(&temp_remote)
            .await
            .with_context(|| format!("Failed to create remote staging file '{temp_remote}'"))?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        let started = Instant::now();
        let _ = ctx.progress_tx.send(TransferProgress {
            direction: TransferDirection::Upload,
            file_name: file_name.clone(),
            transferred: 0,
            total,
            item_index: ctx.item_index,
            item_count: ctx.item_count,
            bytes_per_sec: 0.0,
            eta_secs: None,
        });

        let transfer_res: anyhow::Result<()> = async {
            loop {
                if ctx.cancel.load(Ordering::Relaxed) {
                    bail!("Transfer cancelled");
                }
                let n = local_file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                remote_file.write_all(&buf[..n]).await?;
                transferred += n as u64;
                let (speed, eta) = compute_speed_eta(started, transferred, total);
                let _ = ctx.progress_tx.send(TransferProgress {
                    direction: TransferDirection::Upload,
                    file_name: file_name.clone(),
                    transferred,
                    total,
                    item_index: ctx.item_index,
                    item_count: ctx.item_count,
                    bytes_per_sec: speed,
                    eta_secs: eta,
                });
            }
            remote_file.flush().await?;
            Ok(())
        }
        .await;

        let close_res = remote_file.close().await;
        if let Err(err) = transfer_res {
            let _ = self.session.remove_file(&temp_remote).await;
            return Err(err);
        }
        if let Err(err) = close_res {
            let _ = self.session.remove_file(&temp_remote).await;
            return Err(err)
                .with_context(|| format!("Failed to close remote staging file '{temp_remote}'"));
        }

        if let Err(err) = replace_remote_file_atomic(&self.session, &temp_remote, remote_path).await
        {
            let _ = self.session.remove_file(&temp_remote).await;
            return Err(err);
        }
        Ok(())
    }

    fn upload_dir_recursive<'a>(
        &'a self,
        local_dir: &'a Path,
        remote_dir: &'a str,
        ctx: &'a BatchTransferContext<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            if ctx.cancel.load(Ordering::Relaxed) {
                bail!("Transfer cancelled");
            }
            let _ = self.session.create_dir(remote_dir).await;
            let mut entries = fs::read_dir(local_dir).await?;
            while let Some(entry) = entries.next_entry().await? {
                if ctx.cancel.load(Ordering::Relaxed) {
                    bail!("Transfer cancelled");
                }
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                let target = join_remote_path(remote_dir, &name_str);
                if path.is_dir() {
                    self.upload_dir_recursive(&path, &target, ctx).await?;
                } else {
                    self.upload_file(&path, &target, ctx).await?;
                }
            }
            Ok(())
        })
    }

    pub async fn download_path(
        &self,
        remote_entry: &FileEntry,
        local_dir: &Path,
        ctx: &BatchTransferContext<'_>,
    ) -> anyhow::Result<std::path::PathBuf> {
        if ctx.cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
        let local_dest = local_dir.join(&remote_entry.name);
        if remote_entry.is_dir {
            self.download_dir_recursive(&remote_entry.path, &local_dest, ctx)
                .await?;
        } else {
            self.download_file(&remote_entry.path, &local_dest, ctx)
                .await?;
        }
        Ok(local_dest)
    }

    pub async fn download_file(
        &self,
        remote_path: &str,
        local_path: &Path,
        ctx: &BatchTransferContext<'_>,
    ) -> anyhow::Result<()> {
        let total = self
            .session
            .metadata(remote_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);
        let file_name = Path::new(remote_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(remote_path)
            .to_string();

        let mut remote_file = self
            .session
            .open(remote_path)
            .await
            .with_context(|| format!("Failed to open remote file '{remote_path}'"))?;

        // Stream into a temp file in the same directory so a mid-transfer error or
        // cancellation leaves any existing local destination completely intact.
        let temp_local = local_temp_path_for(local_path);
        let mut local_file = fs::File::create(&temp_local).await.with_context(|| {
            format!(
                "Failed to create local staging file {}",
                temp_local.display()
            )
        })?;

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut transferred = 0u64;
        let started = Instant::now();
        let _ = ctx.progress_tx.send(TransferProgress {
            direction: TransferDirection::Download,
            file_name: file_name.clone(),
            transferred: 0,
            total,
            item_index: ctx.item_index,
            item_count: ctx.item_count,
            bytes_per_sec: 0.0,
            eta_secs: None,
        });

        let transfer_res: anyhow::Result<()> = async {
            loop {
                if ctx.cancel.load(Ordering::Relaxed) {
                    bail!("Transfer cancelled");
                }
                let n = remote_file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                local_file.write_all(&buf[..n]).await?;
                transferred += n as u64;
                let (speed, eta) = compute_speed_eta(started, transferred, total);
                let _ = ctx.progress_tx.send(TransferProgress {
                    direction: TransferDirection::Download,
                    file_name: file_name.clone(),
                    transferred,
                    total,
                    item_index: ctx.item_index,
                    item_count: ctx.item_count,
                    bytes_per_sec: speed,
                    eta_secs: eta,
                });
            }
            local_file.flush().await?;
            local_file.sync_all().await?;
            Ok(())
        }
        .await;

        drop(local_file);
        let _ = remote_file.close().await;

        if let Err(err) = transfer_res {
            let _ = fs::remove_file(&temp_local).await;
            return Err(err);
        }

        if let Err(err) = fs::rename(&temp_local, local_path).await {
            let _ = fs::remove_file(&temp_local).await;
            return Err(err).with_context(|| {
                format!(
                    "Failed to finalize downloaded file {}",
                    local_path.display()
                )
            });
        }
        Ok(())
    }

    fn download_dir_recursive<'a>(
        &'a self,
        remote_dir: &'a str,
        local_dir: &'a Path,
        ctx: &'a BatchTransferContext<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            if ctx.cancel.load(Ordering::Relaxed) {
                bail!("Transfer cancelled");
            }
            fs::create_dir_all(local_dir).await?;
            let entries = self.list_dir(remote_dir, true, SftpSort::Name).await?;
            for entry in entries {
                if entry.is_parent {
                    continue;
                }
                if ctx.cancel.load(Ordering::Relaxed) {
                    bail!("Transfer cancelled");
                }
                let local_child = local_dir.join(&entry.name);
                if entry.is_dir {
                    self.download_dir_recursive(&entry.path, &local_child, ctx)
                        .await?;
                } else {
                    self.download_file(&entry.path, &local_child, ctx).await?;
                }
            }
            Ok(())
        })
    }

    /// Read at most `max_bytes` from a remote file for instant preview (never downloads huge files).
    pub async fn read_preview(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, bool)> {
        let mut file = self
            .session
            .open(path)
            .await
            .with_context(|| format!("Failed to open remote file '{path}'"))?;
        let mut out = Vec::with_capacity(max_bytes.min(16 * 1024));
        let mut buf = [0u8; 8192];
        let mut truncated = false;

        while out.len() < max_bytes {
            let want = (max_bytes - out.len()).min(buf.len());
            let n = file.read(&mut buf[..want]).await?;
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }

        // Probe 1 extra byte to detect truncation
        if out.len() == max_bytes {
            let mut probe = [0u8; 1];
            if file.read(&mut probe).await.unwrap_or(0) > 0 {
                truncated = true;
            }
        }

        let _ = file.close().await;
        Ok((out, truncated))
    }

    pub async fn chmod(&self, path: &str, mode: u32) -> anyhow::Result<()> {
        let mut attrs = FileAttributes::empty();
        attrs.permissions = Some(mode & 0o7777);
        self.session
            .set_metadata(path, attrs)
            .await
            .with_context(|| format!("Failed to chmod '{path}' to {:04o}", mode & 0o7777))?;
        Ok(())
    }

    pub async fn mkdir(&self, path: &str) -> anyhow::Result<()> {
        self.session
            .create_dir(path)
            .await
            .with_context(|| format!("Failed to create remote directory '{path}'"))?;
        Ok(())
    }

    pub async fn create_empty_file(&self, path: &str) -> anyhow::Result<()> {
        if self.session.try_exists(path).await.unwrap_or(false) {
            bail!("Remote path '{path}' already exists — press 'e' to edit it");
        }
        self.session
            .write(path, b"")
            .await
            .with_context(|| format!("Failed to create remote file '{path}'"))?;
        Ok(())
    }

    pub async fn rename(&self, old_path: &str, new_path: &str) -> anyhow::Result<()> {
        self.session
            .rename(old_path, new_path)
            .await
            .with_context(|| format!("Failed to rename '{old_path}' to '{new_path}'"))?;
        Ok(())
    }

    pub async fn remove(&self, path: &str, is_dir: bool) -> anyhow::Result<()> {
        if is_dir {
            self.remove_dir_recursive(path).await
        } else {
            self.session
                .remove_file(path)
                .await
                .with_context(|| format!("Failed to remove remote file '{path}'"))?;
            Ok(())
        }
    }

    fn remove_dir_recursive<'a>(
        &'a self,
        path: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let entries = self.list_dir(path, true, SftpSort::Name).await?;
            for entry in entries {
                if entry.is_parent {
                    continue;
                }
                if entry.is_dir && !entry.is_symlink {
                    self.remove_dir_recursive(&entry.path).await?;
                } else {
                    self.session.remove_file(&entry.path).await?;
                }
            }
            self.session
                .remove_dir(path)
                .await
                .with_context(|| format!("Failed to remove remote directory '{path}'"))?;
            Ok(())
        })
    }

    pub async fn resolve_file_path(&self, home_dir: &str, input: &str) -> String {
        let trimmed = input.trim();
        if let Some(rest) = trimmed.strip_prefix("~/") {
            join_remote_path(home_dir, rest)
        } else if trimmed.starts_with('/') {
            trimmed.to_string()
        } else {
            join_remote_path(home_dir, trimmed)
        }
    }

    /// Read a remote file for the built-in editor.
    /// Returns `Ok(Some(bytes))` if the file exists, or `Ok(None)` if it does not exist yet
    /// (after verifying that its parent directory exists). Rejects directories and files
    /// larger than `max_bytes`.
    pub async fn read_for_edit(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        match self.session.metadata(path).await {
            Ok(meta) => {
                if meta.is_dir() {
                    bail!("Remote path '{path}' is a directory");
                }
                if meta.len() as usize > max_bytes {
                    bail!(
                        "Remote file '{path}' is too large for built-in editor ({} bytes > {} bytes)",
                        meta.len(),
                        max_bytes
                    );
                }
                let bytes = self.read_bytes(path).await?;
                Ok(Some(bytes))
            }
            Err(_) => {
                if !self.session.try_exists(path).await.unwrap_or(false) {
                    let parent = parent_remote_path(path);
                    let parent_meta = self.session.metadata(&parent).await.with_context(|| {
                        format!(
                            "Remote parent directory '{parent}' does not exist or is inaccessible"
                        )
                    })?;
                    if !parent_meta.is_dir() {
                        bail!("Remote parent '{parent}' is not a directory");
                    }
                    return Ok(None);
                }
                // Exists but metadata failed — surface the concrete read error.
                let bytes = self.read_bytes(path).await?;
                Ok(Some(bytes))
            }
        }
    }

    pub async fn read_bytes(&self, path: &str) -> anyhow::Result<Vec<u8>> {
        self.session
            .read(path)
            .await
            .with_context(|| format!("Failed to read remote file '{path}'"))
    }

    pub async fn write_bytes(&self, path: &str, data: &[u8]) -> anyhow::Result<()> {
        let temp_remote = remote_temp_path_for(path, "ed");
        if let Err(err) = self.session.write(&temp_remote, data).await {
            let _ = self.session.remove_file(&temp_remote).await;
            return Err(err)
                .with_context(|| format!("Failed to stage remote file '{temp_remote}'"));
        }
        if let Err(err) = replace_remote_file_atomic(&self.session, &temp_remote, path).await {
            let _ = self.session.remove_file(&temp_remote).await;
            return Err(err);
        }
        Ok(())
    }

    pub async fn close(&self) {
        let _ = self.session.close().await;
    }
}

fn compute_speed_eta(started: Instant, transferred: u64, total: u64) -> (f64, Option<u64>) {
    let elapsed = started.elapsed().as_secs_f64();
    if elapsed < 0.05 || transferred == 0 {
        return (0.0, None);
    }
    let speed = transferred as f64 / elapsed;
    let remaining = total.saturating_sub(transferred);
    let eta = if speed > 1.0 {
        Some((remaining as f64 / speed).ceil() as u64)
    } else {
        None
    };
    (speed, eta)
}

/// Write a stream into a staging file beside `dest` and atomically rename on success.
/// If reading or writing fails, removes the staging file and leaves `dest` untouched.
#[cfg(test)]
async fn atomic_stream_to_local<R: tokio::io::AsyncRead + Unpin>(
    mut reader: R,
    dest: &Path,
) -> anyhow::Result<()> {
    let temp = local_temp_path_for(dest);
    let mut file = fs::File::create(&temp).await?;
    let mut buf = vec![0u8; 4096];
    let res: anyhow::Result<()> = async {
        loop {
            let n = reader.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).await?;
        }
        file.flush().await?;
        file.sync_all().await?;
        Ok(())
    }
    .await;
    drop(file);
    if let Err(err) = res {
        let _ = fs::remove_file(&temp).await;
        return Err(err);
    }
    fs::rename(&temp, dest).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::pin::Pin;
    use std::task::{Context as TaskContext, Poll};

    struct FailingReader;
    impl tokio::io::AsyncRead for FailingReader {
        fn poll_read(
            self: Pin<&mut Self>,
            _cx: &mut TaskContext<'_>,
            _buf: &mut tokio::io::ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            Poll::Ready(Err(std::io::Error::new(
                std::io::ErrorKind::BrokenPipe,
                "simulated SFTP read failure",
            )))
        }
    }

    #[tokio::test]
    async fn failed_download_leaves_existing_destination_intact_and_cleans_temp() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("example.txt");
        fs::write(&dest, b"original 18 bytes!").await.unwrap();

        let err = atomic_stream_to_local(FailingReader, &dest).await;
        assert!(err.is_err());

        // Original file MUST remain 18 bytes and untouched!
        let content = fs::read(&dest).await.unwrap();
        assert_eq!(content, b"original 18 bytes!");

        // Staging temp file MUST be cleaned up!
        let mut rd = fs::read_dir(dir.path()).await.unwrap();
        let mut names = Vec::new();
        while let Some(e) = rd.next_entry().await.unwrap() {
            names.push(e.file_name().to_string_lossy().to_string());
        }
        assert_eq!(names, vec!["example.txt"]);
    }

    #[test]
    fn remote_and_local_temp_paths_live_in_destination_parent_dir() {
        let lp = local_temp_path_for(Path::new("/tmp/work/app.conf"));
        assert_eq!(lp.parent().unwrap(), Path::new("/tmp/work"));
        assert!(
            lp.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".ethyr-dl-app.conf-")
        );

        let rp = remote_temp_path_for("/srv/app/config.yaml", "ul");
        assert!(rp.starts_with("/srv/app/.ethyr-ul-config.yaml-"));
        assert!(rp.ends_with(".tmp"));
    }
}
