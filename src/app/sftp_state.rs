use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use tokio::task::AbortHandle;

use super::*;

pub const MAX_DIR_SIZE_CACHE: usize = 16_384;

/// Snapshot of a pane's directory view used to detect when Disk Usage (`w`) needs re-measurement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhaleMeasureKey {
    pub dir: String,
    pub show_hidden: bool,
    pub panelized: bool,
    pub nonce: u64,
}

/// What the running transfer changes: the originals, which only a move removes, and the copies.
#[derive(Debug, Default)]
pub struct TransferChanges {
    pub from: Vec<String>,
    pub to: Vec<String>,
}

/// Why a pane has no connection, and what to ask for again.
#[derive(Debug, Clone)]
pub struct ConnectFailure {
    pub message: String,
    pub initial_path: Option<String>,
}

/// Remote SFTP session bound to the left pane (`SftpPane::Local`) when viewing
/// Remote A ↔ Remote A or Remote A ↔ Remote B dual-pane mode.
#[derive(Clone)]
pub struct LeftRemoteState {
    pub alias: String,
    pub target: crate::ssh::route::SshTarget,
    pub client: Option<RemoteSftpClient>,
    pub dir: String,
    pub connect_gen: u64,
    pub connecting: bool,
    pub failure: Option<ConnectFailure>,
}

pub struct SftpState {
    pub active_pane: SftpPane,
    pub show_hidden: bool,
    pub local_dual_pane: bool,
    pub diff_mode: bool,
    pub whale_mode: bool,
    pub sort: SftpSort,
    pub sort_before_whale: Option<SftpSort>,
    pub filter_active: bool,
    pub local_filter: String,
    pub remote_filter: String,
    pub local_marked: HashSet<String>,
    pub remote_marked: HashSet<String>,
    pub local_staged: Vec<FileEntry>,
    pub remote_staged: Vec<FileEntry>,
    /// Origin `(alias, connection_id)` of `remote_staged` so items from two hosts never mix.
    pub remote_staged_origin: Option<(String, u64)>,
    /// Tracks which basket (local vs remote) was last staged into so `Ctrl+T` follows the user.
    pub last_staged_is_remote: bool,
    /// Tracks which pane was last staged from so switching panes makes the active pane the target.
    pub last_staged_pane: Option<SftpPane>,
    pub local_dir_sizes: HashMap<String, u64>,
    pub remote_dir_sizes: HashMap<String, u64>,
    pub local_hidden_entries: Vec<FileEntry>,
    pub remote_hidden_entries: Vec<FileEntry>,
    pub local_hidden_summary: Option<FileEntry>,
    pub remote_hidden_summary: Option<FileEntry>,
    pub local_dir_size_pending: HashSet<String>,
    pub remote_dir_size_pending: HashSet<String>,
    pub local_dir_size_cancel: Option<Arc<AtomicBool>>,
    pub remote_dir_size_cancel: Option<Arc<AtomicBool>>,
    pub local_dir_size_tasks: Vec<AbortHandle>,
    pub remote_dir_size_tasks: Vec<AbortHandle>,
    pub local_dir_size_gen: u64,
    pub remote_dir_size_gen: u64,
    pub local_whale_measured: Option<WhaleMeasureKey>,
    pub remote_whale_measured: Option<WhaleMeasureKey>,
    pub local_dir_size_nonce: u64,
    pub remote_dir_size_nonce: u64,
    /// Last error of an automatic measurement: each directory would say it again.
    pub dir_size_error: Option<String>,
    /// Listings asked for and not there yet, with the connection they come from.
    local_listing_awaited: Option<(u64, usize)>,
    remote_listing_awaited: Option<(u64, usize)>,
    pub local_panelized: Option<PanelizedView>,
    pub remote_panelized: Option<PanelizedView>,
    pub find_cancel: Option<Arc<AtomicBool>>,
    pub local_git: Option<GitRadar>,
    pub remote_git: Option<GitRadar>,
    pub local_git_dir: Option<String>,
    /// The latest lookup of [`Self::local_git`].
    pub local_git_task: Option<AbortHandle>,
    pub remote_git_dir: Option<String>,
    pub remote_git_task: Option<AbortHandle>,
    pub local_dir: PathBuf,
    pub right_local_dir: PathBuf,
    pub local_loaded: bool,
    /// Optional remote SFTP session mounted on the left pane (for Remote ↔ Remote dual-pane).
    pub left_remote: Option<LeftRemoteState>,
    pub local_entries: Vec<FileEntry>,
    pub local_selected: usize,
    pub remote_alias: Option<String>,
    pub remote_target: Option<crate::ssh::route::SshTarget>,
    pub remote_client: Option<RemoteSftpClient>,
    pub remote_dir: String,
    pub remote_entries: Vec<FileEntry>,
    pub remote_selected: usize,
    /// Monotonic counter incremented on every SFTP connection attempt or disconnect so stale
    /// `SftpConnected` responses from an earlier slow connection cannot overwrite the active one.
    pub connect_gen: u64,
    pub connecting: bool,
    /// The connection of the right pane that did not work: the pane stays, to say why.
    pub remote_failure: Option<ConnectFailure>,
    /// The user acted in the Files tab since the connection started: leave the focus alone.
    pub used_while_connecting: bool,
    pub busy_label: Option<String>,
    pub transfer: Option<TransferProgress>,
    pub transfer_op: TransferOp,
    pub transfer_cancel: Option<Arc<AtomicBool>>,
    /// Where the running transfer writes, which may no longer be a directory on screen.
    pub transfer_destination: String,
    pub transfer_changes: TransferChanges,
    /// Cached pane diff summary keyed by a lightweight fingerprint of both panes' entries.
    cached_pane_diff: Option<(u64, crate::sftp::sync::PaneDiffSummary)>,
}

pub(super) fn position_of(path: Option<String>, entries: &[&FileEntry]) -> Option<usize> {
    let path = path?;
    entries.iter().position(|e| e.path == path)
}

impl SftpState {
    pub fn new_with_local_init(load_local: bool) -> Self {
        let local_dir = std::env::current_dir()
            .or_else(|_| dirs::home_dir().ok_or_else(|| std::io::Error::other("no home")))
            .unwrap_or_else(|_| PathBuf::from("."));
        let sort = SftpSort::Name;
        let (local_entries, local_hidden_entries) = if load_local {
            local::list_dir_split(&local_dir, false, sort).unwrap_or_default()
        } else {
            (Vec::new(), Vec::new())
        };
        Self {
            active_pane: SftpPane::Local,
            show_hidden: false,
            local_dual_pane: false,
            diff_mode: false,
            whale_mode: false,
            sort,
            sort_before_whale: None,
            filter_active: false,
            local_filter: String::new(),
            remote_filter: String::new(),
            local_marked: HashSet::new(),
            remote_marked: HashSet::new(),
            local_staged: Vec::new(),
            remote_staged: Vec::new(),
            remote_staged_origin: None,
            last_staged_is_remote: false,
            last_staged_pane: None,
            local_dir_sizes: HashMap::new(),
            remote_dir_sizes: HashMap::new(),
            local_hidden_entries,
            remote_hidden_entries: Vec::new(),
            local_hidden_summary: None,
            remote_hidden_summary: None,
            local_dir_size_pending: HashSet::new(),
            remote_dir_size_pending: HashSet::new(),
            local_dir_size_cancel: None,
            remote_dir_size_cancel: None,
            local_dir_size_tasks: Vec::new(),
            remote_dir_size_tasks: Vec::new(),
            local_dir_size_gen: 0,
            remote_dir_size_gen: 0,
            local_whale_measured: None,
            remote_whale_measured: None,
            local_dir_size_nonce: 0,
            remote_dir_size_nonce: 0,
            dir_size_error: None,
            local_listing_awaited: None,
            remote_listing_awaited: None,
            local_panelized: None,
            remote_panelized: None,
            find_cancel: None,
            local_git: None,
            remote_git: None,
            local_git_dir: None,
            local_git_task: None,
            remote_git_dir: None,
            remote_git_task: None,
            right_local_dir: local_dir.clone(),
            local_dir,
            local_loaded: load_local,
            left_remote: None,
            local_entries,
            local_selected: 0,
            remote_alias: None,
            remote_target: None,
            remote_client: None,
            remote_dir: String::new(),
            remote_entries: Vec::new(),
            remote_selected: 0,
            connect_gen: 0,
            connecting: false,
            remote_failure: None,
            used_while_connecting: false,
            busy_label: None,
            transfer: None,
            transfer_op: TransferOp::Copy,
            transfer_cancel: None,
            transfer_destination: String::new(),
            transfer_changes: TransferChanges::default(),
            cached_pane_diff: None,
        }
    }

    /// Return the cached pane diff summary, recomputing only when either pane's entries changed.
    pub fn pane_diff_cached(&mut self) -> &crate::sftp::sync::PaneDiffSummary {
        let mut h = DefaultHasher::new();
        self.local_entries.len().hash(&mut h);
        for e in &self.local_entries {
            e.name.hash(&mut h);
            e.size.hash(&mut h);
            e.is_dir.hash(&mut h);
            e.modified.map(|dt| dt.timestamp()).hash(&mut h);
        }
        self.remote_entries.len().hash(&mut h);
        for e in &self.remote_entries {
            e.name.hash(&mut h);
            e.size.hash(&mut h);
            e.is_dir.hash(&mut h);
            e.modified.map(|dt| dt.timestamp()).hash(&mut h);
        }
        let fp = h.finish();
        let needs_recompute = self
            .cached_pane_diff
            .as_ref()
            .is_none_or(|(cached_fp, _)| *cached_fp != fp);
        if needs_recompute {
            let summary =
                crate::sftp::sync::compute_pane_diff(&self.local_entries, &self.remote_entries);
            self.cached_pane_diff = Some((fp, summary));
        }
        &self
            .cached_pane_diff
            .as_ref()
            .expect("cached_pane_diff just populated")
            .1
    }

    pub fn insert_dir_size(&mut self, is_remote: bool, path: String, size: u64) {
        let map = if is_remote {
            &self.remote_dir_sizes
        } else {
            &self.local_dir_sizes
        };
        if map.len() >= MAX_DIR_SIZE_CACHE && !map.contains_key(&path) {
            self.make_room_for_dir_sizes(is_remote);
        }
        let map = if is_remote {
            &mut self.remote_dir_sizes
        } else {
            &mut self.local_dir_sizes
        };
        map.insert(path, size);
    }

    /// Sizes found on the way to another one: worth keeping, but not at the expense of any other.
    pub fn insert_extra_dir_sizes(&mut self, is_remote: bool, sizes: Vec<(String, u64)>) {
        let map = if is_remote {
            &mut self.remote_dir_sizes
        } else {
            &mut self.local_dir_sizes
        };
        for (path, size) in sizes {
            if map.len() < MAX_DIR_SIZE_CACHE || map.contains_key(&path) {
                map.insert(path, size);
            }
        }
    }

    /// Forget a quarter of the sizes, without LRU overhead, but none of the directories listed.
    fn make_room_for_dir_sizes(&mut self, is_remote: bool) {
        let (map, entries, hidden, found) = if is_remote {
            (
                &mut self.remote_dir_sizes,
                &self.remote_entries,
                &self.remote_hidden_entries,
                &self.remote_panelized,
            )
        } else {
            (
                &mut self.local_dir_sizes,
                &self.local_entries,
                &self.local_hidden_entries,
                &self.local_panelized,
            )
        };
        let found = found.iter().flat_map(|view| &view.entries);
        let listed: HashSet<&str> = entries
            .iter()
            .chain(hidden)
            .chain(found)
            .map(|e| e.path.as_str())
            .collect();
        let mut excess = MAX_DIR_SIZE_CACHE / 4;
        map.retain(|path, _| {
            let keep = excess == 0 || listed.contains(path.as_str());
            excess -= usize::from(!keep);
            keep
        });
    }

    pub fn has_active_dir_size(&self) -> bool {
        self.local_dir_size_cancel.is_some()
            || self.remote_dir_size_cancel.is_some()
            || !self.local_dir_size_tasks.is_empty()
            || !self.remote_dir_size_tasks.is_empty()
    }

    pub fn cancel_dir_size_pane(&mut self, pane: SftpPane) {
        match pane {
            SftpPane::Local => {
                self.local_dir_size_gen = self.local_dir_size_gen.wrapping_add(1);
                if let Some(cancel) = self.local_dir_size_cancel.take() {
                    cancel.store(true, Ordering::Relaxed);
                }
                for task in self.local_dir_size_tasks.drain(..) {
                    task.abort();
                }
                self.local_dir_size_pending.clear();
            }
            SftpPane::Remote => {
                self.remote_dir_size_gen = self.remote_dir_size_gen.wrapping_add(1);
                if let Some(cancel) = self.remote_dir_size_cancel.take() {
                    cancel.store(true, Ordering::Relaxed);
                }
                for task in self.remote_dir_size_tasks.drain(..) {
                    task.abort();
                }
                self.remote_dir_size_pending.clear();
            }
        }
    }

    pub fn cancel_all_dir_sizes(&mut self) {
        self.cancel_dir_size_pane(SftpPane::Local);
        self.cancel_dir_size_pane(SftpPane::Remote);
    }

    /// Forget every size of `pane`, when anything may have changed.
    pub fn invalidate_pane_dir_sizes(&mut self, pane: SftpPane) {
        self.retain_dir_sizes(pane, |_| false);
    }

    fn retain_dir_sizes(&mut self, pane: SftpPane, keep: impl Fn(&str) -> bool) {
        self.cancel_dir_size_pane(pane);
        self.keeping_selection(|sftp| {
            match pane {
                SftpPane::Local => {
                    sftp.local_dir_sizes.retain(|path, _| keep(path));
                    sftp.local_whale_measured = None;
                    sftp.local_dir_size_nonce = sftp.local_dir_size_nonce.wrapping_add(1);
                }
                SftpPane::Remote => {
                    sftp.remote_dir_sizes.retain(|path, _| keep(path));
                    sftp.remote_whale_measured = None;
                    sftp.remote_dir_size_nonce = sftp.remote_dir_size_nonce.wrapping_add(1);
                }
            }
            sftp.rebuild_hidden_summary(pane);
        });
    }

    pub fn invalidate_local_dir_sizes(&mut self) {
        for pane in self.local_panes() {
            self.invalidate_pane_dir_sizes(pane);
        }
    }

    fn local_panes(&self) -> Vec<SftpPane> {
        let mut panes = Vec::new();
        if !self.has_left_remote() {
            panes.push(SftpPane::Local);
        }
        if self.is_local_dual_pane() {
            panes.push(SftpPane::Remote);
        }
        panes
    }

    /// `changed` was created, written, renamed or removed: forget its size, what it contains and
    /// what contains it. The other sizes are still right.
    fn forget_dir_sizes(&mut self, pane: SftpPane, changed: &[String]) {
        let changed: HashSet<&Path> = changed.iter().map(Path::new).collect();
        let above: HashSet<&Path> = changed.iter().flat_map(|path| path.ancestors()).collect();
        self.retain_dir_sizes(pane, |path| {
            let path = Path::new(path);
            !above.contains(path) && !path.ancestors().any(|dir| changed.contains(dir))
        });
    }

    pub fn forget_local_dir_sizes(&mut self, changed: &[String]) {
        // The other pane may show the same directory without going through the same link.
        let mut real_dirs: HashMap<&Path, Option<PathBuf>> = HashMap::new();
        let mut all = changed.to_vec();
        for path in changed.iter().map(Path::new) {
            if let (Some(dir), Some(name)) = (path.parent(), path.file_name())
                && let Some(real) = real_dirs
                    .entry(dir)
                    .or_insert_with(|| std::fs::canonicalize(dir).ok())
            {
                all.push(real.join(name).to_string_lossy().into_owned());
            }
        }
        for pane in self.local_panes() {
            self.forget_dir_sizes(pane, &all);
        }
    }

    /// `changed` is on the host of `pane`, which the other pane may show too.
    pub fn forget_remote_dir_sizes(&mut self, pane: SftpPane, changed: &[String]) {
        for shown in [SftpPane::Local, SftpPane::Remote] {
            if self.pane_is_remote(shown)
                && self.pane_remote_alias(shown) == self.pane_remote_alias(pane)
            {
                self.forget_dir_sizes(shown, changed);
            }
        }
    }

    /// Show what was found in `pane`. Its directories are not those of the view it replaces.
    pub fn set_panelized(&mut self, pane: SftpPane, view: PanelizedView) {
        match pane {
            SftpPane::Local => {
                self.local_panelized = Some(view);
                self.local_whale_measured = None;
            }
            SftpPane::Remote => {
                self.remote_panelized = Some(view);
                self.remote_whale_measured = None;
            }
        }
    }

    /// A new listing of `pane` was asked for, over the connection `client`.
    pub fn await_listing(&mut self, pane: SftpPane, client: u64) {
        let awaited = match pane {
            SftpPane::Local => &mut self.local_listing_awaited,
            SftpPane::Remote => &mut self.remote_listing_awaited,
        };
        let count = match *awaited {
            Some((id, count)) if id == client => count,
            _ => 0,
        };
        *awaited = Some((client, count + 1));
    }

    pub fn listing_arrived(&mut self, pane: SftpPane) {
        let awaited = match pane {
            SftpPane::Local => &mut self.local_listing_awaited,
            SftpPane::Remote => &mut self.remote_listing_awaited,
        };
        *awaited = awaited
            .and_then(|(id, count)| Some((id, count.checked_sub(1)?)))
            .filter(|(_, count)| *count > 0);
    }

    /// Whether measuring what `pane` shows would be done again for the listing to come.
    pub fn awaits_listing(&self, pane: SftpPane) -> bool {
        let awaited = match pane {
            SftpPane::Local => self.local_listing_awaited,
            SftpPane::Remote => self.remote_listing_awaited,
        };
        awaited.is_some_and(|(id, _)| {
            self.pane_remote_client(pane)
                .is_some_and(|client| client.id == id && client.is_connected())
        })
    }

    pub fn pane_dir_key(&self, pane: SftpPane) -> Option<String> {
        match pane {
            SftpPane::Local => {
                if self.has_left_remote() {
                    let dir = self.pane_remote_dir(SftpPane::Local);
                    (self.pane_remote_client(SftpPane::Local).is_some()
                        && !self.pane_connection_lost(SftpPane::Local)
                        && !dir.is_empty())
                    .then(|| dir.to_string())
                } else {
                    Some(self.local_dir.to_string_lossy().into_owned())
                }
            }
            SftpPane::Remote => {
                if self.is_local_dual_pane() {
                    Some(self.right_local_dir.to_string_lossy().into_owned())
                } else if self.remote_client.is_some()
                    && !self.connection_lost()
                    && !self.remote_dir.is_empty()
                {
                    Some(self.remote_dir.clone())
                } else {
                    None
                }
            }
        }
    }

    pub fn whale_measure_key(&self, pane: SftpPane) -> Option<WhaleMeasureKey> {
        let dir = self.pane_dir_key(pane)?;
        let (panelized, nonce) = match pane {
            SftpPane::Local => (self.local_panelized.is_some(), self.local_dir_size_nonce),
            SftpPane::Remote => (self.remote_panelized.is_some(), self.remote_dir_size_nonce),
        };
        Some(WhaleMeasureKey {
            dir,
            show_hidden: self.show_hidden,
            panelized,
            nonce,
        })
    }

    pub fn hidden_pending_and_unmeasured(&self, pane: SftpPane) -> (bool, bool) {
        let (hidden, dir_sizes, pending) = match pane {
            SftpPane::Local => (
                &self.local_hidden_entries,
                &self.local_dir_sizes,
                &self.local_dir_size_pending,
            ),
            SftpPane::Remote => (
                &self.remote_hidden_entries,
                &self.remote_dir_sizes,
                &self.remote_dir_size_pending,
            ),
        };
        let mut any_pending = false;
        let mut any_unmeasured = false;
        for e in hidden {
            if e.is_dir && !e.is_symlink {
                if pending.contains(&e.path) {
                    any_pending = true;
                } else if !dir_sizes.contains_key(&e.path) {
                    any_unmeasured = true;
                }
            }
        }
        (any_pending, any_unmeasured)
    }

    pub fn rebuild_hidden_summary(&mut self, pane: SftpPane) {
        let (panelized, hidden_entries, dir_sizes, dir) = match pane {
            SftpPane::Local => (
                self.local_panelized.is_some(),
                &self.local_hidden_entries,
                &self.local_dir_sizes,
                self.pane_dir_key(SftpPane::Local).unwrap_or_default(),
            ),
            SftpPane::Remote => (
                self.remote_panelized.is_some(),
                &self.remote_hidden_entries,
                &self.remote_dir_sizes,
                self.pane_dir_key(SftpPane::Remote).unwrap_or_default(),
            ),
        };
        let summary =
            if self.whale_mode && !self.show_hidden && !panelized && !hidden_entries.is_empty() {
                let total: u64 = hidden_entries
                    .iter()
                    .map(|e| entry_disk_usage(e, dir_sizes))
                    .sum();
                let count = hidden_entries.len();
                Some(FileEntry {
                    name: format!("[hidden] ({count})"),
                    path: format!("{dir}\0__ethyr_hidden__"),
                    is_dir: false,
                    is_symlink: false,
                    is_parent: false,
                    is_hidden_summary: true,
                    size: total,
                    disk_usage: Some(total),
                    modified: None,
                    mode: 0,
                    permissions: "----------".to_string(),
                })
            } else {
                None
            };
        match pane {
            SftpPane::Local => self.local_hidden_summary = summary,
            SftpPane::Remote => self.remote_hidden_summary = summary,
        }
    }

    pub fn toggle_stage_entries(
        &mut self,
        is_remote: bool,
        entries: Vec<FileEntry>,
    ) -> (usize, usize) {
        let basket = if is_remote {
            &mut self.remote_staged
        } else {
            &mut self.local_staged
        };
        let all_present = !entries.is_empty()
            && entries
                .iter()
                .all(|e| basket.iter().any(|s| s.path == e.path));
        if all_present {
            let remove_paths: HashSet<&str> = entries.iter().map(|e| e.path.as_str()).collect();
            let before = basket.len();
            basket.retain(|s| !remove_paths.contains(s.path.as_str()));
            (0, before - basket.len())
        } else {
            let mut added = 0;
            for e in entries {
                if !e.is_special() && !basket.iter().any(|s| s.path == e.path) {
                    basket.push(e);
                    added += 1;
                }
            }
            (added, 0)
        }
    }

    pub fn active_filter(&self) -> &str {
        match self.active_pane {
            SftpPane::Local => &self.local_filter,
            SftpPane::Remote => &self.remote_filter,
        }
    }

    pub fn active_filter_mut(&mut self) -> &mut String {
        match self.active_pane {
            SftpPane::Local => &mut self.local_filter,
            SftpPane::Remote => &mut self.remote_filter,
        }
    }

    pub fn visible_local_entries(&self) -> Vec<&FileEntry> {
        let src = self
            .local_panelized
            .as_ref()
            .map(|p| p.entries.as_slice())
            .unwrap_or(&self.local_entries);
        let mut out = filter_entries(
            src,
            &self.local_filter,
            &self.local_dir_sizes,
            self.local_git.as_ref(),
            self.whale_mode,
        );
        if self.local_panelized.is_none()
            && self.local_filter.trim().is_empty()
            && let Some(hidden) = self.local_hidden_summary.as_ref()
        {
            insert_hidden_summary_sorted(
                &mut out,
                hidden,
                self.sort,
                &self.local_dir_sizes,
                self.whale_mode,
            );
        }
        out
    }

    pub fn visible_remote_entries(&self) -> Vec<&FileEntry> {
        let src = self
            .remote_panelized
            .as_ref()
            .map(|p| p.entries.as_slice())
            .unwrap_or(&self.remote_entries);
        let mut out = filter_entries(
            src,
            &self.remote_filter,
            &self.remote_dir_sizes,
            self.remote_git.as_ref(),
            self.whale_mode,
        );
        if self.remote_panelized.is_none()
            && self.remote_filter.trim().is_empty()
            && let Some(hidden) = self.remote_hidden_summary.as_ref()
        {
            insert_hidden_summary_sorted(
                &mut out,
                hidden,
                self.sort,
                &self.remote_dir_sizes,
                self.whale_mode,
            );
        }
        out
    }

    pub fn has_left_remote(&self) -> bool {
        self.left_remote.is_some()
    }

    pub fn has_right_remote(&self) -> bool {
        self.remote_client.is_some() || self.connecting || self.remote_failure.is_some()
    }

    pub fn pane_failure(&self, pane: SftpPane) -> Option<&ConnectFailure> {
        match pane {
            SftpPane::Local => self.left_remote.as_ref()?.failure.as_ref(),
            SftpPane::Remote => self.remote_failure.as_ref(),
        }
    }

    pub fn has_remote(&self) -> bool {
        self.has_right_remote() || self.has_left_remote()
    }

    pub fn is_remote_dual_pane(&self) -> bool {
        self.has_left_remote() && self.has_right_remote()
    }

    pub fn is_local_dual_pane(&self) -> bool {
        !self.has_remote() && self.local_dual_pane
    }

    pub fn is_dual_pane(&self) -> bool {
        self.has_remote() || self.local_dual_pane
    }

    pub fn pane_is_remote(&self, pane: SftpPane) -> bool {
        match pane {
            SftpPane::Local => self.has_left_remote(),
            SftpPane::Remote => self.has_right_remote(),
        }
    }

    pub fn pane_remote_client(&self, pane: SftpPane) -> Option<&RemoteSftpClient> {
        match pane {
            SftpPane::Local => self.left_remote.as_ref().and_then(|l| l.client.as_ref()),
            SftpPane::Remote => self.remote_client.as_ref(),
        }
    }

    pub fn pane_remote_alias(&self, pane: SftpPane) -> Option<&str> {
        match pane {
            SftpPane::Local => self.left_remote.as_ref().map(|l| l.alias.as_str()),
            SftpPane::Remote => self.remote_alias.as_deref(),
        }
    }

    pub fn pane_remote_target(&self, pane: SftpPane) -> Option<&crate::ssh::route::SshTarget> {
        match pane {
            SftpPane::Local => self.left_remote.as_ref().map(|l| &l.target),
            SftpPane::Remote => self.remote_target.as_ref(),
        }
    }

    pub fn pane_remote_dir(&self, pane: SftpPane) -> &str {
        match pane {
            SftpPane::Local => self
                .left_remote
                .as_ref()
                .map(|l| l.dir.as_str())
                .unwrap_or(""),
            SftpPane::Remote => self.remote_dir.as_str(),
        }
    }

    pub fn pane_connection_lost(&self, pane: SftpPane) -> bool {
        self.pane_remote_client(pane)
            .is_some_and(|client| !client.is_connected())
    }

    /// Remote alias of the active pane if it is remote, otherwise whichever pane is remote.
    pub fn active_remote_alias(&self) -> Option<&str> {
        self.pane_remote_alias(self.active_pane)
            .or_else(|| self.pane_remote_alias(SftpPane::Remote))
            .or_else(|| self.pane_remote_alias(SftpPane::Local))
    }

    /// Remote client matching a connection ID (checks right pane then left pane).
    pub fn client_for_connection(&self, connection: u64) -> Option<(SftpPane, &RemoteSftpClient)> {
        if let Some(c) = self.remote_client.as_ref()
            && c.id == connection
        {
            return Some((SftpPane::Remote, c));
        }
        if let Some(c) = self.left_remote.as_ref().and_then(|l| l.client.as_ref())
            && c.id == connection
        {
            return Some((SftpPane::Local, c));
        }
        None
    }

    pub fn refresh_local(&mut self) -> anyhow::Result<()> {
        if self.has_left_remote() {
            return Ok(());
        }
        let (mut entries, hidden) =
            local::list_dir_split(&self.local_dir, self.show_hidden, self.sort)?;
        sort_entries_with_sizes(
            &mut entries,
            self.sort,
            &self.local_dir_sizes,
            self.whale_mode,
        );
        let selected = self.selected_local().map(|e| e.path.clone());
        self.local_entries = entries;
        self.local_hidden_entries = hidden;
        self.rebuild_hidden_summary(SftpPane::Local);
        // Retain only marks that still exist
        let existing: HashSet<&str> = self.local_entries.iter().map(|e| e.path.as_str()).collect();
        self.local_marked.retain(|p| existing.contains(p.as_str()));
        self.local_selected =
            position_of(selected, &self.visible_local_entries()).unwrap_or(self.local_selected);
        self.clamp_selections();
        Ok(())
    }

    /// Show the local directory `dir` in `pane`. When it cannot be read, nothing moves.
    pub(super) fn open_local_dir(&mut self, pane: SftpPane, dir: PathBuf) -> anyhow::Result<()> {
        let shown = match pane {
            SftpPane::Local => &mut self.local_dir,
            SftpPane::Remote => &mut self.right_local_dir,
        };
        let left = std::mem::replace(shown, dir);
        let read = match pane {
            SftpPane::Local => self.refresh_local(),
            SftpPane::Remote => self.refresh_right_local(),
        };
        if let Err(err) = read {
            match pane {
                SftpPane::Local => self.local_dir = left,
                SftpPane::Remote => self.right_local_dir = left,
            }
            return Err(err);
        }
        self.arrive_from(pane, &left.to_string_lossy());
        Ok(())
    }

    /// Start afresh in a directory just opened. After going up, the cursor is on the directory
    /// `left`, to go on from there or back into it.
    pub(super) fn arrive_from(&mut self, pane: SftpPane, left: &str) {
        let left = Some(left.to_string());
        match pane {
            SftpPane::Local => {
                self.local_panelized = None;
                self.local_filter.clear();
                self.local_marked.clear();
                self.rebuild_hidden_summary(SftpPane::Local);
                self.local_selected = position_of(left, &self.visible_local_entries()).unwrap_or(0);
            }
            SftpPane::Remote => {
                self.remote_panelized = None;
                self.remote_filter.clear();
                self.remote_marked.clear();
                self.rebuild_hidden_summary(SftpPane::Remote);
                self.remote_selected =
                    position_of(left, &self.visible_remote_entries()).unwrap_or(0);
            }
        }
    }

    /// Update left-pane remote directory listing while keeping marks and cursor on their entries.
    pub(super) fn update_left_remote_entries(
        &mut self,
        mut entries: Vec<FileEntry>,
        hidden: Vec<FileEntry>,
    ) {
        sort_entries_with_sizes(
            &mut entries,
            self.sort,
            &self.local_dir_sizes,
            self.whale_mode,
        );
        let selected = self.selected_local().map(|e| e.path.clone());
        self.local_entries = entries;
        self.local_hidden_entries = hidden;
        self.rebuild_hidden_summary(SftpPane::Local);
        let existing: HashSet<&str> = self.local_entries.iter().map(|e| e.path.as_str()).collect();
        self.local_marked.retain(|p| existing.contains(p.as_str()));
        self.local_selected =
            position_of(selected, &self.visible_local_entries()).unwrap_or(self.local_selected);
        self.clamp_selections();
    }

    pub fn refresh_right_local(&mut self) -> anyhow::Result<()> {
        let (mut entries, hidden) =
            local::list_dir_split(&self.right_local_dir, self.show_hidden, self.sort)?;
        sort_entries_with_sizes(
            &mut entries,
            self.sort,
            &self.remote_dir_sizes,
            self.whale_mode,
        );
        let selected = self.selected_remote().map(|e| e.path.clone());
        self.remote_dir = self.right_local_dir.display().to_string();
        self.remote_entries = entries;
        self.remote_hidden_entries = hidden;
        self.rebuild_hidden_summary(SftpPane::Remote);
        let existing: HashSet<&str> = self
            .remote_entries
            .iter()
            .map(|e| e.path.as_str())
            .collect();
        self.remote_marked.retain(|p| existing.contains(p.as_str()));
        self.remote_selected =
            position_of(selected, &self.visible_remote_entries()).unwrap_or(self.remote_selected);
        self.clamp_selections();
        Ok(())
    }

    pub fn refresh_all_local(&mut self) -> anyhow::Result<()> {
        let left_res = self.refresh_local();
        if self.is_local_dual_pane() {
            let right_res = self.refresh_right_local();
            left_res?;
            right_res
        } else {
            left_res
        }
    }

    pub fn enable_local_dual_pane(&mut self) -> anyhow::Result<()> {
        self.local_dual_pane = true;
        self.right_local_dir = self.local_dir.clone();
        self.remote_filter.clear();
        self.remote_marked.clear();
        self.remote_selected = 0;
        if !self.has_remote() {
            self.remote_dir_sizes = self.local_dir_sizes.clone();
            self.remote_whale_measured = None;
            self.refresh_right_local()?;
        }
        Ok(())
    }

    pub fn disable_local_dual_pane(&mut self) {
        self.local_dual_pane = false;
        if !self.has_remote() {
            self.diff_mode = false;
            self.active_pane = SftpPane::Local;
            self.cancel_dir_size_pane(SftpPane::Remote);
            self.remote_whale_measured = None;
            self.remote_entries.clear();
            self.remote_hidden_entries.clear();
            self.remote_hidden_summary = None;
            self.remote_marked.clear();
            self.remote_filter.clear();
            self.remote_dir.clear();
            self.remote_selected = 0;
        }
    }

    /// Same directory, new content: the marks and the cursor stay on their entries.
    pub(super) fn update_remote_entries(
        &mut self,
        mut entries: Vec<FileEntry>,
        hidden: Vec<FileEntry>,
    ) {
        sort_entries_with_sizes(
            &mut entries,
            self.sort,
            &self.remote_dir_sizes,
            self.whale_mode,
        );
        let selected = self.selected_remote().map(|e| e.path.clone());
        self.remote_entries = entries;
        self.remote_hidden_entries = hidden;
        self.rebuild_hidden_summary(SftpPane::Remote);
        let existing: HashSet<&str> = self
            .remote_entries
            .iter()
            .map(|e| e.path.as_str())
            .collect();
        self.remote_marked.retain(|p| existing.contains(p.as_str()));
        self.remote_selected =
            position_of(selected, &self.visible_remote_entries()).unwrap_or(self.remote_selected);
        self.clamp_selections();
    }

    /// Run `change`, which may move entries, and leave the cursors on the ones they were on. Sizes,
    /// sort and mode decide together where the `[hidden]` row goes: they all count.
    pub fn keeping_selection<R>(&mut self, change: impl FnOnce(&mut Self) -> R) -> R {
        let local = self.selected_local().map(|e| e.path.clone());
        let remote = self.selected_remote().map(|e| e.path.clone());
        let result = change(self);
        if let Some(pos) = position_of(local, &self.visible_local_entries()) {
            self.local_selected = pos;
        }
        if let Some(pos) = position_of(remote, &self.visible_remote_entries()) {
            self.remote_selected = pos;
        }
        self.clamp_selections();
        result
    }

    pub fn apply_sort(&mut self) {
        self.keeping_selection(|sftp| {
            sort_entries_with_sizes(
                &mut sftp.local_entries,
                sftp.sort,
                &sftp.local_dir_sizes,
                sftp.whale_mode,
            );
            sort_entries_with_sizes(
                &mut sftp.remote_entries,
                sftp.sort,
                &sftp.remote_dir_sizes,
                sftp.whale_mode,
            );
            sftp.rebuild_hidden_summary(SftpPane::Local);
            sftp.rebuild_hidden_summary(SftpPane::Remote);
        });
    }

    pub fn clamp_selections(&mut self) {
        let local_len = self.visible_local_entries().len();
        if self.local_selected >= local_len {
            self.local_selected = local_len.saturating_sub(1);
        }
        let remote_len = self.visible_remote_entries().len();
        if self.remote_selected >= remote_len {
            self.remote_selected = remote_len.saturating_sub(1);
        }
    }

    pub fn selected_local(&self) -> Option<&FileEntry> {
        self.visible_local_entries()
            .get(self.local_selected)
            .copied()
    }

    pub fn selected_remote(&self) -> Option<&FileEntry> {
        self.visible_remote_entries()
            .get(self.remote_selected)
            .copied()
    }

    /// Whether the pane shows a host that no longer answers.
    pub fn connection_lost(&self) -> bool {
        let client = self.remote_client.as_ref();
        client.is_some_and(|client| !client.is_connected())
    }

    pub fn marked_or_selected_local(&self) -> Vec<FileEntry> {
        if !self.local_marked.is_empty() {
            self.local_entries
                .iter()
                .filter(|e| !e.is_special() && self.local_marked.contains(&e.path))
                .cloned()
                .collect()
        } else {
            self.selected_local()
                .filter(|e| !e.is_special())
                .cloned()
                .into_iter()
                .collect()
        }
    }

    pub fn marked_or_selected_remote(&self) -> Vec<FileEntry> {
        if !self.remote_marked.is_empty() {
            self.remote_entries
                .iter()
                .filter(|e| !e.is_special() && self.remote_marked.contains(&e.path))
                .cloned()
                .collect()
        } else {
            self.selected_remote()
                .filter(|e| !e.is_special())
                .cloned()
                .into_iter()
                .collect()
        }
    }
}

fn insert_hidden_summary_sorted<'a>(
    out: &mut Vec<&'a FileEntry>,
    hidden: &'a FileEntry,
    sort: SftpSort,
    dir_sizes: &HashMap<String, u64>,
    whale_mode: bool,
) {
    let start = usize::from(out.first().is_some_and(|e| e.is_parent));
    if whale_mode && sort == SftpSort::SizeDesc {
        let pos = out[start..]
            .iter()
            .position(|e| entry_disk_usage(e, dir_sizes) < hidden.size)
            .map(|i| start + i)
            .unwrap_or(out.len());
        out.insert(pos, hidden);
    } else {
        out.insert(start, hidden);
    }
}

pub(super) fn filter_entries<'a>(
    entries: &'a [FileEntry],
    query: &str,
    dir_sizes: &HashMap<String, u64>,
    git: Option<&GitRadar>,
    whale_mode: bool,
) -> Vec<&'a FileEntry> {
    let q = query.trim();
    if q.is_empty() {
        return entries.iter().collect();
    }
    let mut dirs_only = false;
    let mut files_only = false;
    let mut git_filter: Option<String> = None;
    let mut size_filters: Vec<(bool, u64)> = Vec::new();
    let mut excludes: Vec<String> = Vec::new();
    let mut fuzzy_parts: Vec<&str> = Vec::new();

    for tok in q.split_whitespace() {
        if tok.eq_ignore_ascii_case("d:") || tok.eq_ignore_ascii_case("type:d") {
            dirs_only = true;
        } else if tok.eq_ignore_ascii_case("f:") || tok.eq_ignore_ascii_case("type:f") {
            files_only = true;
        } else if let Some(rest) = tok
            .strip_prefix("g:")
            .or_else(|| tok.strip_prefix("G:"))
            .or_else(|| tok.strip_prefix("git:"))
            .or_else(|| tok.strip_prefix("GIT:"))
        {
            git_filter = Some(rest.to_ascii_lowercase());
        } else if let Some(sf) = parse_size_filter_token(tok) {
            size_filters.push(sf);
        } else if let Some(ex) = tok.strip_prefix('!')
            && !ex.is_empty()
        {
            excludes.push(ex.to_lowercase());
        } else {
            fuzzy_parts.push(tok);
        }
    }

    let fuzzy_query = fuzzy_parts.join(" ");
    let matcher = SkimMatcherV2::default();
    let mut scored: Vec<(i64, usize, &'a FileEntry)> = entries
        .iter()
        .enumerate()
        .filter_map(|(idx, e)| {
            if e.is_special() {
                return None;
            }
            if dirs_only && !e.is_dir {
                return None;
            }
            if files_only && e.is_dir {
                return None;
            }
            if let Some(ref gf) = git_filter {
                let badge = git.and_then(|g| g.badge_for_path(&e.path))?;
                if !badge.matches_filter(gf) {
                    return None;
                }
            }
            let sz = if whale_mode {
                entry_disk_usage(e, dir_sizes)
            } else {
                effective_entry_size(e, dir_sizes)
            };
            for &(is_gt, thresh) in &size_filters {
                if is_gt && sz < thresh {
                    return None;
                }
                if !is_gt && sz > thresh {
                    return None;
                }
            }
            let name_lower = e.name.to_lowercase();
            for ex in &excludes {
                if name_lower.contains(ex.as_str()) {
                    return None;
                }
            }
            if fuzzy_query.is_empty() {
                Some((0, idx, e))
            } else {
                matcher
                    .fuzzy_match(&e.name, &fuzzy_query)
                    .map(|score| (score, idx, e))
            }
        })
        .collect();

    if !fuzzy_query.is_empty() {
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    }
    scored.into_iter().map(|(_, _, e)| e).collect()
}
