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
use crate::actions::{ActionAvailability, ActionId, ActionScope, ActionSpec, all_actions};
use crate::config::bookmarks::{Bookmark, BookmarkScope, BookmarkStore};
use crate::config::history::{ConnectionKind, HistoryStore};
use crate::config::settings::{
    CliOverrides, EffectiveSettings, SettingDescriptor, SettingId, SettingKind, SortOrderConfig,
    ValidatedConfig, all_setting_descriptors, resolve_effective, save_config_atomic,
};
use crate::config::state::{LocalState, StatePresence};
use crate::config::{self, ForwardKind, ForwardRule, HostDraft, SshHost, writer};
use crate::editor::{
    EditConflict, EditorCommand, EditorTarget, MAX_EDITOR_BYTES, MiniEditor, SyntaxKind,
};
use crate::fsutil::{WriteMode, atomic_write, parent_dir};
use crate::git::{
    self, GitBranchInfo, GitDirtyFile, GitRadar, GitRefDiffSummary, GitTagInfo, GitTarget,
    GitTowerBundle, GitWorktreeInfo, RefChangesPayload,
};
use crate::sftp::client::{
    EditSave, PREVIEW_MAX_BYTES, RemoteSftpClient, TransferBatch, remote_dir_sizes,
};
use crate::sftp::diff::{FileDiffState, MAX_DIFF_BYTES};
use crate::sftp::editor::RemoteEditTemp;
use crate::sftp::find::{FindQuery, PanelizedView, local_find, remote_find};
use crate::sftp::sync::{RsyncJob, SyncDirection};
use crate::sftp::sync_run::{self, SshLink, SyncEnd, SyncEvent, SyncPhase, SyncState};
use crate::sftp::{
    FileEntry, FollowDelta, PreserveAttrs, SftpSort, TransferDirection, TransferOp,
    TransferProgress, effective_entry_size, glob_match, join_remote_path, local,
    parent_remote_path, parse_octal_mode, parse_size_filter_token, sort_entries_with_sizes,
};
use crate::ssh::control_master::{self, ControlMasterManager};
use crate::ssh::keys::{self, SshPublicKey};
use crate::ssh::known_hosts::{self, HostKeyDiagnostic};
use crate::ssh::options::HostKeyPolicy;
use crate::ssh::ping::{self, PingStatus};
use crate::ssh::route::{self, RouteKind, RoutePolicy};
use crate::ssh::snippets::{
    self, FileActionContext, Snippet, SnippetExecStatus, SnippetHostResult, SnippetKind,
    SnippetStore, expand_file_command,
};
use crate::ssh::tailscale::{self, TailscaleDiscovery};
use crate::ssh::telemetry::{self, HostTelemetry, TelemetryState};
use crate::ssh::tmux::{self, RemoteTmuxSession};
use crate::ssh::tunnel::{TunnelEntry, TunnelKey, TunnelManager};
use crate::text_encoding::TextEncoding;
use crate::ui::editor_view::EditorLayoutRect;
use crate::ui::git_tower::GitTowerLayoutRect;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnippetKindFilter {
    #[default]
    All,
    Host,
    File,
}

impl SnippetKindFilter {
    pub fn next(self) -> Self {
        match self {
            Self::All => Self::Host,
            Self::Host => Self::File,
            Self::File => Self::All,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Host => "Host",
            Self::File => "File",
        }
    }

    pub fn matches(self, kind: SnippetKind) -> bool {
        match self {
            Self::All => true,
            Self::Host => kind.matches_host(),
            Self::File => kind.matches_file(),
        }
    }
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
    FileActionFinished {
        run_id: u64,
        is_remote: bool,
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
    /// New content of a directory reloaded without the user asking.
    RemoteDirRefreshed {
        path: String,
        entries: Vec<FileEntry>,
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
    Sync {
        id: u64,
        event: SyncEvent,
    },
    TransferFinished {
        /// Connection the transfer used, and the host behind it.
        connection: u64,
        alias: String,
        direction: TransferDirection,
        result: Result<String, String>,
    },
    /// Result of an operation on a host: ignored when the user has moved to another one, so that
    /// nothing from the first is shown, edited or deleted on the second.
    FromHost {
        connection: u64,
        alias: String,
        event: Box<AppEvent>,
    },
    SftpLost {
        reason: String,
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
        target: EditorTarget,
        data: Vec<u8>,
        result: Result<EditSave, String>,
    },
    PreviewLoaded {
        result: Result<FilePreviewState, String>,
    },
    PreviewFollowInit {
        path: String,
        result: Result<(Vec<u8>, u64, bool), String>,
    },
    PreviewFollowUpdate {
        path: String,
        result: Result<FollowDelta, String>,
    },
    DirSizeComputed {
        pane: SftpPane,
        path: String,
        size: Option<u64>,
    },
    DirSizeBatchFinished {
        pane: SftpPane,
        paths: Vec<String>,
        result: Result<Vec<(String, u64)>, String>,
    },
    FileDiffLoaded {
        result: Result<FileDiffState, String>,
    },
    FindFinished {
        pane: SftpPane,
        label: String,
        result: Result<(Vec<FileEntry>, bool), String>,
    },
    GitRadarLoaded {
        pane: SftpPane,
        dir: String,
        radar: Option<GitRadar>,
    },
    GitDiffLoaded {
        result: Result<FileDiffState, String>,
    },
    GitActionFinished {
        pane: SftpPane,
        message: String,
        result: Result<(), String>,
    },
    GitTowerBundleLoaded {
        pane: SftpPane,
        result: Result<GitTowerBundle, String>,
    },
    GitRefChangesLoaded {
        request_id: u64,
        label: String,
        right_ref: String,
        result: Result<RefChangesPayload, String>,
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
    pub from_tail: bool,
    pub hex_mode: bool,
    pub syntax: SyntaxKind,
    pub raw_bytes: Vec<u8>,
    pub lines: Vec<String>,
    pub scroll: usize,
    pub search_active: bool,
    pub search_query: String,
    pub matches: Vec<usize>,
    pub match_cursor: usize,
    pub follow: bool,
    pub follow_paused: bool,
    pub offset: u64,
    pub last_poll: Instant,
    pub poll_in_flight: bool,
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
        let syntax = SyntaxKind::detect_for_path(&name, &path);
        let mut st = Self {
            name,
            path,
            is_remote,
            size,
            truncated,
            from_tail: false,
            hex_mode: is_binary,
            syntax,
            raw_bytes: bytes.to_vec(),
            lines: Vec::new(),
            scroll: 0,
            search_active: false,
            search_query: String::new(),
            matches: Vec::new(),
            match_cursor: 0,
            follow: false,
            follow_paused: false,
            offset: bytes.len() as u64,
            last_poll: Instant::now(),
            poll_in_flight: false,
        };
        st.rebuild_lines();
        st
    }

    pub fn syntax_badge(&self) -> String {
        format!(" [{}]", self.syntax.label())
    }

    pub fn rebuild_lines(&mut self) {
        self.lines = if self.hex_mode {
            format_hex_preview(&self.raw_bytes[..self.raw_bytes.len().min(4096)])
        } else {
            let text = String::from_utf8_lossy(&self.raw_bytes);
            let mut out: Vec<String> = text.lines().map(|l| l.replace('\t', "    ")).collect();
            if out.is_empty() {
                out.push("(empty file)".to_string());
            }
            out
        };
        self.recompute_matches();
        let max_scroll = self.lines.len().saturating_sub(1);
        self.scroll = self.scroll.min(max_scroll);
    }

    pub fn toggle_hex(&mut self) {
        self.hex_mode = !self.hex_mode;
        self.rebuild_lines();
    }

    pub fn recompute_matches(&mut self) {
        let q = self.search_query.to_lowercase();
        if q.is_empty() {
            self.matches.clear();
            self.match_cursor = 0;
            return;
        }
        self.matches = self
            .lines
            .iter()
            .enumerate()
            .filter_map(|(idx, line)| line.to_lowercase().contains(&q).then_some(idx))
            .collect();
        if self.match_cursor >= self.matches.len() {
            self.match_cursor = 0;
        }
    }

    pub fn jump_to_current_match(&mut self) {
        if let Some(&line_idx) = self.matches.get(self.match_cursor) {
            self.scroll = line_idx;
            if self.follow {
                self.follow_paused = true;
            }
        }
    }

    pub fn jump_next_match(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        self.match_cursor = (self.match_cursor + 1) % self.matches.len();
        self.jump_to_current_match();
    }

    pub fn jump_prev_match(&mut self) {
        if self.matches.is_empty() {
            return;
        }
        self.match_cursor = (self.match_cursor + self.matches.len() - 1) % self.matches.len();
        self.jump_to_current_match();
    }

    pub fn apply_tail_snapshot(&mut self, bytes: Vec<u8>, new_offset: u64, from_tail: bool) {
        self.raw_bytes = bytes;
        self.offset = new_offset;
        self.size = new_offset;
        self.from_tail = from_tail;
        self.truncated = from_tail;
        self.rebuild_lines();
        self.scroll = self.lines.len().saturating_sub(1);
    }

    pub fn apply_follow_delta(&mut self, delta: FollowDelta) {
        const MAX_FOLLOW_BUFFER: usize = PREVIEW_MAX_BYTES * 2;
        match delta {
            FollowDelta::Unchanged => {}
            FollowDelta::Appended { bytes, new_offset } => {
                self.raw_bytes.extend_from_slice(&bytes);
                if self.raw_bytes.len() > MAX_FOLLOW_BUFFER {
                    let drop_n = self.raw_bytes.len() - MAX_FOLLOW_BUFFER;
                    self.raw_bytes.drain(..drop_n);
                    if let Some(nl) = self.raw_bytes.iter().position(|&b| b == b'\n') {
                        self.raw_bytes.drain(..=nl);
                    }
                    self.from_tail = true;
                }
                self.offset = new_offset;
                self.size = new_offset;
                self.rebuild_lines();
                if !self.follow_paused {
                    self.scroll = self.lines.len().saturating_sub(1);
                }
            }
            FollowDelta::Truncated { bytes, new_offset } => {
                self.raw_bytes = bytes;
                self.offset = new_offset;
                self.size = new_offset;
                self.from_tail = false;
                self.truncated = false;
                self.rebuild_lines();
                if !self.follow_paused {
                    self.scroll = self.lines.len().saturating_sub(1);
                }
            }
        }
    }
}

fn format_hex_preview(bytes: &[u8]) -> Vec<String> {
    let mut lines = vec![
        format!("Hex dump (showing {} bytes):", bytes.len()),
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
    pub kind: SnippetKind,
    pub ext_filter: String,
    pub confirm: bool,
    pub description: String,
    pub field_idx: usize,
    pub error: Option<String>,
}

impl SnippetFormState {
    pub const FIELD_COUNT: usize = 6;

    pub fn new_with_kind(kind: SnippetKind) -> Self {
        Self {
            edit_index: None,
            name: String::new(),
            command: String::new(),
            kind,
            ext_filter: String::new(),
            confirm: false,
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
            kind: snippet.kind,
            ext_filter: snippet.ext_filter.clone(),
            confirm: snippet.confirm,
            description: snippet.description.clone(),
            field_idx: 0,
            error: None,
        }
    }

    pub fn text_field_mut(&mut self, idx: usize) -> Option<&mut String> {
        match idx {
            0 => Some(&mut self.name),
            1 => Some(&mut self.command),
            3 => Some(&mut self.ext_filter),
            5 => Some(&mut self.description),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileActionPickerState {
    pub ctx: FileActionContext,
    pub query: String,
    pub selected: usize,
    pub show_all_ext: bool,
}

#[derive(Debug, Clone)]
pub struct ActionOutputState {
    pub run_id: u64,
    pub name: String,
    pub scope_label: String,
    pub command: String,
    pub status: SnippetExecStatus,
    pub scroll: usize,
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
        entries: Vec<(String, String)>,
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
    Rsync {
        job: RsyncJob,
    },
    RunSnippet {
        snippet: Snippet,
        targets: Vec<SshHost>,
    },
    RunFileAction {
        name: String,
        command: String,
        ctx: FileActionContext,
    },
    GitRevertFile {
        pane: SftpPane,
        target: GitTarget,
        rel_path: String,
        abs_path: String,
        is_untracked: bool,
    },
    GitCheckoutBranch {
        pane: SftpPane,
        target: GitTarget,
        branch: String,
    },
    GitDeleteBranch {
        pane: SftpPane,
        target: GitTarget,
        branch: String,
        force: bool,
    },
    GitRemoveWorktree {
        pane: SftpPane,
        target: GitTarget,
        wt_path: String,
        force: bool,
    },
    GitDeleteCheckpoint {
        pane: SftpPane,
        target: GitTarget,
        full_ref: String,
        name: String,
    },
    GitRestoreFileFromRef {
        pane: SftpPane,
        target: GitTarget,
        git_ref: String,
        rel_path: String,
    },
    ProtectedMove {
        direction: TransferDirection,
        items: Vec<FileEntry>,
        preserve: PreserveAttrs,
    },
    QuitApp,
}

/// What it takes to accept a confirmation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmGuard {
    /// `y` or Enter: nothing is lost.
    EnterOrY,
    /// `y` only, so that pressing Enter once too often never destroys anything.
    YOnly,
    /// The alias of the protected host, then Enter.
    TypeAlias { expected: String, typed: String },
}

impl ConfirmGuard {
    pub fn type_alias(expected: &str) -> Self {
        Self::TypeAlias {
            expected: expected.to_string(),
            typed: String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum InputAction {
    MkdirLocal(SftpPane),
    MkdirRemote,
    NewFileLocal(SftpPane),
    NewFileRemote,
    RenameLocal {
        old_path: PathBuf,
    },
    RenameRemote {
        old_path: String,
    },
    GoToLocalPath(SftpPane),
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
    SelectPattern,
    UnselectPattern,
    GitCreateBranch {
        pane: SftpPane,
        target: GitTarget,
        start_point: Option<String>,
    },
}

#[derive(Debug, Clone)]
pub struct InputModalState {
    pub title: String,
    pub prompt: String,
    pub value: String,
    pub cursor: usize,
    pub selected_all: bool,
    pub action: InputAction,
}

impl InputModalState {
    pub fn new(title: String, prompt: String, value: String, action: InputAction) -> Self {
        let cursor = value.chars().count();
        Self {
            title,
            prompt,
            value,
            cursor,
            selected_all: false,
            action,
        }
    }

    pub fn preselected(title: String, prompt: String, value: String, action: InputAction) -> Self {
        let cursor = value.chars().count();
        let selected_all = !value.is_empty();
        Self {
            title,
            prompt,
            value,
            cursor,
            selected_all,
            action,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CopyOptionsState {
    pub direction: TransferDirection,
    pub op: TransferOp,
    pub items: Vec<FileEntry>,
    pub conflicts: Vec<String>,
    pub destination_label: String,
    pub protected_alias: Option<String>,
    pub preserve: PreserveAttrs,
}

#[derive(Debug, Clone)]
pub struct OverwriteGuardState {
    pub direction: TransferDirection,
    pub op: TransferOp,
    pub items: Vec<FileEntry>,
    pub conflicts: Vec<String>,
    pub destination_label: String,
    /// Set when uploading to or moving from a protected host: its alias must be typed.
    pub protected_alias: Option<String>,
    pub typed: String,
    pub preserve: PreserveAttrs,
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

#[derive(Debug, Clone)]
pub struct FindModalState {
    pub pane: SftpPane,
    pub is_remote: bool,
    pub root_label: String,
    pub query: FindQuery,
    pub field_idx: usize,
    pub error: Option<String>,
}

impl FindModalState {
    pub const FIELD_COUNT: usize = 5;
}

#[derive(Debug, Clone)]
pub struct StagingModalState {
    pub is_remote: bool,
    pub selected: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitTowerTab {
    Graph,
    Branches,
    Worktrees,
    Tags,
    Dirty,
}

impl GitTowerTab {
    pub fn next(self) -> Self {
        match self {
            Self::Graph => Self::Branches,
            Self::Branches => Self::Worktrees,
            Self::Worktrees => Self::Tags,
            Self::Tags => Self::Dirty,
            Self::Dirty => Self::Graph,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Graph => Self::Dirty,
            Self::Branches => Self::Graph,
            Self::Worktrees => Self::Branches,
            Self::Tags => Self::Worktrees,
            Self::Dirty => Self::Tags,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Graph => "Graph",
            Self::Branches => "Branches",
            Self::Worktrees => "Worktrees",
            Self::Tags => "Tags/CP",
            Self::Dirty => "Dirty",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitTowerFocus {
    Left,
    Files,
}

#[derive(Debug, Clone)]
pub struct GitTowerState {
    pub pane: SftpPane,
    pub target: GitTarget,
    pub radar: GitRadar,
    pub bundle: GitTowerBundle,
    pub tab: GitTowerTab,
    pub focus: GitTowerFocus,
    pub selected: usize,
    pub file_selected: usize,
    pub filter: String,
    pub filter_active: bool,
    pub graph_all_branches: bool,
    pub base_ref: Option<String>,
    pub ref_diff: GitRefDiffSummary,
    pub diff_request_id: u64,
    pub loading: bool,
}

impl GitTowerState {
    pub fn visible_graph_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..self.bundle.graph.len()).collect();
        }
        self.bundle
            .graph
            .iter()
            .enumerate()
            .filter(|(_, g)| {
                g.sha.is_some()
                    && (g.subject.to_ascii_lowercase().contains(&q)
                        || g.decorations.to_ascii_lowercase().contains(&q)
                        || g.author.to_ascii_lowercase().contains(&q)
                        || g.sha
                            .as_deref()
                            .is_some_and(|s| s.to_ascii_lowercase().contains(&q))
                        || g.worktree_hint
                            .as_deref()
                            .is_some_and(|w| w.to_ascii_lowercase().contains(&q)))
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub fn visible_branch_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..self.bundle.branches.len()).collect();
        }
        self.bundle
            .branches
            .iter()
            .enumerate()
            .filter(|(_, b)| {
                b.name.to_ascii_lowercase().contains(&q)
                    || b.subject.to_ascii_lowercase().contains(&q)
                    || b.sha.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub fn visible_worktree_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..self.bundle.worktrees.len()).collect();
        }
        self.bundle
            .worktrees
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                w.branch.to_ascii_lowercase().contains(&q)
                    || w.path.to_ascii_lowercase().contains(&q)
                    || w.head_short.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub fn visible_tag_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..self.bundle.tags.len()).collect();
        }
        self.bundle
            .tags
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                t.name.to_ascii_lowercase().contains(&q)
                    || t.subject.to_ascii_lowercase().contains(&q)
                    || t.sha.to_ascii_lowercase().contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub fn visible_dirty_indices(&self) -> Vec<usize> {
        let q = self.filter.trim().to_ascii_lowercase();
        if q.is_empty() {
            return (0..self.radar.dirty_files.len()).collect();
        }
        self.radar
            .dirty_files
            .iter()
            .enumerate()
            .filter(|(_, f)| f.rel_path.to_ascii_lowercase().contains(&q))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn selected_branch(&self) -> Option<&GitBranchInfo> {
        let vis = self.visible_branch_indices();
        let idx = *vis.get(self.selected)?;
        self.bundle.branches.get(idx)
    }

    pub fn selected_worktree(&self) -> Option<&GitWorktreeInfo> {
        let vis = self.visible_worktree_indices();
        let idx = *vis.get(self.selected)?;
        self.bundle.worktrees.get(idx)
    }

    pub fn selected_tag(&self) -> Option<&GitTagInfo> {
        let vis = self.visible_tag_indices();
        let idx = *vis.get(self.selected)?;
        self.bundle.tags.get(idx)
    }

    pub fn selected_dirty(&self) -> Option<&GitDirtyFile> {
        let vis = self.visible_dirty_indices();
        let idx = *vis.get(self.selected)?;
        self.radar.dirty_files.get(idx)
    }

    pub fn list_len(&self) -> usize {
        match self.tab {
            GitTowerTab::Graph => self.visible_graph_indices().len(),
            GitTowerTab::Branches => self.visible_branch_indices().len(),
            GitTowerTab::Worktrees => self.visible_worktree_indices().len(),
            GitTowerTab::Tags => self.visible_tag_indices().len(),
            GitTowerTab::Dirty => self.visible_dirty_indices().len(),
        }
    }

    pub fn clamp_selection(&mut self) {
        let len = self.list_len();
        if self.selected >= len {
            self.selected = len.saturating_sub(1);
        }
        if self.tab == GitTowerTab::Graph {
            let vis = self.visible_graph_indices();
            if !vis.is_empty()
                && vis
                    .get(self.selected)
                    .and_then(|&i| self.bundle.graph.get(i))
                    .is_some_and(|e| e.sha.is_none())
                && let Some(pos) = vis
                    .iter()
                    .position(|&i| self.bundle.graph.get(i).is_some_and(|e| e.sha.is_some()))
            {
                self.selected = pos;
            }
        }
        let flen = self.ref_diff.files.len();
        if self.file_selected >= flen {
            self.file_selected = flen.saturating_sub(1);
        }
        if self.tab == GitTowerTab::Dirty {
            self.focus = GitTowerFocus::Left;
        }
    }

    pub fn move_selection(&mut self, forward: bool) {
        let len = self.list_len();
        if len == 0 {
            return;
        }
        if self.tab == GitTowerTab::Graph {
            let vis = self.visible_graph_indices();
            for step in 1..=len {
                let candidate = if forward {
                    (self.selected + step) % len
                } else {
                    (self.selected + len - step) % len
                };
                if vis
                    .get(candidate)
                    .and_then(|&i| self.bundle.graph.get(i))
                    .is_some_and(|e| e.sha.is_some())
                {
                    self.selected = candidate;
                    return;
                }
            }
        } else if forward {
            self.selected = (self.selected + 1) % len;
        } else {
            self.selected = (self.selected + len - 1) % len;
        }
    }

    /// Reference name (SHA, branch, worktree ref, tag, or checkpoint ref) currently selected.
    pub fn selected_ref_name(&self) -> Option<String> {
        match self.tab {
            GitTowerTab::Graph => {
                let vis = self.visible_graph_indices();
                let idx = *vis.get(self.selected)?;
                self.bundle.graph.get(idx).and_then(|e| e.sha.clone())
            }
            GitTowerTab::Branches => self.selected_branch().map(|b| b.name.clone()),
            GitTowerTab::Worktrees => self.selected_worktree().map(|w| {
                if w.is_detached || w.is_bare || w.branch.starts_with('@') {
                    w.head_short.clone()
                } else {
                    w.branch.clone()
                }
            }),
            GitTowerTab::Tags => self.selected_tag().map(|t| {
                if t.is_checkpoint {
                    t.full_ref.clone()
                } else {
                    t.name.clone()
                }
            }),
            GitTowerTab::Dirty => None,
        }
    }

    /// Compute `(left_ref, right_ref, display_label, is_single_commit)` for the bottom inspector.
    pub fn comparison_spec(&self) -> Option<(String, String, String, bool)> {
        if let Some(base) = &self.base_ref {
            let target = self.selected_ref_name()?;
            return Some((
                base.clone(),
                target.clone(),
                format!("{base}..{target}"),
                false,
            ));
        }
        match self.tab {
            GitTowerTab::Graph => {
                let sha = self.selected_ref_name()?;
                Some((
                    format!("{sha}^"),
                    sha.clone(),
                    format!("commit {sha}"),
                    true,
                ))
            }
            GitTowerTab::Branches => {
                let br = self.selected_branch()?;
                if br.is_current {
                    Some((
                        "HEAD^".to_string(),
                        "HEAD".to_string(),
                        format!("{} (HEAD^..HEAD)", br.name),
                        true,
                    ))
                } else {
                    Some((
                        "HEAD".to_string(),
                        br.name.clone(),
                        format!("HEAD..{}", br.name),
                        false,
                    ))
                }
            }
            GitTowerTab::Worktrees => {
                let wt = self.selected_worktree()?;
                let wt_ref = if wt.is_detached || wt.is_bare || wt.branch.starts_with('@') {
                    wt.head_short.clone()
                } else {
                    wt.branch.clone()
                };
                if wt.is_current {
                    Some((
                        "HEAD^".to_string(),
                        "HEAD".to_string(),
                        format!("wt:{} (HEAD^..HEAD)", wt.branch),
                        true,
                    ))
                } else {
                    Some((
                        "HEAD".to_string(),
                        wt_ref,
                        format!("HEAD..wt:{}", wt.branch),
                        false,
                    ))
                }
            }
            GitTowerTab::Tags => {
                let tag = self.selected_tag()?;
                let left = if tag.is_checkpoint {
                    tag.full_ref.clone()
                } else {
                    tag.name.clone()
                };
                Some((
                    left,
                    "HEAD".to_string(),
                    format!("{}..HEAD", tag.name),
                    false,
                ))
            }
            GitTowerTab::Dirty => None,
        }
    }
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
    FileDiff(FileDiffState),
    Find(FindModalState),
    Staging(StagingModalState),
    GitTower(Box<GitTowerState>),
    FileActionPicker(FileActionPickerState),
    ActionOutput(ActionOutputState),
    SnippetForm(SnippetFormState),
    SyncConfirm(RsyncJob),
    /// Shows `App::sync`.
    SyncRun,
    CopyOptions(CopyOptionsState),
    OverwriteGuard(OverwriteGuardState),
    MiniEditor(Box<MiniEditor>),
    RemoteTmux(RemoteTmuxModalState),
    Confirm {
        title: String,
        message: String,
        guard: ConfirmGuard,
        action: DeleteAction,
    },
    Input(InputModalState),
}

impl Modal {
    pub fn input(
        title: impl Into<String>,
        prompt: impl Into<String>,
        value: impl Into<String>,
        action: InputAction,
    ) -> Self {
        Self::Input(InputModalState::new(
            title.into(),
            prompt.into(),
            value.into(),
            action,
        ))
    }

    pub fn input_selected(
        title: impl Into<String>,
        prompt: impl Into<String>,
        value: impl Into<String>,
        action: InputAction,
    ) -> Self {
        Self::Input(InputModalState::preselected(
            title.into(),
            prompt.into(),
            value.into(),
            action,
        ))
    }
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
    pub remote_git_dir: Option<String>,
    pub local_dir: PathBuf,
    pub right_local_dir: PathBuf,
    pub local_entries: Vec<FileEntry>,
    pub local_selected: usize,
    pub remote_alias: Option<String>,
    pub remote_target: Option<String>,
    pub remote_client: Option<RemoteSftpClient>,
    pub remote_dir: String,
    pub remote_entries: Vec<FileEntry>,
    pub remote_selected: usize,
    pub connecting: bool,
    /// The user acted in the Files tab since the connection started: leave the focus alone.
    pub used_while_connecting: bool,
    pub busy_label: Option<String>,
    pub transfer: Option<TransferProgress>,
    pub transfer_op: TransferOp,
    pub transfer_cancel: Option<Arc<AtomicBool>>,
    /// Where the running transfer writes, which may no longer be a directory on screen.
    pub transfer_destination: String,
}

fn position_of(path: Option<String>, entries: &[&FileEntry]) -> Option<usize> {
    let path = path?;
    entries.iter().position(|e| e.path == path)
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
            remote_git_dir: None,
            right_local_dir: local_dir.clone(),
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
            used_while_connecting: false,
            busy_label: None,
            transfer: None,
            transfer_op: TransferOp::Copy,
            transfer_cancel: None,
            transfer_destination: String::new(),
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

    pub fn has_remote(&self) -> bool {
        self.remote_client.is_some() || self.connecting
    }

    pub fn is_local_dual_pane(&self) -> bool {
        !self.has_remote() && self.local_dual_pane
    }

    pub fn is_dual_pane(&self) -> bool {
        self.has_remote() || self.local_dual_pane
    }

    pub fn refresh_local(&mut self) -> anyhow::Result<()> {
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
    fn update_remote_entries(&mut self, entries: Vec<FileEntry>) {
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

fn filter_entries<'a>(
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

#[derive(Debug, Default, Clone)]
pub struct UiRects {
    /// Text line of the tab bar.
    pub header: Rect,
    pub help_max_scroll: usize,
    pub sync_max_scroll: usize,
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
    pub snippets_scope_bar: Rect,
    pub snippets_list: Rect,
    pub snippets_list_offset: usize,
    pub snippets_output: Rect,
    pub editor: EditorLayoutRect,
    pub git_tower: GitTowerLayoutRect,
    /// Parts of the open dialog that do the same as a key when clicked.
    pub buttons: Vec<Button>,
}

pub type Button = (Rect, KeyEvent);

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

    /// Convert a click inside a bordered list without a header row (1 top border) to a visible row index.
    pub fn bordered_list_row(rect: Rect, col: u16, row: u16) -> Option<usize> {
        if !Self::contains(rect, col, row) {
            return None;
        }
        let body_start = rect.y.saturating_add(1); // top border only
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
    pub snippet_kind_filter: SnippetKindFilter,
    pub snippet_scope: SnippetScope,
    pub snippet_focus: SnippetFocus,
    pub snippet_run_id: u64,
    pub snippet_last_command: Option<String>,
    pub snippet_results: Vec<SnippetHostResult>,
    pub snippet_output_scroll: usize,

    // Overlays & status
    pub modal: Modal,
    pub git_tower_return: Option<Box<GitTowerState>>,
    pub status: StatusMessage,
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
            group_by_host: true,
            show_inspector: true,
            host_selected: 0,
            sftp: SftpState::new(),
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
            git_tower_return: None,
            status: StatusMessage {
                level: StatusLevel::Info,
                text: status_text,
            },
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
        if eff.sftp_local_dual_pane.value {
            if !self.sftp.local_dual_pane {
                let _ = self.sftp.enable_local_dual_pane();
            }
        } else if self.sftp.local_dual_pane {
            self.sftp.disable_local_dual_pane();
        }
        let _ = self.sftp.refresh_all_local();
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
        self.poll_preview_follow();
        if self.active_tab == ActiveTab::Sftp {
            self.ensure_git_radar_current();
        }
    }

    fn poll_preview_follow(&mut self) {
        let (is_remote, path, offset) = match &mut self.modal {
            Modal::FilePreview(p) if p.follow && !p.poll_in_flight => {
                let interval = if p.is_remote {
                    Duration::from_millis(1000)
                } else {
                    Duration::from_millis(400)
                };
                if p.last_poll.elapsed() < interval {
                    return;
                }
                p.last_poll = Instant::now();
                if !p.is_remote {
                    match local::read_follow_delta(
                        &PathBuf::from(&p.path),
                        p.offset,
                        PREVIEW_MAX_BYTES,
                    ) {
                        Ok(delta) => p.apply_follow_delta(delta),
                        Err(_) => {
                            p.follow = false;
                            p.follow_paused = false;
                        }
                    }
                    return;
                }
                p.poll_in_flight = true;
                (true, p.path.clone(), p.offset)
            }
            _ => return,
        };
        if !is_remote {
            return;
        }
        let Some(client) = self.sftp.remote_client.clone() else {
            if let Modal::FilePreview(p) = &mut self.modal {
                p.poll_in_flight = false;
                p.follow = false;
            }
            return;
        };
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let result = client
                .read_follow_delta(&path, offset, PREVIEW_MAX_BYTES)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(client.tag(AppEvent::PreviewFollowUpdate { path, result }));
        });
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
            AppEvent::FileActionFinished {
                run_id,
                is_remote,
                status,
            } => {
                if let Modal::ActionOutput(ref mut out) = self.modal
                    && out.run_id == run_id
                {
                    out.status = status.clone();
                }
                match &status {
                    SnippetExecStatus::Done {
                        exit_code: 0,
                        duration_ms,
                        ..
                    } => {
                        self.set_success(format!("Action finished (exit 0, {duration_ms}ms)"));
                    }
                    SnippetExecStatus::Done {
                        exit_code,
                        duration_ms,
                        ..
                    } => {
                        self.set_error(format!(
                            "Action failed (exit {exit_code}, {duration_ms}ms)"
                        ));
                    }
                    SnippetExecStatus::Error { message, .. } => {
                        self.set_error(format!("Action error: {message}"));
                    }
                    SnippetExecStatus::Running => {}
                }
                if is_remote {
                    self.trigger_remote_refresh();
                } else {
                    let _ = self.sftp.refresh_all_local();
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
                    if matches!(self.modal, Modal::None) {
                        self.open_remote_tmux_modal_raw(alias, target);
                    }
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
                        let link = client.link();
                        let (connection, lost_tx) = (client.id, self.event_tx.clone());
                        let lost_alias = alias.clone();
                        tokio::spawn(async move {
                            let reason = link.lost().await;
                            let _ = lost_tx.send(AppEvent::FromHost {
                                connection,
                                alias: lost_alias,
                                event: Box::new(AppEvent::SftpLost { reason }),
                            });
                        });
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
                        let focus_note = if self.sftp.active_pane == SftpPane::Remote {
                            ""
                        } else if self.sftp.used_while_connecting {
                            " — Tab: remote pane"
                        } else {
                            self.sftp.active_pane = SftpPane::Remote;
                            ""
                        };
                        self.local_state.record_connection(&alias);
                        self.record_history(&alias, user.as_deref(), ConnectionKind::Sftp, None);
                        if let Some(warn) = warning {
                            self.set_info(format!(
                                "SFTP connected to {alias} ({start_dir}) — ⚠ {warn}"
                            ));
                        } else {
                            self.set_success(format!(
                                "SFTP connected to {alias} ({start_dir}){focus_note}"
                            ));
                        }
                    }
                    Err(err) => {
                        if let Some(diag) =
                            known_hosts::parse_changed_host_key(&err, &alias, &target, port)
                        {
                            self.open_from_background(Modal::HostKeyDiag(HostKeyDiagModalState {
                                diagnostic: diag,
                                verified_out_of_band: false,
                            }));
                            self.set_error(format!(
                                "Host key changed for '{alias}' — connection aborted"
                            ));
                        } else if allow_interactive_retry
                            && self.settings.sftp_interactive_auth.value
                            && std::io::stdin().is_terminal()
                            && control_master::is_interactive_auth_error(&err)
                        {
                            let summary = err.lines().next().unwrap_or(&err).trim().to_string();
                            let opened = self.open_from_background(Modal::InteractiveAuthRetry(
                                InteractiveAuthModalState {
                                    alias: alias.clone(),
                                    target,
                                    initial_path,
                                    error_summary: summary,
                                },
                            ));
                            self.set_info(if opened {
                                format!(
                                    "SFTP auth refused for '{alias}' — interactive OpenSSH retry available"
                                )
                            } else {
                                format!(
                                    "SFTP auth refused for '{alias}' — connect again to authenticate interactively"
                                )
                            });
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
                    self.open_from_background(Modal::BookmarkForm(BookmarkFormState {
                        edit_index: Some(bookmark_index),
                        name: bm.name,
                        path: bm.path,
                        scope: bm.scope,
                        remote_alias: self.sftp.remote_alias.clone(),
                        field_idx: 1,
                        error: Some(error),
                    }));
                }
            }
            AppEvent::RemoteDirLoaded { path, result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(entries) => {
                        if self.sftp.remote_dir == path {
                            self.sftp.update_remote_entries(entries);
                        } else {
                            self.sftp.remote_dir = path;
                            self.sftp.remote_entries = entries;
                            self.sftp.remote_filter.clear();
                            self.sftp.remote_marked.clear();
                            self.sftp.remote_selected = 0;
                        }
                    }
                    Err(err) => self.set_error(err),
                }
            }
            // The user may have gone elsewhere meanwhile.
            AppEvent::RemoteDirRefreshed { path, entries } => {
                if self.sftp.remote_dir == path {
                    self.sftp.update_remote_entries(entries);
                }
            }
            AppEvent::TransferProgress(progress) => {
                self.sftp.transfer = Some(progress);
            }
            AppEvent::Sync { id, event } => self.on_sync_event(id, event),
            AppEvent::FromHost {
                connection,
                alias,
                event,
            } => {
                if self.is_current_connection(connection) {
                    self.handle_async_event(*event);
                } else if let AppEvent::RemoteOpFinished { result } = *event {
                    // Already done on that host: say it, but leave the panes alone.
                    match result {
                        Ok(msg) => self.set_success(format!("{alias}: {msg}")),
                        Err(err) => self.set_error(format!("{alias}: {err}")),
                    }
                }
            }
            AppEvent::SftpLost { reason } => {
                self.sftp.busy_label = None;
                self.set_error(reason);
            }
            AppEvent::TransferFinished {
                connection,
                alias,
                direction,
                result,
            } => {
                self.sftp.transfer = None;
                let was_move = self.sftp.transfer_op == TransferOp::Move;
                self.sftp.transfer_op = TransferOp::Copy;
                self.sftp.transfer_cancel = None;
                self.sftp.busy_label = None;
                if direction.is_local() {
                    match result {
                        Ok(msg) => {
                            self.set_success(msg);
                            match direction {
                                TransferDirection::LocalLeftToRight => {
                                    self.sftp.local_marked.clear();
                                }
                                TransferDirection::LocalRightToLeft => {
                                    self.sftp.remote_marked.clear();
                                }
                                _ => {}
                            }
                        }
                        Err(err) => self.set_error(err),
                    }
                    let _ = self.sftp.refresh_all_local();
                    return;
                }
                if !self.is_current_connection(connection) {
                    if direction == TransferDirection::Download || was_move {
                        let _ = self.sftp.refresh_all_local();
                    }
                    match result {
                        Ok(msg) => self.set_success(format!("{alias}: {msg}")),
                        Err(err) => self.set_error(format!("{alias}: {err}")),
                    }
                    return;
                }
                match result {
                    Ok(msg) => {
                        self.set_success(msg);
                        match direction {
                            TransferDirection::Upload => {
                                self.sftp.local_marked.clear();
                                if was_move {
                                    let _ = self.sftp.refresh_all_local();
                                }
                                self.trigger_remote_refresh();
                            }
                            TransferDirection::Download => {
                                self.sftp.remote_marked.clear();
                                let _ = self.sftp.refresh_all_local();
                                if was_move {
                                    self.trigger_remote_refresh();
                                }
                            }
                            _ => {}
                        }
                    }
                    Err(err) => {
                        self.set_error(err);
                        match direction {
                            TransferDirection::Upload => self.trigger_remote_refresh(),
                            TransferDirection::Download => {
                                let _ = self.sftp.refresh_all_local();
                            }
                            _ => {}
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
                self.finish_remote_write();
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
                        let title = ed.title.clone();
                        if !self.open_from_background(Modal::MiniEditor(ed)) {
                            self.set_info(format!(
                                "'{title}' was loaded but not opened over this dialog"
                            ));
                        }
                    }
                    Err(err) => self.set_error(err),
                }
            }
            AppEvent::RemoteMiniEditorSaved {
                target,
                data,
                result,
            } => {
                self.finish_remote_write();
                // The editor may have been closed, or show another file by now.
                let editor = match &mut self.modal {
                    Modal::MiniEditor(ed) if ed.target == target => Some(ed),
                    _ => None,
                };
                let label = target.location_label();
                match result {
                    Ok(EditSave::Saved) => {
                        if let Some(ed) = editor {
                            ed.mark_saved(data);
                            ed.status_hint = Some("Saved ✓".to_string());
                        }
                        self.set_success(format!("Saved {label}"));
                        self.trigger_remote_refresh();
                    }
                    Ok(EditSave::Conflict(found)) => {
                        if let Some(ed) = editor {
                            ed.enter_conflict(found);
                        }
                        self.set_error(format!("Not saved: {label} was changed meanwhile"));
                    }
                    Err(err) => {
                        if let Some(ed) = editor {
                            ed.saving = false;
                            ed.status_hint = Some(format!("Save failed: {err}"));
                        }
                        self.set_error(format!("Failed to save {label}: {err}"));
                    }
                }
            }
            AppEvent::PreviewLoaded { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(preview) => {
                        self.open_from_background(Modal::FilePreview(preview));
                    }
                    Err(err) => self.set_error(err),
                }
            }
            AppEvent::PreviewFollowInit { path, result } => {
                if let Modal::FilePreview(p) = &mut self.modal
                    && p.path == path
                {
                    p.poll_in_flight = false;
                    match result {
                        Ok((bytes, new_offset, from_tail)) => {
                            p.apply_tail_snapshot(bytes, new_offset, from_tail);
                            p.follow = true;
                            p.follow_paused = false;
                            p.last_poll = Instant::now();
                        }
                        Err(err) => {
                            p.follow = false;
                            self.set_error(err);
                        }
                    }
                }
            }
            AppEvent::PreviewFollowUpdate { path, result } => {
                if let Modal::FilePreview(p) = &mut self.modal
                    && p.path == path
                {
                    p.poll_in_flight = false;
                    match result {
                        Ok(delta) => p.apply_follow_delta(delta),
                        Err(err) => {
                            p.follow = false;
                            p.follow_paused = false;
                            self.set_error(format!("Follow stopped: {err}"));
                        }
                    }
                }
            }
            AppEvent::DirSizeComputed { pane, path, size } => {
                self.sftp.dir_size_pending.remove(&path);
                if let Some(sz) = size {
                    match pane {
                        SftpPane::Local => {
                            self.sftp.local_dir_sizes.insert(path, sz);
                        }
                        SftpPane::Remote => {
                            self.sftp.remote_dir_sizes.insert(path, sz);
                        }
                    }
                    if self.sftp.whale_mode || self.sftp.sort == SftpSort::SizeDesc {
                        self.sftp.apply_sort();
                    }
                }
                if self.sftp.dir_size_pending.is_empty() {
                    self.sftp.dir_size_cancel = None;
                }
            }
            AppEvent::DirSizeBatchFinished {
                pane,
                paths,
                result,
            } => {
                for p in &paths {
                    self.sftp.dir_size_pending.remove(p);
                }
                if self.sftp.dir_size_pending.is_empty() {
                    self.sftp.dir_size_cancel = None;
                }
                match result {
                    Ok(entries) => {
                        let map = match pane {
                            SftpPane::Local => &mut self.sftp.local_dir_sizes,
                            SftpPane::Remote => &mut self.sftp.remote_dir_sizes,
                        };
                        let count = entries.len();
                        for (path, sz) in entries {
                            map.insert(path, sz);
                        }
                        if count > 0 {
                            if self.sftp.whale_mode || self.sftp.sort == SftpSort::SizeDesc {
                                self.sftp.apply_sort();
                            }
                            self.set_success(format!("Computed size for {count} directory(ies)"));
                        }
                    }
                    Err(err) => self.set_error(format!("Dir size failed: {err}")),
                }
            }
            AppEvent::FileDiffLoaded { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(diff) => {
                        self.open_from_background(Modal::FileDiff(diff));
                    }
                    Err(err) => self.set_error(err),
                }
            }
            AppEvent::GitRadarLoaded { pane, dir, radar } => {
                let current_dir = match pane {
                    SftpPane::Local => self.sftp.local_dir.to_string_lossy().into_owned(),
                    SftpPane::Remote if self.sftp.is_local_dual_pane() => {
                        self.sftp.right_local_dir.to_string_lossy().into_owned()
                    }
                    SftpPane::Remote => self.sftp.remote_dir.clone(),
                };
                if current_dir != dir {
                    return;
                }
                match pane {
                    SftpPane::Local => self.sftp.local_git = radar.clone(),
                    SftpPane::Remote => self.sftp.remote_git = radar.clone(),
                }
                if let Modal::GitTower(ref mut tower) = self.modal
                    && tower.pane == pane
                {
                    tower.loading = false;
                    if let Some(r) = radar {
                        tower.radar = r;
                        tower.clamp_selection();
                    }
                }
            }
            AppEvent::GitTowerBundleLoaded { pane, result } => {
                let mut should_load_diff = false;
                if let Modal::GitTower(ref mut tower) = self.modal
                    && tower.pane == pane
                {
                    tower.loading = false;
                    match result {
                        Ok(bundle) => {
                            tower.bundle = bundle;
                            tower.clamp_selection();
                            should_load_diff = tower.tab != GitTowerTab::Dirty;
                        }
                        Err(err) => {
                            self.set_error(format!("Git Tower load failed: {err}"));
                        }
                    }
                }
                if should_load_diff {
                    self.trigger_git_tower_ref_diff();
                }
            }
            AppEvent::GitRefChangesLoaded {
                request_id,
                label,
                right_ref,
                result,
            } => {
                if let Modal::GitTower(ref mut tower) = self.modal
                    && tower.diff_request_id == request_id
                {
                    match result {
                        Ok(payload) => {
                            tower.ref_diff = GitRefDiffSummary {
                                label,
                                left_ref: payload.resolved_left,
                                right_ref,
                                files: payload.files,
                                commit_meta: payload.commit_meta,
                                mini_graph: payload.mini_graph,
                                loading: false,
                                error: None,
                            };
                            tower.file_selected = 0;
                        }
                        Err(err) => {
                            tower.ref_diff = GitRefDiffSummary {
                                label,
                                left_ref: String::new(),
                                right_ref,
                                files: Vec::new(),
                                commit_meta: None,
                                mini_graph: Vec::new(),
                                loading: false,
                                error: Some(err),
                            };
                        }
                    }
                }
            }
            AppEvent::GitDiffLoaded { result } => {
                self.sftp.busy_label = None;
                match result {
                    Ok(diff) => {
                        self.modal = Modal::FileDiff(diff);
                    }
                    Err(err) => {
                        if let Some(tower) = self.git_tower_return.take() {
                            self.modal = Modal::GitTower(tower);
                        }
                        self.set_error(err);
                    }
                }
            }
            AppEvent::GitActionFinished {
                pane,
                message,
                result,
            } => {
                match result {
                    Ok(()) => self.set_success(message),
                    Err(err) => self.set_error(format!("Git action failed: {err}")),
                }
                match pane {
                    SftpPane::Local => {
                        let _ = self.sftp.refresh_all_local();
                    }
                    SftpPane::Remote if self.sftp.is_local_dual_pane() => {
                        let _ = self.sftp.refresh_all_local();
                    }
                    SftpPane::Remote => self.trigger_remote_refresh(),
                }
                self.refresh_git_radar(pane);
                if matches!(self.modal, Modal::GitTower(_)) {
                    self.refresh_git_tower_bundle();
                }
            }
            AppEvent::FindFinished {
                pane,
                label,
                result,
            } => {
                self.sftp.busy_label = None;
                self.sftp.find_cancel = None;
                match result {
                    Ok((entries, truncated)) => {
                        if entries.is_empty() {
                            self.set_info(format!("No files matched '{label}'"));
                            return;
                        }
                        let count = entries.len();
                        let view = PanelizedView {
                            label: label.clone(),
                            entries,
                            truncated,
                        };
                        match pane {
                            SftpPane::Local => {
                                self.sftp.local_panelized = Some(view);
                                self.sftp.local_filter.clear();
                                self.sftp.local_marked.clear();
                                self.sftp.local_selected = 0;
                            }
                            SftpPane::Remote => {
                                self.sftp.remote_panelized = Some(view);
                                self.sftp.remote_filter.clear();
                                self.sftp.remote_marked.clear();
                                self.sftp.remote_selected = 0;
                            }
                        }
                        let trunc_note = if truncated { " (limit reached)" } else { "" };
                        self.set_success(format!(
                            "Found {count} match(es) for '{label}'{trunc_note} — Esc exits Find view"
                        ));
                    }
                    Err(err) => self.set_error(format!("Find failed: {err}")),
                }
            }
        }
    }

    pub fn finish_remote_edit(&mut self, mut temp: RemoteEditTemp) {
        match temp.read_if_modified() {
            Ok(Some(new_bytes)) => {
                // Only an upload known to have succeeded makes the local copy redundant.
                temp.keep_on_disk(true);
                let file_name = temp.file_name.clone();
                let local_copy = temp.local_path.display().to_string();
                let Some(client) = self.sftp.remote_client.clone() else {
                    self.set_error(format!(
                        "SFTP session closed: '{file_name}' was not uploaded, your version is in {local_copy}"
                    ));
                    return;
                };
                let tx = self.event_tx.clone();
                self.remote_writes += 1;
                self.sftp.busy_label = Some(format!("Uploading {file_name}..."));
                self.set_info(format!("Uploading changes to {file_name}..."));
                tokio::spawn(async move {
                    let saved = client
                        .save_edit(
                            &temp.remote_path,
                            &new_bytes,
                            Some(&temp.original_bytes),
                            usize::MAX,
                        )
                        .await;
                    let result = match saved {
                        Ok(EditSave::Saved) => {
                            temp.keep_on_disk(false);
                            Ok(format!("Saved & uploaded '{file_name}'"))
                        }
                        Ok(EditSave::Conflict(_)) => Err(format!(
                            "'{file_name}' was changed on the host meanwhile: not uploaded, your version is in {local_copy}"
                        )),
                        Err(err) => Err(format!(
                            "Upload of '{file_name}' failed ({err}): your version is in {local_copy}"
                        )),
                    };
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

    fn finish_remote_write(&mut self) {
        self.remote_writes = self.remote_writes.saturating_sub(1);
        self.sftp.busy_label = None;
    }

    /// Work that quitting now would cut short.
    pub fn interrupted_by_quitting(&self) -> Option<&'static str> {
        if self.sftp.transfer_cancel.is_some() {
            Some("A file transfer is still running: quitting cancels it.")
        } else if self.remote_writes > 0 {
            Some("An edited file is still being saved to the host.")
        } else if self.sync_is_active() {
            Some("A directory sync is still running: quitting stops it.")
        } else {
            None
        }
    }

    /// Whether an SSH or tmux session opened from the TUI comes back to it, rather than
    /// replacing ethyr: on request, or because tunnels, transfers and syncs live in this process.
    pub fn returns_after_ssh(&self) -> bool {
        self.settings.return_to_tui.value
            || self.tunnels.active_count() > 0
            || self.interrupted_by_quitting().is_some()
    }

    fn quit_unless_busy(&mut self) {
        let mut stops: Vec<String> = Vec::new();
        stops.extend(self.interrupted_by_quitting().map(String::from));
        let tunnels = self.tunnels.active_labels();
        if !tunnels.is_empty() {
            stops.push(format!(
                "Quitting stops {} active tunnel(s): {}",
                tunnels.len(),
                name_list(tunnels.iter().map(String::as_str), 4)
            ));
        }
        if stops.is_empty() {
            self.should_quit = true;
            return;
        }
        self.modal = Modal::Confirm {
            title: "Quit ethyr".to_string(),
            message: format!("{}\nQuit anyway?", stops.join("\n")),
            guard: ConfirmGuard::YOnly,
            action: DeleteAction::QuitApp,
        };
    }

    /// Before exiting: cancel the running transfer and let it remove its partial file, and let
    /// a remote save finish. Returns what the user must know once the TUI is gone.
    pub async fn finish_background_work(&mut self) -> Vec<String> {
        const TRANSFER_CLEANUP: Duration = Duration::from_secs(3);
        const REMOTE_SAVE: Duration = Duration::from_secs(10);

        let mut notes = Vec::new();
        let saving = self.remote_writes > 0;
        if let Some(cancel) = &self.sftp.transfer_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(sync) = &self.sync {
            sync.stop();
        }
        let deadline = tokio::time::Instant::now()
            + if saving {
                REMOTE_SAVE
            } else {
                TRANSFER_CLEANUP
            };
        while self.interrupted_by_quitting().is_some() {
            let Ok(Some(event)) = tokio::time::timeout_at(deadline, self.event_rx.recv()).await
            else {
                break;
            };
            let outcome = matches!(
                event,
                AppEvent::RemoteEditUploaded { .. }
                    | AppEvent::RemoteMiniEditorSaved { .. }
                    | AppEvent::TransferFinished { .. }
                    | AppEvent::Sync {
                        event: SyncEvent::Ended(_),
                        ..
                    }
            );
            self.handle_async_event(event);
            if outcome {
                notes.push(self.status.text.clone());
            }
        }

        if self.sftp.transfer_cancel.is_some() {
            notes.push(format!(
                "the transfer did not stop in time: a partial '.ethyr-*.tmp' file may remain in {}",
                self.sftp.transfer_destination
            ));
        }
        if self.remote_writes > 0 {
            notes.push("the host did not confirm the last save: check the file".to_string());
        }
        notes
    }

    fn is_current_connection(&self, connection: u64) -> bool {
        let current = self.sftp.remote_client.as_ref();
        current.is_some_and(|client| client.id == connection)
    }

    /// Show the outcome of a background task, unless the user has a dialog open: replacing it
    /// would lose what they are typing. Returns whether it is shown.
    fn open_from_background(&mut self, modal: Modal) -> bool {
        let free = matches!(self.modal, Modal::None);
        if free {
            self.modal = modal;
        }
        free
    }

    fn note_use_while_connecting(&mut self) {
        if self.active_tab == ActiveTab::Sftp && self.sftp.connecting {
            self.sftp.used_while_connecting = true;
        }
    }

    /// Handle a raw terminal key event, updating live Shift state on standalone modifier
    /// press/release events (Kitty keyboard protocol) and forwarding normal key presses/repeats.
    pub fn handle_key_event(&mut self, key: KeyEvent) {
        if let KeyCode::Modifier(modifier) = key.code {
            match modifier {
                ModifierKeyCode::LeftShift => {
                    self.left_shift_held = key.kind != KeyEventKind::Release;
                    self.shift_held = self.left_shift_held || self.right_shift_held;
                }
                ModifierKeyCode::RightShift => {
                    self.right_shift_held = key.kind != KeyEventKind::Release;
                    self.shift_held = self.left_shift_held || self.right_shift_held;
                }
                _ => {}
            }
            return;
        }
        if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            self.handle_key(key);
        }
    }

    /// Clear tracked modifier state (e.g. on focus loss or before/after suspending the TUI).
    pub fn clear_modifier_state(&mut self) {
        self.left_shift_held = false;
        self.right_shift_held = false;
        self.shift_held = false;
    }

    /// Whether an inline text input (host search or SFTP filter) is currently focused.
    pub fn is_inline_text_input(&self) -> bool {
        (self.active_tab == ActiveTab::Hosts && self.search_active)
            || (self.active_tab == ActiveTab::Sftp && self.sftp.filter_active)
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        self.note_use_while_connecting();
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && key.code == KeyCode::Char('c')
            && !matches!(self.modal, Modal::MiniEditor(_))
        {
            let already_asked = matches!(
                self.modal,
                Modal::Confirm {
                    action: DeleteAction::QuitApp,
                    ..
                }
            );
            if already_asked {
                self.should_quit = true;
            } else {
                self.quit_unless_busy();
            }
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

        if !matches!(self.modal, Modal::None) {
            if !self.click_button(mouse) {
                self.handle_modal_mouse(mouse);
            }
            return;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => self.handle_mouse_scroll(col, row, true),
            MouseEventKind::ScrollDown => self.handle_mouse_scroll(col, row, false),
            MouseEventKind::Down(MouseButton::Left) => {
                self.note_use_while_connecting();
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

    /// Returns whether `mouse` was a click on a button of the open dialog.
    fn click_button(&mut self, mouse: MouseEvent) -> bool {
        let (col, row) = (mouse.column, mouse.row);
        let hit = self
            .ui_rects
            .buttons
            .iter()
            .find(|(area, _)| UiRects::contains(*area, col, row));
        let (Some(&(_, key)), MouseEventKind::Down(MouseButton::Left)) = (hit, mouse.kind) else {
            return false;
        };
        let now = Instant::now();
        let again = self.last_button_click.is_some_and(|(t, c, r)| {
            (c, r) == (col, row) && now.duration_since(t) <= Duration::from_millis(400)
        });
        self.last_button_click = Some((now, col, row));
        // A double click must not also confirm the dialog that the first click has opened.
        if !(again && matches!(key.code, KeyCode::Enter | KeyCode::Char('y'))) {
            // They belong to the dialog as it was: the next frame says where they are now.
            self.ui_rects.buttons.clear();
            self.handle_key(key);
        }
        true
    }

    fn handle_modal_mouse(&mut self, mouse: MouseEvent) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            Modal::FilePreview(mut preview) => {
                let max_scroll = preview.lines.len().saturating_sub(1);
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        preview.scroll = preview.scroll.saturating_sub(3);
                        if preview.follow {
                            preview.follow_paused = true;
                        }
                    }
                    MouseEventKind::ScrollDown => {
                        preview.scroll = (preview.scroll + 3).min(max_scroll);
                        if preview.follow && preview.scroll >= max_scroll {
                            preview.follow_paused = false;
                        }
                    }
                    _ => {}
                }
                self.modal = Modal::FilePreview(preview);
            }
            Modal::FileDiff(mut diff) => {
                let max_scroll = diff.display_len().saturating_sub(1);
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        diff.scroll = diff.scroll.saturating_sub(3);
                    }
                    MouseEventKind::ScrollDown => {
                        diff.scroll = (diff.scroll + 3).min(max_scroll);
                    }
                    _ => {}
                }
                self.modal = Modal::FileDiff(diff);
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
                    MouseEventKind::ScrollDown => {
                        scroll = (scroll + 3).min(self.ui_rects.help_max_scroll);
                    }
                    _ => {}
                }
                self.modal = Modal::Help(scroll);
            }
            Modal::SyncRun => {
                let code = match mouse.kind {
                    MouseEventKind::ScrollUp => KeyCode::Up,
                    MouseEventKind::ScrollDown => KeyCode::Down,
                    _ => KeyCode::Null,
                };
                for _ in 0..3 {
                    self.handle_sync_run_key(KeyEvent::new(code, KeyModifiers::NONE));
                }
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
            Modal::ActionOutput(mut state) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => state.scroll = state.scroll.saturating_sub(3),
                    MouseEventKind::ScrollDown => state.scroll = state.scroll.saturating_add(3),
                    _ => {}
                }
                self.modal = Modal::ActionOutput(state);
            }
            Modal::GitTower(mut tower) => {
                let col = mouse.column;
                let row = mouse.row;
                let gt = self.ui_rects.git_tower.clone();
                let mut moved_ref = false;
                let mut activate_enter = false;

                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        if UiRects::contains(gt.files_table, col, row)
                            && tower.tab != GitTowerTab::Dirty
                        {
                            tower.focus = GitTowerFocus::Files;
                            if !tower.ref_diff.files.is_empty() {
                                tower.file_selected = tower.file_selected.saturating_sub(1);
                            }
                        } else {
                            tower.focus = GitTowerFocus::Left;
                            tower.move_selection(false);
                            moved_ref = tower.tab != GitTowerTab::Dirty;
                        }
                    }
                    MouseEventKind::ScrollDown => {
                        if UiRects::contains(gt.files_table, col, row)
                            && tower.tab != GitTowerTab::Dirty
                        {
                            tower.focus = GitTowerFocus::Files;
                            let flen = tower.ref_diff.files.len();
                            if flen > 0 {
                                tower.file_selected = (tower.file_selected + 1).min(flen - 1);
                            }
                        } else {
                            tower.focus = GitTowerFocus::Left;
                            tower.move_selection(true);
                            moved_ref = tower.tab != GitTowerTab::Dirty;
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        let now = Instant::now();
                        let is_double = self.last_click.is_some_and(|(t, c, r)| {
                            c == col
                                && r == row
                                && now.duration_since(t) <= Duration::from_millis(400)
                        });
                        self.last_click = if is_double {
                            None
                        } else {
                            Some((now, col, row))
                        };

                        if let Some(&(_, tab)) = gt
                            .tabs
                            .iter()
                            .find(|(rect, _)| UiRects::contains(*rect, col, row))
                        {
                            tower.filter_active = false;
                            if tower.tab != tab {
                                tower.tab = tab;
                                tower.focus = GitTowerFocus::Left;
                                tower.selected = 0;
                                tower.clamp_selection();
                                moved_ref = tower.tab != GitTowerTab::Dirty;
                            } else {
                                tower.focus = GitTowerFocus::Left;
                            }
                        } else if UiRects::contains(gt.filter_pill, col, row) {
                            if tower.filter_active {
                                tower.filter_active = false;
                            } else if !tower.filter.is_empty() {
                                tower.filter.clear();
                                tower.selected = 0;
                                tower.clamp_selection();
                                moved_ref = tower.tab != GitTowerTab::Dirty;
                            } else {
                                tower.filter_active = true;
                                tower.focus = GitTowerFocus::Left;
                            }
                        } else if UiRects::contains(gt.top_pane, col, row) {
                            tower.filter_active = false;
                            tower.focus = GitTowerFocus::Left;
                            let rel_row = if gt.top_has_header {
                                UiRects::table_body_row(gt.top_pane, col, row)
                            } else {
                                UiRects::bordered_list_row(gt.top_pane, col, row)
                            };
                            if let Some(rel_row) = rel_row {
                                let idx = gt.top_offset + rel_row;
                                let selectable = if tower.tab == GitTowerTab::Graph {
                                    tower
                                        .visible_graph_indices()
                                        .get(idx)
                                        .and_then(|&i| tower.bundle.graph.get(i))
                                        .is_some_and(|e| e.sha.is_some())
                                } else {
                                    idx < tower.list_len()
                                };
                                if selectable {
                                    let changed = tower.selected != idx;
                                    tower.selected = idx;
                                    tower.clamp_selection();
                                    moved_ref = changed && tower.tab != GitTowerTab::Dirty;
                                    if is_double {
                                        activate_enter = true;
                                    }
                                }
                            }
                        } else if UiRects::contains(gt.files_table, col, row)
                            && tower.tab != GitTowerTab::Dirty
                        {
                            tower.filter_active = false;
                            tower.focus = GitTowerFocus::Files;
                            if let Some(rel_row) =
                                UiRects::bordered_list_row(gt.files_table, col, row)
                            {
                                let idx = gt.files_offset + rel_row;
                                if idx < tower.ref_diff.files.len() {
                                    tower.file_selected = idx;
                                    if is_double {
                                        activate_enter = true;
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }

                self.modal = Modal::GitTower(tower);
                if moved_ref {
                    self.trigger_git_tower_ref_diff();
                }
                if activate_enter {
                    self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Modal::FileActionPicker(mut state) => {
                let len = self.filtered_file_actions(&state).len();
                if len > 0 {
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
                self.modal = Modal::FileActionPicker(state);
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
                    let len = self.visible_snippet_indices().len();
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

    /// Text of the tabs, which are three columns apart.
    pub fn tab_labels(&self) -> [String; 4] {
        let syncing = if self.sync_is_active() { "⟳ " } else { "" };
        let files = match &self.sftp.remote_alias {
            Some(alias) if self.sftp.remote_client.is_some() => {
                format!(" [2] Files ({alias}) {syncing}")
            }
            _ => format!(" [2] Files {syncing}"),
        };
        let tunnels = match self.tunnels.active_count() {
            0 => " [3] Tunnels ".to_string(),
            count => format!(" [3] Tunnels ({count} active) "),
        };
        [
            " [1] Hosts ".to_string(),
            files,
            tunnels,
            " [4] Snippets ".to_string(),
        ]
    }

    fn handle_mouse_left_click(&mut self, col: u16, row: u16, is_double: bool) {
        // 1. Header tab bar clicks (Ratatui `Tabs` adds 1-col padding on both sides + 1-col "│" divider)
        if UiRects::contains(self.ui_rects.header, col, row) {
            let rel_x = col.saturating_sub(self.ui_rects.header.x);
            let mut pos = 0u16;
            let [t0, t1, t2, t3] = self.tab_labels().map(|label| {
                let start = pos;
                let end = start + crate::ui::text::width(&label) as u16 + 2;
                pos = end + 1;
                (start, end)
            });

            if rel_x >= t0.0 && rel_x < t0.1 {
                self.active_tab = ActiveTab::Hosts;
                self.search_active = false;
            } else if rel_x >= t1.0 && rel_x < t1.1 {
                self.active_tab = ActiveTab::Sftp;
                self.search_active = false;
            } else if rel_x >= t2.0 && rel_x < t2.1 {
                self.active_tab = ActiveTab::Tunnels;
                self.search_active = false;
                self.clamp_selections();
            } else if rel_x >= t3.0 && rel_x < t3.1 {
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
                                if self.sftp.is_local_dual_pane() {
                                    self.sftp.right_local_dir = PathBuf::from(&entry.path);
                                    self.sftp.remote_filter.clear();
                                    self.sftp.remote_marked.clear();
                                    self.sftp.remote_selected = 0;
                                    if let Err(err) = self.sftp.refresh_right_local() {
                                        self.set_error(err.to_string());
                                    }
                                } else {
                                    self.load_remote_dir(entry.path);
                                }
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
                if UiRects::contains(self.ui_rects.snippets_scope_bar, col, row) {
                    self.snippet_scope = self.snippet_scope.next(!self.marked_hosts.is_empty());
                    self.set_info(format!("Target scope: {}", self.snippet_scope.label()));
                } else if UiRects::contains(self.ui_rects.snippets_list, col, row) {
                    self.snippet_focus = SnippetFocus::List;
                    if let Some(rel_row) =
                        UiRects::table_body_row(self.ui_rects.snippets_list, col, row)
                    {
                        let idx = self.ui_rects.snippets_list_offset + rel_row;
                        if idx < self.visible_snippet_indices().len() {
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
            KeyCode::Char('m') | KeyCode::Char(' ') => {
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
            KeyCode::Enter | KeyCode::Char('s') => {
                if let Some(host) = self.selected_host().cloned() {
                    self.launch_ssh_for_host(&host);
                }
            }
            KeyCode::Char('f') => {
                if let Some(host) = self.selected_host().cloned() {
                    self.connect_sftp(&host);
                }
            }
            KeyCode::Char('u') => {
                if let Some(host) = self.selected_host().cloned() {
                    let local_user = current_os_user().unwrap_or_else(|| "local".to_string());
                    let current_user = host.effective_user().unwrap_or("").to_string();
                    self.modal = Modal::input_selected(
                        format!("Session User Override — {}", host.alias),
                        format!(
                            "Username for this session (Ctrl+d: '{local_user}', Ctrl+u/empty: reset):"
                        ),
                        current_user,
                        InputAction::OverrideHostUser { alias: host.alias },
                    );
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
                            guard: ConfirmGuard::YOnly,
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
            KeyCode::Char('*') => {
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
        // Cancel active transfer / dir-size / find / sync with Ctrl+x
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('x') {
            if let Some(cancel) = &self.sftp.transfer_cancel {
                cancel.store(true, Ordering::Relaxed);
                self.set_info("Cancelling active transfer...");
            } else if let Some(cancel) = self.sftp.find_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
                self.sftp.busy_label = None;
                self.set_info("Cancelled recursive search");
            } else if let Some(cancel) = self.sftp.dir_size_cancel.take() {
                cancel.store(true, Ordering::Relaxed);
                self.sftp.dir_size_pending.clear();
                self.set_info("Cancelled directory size calculation");
            } else {
                self.stop_sync();
            }
            return;
        }
        // Swap left and right local panes with Ctrl+u (Commander convention)
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('u') {
            self.swap_local_panes();
            return;
        }
        // Open multi-directory Staging Area with Ctrl+t
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('t') {
            self.open_staging_modal();
            return;
        }
        // Quit & print active local directory for shell cd wrapper (Alt+Enter)
        if key.modifiers.contains(KeyModifiers::ALT) && key.code == KeyCode::Enter {
            self.trigger_quit_cd();
            return;
        }

        let dual_pane = self.sftp.is_dual_pane();
        let right_local = self.sftp.is_local_dual_pane();
        if !dual_pane {
            self.sftp.active_pane = SftpPane::Local;
        }

        match key.code {
            KeyCode::Char('p') => {
                if self.sftp.has_remote() {
                    self.set_error("Disconnect SFTP ('x') before toggling local dual-pane");
                } else if self.sftp.local_dual_pane {
                    self.sftp.disable_local_dual_pane();
                    self.set_info("Closed second local pane");
                } else {
                    match self.sftp.enable_local_dual_pane() {
                        Ok(()) => self.set_info("Opened local dual-pane (Tab/h/l to switch panes)"),
                        Err(err) => self.set_error(err.to_string()),
                    }
                }
            }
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
            KeyCode::Char('f') => {
                self.open_find_modal();
            }
            KeyCode::Char('!') | KeyCode::Char(':') => {
                self.open_file_action_picker_from_pane();
            }
            KeyCode::Char('G') => {
                self.open_git_tower();
            }
            KeyCode::Char('o') => {
                self.sftp.sort = self.sftp.sort.next();
                self.sftp.apply_sort();
                self.set_info(format!("Files sort: {}", self.sftp.sort.label()));
            }
            KeyCode::Char('D') => {
                if self.sftp.remote_client.is_none() && !right_local {
                    self.set_error("Connect SFTP or open local dual-pane ('p') to compare panes");
                } else {
                    self.sftp.diff_mode = !self.sftp.diff_mode;
                    self.set_info(if self.sftp.diff_mode {
                        "Diff mode ON (+ only here, ▲ newer, ▼ older, ≠ diff size)"
                    } else {
                        "Diff mode OFF"
                    });
                }
            }
            KeyCode::Char('F') => {
                self.trigger_file_diff();
            }
            KeyCode::Char('S') => {
                self.trigger_dir_size();
            }
            KeyCode::Char('w') => {
                self.toggle_whale_mode();
            }
            KeyCode::Char('t') => {
                self.toggle_stage_active();
            }
            KeyCode::Char('y') if self.sync.is_some() => self.modal = Modal::SyncRun,
            KeyCode::Char('y') if right_local => {
                let left = self.sftp.local_dir.clone();
                let right = self.sftp.right_local_dir.clone();
                if std::fs::canonicalize(&left).ok() == std::fs::canonicalize(&right).ok() {
                    self.set_error("Left and right panes point to the same directory");
                    return;
                }
                let direction = match self.sftp.active_pane {
                    SftpPane::Local => SyncDirection::LocalToRemote,
                    SftpPane::Remote => SyncDirection::RemoteToLocal,
                };
                let preserve = self.settings.default_preserve_attrs();
                self.modal = Modal::SyncConfirm(RsyncJob {
                    direction,
                    host_alias: "Local".to_string(),
                    ssh_target: String::new(),
                    local_dir: left.display().to_string(),
                    remote_dir: right.display().to_string(),
                    dry_run: false,
                    delete_extra: false,
                    keep_newer: true,
                    preserve_permissions: preserve.permissions,
                    preserve_timestamps: preserve.timestamps,
                    watch: false,
                });
            }
            KeyCode::Char('y') => {
                let Some(alias) = self.sftp.remote_alias.clone() else {
                    self.set_error(
                        "Connect SFTP or open local dual-pane ('p') before running rsync sync",
                    );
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
                let preserve = self.settings.default_preserve_attrs();
                self.modal = Modal::SyncConfirm(RsyncJob {
                    direction,
                    host_alias: alias,
                    ssh_target,
                    local_dir: self.sftp.local_dir.display().to_string(),
                    remote_dir: self.sftp.remote_dir.clone(),
                    dry_run: false,
                    delete_extra: false,
                    keep_newer: true,
                    preserve_permissions: preserve.permissions,
                    preserve_timestamps: preserve.timestamps,
                    watch: false,
                });
            }
            KeyCode::Char('g') => match self.sftp.active_pane {
                SftpPane::Local => {
                    self.modal = Modal::input_selected(
                        "Go to Local Directory",
                        "Path (supports ~ and relative paths):",
                        self.sftp.local_dir.display().to_string(),
                        InputAction::GoToLocalPath(SftpPane::Local),
                    );
                }
                SftpPane::Remote if right_local => {
                    self.modal = Modal::input_selected(
                        "Go to Local Directory (Right)",
                        "Path (supports ~ and relative paths):",
                        self.sftp.right_local_dir.display().to_string(),
                        InputAction::GoToLocalPath(SftpPane::Remote),
                    );
                }
                SftpPane::Remote => {
                    if self.sftp.remote_client.is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::input_selected(
                        "Go to Remote Directory",
                        "Remote path (supports ~ and relative paths):",
                        self.sftp.remote_dir.clone(),
                        InputAction::GoToRemotePath,
                    );
                }
            },
            KeyCode::Char('=') => {
                self.equalize_panes();
            }
            KeyCode::Char('Y') => {
                self.copy_selected_paths_to_clipboard();
            }
            KeyCode::Char('+') => {
                self.modal = Modal::input(
                    "Select by Pattern",
                    "Glob pattern (e.g. *.log, *.{yml,yaml}, test_*):",
                    "",
                    InputAction::SelectPattern,
                );
            }
            KeyCode::Char('-') => {
                self.modal = Modal::input(
                    "Unselect by Pattern",
                    "Glob pattern to unmark (e.g. *.tmp, *.bak):",
                    "",
                    InputAction::UnselectPattern,
                );
            }
            KeyCode::Char('*') => {
                self.invert_active_selection();
            }
            KeyCode::Char('m') => {
                self.trigger_move();
            }
            KeyCode::Char(' ') => match self.sftp.active_pane {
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
                    if let Some(entry) = self.sftp.selected_local().cloned() {
                        if entry.is_dir {
                            self.sftp.local_panelized = None;
                            self.sftp.local_dir = PathBuf::from(&entry.path);
                            self.sftp.local_filter.clear();
                            self.sftp.local_marked.clear();
                            self.sftp.local_selected = 0;
                            if let Err(err) = self.sftp.refresh_local() {
                                self.set_error(err.to_string());
                            }
                        } else if self.sftp.local_panelized.is_some() {
                            let target_path = PathBuf::from(&entry.path);
                            if let Some(parent) = target_path.parent() {
                                self.sftp.local_panelized = None;
                                self.sftp.local_dir = parent.to_path_buf();
                                self.sftp.local_filter.clear();
                                self.sftp.local_marked.clear();
                                if let Err(err) = self.sftp.refresh_local() {
                                    self.set_error(err.to_string());
                                } else if let Some(idx) = self
                                    .sftp
                                    .visible_local_entries()
                                    .iter()
                                    .position(|e| e.path == entry.path)
                                {
                                    self.sftp.local_selected = idx;
                                }
                                self.set_info(format!("Jumped to {}", parent.display()));
                            }
                        }
                    }
                }
                SftpPane::Remote if right_local => {
                    if let Some(entry) = self.sftp.selected_remote().cloned() {
                        if entry.is_dir {
                            self.sftp.remote_panelized = None;
                            self.sftp.right_local_dir = PathBuf::from(&entry.path);
                            self.sftp.remote_filter.clear();
                            self.sftp.remote_marked.clear();
                            self.sftp.remote_selected = 0;
                            if let Err(err) = self.sftp.refresh_right_local() {
                                self.set_error(err.to_string());
                            }
                        } else if self.sftp.remote_panelized.is_some() {
                            let target_path = PathBuf::from(&entry.path);
                            if let Some(parent) = target_path.parent() {
                                self.sftp.remote_panelized = None;
                                self.sftp.right_local_dir = parent.to_path_buf();
                                self.sftp.remote_filter.clear();
                                self.sftp.remote_marked.clear();
                                if let Err(err) = self.sftp.refresh_right_local() {
                                    self.set_error(err.to_string());
                                } else if let Some(idx) = self
                                    .sftp
                                    .visible_remote_entries()
                                    .iter()
                                    .position(|e| e.path == entry.path)
                                {
                                    self.sftp.remote_selected = idx;
                                }
                                self.set_info(format!("Jumped to {}", parent.display()));
                            }
                        }
                    }
                }
                SftpPane::Remote => {
                    if let Some(entry) = self.sftp.selected_remote().cloned() {
                        if entry.is_dir {
                            self.sftp.remote_panelized = None;
                            self.load_remote_dir(entry.path);
                        } else if self.sftp.remote_panelized.is_some() {
                            let parent = parent_remote_path(&entry.path);
                            self.sftp.remote_panelized = None;
                            self.load_remote_dir(parent.clone());
                            self.set_info(format!("Jumped to remote {parent}"));
                        }
                    }
                }
            },
            KeyCode::Backspace => match self.sftp.active_pane {
                SftpPane::Local => {
                    if self.sftp.local_panelized.take().is_some() {
                        self.sftp.local_selected = 0;
                        self.set_info("Exited Find view");
                    } else if let Some(parent) = self.sftp.local_dir.parent() {
                        self.sftp.local_dir = parent.to_path_buf();
                        self.sftp.local_filter.clear();
                        self.sftp.local_marked.clear();
                        self.sftp.local_selected = 0;
                        let _ = self.sftp.refresh_local();
                    }
                }
                SftpPane::Remote if right_local => {
                    if self.sftp.remote_panelized.take().is_some() {
                        self.sftp.remote_selected = 0;
                        self.set_info("Exited Find view");
                    } else if let Some(parent) = self.sftp.right_local_dir.parent() {
                        self.sftp.right_local_dir = parent.to_path_buf();
                        self.sftp.remote_filter.clear();
                        self.sftp.remote_marked.clear();
                        self.sftp.remote_selected = 0;
                        let _ = self.sftp.refresh_right_local();
                    }
                }
                SftpPane::Remote => {
                    if self.sftp.remote_panelized.take().is_some() {
                        self.sftp.remote_selected = 0;
                        self.set_info("Exited Find view");
                    } else if self.sftp.remote_client.is_some() && self.sftp.remote_dir != "/" {
                        let parent = parent_remote_path(&self.sftp.remote_dir);
                        self.load_remote_dir(parent);
                    }
                }
            },
            KeyCode::Char('u') | KeyCode::Char('c') => {
                self.trigger_transfer();
            }
            KeyCode::Char('C') => {
                self.trigger_transfer_with_options();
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
                        self.modal = Modal::input_selected(
                            format!("chmod (Local): {}", entry.name),
                            "Octal permissions (e.g. 0644, 0755):",
                            entry.octal_mode(),
                            InputAction::ChmodLocal {
                                path: PathBuf::from(entry.path),
                                name: entry.name,
                            },
                        );
                    }
                }
                SftpPane::Remote if right_local => {
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::input_selected(
                            format!("chmod (Local): {}", entry.name),
                            "Octal permissions (e.g. 0644, 0755):",
                            entry.octal_mode(),
                            InputAction::ChmodLocal {
                                path: PathBuf::from(entry.path),
                                name: entry.name,
                            },
                        );
                    }
                }
                SftpPane::Remote => {
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::input_selected(
                            format!("chmod (Remote): {}", entry.name),
                            "Octal permissions (e.g. 0644, 0755):",
                            entry.octal_mode(),
                            InputAction::ChmodRemote {
                                path: entry.path,
                                name: entry.name,
                            },
                        );
                    }
                }
            },
            KeyCode::Char('n') => match self.sftp.active_pane {
                SftpPane::Local => {
                    self.modal = Modal::input(
                        "New Local File",
                        "File name:",
                        "",
                        InputAction::NewFileLocal(SftpPane::Local),
                    );
                }
                SftpPane::Remote if right_local => {
                    self.modal = Modal::input(
                        "New Local File (Right)",
                        "File name:",
                        "",
                        InputAction::NewFileLocal(SftpPane::Remote),
                    );
                }
                SftpPane::Remote => {
                    if self.sftp.remote_client.is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::input(
                        "New Remote File",
                        "File name:",
                        "",
                        InputAction::NewFileRemote,
                    );
                }
            },
            KeyCode::Char('N') => match self.sftp.active_pane {
                SftpPane::Local => {
                    self.modal = Modal::input(
                        "New Local Directory",
                        "Directory name:",
                        "",
                        InputAction::MkdirLocal(SftpPane::Local),
                    );
                }
                SftpPane::Remote if right_local => {
                    self.modal = Modal::input(
                        "New Local Directory (Right)",
                        "Directory name:",
                        "",
                        InputAction::MkdirLocal(SftpPane::Remote),
                    );
                }
                SftpPane::Remote => {
                    if self.sftp.remote_client.is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::input(
                        "New Remote Directory",
                        "Directory name:",
                        "",
                        InputAction::MkdirRemote,
                    );
                }
            },
            KeyCode::Char('R') => match self.sftp.active_pane {
                SftpPane::Local => {
                    if let Some(entry) = self.sftp.selected_local().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::input_selected(
                            "Rename Local Entry",
                            "New name:",
                            entry.name,
                            InputAction::RenameLocal {
                                old_path: PathBuf::from(entry.path),
                            },
                        );
                    }
                }
                SftpPane::Remote if right_local => {
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::input_selected(
                            "Rename Local Entry",
                            "New name:",
                            entry.name,
                            InputAction::RenameLocal {
                                old_path: PathBuf::from(entry.path),
                            },
                        );
                    }
                }
                SftpPane::Remote => {
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && !entry.is_parent
                    {
                        self.modal = Modal::input_selected(
                            "Rename Remote Entry",
                            "New name:",
                            entry.name,
                            InputAction::RenameRemote {
                                old_path: entry.path,
                            },
                        );
                    }
                }
            },
            KeyCode::Char('d') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let targets = self.sftp.marked_or_selected_local();
                    if !targets.is_empty() {
                        self.modal = Modal::Confirm {
                            title: "Delete Local".to_string(),
                            message: deletion_question("local", &targets),
                            guard: ConfirmGuard::YOnly,
                            action: DeleteAction::LocalEntries {
                                entries: targets
                                    .into_iter()
                                    .map(|e| (PathBuf::from(e.path), e.name, e.is_dir))
                                    .collect(),
                            },
                        };
                    }
                }
                SftpPane::Remote if right_local => {
                    let targets = self.sftp.marked_or_selected_remote();
                    if !targets.is_empty() {
                        self.modal = Modal::Confirm {
                            title: "Delete Local".to_string(),
                            message: deletion_question("local", &targets),
                            guard: ConfirmGuard::YOnly,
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
                        let alias = self.sftp.remote_alias.clone().unwrap_or_default();
                        let question = deletion_question("remote", &targets);
                        let protected = self.is_protected_alias(&alias);
                        self.modal = Modal::Confirm {
                            title: if protected {
                                "⚠ Protected Host — Delete Remote".to_string()
                            } else {
                                "Delete Remote".to_string()
                            },
                            message: if protected {
                                format!("⚠ '{alias}' is a protected host.\n{question}")
                            } else {
                                question
                            },
                            guard: self.guard_for_host(&alias),
                            action: DeleteAction::RemoteEntries {
                                entries: targets.into_iter().map(|e| (e.path, e.name)).collect(),
                            },
                        };
                    }
                }
            },
            KeyCode::Char('.') => {
                self.sftp.show_hidden = !self.sftp.show_hidden;
                let _ = self.sftp.refresh_all_local();
                self.trigger_remote_refresh();
                self.set_info(if self.sftp.show_hidden {
                    "Showing hidden files"
                } else {
                    "Hiding dotfiles"
                });
            }
            KeyCode::Char('r') if self.sftp.connection_lost() => {
                let alias = self.sftp.remote_alias.clone().unwrap_or_default();
                let Some(host) = self.host_by_alias(&alias).cloned() else {
                    self.set_error(format!("Host '{alias}' is no longer in the inventory"));
                    return;
                };
                self.connect_sftp(&host);
                self.sftp.used_while_connecting = true;
            }
            KeyCode::Char('r') => {
                self.sftp.local_dir_sizes.clear();
                self.sftp.remote_dir_sizes.clear();
                self.sftp.local_panelized = None;
                self.sftp.remote_panelized = None;
                let _ = self.sftp.refresh_all_local();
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
                if self.sftp.remote_client.take().is_some() {
                    let alias = self.sftp.remote_alias.take().unwrap_or_default();
                    self.sftp.remote_target = None;
                    self.sftp.remote_entries.clear();
                    self.sftp.remote_marked.clear();
                    self.sftp.remote_staged.clear();
                    self.sftp.remote_filter.clear();
                    self.sftp.remote_panelized = None;
                    self.sftp.remote_dir_sizes.clear();
                    self.sftp.remote_dir.clear();
                    self.sftp.active_pane = SftpPane::Local;
                    if self.sftp.local_dual_pane {
                        if !self.sftp.right_local_dir.is_dir() {
                            self.sftp.right_local_dir = self.sftp.local_dir.clone();
                        }
                        let _ = self.sftp.refresh_right_local();
                    }
                    if self.sftp.transfer_cancel.is_some() {
                        self.set_info(format!(
                            "Left {alias} — its transfer goes on in the background (Ctrl+x cancels it)"
                        ));
                    } else {
                        self.sftp.busy_label = None;
                        self.set_info(format!("Disconnected SFTP session ({alias})"));
                    }
                }
            }
            KeyCode::Esc => {
                let active_panelized = match self.sftp.active_pane {
                    SftpPane::Local => self.sftp.local_panelized.is_some(),
                    SftpPane::Remote => self.sftp.remote_panelized.is_some(),
                };
                if !self.sftp.active_filter().is_empty() {
                    self.sftp.active_filter_mut().clear();
                    self.sftp.clamp_selections();
                    self.set_info("Cleared pane filter");
                } else if active_panelized {
                    match self.sftp.active_pane {
                        SftpPane::Local => {
                            self.sftp.local_panelized = None;
                            self.sftp.local_marked.clear();
                            self.sftp.local_selected = 0;
                        }
                        SftpPane::Remote => {
                            self.sftp.remote_panelized = None;
                            self.sftp.remote_marked.clear();
                            self.sftp.remote_selected = 0;
                        }
                    }
                    self.sftp.clamp_selections();
                    self.set_info("Exited Find view");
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
                        self.quit_unless_busy();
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
                        guard: ConfirmGuard::YOnly,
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
        let len = self.visible_snippet_indices().len();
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
            KeyCode::Char('f') => {
                self.snippet_kind_filter = self.snippet_kind_filter.next();
                self.snippet_selected = 0;
                self.clamp_selections();
                self.set_info(format!(
                    "Snippets filter: {}",
                    self.snippet_kind_filter.label()
                ));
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
            KeyCode::Enter => {
                self.trigger_run_snippet();
            }
            KeyCode::Char('a') => {
                let default_kind = match self.snippet_kind_filter {
                    SnippetKindFilter::File => SnippetKind::File,
                    _ => SnippetKind::Host,
                };
                self.modal = Modal::SnippetForm(SnippetFormState::new_with_kind(default_kind));
            }
            KeyCode::Char('e') => {
                if let Some(real_idx) = self.selected_snippet_index()
                    && let Some(snippet) = self.snippets.snippets.get(real_idx).cloned()
                {
                    self.modal =
                        Modal::SnippetForm(SnippetFormState::edit_snippet(real_idx, &snippet));
                }
            }
            KeyCode::Char('d') => {
                if let Some(real_idx) = self.selected_snippet_index()
                    && let Some(snippet) = self.snippets.snippets.get(real_idx).cloned()
                {
                    self.modal = Modal::Confirm {
                        title: "Delete Snippet".to_string(),
                        message: format!("Delete snippet '{}'?", snippet.name),
                        guard: ConfirmGuard::YOnly,
                        action: DeleteAction::Snippet {
                            index: real_idx,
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

    /// Files of the basket and the directory to name them from: the repository, or the pane without
    /// one. Both are as Git knows them, with symbolic links resolved.
    fn basket_paths(&self, is_remote: bool) -> (String, Vec<String>) {
        let (items, radar) = if is_remote {
            (&self.sftp.remote_staged, &self.sftp.remote_git)
        } else {
            (&self.sftp.local_staged, &self.sftp.local_git)
        };
        let Some(radar) = radar else {
            let base = if is_remote {
                self.sftp.remote_dir.clone()
            } else {
                self.sftp.local_dir.to_string_lossy().into_owned()
            };
            return (base, items.iter().map(|e| e.path.clone()).collect());
        };
        let real = |e: &FileEntry| {
            if is_remote {
                radar.real_path(&e.path)
            } else {
                radar.real_local_path(&e.path)
            }
        };
        (radar.repo_root.clone(), items.iter().map(real).collect())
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
            Modal::Help(scroll) => {
                let last = self.ui_rects.help_max_scroll;
                let scroll = match key.code {
                    KeyCode::Esc | KeyCode::Char('?') | KeyCode::Enter | KeyCode::Char('q') => {
                        return;
                    }
                    KeyCode::Down | KeyCode::Char('j') => scroll + 1,
                    KeyCode::Up | KeyCode::Char('k') => scroll.saturating_sub(1),
                    KeyCode::PageDown | KeyCode::Char(' ') => scroll + 15,
                    KeyCode::PageUp => scroll.saturating_sub(15),
                    KeyCode::Home | KeyCode::Char('g') => 0,
                    KeyCode::End | KeyCode::Char('G') => last,
                    _ => scroll,
                };
                self.modal = Modal::Help(scroll.min(last));
            }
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
            Modal::CopyOptions(mut state) => match key.code {
                KeyCode::Esc => {
                    self.set_info("Transfer cancelled");
                }
                KeyCode::Char('p' | 'P') => {
                    state.preserve.permissions = !state.preserve.permissions;
                    self.modal = Modal::CopyOptions(state);
                }
                KeyCode::Char('t' | 'T') => {
                    state.preserve.timestamps = !state.preserve.timestamps;
                    self.modal = Modal::CopyOptions(state);
                }
                KeyCode::Enter => {
                    self.start_or_guard_transfer(
                        state.direction,
                        state.op,
                        state.items,
                        state.destination_label,
                        state.conflicts,
                        state.protected_alias,
                        state.preserve,
                    );
                }
                _ => {
                    self.modal = Modal::CopyOptions(state);
                }
            },
            Modal::OverwriteGuard(mut state) => match (key.code, &state.protected_alias) {
                (KeyCode::Esc, _) => {
                    self.set_info("Transfer cancelled");
                }
                (KeyCode::Tab, _) | (KeyCode::Char('s' | 'S'), None) => {
                    self.transfer_new_items_only(state);
                }
                (KeyCode::Char('o' | 'O' | 'y' | 'Y'), None) => {
                    self.execute_transfer(state.direction, state.op, state.items, state.preserve);
                }
                (KeyCode::Enter, Some(alias)) if state.typed.trim() == alias => {
                    self.execute_transfer(state.direction, state.op, state.items, state.preserve);
                }
                (_, Some(_)) => {
                    edit_typed_text(&mut state.typed, key);
                    self.modal = Modal::OverwriteGuard(state);
                }
                _ => {
                    self.modal = Modal::OverwriteGuard(state);
                }
            },
            Modal::FilePreview(mut preview) => {
                let max_scroll = preview.lines.len().saturating_sub(1);
                if preview.search_active {
                    match key.code {
                        KeyCode::Esc => {
                            preview.search_active = false;
                            preview.search_query.clear();
                            preview.recompute_matches();
                        }
                        KeyCode::Enter => {
                            preview.search_active = false;
                            preview.jump_to_current_match();
                        }
                        KeyCode::Backspace => {
                            preview.search_query.pop();
                            preview.recompute_matches();
                            preview.jump_to_current_match();
                        }
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            preview.search_query.clear();
                            preview.recompute_matches();
                        }
                        KeyCode::Char(c)
                            if !key.modifiers.contains(KeyModifiers::CONTROL)
                                && !key.modifiers.contains(KeyModifiers::ALT) =>
                        {
                            preview.search_query.push(c);
                            preview.recompute_matches();
                            preview.jump_to_current_match();
                        }
                        _ => {}
                    }
                    self.modal = Modal::FilePreview(preview);
                } else {
                    match key.code {
                        KeyCode::Esc => {
                            if !preview.search_query.is_empty() {
                                preview.search_query.clear();
                                preview.recompute_matches();
                                self.modal = Modal::FilePreview(preview);
                            }
                        }
                        KeyCode::Char('q') | KeyCode::Char('v') => {}
                        KeyCode::Char('/') => {
                            preview.search_active = true;
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('n') => {
                            preview.jump_next_match();
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('N') => {
                            preview.jump_prev_match();
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('h') => {
                            preview.toggle_hex();
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('f') => {
                            if preview.follow && preview.follow_paused {
                                preview.follow_paused = false;
                                preview.scroll = preview.lines.len().saturating_sub(1);
                                self.modal = Modal::FilePreview(preview);
                            } else if preview.follow {
                                preview.follow = false;
                                preview.follow_paused = false;
                                self.modal = Modal::FilePreview(preview);
                            } else if !preview.is_remote {
                                match local::read_tail_preview(
                                    &PathBuf::from(&preview.path),
                                    PREVIEW_MAX_BYTES,
                                ) {
                                    Ok((bytes, new_offset, from_tail)) => {
                                        preview.apply_tail_snapshot(bytes, new_offset, from_tail);
                                        preview.follow = true;
                                        preview.follow_paused = false;
                                        preview.last_poll = Instant::now();
                                    }
                                    Err(err) => self.set_error(err.to_string()),
                                }
                                self.modal = Modal::FilePreview(preview);
                            } else if let Some(client) = self.sftp.remote_client.clone() {
                                let path = preview.path.clone();
                                preview.poll_in_flight = true;
                                self.modal = Modal::FilePreview(preview);
                                let tx = self.event_tx.clone();
                                tokio::spawn(async move {
                                    let result = client
                                        .read_tail_preview(&path, PREVIEW_MAX_BYTES)
                                        .await
                                        .map_err(|e| e.to_string());
                                    let _ = tx.send(
                                        client.tag(AppEvent::PreviewFollowInit { path, result }),
                                    );
                                });
                            } else {
                                self.modal = Modal::FilePreview(preview);
                            }
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            preview.scroll = (preview.scroll + 1).min(max_scroll);
                            if preview.follow && preview.scroll >= max_scroll {
                                preview.follow_paused = false;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Up | KeyCode::Char('k') => {
                            preview.scroll = preview.scroll.saturating_sub(1);
                            if preview.follow {
                                preview.follow_paused = true;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::PageDown => {
                            preview.scroll = (preview.scroll + 15).min(max_scroll);
                            if preview.follow && preview.scroll >= max_scroll {
                                preview.follow_paused = false;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::PageUp => {
                            preview.scroll = preview.scroll.saturating_sub(15);
                            if preview.follow {
                                preview.follow_paused = true;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            preview.scroll = (preview.scroll + 15).min(max_scroll);
                            if preview.follow && preview.scroll >= max_scroll {
                                preview.follow_paused = false;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            preview.scroll = preview.scroll.saturating_sub(15);
                            if preview.follow {
                                preview.follow_paused = true;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Home | KeyCode::Char('g') => {
                            preview.scroll = 0;
                            if preview.follow {
                                preview.follow_paused = true;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::End | KeyCode::Char('G') => {
                            preview.scroll = max_scroll;
                            if preview.follow {
                                preview.follow_paused = false;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('e') => {
                            // Jump straight from preview into built-in mini editor
                            if preview.is_remote {
                                self.trigger_mini_edit_remote(preview.path, preview.name);
                            } else if std::path::Path::new(&preview.path)
                                == self.settings.config_path
                            {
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
            }
            Modal::FileDiff(mut diff) => {
                let max_scroll = diff.display_len().saturating_sub(1);
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {
                        if let Some(tower) = self.git_tower_return.take() {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        diff.scroll = (diff.scroll + 1).min(max_scroll);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        diff.scroll = diff.scroll.saturating_sub(1);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::PageDown => {
                        diff.scroll = (diff.scroll + 15).min(max_scroll);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::PageUp => {
                        diff.scroll = diff.scroll.saturating_sub(15);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Home | KeyCode::Char('g') => {
                        diff.scroll = 0;
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::End | KeyCode::Char('G') => {
                        diff.scroll = max_scroll;
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Char('n') => {
                        diff.jump_next_hunk();
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Char('N') => {
                        diff.jump_prev_hunk();
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Char('s') => {
                        diff.side_by_side = !diff.side_by_side;
                        let new_max = diff.display_len().saturating_sub(1);
                        diff.scroll = diff.scroll.min(new_max);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Char('c') => {
                        diff.compact_context = !diff.compact_context;
                        let new_max = diff.display_len().saturating_sub(1);
                        diff.scroll = diff.scroll.min(new_max);
                        self.modal = Modal::FileDiff(diff);
                    }
                    _ => {
                        self.modal = Modal::FileDiff(diff);
                    }
                }
            }
            Modal::Find(mut state) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    state.field_idx = (state.field_idx + 1) % FindModalState::FIELD_COUNT;
                    self.modal = Modal::Find(state);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    state.field_idx = (state.field_idx + FindModalState::FIELD_COUNT - 1)
                        % FindModalState::FIELD_COUNT;
                    self.modal = Modal::Find(state);
                }
                KeyCode::Left if state.field_idx >= 2 => {
                    state.field_idx = if state.field_idx == 2 {
                        4
                    } else {
                        state.field_idx - 1
                    };
                    self.modal = Modal::Find(state);
                }
                KeyCode::Right if state.field_idx >= 2 => {
                    state.field_idx = if state.field_idx == 4 {
                        2
                    } else {
                        state.field_idx + 1
                    };
                    self.modal = Modal::Find(state);
                }
                KeyCode::Char(' ') if state.field_idx >= 2 => {
                    match state.field_idx {
                        2 => state.query.include_hidden = !state.query.include_hidden,
                        3 => state.query.case_sensitive = !state.query.case_sensitive,
                        4 => state.query.skip_ignored = !state.query.skip_ignored,
                        _ => {}
                    }
                    self.modal = Modal::Find(state);
                }
                KeyCode::Backspace if state.field_idx < 2 => {
                    if state.field_idx == 0 {
                        state.query.name_glob.pop();
                    } else {
                        state.query.content_query.pop();
                    }
                    state.error = None;
                    self.modal = Modal::Find(state);
                }
                KeyCode::Char('u')
                    if key.modifiers.contains(KeyModifiers::CONTROL) && state.field_idx < 2 =>
                {
                    if state.field_idx == 0 {
                        state.query.name_glob.clear();
                    } else {
                        state.query.content_query.clear();
                    }
                    state.error = None;
                    self.modal = Modal::Find(state);
                }
                KeyCode::Enter => {
                    self.start_find(state);
                }
                KeyCode::Char(c)
                    if state.field_idx < 2
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    if state.field_idx == 0 {
                        state.query.name_glob.push(c);
                    } else {
                        state.query.content_query.push(c);
                    }
                    state.error = None;
                    self.modal = Modal::Find(state);
                }
                _ => {
                    self.modal = Modal::Find(state);
                }
            },
            Modal::Staging(mut state) => {
                let len = if state.is_remote {
                    self.sftp.remote_staged.len()
                } else {
                    self.sftp.local_staged.len()
                };
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {}
                    KeyCode::Tab if self.sftp.has_remote() => {
                        state.is_remote = !state.is_remote;
                        state.selected = 0;
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if len > 0 {
                            state.selected = (state.selected + 1) % len;
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if len > 0 {
                            state.selected = (state.selected + len - 1) % len;
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('d') | KeyCode::Backspace | KeyCode::Delete => {
                        let basket = if state.is_remote {
                            &mut self.sftp.remote_staged
                        } else {
                            &mut self.sftp.local_staged
                        };
                        if !basket.is_empty() {
                            let idx = state.selected.min(basket.len() - 1);
                            basket.remove(idx);
                            if state.selected >= basket.len() && !basket.is_empty() {
                                state.selected = basket.len() - 1;
                            }
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('X') => {
                        if state.is_remote {
                            self.sftp.remote_staged.clear();
                        } else {
                            self.sftp.local_staged.clear();
                        }
                        state.selected = 0;
                        self.set_info("Cleared Staging Area");
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('Y') => {
                        let items = if state.is_remote {
                            &self.sftp.remote_staged
                        } else {
                            &self.sftp.local_staged
                        };
                        if !items.is_empty() {
                            let paths: Vec<&str> = items.iter().map(|e| e.path.as_str()).collect();
                            crate::editor::write_system_clipboard(&paths.join("\n"));
                            self.set_success(format!(
                                "Copied {} staged path(s) to clipboard",
                                paths.len()
                            ));
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('@') => {
                        let (base, paths) = self.basket_paths(state.is_remote);
                        if !paths.is_empty() {
                            let refs = git::build_ai_at_paths(&paths, &base);
                            crate::editor::write_system_clipboard(&refs);
                            self.set_success(format!(
                                "Copied {} @ref(s) for AI prompt",
                                paths.len()
                            ));
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('A') => {
                        if state.is_remote {
                            self.set_info(
                                "AI Markdown bundle works on local staged files (use '@' for remote @refs)",
                            );
                        } else if !self.sftp.local_staged.is_empty() {
                            let (base, paths) = self.basket_paths(false);
                            let (bundle, inc, skipped) =
                                git::build_local_ai_context_bundle(&paths, &base, 512 * 1024);
                            if inc == 0 {
                                self.set_error(
                                    "No readable text files in Staging Area (skipped dirs/binaries)",
                                );
                            } else {
                                let tok = git::format_token_estimate(bundle.len());
                                crate::editor::write_system_clipboard(&bundle);
                                let skip_note = if skipped > 0 {
                                    format!(", {skipped} skipped")
                                } else {
                                    String::new()
                                };
                                self.set_success(format!(
                                    "Copied AI context: {inc} file(s) ({tok}{skip_note})"
                                ));
                            }
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('g') => {
                        if state.is_remote {
                            self.set_info(
                                "Git diff context copy is available on local staged files",
                            );
                        } else if self.sftp.local_git.is_some() {
                            let (repo_root, paths) = self.basket_paths(false);
                            match git::build_local_git_diff_context(&repo_root, &paths) {
                                Ok(diff_md) => {
                                    let tok = git::format_token_estimate(diff_md.len());
                                    crate::editor::write_system_clipboard(&diff_md);
                                    self.set_success(format!(
                                        "Copied git diff for {} staged item(s) ({tok})",
                                        paths.len()
                                    ));
                                }
                                Err(err) => self.set_error(err),
                            }
                        } else {
                            self.set_error("Not inside a local Git repository");
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('c') => {
                        self.transfer_staged(state.is_remote, TransferOp::Copy);
                    }
                    KeyCode::Char('m') => {
                        self.transfer_staged(state.is_remote, TransferOp::Move);
                    }
                    KeyCode::Char('D') => {
                        self.delete_staged(state.is_remote);
                    }
                    KeyCode::Char('!') | KeyCode::Char(':') => {
                        self.open_file_action_picker_from_staged(state.is_remote);
                    }
                    _ => {
                        self.modal = Modal::Staging(state);
                    }
                }
            }
            Modal::GitTower(mut tower) => {
                if tower.filter_active {
                    let mut changed = false;
                    match key.code {
                        KeyCode::Esc => {
                            tower.filter_active = false;
                            if !tower.filter.is_empty() {
                                tower.filter.clear();
                                tower.selected = 0;
                                tower.clamp_selection();
                                changed = true;
                            }
                        }
                        KeyCode::Enter => {
                            tower.filter_active = false;
                        }
                        KeyCode::Backspace => {
                            tower.filter.pop();
                            tower.selected = 0;
                            tower.clamp_selection();
                            changed = true;
                        }
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            tower.filter.clear();
                            tower.selected = 0;
                            tower.clamp_selection();
                            changed = true;
                        }
                        KeyCode::Char(c)
                            if !key.modifiers.contains(KeyModifiers::CONTROL)
                                && !key.modifiers.contains(KeyModifiers::ALT) =>
                        {
                            tower.filter.push(c);
                            tower.selected = 0;
                            tower.clamp_selection();
                            changed = true;
                        }
                        _ => {}
                    }
                    let reload = changed && tower.tab != GitTowerTab::Dirty;
                    self.modal = Modal::GitTower(tower);
                    if reload {
                        self.trigger_git_tower_ref_diff();
                    }
                    return;
                }
                match key.code {
                    KeyCode::Esc => {
                        if !tower.filter.is_empty() {
                            tower.filter.clear();
                            tower.selected = 0;
                            tower.clamp_selection();
                            let reload = tower.tab != GitTowerTab::Dirty;
                            self.modal = Modal::GitTower(tower);
                            if reload {
                                self.trigger_git_tower_ref_diff();
                            }
                        }
                    }
                    KeyCode::Char('q') => {}
                    KeyCode::Char('/') => {
                        tower.filter_active = true;
                        tower.focus = GitTowerFocus::Left;
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Char('1') => {
                        tower.tab = GitTowerTab::Graph;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('2') => {
                        tower.tab = GitTowerTab::Branches;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('3') => {
                        tower.tab = GitTowerTab::Worktrees;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('4') => {
                        tower.tab = GitTowerTab::Tags;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('5') => {
                        tower.tab = GitTowerTab::Dirty;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Char(']') => {
                        tower.tab = tower.tab.next();
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('[') => {
                        tower.tab = tower.tab.prev();
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Tab | KeyCode::BackTab => {
                        if tower.tab != GitTowerTab::Dirty {
                            tower.focus = match tower.focus {
                                GitTowerFocus::Left => GitTowerFocus::Files,
                                GitTowerFocus::Files => GitTowerFocus::Left,
                            };
                        }
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Char('a') if tower.tab == GitTowerTab::Graph => {
                        tower.graph_all_branches = !tower.graph_all_branches;
                        tower.selected = 0;
                        tower.loading = true;
                        let mode = if tower.graph_all_branches {
                            "All branches"
                        } else {
                            "Current branch only"
                        };
                        self.set_info(format!("Git Graph scope: {mode}"));
                        self.modal = Modal::GitTower(tower);
                        self.refresh_git_tower_bundle();
                    }
                    KeyCode::Char('n') if tower.tab == GitTowerTab::Branches => {
                        let start_point = tower.selected_branch().map(|b| b.name.clone());
                        let prompt = match &start_point {
                            Some(sp) => format!("Branch name (from '{sp}'):"),
                            None => "Branch name (from HEAD):".to_string(),
                        };
                        let pane = tower.pane;
                        let target = tower.target.clone();
                        self.modal = Modal::input(
                            "New Git Branch",
                            prompt,
                            "",
                            InputAction::GitCreateBranch {
                                pane,
                                target,
                                start_point,
                            },
                        );
                    }
                    KeyCode::Left | KeyCode::Char('h') => {
                        tower.focus = GitTowerFocus::Left;
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Right | KeyCode::Char('l') if tower.tab != GitTowerTab::Dirty => {
                        tower.focus = GitTowerFocus::Files;
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        let mut reload_diff = false;
                        match tower.focus {
                            GitTowerFocus::Left => {
                                tower.move_selection(true);
                                reload_diff = tower.tab != GitTowerTab::Dirty;
                            }
                            GitTowerFocus::Files => {
                                let flen = tower.ref_diff.files.len();
                                if flen > 0 {
                                    tower.file_selected = (tower.file_selected + 1) % flen;
                                }
                            }
                        }
                        self.modal = Modal::GitTower(tower);
                        if reload_diff {
                            self.trigger_git_tower_ref_diff();
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        let mut reload_diff = false;
                        match tower.focus {
                            GitTowerFocus::Left => {
                                tower.move_selection(false);
                                reload_diff = tower.tab != GitTowerTab::Dirty;
                            }
                            GitTowerFocus::Files => {
                                let flen = tower.ref_diff.files.len();
                                if flen > 0 {
                                    tower.file_selected = (tower.file_selected + flen - 1) % flen;
                                }
                            }
                        }
                        self.modal = Modal::GitTower(tower);
                        if reload_diff {
                            self.trigger_git_tower_ref_diff();
                        }
                    }
                    KeyCode::Char('b') if tower.tab != GitTowerTab::Dirty => {
                        if let Some(sel_ref) = tower.selected_ref_name() {
                            if tower.base_ref.as_deref() == Some(sel_ref.as_str()) {
                                tower.base_ref = None;
                                self.set_info("Cleared pinned Git base ref");
                            } else {
                                self.set_info(format!(
                                    "Pinned base ref '{sel_ref}' — navigate to compare (B to clear)"
                                ));
                                tower.base_ref = Some(sel_ref);
                            }
                            self.modal = Modal::GitTower(tower);
                            self.trigger_git_tower_ref_diff();
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('B') => {
                        tower.base_ref = None;
                        self.set_info("Cleared pinned Git base ref");
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('K') => {
                        let pane = tower.pane;
                        let target = tower.target.clone();
                        let label = tower.radar.branch.clone();
                        tower.loading = true;
                        self.modal = Modal::GitTower(tower);
                        self.spawn_git_create_checkpoint(pane, target, label);
                    }
                    KeyCode::Char('=') if tower.tab == GitTowerTab::Worktrees => {
                        if let Some(wt) = tower.selected_worktree().cloned() {
                            if wt.is_bare {
                                self.set_error("Cannot open a bare worktree in Files");
                                self.modal = Modal::GitTower(tower);
                            } else {
                                self.open_worktree_dual_pane(
                                    tower.target.is_remote(),
                                    wt.path,
                                    wt.branch,
                                );
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('r') => {
                        tower.loading = true;
                        let pane = tower.pane;
                        self.modal = Modal::GitTower(tower);
                        self.refresh_git_radar(pane);
                        self.refresh_git_tower_bundle();
                    }
                    KeyCode::Char('F') => {
                        if tower.tab == GitTowerTab::Dirty {
                            if let Some(file) = tower.selected_dirty().cloned() {
                                let target = tower.target.clone();
                                self.git_tower_return = Some(tower);
                                self.launch_git_head_diff(target, file.rel_path, file.abs_path);
                            } else {
                                self.modal = Modal::GitTower(tower);
                            }
                        } else if let Some(file) = tower
                            .ref_diff
                            .files
                            .get(
                                tower
                                    .file_selected
                                    .min(tower.ref_diff.files.len().saturating_sub(1)),
                            )
                            .cloned()
                        {
                            let target = tower.target.clone();
                            let left = tower.ref_diff.left_ref.clone();
                            let right = tower.ref_diff.right_ref.clone();
                            self.git_tower_return = Some(tower);
                            self.launch_git_refs_diff(target, left, right, file.rel_path);
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Enter => {
                        if tower.tab == GitTowerTab::Dirty {
                            if let Some(file) = tower.selected_dirty().cloned() {
                                let target = tower.target.clone();
                                self.git_tower_return = Some(tower);
                                self.launch_git_head_diff(target, file.rel_path, file.abs_path);
                            } else {
                                self.modal = Modal::GitTower(tower);
                            }
                        } else if tower.focus == GitTowerFocus::Files {
                            if let Some(file) = tower
                                .ref_diff
                                .files
                                .get(
                                    tower
                                        .file_selected
                                        .min(tower.ref_diff.files.len().saturating_sub(1)),
                                )
                                .cloned()
                            {
                                let target = tower.target.clone();
                                let left = tower.ref_diff.left_ref.clone();
                                let right = tower.ref_diff.right_ref.clone();
                                self.git_tower_return = Some(tower);
                                self.launch_git_refs_diff(target, left, right, file.rel_path);
                            } else {
                                self.modal = Modal::GitTower(tower);
                            }
                        } else if tower.tab == GitTowerTab::Worktrees {
                            if let Some(wt) = tower.selected_worktree().cloned() {
                                if wt.is_bare {
                                    self.set_error("Cannot jump into a bare worktree");
                                    self.modal = Modal::GitTower(tower);
                                } else {
                                    self.jump_to_worktree(
                                        tower.pane,
                                        tower.target.is_remote(),
                                        wt.path,
                                        wt.branch,
                                    );
                                }
                            } else {
                                self.modal = Modal::GitTower(tower);
                            }
                        } else {
                            if !tower.ref_diff.files.is_empty() {
                                tower.focus = GitTowerFocus::Files;
                            }
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('e') if tower.tab == GitTowerTab::Dirty => {
                        if let Some(file) = tower.selected_dirty().cloned() {
                            let name = file
                                .rel_path
                                .rsplit('/')
                                .next()
                                .unwrap_or(&file.rel_path)
                                .to_string();
                            if tower.target.is_remote() {
                                self.trigger_mini_edit_remote(file.abs_path, name);
                            } else {
                                self.open_local_file_in_mini_editor(
                                    PathBuf::from(&file.abs_path),
                                    name,
                                );
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('s') | KeyCode::Char(' ') if tower.tab == GitTowerTab::Dirty => {
                        if let Some(file) = tower.selected_dirty().cloned() {
                            let pane = tower.pane;
                            let target = tower.target.clone();
                            tower.loading = true;
                            self.modal = Modal::GitTower(tower);
                            self.spawn_git_stage_toggle(pane, target, file.rel_path, file.staged);
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('u') if tower.tab == GitTowerTab::Dirty => {
                        if let Some(file) = tower.selected_dirty().cloned() {
                            let is_untracked = file.badge == git::GitFileBadge::Untracked;
                            let verb = if is_untracked {
                                "Delete untracked file"
                            } else {
                                "Revert changes to HEAD for"
                            };
                            let (title, guard) = match &tower.target {
                                GitTarget::Remote { alias, .. }
                                    if self.is_protected_alias(alias) =>
                                {
                                    (
                                        format!("⚠ Protected Host — Revert {}", file.rel_path),
                                        ConfirmGuard::type_alias(alias),
                                    )
                                }
                                _ => ("Confirm Git Revert".to_string(), ConfirmGuard::YOnly),
                            };
                            let pane = tower.pane;
                            let target = tower.target.clone();
                            self.modal = Modal::Confirm {
                                title,
                                message: format!("{verb} '{}'?", file.rel_path),
                                guard,
                                action: DeleteAction::GitRevertFile {
                                    pane,
                                    target,
                                    rel_path: file.rel_path,
                                    abs_path: file.abs_path,
                                    is_untracked,
                                },
                            };
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('c') if tower.tab == GitTowerTab::Branches => {
                        if let Some(br) = tower.selected_branch().cloned() {
                            if br.is_current {
                                self.set_info(format!("Already on branch '{}'", br.name));
                                self.modal = Modal::GitTower(tower);
                            } else if br.is_remote {
                                self.set_info(
                                "Select a local branch to checkout (remote branch shown read-only)",
                            );
                                self.modal = Modal::GitTower(tower);
                            } else if let Some(wt) = &br.worktree_path {
                                self.set_info(format!(
                                    "Branch '{}' is checked out in worktree {wt}",
                                    br.name
                                ));
                                self.modal = Modal::GitTower(tower);
                            } else {
                                let protected_alias = match &tower.target {
                                    GitTarget::Remote { alias, .. }
                                        if self.is_protected_alias(alias) =>
                                    {
                                        Some(alias.clone())
                                    }
                                    _ => None,
                                };
                                let pane = tower.pane;
                                let target = tower.target.clone();
                                if let Some(alias) = protected_alias {
                                    self.modal = Modal::Confirm {
                                        title: format!("⚠ Protected Host — Checkout {}", br.name),
                                        message: format!(
                                            "Checkout branch '{}' on protected host '{alias}'?",
                                            br.name
                                        ),
                                        guard: ConfirmGuard::type_alias(&alias),
                                        action: DeleteAction::GitCheckoutBranch {
                                            pane,
                                            target,
                                            branch: br.name,
                                        },
                                    };
                                } else if tower.radar.dirty_count() > 0 {
                                    self.modal = Modal::Confirm {
                                        title: "Checkout Branch (Dirty Tree)".to_string(),
                                        message: format!(
                                            "Working tree has {} uncommitted change(s). Checkout '{}'?",
                                            tower.radar.dirty_count(),
                                            br.name
                                        ),
                                        guard: ConfirmGuard::YOnly,
                                        action: DeleteAction::GitCheckoutBranch {
                                            pane,
                                            target,
                                            branch: br.name,
                                        },
                                    };
                                } else {
                                    tower.loading = true;
                                    self.modal = Modal::GitTower(tower);
                                    self.spawn_git_checkout(pane, target, br.name);
                                }
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('d') if tower.tab == GitTowerTab::Branches => {
                        if let Some(br) = tower.selected_branch().cloned() {
                            if br.is_current {
                                self.set_error("Cannot delete the currently checked-out branch");
                                self.modal = Modal::GitTower(tower);
                            } else if br.is_remote {
                                self.set_error("Remote tracking branches cannot be deleted here");
                                self.modal = Modal::GitTower(tower);
                            } else if br.worktree_path.is_some() {
                                self.set_error(
                                    "Remove the branch's worktree first before deleting it",
                                );
                                self.modal = Modal::GitTower(tower);
                            } else {
                                let force = !br.merged_into_head;
                                let (title, guard) = match &tower.target {
                                    GitTarget::Remote { alias, .. }
                                        if self.is_protected_alias(alias) =>
                                    {
                                        (
                                            format!("⚠ Protected Host — Delete Branch {}", br.name),
                                            ConfirmGuard::type_alias(alias),
                                        )
                                    }
                                    _ => (
                                        if force {
                                            "Force-Delete Unmerged Branch".to_string()
                                        } else {
                                            "Delete Merged Branch".to_string()
                                        },
                                        ConfirmGuard::YOnly,
                                    ),
                                };
                                let msg = if force {
                                    format!(
                                        "Branch '{}' is NOT merged into HEAD. Force-delete with `git branch -D`?",
                                        br.name
                                    )
                                } else {
                                    format!("Delete merged local branch '{}'?", br.name)
                                };
                                let pane = tower.pane;
                                let target = tower.target.clone();
                                self.modal = Modal::Confirm {
                                    title,
                                    message: msg,
                                    guard,
                                    action: DeleteAction::GitDeleteBranch {
                                        pane,
                                        target,
                                        branch: br.name,
                                        force,
                                    },
                                };
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('d') if tower.tab == GitTowerTab::Worktrees => {
                        if let Some(wt) = tower.selected_worktree().cloned() {
                            if wt.is_current {
                                self.set_error("Cannot remove the currently active worktree");
                                self.modal = Modal::GitTower(tower);
                            } else if wt.is_bare {
                                self.set_error("Cannot remove the main bare repository");
                                self.modal = Modal::GitTower(tower);
                            } else {
                                let dirty = wt.dirty_count.unwrap_or(0);
                                let force = dirty > 0;
                                let (title, guard) = match &tower.target {
                                    GitTarget::Remote { alias, .. }
                                        if self.is_protected_alias(alias) =>
                                    {
                                        (
                                            format!(
                                                "⚠ Protected Host — Remove Worktree {}",
                                                wt.branch
                                            ),
                                            ConfirmGuard::type_alias(alias),
                                        )
                                    }
                                    _ => (
                                        if force {
                                            "Force-Remove Dirty Worktree".to_string()
                                        } else {
                                            "Remove Git Worktree".to_string()
                                        },
                                        ConfirmGuard::YOnly,
                                    ),
                                };
                                let msg = if force {
                                    format!(
                                        "Worktree '{}' ({}) has {dirty} uncommitted change(s). Force-remove with `--force`?",
                                        wt.path, wt.branch
                                    )
                                } else {
                                    format!("Remove worktree '{}' ({})?", wt.path, wt.branch)
                                };
                                let pane = tower.pane;
                                let target = tower.target.clone();
                                self.modal = Modal::Confirm {
                                    title,
                                    message: msg,
                                    guard,
                                    action: DeleteAction::GitRemoveWorktree {
                                        pane,
                                        target,
                                        wt_path: wt.path,
                                        force,
                                    },
                                };
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('d') if tower.tab == GitTowerTab::Tags => {
                        if let Some(tag) = tower.selected_tag().cloned() {
                            if !tag.is_checkpoint {
                                self.set_info(
                                "Only Ethyr [CP] checkpoints can be deleted here (Git tags are read-only)",
                            );
                                self.modal = Modal::GitTower(tower);
                            } else {
                                let pane = tower.pane;
                                let target = tower.target.clone();
                                self.modal = Modal::Confirm {
                                    title: "Delete Git Checkpoint".to_string(),
                                    message: format!("Delete checkpoint '{}'?", tag.name),
                                    guard: ConfirmGuard::YOnly,
                                    action: DeleteAction::GitDeleteCheckpoint {
                                        pane,
                                        target,
                                        full_ref: tag.full_ref,
                                        name: tag.name,
                                    },
                                };
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('R') if tower.tab == GitTowerTab::Tags => {
                        if let Some(tag) = tower.selected_tag().cloned()
                            && let Some(file) = tower
                                .ref_diff
                                .files
                                .get(
                                    tower
                                        .file_selected
                                        .min(tower.ref_diff.files.len().saturating_sub(1)),
                                )
                                .cloned()
                        {
                            let git_ref = if tag.is_checkpoint {
                                tag.full_ref.clone()
                            } else {
                                tag.name.clone()
                            };
                            let (title, guard) = match &tower.target {
                                GitTarget::Remote { alias, .. }
                                    if self.is_protected_alias(alias) =>
                                {
                                    (
                                        format!("⚠ Protected Host — Restore {}", file.rel_path),
                                        ConfirmGuard::type_alias(alias),
                                    )
                                }
                                _ => (
                                    "Restore File from Snapshot/Tag".to_string(),
                                    ConfirmGuard::YOnly,
                                ),
                            };
                            let pane = tower.pane;
                            let target = tower.target.clone();
                            self.modal = Modal::Confirm {
                                title,
                                message: format!(
                                    "Overwrite '{}' in working tree with version from '{}'?",
                                    file.rel_path, tag.name
                                ),
                                guard,
                                action: DeleteAction::GitRestoreFileFromRef {
                                    pane,
                                    target,
                                    git_ref,
                                    rel_path: file.rel_path,
                                },
                            };
                        } else {
                            self.set_info("Select a tag/checkpoint with changed files to restore");
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('p') => {
                        if tower.tab == GitTowerTab::Dirty {
                            self.panelize_git_dirty(tower.pane, &tower.radar);
                        } else {
                            self.panelize_git_ref_changes(
                                tower.pane,
                                &tower.radar.repo_root,
                                &tower.ref_diff,
                            );
                        }
                    }
                    _ => {
                        self.modal = Modal::GitTower(tower);
                    }
                }
            }
            Modal::FileActionPicker(mut state) => {
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    match key.code {
                        KeyCode::Char('n') => {
                            self.modal = Modal::SnippetForm(SnippetFormState::new_with_kind(
                                SnippetKind::File,
                            ));
                            return;
                        }
                        KeyCode::Char('u') => {
                            state.query.clear();
                            state.selected = 0;
                            self.modal = Modal::FileActionPicker(state);
                            return;
                        }
                        KeyCode::Char('j') => {
                            let len = self.filtered_file_actions(&state).len();
                            if len > 0 {
                                state.selected = (state.selected + 1) % len;
                            }
                            self.modal = Modal::FileActionPicker(state);
                            return;
                        }
                        KeyCode::Char('k') => {
                            let len = self.filtered_file_actions(&state).len();
                            if len > 0 {
                                state.selected = (state.selected + len - 1) % len;
                            }
                            self.modal = Modal::FileActionPicker(state);
                            return;
                        }
                        KeyCode::Char('r') => {
                            let raw = state.query.trim();
                            let cmd_tpl = raw.strip_prefix('!').unwrap_or(raw).trim();
                            if cmd_tpl.is_empty() {
                                self.set_info("Type a command first (e.g. !stat {path})");
                                self.modal = Modal::FileActionPicker(state);
                            } else {
                                let resolved = expand_file_command(cmd_tpl, &state.ctx);
                                self.confirm_or_run_file_action(
                                    "Ad-hoc command".to_string(),
                                    resolved,
                                    state.ctx,
                                    false,
                                );
                            }
                            return;
                        }
                        _ => {}
                    }
                }
                match key.code {
                    KeyCode::Esc => {}
                    KeyCode::Tab => {
                        state.show_all_ext = !state.show_all_ext;
                        state.selected = 0;
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Down => {
                        let len = self.filtered_file_actions(&state).len();
                        if len > 0 {
                            state.selected = (state.selected + 1) % len;
                        }
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Up => {
                        let len = self.filtered_file_actions(&state).len();
                        if len > 0 {
                            state.selected = (state.selected + len - 1) % len;
                        }
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Backspace => {
                        state.query.pop();
                        state.selected = 0;
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Enter => {
                        let raw = state.query.trim();
                        if let Some(ad_hoc) = raw.strip_prefix('!').map(str::trim)
                            && !ad_hoc.is_empty()
                        {
                            let resolved = expand_file_command(ad_hoc, &state.ctx);
                            self.confirm_or_run_file_action(
                                "Ad-hoc command".to_string(),
                                resolved,
                                state.ctx,
                                false,
                            );
                            return;
                        }
                        let matches = self.filtered_file_actions(&state);
                        if let Some(&idx) =
                            matches.get(state.selected.min(matches.len().saturating_sub(1)))
                            && let Some(snip) = self.snippets.snippets.get(idx).cloned()
                        {
                            let resolved = expand_file_command(&snip.command, &state.ctx);
                            self.confirm_or_run_file_action(
                                snip.name,
                                resolved,
                                state.ctx,
                                snip.confirm,
                            );
                        } else if !raw.is_empty() {
                            let resolved = expand_file_command(raw, &state.ctx);
                            self.confirm_or_run_file_action(
                                "Ad-hoc command".to_string(),
                                resolved,
                                state.ctx,
                                false,
                            );
                        } else {
                            self.modal = Modal::FileActionPicker(state);
                        }
                    }
                    KeyCode::Char(c) => {
                        state.query.push(c);
                        state.selected = 0;
                        self.modal = Modal::FileActionPicker(state);
                    }
                    _ => {
                        self.modal = Modal::FileActionPicker(state);
                    }
                }
            }
            Modal::ActionOutput(mut state) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    state.scroll = state.scroll.saturating_add(1);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    state.scroll = state.scroll.saturating_sub(1);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::PageDown => {
                    state.scroll = state.scroll.saturating_add(15);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::PageUp => {
                    state.scroll = state.scroll.saturating_sub(15);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::Char('g') | KeyCode::Home => {
                    state.scroll = 0;
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::Char('G') | KeyCode::End => {
                    let lines = match &state.status {
                        SnippetExecStatus::Done { output, .. } => output.lines().count(),
                        SnippetExecStatus::Error { message, .. } => message.lines().count(),
                        SnippetExecStatus::Running => 1,
                    };
                    state.scroll = lines.saturating_sub(1);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::Char('Y') => {
                    let text = match &state.status {
                        SnippetExecStatus::Done { output, .. } => output.clone(),
                        SnippetExecStatus::Error { message, .. } => message.clone(),
                        SnippetExecStatus::Running => String::new(),
                    };
                    if !text.is_empty() {
                        crate::editor::write_system_clipboard(&text);
                        self.set_success("Copied action output to clipboard");
                    }
                    self.modal = Modal::ActionOutput(state);
                }
                _ => {
                    self.modal = Modal::ActionOutput(state);
                }
            },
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
                    self.modal = Modal::input_selected(
                        "Generate New ed25519 SSH Key",
                        format!(
                            "Key filename inside {} (creates <name> & <name>.pub):",
                            keys::default_ssh_dir().display()
                        ),
                        default_name,
                        InputAction::GenerateSshKey {
                            host_alias: state.host_alias,
                        },
                    );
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
                KeyCode::Left if form.field_idx == 2 => {
                    form.kind = form.kind.prev();
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Right | KeyCode::Char(' ') if form.field_idx == 2 => {
                    form.kind = form.kind.next();
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if form.field_idx == 4 => {
                    form.confirm = !form.confirm;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Backspace => {
                    if let Some(buf) = form.text_field_mut(form.field_idx) {
                        buf.pop();
                    }
                    form.error = None;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Enter => {
                    let name = form.name.trim().to_string();
                    let command = form.command.trim().to_string();
                    let description = form.description.trim().to_string();
                    let ext_filter = form.ext_filter.trim().to_string();
                    if name.is_empty() || command.is_empty() {
                        form.error = Some("Name and Command are required".to_string());
                        self.modal = Modal::SnippetForm(form);
                        return;
                    }
                    let item = Snippet {
                        name: name.clone(),
                        command,
                        description,
                        kind: form.kind,
                        ext_filter,
                        confirm: form.confirm,
                    };
                    if let Some(idx) = form.edit_index
                        && idx < self.snippets.snippets.len()
                    {
                        self.snippets.snippets[idx] = item;
                    } else {
                        self.snippets.snippets.push(item);
                        let vis_len = self.visible_snippet_indices().len();
                        self.snippet_selected = vis_len.saturating_sub(1);
                    }
                    self.clamp_selections();
                    match self.snippets.save() {
                        Ok(()) => self.set_success(format!("Saved snippet '{name}'")),
                        Err(err) => self.set_error(format!("Failed to save snippets: {err}")),
                    }
                }
                KeyCode::Char(c) => {
                    if let Some(buf) = form.text_field_mut(form.field_idx) {
                        buf.push(c);
                    }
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
                    job.watch &= !job.dry_run;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('x') => {
                    job.delete_extra = !job.delete_extra;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('u') => {
                    job.keep_newer = !job.keep_newer;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('p') => {
                    job.preserve_permissions = !job.preserve_permissions;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('t') => {
                    job.preserve_timestamps = !job.preserve_timestamps;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('w') => {
                    job.watch = !job.watch;
                    job.dry_run &= !job.watch;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Enter => self.confirm_or_start_sync(job),
                _ => {
                    self.modal = Modal::SyncConfirm(job);
                }
            },
            Modal::SyncRun => self.handle_sync_run_key(key),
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
                    self.modal = Modal::input_selected(
                        format!("New Remote Tmux Session ({})", state.host_alias),
                        "Session name:",
                        "main",
                        InputAction::NewRemoteTmuxSession {
                            alias: state.host_alias,
                            target: state.ssh_target,
                        },
                    );
                }
                KeyCode::Char('R') => {
                    if let Some(sess) = state.sessions.get(state.selected).cloned() {
                        self.modal = Modal::input_selected(
                            format!("Rename Tmux Session ({})", state.host_alias),
                            format!("New name for '{}':", sess.name),
                            sess.name.clone(),
                            InputAction::RenameRemoteTmuxSession {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                old_name: sess.name,
                            },
                        );
                    } else {
                        self.modal = Modal::RemoteTmux(state);
                    }
                }
                KeyCode::Char('d') => {
                    if let Some(sess) = state.sessions.get(state.selected).cloned() {
                        self.modal = Modal::Confirm {
                            title: "Kill Remote Tmux Session".to_string(),
                            message: format!(
                                "Kill tmux session '{}' on '{}'?\nEverything running in it is terminated.",
                                sess.name, state.host_alias
                            ),
                            guard: self.guard_for_host(&state.host_alias),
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
                mut guard,
                action,
            } => {
                let accepted = match (&mut guard, key.code) {
                    (_, KeyCode::Esc) => Some(false),
                    (ConfirmGuard::TypeAlias { expected, typed }, code) => {
                        let done = code == KeyCode::Enter && typed.trim() == expected.as_str();
                        edit_typed_text(typed, key);
                        done.then_some(true)
                    }
                    (_, KeyCode::Char('y' | 'Y')) | (ConfirmGuard::EnterOrY, KeyCode::Enter) => {
                        Some(true)
                    }
                    (_, KeyCode::Char('n' | 'N')) => Some(false),
                    _ => None,
                };
                match (accepted, action) {
                    (Some(true), action) => self.execute_confirm_action(action),
                    (Some(false), DeleteAction::Rsync { job }) => {
                        self.modal = Modal::SyncConfirm(job);
                    }
                    (Some(false), _) => self.set_info("Cancelled"),
                    (None, action) => {
                        self.modal = Modal::Confirm {
                            title,
                            message,
                            guard,
                            action,
                        };
                    }
                }
            }
            Modal::Input(mut state) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    if state.selected_all {
                        state.value.clear();
                        state.cursor = 0;
                        state.selected_all = false;
                    } else if state.cursor > 0 {
                        let mut chars: Vec<char> = state.value.chars().collect();
                        let idx = (state.cursor - 1).min(chars.len().saturating_sub(1));
                        if idx < chars.len() {
                            chars.remove(idx);
                            state.value = chars.into_iter().collect();
                            state.cursor = idx;
                        }
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Delete => {
                    if state.selected_all {
                        state.value.clear();
                        state.cursor = 0;
                        state.selected_all = false;
                    } else {
                        let mut chars: Vec<char> = state.value.chars().collect();
                        if state.cursor < chars.len() {
                            chars.remove(state.cursor);
                            state.value = chars.into_iter().collect();
                        }
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Right => {
                    let len = state.value.chars().count();
                    if state.selected_all {
                        state.selected_all = false;
                        state.cursor = len;
                    } else {
                        state.cursor = (state.cursor + 1).min(len);
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::End => {
                    state.selected_all = false;
                    state.cursor = state.value.chars().count();
                    self.modal = Modal::Input(state);
                }
                KeyCode::Left => {
                    if state.selected_all {
                        state.selected_all = false;
                        state.cursor = 0;
                    } else {
                        state.cursor = state.cursor.saturating_sub(1);
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Home => {
                    state.selected_all = false;
                    state.cursor = 0;
                    self.modal = Modal::Input(state);
                }
                KeyCode::Tab => {
                    if let InputAction::GoToLocalPath(pane) = &state.action {
                        state.selected_all = false;
                        let base_dir = match pane {
                            SftpPane::Local => self.sftp.local_dir.clone(),
                            SftpPane::Remote => self.sftp.right_local_dir.clone(),
                        };
                        if let Some(completed) = local::complete_dir_path(&base_dir, &state.value) {
                            state.value = completed;
                            state.cursor = state.value.chars().count();
                        }
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.selected_all = !state.value.is_empty();
                    state.cursor = state.value.chars().count();
                    self.modal = Modal::Input(state);
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.value.clear();
                    state.cursor = 0;
                    state.selected_all = false;
                    self.modal = Modal::Input(state);
                }
                KeyCode::Char('d')
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(state.action, InputAction::OverrideHostUser { .. }) =>
                {
                    if let Some(u) = current_os_user() {
                        state.value = u;
                        state.cursor = state.value.chars().count();
                        state.selected_all = false;
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Enter => {
                    let trimmed = state.value.trim().to_string();
                    if !trimmed.is_empty()
                        || matches!(state.action, InputAction::OverrideHostUser { .. })
                    {
                        self.execute_input_action(state.action, trimmed);
                    }
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    if state.selected_all {
                        state.value.clear();
                        state.cursor = 0;
                        state.selected_all = false;
                    }
                    let mut chars: Vec<char> = state.value.chars().collect();
                    let idx = state.cursor.min(chars.len());
                    chars.insert(idx, c);
                    state.value = chars.into_iter().collect();
                    state.cursor = idx + 1;
                    self.modal = Modal::Input(state);
                }
                _ => {
                    self.modal = Modal::Input(state);
                }
            },
        }
    }

    fn transfer_new_items_only(&mut self, state: OverwriteGuardState) {
        let conflicts: HashSet<&str> = state.conflicts.iter().map(String::as_str).collect();
        let remaining: Vec<FileEntry> = state
            .items
            .into_iter()
            .filter(|e| !conflicts.contains(e.name.as_str()))
            .collect();
        if remaining.is_empty() {
            self.set_info("Skipped all existing destination item(s)");
        } else if state.op == TransferOp::Move
            && state.direction == TransferDirection::Download
            && let Some(alias) = state.protected_alias
        {
            self.confirm_protected_remote_move(&alias, state.direction, remaining, state.preserve);
        } else {
            self.execute_transfer(state.direction, state.op, remaining, state.preserve);
        }
    }

    pub fn is_protected_alias(&self, alias: &str) -> bool {
        self.host_by_alias(alias)
            .is_some_and(|h| self.is_protected_host(h))
    }

    /// Guard for an action that destroys something on `alias`.
    fn guard_for_host(&self, alias: &str) -> ConfirmGuard {
        if self.is_protected_alias(alias) {
            ConfirmGuard::type_alias(alias)
        } else {
            ConfirmGuard::YOnly
        }
    }

    /// Run rsync, asking first when it writes to a protected host or deletes files.
    fn confirm_or_start_sync(&mut self, job: RsyncJob) {
        let uploads = job.direction == SyncDirection::LocalToRemote;
        let destination = if job.is_local() {
            if uploads {
                job.remote_dir.clone()
            } else {
                job.local_dir.clone()
            }
        } else if uploads {
            format!("{}:{}", job.host_alias, job.remote_dir)
        } else {
            job.local_dir.clone()
        };
        let protected = !job.is_local() && uploads && self.is_protected_alias(&job.host_alias);
        if job.dry_run || !(protected || job.delete_extra) {
            self.start_sync(job);
            return;
        }

        let mut message = String::new();
        if protected {
            message.push_str(&format!("⚠ '{}' is a protected host.\n", job.host_alias));
        }
        message.push_str(&format!("Rsync will overwrite files in\n{destination}"));
        if !job.keep_newer {
            message.push_str("\neven those that are newer there.");
        }
        if job.delete_extra {
            message.push_str("\nand DELETE there everything the source does not have (--delete).");
        }
        if job.watch {
            message.push_str("\nIt will do so again after every change, until you stop it.");
        }
        self.modal = Modal::Confirm {
            title: if job.delete_extra {
                "Rsync with --delete".to_string()
            } else {
                "Rsync to a Protected Host".to_string()
            },
            message,
            guard: if protected {
                ConfirmGuard::type_alias(&job.host_alias)
            } else {
                ConfirmGuard::YOnly
            },
            action: DeleteAction::Rsync { job },
        };
    }

    fn execute_confirm_action(&mut self, action: DeleteAction) {
        match action {
            DeleteAction::Rsync { job } => self.start_sync(job),
            DeleteAction::RunSnippet { snippet, targets } => self.run_snippet(snippet, targets),
            DeleteAction::RunFileAction { name, command, ctx } => {
                self.execute_file_action(name, command, ctx)
            }
            DeleteAction::GitRevertFile {
                pane,
                target,
                rel_path,
                abs_path,
                is_untracked,
            } => {
                let tx = self.event_tx.clone();
                let label = if is_untracked {
                    format!("Removed untracked '{rel_path}'")
                } else {
                    format!("Reverted '{rel_path}' to HEAD")
                };
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let result =
                            git::revert_file(&target, &rel_path, &abs_path, is_untracked).await;
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message: label,
                            result,
                        });
                    });
                }
            }
            DeleteAction::GitCheckoutBranch {
                pane,
                target,
                branch,
            } => {
                self.spawn_git_checkout(pane, target, branch);
            }
            DeleteAction::GitDeleteBranch {
                pane,
                target,
                branch,
                force,
            } => {
                let tx = self.event_tx.clone();
                let message = format!("Deleted branch '{branch}'");
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let result = git::delete_branch(&target, &branch, force).await;
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message,
                            result,
                        });
                    });
                }
            }
            DeleteAction::GitRemoveWorktree {
                pane,
                target,
                wt_path,
                force,
            } => {
                let tx = self.event_tx.clone();
                let message = format!("Removed worktree '{wt_path}'");
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let result = git::remove_worktree(&target, &wt_path, force).await;
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message,
                            result,
                        });
                    });
                }
            }
            DeleteAction::GitDeleteCheckpoint {
                pane,
                target,
                full_ref,
                name,
            } => {
                let tx = self.event_tx.clone();
                let message = format!("Deleted checkpoint '{name}'");
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let result = git::delete_checkpoint(&target, &full_ref).await;
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message,
                            result,
                        });
                    });
                }
            }
            DeleteAction::GitRestoreFileFromRef {
                pane,
                target,
                git_ref,
                rel_path,
            } => {
                let tx = self.event_tx.clone();
                let message = format!("Restored '{rel_path}' from '{git_ref}'");
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let result = git::restore_file_from_ref(&target, &git_ref, &rel_path).await;
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message,
                            result,
                        });
                    });
                }
            }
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
                if self.sftp.is_local_dual_pane() {
                    self.sftp.remote_marked.clear();
                }
                let _ = self.sftp.refresh_all_local();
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
                        for (path, _name) in entries {
                            client.remove(&path).await?;
                        }
                        Ok::<String, anyhow::Error>(format!("Deleted {count} remote item(s)"))
                    }
                    .await
                    .map_err(|e| e.to_string());
                    let _ = tx.send(client.tag(AppEvent::RemoteOpFinished { result }));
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
            DeleteAction::ProtectedMove {
                direction,
                items,
                preserve,
            } => {
                self.execute_transfer(direction, TransferOp::Move, items, preserve);
            }
            DeleteAction::QuitApp => {
                self.should_quit = true;
            }
        }
    }

    fn execute_input_action(&mut self, action: InputAction, value: String) {
        match action {
            InputAction::MkdirLocal(pane) => {
                let base_dir = match pane {
                    SftpPane::Local => self.sftp.local_dir.clone(),
                    SftpPane::Remote => self.sftp.right_local_dir.clone(),
                };
                match local::mkdir(&base_dir, &value) {
                    Ok(_) => {
                        let _ = self.sftp.refresh_all_local();
                        self.set_success(format!("Created local directory '{value}'"));
                    }
                    Err(err) => self.set_error(err.to_string()),
                }
            }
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
                    let _ = tx.send(client.tag(AppEvent::RemoteOpFinished { result }));
                });
            }
            InputAction::NewFileLocal(pane) => {
                let base_dir = match pane {
                    SftpPane::Local => self.sftp.local_dir.clone(),
                    SftpPane::Remote => self.sftp.right_local_dir.clone(),
                };
                match local::create_file(&base_dir, &value) {
                    Ok(_) => {
                        if value.starts_with('.') {
                            self.sftp.show_hidden = true;
                        }
                        let _ = self.sftp.refresh_all_local();
                        match pane {
                            SftpPane::Local => {
                                if let Some(idx) = self
                                    .sftp
                                    .visible_local_entries()
                                    .iter()
                                    .position(|e| e.name == value)
                                {
                                    self.sftp.local_selected = idx;
                                }
                            }
                            SftpPane::Remote => {
                                if let Some(idx) = self
                                    .sftp
                                    .visible_remote_entries()
                                    .iter()
                                    .position(|e| e.name == value)
                                {
                                    self.sftp.remote_selected = idx;
                                }
                            }
                        }
                        self.set_success(format!(
                            "Created local file '{value}' (press 'e' to edit)"
                        ));
                    }
                    Err(err) => self.set_error(err.to_string()),
                }
            }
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
                    let _ = tx.send(client.tag(AppEvent::RemoteOpFinished { result }));
                });
            }
            InputAction::RenameLocal { old_path } => match local::rename(&old_path, &value) {
                Ok(_) => {
                    let _ = self.sftp.refresh_all_local();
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
                    let _ = tx.send(client.tag(AppEvent::RemoteOpFinished { result }));
                });
            }
            InputAction::GoToLocalPath(pane) => {
                let current_dir = match pane {
                    SftpPane::Local => self.sftp.local_dir.clone(),
                    SftpPane::Remote => self.sftp.right_local_dir.clone(),
                };
                match local::resolve_dir(&current_dir, &value) {
                    Ok(dir) => {
                        let res = match pane {
                            SftpPane::Local => {
                                self.sftp.local_panelized = None;
                                self.sftp.local_dir = dir.clone();
                                self.sftp.local_filter.clear();
                                self.sftp.local_marked.clear();
                                self.sftp.local_selected = 0;
                                self.sftp.refresh_local()
                            }
                            SftpPane::Remote => {
                                self.sftp.remote_panelized = None;
                                self.sftp.right_local_dir = dir.clone();
                                self.sftp.remote_filter.clear();
                                self.sftp.remote_marked.clear();
                                self.sftp.remote_selected = 0;
                                self.sftp.refresh_right_local()
                            }
                        };
                        if let Err(err) = res {
                            self.set_error(err.to_string());
                        } else {
                            self.set_info(format!("Local dir: {}", dir.display()));
                        }
                    }
                    Err(err) => self.set_error(err.to_string()),
                }
            }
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
                            let _ = tx.send(client.tag(AppEvent::RemoteDirLoaded {
                                path: resolved,
                                result,
                            }));
                        }
                        Err(err) => {
                            let _ = tx.send(client.tag(AppEvent::RemoteDirLoaded {
                                path: current_dir,
                                result: Err(err.to_string()),
                            }));
                        }
                    }
                });
            }
            InputAction::ChmodLocal { path, name } => match parse_octal_mode(&value) {
                Ok(mode) => match local::chmod(&path, mode) {
                    Ok(()) => {
                        let _ = self.sftp.refresh_all_local();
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
                        let _ = tx.send(client.tag(AppEvent::RemoteOpFinished { result }));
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
            InputAction::SelectPattern => {
                let count = self.apply_pattern_selection(&value, true);
                if count == 0 {
                    self.set_info(format!("No entries matched '{value}'"));
                } else {
                    self.set_success(format!("Selected {count} entry(ies) matching '{value}'"));
                }
            }
            InputAction::UnselectPattern => {
                let count = self.apply_pattern_selection(&value, false);
                if count == 0 {
                    self.set_info(format!("No marked entries matched '{value}'"));
                } else {
                    self.set_info(format!("Unselected {count} entry(ies) matching '{value}'"));
                }
            }
            InputAction::GitCreateBranch {
                pane,
                target,
                start_point,
            } => {
                let name = value.trim().to_string();
                if name.is_empty() || name.contains(char::is_whitespace) {
                    self.set_error("Invalid branch name (must be non-empty without spaces)");
                    return;
                }
                let tx = self.event_tx.clone();
                let msg = format!("Created & checked out branch '{name}'");
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let result =
                            git::create_branch(&target, &name, start_point.as_deref()).await;
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message: msg,
                            result,
                        });
                    });
                }
            }
        }
    }

    fn apply_pattern_selection(&mut self, pattern: &str, select: bool) -> usize {
        let matched: Vec<String> = match self.sftp.active_pane {
            SftpPane::Local => self
                .sftp
                .visible_local_entries()
                .into_iter()
                .filter(|e| !e.is_parent && glob_match(pattern, &e.name))
                .map(|e| e.path.clone())
                .collect(),
            SftpPane::Remote => self
                .sftp
                .visible_remote_entries()
                .into_iter()
                .filter(|e| !e.is_parent && glob_match(pattern, &e.name))
                .map(|e| e.path.clone())
                .collect(),
        };
        let marked = match self.sftp.active_pane {
            SftpPane::Local => &mut self.sftp.local_marked,
            SftpPane::Remote => &mut self.sftp.remote_marked,
        };
        let mut changed = 0;
        for path in matched {
            if select {
                if marked.insert(path) {
                    changed += 1;
                }
            } else if marked.remove(&path) {
                changed += 1;
            }
        }
        changed
    }

    fn invert_active_selection(&mut self) {
        let visible: Vec<String> = match self.sftp.active_pane {
            SftpPane::Local => self
                .sftp
                .visible_local_entries()
                .into_iter()
                .filter(|e| !e.is_parent)
                .map(|e| e.path.clone())
                .collect(),
            SftpPane::Remote => self
                .sftp
                .visible_remote_entries()
                .into_iter()
                .filter(|e| !e.is_parent)
                .map(|e| e.path.clone())
                .collect(),
        };
        let marked = match self.sftp.active_pane {
            SftpPane::Local => &mut self.sftp.local_marked,
            SftpPane::Remote => &mut self.sftp.remote_marked,
        };
        for path in visible {
            if !marked.remove(&path) {
                marked.insert(path);
            }
        }
        let total = marked.len();
        self.set_info(format!("Inverted selection ({total} marked)"));
    }

    fn equalize_panes(&mut self) {
        if !self.sftp.is_dual_pane() {
            self.set_error("Open local dual-pane ('p') or connect SFTP first");
            return;
        }
        if self.sftp.is_local_dual_pane() {
            match self.sftp.active_pane {
                SftpPane::Local => {
                    let dir = self.sftp.local_dir.clone();
                    self.sftp.remote_panelized = None;
                    self.sftp.right_local_dir = dir.clone();
                    self.sftp.remote_filter.clear();
                    self.sftp.remote_marked.clear();
                    self.sftp.remote_selected = 0;
                    if let Err(err) = self.sftp.refresh_right_local() {
                        self.set_error(err.to_string());
                    } else {
                        self.set_info(format!("Right pane -> {}", dir.display()));
                    }
                }
                SftpPane::Remote => {
                    let dir = self.sftp.right_local_dir.clone();
                    self.sftp.local_panelized = None;
                    self.sftp.local_dir = dir.clone();
                    self.sftp.local_filter.clear();
                    self.sftp.local_marked.clear();
                    self.sftp.local_selected = 0;
                    if let Err(err) = self.sftp.refresh_local() {
                        self.set_error(err.to_string());
                    } else {
                        self.set_info(format!("Left pane -> {}", dir.display()));
                    }
                }
            }
            return;
        }

        // Remote SFTP connected: attempt to open the same path in the opposite pane.
        match self.sftp.active_pane {
            SftpPane::Local => {
                let target = self.sftp.local_dir.display().to_string();
                self.execute_input_action(InputAction::GoToRemotePath, target);
            }
            SftpPane::Remote => {
                let target = self.sftp.remote_dir.clone();
                if target.is_empty() {
                    return;
                }
                self.execute_input_action(InputAction::GoToLocalPath(SftpPane::Local), target);
            }
        }
    }

    fn swap_local_panes(&mut self) {
        if !self.sftp.is_local_dual_pane() {
            self.set_info("Swap panes (Ctrl+u) is available in local dual-pane ('p')");
            return;
        }
        std::mem::swap(&mut self.sftp.local_dir, &mut self.sftp.right_local_dir);
        std::mem::swap(&mut self.sftp.local_entries, &mut self.sftp.remote_entries);
        std::mem::swap(
            &mut self.sftp.local_selected,
            &mut self.sftp.remote_selected,
        );
        std::mem::swap(&mut self.sftp.local_filter, &mut self.sftp.remote_filter);
        std::mem::swap(&mut self.sftp.local_marked, &mut self.sftp.remote_marked);
        std::mem::swap(
            &mut self.sftp.local_dir_sizes,
            &mut self.sftp.remote_dir_sizes,
        );
        std::mem::swap(
            &mut self.sftp.local_panelized,
            &mut self.sftp.remote_panelized,
        );
        self.sftp.remote_dir = self.sftp.right_local_dir.display().to_string();
        self.set_info("Swapped left and right panes");
    }

    fn copy_selected_paths_to_clipboard(&mut self) {
        let marked = match self.sftp.active_pane {
            SftpPane::Local => self.sftp.marked_or_selected_local(),
            SftpPane::Remote => self.sftp.marked_or_selected_remote(),
        };
        let paths: Vec<String> = if !marked.is_empty() {
            marked.into_iter().map(|e| e.path).collect()
        } else {
            let dir = match self.sftp.active_pane {
                SftpPane::Local => self.sftp.local_dir.display().to_string(),
                SftpPane::Remote if self.sftp.is_local_dual_pane() => {
                    self.sftp.right_local_dir.display().to_string()
                }
                SftpPane::Remote => self.sftp.remote_dir.clone(),
            };
            if dir.is_empty() {
                self.set_info("No path to copy");
                return;
            }
            vec![dir]
        };
        let joined = paths.join("\n");
        crate::editor::write_system_clipboard(&joined);
        if paths.len() == 1 {
            self.set_success(format!("Copied path: {}", paths[0]));
        } else {
            self.set_success(format!("Copied {} paths to clipboard", paths.len()));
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
                Ok(_) if self.returns_after_ssh() => self.set_success(format!(
                    "Opened {} host(s) in tmux window '{window_name}'",
                    targets.len()
                )),
                Ok(_) => self.should_quit = true,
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
        if !snippet.kind.matches_host() {
            self.set_info(format!(
                "'{}' is a File action — press '!' in [2] Files (or edit Kind to Any/Host)",
                snippet.name
            ));
            return;
        }
        let targets = self.snippet_target_hosts();
        if targets.is_empty() {
            self.set_error("No target hosts available");
            return;
        }

        let protected: Vec<&str> = targets
            .iter()
            .filter(|h| self.is_protected_host(h))
            .map(|h| h.alias.as_str())
            .collect();
        // "All visible" follows the search box: easy to forget what it currently covers.
        let wide = self.snippet_scope == SnippetScope::AllVisible && targets.len() > 1;
        if protected.is_empty() && !wide && !snippet.confirm {
            self.run_snippet(snippet, targets);
            return;
        }

        let mut message = format!(
            "Run '{}' on {} host(s)?\n$ {}\n",
            snippet.name,
            targets.len(),
            snippet.command
        );
        if !protected.is_empty() {
            message.push_str(&format!(
                "⚠ Protected: {}\n",
                name_list(protected.iter().copied(), 8)
            ));
        }
        if protected.len() < targets.len() {
            let others: Vec<&str> = targets
                .iter()
                .map(|h| h.alias.as_str())
                .filter(|alias| !protected.contains(alias))
                .collect();
            message.push_str(&format!("Hosts: {}", name_list(others.iter().copied(), 8)));
        }
        self.modal = Modal::Confirm {
            title: "Run Snippet".to_string(),
            message,
            guard: ConfirmGuard::YOnly,
            action: DeleteAction::RunSnippet { snippet, targets },
        };
    }

    fn run_snippet(&mut self, snippet: Snippet, targets: Vec<SshHost>) {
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

    fn start_sync(&mut self, job: RsyncJob) {
        let link = if job.is_local() {
            SshLink::local()
        } else {
            SshLink::new(
                self.custom_config_arg.as_deref(),
                &job.ssh_target,
                self.host_key_policy(),
                self.control_masters.socket_for(&job.ssh_target),
            )
        };
        let id = self.next_sync;
        self.next_sync += 1;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        self.sync = Some(SyncState::new(id, job.clone(), stop));
        self.modal = Modal::SyncRun;
        let tx = self.event_tx.clone();
        tokio::spawn(sync_run::run(job, link, stopped, move |event| {
            let _ = tx.send(AppEvent::Sync { id, event });
        }));
    }

    pub fn sync_is_active(&self) -> bool {
        self.sync.as_ref().is_some_and(SyncState::is_active)
    }

    fn stop_sync(&mut self) {
        if let Some(sync) = self.sync.as_ref().filter(|s| s.is_active()) {
            sync.stop();
            self.set_info("Stopping the sync...");
        }
    }

    fn on_sync_event(&mut self, id: u64, event: SyncEvent) {
        let Some(sync) = self.sync.as_mut().filter(|s| s.id == id) else {
            return;
        };
        let changed = matches!(&event, SyncEvent::RunDone { counts, .. } if !counts.is_empty())
            || matches!(&event, SyncEvent::Ended(end) if *end != SyncEnd::Done);
        let host = sync.job.host_alias.clone();
        let is_local = sync.job.is_local();
        let writes = !sync.job.dry_run;
        sync.apply(event);

        let prefix = if is_local {
            "Local sync".to_string()
        } else {
            format!("Sync with {host}")
        };
        match sync.phase.clone() {
            SyncPhase::Ended(SyncEnd::Failed(reason)) => {
                self.set_error(format!("{prefix}: {reason}"));
            }
            SyncPhase::Retrying { reason, .. } => {
                self.set_error(format!("{prefix}: {reason}"));
            }
            SyncPhase::Ended(end) => {
                let what = match end {
                    SyncEnd::Stopped => "stopped",
                    _ if !writes => "compared, nothing was changed",
                    _ => "done",
                };
                self.set_success(format!("{prefix} {what}"));
                if !matches!(self.modal, Modal::SyncRun) {
                    self.sync = None;
                }
            }
            SyncPhase::Comparing | SyncPhase::Copying | SyncPhase::Watching => {}
        }

        if changed && writes {
            self.refresh_panes_after_sync(&host);
        }
    }

    /// Unlike a refresh the user asked for, says nothing and leaves them where they are.
    fn refresh_panes_after_sync(&mut self, host: &str) {
        let _ = self.sftp.refresh_all_local();
        let Some(client) = self.sftp.remote_client.clone() else {
            return;
        };
        if self.sftp.remote_alias.as_deref() != Some(host) || self.sftp.connection_lost() {
            return;
        }
        let path = self.sftp.remote_dir.clone();
        let show_hidden = self.sftp.show_hidden;
        let sort = self.sftp.sort;
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            if let Ok(entries) = client.list_dir(&path, show_hidden, sort).await {
                let _ = tx.send(client.tag(AppEvent::RemoteDirRefreshed { path, entries }));
            }
        });
    }

    fn handle_sync_run_key(&mut self, key: KeyEvent) {
        self.modal = Modal::SyncRun;
        let Some(sync) = &mut self.sync else {
            self.modal = Modal::None;
            return;
        };
        let last_page = self.ui_rects.sync_max_scroll;
        let first = sync.scroll.unwrap_or(last_page);
        let mut scroll_to = |line: usize| {
            sync.scroll = (line < last_page).then_some(line);
        };
        match key.code {
            KeyCode::Char('x') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.stop_sync();
            }
            KeyCode::Down | KeyCode::Char('j') => scroll_to(first + 1),
            KeyCode::Up | KeyCode::Char('k') => scroll_to(first.saturating_sub(1)),
            KeyCode::PageDown => scroll_to(first + 10),
            KeyCode::PageUp => scroll_to(first.saturating_sub(10)),
            KeyCode::Home => scroll_to(0),
            KeyCode::End => scroll_to(last_page),
            KeyCode::Enter if sync.offers_the_real_run() => {
                let job = RsyncJob {
                    dry_run: false,
                    ..sync.job.clone()
                };
                self.sync = None;
                self.modal = Modal::None;
                self.confirm_or_start_sync(job);
            }
            KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') => {
                self.modal = Modal::None;
                if sync.is_active() {
                    let sync_key = self
                        .settings
                        .keybindings
                        .label_for(ActionId::FilesRsyncSync);
                    self.set_info(format!(
                        "The sync goes on in the background ({sync_key} shows it, Ctrl+x stops it)"
                    ));
                } else {
                    self.sync = None;
                }
            }
            _ if self.settings.keybindings.lookup(ActionScope::Files, key)
                == Some(ActionId::FilesRsyncSync) =>
            {
                self.modal = Modal::None;
                if sync.is_active() {
                    let sync_key = self
                        .settings
                        .keybindings
                        .label_for(ActionId::FilesRsyncSync);
                    self.set_info(format!(
                        "The sync goes on in the background ({sync_key} shows it, Ctrl+x stops it)"
                    ));
                } else {
                    self.sync = None;
                }
            }
            _ => {}
        }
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
        let same_host = self.sftp.remote_alias.as_deref() == Some(alias);
        let lost = self.sftp.connection_lost();
        if same_host && self.sftp.remote_client.is_some() && !lost && control_path.is_none() {
            if let Some(path) = explicit_path.or(landing_dir) {
                self.load_remote_dir(path);
            } else {
                self.set_info(format!("Already connected to {alias}"));
            }
            return;
        }
        // Reconnecting brings back the directory that was open.
        let explicit_path = explicit_path.or_else(|| {
            (same_host && lost && !self.sftp.remote_dir.is_empty())
                .then(|| self.sftp.remote_dir.clone())
        });
        self.sftp.remote_client = None;
        if self.interrupted_by_quitting().is_none() {
            self.sftp.busy_label = None;
        }
        self.sftp.remote_alias = Some(alias.to_string());
        self.sftp.remote_target = Some(initial_target);
        self.sftp.remote_entries.clear();
        self.sftp.remote_marked.clear();
        self.sftp.remote_filter.clear();
        self.sftp.remote_dir.clear();
        self.sftp.connecting = true;
        self.sftp.used_while_connecting = false;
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
            let _ = tx.send(client.tag(AppEvent::RemoteDirLoaded { path, result }));
        });
    }

    fn trigger_remote_refresh(&mut self) {
        // The title already shows a lost connection: do not hide the message that led here.
        if self.sftp.remote_client.is_some()
            && !self.sftp.connection_lost()
            && !self.sftp.remote_dir.is_empty()
        {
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

    fn prepare_transfer(&mut self, op: TransferOp) -> Option<CopyOptionsState> {
        if self.sftp.remote_client.is_none() && !self.sftp.is_local_dual_pane() {
            self.set_error("Connect to a host ('f') or open local dual-pane ('p') first");
            return None;
        }
        if self.sftp.transfer_cancel.is_some() {
            self.set_info("A transfer is already in progress (Ctrl+x to cancel)");
            return None;
        }

        let preserve = self.settings.default_preserve_attrs();
        let verb = if op == TransferOp::Move {
            "move"
        } else {
            "copy"
        };
        if self.sftp.is_local_dual_pane() {
            let (direction, items, dest_dir) = match self.sftp.active_pane {
                SftpPane::Local => (
                    TransferDirection::LocalLeftToRight,
                    self.sftp.marked_or_selected_local(),
                    self.sftp.right_local_dir.clone(),
                ),
                SftpPane::Remote => (
                    TransferDirection::LocalRightToLeft,
                    self.sftp.marked_or_selected_remote(),
                    self.sftp.local_dir.clone(),
                ),
            };
            if items.is_empty() {
                return None;
            }
            if let Ok(dest_canon) = std::fs::canonicalize(&dest_dir) {
                for item in &items {
                    let src = PathBuf::from(&item.path);
                    if let Some(parent) = src.parent()
                        && std::fs::canonicalize(parent).ok().as_ref() == Some(&dest_canon)
                    {
                        self.set_error("Source and destination are the same directory");
                        return None;
                    }
                    if item.is_dir
                        && let Ok(src_canon) = std::fs::canonicalize(&src)
                        && dest_canon.starts_with(&src_canon)
                    {
                        self.set_error(format!(
                            "Cannot {verb} directory '{}' into itself",
                            item.name
                        ));
                        return None;
                    }
                }
            }
            let conflicts: Vec<String> = items
                .iter()
                .filter(|e| dest_dir.join(&e.name).exists())
                .map(|e| e.name.clone())
                .collect();
            return Some(CopyOptionsState {
                direction,
                op,
                items,
                conflicts,
                destination_label: dest_dir.display().to_string(),
                protected_alias: None,
                preserve,
            });
        }

        match self.sftp.active_pane {
            SftpPane::Local => {
                let items = self.sftp.marked_or_selected_local();
                if items.is_empty() {
                    return None;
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
                let destination_label = format!(
                    "{}:{}",
                    self.sftp.remote_alias.as_deref().unwrap_or("remote"),
                    self.sftp.remote_dir
                );
                let protected_alias = self.sftp.remote_alias.clone().filter(|_| is_prod);
                Some(CopyOptionsState {
                    direction: TransferDirection::Upload,
                    op,
                    items,
                    conflicts,
                    destination_label,
                    protected_alias,
                    preserve,
                })
            }
            SftpPane::Remote => {
                let items = self.sftp.marked_or_selected_remote();
                if items.is_empty() {
                    return None;
                }
                let conflicts: Vec<String> = items
                    .iter()
                    .filter(|e| self.sftp.local_dir.join(&e.name).exists())
                    .map(|e| e.name.clone())
                    .collect();
                let is_prod = self.is_sftp_remote_prod();
                let protected_alias = if op == TransferOp::Move && is_prod {
                    self.sftp.remote_alias.clone()
                } else {
                    None
                };
                Some(CopyOptionsState {
                    direction: TransferDirection::Download,
                    op,
                    items,
                    conflicts,
                    destination_label: self.sftp.local_dir.display().to_string(),
                    protected_alias,
                    preserve,
                })
            }
        }
    }

    fn confirm_protected_remote_move(
        &mut self,
        alias: &str,
        direction: TransferDirection,
        items: Vec<FileEntry>,
        preserve: PreserveAttrs,
    ) {
        let what = match items.as_slice() {
            [item] => format!("'{}'", item.name),
            _ => format!("{} item(s)", items.len()),
        };
        self.modal = Modal::Confirm {
            title: "⚠ Protected Host — Move from Remote".to_string(),
            message: format!(
                "⚠ '{alias}' is a protected host.\nMoving {what} will download it and DELETE the remote source."
            ),
            guard: ConfirmGuard::type_alias(alias),
            action: DeleteAction::ProtectedMove {
                direction,
                items,
                preserve,
            },
        };
    }

    #[allow(clippy::too_many_arguments)]
    fn start_or_guard_transfer(
        &mut self,
        direction: TransferDirection,
        op: TransferOp,
        items: Vec<FileEntry>,
        destination_label: String,
        conflicts: Vec<String>,
        protected_alias: Option<String>,
        preserve: PreserveAttrs,
    ) {
        let is_prod = protected_alias.is_some();
        if !conflicts.is_empty() && self.settings.must_confirm_overwrite(is_prod) {
            self.modal = Modal::OverwriteGuard(OverwriteGuardState {
                direction,
                op,
                items,
                conflicts,
                destination_label,
                protected_alias,
                typed: String::new(),
                preserve,
            });
            return;
        }
        if op == TransferOp::Move
            && direction == TransferDirection::Download
            && let Some(alias) = protected_alias
        {
            self.confirm_protected_remote_move(&alias, direction, items, preserve);
            return;
        }
        self.execute_transfer(direction, op, items, preserve);
    }

    fn trigger_transfer(&mut self) {
        let Some(state) = self.prepare_transfer(TransferOp::Copy) else {
            return;
        };
        self.start_or_guard_transfer(
            state.direction,
            state.op,
            state.items,
            state.destination_label,
            state.conflicts,
            state.protected_alias,
            state.preserve,
        );
    }

    fn trigger_transfer_with_options(&mut self) {
        let Some(state) = self.prepare_transfer(TransferOp::Copy) else {
            return;
        };
        self.modal = Modal::CopyOptions(state);
    }

    fn trigger_move(&mut self) {
        let Some(state) = self.prepare_transfer(TransferOp::Move) else {
            return;
        };
        self.start_or_guard_transfer(
            state.direction,
            state.op,
            state.items,
            state.destination_label,
            state.conflicts,
            state.protected_alias,
            state.preserve,
        );
    }

    fn execute_transfer(
        &mut self,
        direction: TransferDirection,
        op: TransferOp,
        items: Vec<FileEntry>,
        preserve: PreserveAttrs,
    ) {
        if items.is_empty() {
            return;
        }
        self.sftp.transfer_op = op;
        if direction.is_local() {
            let dest_dir = match direction {
                TransferDirection::LocalLeftToRight => self.sftp.right_local_dir.clone(),
                TransferDirection::LocalRightToLeft => self.sftp.local_dir.clone(),
                _ => unreachable!(),
            };
            let destination = dest_dir.display().to_string();
            let item_count = items.len();
            let (doing, done) = match op {
                TransferOp::Copy => ("Copying", "Copied"),
                TransferOp::Move => ("Moving", "Moved"),
            };
            self.sftp.transfer_destination = destination.clone();
            self.sftp.busy_label = Some(format!("{doing} {item_count} item(s)..."));
            self.set_info(format!("{doing} {item_count} item(s) -> {destination}"));

            let cancel = Arc::new(AtomicBool::new(false));
            self.sftp.transfer_cancel = Some(Arc::clone(&cancel));
            let tx = self.event_tx.clone();
            let progress_tx = tx.clone();
            tokio::task::spawn_blocking(move || {
                let res = match op {
                    TransferOp::Copy => local::copy_items(
                        &items,
                        &dest_dir,
                        direction,
                        preserve,
                        &cancel,
                        move |prog| {
                            let _ = progress_tx.send(AppEvent::TransferProgress(prog));
                        },
                    ),
                    TransferOp::Move => local::move_items(
                        &items,
                        &dest_dir,
                        direction,
                        preserve,
                        &cancel,
                        move |prog| {
                            let _ = progress_tx.send(AppEvent::TransferProgress(prog));
                        },
                    ),
                };
                let what = match items.as_slice() {
                    [item] => format!("'{}'", item.name),
                    _ => format!("{item_count} items"),
                };
                let result = res
                    .map(|loops| format!("{done} {what} -> {destination}{}", loops_note(&loops)))
                    .map_err(|e| e.to_string());
                let _ = tx.send(AppEvent::TransferFinished {
                    connection: 0,
                    alias: "local".to_string(),
                    direction,
                    result,
                });
            });
            return;
        }

        let Some(client) = self.sftp.remote_client.clone() else {
            self.set_error("Connect to a host first (Hosts tab -> press 'f')");
            return;
        };

        let connection = client.id;
        let alias = self.sftp.remote_alias.clone().unwrap_or_default();
        let (local_dir, remote_dir) = (self.sftp.local_dir.clone(), self.sftp.remote_dir.clone());
        let (doing, done, destination) = match (direction, op) {
            (TransferDirection::Upload, TransferOp::Copy) => {
                self.sftp.transfer_destination = format!("{alias}:{remote_dir}");
                ("Uploading", "Uploaded", remote_dir.clone())
            }
            (TransferDirection::Upload, TransferOp::Move) => {
                self.sftp.transfer_destination = format!("{alias}:{remote_dir}");
                ("Moving", "Moved", remote_dir.clone())
            }
            (TransferDirection::Download, TransferOp::Copy) => {
                self.sftp.transfer_destination = local_dir.display().to_string();
                ("Downloading", "Downloaded", local_dir.display().to_string())
            }
            (TransferDirection::Download, TransferOp::Move) => {
                self.sftp.transfer_destination = local_dir.display().to_string();
                ("Moving", "Moved", local_dir.display().to_string())
            }
            (TransferDirection::LocalLeftToRight | TransferDirection::LocalRightToLeft, _) => {
                unreachable!()
            }
        };
        let item_count = items.len();
        self.sftp.busy_label = Some(format!("{doing} {item_count} item(s)..."));
        self.set_info(format!("{doing} {item_count} item(s) -> {destination}"));

        let cancel = Arc::new(AtomicBool::new(false));
        self.sftp.transfer_cancel = Some(Arc::clone(&cancel));
        let tx = self.event_tx.clone();
        let progress_tx = tx.clone();
        let cancel_for_delete = Arc::clone(&cancel);
        let batch = TransferBatch::new(direction, cancel, move |progress| {
            let _ = progress_tx.send(AppEvent::TransferProgress(progress));
        })
        .with_preserve(preserve);
        tokio::spawn(async move {
            let skipped = match direction {
                TransferDirection::Upload => client.upload(&items, &remote_dir, &batch).await,
                TransferDirection::Download => client.download(&items, &local_dir, &batch).await,
                TransferDirection::LocalLeftToRight | TransferDirection::LocalRightToLeft => {
                    unreachable!()
                }
            };
            let what = match items.as_slice() {
                [item] => format!("'{}'", item.name),
                _ => format!("{item_count} items"),
            };
            let result = match skipped {
                Ok(loops) if op == TransferOp::Move => {
                    if !loops.is_empty() || cancel_for_delete.load(Ordering::Relaxed) {
                        Ok(format!(
                            "Copied {what} -> {destination} (kept source: {})",
                            if !loops.is_empty() {
                                "symlink loops skipped"
                            } else {
                                "cancelled"
                            }
                        ))
                    } else {
                        let mut del_err: Option<String> = None;
                        for item in &items {
                            let r = match direction {
                                TransferDirection::Upload => {
                                    let p = PathBuf::from(&item.path);
                                    let is_real_dir = std::fs::symlink_metadata(&p)
                                        .map(|m| m.is_dir() && !m.file_type().is_symlink())
                                        .unwrap_or(item.is_dir);
                                    local::remove(&p, is_real_dir).map_err(|e| e.to_string())
                                }
                                TransferDirection::Download => {
                                    client.remove(&item.path).await.map_err(|e| e.to_string())
                                }
                                _ => Ok(()),
                            };
                            if let Err(err) = r {
                                del_err = Some(err);
                                break;
                            }
                        }
                        match del_err {
                            None => Ok(format!("{done} {what} -> {destination}")),
                            Some(err) => {
                                Err(format!("Copied {what}, but failed to remove source: {err}"))
                            }
                        }
                    }
                }
                Ok(loops) => Ok(format!(
                    "{done} {what} -> {destination}{}",
                    loops_note(&loops)
                )),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(AppEvent::TransferFinished {
                connection,
                alias,
                direction,
                result,
            });
        });
    }

    fn trigger_preview_selected(&mut self) {
        if self.sftp.active_pane == SftpPane::Local || self.sftp.is_local_dual_pane() {
            let entry = match self.sftp.active_pane {
                SftpPane::Local => self.sftp.selected_local().cloned(),
                SftpPane::Remote => self.sftp.selected_remote().cloned(),
            };
            let Some(entry) = entry else {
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
            return;
        }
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
            let _ = tx.send(client.tag(AppEvent::PreviewLoaded { result }));
        });
    }

    fn trigger_dir_size(&mut self) {
        self.trigger_dir_size_internal(false);
    }

    fn toggle_whale_mode(&mut self) {
        self.sftp.whale_mode = !self.sftp.whale_mode;
        if self.sftp.whale_mode {
            self.sftp.sort = SftpSort::SizeDesc;
            self.sftp.apply_sort();
            self.trigger_dir_size_internal(true);
            self.set_info("Whale Spotting ON (Usage bars + Size ↓ — Ctrl+x cancels du)");
        } else {
            self.sftp.apply_sort();
            self.set_info("Whale Spotting OFF");
        }
    }

    fn trigger_quit_cd(&mut self) {
        let dir = if self.sftp.active_pane == SftpPane::Remote && self.sftp.is_local_dual_pane() {
            self.sftp.right_local_dir.clone()
        } else {
            self.sftp.local_dir.clone()
        };
        self.exit_cd_dir = Some(dir);
        self.quit_unless_busy();
    }

    fn toggle_stage_active(&mut self) {
        let is_remote_pane =
            self.sftp.active_pane == SftpPane::Remote && !self.sftp.is_local_dual_pane();
        let targets = match self.sftp.active_pane {
            SftpPane::Local => self.sftp.marked_or_selected_local(),
            SftpPane::Remote => self.sftp.marked_or_selected_remote(),
        };
        if targets.is_empty() {
            self.set_info("Select an entry to stage");
            return;
        }
        let (added, removed) = self.sftp.toggle_stage_entries(is_remote_pane, targets);
        let total = if is_remote_pane {
            self.sftp.remote_staged.len()
        } else {
            self.sftp.local_staged.len()
        };
        if added > 0 {
            self.set_success(format!(
                "Staged {added} item(s) ({total} total — Ctrl+t to open Staging Area)"
            ));
        } else if removed > 0 {
            self.set_info(format!("Unstaged {removed} item(s) ({total} remaining)"));
        }
    }

    fn open_staging_modal(&mut self) {
        let is_remote = self.sftp.has_remote()
            && self.sftp.active_pane == SftpPane::Remote
            && (!self.sftp.remote_staged.is_empty() || self.sftp.local_staged.is_empty());
        self.modal = Modal::Staging(StagingModalState {
            is_remote,
            selected: 0,
        });
    }

    fn transfer_staged(&mut self, from_remote: bool, op: TransferOp) {
        let items = if from_remote {
            self.sftp.remote_staged.clone()
        } else {
            self.sftp.local_staged.clone()
        };
        if items.is_empty() {
            self.set_info("Staging Area is empty");
            return;
        }
        if !self.sftp.is_dual_pane() {
            self.set_error("Open local dual-pane ('p') or connect SFTP to transfer staged items");
            return;
        }
        let Some(state) = self.prepare_transfer_for_items(op, from_remote, items) else {
            return;
        };
        self.start_or_guard_transfer(
            state.direction,
            state.op,
            state.items,
            state.destination_label,
            state.conflicts,
            state.protected_alias,
            state.preserve,
        );
    }

    fn delete_staged(&mut self, from_remote: bool) {
        let targets = if from_remote {
            self.sftp.remote_staged.clone()
        } else {
            self.sftp.local_staged.clone()
        };
        if targets.is_empty() {
            self.set_info("Staging Area is empty");
            return;
        }
        if !from_remote {
            self.modal = Modal::Confirm {
                title: "Delete Staged Local Items".to_string(),
                message: deletion_question("staged local", &targets),
                guard: ConfirmGuard::YOnly,
                action: DeleteAction::LocalEntries {
                    entries: targets
                        .into_iter()
                        .map(|e| (PathBuf::from(e.path), e.name, e.is_dir))
                        .collect(),
                },
            };
        } else {
            let alias = self.sftp.remote_alias.clone().unwrap_or_default();
            let question = deletion_question("staged remote", &targets);
            let protected = self.is_protected_alias(&alias);
            self.modal = Modal::Confirm {
                title: if protected {
                    "⚠ Protected Host — Delete Staged Remote".to_string()
                } else {
                    "Delete Staged Remote Items".to_string()
                },
                message: if protected {
                    format!("⚠ '{alias}' is a protected host.\n{question}")
                } else {
                    question
                },
                guard: self.guard_for_host(&alias),
                action: DeleteAction::RemoteEntries {
                    entries: targets.into_iter().map(|e| (e.path, e.name)).collect(),
                },
            };
        }
    }

    fn open_file_action_picker_from_pane(&mut self) {
        let is_remote = self.sftp.has_remote() && self.sftp.active_pane == SftpPane::Remote;
        let (dir, other_dir, entries, host_alias, ssh_target) = if is_remote {
            let entries = self.sftp.marked_or_selected_remote();
            (
                self.sftp.remote_dir.clone(),
                Some(self.sftp.local_dir.to_string_lossy().into_owned()),
                entries,
                self.sftp.remote_alias.clone(),
                self.sftp.remote_target.clone(),
            )
        } else if self.sftp.is_local_dual_pane() && self.sftp.active_pane == SftpPane::Remote {
            let entries = self.sftp.marked_or_selected_remote();
            (
                self.sftp.right_local_dir.to_string_lossy().into_owned(),
                Some(self.sftp.local_dir.to_string_lossy().into_owned()),
                entries,
                None,
                None,
            )
        } else {
            let entries = self.sftp.marked_or_selected_local();
            let other = if self.sftp.is_local_dual_pane() {
                Some(self.sftp.right_local_dir.to_string_lossy().into_owned())
            } else if self.sftp.has_remote() {
                Some(self.sftp.remote_dir.clone())
            } else {
                None
            };
            (
                self.sftp.local_dir.to_string_lossy().into_owned(),
                other,
                entries,
                None,
                None,
            )
        };

        let (primary_path, primary_name, files) = if let Some(first) = entries.first() {
            let files = entries.iter().map(|e| e.path.clone()).collect();
            (first.path.clone(), first.name.clone(), files)
        } else {
            let name = dir
                .rsplit('/')
                .find(|s| !s.is_empty())
                .unwrap_or(".")
                .to_string();
            (dir.clone(), name, vec![dir.clone()])
        };

        let ctx = FileActionContext {
            is_remote,
            host_alias,
            ssh_target,
            dir,
            other_dir,
            primary_path,
            primary_name,
            files,
        };
        self.modal = Modal::FileActionPicker(FileActionPickerState {
            ctx,
            query: String::new(),
            selected: 0,
            show_all_ext: false,
        });
    }

    fn open_file_action_picker_from_staged(&mut self, is_remote: bool) {
        let items = if is_remote {
            self.sftp.remote_staged.clone()
        } else {
            self.sftp.local_staged.clone()
        };
        if items.is_empty() {
            self.set_info("Staging Area is empty");
            return;
        }
        let first = &items[0];
        let (dir, other_dir, host_alias, ssh_target) = if is_remote {
            (
                self.sftp.remote_dir.clone(),
                Some(self.sftp.local_dir.to_string_lossy().into_owned()),
                self.sftp.remote_alias.clone(),
                self.sftp.remote_target.clone(),
            )
        } else {
            let other = if self.sftp.is_local_dual_pane() {
                Some(self.sftp.right_local_dir.to_string_lossy().into_owned())
            } else if self.sftp.has_remote() {
                Some(self.sftp.remote_dir.clone())
            } else {
                None
            };
            (
                self.sftp.local_dir.to_string_lossy().into_owned(),
                other,
                None,
                None,
            )
        };
        let ctx = FileActionContext {
            is_remote,
            host_alias,
            ssh_target,
            dir,
            other_dir,
            primary_path: first.path.clone(),
            primary_name: first.name.clone(),
            files: items.into_iter().map(|e| e.path).collect(),
        };
        self.modal = Modal::FileActionPicker(FileActionPickerState {
            ctx,
            query: String::new(),
            selected: 0,
            show_all_ext: false,
        });
    }

    fn confirm_or_run_file_action(
        &mut self,
        name: String,
        command: String,
        ctx: FileActionContext,
        require_confirm: bool,
    ) {
        let protected_alias = if ctx.is_remote {
            ctx.host_alias
                .as_deref()
                .filter(|a| self.is_protected_alias(a))
                .map(ToString::to_string)
        } else {
            None
        };
        if protected_alias.is_none() && !require_confirm {
            self.execute_file_action(name, command, ctx);
            return;
        }
        let scope = if let Some(alias) = &protected_alias {
            format!("⚠ PROTECTED host '{alias}'")
        } else if ctx.is_remote {
            format!(
                "remote host '{}'",
                ctx.host_alias.as_deref().unwrap_or("remote")
            )
        } else {
            "local shell".to_string()
        };
        let guard = match &protected_alias {
            Some(alias) => ConfirmGuard::type_alias(alias),
            None => ConfirmGuard::YOnly,
        };
        let title = if protected_alias.is_some() {
            format!("⚠ Protected Host — Run '{name}'")
        } else {
            format!("Confirm Action — {name}")
        };
        self.modal = Modal::Confirm {
            title,
            message: format!("Run on {scope} in {}?\n$ {command}", ctx.dir),
            guard,
            action: DeleteAction::RunFileAction { name, command, ctx },
        };
    }

    fn execute_file_action(&mut self, name: String, command: String, ctx: FileActionContext) {
        self.snippet_run_id += 1;
        let run_id = self.snippet_run_id;
        let scope_label = if ctx.is_remote {
            format!("Remote: {}", ctx.host_alias.as_deref().unwrap_or("remote"))
        } else {
            "Local".to_string()
        };
        self.modal = Modal::ActionOutput(ActionOutputState {
            run_id,
            name: name.clone(),
            scope_label,
            command: command.clone(),
            status: SnippetExecStatus::Running,
            scroll: 0,
        });
        self.set_info(format!("Running '{name}'…"));

        let tx = self.event_tx.clone();
        if ctx.is_remote {
            let Some(target) = ctx.ssh_target.clone() else {
                let _ = tx.send(AppEvent::FileActionFinished {
                    run_id,
                    is_remote: true,
                    status: SnippetExecStatus::Error {
                        duration_ms: 0,
                        message: "No active remote SSH target".to_string(),
                    },
                });
                return;
            };
            let cfg = self.custom_config_arg.clone();
            let hk = self.host_key_policy();
            let ctrl = self
                .control_masters
                .socket_for(&target)
                .map(Path::to_path_buf);
            let dir = ctx.dir.clone();
            tokio::spawn(async move {
                let status = snippets::run_remote_file_action(
                    cfg.as_deref(),
                    &target,
                    ctrl.as_deref(),
                    hk,
                    &dir,
                    &command,
                )
                .await;
                let _ = tx.send(AppEvent::FileActionFinished {
                    run_id,
                    is_remote: true,
                    status,
                });
            });
        } else {
            let dir = ctx.dir.clone();
            tokio::spawn(async move {
                let status = snippets::run_local_file_action(&dir, &command).await;
                let _ = tx.send(AppEvent::FileActionFinished {
                    run_id,
                    is_remote: false,
                    status,
                });
            });
        }
    }

    fn git_target_for_pane(&self, pane: SftpPane) -> Option<GitTarget> {
        match pane {
            SftpPane::Local => Some(GitTarget::Local {
                dir: self.sftp.local_dir.to_string_lossy().into_owned(),
            }),
            SftpPane::Remote if self.sftp.is_local_dual_pane() => Some(GitTarget::Local {
                dir: self.sftp.right_local_dir.to_string_lossy().into_owned(),
            }),
            SftpPane::Remote => {
                if self.sftp.remote_client.is_none() || self.sftp.remote_dir.is_empty() {
                    return None;
                }
                let alias = self
                    .sftp
                    .remote_alias
                    .clone()
                    .unwrap_or_else(|| "remote".to_string());
                let ssh_target = self
                    .sftp
                    .remote_target
                    .clone()
                    .unwrap_or_else(|| self.resolve_ssh_target(&alias));
                let control_path = self
                    .control_masters
                    .socket_for(&ssh_target)
                    .map(Path::to_path_buf);
                Some(GitTarget::Remote {
                    alias,
                    ssh_target,
                    config_path: self.custom_config_arg.clone(),
                    control_path,
                    host_key_policy: self.host_key_policy(),
                    dir: self.sftp.remote_dir.clone(),
                })
            }
        }
    }

    pub fn ensure_git_radar_current(&mut self) {
        let local_dir = self.sftp.local_dir.to_string_lossy().into_owned();
        if self.sftp.local_git_dir.as_deref() != Some(local_dir.as_str()) {
            self.refresh_git_radar(SftpPane::Local);
        }
        if self.sftp.is_local_dual_pane() {
            let right_dir = self.sftp.right_local_dir.to_string_lossy().into_owned();
            if self.sftp.remote_git_dir.as_deref() != Some(right_dir.as_str()) {
                self.refresh_git_radar(SftpPane::Remote);
            }
        } else if self.sftp.remote_client.is_some() && !self.sftp.remote_dir.is_empty() {
            let rdir = self.sftp.remote_dir.clone();
            if self.sftp.remote_git_dir.as_deref() != Some(rdir.as_str()) {
                self.refresh_git_radar(SftpPane::Remote);
            }
        } else if self.sftp.remote_git.is_some() || self.sftp.remote_git_dir.is_some() {
            self.sftp.remote_git = None;
            self.sftp.remote_git_dir = None;
        }
    }

    pub fn refresh_git_radar(&mut self, pane: SftpPane) {
        let Some(target) = self.git_target_for_pane(pane) else {
            if pane == SftpPane::Remote {
                self.sftp.remote_git = None;
                self.sftp.remote_git_dir = None;
            }
            return;
        };
        let dir = target.dir().to_string();
        match pane {
            SftpPane::Local => self.sftp.local_git_dir = Some(dir.clone()),
            SftpPane::Remote => self.sftp.remote_git_dir = Some(dir.clone()),
        }
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let radar = git::fetch_git_radar(&target).await;
                let _ = tx.send(AppEvent::GitRadarLoaded { pane, dir, radar });
            });
        }
    }

    fn active_git_radar(&self) -> Option<&GitRadar> {
        match self.sftp.active_pane {
            SftpPane::Local => self.sftp.local_git.as_ref(),
            SftpPane::Remote => self.sftp.remote_git.as_ref(),
        }
    }

    fn open_git_tower(&mut self) {
        let pane = self.sftp.active_pane;
        let Some(target) = self.git_target_for_pane(pane) else {
            self.set_error("No active directory for Git Control Tower");
            return;
        };
        let Some(radar) = self.active_git_radar().cloned() else {
            self.refresh_git_radar(pane);
            self.set_info("Not inside a Git repository (refreshing status…)");
            return;
        };
        self.modal = Modal::GitTower(Box::new(GitTowerState {
            pane,
            target,
            radar,
            bundle: GitTowerBundle::default(),
            tab: GitTowerTab::Graph,
            focus: GitTowerFocus::Left,
            selected: 0,
            file_selected: 0,
            filter: String::new(),
            filter_active: false,
            graph_all_branches: true,
            base_ref: None,
            ref_diff: GitRefDiffSummary::default(),
            diff_request_id: 0,
            loading: true,
        }));
        self.refresh_git_radar(pane);
        self.refresh_git_tower_bundle();
    }

    fn refresh_git_tower_bundle(&mut self) {
        let (pane, target, all_branches) = match &self.modal {
            Modal::GitTower(t) => (t.pane, t.target.clone(), t.graph_all_branches),
            _ => return,
        };
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let result = git::fetch_tower_bundle(&target, all_branches).await;
                let _ = tx.send(AppEvent::GitTowerBundleLoaded { pane, result });
            });
        }
    }

    fn trigger_git_tower_ref_diff(&mut self) {
        let (target, left_ref, right_ref, label, is_single_commit, req_id) = match &mut self.modal {
            Modal::GitTower(t) => {
                if t.tab == GitTowerTab::Dirty {
                    return;
                }
                let Some((left_ref, right_ref, label, is_single_commit)) = t.comparison_spec()
                else {
                    t.ref_diff = GitRefDiffSummary::default();
                    return;
                };
                t.diff_request_id += 1;
                let req_id = t.diff_request_id;
                t.ref_diff = GitRefDiffSummary {
                    label: label.clone(),
                    left_ref: left_ref.clone(),
                    right_ref: right_ref.clone(),
                    files: Vec::new(),
                    commit_meta: None,
                    mini_graph: Vec::new(),
                    loading: true,
                    error: None,
                };
                t.file_selected = 0;
                (
                    t.target.clone(),
                    left_ref,
                    right_ref,
                    label,
                    is_single_commit,
                    req_id,
                )
            }
            _ => return,
        };
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let result =
                    git::fetch_ref_changes(&target, &left_ref, &right_ref, is_single_commit).await;
                let _ = tx.send(AppEvent::GitRefChangesLoaded {
                    request_id: req_id,
                    label,
                    right_ref,
                    result,
                });
            });
        }
    }

    fn launch_git_refs_diff(
        &mut self,
        target: GitTarget,
        left_ref: String,
        right_ref: String,
        rel_path: String,
    ) {
        self.sftp.busy_label = Some(format!("Git diff {left_ref}..{right_ref}: {rel_path}…"));
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let result = async {
                    let left = git::read_file_at_ref(&target, &left_ref, &rel_path).await?;
                    let right = git::read_file_at_ref(&target, &right_ref, &rel_path).await?;
                    Ok(FileDiffState::from_texts(
                        format!("{left_ref}:{rel_path}"),
                        format!("{right_ref}:{rel_path}"),
                        &left,
                        &right,
                    ))
                }
                .await;
                let _ = tx.send(AppEvent::GitDiffLoaded { result });
            });
        }
    }

    fn spawn_git_checkout(&mut self, pane: SftpPane, target: GitTarget, branch: String) {
        let tx = self.event_tx.clone();
        let message = format!("Checked out branch '{branch}'");
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let result = git::checkout_branch(&target, &branch).await;
                let _ = tx.send(AppEvent::GitActionFinished {
                    pane,
                    message,
                    result,
                });
            });
        }
    }

    fn spawn_git_create_checkpoint(&mut self, pane: SftpPane, target: GitTarget, label: String) {
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                match git::create_checkpoint(&target, &label).await {
                    Ok(cp_name) => {
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message: format!("Saved checkpoint '{cp_name}' (see [4] Tags/CP)"),
                            result: Ok(()),
                        });
                    }
                    Err(err) => {
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message: String::new(),
                            result: Err(err),
                        });
                    }
                }
            });
        }
    }

    fn jump_to_worktree(
        &mut self,
        pane: SftpPane,
        is_remote: bool,
        wt_path: String,
        branch: String,
    ) {
        if is_remote {
            self.load_remote_dir(wt_path);
            self.set_success(format!("Opened remote worktree ({branch})"));
            return;
        }
        let target_dir = PathBuf::from(&wt_path);
        if !target_dir.is_dir() {
            self.set_error(format!("Worktree path not found: {wt_path}"));
            return;
        }
        if pane == SftpPane::Remote && self.sftp.is_local_dual_pane() {
            self.sftp.right_local_dir = target_dir;
            self.sftp.remote_panelized = None;
            self.sftp.remote_filter.clear();
            self.sftp.remote_selected = 0;
            if let Err(err) = self.sftp.refresh_right_local() {
                self.set_error(err.to_string());
            } else {
                self.refresh_git_radar(SftpPane::Remote);
                self.set_success(format!("Jumped right pane to worktree ({branch})"));
            }
        } else {
            self.sftp.local_dir = target_dir;
            self.sftp.local_panelized = None;
            self.sftp.local_filter.clear();
            self.sftp.local_selected = 0;
            if let Err(err) = self.sftp.refresh_local() {
                self.set_error(err.to_string());
            } else {
                self.refresh_git_radar(SftpPane::Local);
                self.set_success(format!("Jumped to worktree ({branch})"));
            }
        }
    }

    fn open_worktree_dual_pane(&mut self, is_remote: bool, wt_path: String, branch: String) {
        if is_remote {
            self.load_remote_dir(wt_path);
            self.set_success(format!("Opened remote worktree ({branch}) in right pane"));
            return;
        }
        if self.sftp.has_remote() {
            self.set_error("Disconnect SFTP ('x') to compare two local worktrees side-by-side");
            return;
        }
        let target_dir = PathBuf::from(&wt_path);
        if !target_dir.is_dir() {
            self.set_error(format!("Worktree path not found: {wt_path}"));
            return;
        }
        if !self.sftp.local_dual_pane {
            let _ = self.sftp.enable_local_dual_pane();
        }
        self.sftp.right_local_dir = target_dir;
        self.sftp.remote_panelized = None;
        self.sftp.remote_filter.clear();
        self.sftp.remote_selected = 0;
        self.sftp.diff_mode = true;
        if let Err(err) = self.sftp.refresh_right_local() {
            self.set_error(err.to_string());
        } else {
            self.refresh_git_radar(SftpPane::Remote);
            self.set_success(format!(
                "Opened worktree ({branch}) in Dual-Pane Diff — press F to compare files"
            ));
        }
    }

    fn panelize_git_ref_changes(
        &mut self,
        pane: SftpPane,
        repo_root: &str,
        diff: &GitRefDiffSummary,
    ) {
        if diff.files.is_empty() {
            self.set_info("No changed files to panelize");
            return;
        }
        let root = repo_root.trim_end_matches('/');
        let entries: Vec<FileEntry> = diff
            .files
            .iter()
            .map(|f| {
                let abs = format!("{root}/{}", f.rel_path.trim_start_matches('/'));
                let p = Path::new(&abs);
                let size = p.metadata().map(|m| m.len()).unwrap_or(0);
                let is_dir = p.is_dir();
                FileEntry {
                    name: f.rel_path.clone(),
                    path: abs,
                    is_dir,
                    is_symlink: false,
                    is_parent: false,
                    size,
                    modified: None,
                    mode: 0o644,
                    permissions: f.status.to_string(),
                }
            })
            .collect();
        let count = entries.len();
        let view = PanelizedView {
            label: format!("git {}", diff.label),
            entries,
            truncated: false,
        };
        match pane {
            SftpPane::Local => {
                self.sftp.local_panelized = Some(view);
                self.sftp.local_filter.clear();
                self.sftp.local_selected = 0;
            }
            SftpPane::Remote => {
                self.sftp.remote_panelized = Some(view);
                self.sftp.remote_filter.clear();
                self.sftp.remote_selected = 0;
            }
        }
        self.set_success(format!(
            "Panelized {count} changed file(s) from {}",
            diff.label
        ));
    }

    fn try_trigger_git_head_diff_for_selected(&mut self) -> bool {
        let pane = self.sftp.active_pane;
        let entry = match pane {
            SftpPane::Local => self.sftp.selected_local().cloned(),
            SftpPane::Remote => self.sftp.selected_remote().cloned(),
        };
        let Some(entry) = entry else {
            return false;
        };
        if entry.is_dir || entry.is_parent {
            return false;
        }
        let Some(radar) = self.active_git_radar().cloned() else {
            return false;
        };
        let Some(rel_path) = radar.rel_path_for(&entry.path) else {
            return false;
        };
        let Some(target) = self.git_target_for_pane(pane) else {
            return false;
        };
        self.launch_git_head_diff(target, rel_path, entry.path);
        true
    }

    fn launch_git_head_diff(&mut self, target: GitTarget, rel_path: String, abs_path: String) {
        self.sftp.busy_label = Some(format!("Git diff HEAD:{rel_path}…"));
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let result = async {
                    let left = git::read_file_at_ref(&target, "HEAD", &rel_path).await?;
                    let right = git::read_working_file(&target, &abs_path).await?;
                    Ok(FileDiffState::from_texts(
                        format!("HEAD:{rel_path}"),
                        format!("Working:{rel_path}"),
                        &left,
                        &right,
                    ))
                }
                .await;
                let _ = tx.send(AppEvent::GitDiffLoaded { result });
            });
        }
    }

    fn spawn_git_stage_toggle(
        &mut self,
        pane: SftpPane,
        target: GitTarget,
        rel_path: String,
        currently_staged: bool,
    ) {
        let tx = self.event_tx.clone();
        let message = if currently_staged {
            format!("Unstaged '{rel_path}'")
        } else {
            format!("Staged '{rel_path}'")
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let result = if currently_staged {
                    git::unstage_file(&target, &rel_path).await
                } else {
                    git::stage_file(&target, &rel_path).await
                };
                let _ = tx.send(AppEvent::GitActionFinished {
                    pane,
                    message,
                    result,
                });
            });
        }
    }

    fn panelize_git_dirty(&mut self, pane: SftpPane, radar: &GitRadar) {
        if radar.dirty_files.is_empty() {
            self.set_info("Working tree is clean — nothing to panelize");
            return;
        }
        let entries: Vec<FileEntry> = radar
            .dirty_files
            .iter()
            .map(|f| {
                let p = Path::new(&f.abs_path);
                let size = p.metadata().map(|m| m.len()).unwrap_or(0);
                FileEntry {
                    name: f.rel_path.clone(),
                    path: f.abs_path.clone(),
                    is_dir: p.is_dir(),
                    is_symlink: false,
                    is_parent: false,
                    size,
                    modified: None,
                    mode: 0o644,
                    permissions: format!("{}{}", f.index_status, f.worktree_status),
                }
            })
            .collect();
        let count = entries.len();
        let view = PanelizedView {
            label: format!("git dirty ({})", radar.branch),
            entries,
            truncated: false,
        };
        match pane {
            SftpPane::Local => {
                self.sftp.local_panelized = Some(view);
                self.sftp.local_filter.clear();
                self.sftp.local_selected = 0;
            }
            SftpPane::Remote => {
                self.sftp.remote_panelized = Some(view);
                self.sftp.remote_filter.clear();
                self.sftp.remote_selected = 0;
            }
        }
        self.set_success(format!("Panelized {count} Git-dirty file(s)"));
    }

    fn prepare_transfer_for_items(
        &mut self,
        op: TransferOp,
        from_remote: bool,
        items: Vec<FileEntry>,
    ) -> Option<CopyOptionsState> {
        if self.sftp.remote_client.is_none() && !self.sftp.is_local_dual_pane() {
            self.set_error("Connect to a host ('f') or open local dual-pane ('p') first");
            return None;
        }
        if self.sftp.transfer_cancel.is_some() {
            self.set_info("A transfer is already in progress (Ctrl+x to cancel)");
            return None;
        }
        let preserve = self.settings.default_preserve_attrs();
        let verb = if op == TransferOp::Move {
            "move"
        } else {
            "copy"
        };
        if self.sftp.is_local_dual_pane() {
            let (direction, dest_dir) = match self.sftp.active_pane {
                SftpPane::Local => (
                    TransferDirection::LocalLeftToRight,
                    self.sftp.right_local_dir.clone(),
                ),
                SftpPane::Remote => (
                    TransferDirection::LocalRightToLeft,
                    self.sftp.local_dir.clone(),
                ),
            };
            if let Ok(dest_canon) = std::fs::canonicalize(&dest_dir) {
                for item in &items {
                    let src = PathBuf::from(&item.path);
                    if let Some(parent) = src.parent()
                        && std::fs::canonicalize(parent).ok().as_ref() == Some(&dest_canon)
                    {
                        self.set_error("Source and destination are the same directory");
                        return None;
                    }
                    if item.is_dir
                        && let Ok(src_canon) = std::fs::canonicalize(&src)
                        && dest_canon.starts_with(&src_canon)
                    {
                        self.set_error(format!(
                            "Cannot {verb} directory '{}' into itself",
                            item.name
                        ));
                        return None;
                    }
                }
            }
            let conflicts: Vec<String> = items
                .iter()
                .filter(|e| dest_dir.join(&e.name).exists())
                .map(|e| e.name.clone())
                .collect();
            return Some(CopyOptionsState {
                direction,
                op,
                items,
                conflicts,
                destination_label: dest_dir.display().to_string(),
                protected_alias: None,
                preserve,
            });
        }

        if !from_remote {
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
            let destination_label = format!(
                "{}:{}",
                self.sftp.remote_alias.as_deref().unwrap_or("remote"),
                self.sftp.remote_dir
            );
            let protected_alias = self.sftp.remote_alias.clone().filter(|_| is_prod);
            Some(CopyOptionsState {
                direction: TransferDirection::Upload,
                op,
                items,
                conflicts,
                destination_label,
                protected_alias,
                preserve,
            })
        } else {
            let conflicts: Vec<String> = items
                .iter()
                .filter(|e| self.sftp.local_dir.join(&e.name).exists())
                .map(|e| e.name.clone())
                .collect();
            let is_prod = self.is_sftp_remote_prod();
            let protected_alias = if op == TransferOp::Move && is_prod {
                self.sftp.remote_alias.clone()
            } else {
                None
            };
            Some(CopyOptionsState {
                direction: TransferDirection::Download,
                op,
                items,
                conflicts,
                destination_label: self.sftp.local_dir.display().to_string(),
                protected_alias,
                preserve,
            })
        }
    }

    fn trigger_dir_size_internal(&mut self, all_unmeasured: bool) {
        let pane = self.sftp.active_pane;
        let is_local_pane = pane == SftpPane::Local || self.sftp.is_local_dual_pane();

        let (visible, marked, selected, cached) = match pane {
            SftpPane::Local => (
                self.sftp.visible_local_entries(),
                &self.sftp.local_marked,
                self.sftp.selected_local().cloned(),
                &self.sftp.local_dir_sizes,
            ),
            SftpPane::Remote => (
                self.sftp.visible_remote_entries(),
                &self.sftp.remote_marked,
                self.sftp.selected_remote().cloned(),
                &self.sftp.remote_dir_sizes,
            ),
        };

        let marked_dirs: Vec<String> = visible
            .iter()
            .filter(|e| e.is_dir && !e.is_parent && marked.contains(&e.path))
            .map(|e| e.path.clone())
            .collect();

        let targets: Vec<String> = if all_unmeasured {
            visible
                .iter()
                .filter(|e| e.is_dir && !e.is_parent && !cached.contains_key(&e.path))
                .map(|e| e.path.clone())
                .collect()
        } else if !marked_dirs.is_empty() {
            marked_dirs
        } else if let Some(sel) = selected
            && sel.is_dir
            && !sel.is_parent
        {
            vec![sel.path]
        } else {
            visible
                .iter()
                .filter(|e| e.is_dir && !e.is_parent)
                .map(|e| e.path.clone())
                .collect()
        };

        if targets.is_empty() {
            if !all_unmeasured {
                self.set_info("No directories to measure in active pane");
            }
            return;
        }

        if let Some(prev) = self.sftp.dir_size_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.sftp.dir_size_cancel = Some(Arc::clone(&cancel));
        for p in &targets {
            self.sftp.dir_size_pending.insert(p.clone());
        }
        let count = targets.len();
        self.set_info(format!(
            "Calculating size of {count} directory(ies)… (Ctrl+x to cancel)"
        ));

        let tx = self.event_tx.clone();
        if is_local_pane {
            tokio::task::spawn_blocking(move || {
                for path in targets {
                    if cancel.load(Ordering::Relaxed) {
                        let _ = tx.send(AppEvent::DirSizeComputed {
                            pane,
                            path,
                            size: None,
                        });
                        continue;
                    }
                    let size = local::dir_size(&PathBuf::from(&path), &cancel).ok();
                    let _ = tx.send(AppEvent::DirSizeComputed { pane, path, size });
                }
            });
            return;
        }

        let Some(client) = self.sftp.remote_client.clone() else {
            self.sftp.dir_size_pending.clear();
            self.set_error("No active SFTP session");
            return;
        };
        let alias = self.sftp.remote_alias.clone().unwrap_or_default();
        let ssh_target = self
            .sftp
            .remote_target
            .clone()
            .unwrap_or_else(|| self.resolve_ssh_target(&alias));
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let control_path = self
            .control_masters
            .socket_for(&ssh_target)
            .map(Path::to_path_buf);
        tokio::spawn(async move {
            let result = remote_dir_sizes(
                cfg.as_deref(),
                &ssh_target,
                hk,
                control_path.as_deref(),
                &targets,
            )
            .await;
            let _ = tx.send(client.tag(AppEvent::DirSizeBatchFinished {
                pane,
                paths: targets,
                result,
            }));
        });
    }

    fn trigger_file_diff(&mut self) {
        if !self.sftp.is_dual_pane() {
            if self.try_trigger_git_head_diff_for_selected() {
                return;
            }
            self.set_error(
                "Open local dual-pane ('p'), connect SFTP, or select a Git-modified file to diff",
            );
            return;
        }
        let left_sel = self.sftp.selected_local().cloned();
        let right_sel = self.sftp.selected_remote().cloned();

        let (left_entry, right_entry) = match (left_sel, right_sel) {
            (Some(l), Some(r)) if !l.is_dir && !r.is_dir => (l, r),
            (Some(l), _) if !l.is_dir && self.sftp.active_pane == SftpPane::Local => {
                if let Some(r) = self
                    .sftp
                    .remote_entries
                    .iter()
                    .find(|e| !e.is_dir && e.name == l.name)
                    .cloned()
                {
                    (l, r)
                } else if self.try_trigger_git_head_diff_for_selected() {
                    return;
                } else {
                    self.set_error("Select a file in both panes (or matching filename opposite)");
                    return;
                }
            }
            (_, Some(r)) if !r.is_dir && self.sftp.active_pane == SftpPane::Remote => {
                if let Some(l) = self
                    .sftp
                    .local_entries
                    .iter()
                    .find(|e| !e.is_dir && e.name == r.name)
                    .cloned()
                {
                    (l, r)
                } else if self.try_trigger_git_head_diff_for_selected() {
                    return;
                } else {
                    self.set_error("Select a file in both panes (or matching filename opposite)");
                    return;
                }
            }
            _ => {
                if self.try_trigger_git_head_diff_for_selected() {
                    return;
                }
                self.set_error("Select a file in both panes to compare contents");
                return;
            }
        };

        let left_bytes =
            match local::read_file_limited(&PathBuf::from(&left_entry.path), MAX_DIFF_BYTES) {
                Ok(b) => b,
                Err(err) => {
                    self.set_error(err.to_string());
                    return;
                }
            };
        if left_bytes[..left_bytes.len().min(8192)].contains(&0) {
            self.set_error(format!(
                "'{}' is a binary file — cannot text-diff",
                left_entry.name
            ));
            return;
        }

        if self.sftp.is_local_dual_pane() {
            let right_bytes =
                match local::read_file_limited(&PathBuf::from(&right_entry.path), MAX_DIFF_BYTES) {
                    Ok(b) => b,
                    Err(err) => {
                        self.set_error(err.to_string());
                        return;
                    }
                };
            if right_bytes[..right_bytes.len().min(8192)].contains(&0) {
                self.set_error(format!(
                    "'{}' is a binary file — cannot text-diff",
                    right_entry.name
                ));
                return;
            }
            let left_txt = String::from_utf8_lossy(&left_bytes);
            let right_txt = String::from_utf8_lossy(&right_bytes);
            let diff = FileDiffState::from_texts(
                format!("L:{}", left_entry.name),
                format!("R:{}", right_entry.name),
                &left_txt,
                &right_txt,
            );
            self.modal = Modal::FileDiff(diff);
            return;
        }

        let Some(client) = self.sftp.remote_client.clone() else {
            self.set_error("No active SFTP session");
            return;
        };
        let alias = self
            .sftp
            .remote_alias
            .clone()
            .unwrap_or_else(|| "remote".to_string());
        let tx = self.event_tx.clone();
        self.sftp.busy_label = Some(format!("Loading diff for {}...", right_entry.name));
        tokio::spawn(async move {
            let result = match client
                .read_file_limited(&right_entry.path, MAX_DIFF_BYTES)
                .await
            {
                Ok(right_bytes) => {
                    if right_bytes[..right_bytes.len().min(8192)].contains(&0) {
                        Err(format!(
                            "'{}' is a binary file — cannot text-diff",
                            right_entry.name
                        ))
                    } else {
                        let left_txt = String::from_utf8_lossy(&left_bytes);
                        let right_txt = String::from_utf8_lossy(&right_bytes);
                        Ok(FileDiffState::from_texts(
                            left_entry.name,
                            format!("{alias}:{}", right_entry.name),
                            &left_txt,
                            &right_txt,
                        ))
                    }
                }
                Err(err) => Err(err.to_string()),
            };
            let _ = tx.send(client.tag(AppEvent::FileDiffLoaded { result }));
        });
    }

    fn open_find_modal(&mut self) {
        let pane = self.sftp.active_pane;
        let is_remote = pane == SftpPane::Remote && !self.sftp.is_local_dual_pane();
        if is_remote && self.sftp.remote_client.is_none() {
            self.set_error("Connect to a remote host first");
            return;
        }
        let root_label = match pane {
            SftpPane::Local => self.sftp.local_dir.display().to_string(),
            SftpPane::Remote if !is_remote => self.sftp.right_local_dir.display().to_string(),
            SftpPane::Remote => format!(
                "{}:{}",
                self.sftp.remote_alias.as_deref().unwrap_or("remote"),
                self.sftp.remote_dir
            ),
        };
        let query = FindQuery {
            include_hidden: self.sftp.show_hidden,
            ..FindQuery::default()
        };
        self.modal = Modal::Find(FindModalState {
            pane,
            is_remote,
            root_label,
            query,
            field_idx: 0,
            error: None,
        });
    }

    fn start_find(&mut self, state: FindModalState) {
        if let Some(prev) = self.sftp.find_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        let label = state.query.summary_label();
        let pane = state.pane;
        let query = state.query;
        let tx = self.event_tx.clone();

        if !state.is_remote {
            let root = match pane {
                SftpPane::Local => self.sftp.local_dir.clone(),
                SftpPane::Remote => self.sftp.right_local_dir.clone(),
            };
            let root_dir = root.display().to_string();
            let cancel = Arc::new(AtomicBool::new(false));
            self.sftp.find_cancel = Some(Arc::clone(&cancel));
            self.sftp.busy_label = Some(format!("Searching '{label}'… (Ctrl+x to cancel)"));
            self.set_info(format!("Searching '{label}' in {root_dir}…"));
            tokio::task::spawn_blocking(move || {
                let result = local_find(&root, &query, &cancel).map_err(|e| e.to_string());
                let _ = tx.send(AppEvent::FindFinished {
                    pane,
                    label,
                    result,
                });
            });
            return;
        }

        let Some(client) = self.sftp.remote_client.clone() else {
            self.set_error("No active SFTP session");
            return;
        };
        let alias = self.sftp.remote_alias.clone().unwrap_or_default();
        let ssh_target = self
            .sftp
            .remote_target
            .clone()
            .unwrap_or_else(|| self.resolve_ssh_target(&alias));
        let root_dir = self.sftp.remote_dir.clone();
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let control_path = self
            .control_masters
            .socket_for(&ssh_target)
            .map(Path::to_path_buf);
        self.sftp.busy_label = Some(format!("Searching remote '{label}'…"));
        self.set_info(format!("Searching '{label}' on {alias}:{root_dir}…"));
        tokio::spawn(async move {
            let result = remote_find(
                cfg.as_deref(),
                &ssh_target,
                hk,
                control_path.as_deref(),
                &root_dir,
                &query,
            )
            .await;
            let _ = tx.send(client.tag(AppEvent::FindFinished {
                pane,
                label,
                result,
            }));
        });
    }

    fn open_raw_ssh_config_in_mini_editor(&mut self) {
        let path = self.config_path.clone();
        let existing = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                self.set_error(format!("Failed to read {}: {err}", path.display()));
                return;
            }
        };
        let title = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("config")
            .to_string();
        let bytes = existing.as_deref().unwrap_or_default();
        match MiniEditor::from_bytes(title, EditorTarget::SshConfig(path), bytes) {
            Ok(mut ed) => {
                ed.baseline = existing;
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
        if self.sftp.active_pane == SftpPane::Local || self.sftp.is_local_dual_pane() {
            let entry = match self.sftp.active_pane {
                SftpPane::Local => self.sftp.selected_local().cloned(),
                SftpPane::Remote => self.sftp.selected_remote().cloned(),
            };
            let Some(entry) = entry else {
                return;
            };
            if entry.is_dir {
                self.set_info("Cannot open a directory in editor");
                return;
            }
            self.open_local_file_in_mini_editor(PathBuf::from(entry.path), entry.name);
            return;
        }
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
            let _ = tx.send(client.tag(AppEvent::RemoteMiniEditorReady { result }));
        });
    }

    fn save_mini_editor(&mut self, editor: &mut MiniEditor) {
        if matches!(editor.target, EditorTarget::EthyrConfig(_)) {
            // TOML is always UTF-8.
            editor.encoding = TextEncoding::Utf8;
        }
        let data = match editor.content_bytes() {
            Ok(data) => data,
            Err(err) => {
                self.set_error(format!("'{}' not saved: {err}", editor.title));
                editor.status_hint = Some(format!("Not saved: {err}"));
                return;
            }
        };
        if let EditorTarget::LocalFile(path)
        | EditorTarget::SshConfig(path)
        | EditorTarget::EthyrConfig(path) = &editor.target
        {
            match local_edit_conflict(path, editor.baseline.as_deref()) {
                Ok(None) => {}
                Ok(Some(conflict)) => {
                    editor.enter_conflict(conflict.found);
                    self.set_error(format!(
                        "Not saved: '{}' was changed meanwhile",
                        editor.title
                    ));
                    return;
                }
                Err(err) => {
                    editor.status_hint = Some(format!("Save failed: {err}"));
                    self.set_error(format!("Failed to save '{}': {err}", editor.title));
                    return;
                }
            }
        }
        match editor.target.clone() {
            EditorTarget::LocalFile(path) => {
                match atomic_write(&path, &data, WriteMode::Keep { new: 0o666 }) {
                    Ok(()) => {
                        editor.mark_saved(data);
                        editor.status_hint = Some("Saved ✓".to_string());
                        let _ = self.sftp.refresh_all_local();
                        self.set_success(format!("Saved '{}'", editor.title));
                    }
                    Err(err) => {
                        editor.status_hint = Some(format!("Save failed: {err}"));
                        self.set_error(format!("Failed to save '{}': {err}", editor.title));
                    }
                }
            }
            EditorTarget::SshConfig(path) => {
                match writer::write_raw_config_with_backup(&path, &data) {
                    Ok(backup) => {
                        editor.mark_saved(data);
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
                match crate::config::settings::parse_and_validate_str(&path, &editor.content()) {
                    Ok(validated) => {
                        let written = std::fs::create_dir_all(parent_dir(&path))
                            .map_err(anyhow::Error::from)
                            .and_then(|()| {
                                let mode = WriteMode::Keep { new: 0o600 };
                                atomic_write(&path, &data, mode)
                            });
                        match written {
                            Ok(()) => {
                                editor.mark_saved(data);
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
            target @ EditorTarget::RemoteSftp { .. } => {
                let EditorTarget::RemoteSftp {
                    remote_path,
                    host_alias,
                    ..
                } = &target
                else {
                    return;
                };
                let remote_path = remote_path.clone();
                let Some(client) = self.sftp.remote_client.clone() else {
                    editor.status_hint = Some("Disconnected from SFTP".to_string());
                    self.set_error("No active SFTP session");
                    return;
                };
                editor.saving = true;
                editor.status_hint = Some(format!("Uploading to {host_alias}…"));
                let tx = self.event_tx.clone();
                let baseline = editor.baseline.clone();
                self.remote_writes += 1;
                self.sftp.busy_label = Some(format!("Saving {} to {host_alias}...", editor.title));
                tokio::spawn(async move {
                    let result = client
                        .save_edit(&remote_path, &data, baseline.as_deref(), MAX_EDITOR_BYTES)
                        .await
                        .map_err(|e| e.to_string());
                    let _ = tx.send(AppEvent::RemoteMiniEditorSaved {
                        target,
                        data,
                        result,
                    });
                });
            }
        }
    }

    fn trigger_edit_selected(&mut self) {
        if self.sftp.active_pane == SftpPane::Local || self.sftp.is_local_dual_pane() {
            let entry = match self.sftp.active_pane {
                SftpPane::Local => self.sftp.selected_local().cloned(),
                SftpPane::Remote => self.sftp.selected_remote().cloned(),
            };
            let Some(entry) = entry else {
                return;
            };
            if entry.is_dir {
                self.set_info("Cannot open a directory in $EDITOR");
                return;
            }
            self.pending_suspend = Some(PendingSuspend::EditLocal {
                path: PathBuf::from(entry.path),
            });
            return;
        }
        let Some(entry) = self.sftp.selected_remote().cloned() else {
            return;
        };
        if entry.is_dir {
            self.set_info("Cannot open a directory in $EDITOR");
            return;
        }
        self.trigger_edit_remote(entry.path, entry.name);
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
            let _ = tx.send(client.tag(AppEvent::RemoteEditReady { result }));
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
                self.quit_unless_busy();
                if self.should_quit && self.settings.confirm_quit.value {
                    self.should_quit = false;
                    self.modal = Modal::Confirm {
                        title: "Quit ethyr".to_string(),
                        message: "Exit ethyr?".to_string(),
                        guard: ConfirmGuard::EnterOrY,
                        action: DeleteAction::QuitApp,
                    };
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
            ActionId::TabSnippets | ActionId::HostOpenSnippets => {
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
            ActionId::FilesTransferOptions => self.trigger_transfer_with_options(),
            ActionId::FilesMove => self.trigger_move(),
            ActionId::FilesEqualizePanes => self.equalize_panes(),
            ActionId::FilesSwapPanes => self.swap_local_panes(),
            ActionId::FilesCopyPath => self.copy_selected_paths_to_clipboard(),
            ActionId::FilesSelectPattern => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('+'), KeyModifiers::NONE))
            }
            ActionId::FilesUnselectPattern => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('-'), KeyModifiers::NONE))
            }
            ActionId::FilesInvertSelection => self.invert_active_selection(),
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
            ActionId::FilesFind => self.open_find_modal(),
            ActionId::FilesGotoPath => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('g'), KeyModifiers::NONE))
            }
            ActionId::FilesSort => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE))
            }
            ActionId::FilesToggleHidden => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('.'), KeyModifiers::NONE))
            }
            ActionId::FilesToggleDualPane => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE))
            }
            ActionId::FilesToggleDiff => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('D'), KeyModifiers::NONE))
            }
            ActionId::FilesContentDiff => self.trigger_file_diff(),
            ActionId::FilesDirSize => self.trigger_dir_size(),
            ActionId::FilesWhaleMode => self.toggle_whale_mode(),
            ActionId::FilesRunAction => self.open_file_action_picker_from_pane(),
            ActionId::FilesGitTower => self.open_git_tower(),
            ActionId::FilesStageToggle => self.toggle_stage_active(),
            ActionId::FilesOpenStaging => self.open_staging_modal(),
            ActionId::FilesQuitCd => self.trigger_quit_cd(),
            ActionId::FilesRsyncSync => {
                self.handle_sftp_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::NONE))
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
                    SettingId::ReturnToTui => raw.ssh.return_to_tui = Some(next),
                    SettingId::TailscaleEnabled => raw.tailscale.enabled = Some(next),
                    SettingId::TailscaleShowOffline => raw.tailscale.show_offline = Some(next),
                    SettingId::SftpShowHidden => raw.sftp.show_hidden = Some(next),
                    SettingId::SftpLocalDualPane => raw.sftp.local_dual_pane = Some(next),
                    SettingId::SftpPreservePermissions => {
                        raw.sftp.preserve_permissions = Some(next)
                    }
                    SettingId::SftpPreserveTimestamps => raw.sftp.preserve_timestamps = Some(next),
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
            SettingId::ReturnToTui => raw.ssh.return_to_tui = None,
            SettingId::TailscaleEnabled => raw.tailscale.enabled = None,
            SettingId::TailscaleShowOffline => raw.tailscale.show_offline = None,
            SettingId::SftpShowHidden => raw.sftp.show_hidden = None,
            SettingId::SftpLocalDualPane => raw.sftp.local_dual_pane = None,
            SettingId::SftpPreservePermissions => raw.sftp.preserve_permissions = None,
            SettingId::SftpPreserveTimestamps => raw.sftp.preserve_timestamps = None,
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
        let existing = match std::fs::read(&path) {
            Ok(bytes) => Some(bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => {
                self.set_error(format!("Failed to read {}: {err}", path.display()));
                return;
            }
        };
        let bytes = existing.clone().unwrap_or_else(|| {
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
            Ok(mut ed) => {
                ed.baseline = existing;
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
            SftpPane::Remote if !self.sftp.is_local_dual_pane() => {
                if self.sftp.remote_client.is_none() {
                    self.set_error("Connect SFTP to a remote host first");
                    return;
                }
                self.sftp.remote_alias.clone()
            }
            SftpPane::Local | SftpPane::Remote => None,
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
            SftpPane::Remote if self.sftp.is_local_dual_pane() => (
                self.sftp.right_local_dir.display().to_string(),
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
                        guard: ConfirmGuard::YOnly,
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
            let target_right =
                self.sftp.active_pane == SftpPane::Remote && self.sftp.is_local_dual_pane();
            let base_dir = if target_right {
                &self.sftp.right_local_dir
            } else {
                &self.sftp.local_dir
            };
            match local::resolve_dir(base_dir, &bm.path) {
                Ok(dir) => {
                    let res = if target_right {
                        self.sftp.right_local_dir = dir.clone();
                        self.sftp.remote_filter.clear();
                        self.sftp.remote_marked.clear();
                        self.sftp.remote_selected = 0;
                        self.sftp.refresh_right_local()
                    } else {
                        self.sftp.local_dir = dir.clone();
                        self.sftp.local_filter.clear();
                        self.sftp.local_marked.clear();
                        self.sftp.local_selected = 0;
                        self.sftp.refresh_local()
                    };
                    if let Err(err) = res {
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
                        let _ = tx.send(client.tag(AppEvent::RemoteDirLoaded {
                            path: resolved,
                            result,
                        }));
                    }
                    Err(err) => {
                        let _ = tx.send(client.tag(AppEvent::RemoteBookmarkJumpFailed {
                            bookmark_index: bm_idx,
                            error: err.to_string(),
                        }));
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
                KeyCode::Char('y') | KeyCode::Char('Y') => {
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
            alias: "staging".into(),
            target: "staging".into(),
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
            path: "/tmp".into(),
            result: Ok(Vec::new()),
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
                size: 4,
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
}
