use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use tokio::task::AbortHandle;

use super::*;

pub const MAX_DIR_SIZE_CACHE: usize = 2_048;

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
    pub dir_size_pending: HashSet<String>,
    pub dir_size_cancel: Option<Arc<AtomicBool>>,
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
        let local_entries = if load_local {
            local::list_dir(&local_dir, false, sort).unwrap_or_default()
        } else {
            Vec::new()
        };
        Self {
            active_pane: SftpPane::Local,
            show_hidden: false,
            local_dual_pane: false,
            diff_mode: false,
            whale_mode: false,
            sort,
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
            dir_size_pending: HashSet::new(),
            dir_size_cancel: None,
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
            &mut self.remote_dir_sizes
        } else {
            &mut self.local_dir_sizes
        };
        if map.len() >= MAX_DIR_SIZE_CACHE && !map.contains_key(&path) {
            // Evict oldest arbitrary half to stay bounded without O(n) LRU overhead.
            let keys: Vec<String> = map.keys().take(MAX_DIR_SIZE_CACHE / 4).cloned().collect();
            for k in keys {
                map.remove(&k);
            }
        }
        map.insert(path, size);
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
                if !e.is_parent && !basket.iter().any(|s| s.path == e.path) {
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
        filter_entries(
            src,
            &self.local_filter,
            &self.local_dir_sizes,
            self.local_git.as_ref(),
        )
    }

    pub fn visible_remote_entries(&self) -> Vec<&FileEntry> {
        let src = self
            .remote_panelized
            .as_ref()
            .map(|p| p.entries.as_slice())
            .unwrap_or(&self.remote_entries);
        filter_entries(
            src,
            &self.remote_filter,
            &self.remote_dir_sizes,
            self.remote_git.as_ref(),
        )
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
        let entries = local::list_dir(&self.local_dir, self.show_hidden, self.sort)?;
        let selected = self.selected_local().map(|e| e.path.clone());
        self.local_entries = entries;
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
                self.local_selected = position_of(left, &self.visible_local_entries()).unwrap_or(0);
            }
            SftpPane::Remote => {
                self.remote_panelized = None;
                self.remote_filter.clear();
                self.remote_marked.clear();
                self.remote_selected =
                    position_of(left, &self.visible_remote_entries()).unwrap_or(0);
            }
        }
    }

    /// Update left-pane remote directory listing while keeping marks and cursor on their entries.
    pub(super) fn update_left_remote_entries(&mut self, entries: Vec<FileEntry>) {
        let selected = self.selected_local().map(|e| e.path.clone());
        self.local_entries = entries;
        let existing: HashSet<&str> = self.local_entries.iter().map(|e| e.path.as_str()).collect();
        self.local_marked.retain(|p| existing.contains(p.as_str()));
        self.local_selected =
            position_of(selected, &self.visible_local_entries()).unwrap_or(self.local_selected);
        self.clamp_selections();
    }

    pub fn refresh_right_local(&mut self) -> anyhow::Result<()> {
        let entries = local::list_dir(&self.right_local_dir, self.show_hidden, self.sort)?;
        let selected = self.selected_remote().map(|e| e.path.clone());
        self.remote_dir = self.right_local_dir.display().to_string();
        self.remote_entries = entries;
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
            self.refresh_right_local()?;
        }
        Ok(())
    }

    pub fn disable_local_dual_pane(&mut self) {
        self.local_dual_pane = false;
        if !self.has_remote() {
            self.diff_mode = false;
            self.active_pane = SftpPane::Local;
            self.remote_entries.clear();
            self.remote_marked.clear();
            self.remote_filter.clear();
            self.remote_dir.clear();
            self.remote_selected = 0;
        }
    }

    /// Same directory, new content: the marks and the cursor stay on their entries.
    pub(super) fn update_remote_entries(&mut self, entries: Vec<FileEntry>) {
        let selected = self.selected_remote().map(|e| e.path.clone());
        self.remote_entries = entries;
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

    pub fn apply_sort(&mut self) {
        sort_entries_with_sizes(
            &mut self.local_entries,
            self.sort,
            &self.local_dir_sizes,
            self.whale_mode,
        );
        sort_entries_with_sizes(
            &mut self.remote_entries,
            self.sort,
            &self.remote_dir_sizes,
            self.whale_mode,
        );
        self.clamp_selections();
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
                .filter(|e| !e.is_parent && self.local_marked.contains(&e.path))
                .cloned()
                .collect()
        } else {
            self.selected_local()
                .filter(|e| !e.is_parent)
                .cloned()
                .into_iter()
                .collect()
        }
    }

    pub fn marked_or_selected_remote(&self) -> Vec<FileEntry> {
        if !self.remote_marked.is_empty() {
            self.remote_entries
                .iter()
                .filter(|e| !e.is_parent && self.remote_marked.contains(&e.path))
                .cloned()
                .collect()
        } else {
            self.selected_remote()
                .filter(|e| !e.is_parent)
                .cloned()
                .into_iter()
                .collect()
        }
    }
}

pub(super) fn filter_entries<'a>(
    entries: &'a [FileEntry],
    query: &str,
    dir_sizes: &HashMap<String, u64>,
    git: Option<&GitRadar>,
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
            if e.is_parent {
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
            let sz = effective_entry_size(e, dir_sizes);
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
