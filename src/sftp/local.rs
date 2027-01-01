use std::collections::{HashMap, HashSet, hash_map::Entry};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use anyhow::{Context, bail};
use chrono::DateTime;

use crate::config::expand_tilde;
use crate::fsutil::real_path;

use super::client::compute_speed_eta;
use super::{
    FileEntry, FileTotal, FollowDelta, PreserveAttrs, SftpSort, TransferDirection,
    TransferProgress, TransferSize, format_unix_mode, sort_entries,
};

/// Actual disk bytes allocated to a filesystem entry (`st_blocks * 512` on Unix,
/// matching `du`; falls back to apparent length on non-Unix platforms).
pub fn allocated_bytes(meta: &fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    {
        meta.len()
    }
}

#[cfg(test)]
pub fn list_dir(dir: &Path, show_hidden: bool, sort: SftpSort) -> anyhow::Result<Vec<FileEntry>> {
    let (entries, _) = list_dir_split(dir, show_hidden, sort)?;
    Ok(entries)
}

/// List `dir`, returning `(shown_entries, hidden_entries)`.
/// When `show_hidden` is true, `hidden_entries` is empty.
pub fn list_dir_split(
    dir: &Path,
    show_hidden: bool,
    sort: SftpSort,
) -> anyhow::Result<(Vec<FileEntry>, Vec<FileEntry>)> {
    let read_dir = fs::read_dir(dir)
        .with_context(|| format!("Failed to read local directory {}", dir.display()))?;

    let mut entries = Vec::new();
    let mut hidden = Vec::new();
    for item in read_dir.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        let is_hidden = name.starts_with('.');
        let path = item.path();
        let sym_meta = fs::symlink_metadata(&path).ok();
        let is_symlink = sym_meta
            .as_ref()
            .is_some_and(|m| m.file_type().is_symlink());
        let disk_usage = sym_meta.as_ref().map(allocated_bytes);

        // Avoid extra `stat()` calls for non-symlinks and for hidden symlinks (whose target is never followed for disk usage).
        let target_meta = if is_symlink && (show_hidden || !is_hidden) {
            fs::metadata(&path).ok()
        } else {
            None
        };
        let meta = if is_symlink {
            target_meta.as_ref().or(sym_meta.as_ref())
        } else {
            sym_meta.as_ref()
        };
        let is_dir = if is_symlink {
            target_meta.as_ref().is_some_and(|m| m.is_dir())
        } else {
            sym_meta.as_ref().is_some_and(|m| m.is_dir())
        };
        let size = meta.map(|m| m.len()).unwrap_or(0);
        let modified = meta.and_then(|m| m.modified().ok()).map(DateTime::from);

        #[cfg(unix)]
        let mode = {
            use std::os::unix::fs::PermissionsExt;
            meta.map(|m| m.permissions().mode()).unwrap_or(0)
        };
        #[cfg(not(unix))]
        let mode = if is_dir { 0o755 } else { 0o644 };

        let entry = FileEntry {
            name,
            path: path.to_string_lossy().to_string(),
            is_dir,
            is_symlink,
            is_parent: false,
            is_hidden_summary: false,
            size,
            disk_usage,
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

    if let Some(parent) = dir.parent() {
        entries.push(FileEntry {
            name: "..".to_string(),
            path: parent.to_string_lossy().to_string(),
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
    let canonical = real_path(&candidate)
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

/// Result of recursively measuring a local directory's allocated disk usage:
/// `total` is the directory's own disk usage, and `subdirs` holds pre-computed sizes
/// for shallow readable descendant directories so drilling down is instant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirSizeResult {
    pub total: u64,
    pub subdirs: Vec<(String, u64)>,
}

/// Subdirectories this deep or less get their own size; what is deeper is only counted in them.
const MAX_PRECACHE_DEPTH: usize = 3;
const MAX_PRECACHE_ENTRIES: usize = 512;

/// A directory whose size is known at the end of a [`DirScan`].
struct DirNode {
    path: PathBuf,
    parent: Option<usize>,
    depth: usize,
    bytes: u64,
    unread: Option<std::io::Error>,
}

/// What is known so far of a directory being measured.
#[derive(Default)]
struct DirTree {
    /// A parent always comes before its children.
    nodes: Vec<DirNode>,
    /// Directories found whose entries are not counted yet.
    left: usize,
    /// The node where each hard-linked file was counted, by `(dev, ino)`.
    counted_in: HashMap<(u64, u64), usize>,
    /// Nodes that hold another link to a file, with the node where that file was counted.
    other_links: HashSet<(usize, usize)>,
}

/// One of the directories of [`DirScans`], read by one or more workers.
struct DirScan {
    target: usize,
    tree: Mutex<DirTree>,
}

/// A directory to read, counted in `node`: its own, or its ancestor at `MAX_PRECACHE_DEPTH`.
struct DirJob {
    scan: Arc<DirScan>,
    path: PathBuf,
    node: usize,
    depth: usize,
}

/// The entries of one directory.
#[derive(Default)]
struct DirEntries {
    bytes: u64,
    subdirs: Vec<(PathBuf, u64)>,
    /// Files with several links, which may already be counted elsewhere.
    linked: Vec<((u64, u64), u64)>,
    unread: Option<std::io::Error>,
}

impl DirJob {
    /// Read the entries without holding any lock, `None` when cancelled.
    fn read(&self, cancel: &AtomicBool) -> Option<DirEntries> {
        let mut found = DirEntries::default();
        let entries = match fs::read_dir(&self.path) {
            Ok(entries) => entries,
            Err(err) => {
                found.unread = Some(err);
                return Some(found);
            }
        };
        for entry in entries.flatten() {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            // Relative to the open directory, and never through a symlink.
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let bytes = allocated_bytes(&meta);
            if meta.is_dir() {
                found.subdirs.push((entry.path(), bytes));
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() > 1 {
                    found.linked.push(((meta.dev(), meta.ino()), bytes));
                    continue;
                }
            }
            found.bytes = found.bytes.saturating_add(bytes);
        }
        Some(found)
    }

    /// Add the entries to the scan and their directories to `jobs`. Returns the result of the scan
    /// when this was its last directory.
    fn count(
        self,
        found: DirEntries,
        jobs: &mut Vec<DirJob>,
    ) -> Option<anyhow::Result<DirSizeResult>> {
        let mut guard = self.scan.tree.lock().expect("dir tree lock");
        let tree = &mut *guard;
        tree.left = tree.left + found.subdirs.len() - 1;

        let mut bytes = found.bytes;
        for (inode, size) in found.linked {
            match tree.counted_in.entry(inode) {
                Entry::Vacant(slot) => {
                    slot.insert(self.node);
                    bytes = bytes.saturating_add(size);
                }
                Entry::Occupied(slot) if *slot.get() != self.node => {
                    tree.other_links.insert((self.node, *slot.get()));
                }
                Entry::Occupied(_) => {}
            }
        }
        for (path, size) in found.subdirs {
            let (mut node, mut depth) = (self.node, self.depth);
            if depth < MAX_PRECACHE_DEPTH {
                depth += 1;
                node = tree.nodes.len();
                tree.nodes.push(DirNode {
                    path: path.clone(),
                    parent: Some(self.node),
                    depth,
                    bytes: size,
                    unread: None,
                });
            } else {
                bytes = bytes.saturating_add(size);
            }
            jobs.push(DirJob {
                scan: Arc::clone(&self.scan),
                path,
                node,
                depth,
            });
        }
        let node = &mut tree.nodes[self.node];
        node.bytes = node.bytes.saturating_add(bytes);
        if found.unread.is_some() && node.path == self.path {
            node.unread = found.unread;
        }
        (tree.left == 0).then(|| std::mem::take(tree).into_result())
    }
}

impl DirTree {
    fn into_result(self) -> anyhow::Result<DirSizeResult> {
        let mut nodes = self.nodes;
        if let Some(err) = nodes[0].unread.take() {
            return Err(err)
                .with_context(|| format!("Failed to read directory {}", nodes[0].path.display()));
        }

        // A directory that holds only another link to a file counted outside of it is bigger on its
        // own than its share of the scan.
        let mut complete = vec![true; nodes.len()];
        let parents = |from: usize| std::iter::successors(Some(from), |&i| nodes[i].parent);
        for (at, counted_in) in self.other_links {
            for dir in parents(at).take_while(|dir| parents(counted_in).all(|i| i != *dir)) {
                complete[dir] = false;
            }
        }

        for i in (1..nodes.len()).rev() {
            let bytes = nodes[i].bytes;
            if let Some(parent) = nodes[i].parent {
                nodes[parent].bytes = nodes[parent].bytes.saturating_add(bytes);
            }
        }

        let total = nodes[0].bytes;
        let mut cached: Vec<DirNode> = nodes
            .into_iter()
            .zip(complete)
            .skip(1)
            .filter(|(node, complete)| *complete && node.unread.is_none())
            .map(|(node, _)| node)
            .collect();
        // Keep shallowest directories first, then the largest.
        cached.sort_by(|a, b| (a.depth, b.bytes, &a.path).cmp(&(b.depth, a.bytes, &b.path)));
        cached.truncate(MAX_PRECACHE_ENTRIES);
        let subdirs = cached
            .into_iter()
            .map(|node| (node.path.to_string_lossy().into_owned(), node.bytes))
            .collect();
        Ok(DirSizeResult { total, subdirs })
    }
}

/// Measures local directories with any number of workers, each calling [`DirScans::work`]. A
/// worker measures one directory after the other; when none is left to start, it helps the others
/// finish theirs.
///
/// Sizes match `du`: allocated blocks (`st_blocks * 512` on Unix, the length elsewhere) of files and
/// directories, symlinks never followed, files with several hard links counted once.
pub struct DirScans {
    targets: Vec<String>,
    queue: Mutex<ScanQueue>,
    ready: Condvar,
    /// Workers waiting for something to read.
    idle: AtomicUsize,
}

#[derive(Default)]
struct ScanQueue {
    next_target: usize,
    /// Directories given away to the workers that have nothing left.
    shared: Vec<DirJob>,
    /// Workers that may still find directories to share.
    busy: usize,
}

enum ScanWork {
    Target(usize),
    Shared(DirJob),
}

impl DirScans {
    pub fn new(targets: Vec<String>) -> Self {
        Self {
            targets,
            queue: Mutex::default(),
            ready: Condvar::new(),
            idle: AtomicUsize::new(0),
        }
    }

    /// Measure until nothing is left or `cancel` is set. `on_size` gets each directory as soon as it
    /// is known, on the worker that finished it; cancelled ones are not reported.
    pub fn work(&self, cancel: &AtomicBool, on_size: impl Fn(&str, anyhow::Result<DirSizeResult>)) {
        let mut jobs = Vec::new();
        while let Some(work) = self.next_work(cancel) {
            match work {
                ScanWork::Shared(job) => jobs.push(job),
                ScanWork::Target(target) => match self.start(target) {
                    Ok(Ok(job)) => jobs.push(job),
                    Ok(Err(size)) => on_size(&self.targets[target], Ok(size)),
                    Err(err) => on_size(&self.targets[target], Err(err)),
                },
            }
            while let Some(job) = jobs.pop() {
                let Some(found) = job.read(cancel) else {
                    jobs.clear();
                    break;
                };
                let target = job.scan.target;
                if let Some(result) = job.count(found, &mut jobs) {
                    on_size(&self.targets[target], result);
                }
                self.share(&mut jobs);
            }
            let mut queue = self.queue.lock().expect("scan queue lock");
            queue.busy -= 1;
            if queue.busy == 0 {
                self.ready.notify_all();
            }
        }
    }

    /// Wait for something to do, `None` when everything is measured or cancelled.
    fn next_work(&self, cancel: &AtomicBool) -> Option<ScanWork> {
        let mut queue = self.queue.lock().expect("scan queue lock");
        loop {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let work = if queue.next_target < self.targets.len() {
                queue.next_target += 1;
                Some(ScanWork::Target(queue.next_target - 1))
            } else {
                queue.shared.pop().map(ScanWork::Shared)
            };
            if work.is_some() {
                queue.busy += 1;
                return work;
            }
            if queue.busy == 0 {
                return None;
            }
            // A cancelled scan also ends here: the last busy worker wakes the others.
            self.idle.fetch_add(1, Ordering::Relaxed);
            queue = self.ready.wait(queue).expect("scan queue lock");
            self.idle.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// The first directory to read of a target, or the size of one that is not a directory.
    fn start(&self, target: usize) -> anyhow::Result<Result<DirJob, DirSizeResult>> {
        let path = PathBuf::from(&self.targets[target]);
        let meta = fs::symlink_metadata(&path)
            .with_context(|| format!("Failed to inspect {}", path.display()))?;
        let bytes = allocated_bytes(&meta);
        if !meta.is_dir() {
            return Ok(Err(DirSizeResult {
                total: bytes,
                subdirs: Vec::new(),
            }));
        }
        let root = DirNode {
            path: path.clone(),
            parent: None,
            depth: 0,
            bytes,
            unread: None,
        };
        let tree = DirTree {
            nodes: vec![root],
            left: 1,
            ..DirTree::default()
        };
        Ok(Ok(DirJob {
            scan: Arc::new(DirScan {
                target,
                tree: Mutex::new(tree),
            }),
            path,
            node: 0,
            depth: 0,
        }))
    }

    /// Give half of the directories to read, the oldest ones, to workers that have none.
    fn share(&self, jobs: &mut Vec<DirJob>) {
        if jobs.len() < 2 || self.idle.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut queue = self.queue.lock().expect("scan queue lock");
        queue.shared.extend(jobs.drain(..jobs.len() / 2));
        drop(queue);
        self.ready.notify_all();
    }
}

/// Measure one directory, with several workers.
#[cfg(test)]
pub fn dir_size_with_subdirs(path: &Path, cancel: &AtomicBool) -> anyhow::Result<DirSizeResult> {
    measure_with(path, cancel, 4)
}

/// Measure one directory from start to end, with a single worker.
#[cfg(test)]
pub fn dir_size(path: &Path, cancel: &AtomicBool) -> anyhow::Result<u64> {
    measure_with(path, cancel, 1).map(|res| res.total)
}

#[cfg(test)]
fn measure_with(path: &Path, cancel: &AtomicBool, workers: usize) -> anyhow::Result<DirSizeResult> {
    let scans = DirScans::new(vec![path.to_string_lossy().into_owned()]);
    let result = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| scans.work(cancel, |_, res| *result.lock().unwrap() = Some(res)));
        }
    });
    let result = result.into_inner().unwrap();
    result.unwrap_or_else(|| bail!("Directory size calculation cancelled"))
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
/// Files smaller than this are copied concurrently on a local worker pool; larger files stream
/// sequentially with a 256 KiB buffer to keep disk throughput steady and Ctrl+X responsive, and
/// keep their holes.
const LOCAL_SMALL_FILE_BYTES: u64 = 1024 * 1024;
const LOCAL_COPY_BUF_BYTES: usize = 256 * 1024;
const MAX_LOCAL_COPY_WORKERS: usize = 8;

enum LocalCopyTask {
    File {
        src: PathBuf,
        dst: PathBuf,
        display_name: String,
        size: u64,
        meta: fs::Metadata,
    },
    Symlink {
        src: PathBuf,
        dst: PathBuf,
        display_name: String,
    },
}

struct DirFinish {
    dst: PathBuf,
    meta: fs::Metadata,
}

#[derive(Default)]
struct LocalCopyPlan {
    small_tasks: Vec<LocalCopyTask>,
    large_files: Vec<LocalCopyTask>,
    dirs: Vec<DirFinish>,
    total: FileTotal,
}

/// Copy local files and/or directories into `dest_dir`, optionally preserving permissions and timestamps.
/// Uses atomic temporary-file writes for regular files, copies small files in parallel, and supports
/// cancellation & live progress.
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
    let mut roots = Vec::with_capacity(items.len());
    for item in items {
        let safe_name = validate_single_name(&item.name)?;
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
        roots.push((src, dest_dir.join(safe_name), item.name.clone()));
    }

    let started = Instant::now();
    execute_local_copy_roots(
        &roots,
        direction,
        preserve,
        started,
        cancel,
        &mut on_progress,
    )?;
    Ok(Vec::new())
}

fn execute_local_copy_roots(
    roots: &[(PathBuf, PathBuf, String)],
    direction: TransferDirection,
    preserve: PreserveAttrs,
    started: Instant,
    cancel: &AtomicBool,
    on_progress: &mut impl FnMut(TransferProgress),
) -> anyhow::Result<()> {
    // Phase 1: read the whole source (directories, file/symlink tasks, total). Nothing is written
    // until this has worked.
    let mut plan = LocalCopyPlan::default();
    for (src, dst, display_name) in roots {
        collect_copy_plan(src, dst, display_name, &mut plan, cancel)?;
    }
    for dir in &plan.dirs {
        if cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
        create_copied_dir(dir, preserve)?;
    }

    let total = plan.total;
    let copied_bytes = AtomicU64::new(0);
    let copied_files = AtomicUsize::new(0);
    let last_emit = Mutex::new(Instant::now() - Duration::from_secs(1));
    let abort = AtomicBool::new(false);
    let first_err: Mutex<Option<anyhow::Error>> = Mutex::new(None);

    let make_progress = |name: &str, file_done: u64, file_size: u64| {
        let copied = FileTotal {
            files: copied_files.load(Ordering::Relaxed),
            bytes: copied_bytes.load(Ordering::Relaxed),
        };
        let (bytes_per_sec, eta_secs) = compute_speed_eta(started, copied.bytes, Some(total.bytes));
        TransferProgress {
            direction,
            file_name: name.to_string(),
            transferred: file_done,
            total: file_size,
            copied,
            size: TransferSize::Known(total),
            bytes_per_sec,
            eta_secs,
        }
    };

    // Phase 2a: copy small files and symlinks in parallel.
    if !plan.small_tasks.is_empty() {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, MAX_LOCAL_COPY_WORKERS)
            .min(plan.small_tasks.len());
        let next_idx = AtomicUsize::new(0);
        let (tx, rx) = mpsc::channel::<TransferProgress>();

        std::thread::scope(|scope| {
            for _ in 0..workers {
                let tx = tx.clone();
                let small_tasks = &plan.small_tasks;
                let next_idx = &next_idx;
                let copied_bytes = &copied_bytes;
                let copied_files = &copied_files;
                let last_emit = &last_emit;
                let abort = &abort;
                let first_err = &first_err;
                scope.spawn(move || {
                    loop {
                        if cancel.load(Ordering::Relaxed) || abort.load(Ordering::Relaxed) {
                            break;
                        }
                        let idx = next_idx.fetch_add(1, Ordering::Relaxed);
                        let Some(task) = small_tasks.get(idx) else {
                            break;
                        };
                        let res = match task {
                            LocalCopyTask::Symlink {
                                src,
                                dst,
                                display_name,
                            } => {
                                copy_symlink_task(src, dst).map(|()| (display_name.as_str(), 0u64))
                            }
                            LocalCopyTask::File {
                                src,
                                dst,
                                display_name,
                                size,
                                meta,
                            } => copy_small_file_atomic(src, dst, meta, preserve)
                                .map(|written| (display_name.as_str(), written.max(*size))),
                        };
                        match res {
                            Ok((name, size)) => {
                                copied_bytes.fetch_add(size, Ordering::Relaxed);
                                let done_files = copied_files.fetch_add(1, Ordering::Release) + 1;
                                let should_emit = {
                                    let mut guard = last_emit.lock().expect("last_emit lock");
                                    if guard.elapsed() >= Duration::from_millis(60)
                                        || done_files >= total.files
                                    {
                                        *guard = Instant::now();
                                        true
                                    } else {
                                        false
                                    }
                                };
                                if should_emit {
                                    let _ = tx.send(make_progress(name, size, size));
                                }
                            }
                            Err(err) => {
                                abort.store(true, Ordering::Relaxed);
                                let mut slot = first_err.lock().expect("first_err lock");
                                if slot.is_none() {
                                    *slot = Some(err);
                                }
                                break;
                            }
                        }
                    }
                });
            }
            drop(tx);
            for prog in rx {
                on_progress(prog);
            }
        });

        if let Some(err) = first_err.into_inner().expect("first_err lock") {
            return Err(err);
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("Transfer cancelled");
        }
    }

    // Phase 2b: stream large files sequentially with a 256 KiB buffer for steady throughput
    // and immediate mid-file progress & Ctrl+X cancellation.
    if !plan.large_files.is_empty() {
        let mut buf = vec![0u8; LOCAL_COPY_BUF_BYTES];
        for task in &plan.large_files {
            if cancel.load(Ordering::Relaxed) {
                bail!("Transfer cancelled");
            }
            if let LocalCopyTask::File {
                src,
                dst,
                display_name,
                size,
                meta,
            } = task
            {
                copy_large_file_atomic(
                    src,
                    dst,
                    display_name,
                    *size,
                    meta,
                    preserve,
                    &mut buf,
                    &copied_bytes,
                    &copied_files,
                    &last_emit,
                    cancel,
                    &make_progress,
                    on_progress,
                )?;
            }
        }
    }

    // Phase 3: apply directory permissions & timestamps deepest-first so read-only dirs and
    // parent mtimes are never clobbered by child writes.
    for dir in plan.dirs.iter().rev() {
        if preserve.permissions {
            let _ = fs::set_permissions(&dir.dst, dir.meta.permissions());
        }
        if preserve.timestamps
            && let Ok(mtime) = dir.meta.modified()
            && let Ok(dir_handle) = File::open(&dir.dst)
        {
            let _ = dir_handle.set_modified(mtime);
        }
    }

    Ok(())
}

/// Create a destination directory, closed from the start to those who cannot open the source: a
/// copy that stops halfway leaves it as it is. Its final permissions come last, they may not
/// allow writing.
fn create_copied_dir(dir: &DirFinish, preserve: PreserveAttrs) -> anyhow::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    if preserve.permissions {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        builder.mode((dir.meta.permissions().mode() & 0o777) | 0o700);
    }
    #[cfg(not(unix))]
    let _ = preserve;
    builder
        .create(&dir.dst)
        .with_context(|| format!("Failed to create directory {}", dir.dst.display()))
}

fn collect_copy_plan(
    src: &Path,
    dst: &Path,
    display_name: &str,
    plan: &mut LocalCopyPlan,
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        bail!("Transfer cancelled");
    }
    let sym_meta = fs::symlink_metadata(src)
        .with_context(|| format!("Failed to read metadata for {}", src.display()))?;

    if sym_meta.file_type().is_symlink() {
        plan.total.add(0);
        plan.small_tasks.push(LocalCopyTask::Symlink {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            display_name: display_name.to_string(),
        });
        return Ok(());
    }

    if sym_meta.is_dir() {
        plan.dirs.push(DirFinish {
            dst: dst.to_path_buf(),
            meta: sym_meta,
        });
        // An entry that cannot be read must stop everything: a move then removes the source.
        let mut children: Vec<std::ffi::OsString> = fs::read_dir(src)
            .and_then(|entries| entries.map(|e| e.map(|e| e.file_name())).collect())
            .with_context(|| format!("Failed to read directory {}", src.display()))?;
        children.sort();
        for name in children {
            let rel_name = format!("{display_name}/{}", name.to_string_lossy());
            collect_copy_plan(&src.join(&name), &dst.join(&name), &rel_name, plan, cancel)?;
        }
        return Ok(());
    }

    let size = sym_meta.len();
    plan.total.add(size);
    let task = LocalCopyTask::File {
        src: src.to_path_buf(),
        dst: dst.to_path_buf(),
        display_name: display_name.to_string(),
        size,
        meta: sym_meta,
    };
    if size < LOCAL_SMALL_FILE_BYTES {
        plan.small_tasks.push(task);
    } else {
        plan.large_files.push(task);
    }
    Ok(())
}

#[cfg(not(unix))]
fn copy_symlink_task(_src: &Path, _dst: &Path) -> anyhow::Result<()> {
    bail!("Copying symlinks is not supported on this platform")
}

#[cfg(unix)]
fn copy_symlink_task(src: &Path, dst: &Path) -> anyhow::Result<()> {
    let target =
        fs::read_link(src).with_context(|| format!("Failed to read symlink {}", src.display()))?;
    if let Ok(dst_meta) = fs::symlink_metadata(dst) {
        if dst_meta.is_dir() && !dst_meta.file_type().is_symlink() {
            fs::remove_dir_all(dst)?;
        } else {
            fs::remove_file(dst)?;
        }
    }
    std::os::unix::fs::symlink(&target, dst)
        .with_context(|| format!("Failed to create symlink {}", dst.display()))
}

fn copy_small_file_atomic(
    src: &Path,
    dst: &Path,
    sym_meta: &fs::Metadata,
    preserve: PreserveAttrs,
) -> anyhow::Result<u64> {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let seq = COPY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".ethyr-copy-{}-{seq}.tmp", std::process::id()));

    let result = (|| -> anyhow::Result<u64> {
        let mut reader =
            File::open(src).with_context(|| format!("Failed to open {}", src.display()))?;
        let mut writer = File::create(&tmp_path)
            .with_context(|| format!("Failed to create temp file {}", tmp_path.display()))?;
        // `std::io::copy` between two `File`s uses kernel `copy_file_range` / reflink when available.
        let written = std::io::copy(&mut reader, &mut writer)
            .with_context(|| format!("Failed to copy {} -> {}", src.display(), dst.display()))?;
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
        Ok(written)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

/// The next part of `file` that holds data from `from` on, as its start and end. `None` when the
/// rest is a hole. Everything is data where the filesystem cannot tell.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn next_data(file: &File, from: u64) -> Option<(u64, u64)> {
    use rustix::fs::{SeekFrom, seek};

    let start = match seek(file, SeekFrom::Data(from)) {
        Ok(start) => start,
        Err(rustix::io::Errno::NXIO) => return None,
        Err(_) => return Some((from, u64::MAX)),
    };
    let end = seek(file, SeekFrom::Hole(start)).ok();
    Some((start, end.filter(|&end| end > start).unwrap_or(u64::MAX)))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn next_data(_file: &File, from: u64) -> Option<(u64, u64)> {
    Some((from, u64::MAX))
}

#[allow(clippy::too_many_arguments)]
fn copy_large_file_atomic(
    src: &Path,
    dst: &Path,
    display_name: &str,
    file_size: u64,
    sym_meta: &fs::Metadata,
    preserve: PreserveAttrs,
    buf: &mut [u8],
    copied_bytes: &AtomicU64,
    copied_files: &AtomicUsize,
    last_emit: &Mutex<Instant>,
    cancel: &AtomicBool,
    make_progress: &impl Fn(&str, u64, u64) -> TransferProgress,
    on_progress: &mut impl FnMut(TransferProgress),
) -> anyhow::Result<()> {
    let parent = dst.parent().unwrap_or_else(|| Path::new("."));
    let seq = COPY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".ethyr-copy-{}-{seq}.tmp", std::process::id()));

    let result = (|| -> anyhow::Result<()> {
        let mut reader =
            File::open(src).with_context(|| format!("Failed to open {}", src.display()))?;
        let mut writer = File::create(&tmp_path)
            .with_context(|| format!("Failed to create temp file {}", tmp_path.display()))?;
        let mut file_done = 0u64;
        // A file that takes less room than its length has holes: only its data is copied.
        let sparse = allocated_bytes(sym_meta) < file_size;
        let mut data_end = if sparse { 0 } else { u64::MAX };

        loop {
            if cancel.load(Ordering::Relaxed) {
                bail!("Transfer cancelled");
            }
            if file_done >= data_end {
                // Read before looking for data: what is added to the file later is not a hole.
                let len = reader.metadata()?.len();
                let data = next_data(&reader, file_done);
                let (start, end) = data.unwrap_or((len.max(file_done), u64::MAX));
                copied_bytes.fetch_add(start - file_done, Ordering::Relaxed);
                (file_done, data_end) = (start, end);
                if data.is_none() {
                    break;
                }
                reader.seek(SeekFrom::Start(start))?;
                writer.seek(SeekFrom::Start(start))?;
            }
            let room = buf
                .len()
                .min((data_end - file_done).try_into().unwrap_or(usize::MAX));
            let n = reader
                .read(&mut buf[..room])
                .with_context(|| format!("Failed to read {}", src.display()))?;
            if n == 0 {
                break;
            }
            writer
                .write_all(&buf[..n])
                .with_context(|| format!("Failed to write {}", dst.display()))?;
            file_done += n as u64;
            copied_bytes.fetch_add(n as u64, Ordering::Relaxed);

            let should_emit = {
                let mut guard = last_emit.lock().expect("last_emit lock");
                if guard.elapsed() >= Duration::from_millis(60) {
                    *guard = Instant::now();
                    true
                } else {
                    false
                }
            };
            if should_emit {
                on_progress(make_progress(display_name, file_done, file_size));
            }
        }
        if sparse {
            // Nothing was written for a hole at the end.
            writer.set_len(file_done)?;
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

    copied_files.fetch_add(1, Ordering::Relaxed);
    on_progress(make_progress(display_name, file_size, file_size));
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
                // copy atomically first (with parallel small-file workers), then remove source on success.
                let fallback = [(src.clone(), dst, item.name.clone())];
                execute_local_copy_roots(
                    &fallback,
                    direction,
                    preserve,
                    started,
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
        assert_eq!(resolved, real_path(&sub).unwrap());
        assert!(!resolved.to_string_lossy().starts_with(r"\\?\"));

        let parent = resolve_dir(&sub, "..").unwrap();
        assert_eq!(parent, real_path(dir.path()).unwrap());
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

        // Directory size sums allocated disk blocks matching `du` (dir + nested files).
        let sub = root.path().join("nested");
        fs::create_dir(&sub).unwrap();
        let a = sub.join("a.bin");
        let b = sub.join("b.bin");
        fs::write(&a, vec![0u8; 100]).unwrap();
        fs::write(&b, vec![0u8; 250]).unwrap();
        let expected = allocated_bytes(&fs::symlink_metadata(&sub).unwrap())
            + allocated_bytes(&fs::symlink_metadata(&a).unwrap())
            + allocated_bytes(&fs::symlink_metadata(&b).unwrap());
        let cancel = AtomicBool::new(false);
        assert_eq!(dir_size(&sub, &cancel).unwrap(), expected);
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

    #[cfg(unix)]
    #[test]
    fn dir_size_matches_du_sk_with_nested_hardlinks_symlinks_and_sparse_files() {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        let nested = tree.join("child/grandchild");
        fs::create_dir_all(&nested).unwrap();

        // Real files in parent and nested children.
        let big = nested.join("payload.bin");
        fs::write(&big, vec![0xABu8; 64 * 1024]).unwrap();
        fs::write(tree.join("child/note.txt"), vec![0xCDu8; 8 * 1024]).unwrap();
        // Hidden file inside directory counts toward directory disk usage.
        fs::write(tree.join(".hidden.dat"), vec![0xEFu8; 16 * 1024]).unwrap();

        // Hardlink to `big` inside the same directory tree must be counted only once.
        let hard = tree.join("payload_hardlink.bin");
        fs::hard_link(&big, &hard).unwrap();

        // Symlink inside pointing to sibling dir & external dir must never be followed.
        let external = root.path().join("external");
        fs::create_dir(&external).unwrap();
        fs::write(external.join("huge.bin"), vec![0x11u8; 256 * 1024]).unwrap();
        std::os::unix::fs::symlink(&external, tree.join("link_external")).unwrap();
        std::os::unix::fs::symlink(&nested, tree.join("link_nested")).unwrap();

        // 10 MiB sparse file occupies 0 disk blocks.
        let sparse = tree.join("sparse.img");
        let f = File::create(&sparse).unwrap();
        f.set_len(10 * 1024 * 1024).unwrap();
        drop(f);

        let cancel = AtomicBool::new(false);
        let measured = dir_size(&tree, &cancel).unwrap();

        // Top-level symlink to a huge directory must NOT follow the symlink.
        let top_link = root.path().join("top_link");
        std::os::unix::fs::symlink(&external, &top_link).unwrap();
        let link_size = dir_size(&top_link, &cancel).unwrap();
        assert!(
            link_size < 16 * 1024,
            "top-level symlink must not count target dir, got {link_size}"
        );

        // Compare directly against POSIX `du -sk`.
        let du_out = std::process::Command::new("du")
            .args(["-sk", "--"])
            .arg(&tree)
            .output()
            .expect("du -sk available on unix");
        assert!(du_out.status.success());
        let parsed =
            super::super::client::parse_du_output(&String::from_utf8_lossy(&du_out.stdout));
        assert_eq!(parsed.len(), 1);
        assert_eq!(
            measured, parsed[0].1,
            "dir_size ({measured}) must match `du -sk * 1024` ({})",
            parsed[0].1
        );
        assert!(
            measured < 512 * 1024,
            "sparse file and symlinks must not inflate disk usage, got {measured}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn subdirs_of_a_scan_have_the_size_they_have_on_their_own() {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("backups");
        for dir in ["snap1/a/b/c/d", "snap2/a", "within/x", "within/y", "plain"] {
            fs::create_dir_all(tree.join(dir)).unwrap();
        }
        let write = |path: &str| fs::write(tree.join(path), vec![1u8; 256 * 1024]).unwrap();
        let link = |from: &str, to: &str| fs::hard_link(tree.join(from), tree.join(to)).unwrap();
        // Shared by two snapshots, in one of them deeper than what is kept of a scan.
        write("snap1/a/b/c/d/f");
        link("snap1/a/b/c/d/f", "snap2/a/f");
        write("within/x/g");
        link("within/x/g", "within/y/g");
        write("plain/h");

        let cancel = AtomicBool::new(false);
        let scan = dir_size_with_subdirs(&tree, &cancel).unwrap();
        for (path, size) in &scan.subdirs {
            assert_eq!(*size, dir_size(Path::new(path), &cancel).unwrap(), "{path}");
        }
        // What the links do not touch is still known without another scan.
        for dir in ["plain", "within"] {
            let path = tree.join(dir).display().to_string();
            assert!(scan.subdirs.iter().any(|(p, _)| *p == path), "{dir}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn several_workers_give_the_sizes_one_gives() {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        // Wide and deep, with files shared between directories that different workers read.
        for i in 0..60 {
            let dir = tree.join(format!("{}/{}/{i}/deep/er", i % 3, i % 7));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("own"), vec![1u8; 4096 * (i % 5 + 1)]).unwrap();
            let pool = tree.join(format!("{}/{}/shared{}", i % 3, i % 7, i % 11));
            if !pool.exists() {
                fs::write(&pool, vec![1u8; 20_000]).unwrap();
            }
            fs::hard_link(&pool, dir.join("link")).unwrap();
            let other = tree.join(format!("{}/linked{i}", (i + 1) % 3));
            if i % 4 == 0 && other.parent().unwrap().exists() {
                fs::hard_link(&pool, other).unwrap();
            }
        }

        let cancel = AtomicBool::new(false);
        let total = dir_size(&tree, &cancel).unwrap();
        let mut alone = HashMap::new();
        for workers in [1, 2, 4, 8].repeat(25) {
            let scan = measure_with(&tree, &cancel, workers).unwrap();
            assert_eq!(scan.total, total, "{workers} workers");
            assert!(!scan.subdirs.is_empty());
            for (path, size) in scan.subdirs {
                let expected = *alone
                    .entry(path.clone())
                    .or_insert_with(|| dir_size(Path::new(&path), &cancel).unwrap());
                assert_eq!(size, expected, "{path} with {workers} workers");
            }
        }
    }

    #[test]
    fn workers_report_every_directory_once_and_stop_when_cancelled() {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| root.path().join(name).to_string_lossy().into_owned();
        for i in 0..200 {
            fs::create_dir_all(root.path().join(format!("big/{i}/a"))).unwrap();
        }
        fs::create_dir(path("empty")).unwrap();
        fs::write(path("file"), "x").unwrap();
        let targets = ["big", "missing", "empty", "file"].map(path).to_vec();

        let run = |cancel_at_first: bool| {
            let scans = DirScans::new(targets.clone());
            let cancel = AtomicBool::new(false);
            let seen = Mutex::new(Vec::new());
            std::thread::scope(|scope| {
                for _ in 0..4 {
                    scope.spawn(|| {
                        scans.work(&cancel, |path, res| {
                            cancel.fetch_or(cancel_at_first, Ordering::Relaxed);
                            seen.lock().unwrap().push((path.to_string(), res.is_ok()));
                        });
                    });
                }
            });
            let mut seen = seen.into_inner().unwrap();
            seen.sort();
            seen
        };
        for _ in 0..25 {
            let mut expected: Vec<(String, bool)> = targets
                .iter()
                .map(|t| (t.clone(), *t != path("missing")))
                .collect();
            expected.sort();
            assert_eq!(run(false), expected);
            // Nobody is left waiting for work that will not come.
            assert!(!run(true).is_empty());
        }
    }

    #[cfg(unix)]
    #[test]
    fn copies_keep_the_holes_of_sparse_files() {
        const MB: u64 = 1024 * 1024;
        let root = tempfile::tempdir().unwrap();
        let (src, dst) = (root.path().join("src"), root.path().join("dst"));
        fs::create_dir(&src).unwrap();
        fs::create_dir(&dst).unwrap();
        // Each file is a length and the places where it has data.
        let files: [(&str, u64, &[u64]); 5] = [
            ("hole", 20 * MB, &[]),
            ("start", 20 * MB, &[0]),
            ("middle", 20 * MB + 123, &[3 * MB + 5, 9 * MB]),
            ("end", 20 * MB, &[20 * MB - 400_000]),
            ("full", 2 * MB, &[0, MB / 2, MB, MB + MB / 2]),
        ];
        for (name, len, data) in files {
            let mut file = File::create(src.join(name)).unwrap();
            file.set_len(len).unwrap();
            for at in data {
                file.seek(SeekFrom::Start(*at)).unwrap();
                // More than one buffer, and not a multiple of it.
                file.write_all(&vec![7u8; 400_000]).unwrap();
            }
            file.sync_all().unwrap();
        }

        let mut items = list_dir(&src, true, SftpSort::Name).unwrap();
        items.retain(|e| !e.is_parent);
        let mut last = None;
        copy_items(
            &items,
            &dst,
            TransferDirection::LocalLeftToRight,
            PreserveAttrs::default(),
            &AtomicBool::new(false),
            |progress| last = Some(progress.copied),
        )
        .unwrap();

        let all: u64 = files.iter().map(|(_, len, _)| len).sum();
        assert_eq!(last.unwrap().bytes, all);
        for (name, _, _) in files {
            let (from, to) = (src.join(name), dst.join(name));
            assert!(fs::read(&from).unwrap() == fs::read(&to).unwrap(), "{name}");
            File::open(&to).unwrap().sync_all().unwrap();
            let [from, to] = [from, to].map(|p| allocated_bytes(&fs::metadata(p).unwrap()));
            if cfg!(target_os = "linux") {
                assert!(to <= from + 64 * 1024, "{name}: {from} -> {to}");
            }
        }
    }

    #[cfg(unix)]
    fn copy_all(src: &Path, dst: &Path) -> anyhow::Result<Vec<String>> {
        let mut items = list_dir(src, true, SftpSort::Name)?;
        items.retain(|e| !e.is_parent);
        copy_items(
            &items,
            dst,
            TransferDirection::LocalLeftToRight,
            PreserveAttrs::default(),
            &AtomicBool::new(false),
            |_| {},
        )
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_that_fails_halfway_leaves_private_directories_private() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let (src, dst) = (root.path().join("src"), root.path().join("dst"));
        let private = src.join("tree/private");
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join("secret"), "x").unwrap();
        fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
        // Large files come last, and a directory is in the way of this one.
        fs::write(src.join("tree/big"), vec![0u8; 2 * 1024 * 1024]).unwrap();
        fs::create_dir_all(dst.join("tree/big")).unwrap();

        copy_all(&src, &dst).unwrap_err();
        let copied = dst.join("tree/private");
        assert!(copied.join("secret").exists());
        let mode = fs::metadata(&copied).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{mode:o}");
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_of_something_unreadable_writes_nothing() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let (src, dst) = (root.path().join("src"), root.path().join("dst"));
        let locked = src.join("project/locked");
        fs::create_dir_all(src.join("project/a/b")).unwrap();
        fs::create_dir(&locked).unwrap();
        fs::create_dir(&dst).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Nothing is unreadable for root.
        let readable = fs::read_dir(&locked).is_ok();
        let copied = copy_all(&src, &dst);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        if !readable {
            copied.unwrap_err();
            assert!(!dst.join("project").exists());
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn names_that_are_not_text_are_copied_as_they_are() {
        use std::os::unix::ffi::OsStrExt;

        let root = tempfile::tempdir().unwrap();
        let (src, dst) = (root.path().join("src"), root.path().join("dst"));
        fs::create_dir_all(src.join("tree")).unwrap();
        fs::create_dir(&dst).unwrap();
        // Shown as text, both have the same name.
        let names = [b"\xe9", b"\xe8"].map(|n| std::ffi::OsStr::from_bytes(n));
        for name in names {
            fs::write(src.join("tree").join(name), name.as_bytes()).unwrap();
        }
        copy_all(&src, &dst).unwrap();
        for name in names {
            let copy = fs::read(dst.join("tree").join(name)).unwrap();
            assert_eq!(copy, name.as_bytes());
        }
    }

    #[cfg(unix)]
    #[test]
    fn list_dir_split_separates_hidden_and_records_symlink_disk_usage() {
        let root = tempfile::tempdir().unwrap();
        let visible_file = root.path().join("visible.bin");
        fs::write(&visible_file, vec![1u8; 16 * 1024]).unwrap();
        fs::write(root.path().join(".env"), vec![2u8; 8 * 1024]).unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        std::os::unix::fs::symlink(&visible_file, root.path().join("sym.bin")).unwrap();

        let (shown, hidden) = list_dir_split(root.path(), false, SftpSort::Name).unwrap();
        assert!(shown.iter().any(|e| e.name == "visible.bin"));
        assert!(!shown.iter().any(|e| e.name == ".env" || e.name == ".git"));
        assert_eq!(hidden.len(), 2);
        assert!(hidden.iter().any(|e| e.name == ".git" && e.is_dir));
        assert!(hidden.iter().any(|e| e.name == ".env" && !e.is_dir));

        // Symlink disk_usage reflects the link itself (0 on fast symlinks), not the 16 KiB target.
        let sym = shown.iter().find(|e| e.name == "sym.bin").unwrap();
        assert!(sym.is_symlink);
        assert!(sym.disk_usage.unwrap_or(u64::MAX) < 16 * 1024);

        let (shown_all, hidden_empty) = list_dir_split(root.path(), true, SftpSort::Name).unwrap();
        assert!(hidden_empty.is_empty());
        assert!(shown_all.iter().any(|e| e.name == ".git"));
        assert!(shown_all.iter().any(|e| e.name == ".env"));
    }

    #[cfg(unix)]
    #[test]
    fn copy_items_parallelizes_small_files_streams_large_files_and_handles_readonly_dirs() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let src = root.path().join("src");
        let dst = root.path().join("dst");
        let tree = src.join("bundle");
        let ro_dir = tree.join("readonly_sub");
        fs::create_dir_all(&ro_dir).unwrap();
        fs::create_dir_all(&dst).unwrap();

        // 40 small files (< 1 MiB) copied across parallel workers.
        for i in 0..40u8 {
            let dir = if i % 2 == 0 { &tree } else { &ro_dir };
            fs::write(dir.join(format!("small_{i:02}.bin")), vec![i; 4096]).unwrap();
        }
        // 1 large file (> 1 MiB) streamed with the 256 KiB buffer.
        let large_data: Vec<u8> = (0..(1536 * 1024)).map(|i| (i % 251) as u8).collect();
        fs::write(tree.join("big.bin"), &large_data).unwrap();
        // 1 symlink preserved as symlink.
        std::os::unix::fs::symlink("small_00.bin", tree.join("link.bin")).unwrap();
        // Make `readonly_sub` read-only (0o555) to verify deepest-first dir permission application.
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();

        let items: Vec<FileEntry> = list_dir(&src, false, SftpSort::Name)
            .unwrap()
            .into_iter()
            .filter(|e| !e.is_parent)
            .collect();
        let cancel = AtomicBool::new(false);
        let mut last_prog: Option<TransferProgress> = None;

        let res = copy_items(
            &items,
            &dst,
            TransferDirection::LocalLeftToRight,
            PreserveAttrs::default(),
            &cancel,
            |p| last_prog = Some(p),
        );
        // Restore write bit on source so tempdir cleanup always succeeds.
        let _ = fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755));
        let dst_ro = dst.join("bundle/readonly_sub");
        let dst_ro_mode = fs::metadata(&dst_ro).unwrap().permissions().mode() & 0o777;
        let _ = fs::set_permissions(&dst_ro, fs::Permissions::from_mode(0o755));
        res.unwrap();

        assert_eq!(dst_ro_mode, 0o555, "read-only dir mode must be preserved");
        assert_eq!(fs::read(dst.join("bundle/big.bin")).unwrap(), large_data);
        assert_eq!(
            fs::read_link(dst.join("bundle/link.bin")).unwrap(),
            PathBuf::from("small_00.bin")
        );
        for i in 0..40u8 {
            let rel = if i % 2 == 0 {
                format!("bundle/small_{i:02}.bin")
            } else {
                format!("bundle/readonly_sub/small_{i:02}.bin")
            };
            assert_eq!(fs::read(dst.join(rel)).unwrap(), vec![i; 4096]);
        }

        // Progress reached the exact total and left zero `.ethyr-copy-*.tmp` files behind.
        let prog = last_prog.expect("expected progress events");
        assert_eq!(prog.copied.files, 42); // 40 small + 1 large + 1 symlink
        assert_eq!(
            prog.size,
            TransferSize::Known(FileTotal {
                files: 42,
                bytes: 40 * 4096 + large_data.len() as u64,
            })
        );
        assert_eq!(prog.copied.bytes, 40 * 4096 + large_data.len() as u64);
        for entry in fs::read_dir(dst.join("bundle")).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            assert!(!name.starts_with(".ethyr-copy-"), "leftover tmp: {name}");
        }

        // Pre-cancelled transfer bails cleanly without writing anything.
        let dst_cancelled = root.path().join("dst_cancelled");
        fs::create_dir(&dst_cancelled).unwrap();
        cancel.store(true, Ordering::Relaxed);
        assert!(
            copy_items(
                &items,
                &dst_cancelled,
                TransferDirection::LocalLeftToRight,
                PreserveAttrs::default(),
                &cancel,
                |_| {},
            )
            .is_err()
        );
        assert_eq!(fs::read_dir(&dst_cancelled).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn dir_size_with_subdirs_precaches_shallow_levels_and_rolls_up_deep_trees() {
        let root = tempfile::tempdir().unwrap();
        let top = root.path().join("top");
        let d1 = top.join("d1");
        let d2 = d1.join("d2");
        let d3 = d2.join("d3");
        let d4 = d3.join("d4");
        let d5 = d4.join("d5");
        fs::create_dir_all(&d5).unwrap();
        fs::write(d1.join("f1.bin"), vec![1u8; 8 * 1024]).unwrap();
        fs::write(d3.join("f3.bin"), vec![2u8; 16 * 1024]).unwrap();
        fs::write(d5.join("f5.bin"), vec![3u8; 32 * 1024]).unwrap();

        let cancel = AtomicBool::new(false);
        let res = dir_size_with_subdirs(&top, &cancel).unwrap();
        let map: std::collections::HashMap<String, u64> = res.subdirs.into_iter().collect();

        // Depth 1..=3 are pre-cached, depth 4+ are rolled up into d3 without bloating the cache.
        assert!(map.contains_key(&d1.to_string_lossy().into_owned()));
        assert!(map.contains_key(&d2.to_string_lossy().into_owned()));
        assert!(map.contains_key(&d3.to_string_lossy().into_owned()));
        assert!(!map.contains_key(&d4.to_string_lossy().into_owned()));
        assert!(!map.contains_key(&d5.to_string_lossy().into_owned()));

        // Verify top and every pre-cached subdir matches `du -sk * 1024` exactly.
        for path in [&top, &d1, &d2, &d3] {
            let du_out = std::process::Command::new("du")
                .args(["-sk", "--"])
                .arg(path)
                .output()
                .expect("du -sk available on unix");
            assert!(du_out.status.success());
            let parsed =
                super::super::client::parse_du_output(&String::from_utf8_lossy(&du_out.stdout));
            let expected = parsed[0].1;
            let actual = if path == &top {
                res.total
            } else {
                map[&path.to_string_lossy().into_owned()]
            };
            assert_eq!(actual, expected, "mismatch for {}", path.display());
        }
    }
}
