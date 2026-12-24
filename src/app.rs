use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use ratatui::layout::Rect;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::actions::registry::evaluate_availability;
use crate::actions::{ActionAvailability, ActionId, ActionScope, ActionSpec, all_actions};
use crate::config::bookmarks::{Bookmark, BookmarkScope, BookmarkStore};
use crate::config::history::{ConnectionKind, HistoryStore};
use crate::config::settings::{
    CliOverrides, EffectiveSettings, SettingDescriptor, SettingId, SettingKind, SortOrderConfig,
    ValidatedConfig, all_setting_descriptors, resolve_effective, save_config_atomic,
};
use crate::config::state::{LocalState, StatePresence};
use crate::config::{self, ForwardKind, ForwardRule, HostDraft, SshHost, writer};
use crate::editor::{EditorCommand, EditorTarget, MAX_EDITOR_BYTES, MiniEditor};
use crate::sftp::client::{BatchTransferContext, PREVIEW_MAX_BYTES, RemoteSftpClient};
use crate::sftp::editor::RemoteEditTemp;
use crate::sftp::sync::{RsyncJob, SyncDirection};
use crate::sftp::{
    FileEntry, SftpSort, TransferDirection, TransferProgress, join_remote_path, local,
    parent_remote_path, parse_octal_mode, sort_entries,
};
use crate::ssh::control_master::{self, ControlMasterManager};
use crate::ssh::keys::{self, SshPublicKey};
use crate::ssh::known_hosts::{self, HostKeyDiagnostic};
use crate::ssh::options::HostKeyPolicy;
use crate::ssh::ping::{self, PingStatus};
use crate::ssh::route::{self, RouteKind, RoutePolicy};
use crate::ssh::snippets::{self, Snippet, SnippetExecStatus, SnippetHostResult, SnippetStore};
use crate::ssh::tailscale::{self, TailscaleDiscovery};
use crate::ssh::telemetry::{self, HostTelemetry, TelemetryState};
use crate::ssh::tmux::{self, RemoteTmuxSession};
use crate::ssh::tunnel::{TunnelEntry, TunnelKey, TunnelManager};
use crate::ui::editor_view::EditorLayoutRect;
use crate::ui::theme::ThemeName;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveTab {
    Hosts,
    Sftp,
    Tunnels,
    Snippets,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnippetScope {
    SelectedHost,
    MarkedHosts,
    AllVisible,
}

impl SnippetScope {
    pub fn next(self, has_marked: bool) -> Self {
        match self {
            Self::SelectedHost => {
                if has_marked {
                    Self::MarkedHosts
                } else {
                    Self::AllVisible
                }
            }
            Self::MarkedHosts => Self::AllVisible,
            Self::AllVisible => Self::SelectedHost,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SelectedHost => "Selected Host",
            Self::MarkedHosts => "Marked Hosts",
            Self::AllVisible => "All Visible Hosts",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnippetFocus {
    List,
    Output,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    Alias,
    Recent,
    Latency,
}

impl SortOrder {
    pub fn next(self) -> Self {
        match self {
            Self::Alias => Self::Recent,
            Self::Recent => Self::Latency,
            Self::Latency => Self::Alias,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Alias => "Alias",
            Self::Recent => "Recent",
            Self::Latency => "Latency",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SftpPane {
    Local,
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusLevel {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct StatusMessage {
    pub level: StatusLevel,
    pub text: String,
}

pub enum PendingSuspend {
    Ssh {
        alias: String,
        target: String,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    CopyKey {
        alias: String,
        target: String,
        key: SshPublicKey,
        update_identity_file: bool,
    },
    KeygenEd25519 {
        host_alias: String,
        target_private_path: PathBuf,
        comment: String,
    },
    EditLocal {
        path: PathBuf,
    },
    EditRemote {
        temp: RemoteEditTemp,
    },
    Rsync {
        job: RsyncJob,
    },
    RemoteTmuxAttach {
        alias: String,
        target: String,
        session: String,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    TmuxCluster {
        window_name: String,
        targets: Vec<(String, String)>,
        remote_session: Option<String>,
        sync: bool,
    },
    InteractiveSftpAuth {
        alias: String,
        target: String,
        initial_path: Option<String>,
    },
}

pub struct SftpConnectPayload {
    pub client: RemoteSftpClient,
    pub start_dir: String,
    pub entries: Vec<FileEntry>,
    pub preselect_name: Option<String>,
    pub warning: Option<String>,
}

pub enum AppEvent {
    TailscaleLoaded(TailscaleDiscovery),
    RouteResolved {
        alias: String,
        kind: RouteKind,
    },
    PingResult {
        alias: String,
        status: PingStatus,
    },
    TelemetryResult {
        alias: String,
        result: Result<HostTelemetry, String>,
    },
    SnippetResult {
        run_id: u64,
        alias: String,
        status: SnippetExecStatus,
    },
    RemoteTmuxLoaded {
        alias: String,
        result: Result<Vec<RemoteTmuxSession>, String>,
    },
    RemoteTmuxOpFinished {
        alias: String,
        target: String,
        result: Result<String, String>,
    },
    SftpConnected {
        alias: String,
        target: String,
        port: u16,
        user: Option<String>,
        initial_path: Option<String>,
        allow_interactive_retry: bool,
        result: Result<Box<SftpConnectPayload>, String>,
    },
    RemoteDirLoaded {
        path: String,
        result: Result<Vec<FileEntry>, String>,
    },
    RemoteBookmarkJumpFailed {
        bookmark_index: usize,
        error: String,
    },
    TransferProgress(TransferProgress),
    TransferFinished {
        direction: TransferDirection,
        result: Result<String, String>,
    },
    RemoteOpFinished {
        result: Result<String, String>,
    },
    RemoteEditReady {
        result: Result<RemoteEditTemp, String>,
    },
    RemoteEditUploaded {
        result: Result<String, String>,
    },
    RemoteMiniEditorReady {
        result: Result<Box<MiniEditor>, String>,
    },
    RemoteMiniEditorSaved {
        result: Result<String, String>,
    },
    PreviewLoaded {
        result: Result<FilePreviewState, String>,
    },
}

#[derive(Debug, Clone)]
pub struct HostFormState {
    pub original_alias: Option<String>,
    pub draft: HostDraft,
    pub field_idx: usize,
    pub key_choices: Vec<String>,
    pub key_idx: Option<usize>,
    pub error: Option<String>,
}

impl HostFormState {
    pub const FIELD_COUNT: usize = 8;

    fn discover_key_choices(preferred: Option<&str>) -> (Vec<String>, Option<usize>) {
        let found = keys::discover_public_keys(&keys::default_ssh_dir(), preferred);
        let choices: Vec<String> = found.into_iter().map(|k| k.display_private_path).collect();
        let idx = preferred
            .filter(|p| !p.trim().is_empty())
            .and_then(|p| choices.iter().position(|c| c == p));
        (choices, idx)
    }

    pub fn new_host() -> Self {
        let (key_choices, key_idx) = Self::discover_key_choices(None);
        Self {
            original_alias: None,
            draft: HostDraft::default(),
            field_idx: 0,
            key_choices,
            key_idx,
            error: None,
        }
    }

    pub fn edit_host(host: &SshHost) -> Self {
        let (key_choices, key_idx) = Self::discover_key_choices(host.identity_file.as_deref());
        Self {
            original_alias: Some(host.alias.clone()),
            draft: host.to_draft(),
            field_idx: 0,
            key_choices,
            key_idx,
            error: None,
        }
    }

    pub fn import_tailscale_host(host: &SshHost) -> Self {
        let (key_choices, key_idx) = Self::discover_key_choices(host.identity_file.as_deref());
        Self {
            original_alias: None,
            draft: host.to_draft(),
            field_idx: 2, // Jump right to User field since Alias & HostName are pre-filled
            key_choices,
            key_idx,
            error: None,
        }
    }

    pub fn cycle_identity_key(&mut self, forward: bool) {
        if self.key_choices.is_empty() {
            return;
        }
        let len = self.key_choices.len();
        let next_idx = match self.key_idx {
            None => {
                if forward {
                    0
                } else {
                    len - 1
                }
            }
            Some(i) => {
                if forward {
                    (i + 1) % len
                } else {
                    (i + len - 1) % len
                }
            }
        };
        self.key_idx = Some(next_idx);
        self.draft.identity_file = self.key_choices[next_idx].clone();
    }

    pub fn field_mut(&mut self, idx: usize) -> &mut String {
        match idx {
            0 => &mut self.draft.alias,
            1 => &mut self.draft.hostname,
            2 => &mut self.draft.user,
            3 => &mut self.draft.port,
            4 => &mut self.draft.identity_file,
            5 => &mut self.draft.proxy_jump,
            6 => &mut self.draft.tags,
            _ => &mut self.draft.landing_dir,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TunnelFormState {
    pub host_choices: Vec<String>,
    pub host_idx: usize,
    pub kind: ForwardKind,
    pub spec: String,
    pub persist_to_config: bool,
    pub field_idx: usize,
    pub error: Option<String>,
}

impl TunnelFormState {
    pub const FIELD_COUNT: usize = 4;

    pub fn new(hosts: &[SshHost], preferred_host: Option<&str>) -> Self {
        let host_choices: Vec<String> = hosts.iter().map(|h| h.alias.clone()).collect();
        let host_idx = preferred_host
            .and_then(|pref| host_choices.iter().position(|h| h == pref))
            .unwrap_or(0);
        Self {
            host_choices,
            host_idx,
            kind: ForwardKind::Local,
            spec: String::new(),
            persist_to_config: true,
            field_idx: 2,
            error: None,
        }
    }

    pub fn selected_host(&self) -> Option<&str> {
        self.host_choices.get(self.host_idx).map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct CopyKeyModalState {
    pub host_alias: String,
    pub ssh_target: String,
    pub host_read_only: bool,
    pub keys: Vec<SshPublicKey>,
    pub selected: usize,
    pub update_identity_file: bool,
}

#[derive(Debug, Clone)]
pub struct FilePreviewState {
    pub name: String,
    pub path: String,
    pub is_remote: bool,
    pub size: u64,
    pub truncated: bool,
    pub is_binary: bool,
    pub lines: Vec<String>,
    pub scroll: usize,
}

impl FilePreviewState {
    pub fn from_bytes(
        name: String,
        path: String,
        is_remote: bool,
        size: u64,
        bytes: &[u8],
        truncated: bool,
    ) -> Self {
        let sample_len = bytes.len().min(8192);
        let is_binary = bytes[..sample_len].contains(&0);

        let lines = if is_binary {
            format_hex_preview(&bytes[..bytes.len().min(512)])
        } else {
            let text = String::from_utf8_lossy(bytes);
            let mut out: Vec<String> = text.lines().map(|l| l.replace('\t', "    ")).collect();
            if out.is_empty() {
                out.push("(empty file)".to_string());
            }
            out
        };

        Self {
            name,
            path,
            is_remote,
            size,
            truncated,
            is_binary,
            lines,
            scroll: 0,
        }
    }
}

fn format_hex_preview(bytes: &[u8]) -> Vec<String> {
    let mut lines = vec![
        "Binary file detected — showing hex dump of first bytes:".to_string(),
        String::new(),
    ];
    for (row, chunk) in bytes.chunks(16).enumerate() {
        let mut hex_part = String::with_capacity(48);
        let mut ascii_part = String::with_capacity(16);
        for (i, &b) in chunk.iter().enumerate() {
            if i == 8 {
                hex_part.push(' ');
            }
            hex_part.push_str(&format!("{b:02x} "));
            ascii_part.push(if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '.'
            });
        }
        lines.push(format!("{:08x}  {:<49} |{ascii_part}|", row * 16, hex_part));
    }
    lines
}

#[derive(Debug, Clone)]
pub struct SnippetFormState {
    pub edit_index: Option<usize>,
    pub name: String,
    pub command: String,
    pub description: String,
    pub field_idx: usize,
    pub error: Option<String>,
}

impl SnippetFormState {
    pub const FIELD_COUNT: usize = 3;

    pub fn new_snippet() -> Self {
        Self {
            edit_index: None,
            name: String::new(),
            command: String::new(),
            description: String::new(),
            field_idx: 0,
            error: None,
        }
    }

    pub fn edit_snippet(index: usize, snippet: &Snippet) -> Self {
        Self {
            edit_index: Some(index),
            name: snippet.name.clone(),
            command: snippet.command.clone(),
            description: snippet.description.clone(),
            field_idx: 0,
            error: None,
        }
    }

    pub fn field_mut(&mut self, idx: usize) -> &mut String {
        match idx {
            0 => &mut self.name,
            1 => &mut self.command,
            _ => &mut self.description,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RemoteTmuxModalState {
    pub host_alias: String,
    pub ssh_target: String,
    pub loading: bool,
    pub sessions: Vec<RemoteTmuxSession>,
    pub selected: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum DeleteAction {
    Host {
        alias: String,
    },
    LocalEntries {
        entries: Vec<(PathBuf, String, bool)>,
    },
    RemoteEntries {
        entries: Vec<(String, String, bool)>,
    },
    Tunnel {
        entry: TunnelEntry,
    },
    Snippet {
        index: usize,
        name: String,
    },
    RemoteTmuxSession {
        alias: String,
        target: String,
        session_name: String,
    },
    Bookmark {
        index: usize,
        name: String,
    },
    QuitApp,
}

#[derive(Debug, Clone)]
pub enum InputAction {
    MkdirLocal,
    MkdirRemote,
    NewFileLocal,
    NewFileRemote,
    RenameLocal {
        old_path: PathBuf,
    },
    RenameRemote {
        old_path: String,
    },
    GoToLocalPath,
    GoToRemotePath,
    ChmodLocal {
        path: PathBuf,
        name: String,
    },
    ChmodRemote {
        path: String,
        name: String,
    },
    GenerateSshKey {
        host_alias: String,
    },
    NewRemoteTmuxSession {
        alias: String,
        target: String,
    },
    RenameRemoteTmuxSession {
        alias: String,
        target: String,
        old_name: String,
    },
    OverrideHostUser {
        alias: String,
    },
}

#[derive(Debug, Clone)]
pub struct OverwriteGuardState {
    pub direction: TransferDirection,
    pub items: Vec<FileEntry>,
    pub conflicts: Vec<String>,
    pub destination_label: String,
    pub is_prod_host: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSnapshot {
    pub tab: ActiveTab,
    pub host_alias: Option<String>,
    pub remote_alias: Option<String>,
    pub entry_path: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PaletteItem {
    pub spec: &'static ActionSpec,
    pub availability: ActionAvailability,
}

#[derive(Debug, Clone)]
pub struct PaletteState {
    pub query: String,
    pub selected: usize,
    pub target_header: Option<String>,
    pub snapshot: TargetSnapshot,
    pub warning: Option<String>,
    pub restore_search_active: bool,
    pub restore_sftp_filter_active: bool,
}

#[derive(Debug, Clone)]
pub struct BookmarksModalState {
    pub query: String,
    pub selected: usize,
    pub remote_alias: Option<String>,
}

#[derive(Debug, Clone)]
pub struct BookmarkFormState {
    pub edit_index: Option<usize>,
    pub name: String,
    pub path: String,
    pub scope: BookmarkScope,
    pub remote_alias: Option<String>,
    pub field_idx: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HistoryModalState {
    pub query: String,
    pub selected: usize,
    pub confirm_clear: bool,
}

#[derive(Debug, Clone)]
pub struct InteractiveAuthModalState {
    pub alias: String,
    pub target: String,
    pub initial_path: Option<String>,
    pub error_summary: String,
}

#[derive(Debug, Clone)]
pub struct HostKeyDiagModalState {
    pub diagnostic: HostKeyDiagnostic,
    pub verified_out_of_band: bool,
}

#[derive(Debug, Clone)]
pub struct SettingsModalState {
    pub descriptors: Vec<SettingDescriptor>,
    pub filter: String,
    pub filter_active: bool,
    pub selected: usize,
    pub editing_buffer: Option<String>,
    pub feedback: Option<String>,
    pub error: Option<String>,
}

pub enum Modal {
    None,
    Help(usize),
    Palette(PaletteState),
    Settings(SettingsModalState),
    Bookmarks(BookmarksModalState),
    BookmarkForm(BookmarkFormState),
    History(HistoryModalState),
    InteractiveAuthRetry(InteractiveAuthModalState),
    HostKeyDiag(HostKeyDiagModalState),
    HostForm(HostFormState),
    TunnelForm(TunnelFormState),
    CopyKey(CopyKeyModalState),
    FilePreview(FilePreviewState),
    SnippetForm(SnippetFormState),
    SyncConfirm(RsyncJob),
    OverwriteGuard(OverwriteGuardState),
    MiniEditor(Box<MiniEditor>),
    RemoteTmux(RemoteTmuxModalState),
    Confirm {
        title: String,
        message: String,
        action: DeleteAction,
    },
    Input {
        title: String,
        prompt: String,
        value: String,
        action: InputAction,
    },
}

pub struct SftpState {
    pub active_pane: SftpPane,
    pub show_hidden: bool,
    pub diff_mode: bool,
    pub sort: SftpSort,
    pub filter_active: bool,
    pub local_filter: String,
    pub remote_filter: String,
    pub local_marked: HashSet<String>,
    pub remote_marked: HashSet<String>,
    pub local_dir: PathBuf,
    pub local_entries: Vec<FileEntry>,
    pub local_selected: usize,
    pub remote_alias: Option<String>,
    pub remote_target: Option<String>,
    pub remote_client: Option<RemoteSftpClient>,
    pub remote_dir: String,
    pub remote_entries: Vec<FileEntry>,
    pub remote_selected: usize,
    pub connecting: bool,
    pub busy_label: Option<String>,
    pub transfer: Option<TransferProgress>,
    pub transfer_cancel: Option<Arc<AtomicBool>>,
}

impl SftpState {
    pub fn new() -> Self {
        let local_dir = std::env::current_dir()
            .or_else(|_| dirs::home_dir().ok_or_else(|| std::io::Error::other("no home")))
            .unwrap_or_else(|_| PathBuf::from("."));
        let sort = SftpSort::Name;
        let local_entries = local::list_dir(&local_dir, false, sort).unwrap_or_default();
        Self {
            active_pane: SftpPane::Local,
            show_hidden: false,
            diff_mode: false,
            sort,
            filter_active: false,
            local_filter: String::new(),
            remote_filter: String::new(),
            local_marked: HashSet::new(),
            remote_marked: HashSet::new(),
            local_dir,
            local_entries,
            local_selected: 0,
            remote_alias: None,
            remote_target: None,
            remote_client: None,
            remote_dir: String::new(),
            remote_entries: Vec::new(),
            remote_selected: 0,
            connecting: false,
            busy_label: None,
            transfer: None,
            transfer_cancel: None,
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
        filter_entries(&self.local_entries, &self.local_filter)
    }

    pub fn visible_remote_entries(&self) -> Vec<&FileEntry> {
        filter_entries(&self.remote_entries, &self.remote_filter)
    }

    pub fn refresh_local(&mut self) -> anyhow::Result<()> {
        let entries = local::list_dir(&self.local_dir, self.show_hidden, self.sort)?;
        self.local_entries = entries;
        // Retain only marks that still exist
        let existing: HashSet<&str> = self.local_entries.iter().map(|e| e.path.as_str()).collect();
        self.local_marked.retain(|p| existing.contains(p.as_str()));
        let vis_len = self.visible_local_entries().len();
        if self.local_selected >= vis_len {
            self.local_selected = vis_len.saturating_sub(1);
        }
        Ok(())
    }

    pub fn apply_sort(&mut self) {
        sort_entries(&mut self.local_entries, self.sort);
        sort_entries(&mut self.remote_entries, self.sort);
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

fn filter_entries<'a>(entries: &'a [FileEntry], query: &str) -> Vec<&'a FileEntry> {
    let q = query.trim();
    if q.is_empty() {
        return entries.iter().collect();
    }
    let matcher = SkimMatcherV2::default();
    entries
        .iter()
        .filter(|e| !e.is_parent && matcher.fuzzy_match(&e.name, q).is_some())
        .collect()
}

#[derive(Debug, Default, Clone)]
pub struct UiRects {
    pub header: Rect,
    pub hosts_table: Rect,
    /// Maps each visual row (0-indexed from first body row) to index in `filtered_host_indices()`.
    /// `None` represents a non-selectable group header row.
    pub hosts_row_map: Vec<Option<usize>>,
    pub hosts_scroll_offset: usize,
    pub sftp_local: Rect,
    pub sftp_local_offset: usize,
    pub sftp_remote: Rect,
    pub sftp_remote_offset: usize,
    pub tunnels_table: Rect,
    pub tunnels_offset: usize,
    pub snippets_list: Rect,
    pub snippets_list_offset: usize,
    pub snippets_output: Rect,
    pub editor: EditorLayoutRect,
}

impl UiRects {
    pub fn contains(rect: Rect, col: u16, row: u16) -> bool {
        rect.width > 0
            && rect.height > 0
            && col >= rect.x
            && col < rect.x.saturating_add(rect.width)
            && row >= rect.y
            && row < rect.y.saturating_add(rect.height)
    }

    /// Convert a click inside a bordered table (1 top border + 1 header row) to a visible row index.
    pub fn table_body_row(rect: Rect, col: u16, row: u16) -> Option<usize> {
        if !Self::contains(rect, col, row) {
            return None;
        }
        let body_start = rect.y.saturating_add(2); // top border + table header
        let body_end = rect.y.saturating_add(rect.height.saturating_sub(1)); // bottom border
        if row >= body_start && row < body_end {
            Some((row - body_start) as usize)
        } else {
            None
        }
    }
}

pub struct App {
    pub should_quit: bool,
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
    pub group_by_host: bool,
    pub show_inspector: bool,
    pub host_selected: usize,

    // SFTP tab state
    pub sftp: SftpState,

    // Tunnels tab state
    pub tunnels: TunnelManager,
    pub tunnel_selected: usize,

    // Snippets tab state
    pub snippets: SnippetStore,
    pub snippet_selected: usize,
    pub snippet_scope: SnippetScope,
    pub snippet_focus: SnippetFocus,
    pub snippet_run_id: u64,
    pub snippet_last_command: Option<String>,
    pub snippet_results: Vec<SnippetHostResult>,
    pub snippet_output_scroll: usize,

    // Overlays & status
    pub modal: Modal,
    pub status: StatusMessage,
    pub pending_suspend: Option<PendingSuspend>,

    // Mouse hit-testing & double-click tracking
    pub ui_rects: UiRects,
    pub last_click: Option<(Instant, u16, u16)>,

    // Async event plumbing
    pub event_tx: UnboundedSender<AppEvent>,
    pub event_rx: UnboundedReceiver<AppEvent>,
}

impl App {
    pub fn new(custom_config: Option<PathBuf>) -> anyhow::Result<Self> {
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
                "No hosts in {} — press 'a' to add one",
                config_path.display()
            )
        } else {
            format!(
                "Loaded {} host(s) from {}",
                hosts.len(),
                config_path.display()
            )
        };

        let mut app = Self {
            should_quit: false,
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
            group_by_host: true,
            show_inspector: true,
            host_selected: 0,
            sftp: SftpState::new(),
            tunnels: TunnelManager::new(custom_config),
            tunnel_selected: 0,
            snippets,
            snippet_selected: 0,
            snippet_scope: SnippetScope::SelectedHost,
            snippet_focus: SnippetFocus::List,
            snippet_run_id: 0,
            snippet_last_command: None,
            snippet_results: Vec::new(),
            snippet_output_scroll: 0,
            modal: Modal::None,
            status: StatusMessage {
                level: StatusLevel::Info,
                text: status_text,
            },
            pending_suspend: None,
            ui_rects: UiRects::default(),
            last_click: None,
            event_tx,
            event_rx,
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
        self.group_by_host = eff.group_by_host.value;
        self.show_inspector = eff.show_inspector.value;
        self.sftp.show_hidden = eff.sftp_show_hidden.value;
        if let Some(dir) = &eff.sftp_default_local_dir.value
            && dir.is_dir()
        {
            self.sftp.local_dir = dir.clone();
        }
        let _ = self.sftp.refresh_local();
        self.settings = eff;
        self.rebuild_merged_hosts();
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

    pub fn set_info(&mut self, msg: impl Into<String>) {
        self.status = StatusMessage {
            level: StatusLevel::Info,
            text: msg.into(),
        };
    }

    pub fn set_success(&mut self, msg: impl Into<String>) {
        self.status = StatusMessage {
            level: StatusLevel::Success,
            text: msg.into(),
        };
    }

    pub fn set_error(&mut self, msg: impl Into<String>) {
        self.status = StatusMessage {
            level: StatusLevel::Error,
            text: msg.into(),
        };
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

    pub fn filtered_host_indices(&self) -> Vec<usize> {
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
        if !self.group_by_host {
            return base;
        }
        group_indices_by_host(&self.hosts, base)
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
        let snip_len = self.snippets.snippets.len();
        if self.snippet_selected >= snip_len {
            self.snippet_selected = snip_len.saturating_sub(1);
        }
        self.sftp.clamp_selections();
    }

    pub fn selected_snippet(&self) -> Option<&Snippet> {
        self.snippets.snippets.get(self.snippet_selected)
    }

    pub fn snippet_target_hosts(&self) -> Vec<SshHost> {
        match self.snippet_scope {
            SnippetScope::SelectedHost => self.selected_host().cloned().into_iter().collect(),
            SnippetScope::MarkedHosts => {
                if self.marked_hosts.is_empty() {
                    self.selected_host().cloned().into_iter().collect()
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

    pub fn effective_ssh_target(&self, host: &SshHost) -> String {
        if !route::has_distinct_tailscale_route(host) {
            return host.ssh_target();
        }
        match self.route_policy_for(&host.alias) {
            RoutePolicy::ForceConfig => host.ssh_target(),
            RoutePolicy::ForceTailscale => {
                route::tailscale_fallback_target(host).unwrap_or_else(|| host.ssh_target())
            }
            RoutePolicy::AutoTsFirst => {
                let ts_online = host.tailscale.as_ref().is_some_and(|t| t.online);
                if ts_online {
                    route::tailscale_fallback_target(host).unwrap_or_else(|| host.ssh_target())
                } else {
                    host.ssh_target()
                }
            }
            RoutePolicy::AutoLanFirst => {
                if self.route_cache.get(&host.alias) == Some(&RouteKind::TailscaleFallback)
                    && let Some(ts_target) = route::tailscale_fallback_target(host)
                {
                    return ts_target;
                }
                host.ssh_target()
            }
        }
    }

    pub fn resolve_ssh_target(&self, alias: &str) -> String {
        self.hosts
            .iter()
            .find(|h| h.alias == alias)
            .map(|h| self.effective_ssh_target(h))
            .unwrap_or_else(|| alias.to_string())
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

    pub fn on_tick(&mut self) {
        let exited = self.tunnels.poll_statuses();
        for (key, msg) in exited {
            self.set_error(format!(
                "Tunnel {} {} stopped: {msg}",
                key.host_alias, key.rule.spec
            ));
        }
    }

    pub fn handle_async_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::TailscaleLoaded(discovery) => self.apply_tailscale_discovery(discovery),
            AppEvent::RouteResolved { alias, kind } => {
                self.route_cache.insert(alias.clone(), kind);
                if self.sftp.remote_alias.as_deref() == Some(alias.as_str()) {
                    self.sftp.remote_target = Some(self.resolve_ssh_target(&alias));
                }
            }
            AppEvent::PingResult { alias, status } => {
                match &status {
                    PingStatus::Online(_) => {
                        self.route_cache.insert(alias.clone(), RouteKind::Config);
                    }
                    PingStatus::OnlineTailscale(_) => {
                        self.route_cache
                            .insert(alias.clone(), RouteKind::TailscaleFallback);
                    }
                    _ => {}
                }
                self.pings.insert(alias, status);
            }
            AppEvent::TelemetryResult { alias, result } => match result {
                Ok(data) => {
                    self.telemetry
                        .insert(alias.clone(), TelemetryState::Ready(data));
                    self.set_success(format!("Telemetry updated for '{alias}'"));
                }
                Err(err) => {
                    self.telemetry
                        .insert(alias.clone(), TelemetryState::Error(err.clone()));
                    self.set_error(format!("Telemetry '{alias}': {err}"));
                }
            },
            AppEvent::SnippetResult {
                run_id,
                alias,
                status,
            } => {
                if run_id != self.snippet_run_id {
                    return;
                }
                if let Some(entry) = self.snippet_results.iter_mut().find(|r| r.alias == alias) {
                    entry.status = status;
                }
                let done_count = self
                    .snippet_results
                    .iter()
                    .filter(|r| !matches!(r.status, SnippetExecStatus::Running))
                    .count();
                let total = self.snippet_results.len();
                if done_count == total {
                    let ok_count = self
                        .snippet_results
                        .iter()
                        .filter(|r| {
                            matches!(r.status, SnippetExecStatus::Done { exit_code: 0, .. })
                        })
                        .count();
                    self.set_success(format!("Snippet finished: {ok_count}/{total} succeeded"));
                }
            }
            AppEvent::RemoteTmuxLoaded { alias, result } => {
                if let Modal::RemoteTmux(ref mut state) = self.modal
                    && state.host_alias == alias
                {
                    state.loading = false;
                    match result {
                        Ok(sessions) => {
                            state.sessions = sessions;
                            state.error = None;
                            if state.selected >= state.sessions.len() {
                                state.selected = state.sessions.len().saturating_sub(1);
                            }
                        }
                        Err(err) => {
                            state.error = Some(err);
                        }
                    }
                }
            }
            AppEvent::RemoteTmuxOpFinished {
                alias,
                target,
                result,
            } => match result {
                Ok(msg) => {
                    self.set_success(msg);
                    self.open_remote_tmux_modal_raw(alias, target);
                }
                Err(err) => self.set_error(err),
            },
            AppEvent::SftpConnected {
                alias,
                target,
                port,
                user,
                initial_path,
                allow_interactive_retry,
                result,
            } => {
                self.sftp.connecting = false;
                match result {
                    Ok(payload) => {
                        let SftpConnectPayload {
                            client,
                            start_dir,
                            entries,
                            preselect_name,
                            warning,
                        } = *payload;
                        self.sftp.remote_alias = Some(alias.clone());
                        self.sftp.remote_target = Some(target);
                        self.sftp.remote_client = Some(client);
                        self.sftp.remote_dir = start_dir.clone();
                        self.sftp.remote_entries = entries;
                        self.sftp.remote_filter.clear();
                        self.sftp.remote_marked.clear();
                        if let Some(ref name) = preselect_name
                            && name.starts_with('.')
                        {
                            self.sftp.show_hidden = true;
                        }
                        self.sftp.remote_selected = preselect_name
                            .as_deref()
                            .and_then(|name| {
                                self.sftp
                                    .visible_remote_entries()
                                    .iter()
                                    .position(|e| e.name == name)
                            })
                            .unwrap_or(0);
                        self.sftp.active_pane = SftpPane::Remote;
                        self.local_state.record_connection(&alias);
                        self.record_history(&alias, user.as_deref(), ConnectionKind::Sftp, None);
                        if let Some(warn) = warning {
                            self.set_info(format!(
                                "SFTP connected to {alias} ({start_dir}) — ⚠ {warn}"
                            ));
                        } else {
                            self.set_success(format!("SFTP connected to {alias} ({start_dir})"));
                        }
                    }
                    Err(err) => {
                        if let Some(diag) =
                            known_hosts::parse_changed_host_key(&err, &alias, &target, port)
                        {
                            self.modal = Modal::HostKeyDiag(HostKeyDiagModalState {
                                diagnostic: diag,
                                verified_out_of_band: false,
                            });
                            self.set_error(format!(
                                "Host key changed for '{alias}' — connection aborted"
                            ));
                        } else if allow_interactive_retry
                            && self.settings.sftp_interactive_auth.value
                            && std::io::stdin().is_terminal()
                            && control_master::is_interactive_auth_error(&err)
                        {
                            let summary = err.lines().next().unwrap_or(&err).trim().to_string();
                            self.modal = Modal::InteractiveAuthRetry(InteractiveAuthModalState {
                                alias: alias.clone(),
                                target,
                                initial_path,
                                error_summary: summary,
                            });
                            self.set_info(format!(
                                "SFTP auth refused for '{alias}' — interactive OpenSSH retry available"
                            ));
                        } else {
                            self.set_error(err);
                        }
                    }
                }
            }
            AppEvent::RemoteBookmarkJumpFailed {
                bookmark_index,
                error,
            } => {
                self.sftp.busy_label = None;
                self.set_error(format!(
                    "Bookmark path inaccessible ({error}) — edit bookmark below"
                ));
                if let Some(bm) = self.bookmarks.bookmarks.get(bookmark_index).cloned() {
                    self.modal = Modal::BookmarkForm(BookmarkFormState {
                        edit_index: Some(bookmark_index),
                        name: bm.name,
                        path: bm.path,
                        scope: bm.scope,
                        remote_alias: self.sftp.remote_alias.clone(),
                        field_idx: 1,
                        error: Some(error),
                    });
                }
            }
            AppEvent::RemoteDirLoaded { path, result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(entries) => {
                        let changed_dir = self.sftp.remote_dir != path;
                        self.sftp.remote_dir = path;
                        self.sftp.remote_entries = entries;
                        if changed_dir {
                            self.sftp.remote_filter.clear();
                            self.sftp.remote_marked.clear();
                            self.sftp.remote_selected = 0;
                        } else {
                            let existing: HashSet<&str> = self
                                .sftp
                                .remote_entries
                                .iter()
                                .map(|e| e.path.as_str())
                                .collect();
                            self.sftp
                                .remote_marked
                                .retain(|p| existing.contains(p.as_str()));
                            self.sftp.clamp_selections();
                        }
                    }
                    Err(err) => self.set_error(err),
                }
            }
            AppEvent::TransferProgress(progress) => {
                self.sftp.transfer = Some(progress);
            }
            AppEvent::TransferFinished { direction, result } => {
                self.sftp.transfer = None;
                self.sftp.transfer_cancel = None;
                self.sftp.busy_label = None;
                match result {
                    Ok(msg) => {
                        self.set_success(msg);
                        match direction {
                            TransferDirection::Upload => {
                                self.sftp.local_marked.clear();
                                self.trigger_remote_refresh();
                            }
                            TransferDirection::Download => {
                                self.sftp.remote_marked.clear();
                                let _ = self.sftp.refresh_local();
                            }
                        }
                    }
                    Err(err) => {
                        self.set_error(err);
                        match direction {
                            TransferDirection::Upload => self.trigger_remote_refresh(),
                            TransferDirection::Download => {
                                let _ = self.sftp.refresh_local();
                            }
                        }
                    }
                }
            }
            AppEvent::RemoteOpFinished { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(msg) => {
                        self.set_success(msg);
                        self.sftp.remote_marked.clear();
                        self.trigger_remote_refresh();
                    }
                    Err(err) => self.set_error(err),
                }
            }
            AppEvent::RemoteEditReady { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(temp) => {
                        self.pending_suspend = Some(PendingSuspend::EditRemote { temp });
                    }
                    Err(err) => self.set_error(err),
                }
            }
            AppEvent::RemoteEditUploaded { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(msg) => {
                        self.set_success(msg);
                        self.trigger_remote_refresh();
                    }
                    Err(err) => self.set_error(err),
                }
            }
            AppEvent::RemoteMiniEditorReady { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(ed) => {
                        self.modal = Modal::MiniEditor(ed);
                    }
                    Err(err) => self.set_error(err),
                }
            }
            AppEvent::RemoteMiniEditorSaved { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(msg) => {
                        if let Modal::MiniEditor(ed) = &mut self.modal {
                            ed.saving = false;
                            ed.dirty = false;
                            ed.status_hint = Some("Saved ✓".to_string());
                        }
                        self.set_success(msg);
                        self.trigger_remote_refresh();
                    }
                    Err(err) => {
                        if let Modal::MiniEditor(ed) = &mut self.modal {
                            ed.saving = false;
                            ed.status_hint = Some(format!("Save failed: {err}"));
                        }
                        self.set_error(err);
                    }
                }
            }
            AppEvent::PreviewLoaded { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(preview) => {
                        self.modal = Modal::FilePreview(preview);
                    }
                    Err(err) => self.set_error(err),
                }
            }
        }
    }

    pub fn finish_remote_edit(&mut self, temp: RemoteEditTemp) {
        match temp.read_if_modified() {
            Ok(Some(new_bytes)) => {
                let Some(client) = self.sftp.remote_client.clone() else {
                    self.set_error("SFTP session closed; could not re-upload edited file");
                    return;
                };
                let remote_path = temp.remote_path.clone();
                let file_name = temp.file_name.clone();
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Uploading {file_name}..."));
                self.set_info(format!("Uploading changes to {file_name}..."));
                tokio::spawn(async move {
                    let _keep_temp_alive = temp;
                    let result = client
                        .write_bytes(&remote_path, &new_bytes)
                        .await
                        .map(|()| format!("Saved & uploaded '{file_name}'"))
                        .map_err(|e| format!("Upload failed: {e}"));
                    let _ = tx.send(AppEvent::RemoteEditUploaded { result });
                });
            }
            Ok(None) => {
                self.set_info(format!("No changes made to '{}'", temp.file_name));
            }
            Err(err) => {
                self.set_error(format!("Failed to read edited file: {err}"));
            }
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && key.code == KeyCode::Char('c')
            && !matches!(self.modal, Modal::MiniEditor(_))
        {
            self.should_quit = true;
            return;
        }

        if !matches!(self.modal, Modal::None) {
            self.handle_modal_key(key);
            return;
        }

        // Allow opening Command Palette (`Ctrl+P`) even while search/filter input is focused,
        // preserving search/filter state on Esc (Spec §2).
        if self.settings.keybindings.lookup_global(key) == Some(ActionId::CommandPalette) {
            self.open_command_palette();
            return;
        }

        if self.active_tab == ActiveTab::Hosts && self.search_active {
            self.handle_search_key(key);
            return;
        }

        if self.active_tab == ActiveTab::Sftp && self.sftp.filter_active {
            self.handle_sftp_filter_key(key);
            return;
        }

        if let Some(action) = self.settings.keybindings.lookup_global(key) {
            self.execute_action(action);
            return;
        }

        let scope = ActionScope::from_tab(self.active_tab);
        if let Some(action) = self.settings.keybindings.lookup(scope, key) {
            self.execute_action(action);
            return;
        }

        match self.active_tab {
            ActiveTab::Hosts => self.handle_hosts_key(key),
            ActiveTab::Sftp => self.handle_sftp_key(key),
            ActiveTab::Tunnels => self.handle_tunnels_key(key),
            ActiveTab::Snippets => self.handle_snippets_key(key),
        }
    }

    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        let col = mouse.column;
        let row = mouse.row;

        // If a modal is open, only handle scroll wheel inside scrollable modals
        if !matches!(self.modal, Modal::None) {
            self.handle_modal_mouse(mouse);
            return;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => self.handle_mouse_scroll(col, row, true),
            MouseEventKind::ScrollDown => self.handle_mouse_scroll(col, row, false),
            MouseEventKind::Down(MouseButton::Left) => {
                let now = Instant::now();
                let is_double = self.last_click.is_some_and(|(t, c, r)| {
                    c == col && r == row && now.duration_since(t) <= Duration::from_millis(400)
                });
                self.last_click = if is_double {
                    None
                } else {
                    Some((now, col, row))
                };
                self.handle_mouse_left_click(col, row, is_double);
            }
            _ => {}
        }
    }

    fn handle_modal_mouse(&mut self, mouse: MouseEvent) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            Modal::FilePreview(mut preview) => {
                let max_scroll = preview.lines.len().saturating_sub(1);
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        preview.scroll = preview.scroll.saturating_sub(3);
                    }
                    MouseEventKind::ScrollDown => {
                        preview.scroll = (preview.scroll + 3).min(max_scroll);
                    }
                    _ => {}
                }
                self.modal = Modal::FilePreview(preview);
            }
            Modal::CopyKey(mut state) => {
                let len = state.keys.len();
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = (state.selected + len - 1) % len;
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1) % len;
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::CopyKey(state);
            }
            Modal::Help(mut scroll) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => scroll = scroll.saturating_sub(3),
                    MouseEventKind::ScrollDown => scroll = scroll.saturating_add(3),
                    _ => {}
                }
                self.modal = Modal::Help(scroll);
            }
            Modal::Settings(mut state) => {
                let len = self.filtered_settings(&state).len();
                if len > 0 && state.editing_buffer.is_none() {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = state.selected.saturating_sub(1);
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1).min(len - 1);
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::Settings(state);
            }
            Modal::MiniEditor(mut editor) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => editor.scroll_lines(-3),
                    MouseEventKind::ScrollDown => editor.scroll_lines(3),
                    MouseEventKind::Down(MouseButton::Left)
                    | MouseEventKind::Drag(MouseButton::Left) => {
                        let rect = self.ui_rects.editor.text_area;
                        if UiRects::contains(rect, mouse.column, mouse.row) {
                            let rel_col = mouse.column.saturating_sub(rect.x) as usize;
                            let rel_row = mouse.row.saturating_sub(rect.y) as usize;
                            let extend = matches!(mouse.kind, MouseEventKind::Drag(_));
                            if let Some(&(logical_row, start_col)) =
                                self.ui_rects.editor.visual_row_map.get(rel_row)
                            {
                                editor.set_cursor_from_mouse(
                                    logical_row,
                                    start_col + rel_col,
                                    extend,
                                );
                            }
                        }
                    }
                    _ => {}
                }
                self.modal = Modal::MiniEditor(editor);
            }
            Modal::RemoteTmux(mut state) => {
                let len = state.sessions.len();
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = (state.selected + len - 1) % len;
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1) % len;
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::RemoteTmux(state);
            }
            other => {
                self.modal = other;
            }
        }
    }

    fn handle_mouse_scroll(&mut self, col: u16, row: u16, up: bool) {
        match self.active_tab {
            ActiveTab::Hosts => {
                let len = self.filtered_host_indices().len();
                if len > 0 {
                    if up {
                        self.host_selected = self.host_selected.saturating_sub(1);
                    } else {
                        self.host_selected = (self.host_selected + 1).min(len - 1);
                    }
                }
            }
            ActiveTab::Sftp => {
                if UiRects::contains(self.ui_rects.sftp_local, col, row) {
                    self.sftp.active_pane = SftpPane::Local;
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        if up {
                            self.sftp.local_selected = self.sftp.local_selected.saturating_sub(1);
                        } else {
                            self.sftp.local_selected = (self.sftp.local_selected + 1).min(len - 1);
                        }
                    }
                } else if UiRects::contains(self.ui_rects.sftp_remote, col, row) {
                    self.sftp.active_pane = SftpPane::Remote;
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        if up {
                            self.sftp.remote_selected = self.sftp.remote_selected.saturating_sub(1);
                        } else {
                            self.sftp.remote_selected =
                                (self.sftp.remote_selected + 1).min(len - 1);
                        }
                    }
                }
            }
            ActiveTab::Tunnels => {
                let len = self.tunnels.entries(&self.hosts).len();
                if len > 0 {
                    if up {
                        self.tunnel_selected = self.tunnel_selected.saturating_sub(1);
                    } else {
                        self.tunnel_selected = (self.tunnel_selected + 1).min(len - 1);
                    }
                }
            }
            ActiveTab::Snippets => {
                if UiRects::contains(self.ui_rects.snippets_output, col, row) {
                    self.snippet_focus = SnippetFocus::Output;
                    if up {
                        self.snippet_output_scroll = self.snippet_output_scroll.saturating_sub(3);
                    } else {
                        self.snippet_output_scroll = self.snippet_output_scroll.saturating_add(3);
                    }
                } else {
                    self.snippet_focus = SnippetFocus::List;
                    let len = self.snippets.snippets.len();
                    if len > 0 {
                        if up {
                            self.snippet_selected = self.snippet_selected.saturating_sub(1);
                        } else {
                            self.snippet_selected = (self.snippet_selected + 1).min(len - 1);
                        }
                    }
                }
            }
        }
    }

    fn handle_mouse_left_click(&mut self, col: u16, row: u16, is_double: bool) {
        // 1. Header tab bar clicks
        if UiRects::contains(self.ui_rects.header, col, row) {
            let rel_x = col.saturating_sub(self.ui_rects.header.x + 1);
            let files_label_len = match &self.sftp.remote_alias {
                Some(alias) if self.sftp.remote_client.is_some() => {
                    format!(" [2] Files ({alias}) ").len() as u16
                }
                _ => " [2] Files ".len() as u16,
            };
            let tunnel_count = self.tunnels.active_count();
            let tunnels_label_len = if tunnel_count > 0 {
                format!(" [3] Tunnels ({tunnel_count} active) ").len() as u16
            } else {
                " [3] Tunnels ".len() as u16
            };
            let t0_end = " [1] Hosts ".len() as u16;
            let t1_end = t0_end + 3 + files_label_len;
            let t2_end = t1_end + 3 + tunnels_label_len;
            let t3_end = t2_end + 3 + " [4] Snippets ".len() as u16;

            if rel_x < t0_end {
                self.active_tab = ActiveTab::Hosts;
                self.search_active = false;
            } else if rel_x < t1_end {
                self.active_tab = ActiveTab::Sftp;
                self.search_active = false;
            } else if rel_x < t2_end {
                self.active_tab = ActiveTab::Tunnels;
                self.search_active = false;
                self.clamp_selections();
            } else if rel_x < t3_end {
                self.active_tab = ActiveTab::Snippets;
                self.search_active = false;
                if !self.marked_hosts.is_empty() {
                    self.snippet_scope = SnippetScope::MarkedHosts;
                }
                self.clamp_selections();
            }
            return;
        }

        match self.active_tab {
            ActiveTab::Hosts => {
                if let Some(rel_row) = UiRects::table_body_row(self.ui_rects.hosts_table, col, row)
                {
                    let visual_idx = self.ui_rects.hosts_scroll_offset + rel_row;
                    if let Some(Some(host_pos)) = self.ui_rects.hosts_row_map.get(visual_idx) {
                        self.host_selected = *host_pos;
                        self.search_active = false;
                        if is_double && let Some(host) = self.selected_host().cloned() {
                            self.launch_ssh_for_host(&host);
                        }
                    }
                }
            }
            ActiveTab::Sftp => {
                if UiRects::contains(self.ui_rects.sftp_local, col, row) {
                    self.sftp.active_pane = SftpPane::Local;
                    self.sftp.filter_active = false;
                    if let Some(rel_row) =
                        UiRects::table_body_row(self.ui_rects.sftp_local, col, row)
                    {
                        let idx = self.ui_rects.sftp_local_offset + rel_row;
                        if idx < self.sftp.visible_local_entries().len() {
                            self.sftp.local_selected = idx;
                            if is_double
                                && let Some(entry) = self.sftp.selected_local().cloned()
                                && entry.is_dir
                            {
                                self.sftp.local_dir = PathBuf::from(&entry.path);
                                self.sftp.local_filter.clear();
                                self.sftp.local_marked.clear();
                                self.sftp.local_selected = 0;
                                if let Err(err) = self.sftp.refresh_local() {
                                    self.set_error(err.to_string());
                                }
                            }
                        }
                    }
                } else if UiRects::contains(self.ui_rects.sftp_remote, col, row) {
                    self.sftp.active_pane = SftpPane::Remote;
                    self.sftp.filter_active = false;
                    if let Some(rel_row) =
                        UiRects::table_body_row(self.ui_rects.sftp_remote, col, row)
                    {
                        let idx = self.ui_rects.sftp_remote_offset + rel_row;
                        if idx < self.sftp.visible_remote_entries().len() {
                            self.sftp.remote_selected = idx;
                            if is_double
                                && let Some(entry) = self.sftp.selected_remote().cloned()
                                && entry.is_dir
                            {
                                self.load_remote_dir(entry.path);
                            }
                        }
                    }
                }
            }
            ActiveTab::Tunnels => {
                if let Some(rel_row) =
                    UiRects::table_body_row(self.ui_rects.tunnels_table, col, row)
                {
                    let idx = self.ui_rects.tunnels_offset + rel_row;
                    let entries = self.tunnels.entries(&self.hosts);
                    if idx < entries.len() {
                        self.tunnel_selected = idx;
                        if is_double {
                            let entry = &entries[idx];
                            let target = self.resolve_ssh_target(&entry.key.host_alias);
                            let hk = self.host_key_policy();
                            match self.tunnels.toggle(&entry.key, &target, hk) {
                                Ok(true) => self.set_success(format!(
                                    "Started {} tunnel on {} ({})",
                                    entry.key.rule.kind.label(),
                                    entry.key.host_alias,
                                    entry.key.rule.spec
                                )),
                                Ok(false) => self.set_info(format!(
                                    "Stopped tunnel on {} ({})",
                                    entry.key.host_alias, entry.key.rule.spec
                                )),
                                Err(err) => self.set_error(format!("Tunnel error: {err}")),
                            }
                        }
                    }
                }
            }
            ActiveTab::Snippets => {
                if UiRects::contains(self.ui_rects.snippets_list, col, row) {
                    self.snippet_focus = SnippetFocus::List;
                    if let Some(rel_row) =
                        UiRects::table_body_row(self.ui_rects.snippets_list, col, row)
                    {
                        let idx = self.ui_rects.snippets_list_offset + rel_row;
                        if idx < self.snippets.snippets.len() {
                            self.snippet_selected = idx;
                            if is_double {
                                self.trigger_run_snippet();
                            }
                        }
                    }
                } else if UiRects::contains(self.ui_rects.snippets_output, col, row) {
                    self.snippet_focus = SnippetFocus::Output;
                }
            }
        }
    }

    fn handle_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.search_query.clear();
                self.search_active = false;
                self.host_selected = 0;
            }
            KeyCode::Enter => {
                self.search_active = false;
                self.clamp_selections();
            }
            KeyCode::Backspace => {
                self.search_query.pop();
                self.host_selected = 0;
            }
            KeyCode::Down => {
                let len = self.filtered_host_indices().len();
                if len > 0 {
                    self.host_selected = (self.host_selected + 1) % len;
                }
            }
            KeyCode::Up => {
                let len = self.filtered_host_indices().len();
                if len > 0 {
                    self.host_selected = (self.host_selected + len - 1) % len;
                }
            }
            KeyCode::Char(c) => {
                self.search_query.push(c);
                self.host_selected = 0;
            }
            _ => {}
        }
    }

    fn handle_sftp_filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.sftp.active_filter_mut().clear();
                self.sftp.filter_active = false;
                self.sftp.clamp_selections();
            }
            KeyCode::Enter => {
                self.sftp.filter_active = false;
                self.sftp.clamp_selections();
            }
            KeyCode::Backspace => {
                self.sftp.active_filter_mut().pop();
                match self.sftp.active_pane {
                    SftpPane::Local => self.sftp.local_selected = 0,
                    SftpPane::Remote => self.sftp.remote_selected = 0,
                }
            }
            KeyCode::Down => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + 1) % len;
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + 1) % len;
                    }
                }
            },
            KeyCode::Up => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + len - 1) % len;
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + len - 1) % len;
                    }
                }
            },
            KeyCode::Char(c) => {
                self.sftp.active_filter_mut().push(c);
                match self.sftp.active_pane {
                    SftpPane::Local => self.sftp.local_selected = 0,
                    SftpPane::Remote => self.sftp.remote_selected = 0,
                }
            }
            _ => {}
        }
    }

    fn handle_hosts_key(&mut self, key: KeyEvent) {
        let count = self.filtered_host_indices().len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                if count > 0 {
                    self.host_selected = (self.host_selected + 1) % count;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if count > 0 {
                    self.host_selected = (self.host_selected + count - 1) % count;
                }
            }
            KeyCode::Home => {
                self.host_selected = 0;
            }
            KeyCode::End => {
                self.host_selected = count.saturating_sub(1);
            }
            KeyCode::Char('G') => {
                self.group_by_host = !self.group_by_host;
                self.clamp_selections();
                self.set_info(if self.group_by_host {
                    "Hosts view: grouped by HostName"
                } else {
                    "Hosts view: flat list"
                });
            }
            KeyCode::Char('/') => {
                self.search_active = true;
            }
            KeyCode::Esc => {
                if !self.search_query.is_empty() || self.tag_filter.is_some() {
                    self.search_query.clear();
                    self.tag_filter = None;
                    self.host_selected = 0;
                    self.set_info("Filters cleared");
                } else if !self.marked_hosts.is_empty() {
                    self.marked_hosts.clear();
                    self.set_info("Cleared marked hosts");
                }
            }
            KeyCode::Char('m') => {
                if let Some(host) = self.selected_host().cloned() {
                    if !self.marked_hosts.remove(&host.alias) {
                        self.marked_hosts.insert(host.alias);
                    }
                    if count > 0 && self.host_selected + 1 < count {
                        self.host_selected += 1;
                    }
                    self.set_info(format!(
                        "{} host(s) marked for snippets",
                        self.marked_hosts.len()
                    ));
                }
            }
            KeyCode::Char('i') => {
                if let Some(host) = self.selected_host().cloned() {
                    self.trigger_telemetry(host);
                }
            }
            KeyCode::Char('x') => {
                self.active_tab = ActiveTab::Snippets;
                if !self.marked_hosts.is_empty() {
                    self.snippet_scope = SnippetScope::MarkedHosts;
                }
                self.clamp_selections();
            }
            KeyCode::Enter => {
                if let Some(host) = self.selected_host().cloned() {
                    self.launch_ssh_for_host(&host);
                }
            }
            KeyCode::Char('f') | KeyCode::Char('s') => {
                if let Some(host) = self.selected_host().cloned() {
                    self.connect_sftp(&host);
                }
            }
            KeyCode::Char('u') => {
                if let Some(host) = self.selected_host().cloned() {
                    let local_user = current_os_user().unwrap_or_else(|| "local".to_string());
                    self.modal = Modal::Input {
                        title: format!("Session User Override — {}", host.alias),
                        prompt: format!(
                            "Username for this session (Ctrl+d: '{local_user}', Ctrl+u/empty: reset):"
                        ),
                        value: host.effective_user().unwrap_or("").to_string(),
                        action: InputAction::OverrideHostUser { alias: host.alias },
                    };
                }
            }
            KeyCode::Char('c') => {
                if let Some(host) = self.selected_host().cloned() {
                    self.open_copy_key_modal(&host, None);
                }
            }
            KeyCode::Char('C') => {
                self.open_raw_ssh_config_in_mini_editor();
            }
            KeyCode::Char('t') => {
                self.active_tab = ActiveTab::Tunnels;
                self.clamp_selections();
            }
            KeyCode::Char('S') => {
                if let Some(host) = self.selected_host().cloned() {
                    self.open_remote_tmux_modal(&host);
                }
            }
            KeyCode::Char('A') => {
                self.trigger_smart_attach();
            }
            KeyCode::Char('w') => {
                if let Some(host) = self.selected_host().cloned() {
                    let win = format!("ssh:{}", host.alias);
                    let target = self.effective_ssh_target(&host);
                    let hk = self.host_key_policy();
                    match tmux::open_in_local_tmux_window(
                        self.custom_config_arg.as_deref(),
                        &win,
                        &target,
                        None,
                        hk,
                    ) {
                        Ok(()) => {
                            self.local_state.record_connection(&host.alias);
                            self.set_success(format!(
                                "Opened '{}' in tmux window '{win}'",
                                host.alias
                            ));
                        }
                        Err(err) => self.set_error(err.to_string()),
                    }
                }
            }
            KeyCode::Char('|') => {
                if let Some(host) = self.selected_host().cloned() {
                    let target = self.effective_ssh_target(&host);
                    let hk = self.host_key_policy();
                    match tmux::open_in_local_tmux_split(
                        self.custom_config_arg.as_deref(),
                        &target,
                        None,
                        hk,
                    ) {
                        Ok(()) => {
                            self.local_state.record_connection(&host.alias);
                            self.set_success(format!("Opened '{}' in tmux split pane", host.alias));
                        }
                        Err(err) => self.set_error(err.to_string()),
                    }
                }
            }
            KeyCode::Char('a') => {
                self.modal = Modal::HostForm(HostFormState::new_host());
            }
            KeyCode::Char('e') => {
                if let Some(host) = self.selected_host().cloned() {
                    if host.is_tailscale_discovered() {
                        self.modal = Modal::HostForm(HostFormState::import_tailscale_host(&host));
                    } else if host.is_included {
                        self.set_error(format!(
                            "'{}' comes from included file {} — edit that file directly",
                            host.alias,
                            host.source_file.display()
                        ));
                    } else {
                        self.modal = Modal::HostForm(HostFormState::edit_host(&host));
                    }
                }
            }
            KeyCode::Char('d') => {
                if let Some(host) = self.selected_host().cloned() {
                    if host.is_tailscale_discovered() {
                        self.set_info(format!(
                            "'{}' is discovered from Tailscale — cannot delete from ~/.ssh/config",
                            host.alias
                        ));
                    } else if host.is_included {
                        self.set_error(format!(
                            "'{}' comes from included file {} — cannot delete from main config",
                            host.alias,
                            host.source_file.display()
                        ));
                    } else {
                        self.modal = Modal::Confirm {
                            title: "Delete Host".to_string(),
                            message: format!(
                                "Delete host '{}' from {}?\n(A timestamped backup will be created first)",
                                host.alias,
                                self.config_path.display()
                            ),
                            action: DeleteAction::Host { alias: host.alias },
                        };
                    }
                }
            }
            KeyCode::Char('p') => {
                if let Some(host) = self.selected_host().cloned() {
                    self.trigger_ping(host);
                }
            }
            KeyCode::Char('P') => {
                let targets: Vec<SshHost> = self
                    .filtered_host_indices()
                    .into_iter()
                    .filter_map(|i| self.hosts.get(i).cloned())
                    .collect();
                let n = targets.len();
                for host in targets {
                    self.trigger_ping(host);
                }
                self.set_info(format!("Pinging {n} host(s)..."));
            }
            KeyCode::Char('*') | KeyCode::Char(' ') => {
                if let Some(host) = self.selected_host().cloned() {
                    let pinned = self.local_state.toggle_pin(&host.alias);
                    let verb = if pinned { "Pinned" } else { "Unpinned" };
                    self.set_info(format!("{verb} '{}'", host.alias));
                }
            }
            KeyCode::Char('g') => {
                let tags = self.all_tags();
                if tags.is_empty() {
                    self.set_info(
                        "No tags found (add `# tags: prod, db` in ~/.ssh/config or via 'e')",
                    );
                } else {
                    self.tag_filter = match &self.tag_filter {
                        None => Some(tags[0].clone()),
                        Some(cur) => {
                            let pos = tags.iter().position(|t| t == cur);
                            match pos {
                                Some(i) if i + 1 < tags.len() => Some(tags[i + 1].clone()),
                                _ => None,
                            }
                        }
                    };
                    self.host_selected = 0;
                    let label = self.tag_filter.as_deref().unwrap_or("All");
                    self.set_info(format!("Tag filter: {label}"));
                }
            }
            KeyCode::Char('o') => {
                self.sort_order = self.sort_order.next();
                self.set_info(format!("Sort order: {}", self.sort_order.label()));
            }
            KeyCode::Char('V') => {
                self.show_all_tailscale = !self.show_all_tailscale;
                self.rebuild_merged_hosts();
                self.set_info(if self.show_all_tailscale {
                    "Tailscale: showing ALL peers (including non-SSH nodes)"
                } else {
                    "Tailscale: showing Tailscale SSH peers only"
                });
            }
            KeyCode::Char('H') => {
                let hidden = self.local_state.toggle_hide_git_hosts();
                self.clamp_selections();
                let git_count = self.hosts.iter().filter(|h| h.is_git_host()).count();
                if hidden {
                    self.set_info(format!(
                        "Hidden {git_count} Git host(s) (press 'H' to show)"
                    ));
                } else {
                    self.set_info(format!("Showing Git hosts ({git_count})"));
                }
            }
            KeyCode::Char('K') => {
                let next = self.host_key_policy().toggle();
                self.cli_host_key_override = None;
                self.local_state.set_host_key_checking(next);
                self.set_info(format!("Host key checking: {} (saved)", next.long_label()));
            }
            KeyCode::Char('L') => {
                let next = self.global_route_policy().next();
                self.cli_route_override = None;
                self.local_state.set_global_route_policy(next);
                self.route_cache.clear();
                self.probe_dual_routes();
                self.set_info(format!("Global route policy: {}", next.long_label()));
            }
            KeyCode::Char('R') => {
                if let Some(host) = self.selected_host().cloned() {
                    if !route::has_distinct_tailscale_route(&host) {
                        self.set_info(format!(
                            "'{}' does not have a dual Config + Tailscale route",
                            host.alias
                        ));
                    } else {
                        let current = self
                            .local_state
                            .host_route_policies
                            .get(&host.alias)
                            .copied();
                        let next = RoutePolicy::next_optional(current);
                        self.cli_route_override = None;
                        self.local_state.set_host_route_policy(&host.alias, next);
                        self.route_cache.remove(&host.alias);
                        self.probe_route_for_host(&host);
                        match next {
                            Some(p) => self.set_success(format!(
                                "Route for '{}': {} (saved)",
                                host.alias,
                                p.long_label()
                            )),
                            None => self.set_info(format!(
                                "Route for '{}': inherit global ({})",
                                host.alias,
                                self.global_route_policy().short_label()
                            )),
                        }
                    }
                }
            }
            KeyCode::Char('r') => {
                self.reload_config();
                self.trigger_tailscale_refresh();
            }
            _ => {}
        }
    }

    fn handle_sftp_key(&mut self, key: KeyEvent) {
        // Cancel active transfer with Ctrl+x
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('x') {
            if let Some(cancel) = &self.sftp.transfer_cancel {
                cancel.store(true, Ordering::Relaxed);
                self.set_info("Cancelling active transfer...");
            }
            return;
        }

        let dual_pane = self.sftp.remote_client.is_some() || self.sftp.connecting;
        if !dual_pane {
            self.sftp.active_pane = SftpPane::Local;
        }

        match key.code {
            KeyCode::Tab => {
                if dual_pane {
                    self.sftp.active_pane = match self.sftp.active_pane {
                        SftpPane::Local => SftpPane::Remote,
                        SftpPane::Remote => SftpPane::Local,
                    };
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                self.sftp.active_pane = SftpPane::Local;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                if dual_pane {
                    self.sftp.active_pane = SftpPane::Remote;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + 1) % len;
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + 1) % len;
                    }
                }
            },
            KeyCode::Up | KeyCode::Char('k') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + len - 1) % len;
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + len - 1) % len;
                    }
                }
            },
            KeyCode::Char('/') => {
                self.sftp.filter_active = true;
            }
            KeyCode::Char('o') => {
                self.sftp.sort = self.sftp.sort.next();
                self.sftp.apply_sort();
                self.set_info(format!("SFTP sort: {}", self.sftp.sort.label()));
            }
            KeyCode::Char('D') => {
                if self.sftp.remote_client.is_none() {
                    self.set_error("Connect SFTP first to compare Local vs Remote");
                } else {
                    self.sftp.diff_mode = !self.sftp.diff_mode;
                    self.set_info(if self.sftp.diff_mode {
                        "SFTP Diff mode ON (+ only here, ▲ newer, ▼ older, ≠ diff size)"
                    } else {
                        "SFTP Diff mode OFF"
                    });
                }
            }
            KeyCode::Char('S') => {
                let Some(alias) = self.sftp.remote_alias.clone() else {
                    self.set_error("Connect SFTP first before running rsync sync");
                    return;
                };
                if self.sftp.remote_client.is_none() || self.sftp.remote_dir.is_empty() {
                    self.set_error("Wait for SFTP connection before syncing");
                    return;
                }
                let ssh_target = self
                    .sftp
                    .remote_target
                    .clone()
                    .unwrap_or_else(|| self.resolve_ssh_target(&alias));
                let direction = match self.sftp.active_pane {
                    SftpPane::Local => SyncDirection::LocalToRemote,
                    SftpPane::Remote => SyncDirection::RemoteToLocal,
                };
                self.modal = Modal::SyncConfirm(RsyncJob {
                    direction,
                    host_alias: alias,
                    ssh_target,
                    local_dir: self.sftp.local_dir.display().to_string(),
                    remote_dir: self.sftp.remote_dir.clone(),
                    dry_run: false,
                    delete_extra: false,
                });
            }
            KeyCode::Char('g') => match self.sftp.active_pane {
                SftpPane::Local => {
                    self.modal = Modal::Input {
                        title: "Go to Local Directory".to_string(),
                        prompt: "Path (supports ~ and relative paths):".to_string(),
                        value: self.sftp.local_dir.display().to_string(),
                        action: InputAction::GoToLocalPath,
                    };
                }
                SftpPane::Remote => {
                    if self.sftp.remote_client.is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::Input {
                        title: "Go to Remote Directory".to_string(),
                        prompt: "Remote path (supports ~ and relative paths):".to_string(),
                        value: self.sftp.remote_dir.clone(),
                        action: InputAction::GoToRemotePath,
                    };
                }
            },
            KeyCode::Char('m') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let vis_len = self.sftp.visible_local_entries().len();
                    if let Some(entry) = self.sftp.selected_local().cloned()
                        && !entry.is_parent
                    {
                        if !self.sftp.local_marked.remove(&entry.path) {
                            self.sftp.local_marked.insert(entry.path);
                        }
                        if self.sftp.local_selected + 1 < vis_len {
                            self.sftp.local_selected += 1;
                        }
                    }
                }
                SftpPane::Remote => {
                    let vis_len = self.sftp.visible_remote_entries().len();
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && !entry.is_parent
                    {
                        if !self.sftp.remote_marked.remove(&entry.path) {
                            self.sftp.remote_marked.insert(entry.path);
                        }
                        if self.sftp.remote_selected + 1 < vis_len {
                            self.sftp.remote_selected += 1;
                        }
                    }
                }
            },
            KeyCode::Char('a') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let visible_paths: Vec<String> = self
                        .sftp
                        .visible_local_entries()
                        .into_iter()
                        .filter(|e| !e.is_parent)
                        .map(|e| e.path.clone())
                        .collect();
                    let all_selected = !visible_paths.is_empty()
                        && visible_paths
                            .iter()
                            .all(|p| self.sftp.local_marked.contains(p));
                    if all_selected {
                        self.sftp.local_marked.clear();
                        self.set_info("Cleared local selection");
                    } else {
                        for p in &visible_paths {
                            self.sftp.local_marked.insert(p.clone());
                        }
                        self.set_info(format!("Selected {} local item(s)", visible_paths.len()));
                    }
                }
                SftpPane::Remote => {
                    let visible_paths: Vec<String> = self
                        .sftp
                        .visible_remote_entries()
                        .into_iter()
                        .filter(|e| !e.is_parent)
                        .map(|e| e.path.clone())
                        .collect();
                    let all_selected = !visible_paths.is_empty()
                        && visible_paths
                            .iter()
                            .all(|p| self.sftp.remote_marked.contains(p));
                    if all_selected {
                        self.sftp.remote_marked.clear();
                        self.set_info("Cleared remote selection");
                    } else {
                        for p in &visible_paths {
                            self.sftp.remote_marked.insert(p.clone());
                        }
                        self.set_info(format!("Selected {} remote item(s)", visible_paths.len()));
                    }
                }
            },
            KeyCode::Enter => match self.sftp.active_pane {
                SftpPane::Local => {
                    if let Some(entry) = self.sftp.selected_local().cloned()
                        && entry.is_dir
                    {
                        self.sftp.local_dir = PathBuf::from(&entry.path);
                        self.sftp.local_filter.clear();
                        self.sftp.local_marked.clear();
                        self.sftp.local_selected = 0;
                        if let Err(err) = self.sftp.refresh_local() {
                            self.set_error(err.to_string());
                        }
                    }
                }
                SftpPane::Remote => {
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && entry.is_dir
                    {
                        self.load_remote_dir(entry.path);
                    }
                }
            },
            KeyCode::Backspace => match self.sftp.active_pane {
                SftpPane::Local => {
                    if let Some(parent) = self.sftp.local_dir.parent() {
                        self.sftp.local_dir = parent.to_path_buf();
                        self.sftp.local_filter.clear();
                        self.sftp.local_marked.clear();
                        self.sftp.local_selected = 0;
                        let _ = self.sftp.refresh_local();
                    }
                }
                SftpPane::Remote => {
                    if self.sftp.remote_client.is_some() && self.sftp.remote_dir != "/" {
                        let parent = parent_remote_path(&self.sftp.remote_dir);
                        self.load_remote_dir(parent);
                    }
                }
            },
            KeyCode::Char('u') | KeyCode::Char('c') | KeyCode::Char(' ') => {
                self.trigger_transfer();
            }
            KeyCode::Char('v') => {
                self.trigger_preview_selected();
            }
            KeyCode::Char('e') => {
                self.trigger_mini_edit_selected();
            }
            KeyCode::Char('E') => {
                self.trigger_edit_selected();
            }
            KeyCode::Char('M') => match self.sftp.active_pane {
                SftpPane::Local => {
                    if let Some(entry) = self.sftp.selected_local().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::Input {
                            title: format!("chmod (Local): {}", entry.name),
                            prompt: "Octal permissions (e.g. 0644, 0755):".to_string(),
                            value: entry.octal_mode(),
                            action: InputAction::ChmodLocal {
                                path: PathBuf::from(entry.path),
                                name: entry.name,
                            },
                        };
                    }
                }
                SftpPane::Remote => {
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::Input {
                            title: format!("chmod (Remote): {}", entry.name),
                            prompt: "Octal permissions (e.g. 0644, 0755):".to_string(),
                            value: entry.octal_mode(),
                            action: InputAction::ChmodRemote {
                                path: entry.path,
                                name: entry.name,
                            },
                        };
                    }
                }
            },
            KeyCode::Char('n') => match self.sftp.active_pane {
                SftpPane::Local => {
                    self.modal = Modal::Input {
                        title: "New Local File".to_string(),
                        prompt: "File name:".to_string(),
                        value: String::new(),
                        action: InputAction::NewFileLocal,
                    };
                }
                SftpPane::Remote => {
                    if self.sftp.remote_client.is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::Input {
                        title: "New Remote File".to_string(),
                        prompt: "File name:".to_string(),
                        value: String::new(),
                        action: InputAction::NewFileRemote,
                    };
                }
            },
            KeyCode::Char('N') => match self.sftp.active_pane {
                SftpPane::Local => {
                    self.modal = Modal::Input {
                        title: "New Local Directory".to_string(),
                        prompt: "Directory name:".to_string(),
                        value: String::new(),
                        action: InputAction::MkdirLocal,
                    };
                }
                SftpPane::Remote => {
                    if self.sftp.remote_client.is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::Input {
                        title: "New Remote Directory".to_string(),
                        prompt: "Directory name:".to_string(),
                        value: String::new(),
                        action: InputAction::MkdirRemote,
                    };
                }
            },
            KeyCode::Char('R') => match self.sftp.active_pane {
                SftpPane::Local => {
                    if let Some(entry) = self.sftp.selected_local().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::Input {
                            title: "Rename Local Entry".to_string(),
                            prompt: "New name:".to_string(),
                            value: entry.name,
                            action: InputAction::RenameLocal {
                                old_path: PathBuf::from(entry.path),
                            },
                        };
                    }
                }
                SftpPane::Remote => {
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::Input {
                            title: "Rename Remote Entry".to_string(),
                            prompt: "New name:".to_string(),
                            value: entry.name,
                            action: InputAction::RenameRemote {
                                old_path: entry.path,
                            },
                        };
                    }
                }
            },
            KeyCode::Char('d') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let targets = self.sftp.marked_or_selected_local();
                    if !targets.is_empty() {
                        let msg = if targets.len() == 1 {
                            let e = &targets[0];
                            let kind = if e.is_dir { "directory" } else { "file" };
                            format!("Permanently delete local {kind} '{}'?", e.name)
                        } else {
                            let names: Vec<&str> =
                                targets.iter().take(4).map(|e| e.name.as_str()).collect();
                            let suffix = if targets.len() > 4 { ", ..." } else { "" };
                            format!(
                                "Permanently delete {} local items?\n{}{suffix}",
                                targets.len(),
                                names.join(", ")
                            )
                        };
                        self.modal = Modal::Confirm {
                            title: "Delete Local".to_string(),
                            message: msg,
                            action: DeleteAction::LocalEntries {
                                entries: targets
                                    .into_iter()
                                    .map(|e| (PathBuf::from(e.path), e.name, e.is_dir))
                                    .collect(),
                            },
                        };
                    }
                }
                SftpPane::Remote => {
                    let targets = self.sftp.marked_or_selected_remote();
                    if !targets.is_empty() {
                        let is_prod = self.is_sftp_remote_prod();
                        let prod_prefix = if is_prod {
                            format!(
                                "⚠ WARNING: '{}' is tagged PROD!\n",
                                self.sftp.remote_alias.as_deref().unwrap_or("remote")
                            )
                        } else {
                            String::new()
                        };
                        let msg = if targets.len() == 1 {
                            let e = &targets[0];
                            let kind = if e.is_dir { "directory" } else { "file" };
                            format!(
                                "{prod_prefix}Permanently delete remote {kind} '{}'?",
                                e.name
                            )
                        } else {
                            let names: Vec<&str> =
                                targets.iter().take(4).map(|e| e.name.as_str()).collect();
                            let suffix = if targets.len() > 4 { ", ..." } else { "" };
                            format!(
                                "{prod_prefix}Permanently delete {} remote items?\n{}{suffix}",
                                targets.len(),
                                names.join(", ")
                            )
                        };
                        self.modal = Modal::Confirm {
                            title: if is_prod {
                                "⚠ PROD — Delete Remote".to_string()
                            } else {
                                "Delete Remote".to_string()
                            },
                            message: msg,
                            action: DeleteAction::RemoteEntries {
                                entries: targets
                                    .into_iter()
                                    .map(|e| (e.path, e.name, e.is_dir))
                                    .collect(),
                            },
                        };
                    }
                }
            },
            KeyCode::Char('.') => {
                self.sftp.show_hidden = !self.sftp.show_hidden;
                let _ = self.sftp.refresh_local();
                self.trigger_remote_refresh();
                self.set_info(if self.sftp.show_hidden {
                    "Showing hidden files"
                } else {
                    "Hiding dotfiles"
                });
            }
            KeyCode::Char('r') => {
                let _ = self.sftp.refresh_local();
                self.trigger_remote_refresh();
                self.set_info("Refreshed panes");
            }
            KeyCode::Char('s') => {
                if let Some(alias) = self.sftp.remote_alias.clone() {
                    if let Some(host) = self.host_by_alias(&alias).cloned() {
                        self.launch_ssh_for_host(&host);
                    } else {
                        let target = self
                            .sftp
                            .remote_target
                            .clone()
                            .unwrap_or_else(|| self.resolve_ssh_target(&alias));
                        self.local_state.record_connection(&alias);
                        self.record_history(&alias, None, ConnectionKind::Ssh, None);
                        self.pending_suspend = Some(PendingSuspend::Ssh {
                            alias,
                            target,
                            landing_dir: None,
                            has_remote_command: false,
                        });
                    }
                } else {
                    self.set_info("Select a host in [1] Hosts and press 'f' to connect SFTP");
                }
            }
            KeyCode::Char('A') => {
                if let Some(alias) = self.sftp.remote_alias.clone() {
                    let sess = self.settings.default_session.value.clone();
                    if let Some(host) = self.host_by_alias(&alias).cloned() {
                        self.launch_remote_attach_for_host(&host, sess);
                    } else {
                        let target = self
                            .sftp
                            .remote_target
                            .clone()
                            .unwrap_or_else(|| self.resolve_ssh_target(&alias));
                        self.local_state.record_connection(&alias);
                        self.record_history(&alias, None, ConnectionKind::Tmux, Some(&sess));
                        self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                            alias,
                            target,
                            session: sess,
                            landing_dir: None,
                            has_remote_command: false,
                        });
                    }
                } else {
                    self.set_info("Select a host in [1] Hosts and press 'f' to connect SFTP");
                }
            }
            KeyCode::Char('|') => {
                if let Some(alias) = self.sftp.remote_alias.clone() {
                    let target = self
                        .sftp
                        .remote_target
                        .clone()
                        .unwrap_or_else(|| self.resolve_ssh_target(&alias));
                    let hk = self.host_key_policy();
                    match tmux::open_in_local_tmux_split(
                        self.custom_config_arg.as_deref(),
                        &target,
                        None,
                        hk,
                    ) {
                        Ok(()) => self.set_success(format!(
                            "Opened SSH split pane for '{alias}' beside SFTP"
                        )),
                        Err(err) => self.set_error(err.to_string()),
                    }
                } else {
                    self.set_error("Connect SFTP to a host first");
                }
            }
            KeyCode::Char('x') => {
                if let Some(client) = self.sftp.remote_client.take() {
                    let alias = self.sftp.remote_alias.take().unwrap_or_default();
                    self.sftp.remote_target = None;
                    self.sftp.remote_entries.clear();
                    self.sftp.remote_marked.clear();
                    self.sftp.remote_filter.clear();
                    self.sftp.remote_dir.clear();
                    self.sftp.active_pane = SftpPane::Local;
                    tokio::spawn(async move {
                        client.close().await;
                    });
                    self.set_info(format!("Disconnected SFTP session ({alias})"));
                }
            }
            KeyCode::Esc => {
                if !self.sftp.active_filter().is_empty() {
                    self.sftp.active_filter_mut().clear();
                    self.sftp.clamp_selections();
                    self.set_info("Cleared pane filter");
                } else {
                    let had_marks = match self.sftp.active_pane {
                        SftpPane::Local => !self.sftp.local_marked.is_empty(),
                        SftpPane::Remote => !self.sftp.remote_marked.is_empty(),
                    };
                    if had_marks {
                        match self.sftp.active_pane {
                            SftpPane::Local => self.sftp.local_marked.clear(),
                            SftpPane::Remote => self.sftp.remote_marked.clear(),
                        }
                        self.set_info("Cleared selection");
                    } else if self.standalone_files {
                        self.should_quit = true;
                    } else {
                        self.active_tab = ActiveTab::Hosts;
                    }
                }
            }
            _ => {}
        }
    }

    fn handle_tunnels_key(&mut self, key: KeyEvent) {
        let entries = self.tunnels.entries(&self.hosts);
        let len = entries.len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 {
                    self.tunnel_selected = (self.tunnel_selected + 1) % len;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if len > 0 {
                    self.tunnel_selected = (self.tunnel_selected + len - 1) % len;
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => {
                if let Some(entry) = entries.get(self.tunnel_selected) {
                    let target = self.resolve_ssh_target(&entry.key.host_alias);
                    let hk = self.host_key_policy();
                    match self.tunnels.toggle(&entry.key, &target, hk) {
                        Ok(true) => self.set_success(format!(
                            "Started {} tunnel on {} ({})",
                            entry.key.rule.kind.label(),
                            entry.key.host_alias,
                            entry.key.rule.spec
                        )),
                        Ok(false) => self.set_info(format!(
                            "Stopped tunnel on {} ({})",
                            entry.key.host_alias, entry.key.rule.spec
                        )),
                        Err(err) => self.set_error(format!("Tunnel error: {err}")),
                    }
                }
            }
            KeyCode::Char('a') => {
                if self.hosts.is_empty() {
                    self.set_error("Add an SSH host first before creating a tunnel");
                    return;
                }
                let preferred = self.selected_host().map(|h| h.alias.as_str());
                self.modal = Modal::TunnelForm(TunnelFormState::new(&self.hosts, preferred));
            }
            KeyCode::Char('d') => {
                if let Some(entry) = entries.get(self.tunnel_selected).cloned() {
                    let extra = if entry.from_config {
                        "\nThis will also remove the directive from ~/.ssh/config (with backup)."
                    } else {
                        ""
                    };
                    self.modal = Modal::Confirm {
                        title: "Delete Tunnel".to_string(),
                        message: format!(
                            "Remove {} tunnel '{}' on '{}'?{extra}",
                            entry.key.rule.kind.label(),
                            entry.key.rule.spec,
                            entry.key.host_alias
                        ),
                        action: DeleteAction::Tunnel { entry },
                    };
                }
            }
            KeyCode::Char('X') => {
                self.tunnels.stop_all();
                self.set_info("Stopped all active tunnels");
            }
            KeyCode::Esc => {
                self.active_tab = ActiveTab::Hosts;
            }
            _ => {}
        }
    }

    fn handle_snippets_key(&mut self, key: KeyEvent) {
        let len = self.snippets.snippets.len();
        match key.code {
            KeyCode::Tab => {
                self.snippet_focus = match self.snippet_focus {
                    SnippetFocus::List => SnippetFocus::Output,
                    SnippetFocus::Output => SnippetFocus::List,
                };
            }
            KeyCode::Char('t') => {
                self.snippet_scope = self.snippet_scope.next(!self.marked_hosts.is_empty());
                self.set_info(format!("Target scope: {}", self.snippet_scope.label()));
            }
            KeyCode::Down | KeyCode::Char('j') => match self.snippet_focus {
                SnippetFocus::List => {
                    if len > 0 {
                        self.snippet_selected = (self.snippet_selected + 1) % len;
                    }
                }
                SnippetFocus::Output => {
                    self.snippet_output_scroll = self.snippet_output_scroll.saturating_add(1);
                }
            },
            KeyCode::Up | KeyCode::Char('k') => match self.snippet_focus {
                SnippetFocus::List => {
                    if len > 0 {
                        self.snippet_selected = (self.snippet_selected + len - 1) % len;
                    }
                }
                SnippetFocus::Output => {
                    self.snippet_output_scroll = self.snippet_output_scroll.saturating_sub(1);
                }
            },
            KeyCode::PageDown | KeyCode::Char('J') => {
                self.snippet_output_scroll = self.snippet_output_scroll.saturating_add(10);
            }
            KeyCode::PageUp | KeyCode::Char('K') => {
                self.snippet_output_scroll = self.snippet_output_scroll.saturating_sub(10);
            }
            KeyCode::Enter | KeyCode::Char('r') => {
                self.trigger_run_snippet();
            }
            KeyCode::Char('a') => {
                self.modal = Modal::SnippetForm(SnippetFormState::new_snippet());
            }
            KeyCode::Char('e') => {
                if let Some(snippet) = self.selected_snippet().cloned() {
                    self.modal = Modal::SnippetForm(SnippetFormState::edit_snippet(
                        self.snippet_selected,
                        &snippet,
                    ));
                }
            }
            KeyCode::Char('d') => {
                if let Some(snippet) = self.selected_snippet().cloned() {
                    self.modal = Modal::Confirm {
                        title: "Delete Snippet".to_string(),
                        message: format!("Delete snippet '{}'?", snippet.name),
                        action: DeleteAction::Snippet {
                            index: self.snippet_selected,
                            name: snippet.name,
                        },
                    };
                }
            }
            KeyCode::Esc => {
                self.active_tab = ActiveTab::Hosts;
            }
            _ => {}
        }
    }

    fn handle_modal_key(&mut self, key: KeyEvent) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            Modal::None => {}
            Modal::Palette(mut state) => self.handle_palette_key(&mut state, key),
            Modal::Settings(mut state) => self.handle_settings_key(&mut state, key),
            Modal::Bookmarks(mut state) => self.handle_bookmarks_key(&mut state, key),
            Modal::BookmarkForm(mut form) => self.handle_bookmark_form_key(&mut form, key),
            Modal::History(mut state) => self.handle_history_key(&mut state, key),
            Modal::InteractiveAuthRetry(state) => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.pending_suspend = Some(PendingSuspend::InteractiveSftpAuth {
                        alias: state.alias,
                        target: state.target,
                        initial_path: state.initial_path,
                    });
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.set_info("Interactive SFTP authentication cancelled");
                }
                _ => {
                    self.modal = Modal::InteractiveAuthRetry(state);
                }
            },
            Modal::HostKeyDiag(mut state) => match key.code {
                KeyCode::Esc => {
                    self.set_info("Connection aborted — known_hosts left unchanged");
                }
                KeyCode::Char(' ') if state.diagnostic.can_safely_remove() => {
                    state.verified_out_of_band = !state.verified_out_of_band;
                    self.modal = Modal::HostKeyDiag(state);
                }
                KeyCode::Enter | KeyCode::Char('r') | KeyCode::Char('R') => {
                    if !state.diagnostic.can_safely_remove() {
                        self.set_info("Connection aborted — known_hosts left unchanged");
                    } else if state.verified_out_of_band {
                        match known_hosts::remove_known_hosts_entry_safely(&state.diagnostic) {
                            Ok(backup) => {
                                self.set_success(format!(
                                    "Backed up known_hosts ({}) & removed offending entry — retry connection to verify via OpenSSH",
                                    backup.display()
                                ));
                            }
                            Err(err) => {
                                self.set_error(format!(
                                    "Could not update known_hosts (file left intact): {err}"
                                ));
                            }
                        }
                    } else {
                        self.modal = Modal::HostKeyDiag(state);
                    }
                }
                _ => {
                    self.modal = Modal::HostKeyDiag(state);
                }
            },
            Modal::Help(mut scroll) => match key.code {
                KeyCode::Esc | KeyCode::Char('?') | KeyCode::Enter | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    scroll = scroll.saturating_add(1);
                    self.modal = Modal::Help(scroll);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    scroll = scroll.saturating_sub(1);
                    self.modal = Modal::Help(scroll);
                }
                KeyCode::PageDown => {
                    scroll = scroll.saturating_add(8);
                    self.modal = Modal::Help(scroll);
                }
                KeyCode::PageUp => {
                    scroll = scroll.saturating_sub(8);
                    self.modal = Modal::Help(scroll);
                }
                KeyCode::Home | KeyCode::Char('g') => {
                    self.modal = Modal::Help(0);
                }
                KeyCode::End | KeyCode::Char('G') => {
                    self.modal = Modal::Help(100);
                }
                _ => {
                    self.modal = Modal::Help(scroll);
                }
            },
            Modal::MiniEditor(mut editor) => {
                let page_h = (self.ui_rects.editor.text_area.height as usize).max(12);
                match editor.handle_key(key, page_h) {
                    EditorCommand::Close => {
                        if self.standalone_editor {
                            self.should_quit = true;
                        }
                    }
                    EditorCommand::Save => {
                        self.save_mini_editor(&mut editor);
                        self.modal = Modal::MiniEditor(editor);
                    }
                    EditorCommand::None => {
                        self.modal = Modal::MiniEditor(editor);
                    }
                }
            }
            Modal::OverwriteGuard(state) => match key.code {
                KeyCode::Esc | KeyCode::Char('c') => {
                    self.set_info("Transfer cancelled");
                }
                KeyCode::Enter | KeyCode::Char('o') | KeyCode::Char('O') => {
                    self.execute_transfer(state.direction, state.items);
                }
                KeyCode::Char('s') | KeyCode::Char('S') => {
                    let conflict_set: HashSet<&str> =
                        state.conflicts.iter().map(String::as_str).collect();
                    let remaining: Vec<FileEntry> = state
                        .items
                        .into_iter()
                        .filter(|e| !conflict_set.contains(e.name.as_str()))
                        .collect();
                    if remaining.is_empty() {
                        self.set_info("Skipped all existing destination item(s)");
                    } else {
                        self.execute_transfer(state.direction, remaining);
                    }
                }
                _ => {
                    self.modal = Modal::OverwriteGuard(state);
                }
            },
            Modal::FilePreview(mut preview) => {
                let max_scroll = preview.lines.len().saturating_sub(1);
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') | KeyCode::Char('v') => {}
                    KeyCode::Down | KeyCode::Char('j') => {
                        preview.scroll = (preview.scroll + 1).min(max_scroll);
                        self.modal = Modal::FilePreview(preview);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        preview.scroll = preview.scroll.saturating_sub(1);
                        self.modal = Modal::FilePreview(preview);
                    }
                    KeyCode::PageDown => {
                        preview.scroll = (preview.scroll + 15).min(max_scroll);
                        self.modal = Modal::FilePreview(preview);
                    }
                    KeyCode::PageUp => {
                        preview.scroll = preview.scroll.saturating_sub(15);
                        self.modal = Modal::FilePreview(preview);
                    }
                    KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        preview.scroll = (preview.scroll + 15).min(max_scroll);
                        self.modal = Modal::FilePreview(preview);
                    }
                    KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                        preview.scroll = preview.scroll.saturating_sub(15);
                        self.modal = Modal::FilePreview(preview);
                    }
                    KeyCode::Home | KeyCode::Char('g') => {
                        preview.scroll = 0;
                        self.modal = Modal::FilePreview(preview);
                    }
                    KeyCode::End | KeyCode::Char('G') => {
                        preview.scroll = max_scroll;
                        self.modal = Modal::FilePreview(preview);
                    }
                    KeyCode::Char('e') => {
                        // Jump straight from preview into built-in mini editor
                        if preview.is_remote {
                            self.trigger_mini_edit_remote(preview.path, preview.name);
                        } else if std::path::Path::new(&preview.path) == self.settings.config_path {
                            self.open_ethyr_config_in_mini_editor();
                        } else {
                            self.open_local_file_in_mini_editor(
                                PathBuf::from(preview.path),
                                preview.name,
                            );
                        }
                    }
                    KeyCode::Char('E') => {
                        // Jump straight from preview into external $EDITOR
                        if preview.is_remote {
                            self.trigger_edit_remote(preview.path, preview.name);
                        } else {
                            self.pending_suspend = Some(PendingSuspend::EditLocal {
                                path: PathBuf::from(preview.path),
                            });
                        }
                    }
                    _ => {
                        self.modal = Modal::FilePreview(preview);
                    }
                }
            }
            Modal::HostForm(mut form) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    form.field_idx = (form.field_idx + 1) % HostFormState::FIELD_COUNT;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.field_idx = (form.field_idx + HostFormState::FIELD_COUNT - 1)
                        % HostFormState::FIELD_COUNT;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::Left if form.field_idx == 4 && !form.key_choices.is_empty() => {
                    form.cycle_identity_key(false);
                    form.error = None;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::Right if form.field_idx == 4 && !form.key_choices.is_empty() => {
                    form.cycle_identity_key(true);
                    form.error = None;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::Backspace => {
                    form.field_mut(form.field_idx).pop();
                    if form.field_idx == 4 {
                        form.key_idx = None;
                    }
                    form.error = None;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::Enter => {
                    if let Err(err) = form.draft.validate() {
                        form.error = Some(err);
                        self.modal = Modal::HostForm(form);
                        return;
                    }
                    match writer::upsert_host(
                        &self.config_path,
                        form.original_alias.as_deref(),
                        &form.draft,
                    ) {
                        Ok(backup) => {
                            let alias = form.draft.alias.trim().to_string();
                            self.reload_config();
                            let bak_note = if backup.is_some() {
                                " (backup created)"
                            } else {
                                ""
                            };
                            self.set_success(format!("Saved host '{alias}'{bak_note}"));
                        }
                        Err(err) => {
                            form.error = Some(err.to_string());
                            self.modal = Modal::HostForm(form);
                        }
                    }
                }
                KeyCode::Char(c) => {
                    form.field_mut(form.field_idx).push(c);
                    if form.field_idx == 4 {
                        form.key_idx = None;
                    }
                    form.error = None;
                    self.modal = Modal::HostForm(form);
                }
                _ => {
                    self.modal = Modal::HostForm(form);
                }
            },
            Modal::TunnelForm(mut form) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    form.field_idx = (form.field_idx + 1) % TunnelFormState::FIELD_COUNT;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.field_idx = (form.field_idx + TunnelFormState::FIELD_COUNT - 1)
                        % TunnelFormState::FIELD_COUNT;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Left => {
                    match form.field_idx {
                        0 if !form.host_choices.is_empty() => {
                            form.host_idx = (form.host_idx + form.host_choices.len() - 1)
                                % form.host_choices.len();
                        }
                        1 => {
                            form.kind = match form.kind {
                                ForwardKind::Local => ForwardKind::Dynamic,
                                ForwardKind::Remote => ForwardKind::Local,
                                ForwardKind::Dynamic => ForwardKind::Remote,
                            };
                        }
                        3 => form.persist_to_config = !form.persist_to_config,
                        _ => {}
                    }
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Right => {
                    match form.field_idx {
                        0 if !form.host_choices.is_empty() => {
                            form.host_idx = (form.host_idx + 1) % form.host_choices.len();
                        }
                        1 => {
                            form.kind = match form.kind {
                                ForwardKind::Local => ForwardKind::Remote,
                                ForwardKind::Remote => ForwardKind::Dynamic,
                                ForwardKind::Dynamic => ForwardKind::Local,
                            };
                        }
                        3 => form.persist_to_config = !form.persist_to_config,
                        _ => {}
                    }
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Char(' ') if form.field_idx == 3 => {
                    form.persist_to_config = !form.persist_to_config;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Backspace if form.field_idx == 2 => {
                    form.spec.pop();
                    form.error = None;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Char(c) if form.field_idx == 2 => {
                    form.spec.push(c);
                    form.error = None;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Enter => {
                    let Some(host_alias) = form.selected_host().map(ToString::to_string) else {
                        form.error = Some("No host selected".to_string());
                        self.modal = Modal::TunnelForm(form);
                        return;
                    };
                    let rule = match ForwardRule::from_user_input(form.kind, &form.spec) {
                        Ok(r) => r,
                        Err(e) => {
                            form.error = Some(e);
                            self.modal = Modal::TunnelForm(form);
                            return;
                        }
                    };
                    let key = TunnelKey {
                        host_alias: host_alias.clone(),
                        rule: rule.clone(),
                    };
                    let is_config_backed = self
                        .hosts
                        .iter()
                        .find(|h| h.alias == host_alias)
                        .is_some_and(|h| !h.is_tailscale_discovered() && !h.is_included);
                    if form.persist_to_config && is_config_backed {
                        match writer::add_forward(&self.config_path, &host_alias, &rule) {
                            Ok(_) => self.reload_config(),
                            Err(err) => {
                                form.error = Some(err.to_string());
                                self.modal = Modal::TunnelForm(form);
                                return;
                            }
                        }
                    } else {
                        self.tunnels.register_ad_hoc(key.clone());
                    }
                    let target = self.resolve_ssh_target(&host_alias);
                    let hk = self.host_key_policy();
                    match self.tunnels.start(&key, &target, hk) {
                        Ok(()) => self.set_success(format!(
                            "Created & started {} tunnel on {} ({})",
                            rule.kind.label(),
                            host_alias,
                            rule.spec
                        )),
                        Err(err) => self.set_error(format!("Saved tunnel, failed to start: {err}")),
                    }
                }
                _ => {
                    self.modal = Modal::TunnelForm(form);
                }
            },
            Modal::CopyKey(mut state) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    if !state.keys.is_empty() {
                        state.selected = (state.selected + 1) % state.keys.len();
                    }
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if !state.keys.is_empty() {
                        state.selected = (state.selected + state.keys.len() - 1) % state.keys.len();
                    }
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::Char(' ') => {
                    if !state.host_read_only {
                        state.update_identity_file = !state.update_identity_file;
                    }
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::Char('g') => {
                    let default_name = format!(
                        "id_ed25519_{}",
                        state.host_alias.replace(
                            |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_',
                            "_"
                        )
                    );
                    self.modal = Modal::Input {
                        title: "Generate New ed25519 SSH Key".to_string(),
                        prompt: format!(
                            "Key filename inside {} (creates <name> & <name>.pub):",
                            keys::default_ssh_dir().display()
                        ),
                        value: default_name,
                        action: InputAction::GenerateSshKey {
                            host_alias: state.host_alias,
                        },
                    };
                }
                KeyCode::Enter => {
                    if let Some(chosen) = state.keys.get(state.selected).cloned() {
                        self.pending_suspend = Some(PendingSuspend::CopyKey {
                            alias: state.host_alias,
                            target: state.ssh_target,
                            key: chosen,
                            update_identity_file: state.update_identity_file
                                && !state.host_read_only,
                        });
                    } else {
                        self.set_info("No public key found — press 'g' to generate an ed25519 key");
                        self.modal = Modal::CopyKey(state);
                    }
                }
                _ => {
                    self.modal = Modal::CopyKey(state);
                }
            },
            Modal::SnippetForm(mut form) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    form.field_idx = (form.field_idx + 1) % SnippetFormState::FIELD_COUNT;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.field_idx = (form.field_idx + SnippetFormState::FIELD_COUNT - 1)
                        % SnippetFormState::FIELD_COUNT;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Backspace => {
                    form.field_mut(form.field_idx).pop();
                    form.error = None;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Enter => {
                    let name = form.name.trim().to_string();
                    let command = form.command.trim().to_string();
                    let description = form.description.trim().to_string();
                    if name.is_empty() || command.is_empty() {
                        form.error = Some("Name and Command are required".to_string());
                        self.modal = Modal::SnippetForm(form);
                        return;
                    }
                    let item = Snippet {
                        name: name.clone(),
                        command,
                        description,
                    };
                    if let Some(idx) = form.edit_index
                        && idx < self.snippets.snippets.len()
                    {
                        self.snippets.snippets[idx] = item;
                    } else {
                        self.snippets.snippets.push(item);
                        self.snippet_selected = self.snippets.snippets.len().saturating_sub(1);
                    }
                    match self.snippets.save() {
                        Ok(()) => self.set_success(format!("Saved snippet '{name}'")),
                        Err(err) => self.set_error(format!("Failed to save snippets: {err}")),
                    }
                }
                KeyCode::Char(c) => {
                    form.field_mut(form.field_idx).push(c);
                    form.error = None;
                    self.modal = Modal::SnippetForm(form);
                }
                _ => {
                    self.modal = Modal::SnippetForm(form);
                }
            },
            Modal::SyncConfirm(mut job) => match key.code {
                KeyCode::Esc => {
                    self.set_info("Sync cancelled");
                }
                KeyCode::Tab | KeyCode::Char('d') | KeyCode::Left | KeyCode::Right => {
                    job.direction = match job.direction {
                        SyncDirection::LocalToRemote => SyncDirection::RemoteToLocal,
                        SyncDirection::RemoteToLocal => SyncDirection::LocalToRemote,
                    };
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('n') => {
                    job.dry_run = !job.dry_run;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('x') => {
                    job.delete_extra = !job.delete_extra;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Enter => {
                    self.pending_suspend = Some(PendingSuspend::Rsync { job });
                }
                _ => {
                    self.modal = Modal::SyncConfirm(job);
                }
            },
            Modal::RemoteTmux(mut state) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    if !state.sessions.is_empty() {
                        state.selected = (state.selected + 1) % state.sessions.len();
                    }
                    self.modal = Modal::RemoteTmux(state);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if !state.sessions.is_empty() {
                        state.selected =
                            (state.selected + state.sessions.len() - 1) % state.sessions.len();
                    }
                    self.modal = Modal::RemoteTmux(state);
                }
                KeyCode::Enter => {
                    if let Some(sess) = state.sessions.get(state.selected).cloned() {
                        if let Some(host) = self.host_by_alias(&state.host_alias).cloned() {
                            self.launch_remote_attach_for_host(&host, sess.name);
                        } else {
                            self.local_state.record_connection(&state.host_alias);
                            self.record_history(
                                &state.host_alias,
                                None,
                                ConnectionKind::Tmux,
                                Some(&sess.name),
                            );
                            self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                session: sess.name,
                                landing_dir: None,
                                has_remote_command: false,
                            });
                        }
                    } else if !state.loading {
                        let def = self.settings.default_session.value.clone();
                        if let Some(host) = self.host_by_alias(&state.host_alias).cloned() {
                            self.launch_remote_attach_for_host(&host, def);
                        } else {
                            self.local_state.record_connection(&state.host_alias);
                            self.record_history(
                                &state.host_alias,
                                None,
                                ConnectionKind::Tmux,
                                Some(&def),
                            );
                            self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                session: def,
                                landing_dir: None,
                                has_remote_command: false,
                            });
                        }
                    } else {
                        self.modal = Modal::RemoteTmux(state);
                    }
                }
                KeyCode::Char('a') => {
                    let def = self.settings.default_session.value.clone();
                    if let Some(host) = self.host_by_alias(&state.host_alias).cloned() {
                        self.launch_remote_attach_for_host(&host, def);
                    } else {
                        self.local_state.record_connection(&state.host_alias);
                        self.record_history(
                            &state.host_alias,
                            None,
                            ConnectionKind::Tmux,
                            Some(&def),
                        );
                        self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                            alias: state.host_alias,
                            target: state.ssh_target,
                            session: def,
                            landing_dir: None,
                            has_remote_command: false,
                        });
                    }
                }
                KeyCode::Char('n') => {
                    self.modal = Modal::Input {
                        title: format!("New Remote Tmux Session ({})", state.host_alias),
                        prompt: "Session name:".to_string(),
                        value: "main".to_string(),
                        action: InputAction::NewRemoteTmuxSession {
                            alias: state.host_alias,
                            target: state.ssh_target,
                        },
                    };
                }
                KeyCode::Char('R') => {
                    if let Some(sess) = state.sessions.get(state.selected).cloned() {
                        self.modal = Modal::Input {
                            title: format!("Rename Tmux Session ({})", state.host_alias),
                            prompt: format!("New name for '{}':", sess.name),
                            value: sess.name.clone(),
                            action: InputAction::RenameRemoteTmuxSession {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                old_name: sess.name,
                            },
                        };
                    } else {
                        self.modal = Modal::RemoteTmux(state);
                    }
                }
                KeyCode::Char('d') => {
                    if let Some(sess) = state.sessions.get(state.selected).cloned() {
                        self.modal = Modal::Confirm {
                            title: "Kill Remote Tmux Session".to_string(),
                            message: format!(
                                "Kill tmux session '{}' on '{}'?",
                                sess.name, state.host_alias
                            ),
                            action: DeleteAction::RemoteTmuxSession {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                session_name: sess.name,
                            },
                        };
                    } else {
                        self.modal = Modal::RemoteTmux(state);
                    }
                }
                KeyCode::Char('r') => {
                    self.open_remote_tmux_modal_raw(state.host_alias, state.ssh_target);
                }
                _ => {
                    self.modal = Modal::RemoteTmux(state);
                }
            },
            Modal::Confirm {
                title,
                message,
                action,
            } => match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.execute_confirm_action(action);
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.set_info("Cancelled");
                }
                _ => {
                    self.modal = Modal::Confirm {
                        title,
                        message,
                        action,
                    };
                }
            },
            Modal::Input {
                title,
                prompt,
                mut value,
                action,
            } => match key.code {
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    value.pop();
                    self.modal = Modal::Input {
                        title,
                        prompt,
                        value,
                        action,
                    };
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    value.clear();
                    self.modal = Modal::Input {
                        title,
                        prompt,
                        value,
                        action,
                    };
                }
                KeyCode::Char('d')
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(action, InputAction::OverrideHostUser { .. }) =>
                {
                    if let Some(u) = current_os_user() {
                        value = u;
                    }
                    self.modal = Modal::Input {
                        title,
                        prompt,
                        value,
                        action,
                    };
                }
                KeyCode::Enter => {
                    let trimmed = value.trim().to_string();
                    if !trimmed.is_empty() || matches!(action, InputAction::OverrideHostUser { .. })
                    {
                        self.execute_input_action(action, trimmed);
                    }
                }
                KeyCode::Char(c) => {
                    value.push(c);
                    self.modal = Modal::Input {
                        title,
                        prompt,
                        value,
                        action,
                    };
                }
                _ => {
                    self.modal = Modal::Input {
                        title,
                        prompt,
                        value,
                        action,
                    };
                }
            },
        }
    }

    fn execute_confirm_action(&mut self, action: DeleteAction) {
        match action {
            DeleteAction::Host { alias } => match writer::delete_host(&self.config_path, &alias) {
                Ok(_) => {
                    self.reload_config();
                    self.set_success(format!("Deleted host '{alias}' (backup created)"));
                }
                Err(err) => self.set_error(format!("Delete failed: {err}")),
            },
            DeleteAction::LocalEntries { entries } => {
                let count = entries.len();
                let mut errors = Vec::new();
                for (path, name, is_dir) in entries {
                    if let Err(err) = local::remove(&path, is_dir) {
                        errors.push(format!("{name}: {err}"));
                    }
                }
                self.sftp.local_marked.clear();
                let _ = self.sftp.refresh_local();
                if errors.is_empty() {
                    self.set_success(format!("Deleted {count} local item(s)"));
                } else {
                    self.set_error(format!("Delete errors: {}", errors.join("; ")));
                }
            }
            DeleteAction::RemoteEntries { entries } => {
                let Some(client) = self.sftp.remote_client.clone() else {
                    self.set_error("No active SFTP session");
                    return;
                };
                let count = entries.len();
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Deleting {count} remote item(s)..."));
                tokio::spawn(async move {
                    let result = async {
                        for (path, _name, is_dir) in entries {
                            client.remove(&path, is_dir).await?;
                        }
                        Ok::<String, anyhow::Error>(format!("Deleted {count} remote item(s)"))
                    }
                    .await
                    .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::RemoteOpFinished { result });
                });
            }
            DeleteAction::Tunnel { entry } => {
                self.tunnels.stop(&entry.key);
                if entry.from_config {
                    match writer::remove_forward(
                        &self.config_path,
                        &entry.key.host_alias,
                        &entry.key.rule,
                    ) {
                        Ok(_) => {
                            self.reload_config();
                            self.set_success(format!(
                                "Removed tunnel '{}' from '{}'",
                                entry.key.rule.spec, entry.key.host_alias
                            ));
                        }
                        Err(err) => self.set_error(format!("Failed to remove tunnel: {err}")),
                    }
                } else {
                    self.tunnels.remove_ad_hoc(&entry.key);
                    self.clamp_selections();
                    self.set_info("Removed ad-hoc tunnel");
                }
            }
            DeleteAction::Snippet { index, name } => {
                if index < self.snippets.snippets.len() {
                    self.snippets.snippets.remove(index);
                    self.clamp_selections();
                    let _ = self.snippets.save();
                    self.set_success(format!("Deleted snippet '{name}'"));
                }
            }
            DeleteAction::RemoteTmuxSession {
                alias,
                target,
                session_name,
            } => {
                let cfg = self.custom_config_arg.clone();
                let hk = self.host_key_policy();
                let tx = self.event_tx.clone();
                self.set_info(format!(
                    "Killing tmux session '{session_name}' on '{alias}'..."
                ));
                tokio::spawn(async move {
                    let result =
                        tmux::kill_remote_session(cfg.as_deref(), &target, &session_name, hk)
                            .await
                            .map(|()| format!("Killed tmux session '{session_name}' on '{alias}'"));
                    let _ = tx.send(AppEvent::RemoteTmuxOpFinished {
                        alias,
                        target,
                        result,
                    });
                });
            }
            DeleteAction::Bookmark { index, name } => {
                if self.bookmarks.remove(index).is_some() {
                    self.set_success(format!("Deleted bookmark '{name}'"));
                }
            }
            DeleteAction::QuitApp => {
                self.should_quit = true;
            }
        }
    }

    fn execute_input_action(&mut self, action: InputAction, value: String) {
        match action {
            InputAction::MkdirLocal => match local::mkdir(&self.sftp.local_dir, &value) {
                Ok(_) => {
                    let _ = self.sftp.refresh_local();
                    self.set_success(format!("Created local directory '{value}'"));
                }
                Err(err) => self.set_error(err.to_string()),
            },
            InputAction::MkdirRemote => {
                let Some(client) = self.sftp.remote_client.clone() else {
                    self.set_error("Not connected");
                    return;
                };
                let target = join_remote_path(&self.sftp.remote_dir, &value);
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Creating {value}..."));
                tokio::spawn(async move {
                    let result = client
                        .mkdir(&target)
                        .await
                        .map(|()| format!("Created remote directory '{value}'"))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::RemoteOpFinished { result });
                });
            }
            InputAction::NewFileLocal => match local::create_file(&self.sftp.local_dir, &value) {
                Ok(_) => {
                    if value.starts_with('.') {
                        self.sftp.show_hidden = true;
                    }
                    let _ = self.sftp.refresh_local();
                    if let Some(idx) = self
                        .sftp
                        .visible_local_entries()
                        .iter()
                        .position(|e| e.name == value)
                    {
                        self.sftp.local_selected = idx;
                    }
                    self.set_success(format!("Created local file '{value}' (press 'e' to edit)"));
                }
                Err(err) => self.set_error(err.to_string()),
            },
            InputAction::NewFileRemote => {
                if value.is_empty()
                    || value == "."
                    || value == ".."
                    || value.contains('/')
                    || value.contains('\\')
                {
                    self.set_error(format!("Invalid file name '{value}'"));
                    return;
                }
                let Some(client) = self.sftp.remote_client.clone() else {
                    self.set_error("Not connected");
                    return;
                };
                if value.starts_with('.') {
                    self.sftp.show_hidden = true;
                }
                let remote_path = join_remote_path(&self.sftp.remote_dir, &value);
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Creating {value}..."));
                tokio::spawn(async move {
                    let result = client
                        .create_empty_file(&remote_path)
                        .await
                        .map(|()| format!("Created remote file '{value}' (press 'e' to edit)"))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::RemoteOpFinished { result });
                });
            }
            InputAction::RenameLocal { old_path } => match local::rename(&old_path, &value) {
                Ok(_) => {
                    let _ = self.sftp.refresh_local();
                    self.set_success(format!("Renamed to '{value}'"));
                }
                Err(err) => self.set_error(err.to_string()),
            },
            InputAction::RenameRemote { old_path } => {
                let Some(client) = self.sftp.remote_client.clone() else {
                    self.set_error("Not connected");
                    return;
                };
                let parent = parent_remote_path(&old_path);
                let new_path = join_remote_path(&parent, &value);
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Renaming to {value}..."));
                tokio::spawn(async move {
                    let result = client
                        .rename(&old_path, &new_path)
                        .await
                        .map(|()| format!("Renamed remote entry to '{value}'"))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::RemoteOpFinished { result });
                });
            }
            InputAction::GoToLocalPath => match local::resolve_dir(&self.sftp.local_dir, &value) {
                Ok(dir) => {
                    self.sftp.local_dir = dir.clone();
                    self.sftp.local_filter.clear();
                    self.sftp.local_marked.clear();
                    self.sftp.local_selected = 0;
                    if let Err(err) = self.sftp.refresh_local() {
                        self.set_error(err.to_string());
                    } else {
                        self.set_info(format!("Local dir: {}", dir.display()));
                    }
                }
                Err(err) => self.set_error(err.to_string()),
            },
            InputAction::GoToRemotePath => {
                let Some(client) = self.sftp.remote_client.clone() else {
                    self.set_error("Not connected");
                    return;
                };
                let current_dir = self.sftp.remote_dir.clone();
                let show_hidden = self.sftp.show_hidden;
                let sort = self.sftp.sort;
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Opening {value}..."));
                tokio::spawn(async move {
                    match client.resolve_dir(&current_dir, &value).await {
                        Ok(resolved) => {
                            let result = client
                                .list_dir(&resolved, show_hidden, sort)
                                .await
                                .map_err(|e| e.to_string());
                            let _ = tx.send(AppEvent::RemoteDirLoaded {
                                path: resolved,
                                result,
                            });
                        }
                        Err(err) => {
                            let _ = tx.send(AppEvent::RemoteDirLoaded {
                                path: current_dir,
                                result: Err(err.to_string()),
                            });
                        }
                    }
                });
            }
            InputAction::ChmodLocal { path, name } => match parse_octal_mode(&value) {
                Ok(mode) => match local::chmod(&path, mode) {
                    Ok(()) => {
                        let _ = self.sftp.refresh_local();
                        self.set_success(format!("chmod {:04o} on local '{name}'", mode));
                    }
                    Err(err) => self.set_error(err.to_string()),
                },
                Err(err) => self.set_error(err),
            },
            InputAction::ChmodRemote { path, name } => match parse_octal_mode(&value) {
                Ok(mode) => {
                    let Some(client) = self.sftp.remote_client.clone() else {
                        self.set_error("Not connected");
                        return;
                    };
                    let tx = self.event_tx.clone();
                    self.sftp.busy_label = Some(format!("chmod {:04o} {name}...", mode));
                    tokio::spawn(async move {
                        let result = client
                            .chmod(&path, mode)
                            .await
                            .map(|()| format!("chmod {:04o} on remote '{name}'", mode))
                            .map_err(|e| e.to_string());
                        let _ = tx.send(AppEvent::RemoteOpFinished { result });
                    });
                }
                Err(err) => self.set_error(err),
            },
            InputAction::GenerateSshKey { host_alias } => {
                let clean_name = value.trim_end_matches(".pub");
                if clean_name.contains('/') || clean_name.contains('\\') || clean_name.is_empty() {
                    self.set_error("Key name must be a plain filename without slashes");
                    return;
                }
                let target_private_path = keys::default_ssh_dir().join(clean_name);
                if target_private_path.exists() {
                    self.set_error(format!(
                        "Key '{}' already exists — choose another name",
                        target_private_path.display()
                    ));
                    return;
                }
                self.pending_suspend = Some(PendingSuspend::KeygenEd25519 {
                    comment: format!("ethyr:{host_alias}"),
                    host_alias,
                    target_private_path,
                });
            }
            InputAction::NewRemoteTmuxSession { alias, target } => {
                if let Some(host) = self.host_by_alias(&alias).cloned() {
                    self.launch_remote_attach_for_host(&host, value);
                } else {
                    self.local_state.record_connection(&alias);
                    self.record_history(&alias, None, ConnectionKind::Tmux, Some(&value));
                    self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                        alias,
                        target,
                        session: value,
                        landing_dir: None,
                        has_remote_command: false,
                    });
                }
            }
            InputAction::RenameRemoteTmuxSession {
                alias,
                target,
                old_name,
            } => {
                let cfg = self.custom_config_arg.clone();
                let hk = self.host_key_policy();
                let tx = self.event_tx.clone();
                self.set_info(format!(
                    "Renaming tmux session '{old_name}' -> '{value}'..."
                ));
                tokio::spawn(async move {
                    let result =
                        tmux::rename_remote_session(cfg.as_deref(), &target, &old_name, &value, hk)
                            .await
                            .map(|()| {
                                format!(
                                    "Renamed tmux session '{old_name}' -> '{value}' on '{alias}'"
                                )
                            });
                    let _ = tx.send(AppEvent::RemoteTmuxOpFinished {
                        alias,
                        target,
                        result,
                    });
                });
            }
            InputAction::OverrideHostUser { alias } => {
                if value.is_empty() {
                    self.user_overrides.remove(&alias);
                    self.rebuild_merged_hosts();
                    self.set_info(format!("Reset session user for '{alias}'"));
                } else {
                    self.user_overrides.insert(alias.clone(), value.clone());
                    self.rebuild_merged_hosts();
                    self.set_success(format!(
                        "Session user for '{alias}' set to '{value}' (press 'e' to save in ~/.ssh/config)"
                    ));
                }
            }
        }
    }

    pub fn open_remote_tmux_modal(&mut self, host: &SshHost) {
        let target = self.effective_ssh_target(host);
        self.open_remote_tmux_modal_raw(host.alias.clone(), target);
    }

    pub fn open_remote_tmux_modal_raw(&mut self, alias: String, target: String) {
        self.modal = Modal::RemoteTmux(RemoteTmuxModalState {
            host_alias: alias.clone(),
            ssh_target: target.clone(),
            loading: true,
            sessions: Vec::new(),
            selected: 0,
            error: None,
        });
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let result = tmux::list_remote_sessions(cfg.as_deref(), &target, hk).await;
            let _ = tx.send(AppEvent::RemoteTmuxLoaded { alias, result });
        });
    }

    /// Unified `A` (Attach) behavior matching `ethyr session attach` / `ethyr session cluster`:
    /// - >= 2 marked hosts -> synchronized local tmux cluster on the marked selection
    /// - 1 marked host -> remote tmux attach (`main`) on that marked host
    /// - active tag filter (`g`) with >= 2 visible hosts -> synchronized tmux cluster on that tag
    /// - otherwise -> remote tmux attach (`main`) on the currently selected host
    fn trigger_smart_attach(&mut self) {
        if self.marked_hosts.len() >= 2 {
            let chosen: Vec<SshHost> = self
                .hosts
                .iter()
                .filter(|h| self.marked_hosts.contains(&h.alias))
                .cloned()
                .collect();
            let window_name = format!("attach:{}", chosen.len());
            self.launch_local_tmux_cluster(window_name, chosen);
            return;
        }

        if self.marked_hosts.len() == 1
            && let Some(host) = self
                .hosts
                .iter()
                .find(|h| self.marked_hosts.contains(&h.alias))
                .cloned()
        {
            let def = self.settings.default_session.value.clone();
            self.launch_remote_attach_for_host(&host, def);
            return;
        }

        if let Some(tag) = self.tag_filter.clone() {
            let visible: Vec<SshHost> = self
                .filtered_host_indices()
                .into_iter()
                .filter_map(|i| self.hosts.get(i).cloned())
                .collect();
            if visible.len() >= 2 {
                self.launch_local_tmux_cluster(format!("tag:{tag}"), visible);
                return;
            }
        }

        if let Some(host) = self.selected_host().cloned() {
            let def = self.settings.default_session.value.clone();
            self.launch_remote_attach_for_host(&host, def);
        }
    }

    fn launch_local_tmux_cluster(&mut self, window_name: String, chosen: Vec<SshHost>) {
        if chosen.is_empty() {
            self.set_error("No hosts to open in tmux cluster");
            return;
        }

        let targets: Vec<(String, String)> = chosen
            .iter()
            .map(|h| (h.alias.clone(), self.effective_ssh_target(h)))
            .collect();

        for (alias, _) in &targets {
            self.local_state.record_connection(alias);
        }

        if tmux::in_local_tmux() {
            let hk = self.host_key_policy();
            match tmux::open_local_tmux_cluster(
                self.custom_config_arg.as_deref(),
                &window_name,
                &targets,
                None,
                true,
                hk,
            ) {
                Ok(()) => {
                    self.should_quit = true;
                }
                Err(err) => self.set_error(err.to_string()),
            }
        } else {
            self.pending_suspend = Some(PendingSuspend::TmuxCluster {
                window_name,
                targets,
                remote_session: None,
                sync: true,
            });
        }
    }

    pub fn open_copy_key_modal(&mut self, host: &SshHost, preselect_private: Option<&PathBuf>) {
        let ssh_dir = keys::default_ssh_dir();
        let found = keys::discover_public_keys(&ssh_dir, host.identity_file.as_deref());
        let selected = preselect_private
            .and_then(|target| found.iter().position(|k| &k.private_path == target))
            .unwrap_or(0);
        let read_only = host.is_included || host.is_tailscale_discovered();
        self.modal = Modal::CopyKey(CopyKeyModalState {
            host_alias: host.alias.clone(),
            ssh_target: self.effective_ssh_target(host),
            host_read_only: read_only,
            keys: found,
            selected,
            update_identity_file: !read_only && host.identity_file.is_none(),
        });
    }

    pub fn reopen_copy_key_modal_for_alias(&mut self, alias: &str, preselect_private: &PathBuf) {
        if let Some(host) = self.hosts.iter().find(|h| h.alias == alias).cloned() {
            self.open_copy_key_modal(&host, Some(preselect_private));
        }
    }

    fn trigger_ping(&mut self, host: SshHost) {
        let alias = host.alias.clone();
        self.pings.insert(alias.clone(), PingStatus::Checking);
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let status = ping::probe_host(cfg.as_deref(), &host, hk).await;
            let _ = tx.send(AppEvent::PingResult { alias, status });
        });
    }

    fn trigger_telemetry(&mut self, host: SshHost) {
        let alias = host.alias.clone();
        let policy = self.route_policy_for(&alias);
        let cached = self.route_cache.get(&alias).copied();
        self.telemetry
            .insert(alias.clone(), TelemetryState::Loading);
        self.set_info(format!("Fetching telemetry for '{alias}'..."));
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let target = if policy == RoutePolicy::AutoLanFirst
                && let Some(kind) = cached
            {
                if kind == RouteKind::TailscaleFallback {
                    route::tailscale_fallback_target(&host).unwrap_or_else(|| host.ssh_target())
                } else {
                    host.ssh_target()
                }
            } else {
                let resolved = route::resolve_route_with_policy(&host, policy).await;
                let _ = tx.send(AppEvent::RouteResolved {
                    alias: alias.clone(),
                    kind: resolved.kind,
                });
                resolved.target
            };
            let result = telemetry::fetch_telemetry(cfg.as_deref(), &target, hk).await;
            let _ = tx.send(AppEvent::TelemetryResult { alias, result });
        });
    }

    fn trigger_run_snippet(&mut self) {
        let Some(snippet) = self.selected_snippet().cloned() else {
            self.set_error("No snippet selected");
            return;
        };
        let targets = self.snippet_target_hosts();
        if targets.is_empty() {
            self.set_error("No target hosts available");
            return;
        }

        self.snippet_run_id += 1;
        let run_id = self.snippet_run_id;
        self.snippet_last_command = Some(snippet.name.clone());
        self.snippet_output_scroll = 0;
        self.snippet_results = targets
            .iter()
            .map(|h| SnippetHostResult {
                alias: h.alias.clone(),
                status: SnippetExecStatus::Running,
            })
            .collect();

        let n = targets.len();
        self.set_info(format!("Running '{}' on {n} host(s)...", snippet.name));

        for host in targets {
            let alias = host.alias.clone();
            let policy = self.route_policy_for(&alias);
            let cached = self.route_cache.get(&alias).copied();
            let cmd = snippet.command.clone();
            let cfg = self.custom_config_arg.clone();
            let hk = self.host_key_policy();
            let tx = self.event_tx.clone();
            tokio::spawn(async move {
                let target = if policy == RoutePolicy::AutoLanFirst
                    && let Some(kind) = cached
                {
                    if kind == RouteKind::TailscaleFallback {
                        route::tailscale_fallback_target(&host).unwrap_or_else(|| host.ssh_target())
                    } else {
                        host.ssh_target()
                    }
                } else {
                    let resolved = route::resolve_route_with_policy(&host, policy).await;
                    let _ = tx.send(AppEvent::RouteResolved {
                        alias: alias.clone(),
                        kind: resolved.kind,
                    });
                    resolved.target
                };
                let status = snippets::run_snippet_on_host(cfg.as_deref(), &target, &cmd, hk).await;
                let _ = tx.send(AppEvent::SnippetResult {
                    run_id,
                    alias,
                    status,
                });
            });
        }
    }

    pub fn refresh_after_rsync(&mut self) {
        let _ = self.sftp.refresh_local();
        self.trigger_remote_refresh();
    }

    pub fn open_local_files(&mut self, dir: PathBuf, preselect_name: Option<&str>) {
        self.active_tab = ActiveTab::Sftp;
        self.sftp.active_pane = SftpPane::Local;
        self.sftp.local_dir = dir;
        self.sftp.local_filter.clear();
        self.sftp.local_marked.clear();
        self.sftp.local_selected = 0;
        if let Some(name) = preselect_name
            && name.starts_with('.')
        {
            self.sftp.show_hidden = true;
        }
        match self.sftp.refresh_local() {
            Ok(()) => {
                if let Some(name) = preselect_name
                    && let Some(idx) = self
                        .sftp
                        .visible_local_entries()
                        .iter()
                        .position(|e| e.name == name)
                {
                    self.sftp.local_selected = idx;
                }
                self.set_info(format!("Local files: {}", self.sftp.local_dir.display()));
            }
            Err(err) => self.set_error(err.to_string()),
        }
    }

    pub fn connect_sftp(&mut self, host: &SshHost) {
        self.connect_sftp_at(host, None);
    }

    pub fn connect_sftp_at(&mut self, host: &SshHost, initial_path: Option<String>) {
        self.connect_sftp_internal(host, initial_path, None, true);
    }

    pub fn retry_sftp_with_control_path(
        &mut self,
        alias: &str,
        target: &str,
        initial_path: Option<String>,
        sock: PathBuf,
    ) {
        self.control_masters
            .register_owned(target.to_string(), sock.clone());
        if let Some(host) = self.host_by_alias(alias).cloned() {
            self.connect_sftp_internal(&host, initial_path, Some(sock), false);
        } else {
            self.set_error(format!(
                "Host '{alias}' is no longer in inventory; cannot reconnect SFTP"
            ));
        }
    }

    fn connect_sftp_internal(
        &mut self,
        host: &SshHost,
        explicit_path: Option<String>,
        control_path_override: Option<PathBuf>,
        allow_interactive_retry: bool,
    ) {
        let alias = host.alias.as_str();
        let policy = self.route_policy_for(alias);
        let cached = self.route_cache.get(alias).copied();
        let initial_target = self.effective_ssh_target(host);
        let effective_user = host.effective_user().map(ToString::to_string);
        let port = host.effective_port();
        let landing_dir = host.landing_dir.clone();
        let control_path = control_path_override.or_else(|| {
            self.control_masters
                .socket_for(&initial_target)
                .map(PathBuf::from)
        });

        self.active_tab = ActiveTab::Sftp;
        if self.sftp.remote_alias.as_deref() == Some(alias)
            && self.sftp.remote_client.is_some()
            && control_path.is_none()
        {
            if let Some(path) = explicit_path.or(landing_dir) {
                self.load_remote_dir(path);
            } else {
                self.set_info(format!("Already connected to {alias}"));
            }
            return;
        }
        if let Some(old_client) = self.sftp.remote_client.take() {
            tokio::spawn(async move {
                old_client.close().await;
            });
        }
        self.sftp.remote_alias = Some(alias.to_string());
        self.sftp.remote_target = Some(initial_target);
        self.sftp.remote_entries.clear();
        self.sftp.remote_marked.clear();
        self.sftp.remote_filter.clear();
        self.sftp.remote_dir.clear();
        self.sftp.connecting = true;
        self.set_info(format!("Connecting SFTP to '{alias}' via OpenSSH..."));

        let alias_owned = alias.to_string();
        let host_owned = host.clone();
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let show_hidden = self.sftp.show_hidden;
        let sort = self.sftp.sort;
        let tx = self.event_tx.clone();
        let retry_path = explicit_path.clone();

        tokio::spawn(async move {
            let target = if policy == RoutePolicy::AutoLanFirst
                && let Some(kind) = cached
            {
                if kind == RouteKind::TailscaleFallback {
                    route::tailscale_fallback_target(&host_owned)
                        .unwrap_or_else(|| host_owned.ssh_target())
                } else {
                    host_owned.ssh_target()
                }
            } else {
                let resolved = route::resolve_route_with_policy(&host_owned, policy).await;
                let _ = tx.send(AppEvent::RouteResolved {
                    alias: alias_owned.clone(),
                    kind: resolved.kind,
                });
                resolved.target
            };

            let result = async {
                let (client, home) = RemoteSftpClient::connect_with_control_path(
                    cfg.as_deref(),
                    &target,
                    hk,
                    control_path.as_deref(),
                )
                .await
                .map_err(|e| e.to_string())?;
                let (start_dir, preselect_name, warning) = if let Some(req_path) = explicit_path {
                    match client.resolve_path_or_parent(&home, &req_path).await {
                        Ok((dir, preselect)) => (dir, preselect, None),
                        Err(err) => (
                            home,
                            None,
                            Some(format!(
                                "remote path '{req_path}' inaccessible ({err}) — opened home"
                            )),
                        ),
                    }
                } else if let Some(dir) = landing_dir {
                    match client.resolve_dir(&home, &dir).await {
                        Ok(d) => (d, None, None),
                        Err(_) => (
                            home,
                            None,
                            Some(format!(
                                "landing directory '{dir}' not accessible — fell back to home"
                            )),
                        ),
                    }
                } else {
                    (home, None, None)
                };
                let effective_show_hidden = show_hidden
                    || preselect_name
                        .as_deref()
                        .is_some_and(|name| name.starts_with('.'));
                let entries = client
                    .list_dir(&start_dir, effective_show_hidden, sort)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(Box::new(SftpConnectPayload {
                    client,
                    start_dir,
                    entries,
                    preselect_name,
                    warning,
                }))
            }
            .await;

            let _ = tx.send(AppEvent::SftpConnected {
                alias: alias_owned,
                target,
                port,
                user: effective_user,
                initial_path: retry_path,
                allow_interactive_retry,
                result,
            });
        });
    }

    fn load_remote_dir(&mut self, path: String) {
        let Some(client) = self.sftp.remote_client.clone() else {
            return;
        };
        self.sftp.busy_label = Some(format!("Loading {path}..."));
        let show_hidden = self.sftp.show_hidden;
        let sort = self.sftp.sort;
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let result = client
                .list_dir(&path, show_hidden, sort)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(AppEvent::RemoteDirLoaded { path, result });
        });
    }

    fn trigger_remote_refresh(&mut self) {
        if self.sftp.remote_client.is_some() && !self.sftp.remote_dir.is_empty() {
            let dir = self.sftp.remote_dir.clone();
            self.load_remote_dir(dir);
        }
    }

    pub fn is_sftp_remote_prod(&self) -> bool {
        let Some(alias) = self.sftp.remote_alias.as_deref() else {
            return false;
        };
        self.hosts
            .iter()
            .find(|h| h.alias == alias)
            .is_some_and(|h| self.is_protected_host(h))
    }

    fn trigger_transfer(&mut self) {
        if self.sftp.remote_client.is_none() {
            self.set_error("Connect to a host first (Hosts tab -> press 'f')");
            return;
        }
        if self.sftp.transfer.is_some() {
            self.set_info("A transfer is already in progress (Ctrl+x to cancel)");
            return;
        }

        match self.sftp.active_pane {
            SftpPane::Local => {
                let items = self.sftp.marked_or_selected_local();
                if items.is_empty() {
                    return;
                }
                let existing_remote: HashSet<&str> = self
                    .sftp
                    .remote_entries
                    .iter()
                    .filter(|e| !e.is_parent)
                    .map(|e| e.name.as_str())
                    .collect();
                let conflicts: Vec<String> = items
                    .iter()
                    .filter(|e| existing_remote.contains(e.name.as_str()))
                    .map(|e| e.name.clone())
                    .collect();
                let is_prod = self.is_sftp_remote_prod();
                if !conflicts.is_empty() && self.settings.must_confirm_overwrite(is_prod) {
                    self.modal = Modal::OverwriteGuard(OverwriteGuardState {
                        direction: TransferDirection::Upload,
                        items,
                        conflicts,
                        destination_label: format!(
                            "{}:{}",
                            self.sftp.remote_alias.as_deref().unwrap_or("remote"),
                            self.sftp.remote_dir
                        ),
                        is_prod_host: is_prod,
                    });
                    return;
                }
                self.execute_transfer(TransferDirection::Upload, items);
            }
            SftpPane::Remote => {
                let items = self.sftp.marked_or_selected_remote();
                if items.is_empty() {
                    return;
                }
                let conflicts: Vec<String> = items
                    .iter()
                    .filter(|e| self.sftp.local_dir.join(&e.name).exists())
                    .map(|e| e.name.clone())
                    .collect();
                if !conflicts.is_empty() && self.settings.must_confirm_overwrite(false) {
                    self.modal = Modal::OverwriteGuard(OverwriteGuardState {
                        direction: TransferDirection::Download,
                        items,
                        conflicts,
                        destination_label: self.sftp.local_dir.display().to_string(),
                        is_prod_host: false,
                    });
                    return;
                }
                self.execute_transfer(TransferDirection::Download, items);
            }
        }
    }

    fn execute_transfer(&mut self, direction: TransferDirection, items: Vec<FileEntry>) {
        let Some(client) = self.sftp.remote_client.clone() else {
            self.set_error("Connect to a host first (Hosts tab -> press 'f')");
            return;
        };
        if items.is_empty() {
            return;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let (progress_tx, mut progress_rx) = mpsc::unbounded_channel();
        let app_tx_for_progress = self.event_tx.clone();
        tokio::spawn(async move {
            while let Some(prog) = progress_rx.recv().await {
                let _ = app_tx_for_progress.send(AppEvent::TransferProgress(prog));
            }
        });

        let tx = self.event_tx.clone();
        let item_count = items.len();

        match direction {
            TransferDirection::Upload => {
                let remote_dir = self.sftp.remote_dir.clone();
                self.sftp.transfer_cancel = Some(Arc::clone(&cancel));
                self.sftp.busy_label = Some(format!("Uploading {item_count} item(s)..."));
                self.set_info(format!("Uploading {item_count} item(s) -> {remote_dir}"));

                tokio::spawn(async move {
                    let result = async {
                        for (idx, entry) in items.iter().enumerate() {
                            let ctx = BatchTransferContext {
                                progress_tx: &progress_tx,
                                cancel: &cancel,
                                item_index: idx + 1,
                                item_count,
                            };
                            client
                                .upload_path(&PathBuf::from(&entry.path), &remote_dir, &ctx)
                                .await?;
                        }
                        if item_count == 1 {
                            Ok::<String, anyhow::Error>(format!(
                                "Uploaded '{}' -> {remote_dir}",
                                items[0].name
                            ))
                        } else {
                            Ok(format!("Uploaded {item_count} items -> {remote_dir}"))
                        }
                    }
                    .await
                    .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::TransferFinished {
                        direction: TransferDirection::Upload,
                        result,
                    });
                });
            }
            TransferDirection::Download => {
                let local_dir = self.sftp.local_dir.clone();
                self.sftp.transfer_cancel = Some(Arc::clone(&cancel));
                self.sftp.busy_label = Some(format!("Downloading {item_count} item(s)..."));
                self.set_info(format!(
                    "Downloading {item_count} item(s) -> {}",
                    local_dir.display()
                ));

                tokio::spawn(async move {
                    let result = async {
                        for (idx, entry) in items.iter().enumerate() {
                            let ctx = BatchTransferContext {
                                progress_tx: &progress_tx,
                                cancel: &cancel,
                                item_index: idx + 1,
                                item_count,
                            };
                            client.download_path(entry, &local_dir, &ctx).await?;
                        }
                        if item_count == 1 {
                            Ok::<String, anyhow::Error>(format!(
                                "Downloaded '{}' -> {}",
                                items[0].name,
                                local_dir.display()
                            ))
                        } else {
                            Ok(format!(
                                "Downloaded {item_count} items -> {}",
                                local_dir.display()
                            ))
                        }
                    }
                    .await
                    .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::TransferFinished {
                        direction: TransferDirection::Download,
                        result,
                    });
                });
            }
        }
    }

    fn trigger_preview_selected(&mut self) {
        match self.sftp.active_pane {
            SftpPane::Local => {
                let Some(entry) = self.sftp.selected_local().cloned() else {
                    return;
                };
                if entry.is_dir {
                    self.set_info("Cannot preview a directory");
                    return;
                }
                match local::read_preview(&PathBuf::from(&entry.path), PREVIEW_MAX_BYTES) {
                    Ok((bytes, truncated)) => {
                        self.modal = Modal::FilePreview(FilePreviewState::from_bytes(
                            entry.name, entry.path, false, entry.size, &bytes, truncated,
                        ));
                    }
                    Err(err) => self.set_error(err.to_string()),
                }
            }
            SftpPane::Remote => {
                let Some(client) = self.sftp.remote_client.clone() else {
                    self.set_error("No active SFTP session");
                    return;
                };
                let Some(entry) = self.sftp.selected_remote().cloned() else {
                    return;
                };
                if entry.is_dir {
                    self.set_info("Cannot preview a directory");
                    return;
                }
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Loading preview for {}...", entry.name));
                tokio::spawn(async move {
                    let result = client
                        .read_preview(&entry.path, PREVIEW_MAX_BYTES)
                        .await
                        .map(|(bytes, truncated)| {
                            FilePreviewState::from_bytes(
                                entry.name, entry.path, true, entry.size, &bytes, truncated,
                            )
                        })
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::PreviewLoaded { result });
                });
            }
        }
    }

    fn open_raw_ssh_config_in_mini_editor(&mut self) {
        let path = self.config_path.clone();
        let bytes = if path.exists() {
            match std::fs::read(&path) {
                Ok(b) => b,
                Err(err) => {
                    self.set_error(format!("Failed to read {}: {err}", path.display()));
                    return;
                }
            }
        } else {
            Vec::new()
        };
        let title = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("config")
            .to_string();
        match MiniEditor::from_bytes(title, EditorTarget::SshConfig(path), &bytes) {
            Ok(ed) => {
                self.modal = Modal::MiniEditor(Box::new(ed));
            }
            Err(err) => self.set_error(err),
        }
    }

    fn open_local_file_in_mini_editor(&mut self, path: PathBuf, file_name: String) {
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() as usize > MAX_EDITOR_BYTES => {
                self.set_error(format!(
                    "'{file_name}' is larger than 2 MiB — press 'E' to open in external $EDITOR"
                ));
                return;
            }
            Err(err) => {
                self.set_error(format!("Failed to stat '{file_name}': {err}"));
                return;
            }
            Ok(_) => {}
        }
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(err) => {
                self.set_error(format!("Failed to read '{file_name}': {err}"));
                return;
            }
        };
        match MiniEditor::from_bytes(file_name, EditorTarget::LocalFile(path), &bytes) {
            Ok(ed) => self.modal = Modal::MiniEditor(Box::new(ed)),
            Err(err) => self.set_error(err),
        }
    }

    fn trigger_mini_edit_selected(&mut self) {
        match self.sftp.active_pane {
            SftpPane::Local => {
                let Some(entry) = self.sftp.selected_local().cloned() else {
                    return;
                };
                if entry.is_dir {
                    self.set_info("Cannot open a directory in editor");
                    return;
                }
                self.open_local_file_in_mini_editor(PathBuf::from(entry.path), entry.name);
            }
            SftpPane::Remote => {
                let Some(entry) = self.sftp.selected_remote().cloned() else {
                    return;
                };
                if entry.is_dir {
                    self.set_info("Cannot open a directory in editor");
                    return;
                }
                if entry.size as usize > MAX_EDITOR_BYTES {
                    self.set_error(format!(
                        "'{}' is larger than 2 MiB — press 'E' to open in external $EDITOR",
                        entry.name
                    ));
                    return;
                }
                self.trigger_mini_edit_remote(entry.path, entry.name);
            }
        }
    }

    fn trigger_mini_edit_remote(&mut self, remote_path: String, file_name: String) {
        let Some(client) = self.sftp.remote_client.clone() else {
            self.set_error("No active SFTP session");
            return;
        };
        let host_alias = self
            .sftp
            .remote_alias
            .clone()
            .unwrap_or_else(|| "remote".to_string());
        let is_prod = self.is_sftp_remote_prod();
        let tx = self.event_tx.clone();
        self.sftp.busy_label = Some(format!("Opening {file_name} in editor..."));
        self.set_info(format!("Loading '{file_name}'..."));

        tokio::spawn(async move {
            let result = async {
                let bytes = client
                    .read_bytes(&remote_path)
                    .await
                    .map_err(|e| e.to_string())?;
                let ed = MiniEditor::from_bytes(
                    file_name,
                    EditorTarget::RemoteSftp {
                        remote_path,
                        host_alias,
                        is_prod,
                    },
                    &bytes,
                )?;
                Ok::<Box<MiniEditor>, String>(Box::new(ed))
            }
            .await;
            let _ = tx.send(AppEvent::RemoteMiniEditorReady { result });
        });
    }

    fn save_mini_editor(&mut self, editor: &mut MiniEditor) {
        let content = editor.content();
        match editor.target.clone() {
            EditorTarget::LocalFile(path) => {
                let write_res: anyhow::Result<()> = (|| {
                    use std::io::Write;
                    let parent = path
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .unwrap_or_else(|| std::path::Path::new("."));
                    let mut tmp = tempfile::Builder::new()
                        .prefix(".ethyr-ed-")
                        .suffix(".tmp")
                        .tempfile_in(parent)?;
                    tmp.write_all(content.as_bytes())?;
                    tmp.as_file().sync_all()?;
                    tmp.persist(&path).map_err(|e| e.error)?;
                    Ok(())
                })();
                match write_res {
                    Ok(()) => {
                        editor.dirty = false;
                        editor.status_hint = Some("Saved ✓".to_string());
                        let _ = self.sftp.refresh_local();
                        self.set_success(format!("Saved '{}'", editor.title));
                    }
                    Err(err) => {
                        editor.status_hint = Some(format!("Save failed: {err}"));
                        self.set_error(format!("Failed to save '{}': {err}", editor.title));
                    }
                }
            }
            EditorTarget::SshConfig(path) => {
                match writer::write_raw_config_with_backup(&path, &content) {
                    Ok(backup) => {
                        editor.dirty = false;
                        let note = if backup.is_some() {
                            "Saved ✓ (backup created)"
                        } else {
                            "Saved ✓"
                        };
                        editor.status_hint = Some(note.to_string());
                        self.reload_config();
                        self.set_success(format!("Saved {} & reloaded hosts", path.display()));
                    }
                    Err(err) => {
                        editor.status_hint = Some(format!("Save failed: {err}"));
                        self.set_error(format!("Failed to save {}: {err}", path.display()));
                    }
                }
            }
            EditorTarget::EthyrConfig(path) => {
                match crate::config::settings::parse_and_validate_str(&path, &content) {
                    Ok(validated) => {
                        let write_res: anyhow::Result<()> = (|| {
                            use std::io::Write;
                            let parent = path
                                .parent()
                                .filter(|p| !p.as_os_str().is_empty())
                                .unwrap_or_else(|| std::path::Path::new("."));
                            std::fs::create_dir_all(parent)?;
                            let mut tmp = tempfile::Builder::new()
                                .prefix(".ethyr-cfg-")
                                .suffix(".tmp")
                                .tempfile_in(parent)?;
                            tmp.write_all(content.as_bytes())?;
                            tmp.as_file().sync_all()?;
                            tmp.persist(&path).map_err(|e| e.error)?;
                            Ok(())
                        })();
                        match write_res {
                            Ok(()) => {
                                editor.dirty = false;
                                editor.status_hint = Some("Saved ✓ & reloaded".to_string());
                                self.apply_validated_config(&validated);
                                self.set_success(format!(
                                    "Saved {} & reloaded preferences",
                                    path.display()
                                ));
                            }
                            Err(err) => {
                                editor.status_hint = Some(format!("Save failed: {err}"));
                                self.set_error(format!("Failed to save {}: {err}", path.display()));
                            }
                        }
                    }
                    Err(errors) => {
                        let first = errors
                            .first()
                            .map(ToString::to_string)
                            .unwrap_or_else(|| "invalid config.toml".to_string());
                        editor.status_hint = Some(format!("Invalid TOML (not saved): {first}"));
                        self.set_error(format!("config.toml validation failed: {first}"));
                    }
                }
            }
            EditorTarget::RemoteSftp {
                remote_path,
                host_alias,
                ..
            } => {
                let Some(client) = self.sftp.remote_client.clone() else {
                    editor.status_hint = Some("Disconnected from SFTP".to_string());
                    self.set_error("No active SFTP session");
                    return;
                };
                editor.saving = true;
                editor.status_hint = Some(format!("Uploading to {host_alias}…"));
                let tx = self.event_tx.clone();
                let title = editor.title.clone();
                self.sftp.busy_label = Some(format!("Saving {title} to {host_alias}..."));
                tokio::spawn(async move {
                    let result = client
                        .write_bytes(&remote_path, content.as_bytes())
                        .await
                        .map(|()| format!("Saved '{title}' to {host_alias}:{remote_path}"))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::RemoteMiniEditorSaved { result });
                });
            }
        }
    }

    fn trigger_edit_selected(&mut self) {
        match self.sftp.active_pane {
            SftpPane::Local => {
                let Some(entry) = self.sftp.selected_local().cloned() else {
                    return;
                };
                if entry.is_dir {
                    self.set_info("Cannot open a directory in $EDITOR");
                    return;
                }
                self.pending_suspend = Some(PendingSuspend::EditLocal {
                    path: PathBuf::from(entry.path),
                });
            }
            SftpPane::Remote => {
                let Some(entry) = self.sftp.selected_remote().cloned() else {
                    return;
                };
                if entry.is_dir {
                    self.set_info("Cannot open a directory in $EDITOR");
                    return;
                }
                self.trigger_edit_remote(entry.path, entry.name);
            }
        }
    }

    fn trigger_edit_remote(&mut self, remote_path: String, file_name: String) {
        let Some(client) = self.sftp.remote_client.clone() else {
            self.set_error("No active SFTP session");
            return;
        };
        let tx = self.event_tx.clone();
        self.sftp.busy_label = Some(format!("Fetching {file_name} for $EDITOR..."));
        self.set_info(format!("Downloading '{file_name}' to temp file..."));

        tokio::spawn(async move {
            let result = async {
                let bytes = client
                    .read_bytes(&remote_path)
                    .await
                    .map_err(|e| e.to_string())?;
                RemoteEditTemp::prepare(remote_path, file_name, bytes).map_err(|e| e.to_string())
            }
            .await;
            let _ = tx.send(AppEvent::RemoteEditReady { result });
        });
    }

    pub fn launch_ssh_for_host(&mut self, host: &SshHost) {
        self.local_state.record_connection(&host.alias);
        self.record_history(
            &host.alias,
            host.effective_user(),
            ConnectionKind::Ssh,
            None,
        );
        let target = self.effective_ssh_target(host);
        self.pending_suspend = Some(PendingSuspend::Ssh {
            alias: host.alias.clone(),
            target,
            landing_dir: host.landing_dir.clone(),
            has_remote_command: host.has_remote_command(),
        });
    }

    pub fn launch_remote_attach_for_host(&mut self, host: &SshHost, session: String) {
        self.local_state.record_connection(&host.alias);
        self.record_history(
            &host.alias,
            host.effective_user(),
            ConnectionKind::Tmux,
            Some(&session),
        );
        let target = self.effective_ssh_target(host);
        self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
            alias: host.alias.clone(),
            target,
            session,
            landing_dir: host.landing_dir.clone(),
            has_remote_command: host.has_remote_command(),
        });
    }

    /// Unified action dispatcher shared by keyboard shortcuts, custom keybindings, and Command Palette.
    pub fn execute_action(&mut self, action: ActionId) {
        match action {
            // Global
            ActionId::CommandPalette => self.open_command_palette(),
            ActionId::History => self.open_history_modal(),
            ActionId::EditEthyrConfig => self.open_settings_modal(),
            ActionId::Help => self.modal = Modal::Help(0),
            ActionId::Quit => {
                if self.settings.confirm_quit.value {
                    self.modal = Modal::Confirm {
                        title: "Quit ethyr".to_string(),
                        message: "Exit ethyr?".to_string(),
                        action: DeleteAction::QuitApp,
                    };
                } else {
                    self.should_quit = true;
                }
            }
            ActionId::CycleTheme => {
                let next = self.active_theme().next();
                self.cli_theme_override = None;
                if self.settings.theme.is_pinned_by_toml() {
                    self.session_theme_override = Some(next);
                    self.set_info(format!(
                        "Theme: {} (session only — set in config.toml)",
                        next.label()
                    ));
                } else {
                    self.session_theme_override = None;
                    self.local_state.set_theme(next);
                    self.settings.theme.value = next;
                    self.set_info(format!("Theme: {} (saved)", next.label()));
                }
            }
            ActionId::TabHosts => self.active_tab = ActiveTab::Hosts,
            ActionId::TabFiles => self.active_tab = ActiveTab::Sftp,
            ActionId::TabTunnels => {
                self.active_tab = ActiveTab::Tunnels;
                self.clamp_selections();
            }
            ActionId::TabSnippets => {
                self.active_tab = ActiveTab::Snippets;
                if !self.marked_hosts.is_empty() {
                    self.snippet_scope = SnippetScope::MarkedHosts;
                }
                self.clamp_selections();
            }

            // Hosts
            ActionId::HostConnect => {
                if let Some(host) = self.selected_host().cloned() {
                    self.launch_ssh_for_host(&host);
                }
            }
            ActionId::HostSftp => {
                if let Some(host) = self.selected_host().cloned() {
                    self.connect_sftp(&host);
                }
            }
            ActionId::HostAttach => self.trigger_smart_attach(),
            ActionId::HostSessions => {
                if let Some(host) = self.selected_host().cloned() {
                    self.open_remote_tmux_modal(&host);
                }
            }
            ActionId::ToggleInspector => {
                self.show_inspector = !self.show_inspector;
                let suffix = if self.settings.show_inspector.is_pinned_by_toml() {
                    " (session only — set in config.toml)"
                } else {
                    ""
                };
                self.set_info(if self.show_inspector {
                    format!("Inspector panel shown{suffix}")
                } else {
                    format!("Inspector panel hidden{suffix}")
                });
            }
            ActionId::HostSearch => {
                self.active_tab = ActiveTab::Hosts;
                self.search_active = true;
            }
            ActionId::HostAdd => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
            }
            ActionId::HostEdit => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE))
            }
            ActionId::HostEditRawConfig => self.open_raw_ssh_config_in_mini_editor(),
            ActionId::HostDelete => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            }
            ActionId::HostTelemetry => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE))
            }
            ActionId::HostUserOverride => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::NONE))
            }
            ActionId::HostCopyKey => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::NONE))
            }
            ActionId::HostMark => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE))
            }
            ActionId::HostOpenSnippets => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            }
            ActionId::HostPing => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE))
            }
            ActionId::HostPingAll => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('P'), KeyModifiers::NONE))
            }
            ActionId::HostPin => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('*'), KeyModifiers::NONE))
            }
            ActionId::HostTagFilter => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE))
            }
            ActionId::HostGroupToggle => {
                self.group_by_host = !self.group_by_host;
                self.clamp_selections();
                let suffix = if self.settings.group_by_host.is_pinned_by_toml() {
                    " (session only — set in config.toml)"
                } else {
                    ""
                };
                self.set_info(if self.group_by_host {
                    format!("Hosts view: grouped by HostName{suffix}")
                } else {
                    format!("Hosts view: flat list{suffix}")
                });
            }
            ActionId::HostSort => {
                self.sort_order = self.sort_order.next();
                let suffix = if self.settings.sort.is_pinned_by_toml() {
                    " (session only — set in config.toml)"
                } else {
                    ""
                };
                self.set_info(format!("Sort order: {}{suffix}", self.sort_order.label()));
            }
            ActionId::HostToggleGit => {
                let next = !self.hide_git_hosts();
                if self.settings.hide_git.is_pinned_by_toml() {
                    self.session_hide_git = Some(next);
                    self.clamp_selections();
                    self.set_info(format!(
                        "{} Git hosts (session only — set in config.toml)",
                        if next { "Hidden" } else { "Showing" }
                    ));
                } else {
                    self.session_hide_git = None;
                    let hidden = self.local_state.toggle_hide_git_hosts();
                    self.settings.hide_git.value = hidden;
                    self.clamp_selections();
                    let git_count = self.hosts.iter().filter(|h| h.is_git_host()).count();
                    if hidden {
                        self.set_info(format!("Hidden {git_count} Git host(s)"));
                    } else {
                        self.set_info(format!("Showing Git hosts ({git_count})"));
                    }
                }
            }
            ActionId::HostToggleTailscaleAll => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('V'), KeyModifiers::NONE))
            }
            ActionId::HostGlobalRoute => {
                let next = self.global_route_policy().next();
                self.cli_route_override = None;
                if self.settings.route.is_pinned_by_toml() {
                    self.session_route_override = Some(next);
                    self.route_cache.clear();
                    self.probe_dual_routes();
                    self.set_info(format!(
                        "Global route policy: {} (session only — set in config.toml)",
                        next.long_label()
                    ));
                } else {
                    self.session_route_override = None;
                    self.local_state.set_global_route_policy(next);
                    self.settings.route.value = next;
                    self.route_cache.clear();
                    self.probe_dual_routes();
                    self.set_info(format!("Global route policy: {}", next.long_label()));
                }
            }
            ActionId::HostPerHostRoute => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE))
            }
            ActionId::HostKeyPolicy => {
                let next = self.host_key_policy().toggle();
                self.cli_host_key_override = None;
                if self.settings.host_key_policy.is_pinned_by_toml() {
                    self.session_host_key_override = Some(next);
                    self.set_info(format!(
                        "Host key checking: {} (session only — set in config.toml)",
                        next.long_label()
                    ));
                } else {
                    self.session_host_key_override = None;
                    self.local_state.set_host_key_checking(next);
                    self.settings.host_key_policy.value = next;
                    self.set_info(format!("Host key checking: {} (saved)", next.long_label()));
                }
            }
            ActionId::HostTmuxWindow => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('w'), KeyModifiers::NONE))
            }
            ActionId::HostTmuxSplit => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('|'), KeyModifiers::NONE))
            }
            ActionId::HostReload => {
                self.handle_hosts_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE))
            }

            // Files / SFTP
            ActionId::OpenBookmarks => self.open_bookmarks_modal(),
            ActionId::AddBookmark => self.open_add_bookmark_modal(),
            ActionId::FilesPreview => self.trigger_preview_selected(),
            ActionId::FilesMiniEdit => self.trigger_mini_edit_selected(),
            ActionId::FilesExternalEdit => self.trigger_edit_selected(),
            ActionId::FilesTransfer => self.trigger_transfer(),
            ActionId::FilesNewFile => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE))
            }
            ActionId::FilesMkdir => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('N'), KeyModifiers::NONE))
            }
            ActionId::FilesRename => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('R'), KeyModifiers::NONE))
            }
            ActionId::FilesDelete => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            }
            ActionId::FilesChmod => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('M'), KeyModifiers::NONE))
            }
            ActionId::FilesFilter => {
                self.active_tab = ActiveTab::Sftp;
                self.sftp.filter_active = true;
            }
            ActionId::FilesGotoPath => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE))
            }
            ActionId::FilesSort => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE))
            }
            ActionId::FilesToggleHidden => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('.'), KeyModifiers::NONE))
            }
            ActionId::FilesToggleDiff => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::NONE))
            }
            ActionId::FilesRsyncSync => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::NONE))
            }
            ActionId::FilesDisconnect => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE))
            }
            ActionId::FilesSsh => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE))
            }
            ActionId::FilesAttach => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('A'), KeyModifiers::NONE))
            }
            ActionId::FilesSplit => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('|'), KeyModifiers::NONE))
            }
            ActionId::FilesRefresh => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE))
            }

            // Tunnels
            ActionId::TunnelToggle => {
                self.handle_tunnels_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
            }
            ActionId::TunnelNew => {
                self.handle_tunnels_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
            }
            ActionId::TunnelDelete => {
                self.handle_tunnels_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            }
            ActionId::TunnelStopAll => {
                self.handle_tunnels_key(KeyEvent::new(KeyCode::Char('X'), KeyModifiers::NONE))
            }

            // Snippets
            ActionId::SnippetRun => self.trigger_run_snippet(),
            ActionId::SnippetCycleScope => {
                self.handle_snippets_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE))
            }
            ActionId::SnippetAdd => {
                self.handle_snippets_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE))
            }
            ActionId::SnippetEdit => {
                self.handle_snippets_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE))
            }
            ActionId::SnippetDelete => {
                self.handle_snippets_key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE))
            }
        }
    }

    pub fn current_target_snapshot(&self) -> TargetSnapshot {
        let host_alias = self.selected_host().map(|h| h.alias.clone());
        let remote_alias = self
            .sftp
            .remote_alias
            .clone()
            .filter(|_| self.sftp.remote_client.is_some());
        let entry_path = match self.sftp.active_pane {
            SftpPane::Local => self.sftp.selected_local().map(|e| e.path.clone()),
            SftpPane::Remote => self.sftp.selected_remote().map(|e| e.path.clone()),
        };
        TargetSnapshot {
            tab: self.active_tab,
            host_alias,
            remote_alias,
            entry_path,
        }
    }

    pub fn open_settings_modal(&mut self) {
        self.modal = Modal::Settings(SettingsModalState {
            descriptors: all_setting_descriptors(),
            filter: String::new(),
            filter_active: false,
            selected: 0,
            editing_buffer: None,
            feedback: None,
            error: None,
        });
    }

    pub fn filtered_settings<'a>(
        &self,
        state: &'a SettingsModalState,
    ) -> Vec<&'a SettingDescriptor> {
        let q = state.filter.trim();
        if q.is_empty() {
            return state.descriptors.iter().collect();
        }
        let matcher = SkimMatcherV2::default();
        let mut scored: Vec<(i64, usize, &'a SettingDescriptor)> = state
            .descriptors
            .iter()
            .enumerate()
            .filter_map(|(i, d)| {
                let hay = format!("{} {} {} {}", d.category, d.label, d.key, d.description);
                matcher.fuzzy_match(&hay, q).map(|s| (s, i, d))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, d)| d).collect()
    }

    fn handle_settings_key(&mut self, state: &mut SettingsModalState, key: KeyEvent) {
        if let Some(mut buf) = state.editing_buffer.take() {
            match key.code {
                KeyCode::Esc => {
                    state.error = None;
                }
                KeyCode::Backspace => {
                    buf.pop();
                    state.editing_buffer = Some(buf);
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    buf.clear();
                    state.editing_buffer = Some(buf);
                }
                KeyCode::Enter => {
                    let visible = self.filtered_settings(state);
                    let sel = state.selected.min(visible.len().saturating_sub(1));
                    if let Some(desc) = visible.get(sel).cloned() {
                        match self.apply_setting_text_value(desc, &buf) {
                            Ok(msg) => {
                                state.feedback = Some(msg);
                                state.error = None;
                            }
                            Err(err) => {
                                state.error = Some(err);
                                state.editing_buffer = Some(buf);
                            }
                        }
                    }
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    buf.push(c);
                    state.editing_buffer = Some(buf);
                }
                _ => {
                    state.editing_buffer = Some(buf);
                }
            }
            self.modal = Modal::Settings(state.clone());
            return;
        }

        if state.filter_active {
            match key.code {
                KeyCode::Esc | KeyCode::Enter => {
                    state.filter_active = false;
                }
                KeyCode::Backspace => {
                    state.filter.pop();
                    state.selected = 0;
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.filter.clear();
                    state.selected = 0;
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.filter.push(c);
                    state.selected = 0;
                }
                _ => {}
            }
            self.modal = Modal::Settings(state.clone());
            return;
        }

        let visible_len = self.filtered_settings(state).len();
        match key.code {
            KeyCode::Esc => {
                if !state.filter.is_empty() {
                    state.filter.clear();
                    state.selected = 0;
                    self.modal = Modal::Settings(state.clone());
                }
            }
            KeyCode::Char('/') => {
                state.filter_active = true;
                state.error = None;
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::Char('E') => {
                self.open_ethyr_config_in_mini_editor();
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if visible_len > 0 {
                    state.selected = (state.selected + 1) % visible_len;
                }
                state.error = None;
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if visible_len > 0 {
                    state.selected = (state.selected + visible_len - 1) % visible_len;
                }
                state.error = None;
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::PageDown => {
                if visible_len > 0 {
                    state.selected = (state.selected + 10).min(visible_len - 1);
                }
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::PageUp => {
                state.selected = state.selected.saturating_sub(10);
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::Home | KeyCode::Char('g') => {
                state.selected = 0;
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::End | KeyCode::Char('G') => {
                state.selected = visible_len.saturating_sub(1);
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::Right | KeyCode::Left | KeyCode::Char('l') | KeyCode::Char('h') => {
                let forward = matches!(key.code, KeyCode::Right | KeyCode::Char('l'));
                let maybe_desc = self
                    .filtered_settings(state)
                    .get(state.selected.min(visible_len.saturating_sub(1)))
                    .cloned()
                    .cloned();
                if let Some(desc) = maybe_desc {
                    match desc.kind {
                        SettingKind::Bool | SettingKind::Choice(_) => {
                            match self.cycle_or_toggle_setting(&desc, forward) {
                                Ok(msg) => {
                                    state.feedback = Some(msg);
                                    state.error = None;
                                }
                                Err(err) => state.error = Some(err),
                            }
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::Char(' ') | KeyCode::Enter => {
                let maybe_desc = self
                    .filtered_settings(state)
                    .get(state.selected.min(visible_len.saturating_sub(1)))
                    .cloned()
                    .cloned();
                if let Some(desc) = maybe_desc {
                    match desc.kind {
                        SettingKind::Bool | SettingKind::Choice(_) => {
                            match self.cycle_or_toggle_setting(&desc, true) {
                                Ok(msg) => {
                                    state.feedback = Some(msg);
                                    state.error = None;
                                }
                                Err(err) => state.error = Some(err),
                            }
                        }
                        _ => {
                            state.editing_buffer = Some(self.settings.raw_edit_seed(&desc.id));
                            state.error = None;
                        }
                    }
                }
                self.modal = Modal::Settings(state.clone());
            }
            KeyCode::Backspace | KeyCode::Char('r') => {
                let maybe_desc = self
                    .filtered_settings(state)
                    .get(state.selected.min(visible_len.saturating_sub(1)))
                    .cloned()
                    .cloned();
                if let Some(desc) = maybe_desc {
                    match self.reset_setting_to_default(&desc) {
                        Ok(msg) => {
                            state.feedback = Some(msg);
                            state.error = None;
                        }
                        Err(err) => state.error = Some(err),
                    }
                }
                self.modal = Modal::Settings(state.clone());
            }
            _ => {
                self.modal = Modal::Settings(state.clone());
            }
        }
    }

    fn commit_raw_config(
        &mut self,
        raw: crate::config::settings::ConfigFile,
    ) -> Result<(), String> {
        let path = self.settings.config_path.clone();
        let validated = save_config_atomic(&path, &raw)?;
        self.session_theme_override = None;
        self.session_route_override = None;
        self.session_host_key_override = None;
        self.session_hide_git = None;
        self.apply_validated_config(&validated);
        Ok(())
    }

    fn cycle_or_toggle_setting(
        &mut self,
        desc: &SettingDescriptor,
        forward: bool,
    ) -> Result<String, String> {
        let mut raw = self.settings.raw_config.clone();
        let (cur_val, _) = self.settings.display_value_and_source(&desc.id);

        match desc.kind {
            SettingKind::Bool => {
                let next = cur_val != "true";
                match desc.id {
                    SettingId::ConfirmQuit => raw.general.confirm_quit = Some(next),
                    SettingId::GroupByHost => raw.hosts.group_by_host = Some(next),
                    SettingId::HideGit => raw.hosts.hide_git = Some(next),
                    SettingId::ShowInspector => raw.hosts.show_inspector = Some(next),
                    SettingId::AutoPing => raw.hosts.auto_ping = Some(next),
                    SettingId::TailscaleEnabled => raw.tailscale.enabled = Some(next),
                    SettingId::TailscaleShowOffline => raw.tailscale.show_offline = Some(next),
                    SettingId::SftpShowHidden => raw.sftp.show_hidden = Some(next),
                    SettingId::SftpConfirmOverwrite => raw.sftp.confirm_overwrite = Some(next),
                    SettingId::SftpInteractiveAuth => raw.sftp.interactive_auth = Some(next),
                    SettingId::ProdGuard => raw.security.prod_guard = Some(next),
                    SettingId::HistoryEnabled => raw.history.enabled = Some(next),
                    _ => return Err("Not a boolean setting".to_string()),
                }
                self.commit_raw_config(raw)?;
                Ok(format!("{} = {next} (saved)", desc.key))
            }
            SettingKind::Choice(opts) => {
                let idx = opts.iter().position(|&o| o == cur_val).unwrap_or(0);
                let next_idx = if forward {
                    (idx + 1) % opts.len()
                } else {
                    (idx + opts.len() - 1) % opts.len()
                };
                let next = opts[next_idx].to_string();
                match desc.id {
                    SettingId::Theme => raw.general.theme = Some(next.clone()),
                    SettingId::HostSort => raw.hosts.sort = Some(next.clone()),
                    SettingId::HostKeyPolicy => raw.ssh.host_key_policy = Some(next.clone()),
                    SettingId::RoutePolicy => raw.ssh.route = Some(next.clone()),
                    _ => return Err("Not a choice setting".to_string()),
                }
                self.commit_raw_config(raw)?;
                Ok(format!("{} = \"{next}\" (saved)", desc.key))
            }
            _ => Err("Press Enter to edit this setting".to_string()),
        }
    }

    fn apply_setting_text_value(
        &mut self,
        desc: &SettingDescriptor,
        input: &str,
    ) -> Result<String, String> {
        let trimmed = input.trim();
        let mut raw = self.settings.raw_config.clone();

        match &desc.id {
            SettingId::Editor => {
                raw.general.editor = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
            }
            SettingId::DefaultSession => {
                if trimmed.is_empty() {
                    return Err("default_session cannot be empty (use Bksp/r to reset)".to_string());
                }
                raw.ssh.default_session = Some(trimmed.to_string());
            }
            SettingId::SftpDefaultLocalDir => {
                raw.sftp.default_local_dir = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                };
            }
            SettingId::SftpControlPersist => {
                let n: u64 = trimmed
                    .parse()
                    .map_err(|_| format!("Expected integer 0..=86400 (got '{trimmed}')"))?;
                if n > 86_400 {
                    return Err("Must be <= 86400 seconds".to_string());
                }
                raw.sftp.control_persist_seconds = Some(n);
            }
            SettingId::ProtectedTags => {
                let tags: Vec<String> = trimmed
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
                raw.security.protected_tags = if tags.is_empty() { None } else { Some(tags) };
            }
            SettingId::HistoryMaxEntries => {
                let n: usize = trimmed
                    .parse()
                    .map_err(|_| format!("Expected integer >= 1 (got '{trimmed}')"))?;
                if n == 0 || n > 10_000 {
                    return Err("Must be between 1 and 10000".to_string());
                }
                raw.history.max_entries = Some(n);
            }
            SettingId::Keybinding(scope, action_id) => {
                if trimmed.is_empty() {
                    raw.kb_map_mut(*scope).remove(action_id.config_key());
                } else {
                    raw.kb_map_mut(*scope)
                        .insert(action_id.config_key().to_string(), trimmed.to_string());
                }
            }
            _ => return Err("Use ←/→ or Space for this option".to_string()),
        }

        self.commit_raw_config(raw)?;
        Ok(format!("Saved {}", desc.key))
    }

    fn reset_setting_to_default(&mut self, desc: &SettingDescriptor) -> Result<String, String> {
        let mut raw = self.settings.raw_config.clone();
        match &desc.id {
            SettingId::Theme => raw.general.theme = None,
            SettingId::Editor => raw.general.editor = None,
            SettingId::ConfirmQuit => raw.general.confirm_quit = None,
            SettingId::HostSort => raw.hosts.sort = None,
            SettingId::GroupByHost => raw.hosts.group_by_host = None,
            SettingId::HideGit => raw.hosts.hide_git = None,
            SettingId::ShowInspector => raw.hosts.show_inspector = None,
            SettingId::AutoPing => raw.hosts.auto_ping = None,
            SettingId::HostKeyPolicy => raw.ssh.host_key_policy = None,
            SettingId::RoutePolicy => raw.ssh.route = None,
            SettingId::DefaultSession => raw.ssh.default_session = None,
            SettingId::TailscaleEnabled => raw.tailscale.enabled = None,
            SettingId::TailscaleShowOffline => raw.tailscale.show_offline = None,
            SettingId::SftpShowHidden => raw.sftp.show_hidden = None,
            SettingId::SftpConfirmOverwrite => raw.sftp.confirm_overwrite = None,
            SettingId::SftpDefaultLocalDir => raw.sftp.default_local_dir = None,
            SettingId::SftpInteractiveAuth => raw.sftp.interactive_auth = None,
            SettingId::SftpControlPersist => raw.sftp.control_persist_seconds = None,
            SettingId::ProdGuard => raw.security.prod_guard = None,
            SettingId::ProtectedTags => raw.security.protected_tags = None,
            SettingId::HistoryEnabled => raw.history.enabled = None,
            SettingId::HistoryMaxEntries => raw.history.max_entries = None,
            SettingId::Keybinding(scope, action_id) => {
                raw.kb_map_mut(*scope).remove(action_id.config_key());
            }
        }
        self.commit_raw_config(raw)?;
        Ok(format!("Reset {} to default", desc.key))
    }

    pub fn open_ethyr_config_in_mini_editor(&mut self) {
        let path = self.settings.config_path.clone();
        let bytes = std::fs::read(&path).unwrap_or_else(|_| {
            crate::config::settings::MINIMAL_CONFIG_HEADER
                .as_bytes()
                .to_vec()
        });
        let title = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("config.toml")
            .to_string();
        match MiniEditor::from_bytes(title, EditorTarget::EthyrConfig(path), &bytes) {
            Ok(ed) => {
                self.modal = Modal::MiniEditor(Box::new(ed));
            }
            Err(err) => self.set_error(err),
        }
    }

    pub fn open_command_palette(&mut self) {
        let snapshot = self.current_target_snapshot();
        let target_header = match self.active_tab {
            ActiveTab::Hosts => self.selected_host().map(|h| match h.effective_user() {
                Some(u) => format!("{u}@{}", h.alias),
                None => h.alias.clone(),
            }),
            ActiveTab::Sftp => match self.sftp.active_pane {
                SftpPane::Remote => self
                    .sftp
                    .remote_alias
                    .as_ref()
                    .filter(|_| self.sftp.remote_client.is_some())
                    .map(|a| format!("{a}:{}", self.sftp.remote_dir)),
                SftpPane::Local => Some(self.sftp.local_dir.display().to_string()),
            },
            ActiveTab::Tunnels => Some("Tunnels".to_string()),
            ActiveTab::Snippets => self
                .selected_snippet()
                .map(|s| format!("Snippet: {}", s.name)),
        };

        let restore_search_active = self.search_active;
        let restore_sftp_filter_active = self.sftp.filter_active;
        self.search_active = false;
        self.sftp.filter_active = false;

        self.modal = Modal::Palette(PaletteState {
            query: String::new(),
            selected: 0,
            target_header,
            snapshot,
            warning: None,
            restore_search_active,
            restore_sftp_filter_active,
        });
    }

    pub fn palette_filtered_items(&self, state: &PaletteState) -> Vec<PaletteItem> {
        let q = state.query.trim();
        let matcher = SkimMatcherV2::default();
        let current_scope = ActionScope::from_tab(self.active_tab);

        let mut scored: Vec<(i64, usize, PaletteItem)> = all_actions()
            .iter()
            .enumerate()
            .filter(|(_, spec)| spec.id != ActionId::CommandPalette)
            .filter_map(|(orig_idx, spec)| {
                let availability = evaluate_availability(spec, self);
                let label_for_search = match &availability {
                    ActionAvailability::Available {
                        dynamic_label: Some(lbl),
                    } => lbl.as_str(),
                    _ => spec.label,
                };
                if q.is_empty() {
                    let recent_bonus = self
                        .recent_palette_actions
                        .iter()
                        .position(|&id| id == spec.id)
                        .map(|pos| 100_000 - (pos as i64 * 1000))
                        .unwrap_or(0);
                    let scope_bonus = if spec.scope == current_scope {
                        500
                    } else if spec.scope == ActionScope::Global {
                        250
                    } else {
                        0
                    };
                    let avail_bonus = if availability.is_available() { 100 } else { 0 };
                    Some((
                        recent_bonus + scope_bonus + avail_bonus,
                        orig_idx,
                        PaletteItem { spec, availability },
                    ))
                } else {
                    let haystack = format!(
                        "{} {} {} {}",
                        label_for_search, spec.label, spec.keywords, spec.category
                    );
                    matcher.fuzzy_match(&haystack, q).map(|score| {
                        let scope_bonus = if spec.scope == current_scope { 40 } else { 0 };
                        let avail_bonus = if availability.is_available() { 20 } else { -20 };
                        (
                            score + scope_bonus + avail_bonus,
                            orig_idx,
                            PaletteItem { spec, availability },
                        )
                    })
                }
            })
            .collect();

        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, item)| item).collect()
    }

    fn handle_palette_key(&mut self, state: &mut PaletteState, key: KeyEvent) {
        let items = self.palette_filtered_items(state);
        match key.code {
            KeyCode::Esc => {
                // Restore previous search/filter focus cleanly (Spec §2)
                self.search_active = state.restore_search_active;
                self.sftp.filter_active = state.restore_sftp_filter_active;
            }
            KeyCode::Down => {
                if !items.is_empty() {
                    state.selected = (state.selected + 1) % items.len();
                }
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::Up => {
                if !items.is_empty() {
                    state.selected = (state.selected + items.len() - 1) % items.len();
                }
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::Backspace => {
                state.query.pop();
                state.selected = 0;
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                state.query.clear();
                state.selected = 0;
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::Enter => {
                let idx = state.selected.min(items.len().saturating_sub(1));
                let Some(chosen) = items.get(idx) else {
                    self.modal = Modal::Palette(state.clone());
                    return;
                };
                if !chosen.availability.is_available() {
                    state.warning = Some(match &chosen.availability {
                        ActionAvailability::Unavailable { reason } => reason.clone(),
                        _ => "Action unavailable".to_string(),
                    });
                    self.modal = Modal::Palette(state.clone());
                    return;
                }
                // Guard against target drift during background refresh (Spec §2)
                let now_snap = self.current_target_snapshot();
                let target_sensitive =
                    matches!(chosen.spec.scope, ActionScope::Hosts | ActionScope::Files);
                let host_drifted = state.snapshot.host_alias != now_snap.host_alias;
                let remote_drifted = state.snapshot.remote_alias != now_snap.remote_alias;
                if target_sensitive && (host_drifted || remote_drifted) {
                    state.snapshot = now_snap;
                    state.target_header = self.selected_host().map(|h| match h.effective_user() {
                        Some(u) => format!("{u}@{}", h.alias),
                        None => h.alias.clone(),
                    });
                    state.warning = Some(
                        "Target changed during refresh — verify target and press Enter again"
                            .to_string(),
                    );
                    self.modal = Modal::Palette(state.clone());
                    return;
                }

                let action_id = chosen.spec.id;
                self.recent_palette_actions.retain(|&id| id != action_id);
                self.recent_palette_actions.insert(0, action_id);
                self.recent_palette_actions.truncate(12);
                self.execute_action(action_id);
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                state.query.push(c);
                state.selected = 0;
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            _ => {
                self.modal = Modal::Palette(state.clone());
            }
        }
    }

    pub fn open_bookmarks_modal(&mut self) {
        let remote_alias = match self.sftp.active_pane {
            SftpPane::Remote => {
                if self.sftp.remote_client.is_none() {
                    self.set_error("Connect SFTP to a remote host first");
                    return;
                }
                self.sftp.remote_alias.clone()
            }
            SftpPane::Local => None,
        };
        self.modal = Modal::Bookmarks(BookmarksModalState {
            query: String::new(),
            selected: 0,
            remote_alias,
        });
    }

    pub fn open_add_bookmark_modal(&mut self) {
        let (path, scope, remote_alias) = match self.sftp.active_pane {
            SftpPane::Local => (
                self.sftp.local_dir.display().to_string(),
                BookmarkScope::Local,
                None,
            ),
            SftpPane::Remote => {
                let Some(alias) = self
                    .sftp
                    .remote_alias
                    .clone()
                    .filter(|_| self.sftp.remote_client.is_some())
                else {
                    self.set_error("Connect SFTP to a remote host first");
                    return;
                };
                let path = self.sftp.remote_dir.clone();
                (
                    path,
                    BookmarkScope::RemoteHost {
                        alias: alias.clone(),
                    },
                    Some(alias),
                )
            }
        };
        let suggested_name = path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or("root")
            .to_string();

        self.modal = Modal::BookmarkForm(BookmarkFormState {
            edit_index: None,
            name: suggested_name,
            path,
            scope,
            remote_alias,
            field_idx: 0,
            error: None,
        });
    }

    pub fn filtered_bookmark_indices(&self, state: &BookmarksModalState) -> Vec<usize> {
        let base = match &state.remote_alias {
            Some(alias) => self.bookmarks.indices_for_remote(alias),
            None => self.bookmarks.indices_for_local(),
        };
        let q = state.query.trim();
        if q.is_empty() {
            return base;
        }
        let matcher = SkimMatcherV2::default();
        let mut scored: Vec<(i64, usize)> = base
            .into_iter()
            .filter_map(|idx| {
                let bm = &self.bookmarks.bookmarks[idx];
                let hay = format!("{} {} {}", bm.name, bm.path, bm.scope.label());
                matcher.fuzzy_match(&hay, q).map(|s| (s, idx))
            })
            .collect();
        scored.sort_by_key(|a| std::cmp::Reverse(a.0));
        scored.into_iter().map(|(_, i)| i).collect()
    }

    fn handle_bookmarks_key(&mut self, state: &mut BookmarksModalState, key: KeyEvent) {
        let matched = self.filtered_bookmark_indices(state);
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Down => {
                if !matched.is_empty() {
                    state.selected = (state.selected + 1) % matched.len();
                }
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::Up => {
                if !matched.is_empty() {
                    state.selected = (state.selected + matched.len() - 1) % matched.len();
                }
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::Backspace => {
                state.query.pop();
                state.selected = 0;
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::Enter => {
                let idx = state.selected.min(matched.len().saturating_sub(1));
                if let Some(&bm_idx) = matched.get(idx) {
                    self.jump_to_bookmark(bm_idx);
                } else {
                    self.modal = Modal::Bookmarks(state.clone());
                }
            }
            KeyCode::Char('a') if state.query.is_empty() => {
                self.open_add_bookmark_modal();
            }
            KeyCode::Char('e') if state.query.is_empty() => {
                let idx = state.selected.min(matched.len().saturating_sub(1));
                if let Some(&bm_idx) = matched.get(idx)
                    && let Some(bm) = self.bookmarks.bookmarks.get(bm_idx).cloned()
                {
                    self.modal = Modal::BookmarkForm(BookmarkFormState {
                        edit_index: Some(bm_idx),
                        name: bm.name,
                        path: bm.path,
                        scope: bm.scope,
                        remote_alias: state.remote_alias.clone(),
                        field_idx: 0,
                        error: None,
                    });
                } else {
                    self.modal = Modal::Bookmarks(state.clone());
                }
            }
            KeyCode::Char('d') if state.query.is_empty() => {
                let idx = state.selected.min(matched.len().saturating_sub(1));
                if let Some(&bm_idx) = matched.get(idx)
                    && let Some(bm) = self.bookmarks.bookmarks.get(bm_idx).cloned()
                {
                    self.modal = Modal::Confirm {
                        title: "Delete Bookmark".to_string(),
                        message: format!("Delete bookmark '{}' ({})?", bm.name, bm.path),
                        action: DeleteAction::Bookmark {
                            index: bm_idx,
                            name: bm.name,
                        },
                    };
                } else {
                    self.modal = Modal::Bookmarks(state.clone());
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                state.query.push(c);
                state.selected = 0;
                self.modal = Modal::Bookmarks(state.clone());
            }
            _ => {
                self.modal = Modal::Bookmarks(state.clone());
            }
        }
    }

    fn jump_to_bookmark(&mut self, bm_idx: usize) {
        let Some(bm) = self.bookmarks.bookmarks.get(bm_idx).cloned() else {
            return;
        };
        if !bm.scope.is_remote() {
            match local::resolve_dir(&self.sftp.local_dir, &bm.path) {
                Ok(dir) => {
                    self.sftp.local_dir = dir.clone();
                    self.sftp.local_filter.clear();
                    self.sftp.local_marked.clear();
                    self.sftp.local_selected = 0;
                    if let Err(err) = self.sftp.refresh_local() {
                        self.set_error(err.to_string());
                    } else {
                        self.set_success(format!(
                            "Opened bookmark '{}': {}",
                            bm.name,
                            dir.display()
                        ));
                    }
                }
                Err(err) => {
                    // Spec §4: keep current directory and offer to edit the bookmark
                    self.set_error(format!(
                        "Bookmark '{}' inaccessible ({err}) — edit bookmark below",
                        bm.name
                    ));
                    self.modal = Modal::BookmarkForm(BookmarkFormState {
                        edit_index: Some(bm_idx),
                        name: bm.name,
                        path: bm.path,
                        scope: bm.scope,
                        remote_alias: None,
                        field_idx: 1,
                        error: Some(err.to_string()),
                    });
                }
            }
        } else {
            let Some(client) = self.sftp.remote_client.clone() else {
                self.set_error("No active SFTP connection");
                return;
            };
            let current_dir = self.sftp.remote_dir.clone();
            let show_hidden = self.sftp.show_hidden;
            let sort = self.sftp.sort;
            let tx = self.event_tx.clone();
            let bm_path = bm.path.clone();
            self.sftp.busy_label = Some(format!("Opening bookmark '{}'...", bm.name));
            tokio::spawn(async move {
                match client.resolve_dir(&current_dir, &bm_path).await {
                    Ok(resolved) => {
                        let result = client
                            .list_dir(&resolved, show_hidden, sort)
                            .await
                            .map_err(|e| e.to_string());
                        let _ = tx.send(AppEvent::RemoteDirLoaded {
                            path: resolved,
                            result,
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AppEvent::RemoteBookmarkJumpFailed {
                            bookmark_index: bm_idx,
                            error: err.to_string(),
                        });
                    }
                }
            });
        }
    }

    fn handle_bookmark_form_key(&mut self, form: &mut BookmarkFormState, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Tab | KeyCode::Down => {
                form.field_idx = (form.field_idx + 1) % 3;
                self.modal = Modal::BookmarkForm(form.clone());
            }
            KeyCode::BackTab | KeyCode::Up => {
                form.field_idx = (form.field_idx + 2) % 3;
                self.modal = Modal::BookmarkForm(form.clone());
            }
            KeyCode::Left | KeyCode::Right if form.field_idx == 2 => {
                if let Some(alias) = &form.remote_alias {
                    form.scope = match &form.scope {
                        BookmarkScope::RemoteHost { .. } => BookmarkScope::RemoteGlobal,
                        BookmarkScope::RemoteGlobal => BookmarkScope::RemoteHost {
                            alias: alias.clone(),
                        },
                        BookmarkScope::Local => BookmarkScope::Local,
                    };
                }
                form.error = None;
                self.modal = Modal::BookmarkForm(form.clone());
            }
            KeyCode::Backspace => {
                match form.field_idx {
                    0 => {
                        form.name.pop();
                    }
                    1 => {
                        form.path.pop();
                    }
                    _ => {}
                }
                form.error = None;
                self.modal = Modal::BookmarkForm(form.clone());
            }
            KeyCode::Enter => {
                let bm = Bookmark {
                    name: form.name.clone(),
                    path: form.path.clone(),
                    scope: form.scope.clone(),
                };
                let res = if let Some(idx) = form.edit_index {
                    self.bookmarks.update(idx, bm).map(|()| "Updated")
                } else {
                    self.bookmarks.add(bm).map(|_| "Saved")
                };
                match res {
                    Ok(verb) => {
                        self.set_success(format!("{verb} bookmark '{}'", form.name.trim()));
                    }
                    Err(err) => {
                        form.error = Some(err);
                        self.modal = Modal::BookmarkForm(form.clone());
                    }
                }
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                match form.field_idx {
                    0 => form.name.push(c),
                    1 => form.path.push(c),
                    _ => {}
                }
                form.error = None;
                self.modal = Modal::BookmarkForm(form.clone());
            }
            _ => {
                self.modal = Modal::BookmarkForm(form.clone());
            }
        }
    }

    pub fn open_history_modal(&mut self) {
        self.modal = Modal::History(HistoryModalState {
            query: String::new(),
            selected: 0,
            confirm_clear: false,
        });
    }

    pub fn filtered_history_indices(&self, state: &HistoryModalState) -> Vec<usize> {
        let q = state.query.trim();
        if q.is_empty() {
            return (0..self.history.entries.len()).collect();
        }
        let matcher = SkimMatcherV2::default();
        let mut scored: Vec<(i64, usize)> = self
            .history
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| {
                let hay = format!(
                    "{} {} {} {}",
                    e.alias,
                    e.user.as_deref().unwrap_or(""),
                    e.kind.label(),
                    e.tmux_session.as_deref().unwrap_or("")
                );
                matcher.fuzzy_match(&hay, q).map(|s| (s, i))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, i)| i).collect()
    }

    fn handle_history_key(&mut self, state: &mut HistoryModalState, key: KeyEvent) {
        if state.confirm_clear {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => {
                    self.history.clear();
                    state.confirm_clear = false;
                    state.selected = 0;
                    self.set_success("Cleared connection history");
                    self.modal = Modal::History(state.clone());
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    state.confirm_clear = false;
                    self.modal = Modal::History(state.clone());
                }
                _ => {
                    self.modal = Modal::History(state.clone());
                }
            }
            return;
        }

        let matched = self.filtered_history_indices(state);
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Down => {
                if !matched.is_empty() {
                    state.selected = (state.selected + 1) % matched.len();
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Up => {
                if !matched.is_empty() {
                    state.selected = (state.selected + matched.len() - 1) % matched.len();
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Backspace => {
                state.query.pop();
                state.selected = 0;
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Enter => {
                let idx = state.selected.min(matched.len().saturating_sub(1));
                if let Some(&entry_idx) = matched.get(idx) {
                    self.reconnect_history_entry(entry_idx, false);
                } else {
                    self.modal = Modal::History(state.clone());
                }
            }
            KeyCode::Char('f') if state.query.is_empty() => {
                let idx = state.selected.min(matched.len().saturating_sub(1));
                if let Some(&entry_idx) = matched.get(idx) {
                    self.reconnect_history_entry(entry_idx, true);
                } else {
                    self.modal = Modal::History(state.clone());
                }
            }
            KeyCode::Char('d') if state.query.is_empty() => {
                let idx = state.selected.min(matched.len().saturating_sub(1));
                if let Some(&entry_idx) = matched.get(idx) {
                    self.history.remove(entry_idx);
                    let new_len = self.filtered_history_indices(state).len();
                    if state.selected >= new_len {
                        state.selected = new_len.saturating_sub(1);
                    }
                    self.set_info("Removed history entry");
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Char('X') if state.query.is_empty() => {
                if !self.history.entries.is_empty() {
                    state.confirm_clear = true;
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                state.query.push(c);
                state.selected = 0;
                self.modal = Modal::History(state.clone());
            }
            _ => {
                self.modal = Modal::History(state.clone());
            }
        }
    }

    fn reconnect_history_entry(&mut self, entry_idx: usize, force_sftp: bool) {
        let Some(entry) = self.history.entries.get(entry_idx).cloned() else {
            return;
        };
        // Spec §7: resolve EXACT alias in current inventory; never fall back to fuzzy match.
        let Some(mut host) = self.hosts.iter().find(|h| h.alias == entry.alias).cloned() else {
            self.set_error(format!(
                "Host '{}' is no longer in your SSH/Tailscale inventory",
                entry.alias
            ));
            return;
        };
        if let Some(u) = entry.user {
            host.session_user = Some(u);
        }
        if force_sftp || entry.kind == ConnectionKind::Sftp {
            self.connect_sftp(&host);
        } else if entry.kind == ConnectionKind::Tmux {
            let sess = entry
                .tmux_session
                .unwrap_or_else(|| self.settings.default_session.value.clone());
            self.launch_remote_attach_for_host(&host, sess);
        } else {
            self.launch_ssh_for_host(&host);
        }
    }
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

/// Reorder host indices so entries sharing the same `group_key()` appear contiguously,
/// preserving the first-seen position of each group and relative order within each group.
fn group_indices_by_host(hosts: &[SshHost], ordered: Vec<usize>) -> Vec<usize> {
    let mut group_order: Vec<String> = Vec::new();
    let mut buckets: HashMap<String, Vec<usize>> = HashMap::new();

    for idx in ordered {
        let Some(host) = hosts.get(idx) else {
            continue;
        };
        let key = host.group_key();
        if !buckets.contains_key(&key) {
            group_order.push(key.clone());
        }
        buckets.entry(key).or_default().push(idx);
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
    fn groups_indices_with_same_hostname_contiguously() {
        let hosts = vec![
            mk("alpha-root", "10.0.0.1", "root"),
            mk("beta", "10.0.0.2", "dev"),
            mk("zeta-devops", "10.0.0.1", "devops"),
        ];
        let grouped = group_indices_by_host(&hosts, vec![0, 1, 2]);
        assert_eq!(grouped, vec![0, 2, 1]);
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
    fn standalone_files_exits_on_esc_instead_of_returning_to_hosts() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(&cfg, "").unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        app.open_local_files(dir.path().to_path_buf(), None);
        app.standalone_files = true;
        assert!(!app.should_quit);

        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.should_quit);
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
}
