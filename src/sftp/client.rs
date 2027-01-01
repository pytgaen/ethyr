use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use chrono::DateTime;
use russh_sftp::client::error::Error as SftpError;
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, StatusCode};
use tokio::fs;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio::task::JoinSet;
use tokio::time::timeout;

use crate::fsutil;
use crate::ssh::control_master;
use crate::ssh::options::{HostKeyPolicy, enrich_host_key_error};

use super::session::{RemoteFile, SftpSession, SharedWindow};
use super::side_by_side::{FILES_AT_ONCE, copy_files, run_all};
use super::transport::{
    SharedConnection, Sharing, SshMessages, SshTransportHandle, StreamEnd, WatchedStream,
    spawn_sftp_subsystem,
};
use super::{
    FileEntry, FileTotal, FollowDelta, PreserveAttrs, SftpSort, TransferDirection,
    TransferProgress, TransferSize, format_size, format_unix_mode, join_remote_path,
    parent_remote_path, sort_entries,
};

const CHUNK_SIZE: usize = 64 * 1024;
pub const PREVIEW_MAX_BYTES: usize = 64 * 1024;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_temp_suffix() -> String {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", std::process::id())
}

/// Removes the local staging file unless it was moved into place, even when the download task
/// is dropped before it ends.
struct LocalStaging(Option<PathBuf>);

impl Drop for LocalStaging {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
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

    if remote_lstat(session, remote_dest).await?.is_none() {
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
            let outcome = match session.rename(&backup_remote, remote_dest).await {
                Ok(()) => "original restored".to_string(),
                Err(_) => format!("original kept as '{backup_remote}'"),
            };
            Err(err).with_context(|| {
                format!("Failed to replace remote file '{remote_dest}' ({outcome})")
            })
        }
    }
}

/// `lstat` that tells "does not exist" (`None`) apart from a failure to look.
async fn remote_lstat(session: &SftpSession, path: &str) -> anyhow::Result<Option<FileAttributes>> {
    match session.symlink_metadata(path).await {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if is_no_such_file(&err) => Ok(None),
        Err(err) => Err(err).with_context(|| format!("Cannot stat remote path '{path}'")),
    }
}

fn is_no_such_file(err: &SftpError) -> bool {
    matches!(err, SftpError::Status(s) if s.status_code == StatusCode::NoSuchFile)
}

/// `FileAttributes::is_dir` also answers yes for sockets and block devices.
fn is_real_dir(meta: &FileAttributes) -> bool {
    meta.file_type() == FileType::Dir
}

/// Some servers have no permission bits at all: that is not a reason to refuse a transfer.
fn ignore_unsupported(res: Result<(), SftpError>) -> Result<(), SftpError> {
    match res {
        Err(SftpError::Status(s)) if s.status_code == StatusCode::OpUnsupported => Ok(()),
        other => other,
    }
}

fn mode_attrs(mode: u32) -> FileAttributes {
    FileAttributes {
        permissions: Some(mode & 0o7777),
        ..FileAttributes::empty()
    }
}

fn owner_attrs(uid: u32, gid: u32) -> FileAttributes {
    FileAttributes {
        uid: Some(uid),
        gid: Some(gid),
        ..FileAttributes::empty()
    }
}

/// Dates of a local file, for its remote copy. SFTP counts in whole seconds, from 1970 to 2106.
fn dates_attrs(source: &std::fs::Metadata) -> Option<FileAttributes> {
    let seconds = |date: std::io::Result<SystemTime>| {
        let since_1970 = date.ok()?.duration_since(UNIX_EPOCH).ok()?;
        u32::try_from(since_1970.as_secs()).ok()
    };
    let modified = seconds(source.modified())?;
    Some(FileAttributes {
        // The protocol has no way to leave this one alone.
        atime: seconds(source.accessed()).or(Some(modified)),
        mtime: Some(modified),
        ..FileAttributes::empty()
    })
}

/// Give a local copy the date of its remote source. Best effort: a copy with the wrong date is
/// better than no copy.
fn keep_local_date(copy: &std::fs::File, source: Option<&FileAttributes>) {
    if let Some(seconds) = source.and_then(|meta| meta.mtime) {
        let _ = copy.set_modified(UNIX_EPOCH + Duration::from_secs(seconds.into()));
    }
}

/// Give the staging `file` the owner, group and mode of the remote file it is about to replace.
/// Ownership is best effort (only root may give files away); the mode is not.
async fn copy_remote_owner_and_mode(
    file: &RemoteFile,
    from: &FileAttributes,
) -> Result<(), SftpError> {
    let Some(mode) = from.permissions else {
        return Ok(());
    };
    let mut mode = mode & 0o7777;
    if let (Some(uid), Some(gid)) = (from.uid, from.gid)
        && let Ok(now) = file.metadata().await
        && (now.uid, now.gid) != (Some(uid), Some(gid))
        && file.set_metadata(owner_attrs(uid, gid)).await.is_err()
    {
        if let Some(own_uid) = now.uid {
            let _ = file.set_metadata(owner_attrs(own_uid, gid)).await;
        }
        // Never carry setuid/setgid over to a different owner.
        mode &= 0o1777;
    }
    ignore_unsupported(file.set_metadata(mode_attrs(mode)).await)
}

/// Where a write to a remote path really lands, and what is there now.
struct RemoteDest {
    path: String,
    existing: Option<FileAttributes>,
}

/// Outcome of saving an edited remote file.
#[derive(Debug, PartialEq, Eq)]
pub enum EditSave {
    Saved,
    /// Somebody else changed the file meanwhile, nothing was written. Holds the content found
    /// (`None` when the file is gone).
    Conflict(Option<Vec<u8>>),
}

/// A connection to a host. It is closed, and its `ssh` stopped, when the last clone is dropped:
/// a transfer keeps its own clone and goes on after the user has moved to another host.
#[derive(Clone)]
pub struct RemoteSftpClient {
    pub alias: String,
    /// Different for every connection, even to the same host.
    pub id: u64,
    session: Arc<SftpSession>,
    link: LinkMonitor,
    /// Keeps the `ssh` subprocess alive. `None` when a test talks to an in-process server.
    transport: Option<Arc<SshTransportHandle>>,
    /// How to open the same connection again. `None` in tests.
    origin: Option<Arc<Origin>>,
}

struct Origin {
    config_path: Option<PathBuf>,
    target: crate::ssh::route::SshTarget,
    host_key_policy: HostKeyPolicy,
    control_path: Option<PathBuf>,
}

/// Tells when a connection is lost, without keeping it open.
#[derive(Clone)]
pub struct LinkMonitor {
    alias: String,
    end: StreamEnd,
    messages: SshMessages,
}

impl LinkMonitor {
    /// Wait until the connection is lost, and say why.
    pub async fn lost(&self) -> String {
        self.end.wait().await;
        // Both pipes close together: let the last words of `ssh` be read.
        tokio::time::sleep(Duration::from_millis(50)).await;
        let reason = match self.messages.last_line() {
            Some(line) => format!(" ({line})"),
            None => String::new(),
        };
        format!(
            "Connection to '{}' lost{reason} — press F5 in Files to reconnect",
            self.alias
        )
    }
}

/// Directories entered while copying a tree, to leave out links leading back to one of them.
#[derive(Default)]
struct TreeWalk {
    /// Real paths of the directories being copied, outermost first.
    entered: Vec<String>,
    loops: Vec<String>,
}

impl TreeWalk {
    /// Whether to go into the directory shown as `path`, which really is `real`. Call
    /// [`Self::leave`] after it.
    fn enter(&mut self, path: &str, real: String) -> bool {
        if self.entered.contains(&real) {
            self.loops.push(path.to_string());
            return false;
        }
        self.entered.push(real);
        true
    }

    fn leave(&mut self) {
        self.entered.pop();
    }
}

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

/// Goes through the trees to copy. `F` is what it takes to copy a file, `D` to finish a directory.
struct Finder<F, D> {
    walk: TreeWalk,
    /// The files, with their size as far as it is known.
    files: mpsc::Sender<(F, u64)>,
    /// Directories to finish once all files are there: every file added to one changes its date.
    dirs: Vec<D>,
}

/// Size of a file that may be big.
const UNKNOWN_SIZE: u64 = u64::MAX;

impl<F, D> Finder<F, D> {
    fn new() -> (Self, mpsc::Receiver<(F, u64)>) {
        let (files, found) = mpsc::channel(FILES_AT_ONCE);
        let finder = Self {
            walk: TreeWalk::default(),
            files,
            dirs: Vec::new(),
        };
        (finder, found)
    }

    async fn file(&self, file: F, size: u64) -> anyhow::Result<()> {
        let sent = self.files.send((file, size)).await;
        sent.map_err(|_| anyhow::anyhow!("Transfer stopped"))
    }

    /// The links left out, and the directories to finish.
    fn done(self) -> (Vec<String>, Vec<D>) {
        (self.walk.loops, self.dirs)
    }
}

/// Size of a remote file to copy. The entry of a link has the size of the link itself.
fn listed_size(entry: &FileEntry) -> u64 {
    if entry.is_symlink {
        UNKNOWN_SIZE
    } else {
        entry.size
    }
}

/// One transfer of files and directories, and how far it has got.
pub struct TransferBatch {
    direction: TransferDirection,
    preserve: PreserveAttrs,
    /// The originals are removed afterwards: every copy must be on disk before that.
    moving: bool,
    cancel: Arc<AtomicBool>,
    on_progress: Box<dyn Fn(TransferProgress) + Send + Sync>,
    started: Instant,
    files_done: AtomicUsize,
    /// Bytes copied, those of unfinished files included.
    bytes_done: AtomicU64,
    size: OnceLock<TransferSize>,
    reading: SharedWindow,
    writing: SharedWindow,
}

/// One of the files of a [`TransferBatch`].
struct FileCopy<'a> {
    batch: &'a TransferBatch,
    name: String,
    transferred: u64,
    total: u64,
}

impl FileCopy<'_> {
    fn check_cancelled(&self) -> anyhow::Result<()> {
        self.batch.check_cancelled()
    }

    fn advance(&mut self, bytes: usize) {
        self.transferred += bytes as u64;
        self.batch
            .bytes_done
            .fetch_add(bytes as u64, Ordering::Relaxed);
        self.batch.report(self);
    }

    fn done(self) {
        self.batch.files_done.fetch_add(1, Ordering::Relaxed);
        self.batch.report(&self);
    }
}

impl TransferBatch {
    pub fn new(
        direction: TransferDirection,
        cancel: Arc<AtomicBool>,
        on_progress: impl Fn(TransferProgress) + Send + Sync + 'static,
    ) -> Self {
        Self {
            direction,
            preserve: PreserveAttrs::default(),
            moving: false,
            cancel,
            on_progress: Box::new(on_progress),
            started: Instant::now(),
            files_done: AtomicUsize::new(0),
            bytes_done: AtomicU64::new(0),
            size: OnceLock::new(),
            reading: SharedWindow::default(),
            writing: SharedWindow::default(),
        }
    }

    pub fn with_preserve(mut self, preserve: PreserveAttrs) -> Self {
        self.preserve = preserve;
        self
    }

    pub fn moving(mut self, moving: bool) -> Self {
        self.moving = moving;
        self
    }

    /// Whether to wait for the disk after each file. Copying a directory tree does not: on
    /// thousands of small files it would take most of the time, and the originals are still there.
    fn syncs_each_file(&self) -> bool {
        self.moving
            || matches!(
                self.size.get(),
                Some(TransferSize::Known(FileTotal { files: 1, .. }))
            )
    }

    fn copied(&self) -> FileTotal {
        FileTotal {
            files: self.files_done.load(Ordering::Relaxed),
            bytes: self.bytes_done.load(Ordering::Relaxed),
        }
    }

    fn check_cancelled(&self) -> anyhow::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
        Ok(())
    }

    fn start_file(&self, name: String, total: u64) -> FileCopy<'_> {
        let file = FileCopy {
            batch: self,
            name,
            transferred: 0,
            total,
        };
        self.report(&file);
        file
    }

    fn report(&self, file: &FileCopy<'_>) {
        let copied = self.copied();
        let size = match self.size.get() {
            None => TransferSize::Counting,
            // Fresher than the listing it was counted from.
            Some(TransferSize::Known(FileTotal { files: 1, .. })) => {
                TransferSize::Known(FileTotal {
                    files: 1,
                    bytes: file.total,
                })
            }
            Some(size) => *size,
        };
        let all = match size {
            TransferSize::Known(size) => Some(size.bytes),
            TransferSize::Counting | TransferSize::Unknown => None,
        };
        let (bytes_per_sec, eta_secs) = compute_speed_eta(self.started, copied.bytes, all);
        (self.on_progress)(TransferProgress {
            direction: self.direction,
            file_name: file.name.clone(),
            transferred: file.transferred,
            total: file.total,
            copied,
            size,
            bytes_per_sec,
            eta_secs,
        });
    }

    /// A file that needed no copy.
    fn file_done(&self, bytes: u64) {
        self.files_done.fetch_add(1, Ordering::Relaxed);
        self.bytes_done.fetch_add(bytes, Ordering::Relaxed);
    }

    /// Run `copy` while `count` finds out its size, so that a big tree does not delay the start.
    async fn run<T>(
        &self,
        copy: impl Future<Output = T>,
        count: impl Future<Output = anyhow::Result<FileTotal>>,
    ) -> T {
        let counting = async {
            let size = count
                .await
                .map_or(TransferSize::Unknown, TransferSize::Known);
            let _ = self.size.set(size);
            std::future::pending::<Infallible>().await
        };
        tokio::select! {
            // Counting goes first: plain files need no request, their size is known at once.
            biased;
            never = counting => match never {},
            res = copy => res,
        }
    }
}

impl RemoteSftpClient {
    /// Connect to `alias` over `ssh -T <alias> -s sftp` and initialize the SFTP session.
    /// Returns `(client, initial_remote_dir)`.
    pub async fn connect(
        config_path: Option<&Path>,
        target: &crate::ssh::route::SshTarget,
        host_key_policy: HostKeyPolicy,
    ) -> anyhow::Result<(Self, String)> {
        Self::connect_with_control_path(config_path, target, host_key_policy, None).await
    }

    pub async fn connect_with_control_path(
        config_path: Option<&Path>,
        target: &crate::ssh::route::SshTarget,
        host_key_policy: HostKeyPolicy,
        control_path: Option<&Path>,
    ) -> anyhow::Result<(Self, String)> {
        let alias = target.dest.as_str();
        let id = NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed);
        let sharing = match control_path {
            Some(socket) => Sharing::Through(socket),
            None => control_master::socket_to_offer(config_path, target, id)
                .await
                .map_or(Sharing::No, Sharing::Offer),
        };
        let (stream, mut handle) =
            spawn_sftp_subsystem(config_path, target, host_key_policy, &sharing)?;
        let (stream, end) = WatchedStream::new(stream);

        // russh-sftp keeps waiting for a reply after the stream is closed, so watch `ssh` itself:
        // when it gives up (auth refused, unreachable host) there is nothing left to wait for.
        let handshake = tokio::select! {
            res = timeout(Duration::from_secs(12), SftpSession::new(stream)) => {
                res.map(|r| r.map_err(|e| e.to_string()))
            }
            status = handle.child.wait() => Ok(Err(match status {
                Ok(status) => format!("ssh stopped before SFTP started ({status})"),
                Err(err) => err.to_string(),
            })),
        };
        let session = match handshake {
            Ok(Ok(s)) => s,
            Ok(Err(err)) => {
                let stderr = handle.final_stderr().await;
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
            id,
            session: Arc::new(session),
            link: LinkMonitor {
                alias: alias.to_string(),
                end,
                messages: handle.messages().starting_now(),
            },
            transport: Some(Arc::new(handle)),
            origin: Some(Arc::new(Origin {
                config_path: config_path.map(Path::to_path_buf),
                target: target.clone(),
                host_key_policy,
                control_path: control_path.map(Path::to_path_buf),
            })),
        };
        Ok((client, home_dir))
    }

    pub fn is_connected(&self) -> bool {
        !self.link.end.reached()
    }

    pub fn link(&self) -> LinkMonitor {
        self.link.clone()
    }

    /// This connection, for other commands to go through.
    pub fn share(&self) -> Option<SharedConnection> {
        self.transport
            .as_ref()
            .filter(|_| self.is_connected())
            .and_then(SharedConnection::of)
    }

    /// Whether `dir` may be inside a Git repository: no when neither it nor any directory above
    /// has a `.git`. This only takes two round trips on the open connection.
    pub async fn may_be_in_git_repo(&self, dir: &str) -> bool {
        let Ok(real) = self.session.canonicalize(dir).await else {
            return true;
        };
        let mut lookups = JoinSet::new();
        let mut dir = real;
        loop {
            let (session, dot_git) = (Arc::clone(&self.session), join_remote_path(&dir, ".git"));
            lookups.spawn(async move { session.symlink_metadata(&dot_git).await });
            let parent = parent_remote_path(&dir);
            if parent == dir || parent.is_empty() {
                break;
            }
            dir = parent;
        }
        while let Some(found) = lookups.join_next().await {
            match found {
                Ok(Err(SftpError::Status(s)))
                    if matches!(
                        s.status_code,
                        StatusCode::NoSuchFile | StatusCode::PermissionDenied
                    ) => {}
                // Found, or no clear answer: let Git tell.
                _ => return true,
            }
        }
        false
    }

    /// Run `op`, but stop as soon as the connection is lost.
    async fn until_lost<T>(
        &self,
        op: impl Future<Output = anyhow::Result<T>>,
    ) -> anyhow::Result<T> {
        tokio::select! {
            biased;
            result = op => match result {
                // Whatever failed, this is the reason that helps.
                Err(_) if !self.is_connected() => bail!(self.link.lost().await),
                result => result,
            },
            reason = self.link.lost() => bail!(reason),
        }
    }

    /// Client talking to an SFTP server over `stream`, without any `ssh` subprocess.
    #[cfg(test)]
    pub async fn from_stream<S>(alias: &str, stream: S) -> anyhow::Result<Self>
    where
        S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        let (stream, end) = WatchedStream::new(stream);
        Ok(Self {
            alias: alias.to_string(),
            id: NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed),
            session: Arc::new(SftpSession::new(stream).await?),
            link: LinkMonitor {
                alias: alias.to_string(),
                end,
                messages: SshMessages::default(),
            },
            transport: None,
            origin: None,
        })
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
        self.until_lost(self.resolve_path_or_parent_inner(current_dir, input))
            .await
    }

    async fn resolve_path_or_parent_inner(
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
        if is_real_dir(&meta) {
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

    #[cfg(test)]
    pub async fn list_dir(
        &self,
        path: &str,
        show_hidden: bool,
        sort: SftpSort,
    ) -> anyhow::Result<Vec<FileEntry>> {
        let (entries, _) = self.list_dir_split(path, show_hidden, sort).await?;
        Ok(entries)
    }

    pub async fn list_dir_split(
        &self,
        path: &str,
        show_hidden: bool,
        sort: SftpSort,
    ) -> anyhow::Result<(Vec<FileEntry>, Vec<FileEntry>)> {
        self.until_lost(self.list_dir_inner_split(path, show_hidden, sort))
            .await
    }

    async fn list_dir_inner(
        &self,
        path: &str,
        show_hidden: bool,
        sort: SftpSort,
    ) -> anyhow::Result<Vec<FileEntry>> {
        let (entries, _) = self.list_dir_inner_split(path, show_hidden, sort).await?;
        Ok(entries)
    }

    async fn list_dir_inner_split(
        &self,
        path: &str,
        show_hidden: bool,
        sort: SftpSort,
    ) -> anyhow::Result<(Vec<FileEntry>, Vec<FileEntry>)> {
        let listed = self
            .session
            .read_dir(path)
            .await
            .with_context(|| format!("Failed to list remote directory '{path}'"))?;

        let mut entries = Vec::new();
        let mut hidden = Vec::new();
        for (name, meta) in listed {
            if validate_single_entry_name(&name).is_err() {
                continue;
            }
            let is_hidden = name.starts_with('.');
            let is_symlink = meta.is_symlink();
            let full_path = join_remote_path(path, &name);

            let is_dir = if is_symlink {
                if !show_hidden && is_hidden {
                    false
                } else {
                    self.session
                        .metadata(&full_path)
                        .await
                        .map(|m| is_real_dir(&m))
                        .unwrap_or(false)
                }
            } else {
                is_real_dir(&meta)
            };

            let mode = meta.permissions.unwrap_or(0);
            let modified = meta.modified().ok().map(DateTime::from);

            let entry = FileEntry {
                name,
                path: full_path,
                is_dir,
                is_symlink,
                is_parent: false,
                is_hidden_summary: false,
                size: meta.len(),
                disk_usage: None,
                modified,
                mode,
                permissions: format_unix_mode(mode, is_dir, is_symlink),
            };
            if !show_hidden && is_hidden {
                hidden.push(entry);
            } else {
                entries.push(entry);
            }
        }

        if path != "/" {
            entries.push(FileEntry {
                name: "..".to_string(),
                path: parent_remote_path(path),
                is_dir: true,
                is_symlink: false,
                is_parent: true,
                is_hidden_summary: false,
                size: 0,
                disk_usage: Some(0),
                modified: None,
                mode: 0o755,
                permissions: "drwxr-xr-x".to_string(),
            });
        }

        sort_entries(&mut entries, sort);
        Ok((entries, hidden))
    }

    /// Returns the links left out because they lead back to a directory being copied.
    pub async fn upload(
        &self,
        items: &[FileEntry],
        remote_dir: &str,
        ctx: &TransferBatch,
    ) -> anyhow::Result<Vec<String>> {
        let copy = async {
            let (mut finder, found) = Finder::new();
            let find = async move {
                for item in items {
                    self.find_uploads(Path::new(&item.path), remote_dir, ctx, &mut finder)
                        .await?;
                }
                Ok(finder.done())
            };
            let (loops, dirs) =
                copy_files(
                    find,
                    found,
                    &ctx.writing,
                    |(from, to): (PathBuf, String)| async move {
                        self.upload_file(&from, &to, ctx).await
                    },
                )
                .await?;
            run_all(dirs.into_iter().map(|(dir, source)| async move {
                self.keep_remote_dates(&dir, &source).await;
            }))
            .await;
            Ok(loops)
        };
        self.until_lost(ctx.run(copy, count_local(items))).await
    }

    async fn find_uploads(
        &self,
        local_path: &Path,
        remote_dir: &str,
        ctx: &TransferBatch,
        finder: &mut Finder<(PathBuf, String), (String, std::fs::Metadata)>,
    ) -> anyhow::Result<()> {
        ctx.check_cancelled()?;
        let name = local_path
            .file_name()
            .and_then(|n| n.to_str())
            .context("Invalid local filename")?;
        let remote_dest = join_remote_path(remote_dir, name);

        match fs::metadata(local_path).await {
            Ok(meta) if meta.is_dir() => {
                self.find_uploads_in(local_path, &remote_dest, ctx, finder)
                    .await
            }
            // Without a size, copying it will tell what is wrong.
            meta => {
                let size = meta.map_or(UNKNOWN_SIZE, |m| m.len());
                finder
                    .file((local_path.to_path_buf(), remote_dest), size)
                    .await
            }
        }
    }

    /// Resolve symlinks at the destination, so that writing goes to the file behind the link
    /// instead of replacing the link.
    async fn resolve_dest(&self, path: &str) -> anyhow::Result<RemoteDest> {
        let mut dest = RemoteDest {
            path: path.to_string(),
            existing: remote_lstat(&self.session, path).await?,
        };
        if dest.existing.as_ref().is_some_and(|m| m.is_symlink()) {
            dest.path = self
                .session
                .canonicalize(path)
                .await
                .with_context(|| format!("Cannot resolve the remote symbolic link '{path}'"))?;
            dest.existing = remote_lstat(&self.session, &dest.path).await?;
        }
        if dest.existing.as_ref().is_some_and(is_real_dir) {
            bail!("Remote path '{}' is a directory", dest.path);
        }
        Ok(dest)
    }

    /// Create the staging file for `dest` in the same remote directory. A new file is created with
    /// `new_mode` (the server applies its umask); one that replaces an existing file stays private
    /// until [`Self::commit_staging`] copies the original permissions (when `preserve_existing` is true).
    async fn open_staging(
        &self,
        dest: &RemoteDest,
        kind: &str,
        new_mode: u32,
        preserve_existing: bool,
    ) -> anyhow::Result<(String, RemoteFile)> {
        let temp = remote_temp_path_for(&dest.path, kind);
        let mode = if preserve_existing && dest.existing.is_some() {
            0o600
        } else {
            new_mode & 0o777
        };
        let file = self
            .session
            .open_with(
                &temp,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                mode_attrs(mode),
            )
            .await
            .with_context(|| format!("Failed to create remote staging file '{temp}'"))?;
        Ok((temp, file))
    }

    /// Give a remote copy the dates of its local source, as far as the server allows it.
    async fn keep_remote_dates(&self, copy: &str, source: &std::fs::Metadata) {
        if let Some(dates) = dates_attrs(source) {
            let _ = self.session.set_metadata(copy, dates).await;
        }
    }

    /// Move a staging file into place, or remove it when `written` or any step fails. The
    /// destination is only touched once the staging file is complete. It gets the dates of the
    /// file it is a copy of, if any.
    async fn commit_staging(
        &self,
        dest: &RemoteDest,
        temp: &str,
        file: RemoteFile,
        written: anyhow::Result<()>,
        preserve_existing: bool,
        copy_of: Option<&std::fs::Metadata>,
    ) -> anyhow::Result<()> {
        let res = async {
            written?;
            if preserve_existing && let Some(existing) = &dest.existing {
                copy_remote_owner_and_mode(&file, existing)
                    .await
                    .with_context(|| {
                        format!(
                            "Failed to keep the permissions of '{}' (file left unchanged)",
                            dest.path
                        )
                    })?;
            }
            // Pending writes are only confirmed here.
            file.close()
                .await
                .with_context(|| format!("Failed to write remote staging file '{temp}'"))?;
            if let Some(source) = copy_of {
                self.keep_remote_dates(temp, source).await;
            }
            replace_remote_file_atomic(&self.session, temp, &dest.path).await
        }
        .await;
        if res.is_err() {
            let _ = self.session.remove_file(temp).await;
        }
        res
    }

    pub async fn upload_file(
        &self,
        local_path: &Path,
        remote_path: &str,
        ctx: &TransferBatch,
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
        let dest = self.resolve_dest(remote_path).await?;
        let new_mode = if ctx.preserve.permissions {
            local_mode(&meta)
        } else {
            0o666
        };
        let (temp_remote, remote_file) = self
            .open_staging(&dest, "ul", new_mode, ctx.preserve.permissions)
            .await?;
        let mut remote_file = remote_file.sharing(&ctx.writing);

        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut copy = ctx.start_file(file_name, total);

        let transfer_res: anyhow::Result<()> = async {
            loop {
                copy.check_cancelled()?;
                let n = local_file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                remote_file.write_all(&buf[..n]).await?;
                copy.advance(n);
            }
            if ctx.syncs_each_file() {
                remote_file.sync_all().await?;
            }
            Ok(())
        }
        .await;

        self.commit_staging(
            &dest,
            &temp_remote,
            remote_file,
            transfer_res,
            ctx.preserve.permissions,
            ctx.preserve.timestamps.then_some(&meta),
        )
        .await?;
        copy.done();
        Ok(())
    }

    /// Create `path` with the permissions of the directory it is copied from, minus the server's
    /// umask (when `source_mode` is `Some`). A directory that is already there keeps its own.
    async fn ensure_remote_dir(&self, path: &str, source_mode: Option<u32>) -> anyhow::Result<()> {
        if let Err(err) = self.session.create_dir(path).await {
            return match self.session.metadata(path).await {
                Ok(meta) if is_real_dir(&meta) => Ok(()),
                _ => {
                    Err(err).with_context(|| format!("Failed to create remote directory '{path}'"))
                }
            };
        }
        // `mkdir` has just applied the umask to 0777, so the result is the widest mode allowed.
        if let Some(source_mode) = source_mode
            && let Ok(meta) = self.session.metadata(path).await
            && let Some(created) = meta.permissions.map(|p| p & 0o7777)
        {
            let wanted = created & (source_mode | 0o7700);
            if wanted != created {
                ignore_unsupported(self.session.set_metadata(path, mode_attrs(wanted)).await)
                    .with_context(|| format!("Failed to set the permissions of '{path}'"))?;
            }
        }
        Ok(())
    }

    fn find_uploads_in<'a>(
        &'a self,
        local_dir: &'a Path,
        remote_dir: &'a str,
        ctx: &'a TransferBatch,
        finder: &'a mut Finder<(PathBuf, String), (String, std::fs::Metadata)>,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            ctx.check_cancelled()?;
            let real = fs::canonicalize(local_dir).await?;
            if !finder
                .walk
                .enter(&local_dir.to_string_lossy(), real.display().to_string())
            {
                return Ok(());
            }
            let source = fs::metadata(local_dir).await?;
            let source_mode = ctx.preserve.permissions.then(|| local_mode(&source));
            self.ensure_remote_dir(remote_dir, source_mode).await?;
            let mut entries = fs::read_dir(local_dir).await?;
            while let Some(entry) = entries.next_entry().await? {
                ctx.check_cancelled()?;
                let path = entry.path();
                let target = join_remote_path(remote_dir, &entry.file_name().to_string_lossy());
                match fs::metadata(&path).await {
                    Ok(meta) if meta.is_dir() => {
                        self.find_uploads_in(&path, &target, ctx, finder).await?;
                    }
                    meta => {
                        let size = meta.map_or(UNKNOWN_SIZE, |m| m.len());
                        finder.file((path, target), size).await?;
                    }
                }
            }
            if ctx.preserve.timestamps {
                finder.dirs.push((remote_dir.to_string(), source));
            }
            finder.walk.leave();
            Ok(())
        })
    }

    /// Returns the links left out because they lead back to a directory being copied.
    pub async fn download(
        &self,
        items: &[FileEntry],
        local_dir: &Path,
        ctx: &TransferBatch,
    ) -> anyhow::Result<Vec<String>> {
        let copy = async {
            let (mut finder, found) = Finder::new();
            let find = async move {
                for item in items {
                    self.find_downloads(item, local_dir, ctx, &mut finder)
                        .await?;
                }
                Ok(finder.done())
            };
            let (loops, dirs) =
                copy_files(
                    find,
                    found,
                    &ctx.reading,
                    |(from, to): (String, PathBuf)| async move {
                        self.download_file(&from, &to, ctx).await
                    },
                )
                .await?;
            for (dir, source) in &dirs {
                if let Ok(dir) = std::fs::File::open(dir) {
                    keep_local_date(&dir, Some(source));
                }
            }
            Ok(loops)
        };
        self.until_lost(ctx.run(copy, self.count_remote(items)))
            .await
    }

    /// Size of `items`, following links the way [`Self::download`] does.
    async fn count_remote(&self, items: &[FileEntry]) -> anyhow::Result<FileTotal> {
        let mut total = FileTotal::default();
        for item in items {
            if item.is_dir {
                let real = self.real_dir_path(item, None).await?;
                self.count_remote_dir(item, real, &mut TreeWalk::default(), &mut total)
                    .await?;
            } else {
                total.add(self.remote_file_size(item).await?);
            }
        }
        Ok(total)
    }

    fn count_remote_dir<'a>(
        &'a self,
        dir: &'a FileEntry,
        real: String,
        walk: &'a mut TreeWalk,
        total: &'a mut FileTotal,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            if !walk.enter(&dir.path, real.clone()) {
                return Ok(());
            }
            let entries = self.list_dir_inner(&dir.path, true, SftpSort::Name).await?;
            for entry in entries.iter().filter(|e| !e.is_parent) {
                if entry.is_dir {
                    let real = self.real_dir_path(entry, Some(&real)).await?;
                    self.count_remote_dir(entry, real, walk, total).await?;
                } else {
                    total.add(self.remote_file_size(entry).await?);
                }
            }
            walk.leave();
            Ok(())
        })
    }

    /// The entry of a symlink carries the size of the link, not of the file behind it.
    async fn remote_file_size(&self, entry: &FileEntry) -> anyhow::Result<u64> {
        if !entry.is_symlink {
            return Ok(entry.size);
        }
        Ok(self.session.metadata(&entry.path).await?.len())
    }

    async fn find_downloads(
        &self,
        remote_entry: &FileEntry,
        local_dir: &Path,
        ctx: &TransferBatch,
        finder: &mut Finder<(String, PathBuf), (PathBuf, FileAttributes)>,
    ) -> anyhow::Result<()> {
        ctx.check_cancelled()?;
        let safe_name = validate_single_entry_name(&remote_entry.name)?;
        let local_dest = local_dir.join(safe_name);
        if remote_entry.is_dir {
            let real = self.real_dir_path(remote_entry, None).await?;
            self.find_downloads_in(remote_entry, real, &local_dest, ctx, finder)
                .await
        } else {
            let size = listed_size(remote_entry);
            finder
                .file((remote_entry.path.clone(), local_dest), size)
                .await
        }
    }

    /// Path of a directory once every link is resolved. `real_parent` spares the round trip for a
    /// plain directory inside a directory already resolved.
    async fn real_dir_path(
        &self,
        entry: &FileEntry,
        real_parent: Option<&str>,
    ) -> anyhow::Result<String> {
        match real_parent {
            Some(parent) if !entry.is_symlink => Ok(join_remote_path(parent, &entry.name)),
            _ => self
                .session
                .canonicalize(&entry.path)
                .await
                .with_context(|| format!("Cannot resolve '{}'", entry.path)),
        }
    }

    pub async fn download_file(
        &self,
        remote_path: &str,
        local_path: &Path,
        ctx: &TransferBatch,
    ) -> anyhow::Result<()> {
        let (meta, remote_file) = tokio::join!(
            self.session.metadata(remote_path),
            self.session.open(remote_path)
        );
        let meta = meta.ok();
        let total = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let file_name = Path::new(remote_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(remote_path)
            .to_string();
        let remote_file = remote_file
            .with_context(|| format!("Failed to open remote file '{remote_path}'"))?
            .sharing(&ctx.reading);

        // Stream into a temp file in the same directory so a mid-transfer error or
        // cancellation leaves any existing local destination completely intact.
        let dest = fsutil::resolve_write_target(local_path)
            .with_context(|| format!("Failed to resolve {}", local_path.display()))?;
        let existing = fs::metadata(&dest).await.ok();
        if existing.as_ref().is_some_and(|m| m.is_dir()) {
            bail!("{} is a directory", dest.display());
        }
        let temp_local = local_temp_path_for(&dest);
        let mut open = fs::OpenOptions::new();
        open.write(true).create_new(true);
        #[cfg(unix)]
        open.mode(if !ctx.preserve.permissions {
            0o666
        } else {
            match &existing {
                Some(_) => 0o600,
                None => meta.as_ref().and_then(|m| m.permissions).unwrap_or(0o666) & 0o777,
            }
        });
        let mut local_file = open.open(&temp_local).await.with_context(|| {
            format!(
                "Failed to create local staging file {}",
                temp_local.display()
            )
        })?;
        let mut staging = LocalStaging(Some(temp_local.clone()));

        let mut copy = ctx.start_file(file_name, total);

        let transfer_res: anyhow::Result<()> = async {
            let mut blocks = remote_file.blocks(total);
            loop {
                copy.check_cancelled()?;
                let Some(block) = blocks.next().await? else {
                    break;
                };
                local_file.write_all(&block).await?;
                copy.advance(block.len());
            }
            local_file.flush().await?;
            if ctx.syncs_each_file() {
                local_file.sync_all().await?;
            }
            Ok(())
        }
        .await;

        let local_file = local_file.into_std().await;
        let transfer_res = transfer_res.and_then(|()| {
            if ctx.preserve.permissions
                && let Some(meta) = &existing
            {
                fsutil::copy_owner_and_mode(&local_file, meta).with_context(|| {
                    format!("Failed to keep the permissions of {}", dest.display())
                })
            } else {
                Ok(())
            }
        });
        if ctx.preserve.timestamps {
            keep_local_date(&local_file, meta.as_ref());
        }
        drop(local_file);
        // Closed without waiting for the answer: nothing depends on it.
        drop(remote_file);

        transfer_res?;
        fs::rename(&temp_local, &dest)
            .await
            .with_context(|| format!("Failed to finalize downloaded file {}", dest.display()))?;
        staging.0 = None;
        copy.done();
        Ok(())
    }

    fn find_downloads_in<'a>(
        &'a self,
        remote_dir: &'a FileEntry,
        real: String,
        local_dir: &'a Path,
        ctx: &'a TransferBatch,
        finder: &'a mut Finder<(String, PathBuf), (PathBuf, FileAttributes)>,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            ctx.check_cancelled()?;
            if !finder.walk.enter(&remote_dir.path, real.clone()) {
                return Ok(());
            }
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            // The entry of a symlink carries the mode of the link, not of the directory behind it.
            #[cfg(unix)]
            if ctx.preserve.permissions && !remote_dir.is_symlink && remote_dir.mode & 0o777 != 0 {
                builder.mode(remote_dir.mode & 0o777 | 0o700);
            }
            builder
                .create(local_dir)
                .await
                .with_context(|| format!("Failed to create directory {}", local_dir.display()))?;
            let (source, entries) = tokio::join!(
                async {
                    if ctx.preserve.timestamps {
                        self.session.metadata(&remote_dir.path).await.ok()
                    } else {
                        None
                    }
                },
                self.list_dir_inner(&remote_dir.path, true, SftpSort::Name)
            );
            for entry in entries? {
                if entry.is_parent {
                    continue;
                }
                ctx.check_cancelled()?;
                let safe_name = validate_single_entry_name(&entry.name)?;
                let local_child = local_dir.join(safe_name);
                if entry.is_dir {
                    let real = self.real_dir_path(&entry, Some(&real)).await?;
                    self.find_downloads_in(&entry, real, &local_child, ctx, finder)
                        .await?;
                } else {
                    let size = listed_size(&entry);
                    finder.file((entry.path, local_child), size).await?;
                }
            }
            if let Some(source) = source {
                finder.dirs.push((local_dir.to_path_buf(), source));
            }
            finder.walk.leave();
            Ok(())
        })
    }

    /// Copy or move `entries` directly from `src` remote session to `dst` remote session
    /// (supports both same-host dual-pane and cross-host A -> B server-to-server transfers).
    ///
    /// A move removes the originals once everything is copied: a transfer that fails or is
    /// cancelled leaves all of them.
    ///
    /// Returns the list of skipped symlink-loop paths (empty in normal transfers).
    pub async fn transfer_remote_to_remote(
        src: &Self,
        dst: &Self,
        entries: &[FileEntry],
        dest_dir: &str,
        move_items: bool,
        ctx: &TransferBatch,
    ) -> anyhow::Result<Vec<String>> {
        let same_host = src.id == dst.id || (!src.alias.is_empty() && src.alias == dst.alias);
        let dest_real = if same_host {
            dst.session.canonicalize(dest_dir).await.ok()
        } else {
            None
        };

        let copy = async {
            let (mut finder, found) = Finder::new();
            let find = async move {
                let mut copied = Vec::new();
                for entry in entries {
                    ctx.check_cancelled()?;
                    let safe_name = validate_single_entry_name(&entry.name)?;
                    let dest_path = join_remote_path(dest_dir, safe_name);

                    if same_host {
                        let src_real = src.session.canonicalize(&entry.path).await.ok();
                        if let (Some(sr), Some(dr)) = (&src_real, &dest_real) {
                            let sr_norm = sr.trim_end_matches('/');
                            let dr_norm = dr.trim_end_matches('/');
                            let src_parent = parent_remote_path(sr_norm);
                            if src_parent == dr_norm {
                                bail!("Source and destination are the same directory");
                            }
                            if entry.is_dir
                                && (dr_norm == sr_norm
                                    || dr_norm.starts_with(&format!("{sr_norm}/")))
                            {
                                bail!("Cannot transfer directory '{}' into itself", entry.name);
                            }
                        }
                    }

                    // Fast path: same-session Move into a non-existing target uses atomic SFTP rename.
                    if move_items
                        && src.id == dst.id
                        && remote_lstat(&dst.session, &dest_path).await?.is_none()
                        && dst.session.rename(&entry.path, &dest_path).await.is_ok()
                    {
                        ctx.file_done(entry.size);
                        continue;
                    }

                    if entry.is_dir {
                        let real = src.real_dir_path(entry, None).await?;
                        Self::find_copies_in(src, dst, entry, real, &dest_path, ctx, &mut finder)
                            .await?;
                    } else {
                        let size = listed_size(entry);
                        finder.file((entry.path.clone(), dest_path), size).await?;
                    }
                    copied.push(entry);
                }
                Ok((finder.done(), copied))
            };
            let ((loops, dirs), copied) = copy_files(
                find,
                found,
                &ctx.reading,
                |(from, to): (String, String)| async move {
                    Self::copy_file_between_remotes(src, dst, &from, &to, ctx).await
                },
            )
            .await?;
            // The content of a directory comes before it: it may not be reachable afterwards.
            run_all(dirs.into_iter().map(|(dir, attrs)| async move {
                let _ = dst.session.set_metadata(&dir, attrs).await;
            }))
            .await;
            Ok::<_, anyhow::Error>((loops, copied))
        };

        let (loops, copied) = ctx.run(copy, src.count_remote(entries)).await?;

        if move_items {
            for entry in copied {
                ctx.check_cancelled()?;
                src.remove(&entry.path).await.with_context(|| {
                    format!(
                        "Copied '{}', but failed to remove remote source",
                        entry.name
                    )
                })?;
            }
        }
        Ok(loops)
    }

    async fn copy_file_between_remotes(
        src: &Self,
        dst: &Self,
        src_path: &str,
        dst_path: &str,
        ctx: &TransferBatch,
    ) -> anyhow::Result<()> {
        let (meta, src_file, dest) = tokio::join!(
            src.session.metadata(src_path),
            src.session.open(src_path),
            dst.resolve_dest(dst_path)
        );
        let meta = meta.ok();
        let total = meta.as_ref().map(|m| m.len()).unwrap_or(0);
        let file_name = Path::new(src_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(src_path)
            .to_string();
        let src_file = src_file
            .with_context(|| format!("Failed to open source remote file '{src_path}'"))?
            .sharing(&ctx.reading);
        let dest = dest?;
        let new_mode = if ctx.preserve.permissions {
            meta.as_ref().and_then(|m| m.permissions).unwrap_or(0o666)
        } else {
            0o666
        };
        let (temp_remote, dst_file) = dst
            .open_staging(&dest, "r2r", new_mode, ctx.preserve.permissions)
            .await?;
        let mut dst_file = dst_file.sharing(&ctx.writing);

        let mut copy = ctx.start_file(file_name, total);

        let written: anyhow::Result<()> = async {
            let mut blocks = src_file.blocks(total);
            loop {
                copy.check_cancelled()?;
                let Some(block) = blocks.next().await? else {
                    break;
                };
                dst_file.write_all(&block).await?;
                copy.advance(block.len());
            }
            if ctx.moving {
                dst_file.sync_all().await?;
            }
            Ok(())
        }
        .await;
        drop(src_file);

        dst.commit_staging(
            &dest,
            &temp_remote,
            dst_file,
            written,
            ctx.preserve.permissions,
            None,
        )
        .await?;

        if ctx.preserve.timestamps
            && let Some(m) = &meta
            && let (Some(atime), Some(mtime)) = (m.atime, m.mtime)
        {
            let mut attrs = FileAttributes::empty();
            attrs.atime = Some(atime);
            attrs.mtime = Some(mtime);
            let _ = dst.session.set_metadata(&dest.path, attrs).await;
        }
        copy.done();
        Ok(())
    }

    fn find_copies_in<'a>(
        src: &'a Self,
        dst: &'a Self,
        src_dir: &'a FileEntry,
        real: String,
        dst_dir: &'a str,
        ctx: &'a TransferBatch,
        finder: &'a mut Finder<(String, String), (String, FileAttributes)>,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            ctx.check_cancelled()?;
            if !finder.walk.enter(&src_dir.path, real.clone()) {
                return Ok(());
            }
            let _ = dst.mkdir_inner(dst_dir).await;
            let src_meta = if ctx.preserve.permissions || ctx.preserve.timestamps {
                src.session.metadata(&src_dir.path).await.ok()
            } else {
                None
            };
            let entries = src
                .list_dir_inner(&src_dir.path, true, SftpSort::Name)
                .await?;
            for entry in entries {
                if entry.is_parent {
                    continue;
                }
                ctx.check_cancelled()?;
                let safe_name = validate_single_entry_name(&entry.name)?;
                let dst_child = join_remote_path(dst_dir, safe_name);
                if entry.is_dir {
                    let child_real = src.real_dir_path(&entry, Some(&real)).await?;
                    Self::find_copies_in(src, dst, &entry, child_real, &dst_child, ctx, finder)
                        .await?;
                } else {
                    let size = listed_size(&entry);
                    finder.file((entry.path, dst_child), size).await?;
                }
            }
            if let Some(m) = &src_meta {
                let mut attrs = FileAttributes::empty();
                let mut any = false;
                if ctx.preserve.permissions
                    && !src_dir.is_symlink
                    && let Some(perm) = m.permissions
                {
                    attrs.permissions = Some(perm & 0o777);
                    any = true;
                }
                if ctx.preserve.timestamps
                    && let (Some(atime), Some(mtime)) = (m.atime, m.mtime)
                {
                    attrs.atime = Some(atime);
                    attrs.mtime = Some(mtime);
                    any = true;
                }
                if any {
                    finder.dirs.push((dst_dir.to_string(), attrs));
                }
            }
            finder.walk.leave();
            Ok(())
        })
    }

    /// Read at most `max_bytes` from a remote file for instant preview (never downloads huge files).
    pub async fn read_preview(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, bool)> {
        self.until_lost(self.read_preview_inner(path, max_bytes))
            .await
    }

    async fn read_preview_inner(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, bool)> {
        let file = self
            .session
            .open(path)
            .await
            .with_context(|| format!("Failed to open remote file '{path}'"))?;
        // One more byte tells whether the file goes on.
        let mut out = file.read_at(0, max_bytes + 1).await?;
        let truncated = out.len() > max_bytes;
        out.truncate(max_bytes);
        let _ = file.close().await;
        Ok((out, truncated))
    }

    /// Read up to the last `max_bytes` of a remote file for Follow (`tail -f`) mode.
    /// Returns `(bytes, current_offset, from_tail)`.
    pub async fn read_tail_preview(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, u64, bool)> {
        self.until_lost(self.read_tail_preview_inner(path, max_bytes))
            .await
    }

    async fn read_tail_preview_inner(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> anyhow::Result<(Vec<u8>, u64, bool)> {
        let meta = self
            .session
            .metadata(path)
            .await
            .with_context(|| format!("Failed to stat remote file '{path}'"))?;
        let len = meta.size.unwrap_or(0);
        let max_u64 = max_bytes as u64;
        let (start, from_tail) = if len > max_u64 {
            (len - max_u64, true)
        } else {
            (0, false)
        };
        let file = self
            .session
            .open(path)
            .await
            .with_context(|| format!("Failed to open remote file '{path}'"))?;
        let mut out = file.read_at(start, max_bytes).await?;
        let _ = file.close().await;
        let new_offset = start + out.len() as u64;
        if from_tail && let Some(nl) = out.iter().position(|&b| b == b'\n') {
            out.drain(..=nl);
        }
        Ok((out, new_offset, from_tail))
    }

    /// Poll a remote file for appended bytes or truncation since `offset`.
    pub async fn read_follow_delta(
        &self,
        path: &str,
        offset: u64,
        max_bytes: usize,
    ) -> anyhow::Result<FollowDelta> {
        self.until_lost(self.read_follow_delta_inner(path, offset, max_bytes))
            .await
    }

    async fn read_follow_delta_inner(
        &self,
        path: &str,
        offset: u64,
        max_bytes: usize,
    ) -> anyhow::Result<FollowDelta> {
        let meta = self
            .session
            .metadata(path)
            .await
            .with_context(|| format!("Failed to stat remote file '{path}'"))?;
        let len = meta.size.unwrap_or(0);
        if len == offset {
            return Ok(FollowDelta::Unchanged);
        }
        if len < offset {
            let (bytes, new_offset, _) = self.read_tail_preview_inner(path, max_bytes).await?;
            return Ok(FollowDelta::Truncated { bytes, new_offset });
        }
        let file = self
            .session
            .open(path)
            .await
            .with_context(|| format!("Failed to open remote file '{path}'"))?;
        let to_read = (len - offset).min(max_bytes as u64) as usize;
        let out = file.read_at(offset, to_read).await?;
        let _ = file.close().await;
        let new_offset = offset + out.len() as u64;
        Ok(FollowDelta::Appended {
            bytes: out,
            new_offset,
        })
    }

    /// Read a remote file up to `max_bytes`, failing cleanly if it exceeds the limit.
    pub async fn read_file_limited(&self, path: &str, max_bytes: usize) -> anyhow::Result<Vec<u8>> {
        self.until_lost(self.read_file_limited_inner(path, max_bytes))
            .await
    }

    async fn read_file_limited_inner(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> anyhow::Result<Vec<u8>> {
        let meta = self
            .session
            .metadata(path)
            .await
            .with_context(|| format!("Failed to stat remote file '{path}'"))?;
        if let Some(sz) = meta.size
            && sz > max_bytes as u64
        {
            bail!(
                "'{path}' is too large ({} > {} limit)",
                format_size(sz),
                format_size(max_bytes as u64)
            );
        }
        let (bytes, truncated) = self.read_preview_inner(path, max_bytes).await?;
        if truncated {
            bail!(
                "'{path}' exceeds {} diff limit",
                format_size(max_bytes as u64)
            );
        }
        Ok(bytes)
    }

    pub async fn chmod(&self, path: &str, mode: u32) -> anyhow::Result<()> {
        self.until_lost(self.chmod_inner(path, mode)).await
    }

    async fn chmod_inner(&self, path: &str, mode: u32) -> anyhow::Result<()> {
        self.session
            .set_metadata(path, mode_attrs(mode))
            .await
            .with_context(|| format!("Failed to chmod '{path}' to {:04o}", mode & 0o7777))?;
        Ok(())
    }

    pub async fn mkdir(&self, path: &str) -> anyhow::Result<()> {
        self.until_lost(self.mkdir_inner(path)).await
    }

    async fn mkdir_inner(&self, path: &str) -> anyhow::Result<()> {
        self.session
            .create_dir(path)
            .await
            .with_context(|| format!("Failed to create remote directory '{path}'"))?;
        Ok(())
    }

    pub async fn create_empty_file(&self, path: &str) -> anyhow::Result<()> {
        self.until_lost(self.create_empty_file_inner(path)).await
    }

    async fn create_empty_file_inner(&self, path: &str) -> anyhow::Result<()> {
        if remote_lstat(&self.session, path).await?.is_some() {
            bail!("Remote path '{path}' already exists — press 'e' to edit it");
        }
        let file = self
            .session
            .open_with(
                path,
                OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                FileAttributes::empty(),
            )
            .await
            .with_context(|| format!("Failed to create remote file '{path}'"))?;
        file.close()
            .await
            .with_context(|| format!("Failed to create remote file '{path}'"))
    }

    pub async fn rename(&self, old_path: &str, new_path: &str) -> anyhow::Result<()> {
        self.until_lost(self.rename_inner(old_path, new_path)).await
    }

    async fn rename_inner(&self, old_path: &str, new_path: &str) -> anyhow::Result<()> {
        if old_path == new_path {
            return Ok(());
        }
        if remote_lstat(&self.session, new_path).await?.is_some() {
            bail!("'{new_path}' already exists");
        }
        self.session
            .rename(old_path, new_path)
            .await
            .with_context(|| format!("Failed to rename '{old_path}' to '{new_path}'"))?;
        Ok(())
    }

    /// Remove a file, a symbolic link (never what it points to) or a whole directory.
    ///
    /// The type is read here rather than taken from the caller: a listing reports a link to a
    /// directory as a directory, and recursing into it would empty the target.
    pub async fn remove(&self, path: &str) -> anyhow::Result<()> {
        self.until_lost(self.remove_inner(path)).await
    }

    async fn remove_inner(&self, path: &str) -> anyhow::Result<()> {
        let meta = remote_lstat(&self.session, path)
            .await?
            .with_context(|| format!("Remote path '{path}' no longer exists"))?;
        if is_real_dir(&meta) {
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
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let entries = self.list_dir_inner(path, true, SftpSort::Name).await?;
            for entry in entries {
                if entry.is_parent {
                    continue;
                }
                if entry.is_dir && !entry.is_symlink {
                    self.remove_dir_recursive(&entry.path).await?;
                } else {
                    self.session
                        .remove_file(&entry.path)
                        .await
                        .with_context(|| {
                            format!("Failed to remove remote file '{}'", entry.path)
                        })?;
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
        self.until_lost(self.read_for_edit_inner(path, max_bytes))
            .await
    }

    async fn read_for_edit_inner(
        &self,
        path: &str,
        max_bytes: usize,
    ) -> anyhow::Result<Option<Vec<u8>>> {
        match self.session.metadata(path).await {
            Ok(meta) => {
                if is_real_dir(&meta) {
                    bail!("Remote path '{path}' is a directory");
                }
                if meta.len() > max_bytes as u64 {
                    bail!(
                        "Remote file '{path}' is too large for built-in editor ({} bytes > {} bytes)",
                        meta.len(),
                        max_bytes
                    );
                }
                let bytes = self.read_bytes_inner(path).await?;
                Ok(Some(bytes))
            }
            Err(err) if is_no_such_file(&err) => {
                let parent = parent_remote_path(path);
                let parent_meta = self.session.metadata(&parent).await.with_context(|| {
                    format!("Remote parent directory '{parent}' does not exist or is inaccessible")
                })?;
                if !is_real_dir(&parent_meta) {
                    bail!("Remote parent '{parent}' is not a directory");
                }
                Ok(None)
            }
            // Not the same as "missing": treating it as a new file would overwrite it later.
            Err(err) => Err(err).with_context(|| format!("Cannot stat remote path '{path}'")),
        }
    }

    pub async fn read_bytes(&self, path: &str) -> anyhow::Result<Vec<u8>> {
        self.until_lost(self.read_bytes_inner(path)).await
    }

    async fn read_bytes_inner(&self, path: &str) -> anyhow::Result<Vec<u8>> {
        let read = async {
            let file = self.session.open(path).await?;
            let bytes = file.read_to_end().await?;
            let _ = file.close().await;
            Ok::<_, SftpError>(bytes)
        };
        read.await
            .with_context(|| format!("Failed to read remote file '{path}'"))
    }

    pub async fn write_bytes(&self, path: &str, data: &[u8]) -> anyhow::Result<()> {
        let dest = self.resolve_dest(path).await?;
        let (temp_remote, mut file) = self.open_staging(&dest, "ed", 0o666, true).await?;
        let written = file.write_all(data).await.map_err(anyhow::Error::from);
        self.commit_staging(&dest, &temp_remote, file, written, true, None)
            .await
    }

    /// Save an edited file, unless it no longer holds `baseline` (what the editor had loaded,
    /// `None` for a file that did not exist).
    ///
    /// Editing takes long enough for a laptop to sleep or change networks, and the text only
    /// exists here: when the connection is lost, a new one is opened for the save.
    pub async fn save_edit(
        &self,
        path: &str,
        data: &[u8],
        baseline: Option<&[u8]>,
        max_bytes: usize,
    ) -> anyhow::Result<EditSave> {
        let reopened;
        let client = match &self.origin {
            Some(origin) if !self.is_connected() => {
                (reopened, _) = Self::connect_with_control_path(
                    origin.config_path.as_deref(),
                    &origin.target,
                    origin.host_key_policy,
                    origin.control_path.as_deref(),
                )
                .await?;
                &reopened
            }
            _ => self,
        };
        client
            .until_lost(client.save_edit_inner(path, data, baseline, max_bytes))
            .await
    }

    async fn save_edit_inner(
        &self,
        path: &str,
        data: &[u8],
        baseline: Option<&[u8]>,
        max_bytes: usize,
    ) -> anyhow::Result<EditSave> {
        let current = self.read_for_edit_inner(path, max_bytes).await?;
        if current.as_deref() == Some(data) {
            return Ok(EditSave::Saved);
        }
        if current.as_deref() != baseline {
            return Ok(EditSave::Conflict(current));
        }
        self.write_bytes(path, data).await?;
        Ok(EditSave::Saved)
    }
}

/// Permission bits of a local file (typical defaults where the platform has none).
fn local_mode(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    if meta.is_dir() { 0o755 } else { 0o644 }
}

/// Size of `items`, following links the way [`RemoteSftpClient::upload`] does.
async fn count_local(items: &[FileEntry]) -> anyhow::Result<FileTotal> {
    let mut total = FileTotal::default();
    for item in items {
        if item.is_dir {
            count_local_dir(Path::new(&item.path), &mut TreeWalk::default(), &mut total).await?;
        } else {
            total.add(item.size);
        }
    }
    Ok(total)
}

fn count_local_dir<'a>(
    dir: &'a Path,
    walk: &'a mut TreeWalk,
    total: &'a mut FileTotal,
) -> Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
    Box::pin(async move {
        let real = fs::canonicalize(dir).await?;
        if !walk.enter(&dir.to_string_lossy(), real.display().to_string()) {
            return Ok(());
        }
        let mut entries = fs::read_dir(dir).await?;
        while let Some(entry) = entries.next_entry().await? {
            let path = entry.path();
            let meta = fs::metadata(&path).await?;
            if meta.is_dir() {
                count_local_dir(&path, walk, total).await?;
            } else {
                total.add(meta.len());
            }
        }
        walk.leave();
        Ok(())
    })
}

/// Average speed since `started`, and the time left when the `total` is known.
pub(super) fn compute_speed_eta(
    started: Instant,
    transferred: u64,
    total: Option<u64>,
) -> (f64, Option<u64>) {
    let elapsed = started.elapsed().as_secs_f64();
    if elapsed < 0.05 || transferred == 0 {
        return (0.0, None);
    }
    let speed = transferred as f64 / elapsed;
    let eta = total
        .filter(|_| speed > 1.0)
        .map(|total| (total.saturating_sub(transferred) as f64 / speed).ceil() as u64);
    (speed, eta)
}

/// Split path lists into safe command chunks so remote `du -sk` never exceeds `ARG_MAX`.
pub fn chunk_paths_for_du(paths: &[String]) -> Vec<Vec<String>> {
    const MAX_CHUNK_BYTES: usize = 16 * 1024;
    let mut chunks = Vec::new();
    let mut current = Vec::new();
    let mut current_bytes = 0usize;

    for path in paths {
        let quoted_len = crate::ssh::sh_quote(path).len() + 1;
        if !current.is_empty() && current_bytes + quoted_len > MAX_CHUNK_BYTES {
            chunks.push(std::mem::take(&mut current));
            current_bytes = 0;
        }
        current_bytes += quoted_len;
        current.push(path.clone());
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// How long a remote directory may take to be measured.
const DU_TIMEOUT: Duration = Duration::from_secs(300);
/// After this many directories that take longer, the others are left alone.
const DU_TIMEOUTS: usize = 3;
/// Said after each directory. No line of `du` is the same: a path never has two `/` in a row.
const DU_DONE: &str = "//";

/// Measure `paths` one after the other, in any login shell. A single `du` would count a file with
/// several links only in the first directory that has it, and skip a directory inside another one.
/// Once ethyr is gone, saying that a directory is done fails, which ends the loop.
fn du_command(paths: &[String]) -> String {
    let script = format!("for d do du -sk -- \"$d\" 2>/dev/null; echo {DU_DONE} || exit; done");
    let quoted: Vec<String> = paths.iter().map(|p| crate::ssh::sh_quote(p)).collect();
    format!(
        "sh -c {} sh {}",
        crate::ssh::sh_quote(&script),
        quoted.join(" ")
    )
}

/// Compute remote allocated disk usage in bytes via POSIX `du -sk` (1024-byte blocks × 1024).
/// Works identically across GNU/Linux, macOS, BSD, and BusyBox/Alpine.
///
/// `on_size` gets each directory as soon as it is measured, without a size when it cannot be:
/// what comes before an error is kept.
pub async fn remote_dir_sizes(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
    host_key_policy: HostKeyPolicy,
    shared: Option<&SharedConnection>,
    paths: &[String],
    on_size: impl FnMut(&str, Option<u64>),
) -> Result<(), String> {
    let command = |paths: &[String]| {
        let mut cmd = tokio::process::Command::new("ssh");
        if let Some(cfg) = config_path {
            cmd.arg("-F").arg(cfg);
        }
        ssh_target.apply_tokio_option(&mut cmd);
        cmd.args(crate::ssh::options::NO_FORWARDS);
        cmd.args(host_key_policy.ssh_args());
        cmd.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8"]);
        if let Some(shared) = shared {
            cmd.arg("-o")
                .arg("ControlMaster=auto")
                .arg("-o")
                .arg(format!("ControlPath={}", shared.socket().display()));
        }
        cmd.arg("--").arg(&ssh_target.dest).arg(du_command(paths));
        cmd
    };
    measure_dirs(command, DU_TIMEOUT, paths, on_size).await
}

async fn measure_dirs(
    command: impl Fn(&[String]) -> tokio::process::Command,
    timeout_dur: Duration,
    paths: &[String],
    mut on_size: impl FnMut(&str, Option<u64>),
) -> Result<(), String> {
    let mut too_long: Vec<String> = Vec::new();
    for chunk in chunk_paths_for_du(paths) {
        let mut rest = chunk.as_slice();
        while let Some(first) = rest.first() {
            let (mut done, mut size) = (0, None);
            let ended = crate::ssh::run_reading_lines(
                &mut command(rest),
                timeout_dur,
                1024 * 1024,
                64 * 1024,
                |line| {
                    let line = String::from_utf8_lossy(line);
                    if line == DU_DONE {
                        if let Some(path) = rest.get(done) {
                            on_size(path, size.take());
                        }
                        done += 1;
                    } else if size.is_none() {
                        size = parse_du_output(&line).first().map(|(_, bytes)| *bytes);
                    }
                },
            )
            .await;
            let slow = rest.get(done).unwrap_or(first);
            match ended {
                Ok(_) if done >= rest.len() => break,
                Ok(output) => {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    let first = stderr.lines().find(|l| !l.trim().is_empty());
                    return Err(first.unwrap_or("du failed").trim().to_string());
                }
                // Everything was measured, only the connection did not end.
                Err(crate::ssh::CappedCmdError::Timeout) if done >= rest.len() => break,
                Err(crate::ssh::CappedCmdError::Timeout) => {
                    on_size(slow, None);
                    too_long.push(slow.clone());
                    if too_long.len() == DU_TIMEOUTS {
                        return Err(format!("too long to count: {}…", too_long.join(", ")));
                    }
                    rest = &rest[done + 1..];
                }
                Err(err) => return Err(format!("ssh error: {err}")),
            }
        }
    }
    if too_long.is_empty() {
        Ok(())
    } else {
        Err(format!("too long to count: {}", too_long.join(", ")))
    }
}

/// Validate that an SFTP entry name is a single normal path component,
/// preventing path traversal (`..`, `/`, `\`, absolute paths, NUL) during downloads.
pub(crate) fn validate_single_entry_name(name: &str) -> anyhow::Result<&str> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        bail!("Refusing unsafe remote entry name '{name}'");
    }
    let mut comps = Path::new(name).components();
    match (comps.next(), comps.next()) {
        (Some(std::path::Component::Normal(_)), None) => Ok(name),
        _ => bail!("Refusing unsafe remote entry name '{name}'"),
    }
}

/// Parse POSIX `du -sk` output (`<KiB>\t<path>`) into `(path, bytes)` pairs.
pub fn parse_du_output(raw: &str) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let pair = if let Some((size_str, path)) = line.split_once('\t') {
            Some((size_str.trim(), path))
        } else {
            let trimmed = line.trim_start();
            let split = trimmed.find(|c: char| !c.is_ascii_digit());
            split.and_then(|idx| {
                let (num, rest) = trimmed.split_at(idx);
                let path = rest.trim_start();
                (!num.is_empty() && !path.is_empty()).then_some((num, path))
            })
        };
        let Some((size_str, path)) = pair else {
            continue;
        };
        if let Ok(kb) = size_str.parse::<u64>() {
            out.push((path.to_string(), kb.saturating_mul(1024)));
        }
    }
    out
}

#[cfg(all(test, unix))]
#[path = "client_tests.rs"]
mod tests;
