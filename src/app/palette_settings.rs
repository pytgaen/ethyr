use super::*;

impl App {
    /// Unified action dispatcher shared by keyboard shortcuts, custom keybindings, and Command Palette.
    pub fn execute_action(&mut self, action: ActionId) {
        let dual_pane = self.sftp.is_dual_pane();
        let right_local = self.sftp.is_local_dual_pane();
        if !dual_pane {
            self.sftp.active_pane = SftpPane::Local;
        }
        // Automatically switch to the Files tab when a Files action is triggered cross-tab
        // (e.g. from the Command Palette while on Hosts/Tunnels/Snippets).
        if matches!(
            action,
            ActionId::OpenBookmarks
                | ActionId::AddBookmark
                | ActionId::FilesPreview
                | ActionId::FilesMiniEdit
                | ActionId::FilesExternalEdit
                | ActionId::FilesTransfer
                | ActionId::FilesTransferOptions
                | ActionId::FilesMove
                | ActionId::FilesEqualizePanes
                | ActionId::FilesSwapPanes
                | ActionId::FilesCopyPath
                | ActionId::FilesSelectPattern
                | ActionId::FilesUnselectPattern
                | ActionId::FilesInvertSelection
                | ActionId::FilesSelectAll
                | ActionId::FilesNewFile
                | ActionId::FilesMkdir
                | ActionId::FilesRename
                | ActionId::FilesDelete
                | ActionId::FilesChmod
                | ActionId::FilesFilter
                | ActionId::FilesFind
                | ActionId::FilesExitFind
                | ActionId::FilesCancelOp
                | ActionId::FilesGotoPath
                | ActionId::FilesSort
                | ActionId::FilesToggleHidden
                | ActionId::FilesToggleDualPane
                | ActionId::FilesToggleDiff
                | ActionId::FilesContentDiff
                | ActionId::FilesDirSize
                | ActionId::FilesWhaleMode
                | ActionId::FilesStageToggle
                | ActionId::FilesOpenStaging
                | ActionId::FilesRunAction
                | ActionId::FilesGitTower
                | ActionId::FilesGitRevokeTrust
                | ActionId::FilesRsyncSync
                | ActionId::FilesDisconnect
                | ActionId::FilesSsh
                | ActionId::FilesAttach
                | ActionId::FilesSplit
                | ActionId::FilesRefresh
        ) {
            self.active_tab = ActiveTab::Sftp;
        }

        match action {
            // Global
            ActionId::CommandPalette => self.open_command_palette(),
            ActionId::History => self.open_history_modal(),
            ActionId::EditEthyrConfig => self.open_settings_modal(),
            ActionId::EditRawEthyrConfig => self.open_ethyr_config_in_mini_editor(),
            ActionId::Refresh => match self.active_tab {
                ActiveTab::Hosts => self.execute_action(ActionId::HostReload),
                ActiveTab::Sftp => self.execute_action(ActionId::FilesRefresh),
                ActiveTab::Tunnels => {
                    let _ = self.tunnels.poll_statuses();
                    self.reload_config();
                    self.clamp_selections();
                    self.set_info("Refreshed tunnels & SSH config");
                }
                ActiveTab::Snippets => {
                    self.snippets = SnippetStore::load();
                    self.clamp_selections();
                    self.set_info(format!(
                        "Reloaded {} snippet(s)",
                        self.snippets.snippets.len()
                    ));
                }
            },
            ActionId::Help => self.modal = Modal::Help(HelpState::default()),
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
            ActionId::HostManage => {
                self.modal = Modal::HostManage(HostManageState {
                    alias: self.selected_host().map(|host| host.alias.clone()),
                    selected: 0,
                });
            }
            ActionId::HostAdd => {
                self.modal = Modal::HostForm(HostFormState::new_host());
            }
            ActionId::HostEdit => {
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
            ActionId::HostEditRawConfig => self.open_raw_ssh_config_in_mini_editor(),
            ActionId::HostDelete => {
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
                            guard: self.guard_for_host(&host.alias),
                            action: DeleteAction::Host { alias: host.alias },
                        };
                    }
                }
            }
            ActionId::HostTelemetry => {
                if let Some(host) = self.selected_host().cloned() {
                    self.trigger_telemetry(host);
                }
            }
            ActionId::HostUserOverride => {
                if let Some(host) = self.selected_host().cloned() {
                    let local_user = current_os_user().unwrap_or_else(|| "local".to_string());
                    let current_user = host.effective_user().unwrap_or("").to_string();
                    self.modal = Modal::input_selected(
                        format!("Session User Override — {}", host.alias),
                        format!(
                            "Username for this session (Ctrl+D: '{local_user}', Ctrl+U/empty: reset):"
                        ),
                        current_user,
                        InputAction::OverrideHostUser { alias: host.alias },
                    );
                }
            }
            ActionId::HostCopyKey => {
                if let Some(host) = self.selected_host().cloned() {
                    self.open_copy_key_modal(&host, None);
                }
            }
            ActionId::HostMark => {
                let count = self.filtered_host_indices().len();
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
            ActionId::HostPing => {
                if let Some(host) = self.selected_host().cloned() {
                    self.trigger_ping(host);
                }
            }
            ActionId::HostPingAll => {
                let targets: Vec<SshHost> = self
                    .filtered_host_indices()
                    .into_iter()
                    .filter_map(|i| self.hosts.get(i).cloned())
                    .collect();
                let n = targets.len();
                self.trigger_ping_many(targets);
                self.set_info(format!("Pinging {n} host(s)..."));
            }
            ActionId::HostPin => {
                if let Some(host) = self.selected_host().cloned() {
                    let alias = host.alias.clone();
                    let pinned = self.local_state.toggle_pin(&alias);
                    self.select_host(&alias);
                    let verb = if pinned { "Pinned" } else { "Unpinned" };
                    self.set_info(format!("{verb} '{alias}'"));
                }
            }
            ActionId::HostTagFilter => {
                let tags = self.all_tags();
                if tags.is_empty() {
                    let edit_key = self.settings.keybindings.label_for(ActionId::HostEdit);
                    self.set_info(format!(
                        "No tags found (add `# tags: prod, db` in ~/.ssh/config or via '{edit_key}')"
                    ));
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
            ActionId::HostGroupToggle => {
                self.group_by = self.group_by.next();
                self.clamp_selections();
                let suffix = if self.settings.group_by.is_pinned_by_toml() {
                    " (session only — set in config.toml)"
                } else {
                    ""
                };
                self.set_info(format!(
                    "Hosts view: {}{suffix}",
                    self.group_by.status_label()
                ));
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
                self.show_all_tailscale = !self.show_all_tailscale;
                self.rebuild_merged_hosts();
                self.set_info(if self.show_all_tailscale {
                    "Tailscale: showing ALL peers (including non-SSH nodes)"
                } else {
                    "Tailscale: showing Tailscale SSH peers only"
                });
            }
            ActionId::HostTailscaleAuth => {
                if let Some(host) = self.selected_host().cloned() {
                    let target = if host.tailscale.as_ref().is_some_and(|t| t.tailscale_ssh)
                        && route::has_distinct_tailscale_route(&host)
                    {
                        route::tailscale_fallback_target(&host)
                            .unwrap_or_else(|| self.effective_ssh_target(&host))
                    } else {
                        self.effective_ssh_target(&host)
                    };
                    self.start_tailscale_auth(host.alias, target, TailscaleAuthRetry::None);
                } else {
                    self.set_error("No host selected");
                }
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
            ActionId::HostKeyPolicy => {
                let next = self.host_key_policy().next();
                self.cli_host_key_override = None;
                if self.settings.host_key_policy.is_pinned_by_toml() {
                    self.session_host_key_override = Some(next);
                    self.set_info(format!(
                        "Host key checking: {} (session only — set in config.toml)",
                        next.long_label()
                    ));
                } else {
                    self.session_host_key_override = None;
                    self.local_state.set_host_key_policy(next);
                    self.settings.host_key_policy.value = next;
                    self.set_info(format!("Host key checking: {} (saved)", next.long_label()));
                }
            }
            ActionId::HostTmuxWindow => {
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
            ActionId::HostTmuxSplit => {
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
            ActionId::HostReload => {
                self.reload_config();
                self.trigger_tailscale_refresh();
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
                self.modal = Modal::input(
                    "Select by Pattern",
                    "Glob pattern (e.g. *.log, *.{yml,yaml}, test_*):",
                    "",
                    InputAction::SelectPattern,
                );
            }
            ActionId::FilesUnselectPattern => {
                self.modal = Modal::input(
                    "Unselect by Pattern",
                    "Glob pattern to unmark (e.g. *.tmp, *.bak):",
                    "",
                    InputAction::UnselectPattern,
                );
            }
            ActionId::FilesInvertSelection => self.invert_active_selection(),
            ActionId::FilesSelectAll => match self.sftp.active_pane {
                SftpPane::Local => {
                    let visible_paths: Vec<String> = self
                        .sftp
                        .visible_local_entries()
                        .into_iter()
                        .filter(|e| !e.is_special())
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
                        .filter(|e| !e.is_special())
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
            ActionId::FilesNewFile => {
                let pane = self.sftp.active_pane;
                if self.sftp.pane_is_remote(pane) {
                    if self.sftp.pane_remote_client(pane).is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::input(
                        "New Remote File",
                        "File name:",
                        "",
                        InputAction::NewFileRemote(pane),
                    );
                } else {
                    let title = if pane == SftpPane::Remote {
                        "New Local File (Right)"
                    } else {
                        "New Local File"
                    };
                    self.modal =
                        Modal::input(title, "File name:", "", InputAction::NewFileLocal(pane));
                }
            }
            ActionId::FilesMkdir => {
                let pane = self.sftp.active_pane;
                if self.sftp.pane_is_remote(pane) {
                    if self.sftp.pane_remote_client(pane).is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::input(
                        "New Remote Directory",
                        "Directory name:",
                        "",
                        InputAction::MkdirRemote(pane),
                    );
                } else {
                    let title = if pane == SftpPane::Remote {
                        "New Local Directory (Right)"
                    } else {
                        "New Local Directory"
                    };
                    self.modal =
                        Modal::input(title, "Directory name:", "", InputAction::MkdirLocal(pane));
                }
            }
            ActionId::FilesRename => {
                let pane = self.sftp.active_pane;
                let entry = match pane {
                    SftpPane::Local => self.sftp.selected_local().cloned(),
                    SftpPane::Remote => self.sftp.selected_remote().cloned(),
                };
                if let Some(entry) = entry
                    && !entry.is_special()
                {
                    if self.sftp.pane_is_remote(pane) {
                        self.modal = Modal::input_selected(
                            "Rename Remote Entry",
                            "New name:",
                            entry.name,
                            InputAction::RenameRemote {
                                pane,
                                old_path: entry.path,
                            },
                        );
                    } else {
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
            }
            ActionId::FilesDelete => {
                let pane = self.sftp.active_pane;
                let targets = match pane {
                    SftpPane::Local => self.sftp.marked_or_selected_local(),
                    SftpPane::Remote => self.sftp.marked_or_selected_remote(),
                };
                if !targets.is_empty() {
                    if self.sftp.pane_is_remote(pane) {
                        let alias = self
                            .sftp
                            .pane_remote_alias(pane)
                            .unwrap_or_default()
                            .to_string();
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
                                pane,
                                connection: self.sftp.pane_remote_client(pane).map(|c| c.id),
                                alias,
                                entries: targets.into_iter().map(|e| (e.path, e.name)).collect(),
                            },
                        };
                    } else {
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
            }
            ActionId::FilesChmod => {
                let pane = self.sftp.active_pane;
                let entry = match pane {
                    SftpPane::Local => self.sftp.selected_local().cloned(),
                    SftpPane::Remote => self.sftp.selected_remote().cloned(),
                };
                if let Some(entry) = entry
                    && !entry.is_special()
                {
                    if self.sftp.pane_is_remote(pane) {
                        self.modal = Modal::input_selected(
                            format!("chmod (Remote): {}", entry.name),
                            "Octal permissions (e.g. 0644, 0755):",
                            entry.octal_mode(),
                            InputAction::ChmodRemote {
                                pane,
                                path: entry.path,
                                name: entry.name,
                            },
                        );
                    } else {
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
            }
            ActionId::FilesFilter => {
                self.sftp.filter_active = true;
            }
            ActionId::FilesFind => self.open_find_modal(),
            ActionId::FilesExitFind => match self.sftp.active_pane {
                SftpPane::Local => {
                    if self.sftp.local_panelized.take().is_some() {
                        self.sftp.local_marked.clear();
                        self.sftp.local_selected = 0;
                        self.sftp.rebuild_hidden_summary(SftpPane::Local);
                        self.sftp.clamp_selections();
                        self.ensure_whale_sizes_current();
                        self.set_info("Exited Find view");
                    }
                }
                SftpPane::Remote => {
                    if self.sftp.remote_panelized.take().is_some() {
                        self.sftp.remote_marked.clear();
                        self.sftp.remote_selected = 0;
                        self.sftp.rebuild_hidden_summary(SftpPane::Remote);
                        self.sftp.clamp_selections();
                        self.ensure_whale_sizes_current();
                        self.set_info("Exited Find view");
                    }
                }
            },
            ActionId::FilesCancelOp => {
                if let Some(cancel) = &self.sftp.transfer_cancel {
                    cancel.store(true, Ordering::Relaxed);
                    self.set_info("Cancelling active transfer...");
                } else if let Some(cancel) = self.sftp.find_cancel.take() {
                    cancel.store(true, Ordering::Relaxed);
                    self.sftp.busy_label = None;
                    self.set_info("Cancelled recursive search");
                } else if self.sftp.has_active_dir_size() {
                    self.sftp.cancel_all_dir_sizes();
                    self.set_info("Cancelled directory size calculation");
                } else {
                    self.stop_sync();
                }
            }
            ActionId::FilesGotoPath => {
                let pane = self.sftp.active_pane;
                if self.sftp.pane_is_remote(pane) {
                    if self.sftp.pane_remote_client(pane).is_none() {
                        self.set_error("Not connected to a remote host");
                        return;
                    }
                    self.modal = Modal::input_selected(
                        "Go to Remote Directory",
                        "Remote path (supports ~ and relative paths):",
                        self.sftp.pane_remote_dir(pane).to_string(),
                        InputAction::GoToRemotePath(pane),
                    );
                } else {
                    let (title, dir) = match pane {
                        SftpPane::Local => ("Go to Local Directory", &self.sftp.local_dir),
                        SftpPane::Remote => {
                            ("Go to Local Directory (Right)", &self.sftp.right_local_dir)
                        }
                    };
                    self.modal = Modal::input_selected(
                        title,
                        "Path (supports ~ and relative paths):",
                        dir.display().to_string(),
                        InputAction::GoToLocalPath(pane),
                    );
                }
            }
            ActionId::FilesSort => {
                self.sftp.sort_before_whale = None;
                self.sftp.keeping_selection(|sftp| {
                    sftp.sort = sftp.sort.next();
                    sftp.apply_sort();
                });
                self.set_info(format!("Files sort: {}", self.sftp.sort.label()));
            }
            ActionId::FilesToggleHidden => {
                self.sftp.keeping_selection(|sftp| {
                    sftp.show_hidden = !sftp.show_hidden;
                    let _ = sftp.refresh_all_local();
                    sftp.rebuild_hidden_summary(SftpPane::Local);
                    sftp.rebuild_hidden_summary(SftpPane::Remote);
                });
                self.trigger_remote_refresh();
                self.ensure_whale_sizes_current();
                self.set_info(if self.sftp.show_hidden {
                    "Showing hidden files"
                } else {
                    "Hiding dotfiles"
                });
            }
            ActionId::FilesToggleDualPane => {
                if self.sftp.remote_failure.is_some() {
                    self.disconnect_pane_to_local(SftpPane::Remote);
                }
                if self.sftp.has_remote() {
                    self.toggle_remote_dual_pane();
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
            ActionId::FilesConnectPane => self.open_pane_host_picker(),
            ActionId::FilesToggleDiff => {
                if self.sftp.remote_client.is_none() && !right_local {
                    let dual_key = self
                        .settings
                        .keybindings
                        .label_for(ActionId::FilesToggleDualPane);
                    self.set_error(format!(
                        "Connect SFTP or open local dual-pane ('{dual_key}') to compare panes"
                    ));
                } else {
                    self.sftp.diff_mode = !self.sftp.diff_mode;
                    self.set_info(if self.sftp.diff_mode {
                        "Diff mode ON (+ only here, ▲ newer, ▼ older, ≠ diff size)"
                    } else {
                        "Diff mode OFF"
                    });
                }
            }
            ActionId::FilesContentDiff => self.trigger_file_diff(),
            ActionId::FilesDirSize => self.trigger_dir_size(),
            ActionId::FilesWhaleMode => self.toggle_whale_mode(),
            ActionId::FilesRunAction => self.open_file_action_picker_from_pane(),
            ActionId::FilesGitTower => self.open_git_tower(),
            ActionId::FilesGitRevokeTrust => self.revoke_git_trust(),
            ActionId::FilesStageToggle => self.toggle_stage_active(),
            ActionId::FilesOpenStaging => self.open_staging_modal(),
            ActionId::FilesQuitCd => self.trigger_quit_cd(),
            ActionId::FilesRsyncSync => {
                if self.sync.is_some() {
                    self.modal = Modal::SyncRun;
                } else if right_local {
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
                        ssh_target: route::SshTarget::default(),
                        local_dir: left.display().to_string(),
                        remote_dir: right.display().to_string(),
                        dry_run: false,
                        delete_extra: false,
                        keep_newer: true,
                        preserve_permissions: preserve.permissions,
                        preserve_timestamps: preserve.timestamps,
                        watch: false,
                    });
                } else {
                    let Some(alias) = self.sftp.remote_alias.clone() else {
                        let dual_key = self
                            .settings
                            .keybindings
                            .label_for(ActionId::FilesToggleDualPane);
                        self.set_error(format!(
                            "Connect SFTP or open local dual-pane ('{dual_key}') before running rsync sync"
                        ));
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
            }
            ActionId::FilesDisconnect => {
                let pane = if self.sftp.pane_is_remote(self.sftp.active_pane) {
                    self.sftp.active_pane
                } else {
                    SftpPane::Remote
                };
                self.disconnect_pane_to_local(pane);
            }
            ActionId::FilesSsh => {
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
                    let sftp_key = self.settings.keybindings.label_for(ActionId::HostSftp);
                    self.set_info(format!(
                        "Select a host in [1] Hosts and press '{sftp_key}' to connect SFTP"
                    ));
                }
            }
            ActionId::FilesAttach => {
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
                    let sftp_key = self.settings.keybindings.label_for(ActionId::HostSftp);
                    self.set_info(format!(
                        "Select a host in [1] Hosts and press '{sftp_key}' to connect SFTP"
                    ));
                }
            }
            ActionId::FilesSplit => {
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
            ActionId::FilesRefresh => {
                let failed = [SftpPane::Remote, SftpPane::Local]
                    .into_iter()
                    .find(|pane| self.sftp.pane_failure(*pane).is_some());
                if let Some(pane) = failed {
                    self.retry_connection(pane);
                } else if self.sftp.connection_lost() {
                    let alias = self.sftp.remote_alias.clone().unwrap_or_default();
                    let Some(host) = self.host_by_alias(&alias).cloned() else {
                        self.set_error(format!("Host '{alias}' is no longer in the inventory"));
                        return;
                    };
                    self.connect_sftp(&host);
                    self.sftp.used_while_connecting = true;
                } else {
                    self.sftp.invalidate_pane_dir_sizes(SftpPane::Local);
                    self.sftp.invalidate_pane_dir_sizes(SftpPane::Remote);
                    self.sftp.local_panelized = None;
                    self.sftp.remote_panelized = None;
                    let _ = self.sftp.refresh_all_local();
                    self.trigger_remote_refresh();
                    self.ensure_whale_sizes_current();
                    self.refresh_git_radar(SftpPane::Local);
                    if self.sftp.is_dual_pane() {
                        self.refresh_git_radar(SftpPane::Remote);
                    }
                    self.set_info("Refreshed panes & Git status");
                }
            }

            // Tunnels
            ActionId::TunnelToggle => {
                let entries = self.tunnels.entries(&self.hosts);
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
            ActionId::TunnelNew => {
                if self.hosts.is_empty() {
                    self.set_error("Add an SSH host first before creating a tunnel");
                    return;
                }
                let preferred = self.selected_host().map(|h| h.alias.as_str());
                self.modal = Modal::TunnelForm(TunnelFormState::new(&self.hosts, preferred));
            }
            ActionId::TunnelDelete => {
                let entries = self.tunnels.entries(&self.hosts);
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
            ActionId::TunnelStopAll => {
                let running = self.tunnels.active_labels();
                if running.is_empty() {
                    self.set_info("No tunnel is running");
                } else {
                    self.modal = Modal::Confirm {
                        title: "Stop All Tunnels".to_string(),
                        message: format!(
                            "Stop {} running tunnel(s)?\n{}",
                            running.len(),
                            name_list(running.iter().map(String::as_str), 4)
                        ),
                        guard: ConfirmGuard::YOnly,
                        action: DeleteAction::AllTunnels,
                    };
                }
            }

            // Snippets
            ActionId::SnippetRun => self.trigger_run_snippet(),
            ActionId::SnippetCycleScope => {
                self.snippet_scope = self.snippet_scope.next(!self.marked_hosts.is_empty());
                self.set_info(format!("Target scope: {}", self.snippet_scope.label()));
            }
            ActionId::SnippetFilterKind => {
                self.snippet_kind_filter = self.snippet_kind_filter.next();
                self.snippet_selected = 0;
                self.clamp_selections();
                self.set_info(format!(
                    "Snippets filter: {}",
                    self.snippet_kind_filter.label()
                ));
            }
            ActionId::SnippetAdd => {
                let default_kind = match self.snippet_kind_filter {
                    SnippetKindFilter::File => SnippetKind::File,
                    _ => SnippetKind::Host,
                };
                self.modal = Modal::SnippetForm(SnippetFormState::new_with_kind(default_kind));
            }
            ActionId::SnippetEdit => {
                if let Some(real_idx) = self.selected_snippet_index()
                    && let Some(snippet) = self.snippets.snippets.get(real_idx).cloned()
                {
                    self.modal =
                        Modal::SnippetForm(SnippetFormState::edit_snippet(real_idx, &snippet));
                }
            }
            ActionId::SnippetDelete => {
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

    pub(super) fn handle_settings_key(&mut self, state: &mut SettingsModalState, key: KeyEvent) {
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
            KeyCode::Char('q') => {}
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

    pub(super) fn commit_raw_config(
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

    pub(super) fn cycle_or_toggle_setting(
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
                    SettingId::HostGroupBy => raw.hosts.group_by = Some(next.clone()),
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

    pub(super) fn apply_setting_text_value(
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

    pub(super) fn reset_setting_to_default(
        &mut self,
        desc: &SettingDescriptor,
    ) -> Result<String, String> {
        let mut raw = self.settings.raw_config.clone();
        match &desc.id {
            SettingId::Theme => raw.general.theme = None,
            SettingId::Editor => raw.general.editor = None,
            SettingId::ConfirmQuit => raw.general.confirm_quit = None,
            SettingId::HostSort => raw.hosts.sort = None,
            SettingId::HostGroupBy => raw.hosts.group_by = None,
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

    pub fn open_command_palette(&mut self) {
        let snapshot = self.current_target_snapshot();
        let target_header = match self.active_tab {
            ActiveTab::Hosts => self.selected_host().map(|h| match h.effective_user() {
                Some(u) => format!("{u}@{}", h.alias),
                None => h.alias.clone(),
            }),
            ActiveTab::Sftp => match self.sftp.active_pane {
                SftpPane::Remote if self.sftp.is_local_dual_pane() => {
                    Some(self.sftp.right_local_dir.display().to_string())
                }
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

        let mut evaluated: Vec<PaletteItem> = all_actions()
            .iter()
            .filter(|spec| spec.id != ActionId::CommandPalette)
            .map(|spec| {
                let availability = evaluate_availability(spec, self);
                let label = match &availability {
                    ActionAvailability::Available {
                        dynamic_label: Some(label),
                    } => label.clone(),
                    _ => spec.label.to_string(),
                };
                PaletteItem {
                    command: PaletteCommand::Action(spec),
                    label,
                    keywords: format!("{} {} {}", spec.label, spec.keywords, spec.category),
                    availability,
                }
            })
            .collect();
        evaluated.extend(self.palette_hosts());

        self.modal = Modal::Palette(PaletteState {
            query: String::new(),
            selected: 0,
            target_header,
            snapshot,
            warning: None,
            restore_search_active,
            restore_sftp_filter_active,
            evaluated,
        });
    }

    /// Two lines per host, so that any of them is within reach from every tab.
    fn palette_hosts(&self) -> impl Iterator<Item = PaletteItem> + '_ {
        let hide_git = self.hide_git_hosts();
        self.hosts
            .iter()
            .filter(move |host| !hide_git || !host.is_git_host())
            .flat_map(|host| {
                let alias = &host.alias;
                let note = if self.is_protected_alias(alias) {
                    " (⚠ protected)"
                } else {
                    ""
                };
                let line = |command, label: String| PaletteItem {
                    command,
                    label: label + note,
                    keywords: format!("{} {}", host.effective_host(), host.tags.join(" ")),
                    availability: ActionAvailability::available(),
                };
                [
                    line(
                        PaletteCommand::Ssh(alias.clone()),
                        format!("Connect to {alias} (SSH)"),
                    ),
                    line(
                        PaletteCommand::Files(alias.clone()),
                        format!("Open files on {alias} (SFTP)"),
                    ),
                ]
            })
    }

    pub fn palette_filtered_items(&self, state: &PaletteState) -> Vec<PaletteItem> {
        let query = state.query.trim();
        let current_scope = ActionScope::from_tab(self.active_tab);
        // The current tab, then what works everywhere, then the other tabs.
        let nearness = |item: &PaletteItem| match &item.command {
            PaletteCommand::Action(spec) if spec.scope == current_scope => 2,
            PaletteCommand::Action(spec) if spec.scope == ActionScope::Global => 1,
            _ => 0,
        };
        let recent = |item: &PaletteItem| {
            let PaletteCommand::Action(spec) = &item.command else {
                return 0;
            };
            let used = &self.recent_palette_actions;
            let position = used.iter().position(|&id| id == spec.id);
            position.map_or(0, |position| used.len() - position)
        };

        if query.is_empty() {
            let mut items: Vec<&PaletteItem> = state
                .evaluated
                .iter()
                .filter(|item| matches!(item.command, PaletteCommand::Action(_)))
                .collect();
            items.sort_by_key(|item| {
                Reverse((
                    recent(item),
                    nearness(item),
                    item.availability.is_available(),
                ))
            });
            return items.into_iter().cloned().collect();
        }

        let mut found: Vec<_> = state
            .evaluated
            .iter()
            .filter_map(|item| {
                let mut quality = match_words(query, &item.label, &item.keywords)?;
                let mut near = nearness(item);
                if let PaletteCommand::Ssh(alias) | PaletteCommand::Files(alias) = &item.command {
                    // "ssh" alone is about the actions, not about every host.
                    if !query
                        .split_whitespace()
                        .any(|word| match_words(word, alias, &item.keywords).is_some())
                    {
                        return None;
                    }
                    quality = quality.not_opening();
                    // Only a name was typed: reaching that host comes before "Ping web-1".
                    if match_words(query, alias, "").is_some_and(|found| found.is_in_label()) {
                        near = 3;
                    }
                }
                let rank = (
                    quality,
                    near,
                    has_whole_word(query, &item.label),
                    item.availability.is_available(),
                    recent(item),
                    Reverse(item.label.chars().count()),
                );
                Some((rank, item))
            })
            .collect();
        if !found.is_empty() {
            found.sort_by(|(a, _), (b, _)| b.cmp(a));
            return found.into_iter().map(|(_, item)| item.clone()).collect();
        }

        // Nothing has these words: a typo, or initials.
        let matcher = SkimMatcherV2::default();
        let mut close: Vec<_> = state
            .evaluated
            .iter()
            .filter_map(|item| {
                let score = matcher.fuzzy_match(&item.label, query)?;
                Some(((score, nearness(item)), item))
            })
            .collect();
        close.sort_by(|(a, _), (b, _)| b.cmp(a));
        close.into_iter().map(|(_, item)| item.clone()).collect()
    }

    pub(super) fn handle_palette_key(&mut self, state: &mut PaletteState, key: KeyEvent) {
        let items = self.palette_filtered_items(state);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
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
            KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
                if !items.is_empty() {
                    state.selected = (state.selected + 1) % items.len();
                }
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
                if !items.is_empty() {
                    state.selected = (state.selected + items.len() - 1) % items.len();
                }
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::Home => {
                state.selected = 0;
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::End => {
                state.selected = items.len().saturating_sub(1);
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::PageDown => {
                if !items.is_empty() {
                    state.selected = (state.selected + 10).min(items.len() - 1);
                }
                state.warning = None;
                self.modal = Modal::Palette(state.clone());
            }
            KeyCode::PageUp => {
                state.selected = state.selected.saturating_sub(10);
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
                let spec = match &chosen.command {
                    PaletteCommand::Action(spec) => *spec,
                    PaletteCommand::Ssh(alias) | PaletteCommand::Files(alias) => {
                        let Some(host) = self.host_by_alias(alias).cloned() else {
                            self.set_error(format!(
                                "Host '{alias}' is no longer in your inventory"
                            ));
                            return;
                        };
                        if matches!(chosen.command, PaletteCommand::Ssh(_)) {
                            self.launch_ssh_for_host(&host);
                        } else {
                            self.connect_sftp(&host);
                        }
                        return;
                    }
                };
                // Guard against target drift during background refresh (Spec §2)
                let now_snap = self.current_target_snapshot();
                let target_sensitive =
                    matches!(spec.scope, ActionScope::Hosts | ActionScope::Files);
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

                let action_id = spec.id;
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

    pub(super) fn handle_bookmarks_key(&mut self, state: &mut BookmarksModalState, key: KeyEvent) {
        let matched = self.filtered_bookmark_indices(state);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                if !state.query.is_empty() {
                    state.query.clear();
                    state.selected = 0;
                    self.modal = Modal::Bookmarks(state.clone());
                }
            }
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
            KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
                if !matched.is_empty() {
                    state.selected = (state.selected + 1) % matched.len();
                }
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
                if !matched.is_empty() {
                    state.selected = (state.selected + matched.len() - 1) % matched.len();
                }
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::Home => {
                state.selected = 0;
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::End => {
                state.selected = matched.len().saturating_sub(1);
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::PageDown => {
                if !matched.is_empty() {
                    state.selected = (state.selected + 10).min(matched.len() - 1);
                }
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::PageUp => {
                state.selected = state.selected.saturating_sub(10);
                self.modal = Modal::Bookmarks(state.clone());
            }
            KeyCode::Char('u') if ctrl => {
                state.query.clear();
                state.selected = 0;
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
            KeyCode::Char('a') if ctrl => {
                self.open_add_bookmark_modal();
            }
            KeyCode::Char('e') if ctrl => {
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
            KeyCode::Char('d') if ctrl => {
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
            KeyCode::Char(c) if !ctrl => {
                state.query.push(c);
                state.selected = 0;
                self.modal = Modal::Bookmarks(state.clone());
            }
            _ => {
                self.modal = Modal::Bookmarks(state.clone());
            }
        }
    }

    pub(super) fn jump_to_bookmark(&mut self, bm_idx: usize) {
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
                        self.ensure_whale_sizes_current();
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
            let pane = if self.sftp.pane_is_remote(self.sftp.active_pane) {
                self.sftp.active_pane
            } else {
                SftpPane::Remote
            };
            let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
                self.set_error("No active SFTP connection");
                return;
            };
            let current_dir = self.sftp.pane_remote_dir(pane).to_string();
            let show_hidden = self.sftp.show_hidden;
            let sort = self.sftp.sort;
            let tx = self.event_tx.clone();
            let bm_path = bm.path.clone();
            self.sftp.busy_label = Some(format!("Opening bookmark '{}'...", bm.name));
            tokio::spawn(async move {
                match client.resolve_dir(&current_dir, &bm_path).await {
                    Ok(resolved) => {
                        let result = client
                            .list_dir_split(&resolved, show_hidden, sort)
                            .await
                            .map_err(|e| e.to_string());
                        let _ = tx.send(client.tag(AppEvent::RemoteDirLoaded {
                            pane,
                            path: resolved,
                            result,
                        }));
                    }
                    Err(err) => {
                        let _ = tx.send(client.tag(AppEvent::RemoteBookmarkJumpFailed {
                            pane,
                            bookmark_index: bm_idx,
                            error: err.to_string(),
                        }));
                    }
                }
            });
        }
    }

    pub(super) fn handle_bookmark_form_key(&mut self, form: &mut BookmarkFormState, key: KeyEvent) {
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
            confirm_delete: None,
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

    pub(super) fn handle_history_key(&mut self, state: &mut HistoryModalState, key: KeyEvent) {
        if state.confirm_clear {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.history.clear();
                    state.confirm_clear = false;
                    state.confirm_delete = None;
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

        if let Some(entry_idx) = state.confirm_delete {
            match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    if entry_idx < self.history.entries.len() {
                        self.history.remove(entry_idx);
                        let new_len = self.filtered_history_indices(state).len();
                        if state.selected >= new_len {
                            state.selected = new_len.saturating_sub(1);
                        }
                        self.set_info("Removed history entry");
                    }
                    state.confirm_delete = None;
                    self.modal = Modal::History(state.clone());
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    state.confirm_delete = None;
                    self.modal = Modal::History(state.clone());
                }
                _ => {
                    self.modal = Modal::History(state.clone());
                }
            }
            return;
        }

        let matched = self.filtered_history_indices(state);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Esc => {
                if !state.query.is_empty() {
                    state.query.clear();
                    state.selected = 0;
                    self.modal = Modal::History(state.clone());
                }
            }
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
            KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
                if !matched.is_empty() {
                    state.selected = (state.selected + 1) % matched.len();
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
                if !matched.is_empty() {
                    state.selected = (state.selected + matched.len() - 1) % matched.len();
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Home => {
                state.selected = 0;
                self.modal = Modal::History(state.clone());
            }
            KeyCode::End => {
                state.selected = matched.len().saturating_sub(1);
                self.modal = Modal::History(state.clone());
            }
            KeyCode::PageDown => {
                if !matched.is_empty() {
                    state.selected = (state.selected + 10).min(matched.len() - 1);
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::PageUp => {
                state.selected = state.selected.saturating_sub(10);
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Char('u') if ctrl => {
                state.query.clear();
                state.selected = 0;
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
            KeyCode::Char('f') if ctrl => {
                let idx = state.selected.min(matched.len().saturating_sub(1));
                if let Some(&entry_idx) = matched.get(idx) {
                    self.reconnect_history_entry(entry_idx, true);
                } else {
                    self.modal = Modal::History(state.clone());
                }
            }
            KeyCode::Char('d') if ctrl => {
                let idx = state.selected.min(matched.len().saturating_sub(1));
                if let Some(&entry_idx) = matched.get(idx) {
                    state.confirm_delete = Some(entry_idx);
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Char('x') | KeyCode::Char('X') if ctrl => {
                if !self.history.entries.is_empty() {
                    state.confirm_clear = true;
                }
                self.modal = Modal::History(state.clone());
            }
            KeyCode::Char(c) if !ctrl => {
                state.query.push(c);
                state.selected = 0;
                self.modal = Modal::History(state.clone());
            }
            _ => {
                self.modal = Modal::History(state.clone());
            }
        }
    }

    pub(super) fn reconnect_history_entry(&mut self, entry_idx: usize, force_sftp: bool) {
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
