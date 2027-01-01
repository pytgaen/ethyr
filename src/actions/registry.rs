use crate::app::{ActiveTab, App, SftpPane};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionScope {
    Global,
    Hosts,
    Files,
    Tunnels,
    Snippets,
}

impl ActionScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "Global",
            Self::Hosts => "Hosts",
            Self::Files => "Files",
            Self::Tunnels => "Tunnels",
            Self::Snippets => "Snippets",
        }
    }

    pub fn config_section(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Hosts => "hosts",
            Self::Files => "sftp",
            Self::Tunnels => "tunnels",
            Self::Snippets => "snippets",
        }
    }

    pub fn from_tab(tab: ActiveTab) -> Self {
        match tab {
            ActiveTab::Hosts => Self::Hosts,
            ActiveTab::Sftp => Self::Files,
            ActiveTab::Tunnels => Self::Tunnels,
            ActiveTab::Snippets => Self::Snippets,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActionId {
    // Global
    CommandPalette,
    History,
    EditEthyrConfig,
    EditRawEthyrConfig,
    Refresh,
    Help,
    Quit,
    CycleTheme,
    TabHosts,
    TabFiles,
    TabTunnels,
    TabSnippets,

    // Hosts
    HostConnect,
    HostSftp,
    HostAttach,
    HostSessions,
    ToggleInspector,
    HostSearch,
    HostManage,
    HostAdd,
    HostEdit,
    HostEditRawConfig,
    HostDelete,
    HostTelemetry,
    HostUserOverride,
    HostCopyKey,
    HostMark,
    HostOpenSnippets,
    HostPing,
    HostPingAll,
    HostPin,
    HostTagFilter,
    HostGroupToggle,
    HostSort,
    HostToggleGit,
    HostToggleTailscaleAll,
    HostTailscaleAuth,
    HostGlobalRoute,
    HostPerHostRoute,
    HostKeyPolicy,
    HostTmuxWindow,
    HostTmuxSplit,
    HostReload,

    // Files / SFTP
    OpenBookmarks,
    AddBookmark,
    FilesPreview,
    FilesMiniEdit,
    FilesExternalEdit,
    FilesTransfer,
    FilesTransferOptions,
    FilesMove,
    FilesEqualizePanes,
    FilesSwapPanes,
    FilesCopyPath,
    FilesSelectPattern,
    FilesUnselectPattern,
    FilesInvertSelection,
    FilesSelectAll,
    FilesNewFile,
    FilesMkdir,
    FilesRename,
    FilesDelete,
    FilesChmod,
    FilesFilter,
    FilesFind,
    FilesExitFind,
    FilesCancelOp,
    FilesGotoPath,
    FilesSort,
    FilesToggleHidden,
    FilesToggleDualPane,
    FilesConnectPane,
    FilesToggleDiff,
    FilesContentDiff,
    FilesDirSize,
    FilesWhaleMode,
    FilesStageToggle,
    FilesOpenStaging,
    FilesRunAction,
    FilesGitTower,
    FilesGitRevokeTrust,
    FilesQuitCd,
    FilesRsyncSync,
    FilesDisconnect,
    FilesSsh,
    FilesAttach,
    FilesSplit,
    FilesRefresh,

    // Tunnels
    TunnelToggle,
    TunnelNew,
    TunnelDelete,
    TunnelStopAll,

    // Snippets
    SnippetRun,
    SnippetCycleScope,
    SnippetFilterKind,
    SnippetAdd,
    SnippetEdit,
    SnippetDelete,
}

impl ActionId {
    pub fn config_key(self) -> &'static str {
        match self {
            Self::CommandPalette => "command_palette",
            Self::History => "history",
            Self::EditEthyrConfig => "config",
            Self::EditRawEthyrConfig => "edit_config",
            Self::Refresh => "refresh",
            Self::Help => "help",
            Self::Quit => "quit",
            Self::CycleTheme => "theme",
            Self::TabHosts => "tab_hosts",
            Self::TabFiles => "tab_files",
            Self::TabTunnels => "tab_tunnels",
            Self::TabSnippets => "tab_snippets",

            Self::HostConnect => "connect",
            Self::HostSftp => "sftp",
            Self::HostAttach => "attach",
            Self::HostSessions => "sessions",
            Self::ToggleInspector => "inspector",
            Self::HostSearch => "search",
            Self::HostManage => "manage",
            Self::HostAdd => "add",
            Self::HostEdit => "edit",
            Self::HostEditRawConfig => "edit_ssh_config",
            Self::HostDelete => "delete",
            Self::HostTelemetry => "telemetry",
            Self::HostUserOverride => "user_override",
            Self::HostCopyKey => "copy_key",
            Self::HostMark => "mark",
            Self::HostOpenSnippets => "snippets",
            Self::HostPing => "ping",
            Self::HostPingAll => "ping_all",
            Self::HostPin => "pin",
            Self::HostTagFilter => "tag_filter",
            Self::HostGroupToggle => "group",
            Self::HostSort => "sort",
            Self::HostToggleGit => "hide_git",
            Self::HostToggleTailscaleAll => "tailscale_all",
            Self::HostTailscaleAuth => "tailscale_auth",
            Self::HostGlobalRoute => "global_route",
            Self::HostPerHostRoute => "host_route",
            Self::HostKeyPolicy => "host_key",
            Self::HostTmuxWindow => "tmux_window",
            Self::HostTmuxSplit => "tmux_split",
            Self::HostReload => "reload",

            Self::OpenBookmarks => "bookmarks",
            Self::AddBookmark => "add_bookmark",
            Self::FilesPreview => "preview",
            Self::FilesMiniEdit => "edit",
            Self::FilesExternalEdit => "external_edit",
            Self::FilesTransfer => "transfer",
            Self::FilesTransferOptions => "transfer_options",
            Self::FilesMove => "move",
            Self::FilesEqualizePanes => "equalize_panes",
            Self::FilesSwapPanes => "swap_panes",
            Self::FilesCopyPath => "copy_path",
            Self::FilesSelectPattern => "select_pattern",
            Self::FilesUnselectPattern => "unselect_pattern",
            Self::FilesInvertSelection => "invert_selection",
            Self::FilesSelectAll => "select_all",
            Self::FilesNewFile => "new_file",
            Self::FilesMkdir => "mkdir",
            Self::FilesRename => "rename",
            Self::FilesDelete => "delete",
            Self::FilesChmod => "chmod",
            Self::FilesFilter => "filter",
            Self::FilesFind => "find",
            Self::FilesExitFind => "exit_find",
            Self::FilesCancelOp => "cancel_op",
            Self::FilesGotoPath => "goto_path",
            Self::FilesSort => "sort",
            Self::FilesToggleHidden => "dotfiles",
            Self::FilesToggleDualPane => "dual_pane",
            Self::FilesConnectPane => "connect_pane",
            Self::FilesToggleDiff => "diff",
            Self::FilesContentDiff => "file_diff",
            Self::FilesDirSize => "dir_size",
            Self::FilesWhaleMode => "whale_mode",
            Self::FilesStageToggle => "stage_toggle",
            Self::FilesOpenStaging => "open_staging",
            Self::FilesRunAction => "run_action",
            Self::FilesGitTower => "git_tower",
            Self::FilesGitRevokeTrust => "git_revoke_trust",
            Self::FilesQuitCd => "quit_cd",
            Self::FilesRsyncSync => "rsync",
            Self::FilesDisconnect => "disconnect",
            Self::FilesSsh => "ssh",
            Self::FilesAttach => "attach",
            Self::FilesSplit => "split",
            Self::FilesRefresh => "refresh",

            Self::TunnelToggle => "toggle",
            Self::TunnelNew => "new_tunnel",
            Self::TunnelDelete => "delete",
            Self::TunnelStopAll => "stop_all",

            Self::SnippetRun => "run",
            Self::SnippetCycleScope => "scope",
            Self::SnippetFilterKind => "filter_kind",
            Self::SnippetAdd => "add",
            Self::SnippetEdit => "edit",
            Self::SnippetDelete => "delete",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ActionSpec {
    pub id: ActionId,
    pub label: &'static str,
    pub keywords: &'static str,
    pub category: &'static str,
    pub scope: ActionScope,
    pub default_key: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionAvailability {
    Available { dynamic_label: Option<String> },
    Unavailable { reason: String },
}

impl ActionAvailability {
    pub fn available() -> Self {
        Self::Available {
            dynamic_label: None,
        }
    }

    pub fn available_with(label: impl Into<String>) -> Self {
        Self::Available {
            dynamic_label: Some(label.into()),
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self::Unavailable {
            reason: reason.into(),
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available { .. })
    }
}

pub fn all_actions() -> &'static [ActionSpec] {
    ACTIONS
}

/// Evaluate whether an action can currently run and produce a contextual label (with target host/file).
pub fn evaluate_availability(spec: &ActionSpec, app: &App) -> ActionAvailability {
    let selected_host = app.selected_host();
    let host_alias = selected_host.map(|h| h.alias.as_str());
    let remote_alias = app
        .sftp
        .remote_alias
        .as_deref()
        .filter(|_| app.sftp.remote_client.is_some());
    let active_entry = match app.sftp.active_pane {
        SftpPane::Local => app.sftp.selected_local(),
        SftpPane::Remote => app.sftp.selected_remote(),
    };

    match spec.id {
        // Global
        ActionId::CommandPalette
        | ActionId::History
        | ActionId::EditEthyrConfig
        | ActionId::EditRawEthyrConfig
        | ActionId::Refresh
        | ActionId::Help
        | ActionId::Quit
        | ActionId::CycleTheme
        | ActionId::TabHosts
        | ActionId::TabFiles
        | ActionId::TabTunnels
        | ActionId::TabSnippets => ActionAvailability::available(),

        // Hosts
        ActionId::HostConnect => match host_alias {
            Some(a) => ActionAvailability::available_with(format!("Open SSH on {a}")),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostSftp => match host_alias {
            Some(a) => ActionAvailability::available_with(format!("Open SFTP / Files on {a}")),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostAttach => {
            if app.marked_hosts.len() >= 2 {
                ActionAvailability::available_with(format!(
                    "Attach tmux cluster ({} marked hosts)",
                    app.marked_hosts.len()
                ))
            } else if let Some(a) = host_alias {
                ActionAvailability::available_with(format!("Attach remote tmux on {a}"))
            } else {
                ActionAvailability::unavailable("Select a host first")
            }
        }
        ActionId::HostSessions => match host_alias {
            Some(a) => {
                ActionAvailability::available_with(format!("List remote tmux sessions on {a}"))
            }
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostTailscaleAuth => match selected_host {
            Some(h) if h.tailscale.as_ref().is_some_and(|t| t.tailscale_ssh) => {
                ActionAvailability::available_with(format!(
                    "Run Tailscale SSH check-mode re-auth on {}",
                    h.alias
                ))
            }
            Some(_) => {
                ActionAvailability::unavailable("Selected host does not advertise Tailscale SSH")
            }
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::ToggleInspector => ActionAvailability::available_with(if app.show_inspector {
            "Hide Host Inspector"
        } else {
            "Show Host Inspector"
        }),
        ActionId::HostSearch
        | ActionId::HostManage
        | ActionId::HostAdd
        | ActionId::HostEditRawConfig
        | ActionId::HostPingAll
        | ActionId::HostTagFilter
        | ActionId::HostGroupToggle
        | ActionId::HostSort
        | ActionId::HostToggleGit
        | ActionId::HostToggleTailscaleAll
        | ActionId::HostGlobalRoute
        | ActionId::HostKeyPolicy
        | ActionId::HostReload => ActionAvailability::available(),
        ActionId::HostEdit => match selected_host {
            Some(h) if h.is_tailscale_discovered() => ActionAvailability::available_with(format!(
                "Import Tailscale host {} to config",
                h.alias
            )),
            Some(h) if h.is_included => {
                ActionAvailability::unavailable("Host comes from an included SSH config file")
            }
            Some(h) => ActionAvailability::available_with(format!("Edit host {}", h.alias)),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostDelete => match selected_host {
            Some(h) if h.is_tailscale_discovered() => ActionAvailability::unavailable(
                "Tailscale peers cannot be deleted from ~/.ssh/config",
            ),
            Some(h) if h.is_included => {
                ActionAvailability::unavailable("Host comes from an included SSH config file")
            }
            Some(h) => ActionAvailability::available_with(format!("Delete host {}", h.alias)),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostTelemetry => match host_alias {
            Some(a) => ActionAvailability::available_with(format!("Fetch telemetry for {a}")),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostUserOverride => match host_alias {
            Some(a) => ActionAvailability::available_with(format!("Override session user on {a}")),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostCopyKey => match host_alias {
            Some(a) => ActionAvailability::available_with(format!("Copy SSH public key to {a}")),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostMark => match host_alias {
            Some(a) => ActionAvailability::available_with(format!("Toggle mark on {a}")),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostOpenSnippets => ActionAvailability::available(),
        ActionId::HostPing => match host_alias {
            Some(a) => ActionAvailability::available_with(format!("Ping {a}")),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostPin => match host_alias {
            Some(a) => ActionAvailability::available_with(format!("Pin / Unpin {a}")),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostPerHostRoute => match selected_host {
            Some(h) if crate::ssh::route::has_distinct_tailscale_route(h) => {
                ActionAvailability::available_with(format!("Cycle route policy for {}", h.alias))
            }
            Some(_) => ActionAvailability::unavailable("Host has no dual Config + Tailscale route"),
            None => ActionAvailability::unavailable("Select a host first"),
        },
        ActionId::HostTmuxWindow | ActionId::HostTmuxSplit => {
            if !crate::ssh::tmux::in_local_tmux() {
                ActionAvailability::unavailable("Requires running inside a local tmux session")
            } else if let Some(a) = host_alias {
                let kind = if spec.id == ActionId::HostTmuxWindow {
                    "window"
                } else {
                    "split"
                };
                ActionAvailability::available_with(format!("Open {a} in tmux {kind}"))
            } else {
                ActionAvailability::unavailable("Select a host first")
            }
        }

        // Files / SFTP
        ActionId::OpenBookmarks => {
            if app.sftp.active_pane == SftpPane::Remote
                && remote_alias.is_none()
                && !app.sftp.is_local_dual_pane()
            {
                ActionAvailability::unavailable("Connect SFTP to a remote host first")
            } else {
                ActionAvailability::available()
            }
        }
        ActionId::AddBookmark => {
            if app.sftp.active_pane == SftpPane::Remote
                && remote_alias.is_none()
                && !app.sftp.is_local_dual_pane()
            {
                ActionAvailability::unavailable("Connect SFTP to a remote host first")
            } else {
                let dir = match app.sftp.active_pane {
                    SftpPane::Local => app.sftp.local_dir.display().to_string(),
                    SftpPane::Remote if app.sftp.is_local_dual_pane() => {
                        app.sftp.right_local_dir.display().to_string()
                    }
                    SftpPane::Remote => app.sftp.remote_dir.clone(),
                };
                ActionAvailability::available_with(format!("Bookmark current dir ({dir})"))
            }
        }
        ActionId::FilesPreview => match active_entry {
            Some(e) if !e.is_dir && !e.is_special() => {
                ActionAvailability::available_with(format!("Preview {}", e.name))
            }
            _ => ActionAvailability::unavailable("Select a file in Files tab"),
        },
        ActionId::FilesMiniEdit => match active_entry {
            Some(e) if !e.is_dir && !e.is_special() => {
                ActionAvailability::available_with(format!("Edit {} (built-in editor)", e.name))
            }
            _ => ActionAvailability::unavailable("Select a file in Files tab"),
        },
        ActionId::FilesExternalEdit => match active_entry {
            Some(e) if !e.is_dir && !e.is_special() => {
                ActionAvailability::available_with(format!("Edit {} ($EDITOR)", e.name))
            }
            _ => ActionAvailability::unavailable("Select a file in Files tab"),
        },
        ActionId::FilesTransfer | ActionId::FilesTransferOptions | ActionId::FilesMove => {
            if remote_alias.is_none() && !app.sftp.is_local_dual_pane() {
                ActionAvailability::unavailable("Connect SFTP or open local dual-pane ('p') first")
            } else if active_entry.is_some_and(|e| !e.is_special()) {
                let is_move = spec.id == ActionId::FilesMove;
                let suffix = if spec.id == ActionId::FilesTransferOptions {
                    " (options…)"
                } else {
                    ""
                };
                let dir_label = if app.sftp.is_local_dual_pane() {
                    let verb = if is_move { "Move" } else { "Copy" };
                    match app.sftp.active_pane {
                        SftpPane::Local => format!("{verb} to right local pane{suffix}"),
                        SftpPane::Remote => format!("{verb} to left local pane{suffix}"),
                    }
                } else if is_move {
                    match app.sftp.active_pane {
                        SftpPane::Local => "Move to remote (upload + delete local)".to_string(),
                        SftpPane::Remote => "Move to local (download + delete remote)".to_string(),
                    }
                } else {
                    match app.sftp.active_pane {
                        SftpPane::Local => format!("Upload to remote{suffix}"),
                        SftpPane::Remote => format!("Download to local{suffix}"),
                    }
                };
                ActionAvailability::available_with(dir_label)
            } else {
                ActionAvailability::unavailable("Select a file or directory to transfer")
            }
        }
        ActionId::FilesEqualizePanes => {
            if remote_alias.is_some() || app.sftp.is_local_dual_pane() {
                ActionAvailability::available_with("Open active directory in opposite pane")
            } else {
                ActionAvailability::unavailable("Open local dual-pane ('p') or connect SFTP first")
            }
        }
        ActionId::FilesSwapPanes => {
            if app.sftp.is_local_dual_pane() {
                ActionAvailability::available_with("Swap left and right local panes")
            } else {
                ActionAvailability::unavailable("Available in local dual-pane ('p')")
            }
        }
        ActionId::FilesCopyPath => ActionAvailability::available(),
        ActionId::FilesSelectPattern
        | ActionId::FilesUnselectPattern
        | ActionId::FilesInvertSelection
        | ActionId::FilesSelectAll => ActionAvailability::available(),
        ActionId::FilesExitFind => {
            let panelized = match app.sftp.active_pane {
                SftpPane::Local => app.sftp.local_panelized.is_some(),
                SftpPane::Remote => app.sftp.remote_panelized.is_some(),
            };
            if panelized {
                ActionAvailability::available()
            } else {
                ActionAvailability::unavailable("Active pane is not showing Find results")
            }
        }
        ActionId::FilesCancelOp => {
            if app.sftp.transfer_cancel.is_some()
                || app.sftp.find_cancel.is_some()
                || app.sftp.has_active_dir_size()
                || app.sync.is_some()
            {
                ActionAvailability::available()
            } else {
                ActionAvailability::unavailable("No active transfer, search, du, or sync")
            }
        }
        ActionId::FilesNewFile | ActionId::FilesMkdir | ActionId::FilesGotoPath => {
            if app.sftp.active_pane == SftpPane::Remote
                && remote_alias.is_none()
                && !app.sftp.is_local_dual_pane()
            {
                ActionAvailability::unavailable("Connect SFTP to a remote host first")
            } else {
                ActionAvailability::available()
            }
        }
        ActionId::FilesRename | ActionId::FilesChmod => match active_entry {
            Some(e) if !e.is_special() => {
                let verb = if spec.id == ActionId::FilesRename {
                    "Rename"
                } else {
                    "chmod"
                };
                ActionAvailability::available_with(format!("{verb} {}", e.name))
            }
            _ => ActionAvailability::unavailable("Select a file or directory first"),
        },
        ActionId::FilesDelete => {
            let has_targets = match app.sftp.active_pane {
                SftpPane::Local => !app.sftp.marked_or_selected_local().is_empty(),
                SftpPane::Remote => !app.sftp.marked_or_selected_remote().is_empty(),
            };
            if has_targets {
                let pane = match app.sftp.active_pane {
                    SftpPane::Local => "local",
                    SftpPane::Remote if app.sftp.is_local_dual_pane() => "local",
                    SftpPane::Remote => "remote",
                };
                ActionAvailability::available_with(format!("Delete selected {pane} item(s)"))
            } else {
                ActionAvailability::unavailable("Select a file or directory to delete")
            }
        }
        ActionId::FilesFilter
        | ActionId::FilesFind
        | ActionId::FilesSort
        | ActionId::FilesToggleHidden
        | ActionId::FilesRefresh => ActionAvailability::available(),
        ActionId::FilesToggleDualPane => {
            if app.sftp.has_left_remote() {
                ActionAvailability::available_with("Switch left pane back to Local")
            } else if app.sftp.has_remote() {
                let alias = app.sftp.remote_alias.as_deref().unwrap_or("remote");
                ActionAvailability::available_with(format!(
                    "Open remote dual-pane ({alias} ↔ {alias})"
                ))
            } else if app.sftp.local_dual_pane {
                ActionAvailability::available_with("Close second local pane")
            } else {
                ActionAvailability::available_with("Open local dual-pane")
            }
        }
        ActionId::FilesConnectPane => {
            if app.hosts.is_empty() && !app.sftp.pane_is_remote(app.sftp.active_pane) {
                ActionAvailability::unavailable("No SSH hosts configured")
            } else {
                ActionAvailability::available()
            }
        }
        ActionId::FilesRsyncSync if app.sync.is_some() => {
            ActionAvailability::available_with("Show the directory sync".to_string())
        }
        ActionId::FilesContentDiff => {
            if remote_alias.is_some() || app.sftp.is_local_dual_pane() {
                ActionAvailability::available()
            } else if let Some(entry) = active_entry
                && !entry.is_dir
                && !entry.is_special()
                && app
                    .active_git_radar()
                    .and_then(|r| r.rel_path_for(&entry.path))
                    .is_some()
            {
                ActionAvailability::available_with(format!("Diff {} vs HEAD", entry.name))
            } else {
                ActionAvailability::unavailable(
                    "Connect SFTP, open dual-pane ('p'), or select a Git file",
                )
            }
        }
        ActionId::FilesToggleDiff | ActionId::FilesRsyncSync => {
            if remote_alias.is_some() || app.sftp.is_local_dual_pane() {
                ActionAvailability::available()
            } else {
                ActionAvailability::unavailable("Connect SFTP or open local dual-pane ('p') first")
            }
        }
        ActionId::FilesDirSize
        | ActionId::FilesWhaleMode
        | ActionId::FilesStageToggle
        | ActionId::FilesOpenStaging
        | ActionId::FilesRunAction
        | ActionId::FilesGitTower
        | ActionId::FilesGitRevokeTrust
        | ActionId::FilesQuitCd => ActionAvailability::available(),
        ActionId::FilesDisconnect => match remote_alias {
            Some(a) => ActionAvailability::available_with(format!("Disconnect SFTP ({a})")),
            None => ActionAvailability::unavailable("No active SFTP connection"),
        },
        ActionId::FilesSsh => match remote_alias {
            Some(a) => ActionAvailability::available_with(format!("Open SSH on {a}")),
            None => ActionAvailability::unavailable("No active SFTP connection"),
        },
        ActionId::FilesAttach => match remote_alias {
            Some(a) => ActionAvailability::available_with(format!("Attach remote tmux on {a}")),
            None => ActionAvailability::unavailable("No active SFTP connection"),
        },
        ActionId::FilesSplit => {
            if remote_alias.is_none() {
                ActionAvailability::unavailable("No active SFTP connection")
            } else if !crate::ssh::tmux::in_local_tmux() {
                ActionAvailability::unavailable("Requires running inside a local tmux session")
            } else {
                ActionAvailability::available()
            }
        }

        // Tunnels
        ActionId::TunnelToggle => {
            if app.tunnels.entries(&app.hosts).is_empty() {
                ActionAvailability::unavailable("No tunnels configured")
            } else {
                ActionAvailability::available()
            }
        }
        ActionId::TunnelNew => {
            if app.hosts.is_empty() {
                ActionAvailability::unavailable("Add an SSH host first")
            } else {
                ActionAvailability::available()
            }
        }
        ActionId::TunnelDelete => {
            if app.tunnels.entries(&app.hosts).is_empty() {
                ActionAvailability::unavailable("No tunnel selected")
            } else {
                ActionAvailability::available()
            }
        }
        ActionId::TunnelStopAll => {
            if app.tunnels.active_count() > 0 {
                ActionAvailability::available_with(format!(
                    "Stop all active tunnels ({})",
                    app.tunnels.active_count()
                ))
            } else {
                ActionAvailability::unavailable("No active tunnels running")
            }
        }

        // Snippets
        ActionId::SnippetRun => match app.selected_snippet() {
            Some(s) => ActionAvailability::available_with(format!("Run snippet '{}'", s.name)),
            None => ActionAvailability::unavailable("No snippet selected"),
        },
        ActionId::SnippetCycleScope | ActionId::SnippetFilterKind | ActionId::SnippetAdd => {
            ActionAvailability::available()
        }
        ActionId::SnippetEdit => match app.selected_snippet() {
            Some(s) => ActionAvailability::available_with(format!("Edit snippet '{}'", s.name)),
            None => ActionAvailability::unavailable("No snippet selected"),
        },
        ActionId::SnippetDelete => match app.selected_snippet() {
            Some(s) => ActionAvailability::available_with(format!("Delete snippet '{}'", s.name)),
            None => ActionAvailability::unavailable("No snippet selected"),
        },
    }
}

static ACTIONS: &[ActionSpec] = &[
    // Global
    ActionSpec {
        id: ActionId::CommandPalette,
        label: "Open Command Palette",
        keywords: "palette command search action run",
        category: "Global",
        scope: ActionScope::Global,
        default_key: "ctrl+p",
    },
    ActionSpec {
        id: ActionId::History,
        label: "Connection History",
        keywords: "history recent reconnect ssh sftp tmux",
        category: "Global",
        scope: ActionScope::Global,
        default_key: "ctrl+r",
    },
    ActionSpec {
        id: ActionId::EditEthyrConfig,
        label: "Open Settings & Keybindings",
        keywords: "settings config preferences options toml keybindings theme editor",
        category: "Global",
        scope: ActionScope::Global,
        default_key: ",",
    },
    ActionSpec {
        id: ActionId::EditRawEthyrConfig,
        label: "Edit raw ~/.config/ethyr/config.toml",
        keywords: "config toml raw edit ethyr settings file editor",
        category: "Global",
        scope: ActionScope::Global,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::Refresh,
        label: "Refresh current view",
        keywords: "refresh reload f5 update sync panes hosts tunnels snippets",
        category: "Global",
        scope: ActionScope::Global,
        default_key: "f5",
    },
    ActionSpec {
        id: ActionId::Help,
        label: "Show Keybindings & Help",
        keywords: "help shortcuts keys manual",
        category: "Global",
        scope: ActionScope::Global,
        default_key: "?",
    },
    ActionSpec {
        id: ActionId::Quit,
        label: "Quit ethyr",
        keywords: "quit exit close",
        category: "Global",
        scope: ActionScope::Global,
        default_key: "q",
    },
    ActionSpec {
        id: ActionId::CycleTheme,
        label: "Cycle Color Theme",
        keywords: "theme color catppuccin tokyo gruvbox nord dracula latte light ansi terminal",
        category: "Global",
        scope: ActionScope::Global,
        default_key: "f8",
    },
    ActionSpec {
        id: ActionId::TabHosts,
        label: "Go to Hosts tab",
        keywords: "tab hosts servers inventory",
        category: "Navigation",
        scope: ActionScope::Global,
        default_key: "1",
    },
    ActionSpec {
        id: ActionId::TabFiles,
        label: "Go to Files / SFTP tab",
        keywords: "tab files sftp explorer",
        category: "Navigation",
        scope: ActionScope::Global,
        default_key: "2",
    },
    ActionSpec {
        id: ActionId::TabTunnels,
        label: "Go to Tunnels tab",
        keywords: "tab tunnels port forward socks",
        category: "Navigation",
        scope: ActionScope::Global,
        default_key: "3",
    },
    ActionSpec {
        id: ActionId::TabSnippets,
        label: "Go to Snippets tab",
        keywords: "tab snippets commands multi-host",
        category: "Navigation",
        scope: ActionScope::Global,
        default_key: "4",
    },
    // Hosts
    ActionSpec {
        id: ActionId::HostConnect,
        label: "Connect via SSH",
        keywords: "ssh connect shell terminal login",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "enter",
    },
    ActionSpec {
        id: ActionId::HostSftp,
        label: "Open SFTP / Files on host",
        keywords: "sftp files transfer browse remote",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "f",
    },
    ActionSpec {
        id: ActionId::HostAttach,
        label: "Attach remote tmux / cluster",
        keywords: "tmux attach cluster panes session",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "a",
    },
    ActionSpec {
        id: ActionId::HostSessions,
        label: "Manage remote tmux sessions",
        keywords: "tmux sessions list kill rename",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "S",
    },
    ActionSpec {
        id: ActionId::ToggleInspector,
        label: "Toggle Host Inspector panel",
        keywords: "inspector details panel sidebar collapse",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "I",
    },
    ActionSpec {
        id: ActionId::HostSearch,
        label: "Search hosts",
        keywords: "search filter fuzzy tag user host tailscale",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "/",
    },
    ActionSpec {
        id: ActionId::HostManage,
        label: "Manage hosts (add, edit, delete)",
        keywords: "manage hosts ssh config add new edit delete remove",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "h",
    },
    ActionSpec {
        id: ActionId::HostAdd,
        label: "Add new SSH host",
        keywords: "add new host create ssh config",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::HostEdit,
        label: "Edit selected SSH host",
        keywords: "edit modify import tailscale host config",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "e",
    },
    ActionSpec {
        id: ActionId::HostEditRawConfig,
        label: "Edit raw ~/.ssh/config",
        keywords: "ssh config raw file editor",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::HostDelete,
        label: "Delete selected SSH host",
        keywords: "delete remove host destructive",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::HostTelemetry,
        label: "Fetch host telemetry (CPU/RAM/Disk)",
        keywords: "telemetry stats cpu ram disk uptime",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "i",
    },
    ActionSpec {
        id: ActionId::HostUserOverride,
        label: "Override SSH user for session",
        keywords: "user username login override account",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "u",
    },
    ActionSpec {
        id: ActionId::HostCopyKey,
        label: "Copy SSH public key (ssh-copy-id)",
        keywords: "key copy ssh-copy-id authorized_keys identity",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "c",
    },
    ActionSpec {
        id: ActionId::HostMark,
        label: "Mark / Unmark host",
        keywords: "mark select multi-host cluster snippet",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "space",
    },
    ActionSpec {
        id: ActionId::HostOpenSnippets,
        label: "Run snippets for host(s)",
        keywords: "snippets run execute multi-host",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::HostPing,
        label: "Ping selected host",
        keywords: "ping latency check probe",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "p",
    },
    ActionSpec {
        id: ActionId::HostPingAll,
        label: "Ping all visible hosts",
        keywords: "ping all latency probe batch",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "P",
    },
    ActionSpec {
        id: ActionId::HostPin,
        label: "Pin / Unpin selected host",
        keywords: "pin favorite star top",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "*",
    },
    ActionSpec {
        id: ActionId::HostTagFilter,
        label: "Cycle tag filter",
        keywords: "tag filter prod staging",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "g",
    },
    ActionSpec {
        id: ActionId::HostGroupToggle,
        label: "Cycle host grouping mode",
        keywords: "group logical hostname auto flat alias",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "O",
    },
    ActionSpec {
        id: ActionId::HostSort,
        label: "Cycle host sort order",
        keywords: "sort alias recent latency",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "o",
    },
    ActionSpec {
        id: ActionId::HostToggleGit,
        label: "Hide / Show Git hosts",
        keywords: "git github gitlab hide show filter",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::HostToggleTailscaleAll,
        label: "Toggle all Tailscale peers",
        keywords: "tailscale peers all ssh nodes",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "V",
    },
    ActionSpec {
        id: ActionId::HostTailscaleAuth,
        label: "Re-authenticate Tailscale SSH (check mode)",
        keywords: "tailscale ssh check auth url reauth browser login",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::HostGlobalRoute,
        label: "Cycle global route policy",
        keywords: "route lan tailscale policy global",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "L",
    },
    ActionSpec {
        id: ActionId::HostPerHostRoute,
        label: "Cycle per-host route policy",
        keywords: "route host lan tailscale override",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "R",
    },
    ActionSpec {
        id: ActionId::HostKeyPolicy,
        label: "Cycle host key policy (inherit / accept-new / ask)",
        keywords: "host key checking strict known_hosts security",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::HostTmuxWindow,
        label: "Open SSH in local tmux window",
        keywords: "tmux window ssh local",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "w",
    },
    ActionSpec {
        id: ActionId::HostTmuxSplit,
        label: "Open SSH in local tmux split",
        keywords: "tmux split pane ssh local",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "|",
    },
    ActionSpec {
        id: ActionId::HostReload,
        label: "Reload SSH config & Tailscale peers",
        keywords: "reload refresh config tailscale",
        category: "Hosts",
        scope: ActionScope::Hosts,
        default_key: "",
    },
    // Files / SFTP
    ActionSpec {
        id: ActionId::OpenBookmarks,
        label: "Open SFTP / Local Bookmarks",
        keywords: "bookmarks favorites directory jump sftp",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "b",
    },
    ActionSpec {
        id: ActionId::AddBookmark,
        label: "Bookmark current directory",
        keywords: "bookmark save add favorite directory",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "ctrl+b",
    },
    ActionSpec {
        id: ActionId::FilesPreview,
        label: "Preview selected file",
        keywords: "preview view read hex text file",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "v",
    },
    ActionSpec {
        id: ActionId::FilesMiniEdit,
        label: "Edit file in built-in editor",
        keywords: "edit mini editor file text syntax",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "e",
    },
    ActionSpec {
        id: ActionId::FilesExternalEdit,
        label: "Edit file in external $EDITOR",
        keywords: "edit external editor vim nvim nano",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "E",
    },
    ActionSpec {
        id: ActionId::FilesTransfer,
        label: "Copy / Transfer selected items",
        keywords: "transfer upload download copy sftp local",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "c",
    },
    ActionSpec {
        id: ActionId::FilesTransferOptions,
        label: "Copy / Transfer with options…",
        keywords: "transfer upload download copy options preserve permissions chmod timestamps",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "C",
    },
    ActionSpec {
        id: ActionId::FilesMove,
        label: "Move selected items to opposite pane",
        keywords: "move mv transfer cut paste sftp local",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "m",
    },
    ActionSpec {
        id: ActionId::FilesEqualizePanes,
        label: "Equalize panes (open same directory in opposite pane)",
        keywords: "equalize same dir mirror panel commander",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "=",
    },
    ActionSpec {
        id: ActionId::FilesSwapPanes,
        label: "Swap left and right local panes",
        keywords: "swap invert flip panes commander",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "ctrl+u",
    },
    ActionSpec {
        id: ActionId::FilesCopyPath,
        label: "Copy full path to clipboard",
        keywords: "copy yank path clipboard osc52",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "Y",
    },
    ActionSpec {
        id: ActionId::FilesSelectPattern,
        label: "Select files matching glob pattern",
        keywords: "select mark glob pattern wildcard filter",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "+",
    },
    ActionSpec {
        id: ActionId::FilesUnselectPattern,
        label: "Unselect files matching glob pattern",
        keywords: "unselect deselect unmark glob pattern wildcard",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "-",
    },
    ActionSpec {
        id: ActionId::FilesInvertSelection,
        label: "Mark all / Invert the marks",
        keywords: "invert toggle selection mark reverse",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "*",
    },
    ActionSpec {
        id: ActionId::FilesSelectAll,
        label: "Select / Clear all visible entries",
        keywords: "select all mark unmark every files pane",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::FilesNewFile,
        label: "Create new file",
        keywords: "new file touch create",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "a",
    },
    ActionSpec {
        id: ActionId::FilesMkdir,
        label: "Create new directory (mkdir)",
        keywords: "mkdir new directory folder create",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "N",
    },
    ActionSpec {
        id: ActionId::FilesRename,
        label: "Rename selected entry",
        keywords: "rename move file directory",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "r",
    },
    ActionSpec {
        id: ActionId::FilesDelete,
        label: "Delete selected file(s)",
        keywords: "delete remove rm destructive file directory",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "d",
    },
    ActionSpec {
        id: ActionId::FilesChmod,
        label: "Change permissions (chmod)",
        keywords: "chmod permissions octal mode",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "M",
    },
    ActionSpec {
        id: ActionId::FilesFilter,
        label: "Filter active pane",
        keywords: "filter search files pane",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "/",
    },
    ActionSpec {
        id: ActionId::FilesFind,
        label: "Find files recursively (name, content)",
        keywords: "find search recursive grep panelize glob files",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "f",
    },
    ActionSpec {
        id: ActionId::FilesExitFind,
        label: "Exit recursive Find view",
        keywords: "exit leave close find panelize search results",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::FilesCancelOp,
        label: "Cancel active transfer, Find, du, or sync",
        keywords: "cancel stop abort transfer find du sync background",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "ctrl+x",
    },
    ActionSpec {
        id: ActionId::FilesGotoPath,
        label: "Go to directory (cd)",
        keywords: "cd goto jump path directory",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "g",
    },
    ActionSpec {
        id: ActionId::FilesSort,
        label: "Cycle file sort order",
        keywords: "sort name size modified",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "o",
    },
    ActionSpec {
        id: ActionId::FilesToggleHidden,
        label: "Toggle hidden dotfiles",
        keywords: "dotfiles hidden show hide",
        category: "Files",
        scope: ActionScope::Files,
        default_key: ".",
    },
    ActionSpec {
        id: ActionId::FilesToggleDualPane,
        label: "Toggle dual-pane (Local↔Local / Remote↔Remote)",
        keywords: "dual pane split local remote second panel side by side",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "p",
    },
    ActionSpec {
        id: ActionId::FilesConnectPane,
        label: "Connect / switch pane host (Remote↔Remote)",
        keywords: "host connect switch pane remote local sftp server",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "H",
    },
    ActionSpec {
        id: ActionId::FilesToggleDiff,
        label: "Toggle Local vs Remote Diff",
        keywords: "diff compare local remote sync directory",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "D",
    },
    ActionSpec {
        id: ActionId::FilesContentDiff,
        label: "Compare file contents between panes (File Diff)",
        keywords: "diff file content compare lines unified side by side",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "F",
    },
    ActionSpec {
        id: ActionId::FilesDirSize,
        label: "Calculate directory size (du)",
        keywords: "size du disk usage directory folder space",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::FilesWhaleMode,
        label: "Toggle disk usage (size bars, largest first)",
        keywords: "whale spotting usage bars space du size broot",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "w",
    },
    ActionSpec {
        id: ActionId::FilesStageToggle,
        label: "Add to / Remove from the basket",
        keywords: "stage unstage collect multi-directory mark broot",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "t",
    },
    ActionSpec {
        id: ActionId::FilesOpenStaging,
        label: "Open the basket (files collected across directories)",
        keywords: "staging area batch copy move delete broot",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "ctrl+t",
    },
    ActionSpec {
        id: ActionId::FilesRunAction,
        label: "Run a file action or snippet",
        keywords: "action snippet verb shell command tar archive checksum broot",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "!",
    },
    ActionSpec {
        id: ActionId::FilesGitTower,
        label: "Git Control Tower",
        keywords: "git status dirty diff graph branch tag worktree ai review tower",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "G",
    },
    ActionSpec {
        id: ActionId::FilesGitRevokeTrust,
        label: "Stop trusting this Git repository",
        keywords: "git trust revoke untrust filter security",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "",
    },
    ActionSpec {
        id: ActionId::FilesQuitCd,
        label: "Leave the shell in this directory and quit (cd on quit)",
        keywords: "cd quit shell directory print-dir broot",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "alt+enter",
    },
    ActionSpec {
        id: ActionId::FilesRsyncSync,
        label: "Sync directories with rsync",
        keywords: "rsync sync mirror push pull",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "y",
    },
    ActionSpec {
        id: ActionId::FilesDisconnect,
        label: "Disconnect SFTP session",
        keywords: "disconnect close remote sftp",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "x",
    },
    ActionSpec {
        id: ActionId::FilesSsh,
        label: "Open SSH on connected SFTP host",
        keywords: "ssh shell connected host",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "s",
    },
    ActionSpec {
        id: ActionId::FilesAttach,
        label: "Attach tmux on connected SFTP host",
        keywords: "tmux attach connected host",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "A",
    },
    ActionSpec {
        id: ActionId::FilesSplit,
        label: "Open SSH tmux split beside Files",
        keywords: "tmux split pane ssh sftp",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "|",
    },
    ActionSpec {
        id: ActionId::FilesRefresh,
        label: "Refresh local & remote panes",
        keywords: "refresh reload panes directory",
        category: "Files",
        scope: ActionScope::Files,
        default_key: "",
    },
    // Tunnels
    ActionSpec {
        id: ActionId::TunnelToggle,
        label: "Start / Stop selected tunnel",
        keywords: "tunnel start stop toggle forward",
        category: "Tunnels",
        scope: ActionScope::Tunnels,
        default_key: "enter",
    },
    ActionSpec {
        id: ActionId::TunnelNew,
        label: "Create new SSH tunnel",
        keywords: "tunnel new add local remote socks",
        category: "Tunnels",
        scope: ActionScope::Tunnels,
        default_key: "a",
    },
    ActionSpec {
        id: ActionId::TunnelDelete,
        label: "Delete selected tunnel",
        keywords: "tunnel delete remove destructive",
        category: "Tunnels",
        scope: ActionScope::Tunnels,
        default_key: "d",
    },
    ActionSpec {
        id: ActionId::TunnelStopAll,
        label: "Stop all active tunnels",
        keywords: "tunnel stop all kill",
        category: "Tunnels",
        scope: ActionScope::Tunnels,
        default_key: "X",
    },
    // Snippets
    ActionSpec {
        id: ActionId::SnippetRun,
        label: "Run selected snippet",
        keywords: "snippet run execute command",
        category: "Snippets",
        scope: ActionScope::Snippets,
        default_key: "enter",
    },
    ActionSpec {
        id: ActionId::SnippetCycleScope,
        label: "Cycle snippet target scope",
        keywords: "snippet scope targets hosts tag marked",
        category: "Snippets",
        scope: ActionScope::Snippets,
        default_key: "t",
    },
    ActionSpec {
        id: ActionId::SnippetFilterKind,
        label: "Filter snippets by kind (All / Host / File)",
        keywords: "snippet filter kind type host file all",
        category: "Snippets",
        scope: ActionScope::Snippets,
        default_key: "f",
    },
    ActionSpec {
        id: ActionId::SnippetAdd,
        label: "Add new snippet",
        keywords: "snippet add new create",
        category: "Snippets",
        scope: ActionScope::Snippets,
        default_key: "a",
    },
    ActionSpec {
        id: ActionId::SnippetEdit,
        label: "Edit selected snippet",
        keywords: "snippet edit modify",
        category: "Snippets",
        scope: ActionScope::Snippets,
        default_key: "e",
    },
    ActionSpec {
        id: ActionId::SnippetDelete,
        label: "Delete selected snippet",
        keywords: "snippet delete remove destructive",
        category: "Snippets",
        scope: ActionScope::Snippets,
        default_key: "d",
    },
];
