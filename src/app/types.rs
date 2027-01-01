use super::*;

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
        target: crate::ssh::route::SshTarget,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    CopyKey {
        alias: String,
        target: crate::ssh::route::SshTarget,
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
        target: crate::ssh::route::SshTarget,
        session: String,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    TmuxCluster {
        window_name: String,
        targets: Vec<(String, crate::ssh::route::SshTarget)>,
        remote_session: Option<String>,
        sync: bool,
    },
    InteractiveSftpAuth {
        pane: SftpPane,
        alias: String,
        target: crate::ssh::route::SshTarget,
        initial_path: Option<String>,
    },
}

pub struct SftpConnectPayload {
    pub client: RemoteSftpClient,
    pub start_dir: String,
    pub entries: Vec<FileEntry>,
    pub hidden: Vec<FileEntry>,
    pub preselect_name: Option<String>,
    pub warning: Option<String>,
}

pub enum AppEvent {
    TailscaleLoaded(TailscaleDiscovery),
    TailscaleAuthUrl {
        session_id: u64,
        url: String,
    },
    TailscaleAuthFinished {
        session_id: u64,
        result: Result<(), String>,
    },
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
        target: crate::ssh::route::SshTarget,
        result: Result<String, String>,
    },
    SftpConnected {
        pane: SftpPane,
        attempt_id: u64,
        alias: String,
        target: crate::ssh::route::SshTarget,
        port: u16,
        user: Option<String>,
        initial_path: Option<String>,
        allow_interactive_retry: bool,
        result: Result<Box<SftpConnectPayload>, String>,
    },
    /// New content of a directory reloaded without the user asking.
    RemoteDirRefreshed {
        pane: SftpPane,
        path: String,
        entries: Vec<FileEntry>,
        hidden: Vec<FileEntry>,
    },
    RemoteDirLoaded {
        pane: SftpPane,
        path: String,
        result: Result<(Vec<FileEntry>, Vec<FileEntry>), String>,
    },
    RemoteBookmarkJumpFailed {
        pane: SftpPane,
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
        pane: SftpPane,
        /// Paths created, renamed or removed.
        changed: Vec<String>,
        result: Result<String, String>,
    },
    RemoteEditReady {
        result: Result<RemoteEditTemp, String>,
    },
    RemoteEditUploaded {
        path: String,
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
        generation: u64,
        path: String,
        size: Option<u64>,
        subdirs: Vec<(String, u64)>,
    },
    /// End of a measurement on a host: each size came with its own [`Self::DirSizeComputed`].
    DirSizeBatchFinished {
        pane: SftpPane,
        generation: u64,
        quiet: bool,
        /// How many directories were measured.
        result: Result<usize, String>,
    },
    FileDiffLoaded {
        result: Result<FileDiffState, String>,
    },
    LocalDeleteFinished {
        paths: Vec<String>,
        count: usize,
        errors: Vec<String>,
    },
    ClipboardBundleReady {
        result: Result<(String, String), String>,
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
    GitMoreCommitsLoaded {
        pane: SftpPane,
        asked: MoreCommits,
        result: Result<String, String>,
    },
    GitFileLoaded {
        result: Result<FilePreviewState, String>,
    },
    GitTowerBundleLoaded {
        pane: SftpPane,
        result: Result<GitTowerBundle, String>,
    },
    GitRefChangesLoaded {
        request_id: u64,
        what: RefComparison,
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

    pub(super) fn discover_key_choices(preferred: Option<&str>) -> (Vec<String>, Option<usize>) {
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
    pub ssh_target: crate::ssh::route::SshTarget,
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
    /// The Git version it was read from. Only the file itself can be edited or followed.
    pub version: Option<String>,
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
            version: None,
        };
        st.rebuild_lines();
        if !st.hex_mode && st.syntax == SyntaxKind::Plain {
            st.syntax = SyntaxKind::detect_with_content(&st.name, &st.path, &st.lines);
        }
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

pub(super) fn format_hex_preview(bytes: &[u8]) -> Vec<String> {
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

/// What changes `~/.ssh/config`, away from the keys used every day.
#[derive(Debug, Clone)]
pub struct HostManageState {
    /// The host selected when the window was opened: the list can change order behind it.
    pub alias: Option<String>,
    pub selected: usize,
}

impl HostManageState {
    pub const CHOICES: [(char, ActionId); 4] = [
        ('n', ActionId::HostAdd),
        ('e', ActionId::HostEdit),
        ('d', ActionId::HostDelete),
        ('o', ActionId::HostEditRawConfig),
    ];
}

#[derive(Debug, Clone)]
pub struct RemoteTmuxModalState {
    pub host_alias: String,
    pub ssh_target: crate::ssh::route::SshTarget,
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
        pane: SftpPane,
        connection: Option<u64>,
        alias: String,
        entries: Vec<(String, String)>,
    },
    Tunnel {
        entry: TunnelEntry,
    },
    AllTunnels,
    Snippet {
        index: usize,
        name: String,
    },
    RemoteTmuxSession {
        alias: String,
        target: crate::ssh::route::SshTarget,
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
    /// Accept the commands a repository defines, then open the Git Control Tower.
    GitTrustRepo {
        key: String,
        commands: Vec<String>,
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
        is_remote: bool,
    },
    GitPullFf {
        pane: SftpPane,
        target: GitTarget,
    },
    GitDeleteBranch {
        pane: SftpPane,
        target: GitTarget,
        branch: String,
        force: bool,
        /// A branch that has all of its commits.
        contained_in: Option<String>,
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
    MkdirRemote(SftpPane),
    NewFileLocal(SftpPane),
    NewFileRemote(SftpPane),
    RenameLocal {
        old_path: PathBuf,
    },
    RenameRemote {
        pane: SftpPane,
        old_path: String,
    },
    GoToLocalPath(SftpPane),
    GoToRemotePath(SftpPane),
    ChmodLocal {
        path: PathBuf,
        name: String,
    },
    ChmodRemote {
        pane: SftpPane,
        path: String,
        name: String,
    },
    GenerateSshKey {
        host_alias: String,
    },
    NewRemoteTmuxSession {
        alias: String,
        target: crate::ssh::route::SshTarget,
    },
    RenameRemoteTmuxSession {
        alias: String,
        target: crate::ssh::route::SshTarget,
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

    pub fn insert_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if self.selected_all {
            self.value.clear();
            self.cursor = 0;
            self.selected_all = false;
        }
        let mut chars: Vec<char> = self.value.chars().collect();
        let idx = self.cursor.min(chars.len());
        let added: Vec<char> = text.chars().collect();
        let added_len = added.len();
        chars.splice(idx..idx, added);
        self.value = chars.into_iter().collect();
        self.cursor = idx + added_len;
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
    pub command: PaletteCommand,
    /// What the line says, with the host or file it is about.
    pub label: String,
    /// Other words that find it.
    pub keywords: String,
    pub availability: ActionAvailability,
}

#[derive(Debug, Clone)]
pub enum PaletteCommand {
    Action(&'static ActionSpec),
    /// Open a host by its alias, whichever one is selected in Hosts.
    Ssh(String),
    Files(String),
}

impl PaletteItem {
    pub fn category(&self) -> &'static str {
        match &self.command {
            PaletteCommand::Action(spec) => spec.category,
            PaletteCommand::Ssh(_) | PaletteCommand::Files(_) => "Hosts",
        }
    }
}

/// The window of keys.
#[derive(Debug, Clone, Default)]
pub struct HelpState {
    pub scroll: usize,
    pub query: String,
    /// The query is being typed: letters are not commands.
    pub typing: bool,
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
    /// Every line, evaluated once when the palette opens: typing never does it again.
    pub evaluated: Vec<PaletteItem>,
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
    pub confirm_delete: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct InteractiveAuthModalState {
    pub pane: SftpPane,
    pub alias: String,
    pub target: crate::ssh::route::SshTarget,
    pub initial_path: Option<String>,
    pub error_summary: String,
    /// The host is not in `known_hosts` yet: its fingerprint has to be accepted first.
    pub unknown_key: bool,
}

#[derive(Debug, Clone)]
pub enum TailscaleAuthRetry {
    None,
    Ssh {
        alias: String,
        target: crate::ssh::route::SshTarget,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    RemoteTmuxAttach {
        alias: String,
        target: crate::ssh::route::SshTarget,
        session: String,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    Sftp {
        pane: SftpPane,
        alias: String,
        initial_path: Option<String>,
    },
    Telemetry {
        alias: String,
    },
    RemoteTmux {
        alias: String,
        target: crate::ssh::route::SshTarget,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TailscaleAuthStatus {
    RequestingUrl,
    WaitingApproval,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct TailscaleAuthModalState {
    pub session_id: u64,
    pub alias: String,
    pub target: crate::ssh::route::SshTarget,
    pub url: Option<String>,
    pub status: TailscaleAuthStatus,
    pub spinner_tick: usize,
    pub browser_note: Option<String>,
    pub retry: TailscaleAuthRetry,
}

pub struct AbortOnDrop(pub tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[derive(Debug, Clone)]
pub struct PaneHostPickerState {
    pub pane: SftpPane,
    pub query: String,
    pub selected: usize,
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
    pub diff_task: Option<tokio::task::AbortHandle>,
    pub loading: bool,
    pub reading_older: bool,
    /// The commit to select in the graph as soon as it is read.
    pub going_to: Option<String>,
}

/// A move in a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListStep {
    Next,
    Previous,
    NextPage,
    PreviousPage,
    First,
    Last,
}

impl ListStep {
    const PAGE: usize = 10;

    pub fn of_key(code: KeyCode) -> Option<Self> {
        Some(match code {
            KeyCode::Down | KeyCode::Char('j') => Self::Next,
            KeyCode::Up | KeyCode::Char('k') => Self::Previous,
            KeyCode::PageDown => Self::NextPage,
            KeyCode::PageUp => Self::PreviousPage,
            KeyCode::Home => Self::First,
            KeyCode::End => Self::Last,
            _ => return None,
        })
    }

    /// Where it leads from `at`, in a list that has at least one entry.
    fn from(self, at: usize, len: usize) -> usize {
        let last = len - 1;
        match self {
            Self::Next if at >= last => 0,
            Self::Next => at + 1,
            Self::Previous => at.checked_sub(1).unwrap_or(last),
            Self::NextPage => (at + Self::PAGE).min(last),
            Self::PreviousPage => at.saturating_sub(Self::PAGE),
            Self::First => 0,
            Self::Last => last,
        }
    }
}

impl GitTowerState {
    pub fn new(pane: SftpPane, target: GitTarget, radar: GitRadar) -> Self {
        Self {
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
            diff_task: None,
            loading: false,
            reading_older: false,
            going_to: None,
        }
    }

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
                let has = |text: &str| text.to_ascii_lowercase().contains(&q);
                has(&g.subject)
                    || has(&g.decorations)
                    || has(&g.author)
                    || has(&g.sha)
                    || g.worktree_hint.as_deref().is_some_and(has)
                    // The commits of a branch, even once it was merged and deleted.
                    || g.lanes.branch.as_deref().is_some_and(has)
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

    /// The graph opens on the commit of what was selected.
    pub fn show_tab(&mut self, tab: GitTowerTab) {
        self.going_to = (tab == GitTowerTab::Graph)
            .then(|| self.selected_commit())
            .flatten();
        if self.going_to.is_some() {
            // It found the entry. What is around its commit matters now.
            self.filter.clear();
        }
        self.tab = tab;
        self.focus = GitTowerFocus::Left;
        self.select_first();
        self.clamp_selection();
    }

    /// The first entry, or the branch one is on.
    pub fn select_first(&mut self) {
        self.selected = match self.tab {
            GitTowerTab::Branches => self
                .visible_branch_indices()
                .iter()
                .position(|&i| self.bundle.branches[i].is_current)
                .unwrap_or(0),
            _ => 0,
        };
    }

    pub fn clamp_selection(&mut self) {
        let len = self.list_len();
        if self.selected >= len {
            self.selected = len.saturating_sub(1);
        }
        let flen = self.ref_diff.files.len();
        if self.file_selected >= flen {
            self.file_selected = flen.saturating_sub(1);
        }
        if self.tab == GitTowerTab::Dirty {
            self.focus = GitTowerFocus::Left;
        }
    }

    /// Moves in the list that has the focus. Returns whether there is something else to compare.
    pub fn step(&mut self, step: ListStep) -> bool {
        self.going_to = None;
        match self.focus {
            GitTowerFocus::Left => {
                let len = self.list_len();
                let goes_on = self.tab == GitTowerTab::Graph && self.bundle.has_older;
                if len == 0 || (goes_on && step == ListStep::Next && self.selected + 1 >= len) {
                    return false;
                }
                let before = self.selected;
                self.selected = step.from(before, len);
                before != self.selected && self.tab != GitTowerTab::Dirty
            }
            GitTowerFocus::Files => {
                let len = self.ref_diff.files.len();
                if len > 0 {
                    self.file_selected = step.from(self.file_selected, len);
                }
                false
            }
        }
    }

    pub fn selected_file(&self) -> Option<&GitRefFileChange> {
        let files = &self.ref_diff.files;
        files.get(self.file_selected.min(files.len().saturating_sub(1)))
    }

    /// The version of a changed file that goes with the selection: a tag is on the left of its
    /// comparison, anything else on the right. A file that is not there comes from the other side.
    pub fn version_of(&self, file: &GitRefFileChange) -> String {
        let is_left = self.tab == GitTowerTab::Tags && self.base_ref.is_none();
        let left = match file.status {
            'D' => true,
            // A renamed file only has its new name.
            'A' | 'R' | 'C' => false,
            _ => is_left,
        };
        let diff = &self.ref_diff;
        if left {
            &diff.left_ref
        } else {
            &diff.right_ref
        }
        .clone()
    }

    fn selected_commit(&self) -> Option<String> {
        match self.tab {
            GitTowerTab::Branches => self.selected_branch().map(|b| b.sha.clone()),
            GitTowerTab::Worktrees => self.selected_worktree().map(|w| w.head_short.clone()),
            GitTowerTab::Tags => self.selected_tag().map(|t| t.commit.clone()),
            GitTowerTab::Graph | GitTowerTab::Dirty => None,
        }
        .filter(|commit| !commit.is_empty())
    }

    /// Selects a commit of the graph, if it is there.
    pub fn select_commit(&mut self, commit: &str) -> bool {
        let graph = &self.bundle.graph;
        let entry = graph.iter().position(|g| same_commit(&g.sha, commit));
        let row = entry.and_then(|entry| self.visible_graph_indices().binary_search(&entry).ok());
        self.selected = row.unwrap_or(self.selected);
        row.is_some()
    }

    /// What to read once the selection comes near the last commits. With a filter, only when it
    /// reaches the last match: there may be few of them.
    pub fn more_commits_to_read(&self) -> Option<MoreCommits> {
        const AHEAD: usize = 50;
        const PAGE: usize = 300;
        const SEARCHED: usize = 3000;
        const TO_A_COMMIT: usize = 50_000;
        let searching = !self.filter.trim().is_empty();
        let ahead = if searching { 1 } else { AHEAD };
        let near_the_end = self.selected + ahead >= self.list_len();
        if self.tab != GitTowerTab::Graph || !(near_the_end || self.going_to.is_some()) {
            return None;
        }
        let loaded = self.bundle.graph.len();
        let busy = self.loading || self.reading_older;
        if busy || !self.bundle.has_older || loaded >= git::MAX_GRAPH_COMMITS {
            return None;
        }
        let more = match &self.going_to {
            Some(_) => TO_A_COMMIT,
            None if searching => SEARCHED,
            None => PAGE,
        };
        Some(MoreCommits {
            all_branches: self.graph_all_branches,
            // The longer it is, the more it takes to read it again.
            count: (loaded + more.max(loaded)).min(git::MAX_GRAPH_COMMITS),
            until: self.going_to.clone(),
        })
    }

    /// Reference name (SHA, branch, worktree ref, tag, or checkpoint ref) currently selected.
    pub fn selected_ref_name(&self) -> Option<String> {
        match self.tab {
            GitTowerTab::Graph => {
                let vis = self.visible_graph_indices();
                let idx = *vis.get(self.selected)?;
                self.bundle.graph.get(idx).map(|e| e.sha.clone())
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

    /// What to compare at the bottom for the current selection.
    pub fn comparison_spec(&self) -> Option<RefComparison> {
        let last_commit = |sha: &str, label: String| RefComparison {
            left: format!("{sha}^"),
            right: sha.to_string(),
            label,
            kind: CompareKind::Commit,
        };
        let versions = |left: &str, right: &str, label: String| RefComparison {
            left: left.to_string(),
            right: right.to_string(),
            label,
            kind: CompareKind::Versions,
        };
        if let Some(base) = &self.base_ref {
            let target = self.selected_ref_name()?;
            return Some(versions(base, &target, format!("{base}..{target}")));
        }
        match self.tab {
            GitTowerTab::Graph => {
                let sha = self.selected_ref_name()?;
                Some(last_commit(&sha, format!("commit {sha}")))
            }
            GitTowerTab::Branches => {
                let branch = self.selected_branch()?;
                match &branch.parent {
                    Some(parent) if branch.contained_in().is_none() => Some(RefComparison {
                        left: parent.newest.clone(),
                        right: branch.name.clone(),
                        label: format!("{} → {}", branch.name, parent.name),
                        kind: CompareKind::SinceFork,
                    }),
                    // It adds nothing: what is left to show is where it is.
                    _ => Some(last_commit(
                        &branch.sha,
                        format!("last commit of {}", branch.name),
                    )),
                }
            }
            GitTowerTab::Worktrees => {
                let wt = self.selected_worktree()?;
                if wt.is_current {
                    let label = format!("wt:{} (HEAD^..HEAD)", wt.branch);
                    return Some(last_commit("HEAD", label));
                }
                let label = format!("HEAD..wt:{}", wt.branch);
                Some(versions("HEAD", &self.selected_ref_name()?, label))
            }
            GitTowerTab::Tags => {
                let tag = self.selected_ref_name()?;
                let label = format!("{}..HEAD", self.selected_tag()?.name);
                Some(versions(&tag, "HEAD", label))
            }
            GitTowerTab::Dirty => None,
        }
    }
}

pub enum Modal {
    None,
    Help(HelpState),
    Palette(PaletteState),
    Settings(SettingsModalState),
    Bookmarks(BookmarksModalState),
    BookmarkForm(BookmarkFormState),
    History(HistoryModalState),
    InteractiveAuthRetry(InteractiveAuthModalState),
    TailscaleAuth(TailscaleAuthModalState),
    HostKeyDiag(HostKeyDiagModalState),
    HostManage(HostManageState),
    HostForm(HostFormState),
    TunnelForm(TunnelFormState),
    CopyKey(CopyKeyModalState),
    FilePreview(FilePreviewState),
    FileDiff(FileDiffState),
    Find(FindModalState),
    Staging(StagingModalState),
    PaneHostPicker(PaneHostPickerState),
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

#[derive(Debug, Default, Clone)]
pub struct ModalListRect {
    pub list_area: Rect,
    /// Maps each visible row in `list_area` (0-indexed) to its logical item index (`None` for headers).
    pub row_map: Vec<Option<usize>>,
}

#[derive(Debug, Default, Clone)]
pub struct UiRects {
    /// Text line of the tab bar.
    pub header: Rect,
    pub help_max_scroll: usize,
    pub sync_max_scroll: usize,
    pub hosts_table: Rect,
    pub hosts_inspector: Rect,
    pub hosts_inspector_max_scroll: usize,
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
    /// Visible selectable rows of list-based modals (Palette, Bookmarks, History, Staging, Settings).
    pub modal_list: ModalListRect,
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
