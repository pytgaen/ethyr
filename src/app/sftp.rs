use super::*;

impl App {
    pub(super) fn apply_pattern_selection(&mut self, pattern: &str, select: bool) -> usize {
        let matched: Vec<String> = match self.sftp.active_pane {
            SftpPane::Local => self
                .sftp
                .visible_local_entries()
                .into_iter()
                .filter(|e| !e.is_special() && glob_match(pattern, &e.name))
                .map(|e| e.path.clone())
                .collect(),
            SftpPane::Remote => self
                .sftp
                .visible_remote_entries()
                .into_iter()
                .filter(|e| !e.is_special() && glob_match(pattern, &e.name))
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

    pub(super) fn invert_active_selection(&mut self) {
        let visible: Vec<String> = match self.sftp.active_pane {
            SftpPane::Local => self
                .sftp
                .visible_local_entries()
                .into_iter()
                .filter(|e| !e.is_special())
                .map(|e| e.path.clone())
                .collect(),
            SftpPane::Remote => self
                .sftp
                .visible_remote_entries()
                .into_iter()
                .filter(|e| !e.is_special())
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

    pub(super) fn equalize_panes(&mut self) {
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
        if self.sftp.is_remote_dual_pane() {
            match self.sftp.active_pane {
                SftpPane::Local => {
                    let target = self.sftp.pane_remote_dir(SftpPane::Local).to_string();
                    if !target.is_empty() {
                        self.execute_input_action(
                            InputAction::GoToRemotePath(SftpPane::Remote),
                            target,
                        );
                    }
                }
                SftpPane::Remote => {
                    let target = self.sftp.pane_remote_dir(SftpPane::Remote).to_string();
                    if !target.is_empty() {
                        self.execute_input_action(
                            InputAction::GoToRemotePath(SftpPane::Local),
                            target,
                        );
                    }
                }
            }
            return;
        }
        match self.sftp.active_pane {
            SftpPane::Local => {
                let target = self.sftp.local_dir.display().to_string();
                self.execute_input_action(InputAction::GoToRemotePath(SftpPane::Remote), target);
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

    pub(super) fn swap_local_panes(&mut self) {
        if !self.sftp.is_local_dual_pane() {
            self.set_info("Swap panes (Ctrl+U) is available in local dual-pane ('p')");
            return;
        }
        self.sftp.cancel_all_dir_sizes();
        std::mem::swap(&mut self.sftp.local_dir, &mut self.sftp.right_local_dir);
        std::mem::swap(&mut self.sftp.local_entries, &mut self.sftp.remote_entries);
        std::mem::swap(
            &mut self.sftp.local_hidden_entries,
            &mut self.sftp.remote_hidden_entries,
        );
        std::mem::swap(
            &mut self.sftp.local_hidden_summary,
            &mut self.sftp.remote_hidden_summary,
        );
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
        // What was being counted still has to be.
        self.sftp.local_whale_measured = None;
        self.sftp.remote_whale_measured = None;
        std::mem::swap(
            &mut self.sftp.local_panelized,
            &mut self.sftp.remote_panelized,
        );
        self.sftp.remote_dir = self.sftp.right_local_dir.display().to_string();
        self.set_info("Swapped left and right panes");
    }

    pub(super) fn copy_selected_paths_to_clipboard(&mut self) {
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

    pub(super) fn start_sync(&mut self, job: RsyncJob) {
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

    pub(super) fn stop_sync(&mut self) {
        if let Some(sync) = self.sync.as_ref().filter(|s| s.is_active()) {
            sync.stop();
            self.set_info("Stopping the sync...");
        }
    }

    pub(super) fn on_sync_event(&mut self, id: u64, event: SyncEvent) {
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
    pub(super) fn refresh_panes_after_sync(&mut self, host: &str) {
        self.sftp.invalidate_local_dir_sizes();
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
            if let Ok((entries, hidden)) = client.list_dir_split(&path, show_hidden, sort).await {
                let _ = tx.send(client.tag(AppEvent::RemoteDirRefreshed {
                    pane: SftpPane::Remote,
                    path,
                    entries,
                    hidden,
                }));
            }
        });
    }

    pub(super) fn handle_sync_run_key(&mut self, key: KeyEvent) {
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
                        "The sync goes on in the background ({sync_key} shows it, Ctrl+X stops it)"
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
                        "The sync goes on in the background ({sync_key} shows it, Ctrl+X stops it)"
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
        let pane = if self.sftp.is_remote_dual_pane() {
            self.sftp.active_pane
        } else {
            SftpPane::Remote
        };
        self.connect_sftp_on_pane(pane, host, initial_path);
    }

    pub fn connect_sftp_on_pane(
        &mut self,
        pane: SftpPane,
        host: &SshHost,
        initial_path: Option<String>,
    ) {
        self.connect_sftp_internal(pane, host, initial_path, None, true);
    }

    /// Try again the connection that `pane` says has failed.
    pub(super) fn retry_connection(&mut self, pane: SftpPane) {
        let Some(failure) = self.sftp.pane_failure(pane).cloned() else {
            return;
        };
        let alias = self.sftp.pane_remote_alias(pane).unwrap_or_default();
        let Some(host) = self.host_by_alias(alias).cloned() else {
            let gone = format!("Host '{alias}' is no longer in the inventory");
            self.set_error(gone);
            return;
        };
        self.connect_sftp_on_pane(pane, &host, failure.initial_path);
    }

    pub fn toggle_remote_dual_pane(&mut self) {
        if self.sftp.has_left_remote() {
            self.disconnect_pane_to_local(SftpPane::Local);
            return;
        }
        let Some(client) = self.sftp.remote_client.clone() else {
            self.set_error("Connect to a remote host first");
            return;
        };
        let alias = self.sftp.remote_alias.clone().unwrap_or_default();
        let target = self
            .sftp
            .remote_target
            .clone()
            .unwrap_or_else(|| self.resolve_ssh_target(&alias));
        let dir = self.sftp.remote_dir.clone();
        let entries = self.sftp.remote_entries.clone();
        let next_gen = self.sftp.connect_gen.wrapping_add(1);
        self.sftp.left_remote = Some(LeftRemoteState {
            alias: alias.clone(),
            target,
            client: Some(client),
            dir,
            connect_gen: next_gen,
            connecting: false,
            failure: None,
        });
        self.sftp.cancel_dir_size_pane(SftpPane::Local);
        self.sftp.local_entries = entries;
        self.sftp.local_hidden_entries = self.sftp.remote_hidden_entries.clone();
        self.sftp.local_filter.clear();
        self.sftp.local_marked.clear();
        self.sftp.local_panelized = None;
        self.sftp.local_dir_sizes = self.sftp.remote_dir_sizes.clone();
        self.sftp.local_whale_measured = None;
        self.sftp.rebuild_hidden_summary(SftpPane::Local);
        self.sftp.local_git = self.sftp.remote_git.clone();
        self.sftp.local_git_dir = self.sftp.remote_git_dir.clone();
        self.sftp.local_selected = 0;
        self.sftp.active_pane = SftpPane::Local;
        self.set_success(format!(
            "Remote dual-pane ON ({alias} ↔ {alias} — press 'H' to connect another host)"
        ));
    }

    pub fn disconnect_pane_to_local(&mut self, pane: SftpPane) {
        match pane {
            SftpPane::Local => {
                if let Some(left) = self.sftp.left_remote.take() {
                    if self
                        .sftp
                        .remote_staged_origin
                        .as_ref()
                        .is_some_and(|(a, _)| a == &left.alias)
                        && self.sftp.remote_alias.as_deref() != Some(left.alias.as_str())
                    {
                        self.sftp.remote_staged.clear();
                        self.sftp.remote_staged_origin = None;
                    }
                    self.sftp.local_filter.clear();
                    self.sftp.local_marked.clear();
                    self.sftp.local_panelized = None;
                    self.sftp.invalidate_pane_dir_sizes(SftpPane::Local);
                    self.sftp.local_hidden_entries.clear();
                    self.sftp.local_hidden_summary = None;
                    self.sftp.local_git = None;
                    self.sftp.local_git_dir = None;
                    self.sftp.local_selected = 0;
                    let _ = self.sftp.refresh_local();
                    self.set_info(format!(
                        "Left pane switched back to Local (left {})",
                        left.alias
                    ));
                }
            }
            SftpPane::Remote => {
                let failed = self.sftp.remote_failure.take().is_some();
                if self.sftp.remote_client.take().is_some() || self.sftp.connecting || failed {
                    self.sftp.connect_gen = self.sftp.connect_gen.wrapping_add(1);
                    self.sftp.connecting = false;
                    let alias = self.sftp.remote_alias.take().unwrap_or_default();
                    if self
                        .sftp
                        .remote_staged_origin
                        .as_ref()
                        .is_some_and(|(a, _)| a == &alias)
                        && self.sftp.pane_remote_alias(SftpPane::Local) != Some(alias.as_str())
                    {
                        self.sftp.remote_staged.clear();
                        self.sftp.remote_staged_origin = None;
                    }
                    self.sftp.remote_target = None;
                    self.sftp.remote_entries.clear();
                    self.sftp.remote_hidden_entries.clear();
                    self.sftp.remote_hidden_summary = None;
                    self.sftp.remote_marked.clear();
                    self.sftp.remote_filter.clear();
                    self.sftp.remote_panelized = None;
                    self.sftp.invalidate_pane_dir_sizes(SftpPane::Remote);
                    self.sftp.remote_git = None;
                    self.sftp.remote_git_dir = None;
                    self.sftp.remote_dir.clear();
                    if let Some(cancel) = self.sftp.find_cancel.take() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    // If the left pane is still remote, promote it to the right pane and restore
                    // local on the left so Local ↔ Remote invariants stay clean.
                    if let Some(left) = self.sftp.left_remote.take() {
                        self.sftp.cancel_dir_size_pane(SftpPane::Local);
                        self.sftp.remote_alias = Some(left.alias.clone());
                        self.sftp.remote_target = Some(left.target);
                        self.sftp.remote_client = left.client;
                        self.sftp.remote_dir = left.dir;
                        self.sftp.connecting = left.connecting;
                        self.sftp.remote_failure = left.failure;
                        self.sftp.connect_gen = left.connect_gen;
                        self.sftp.remote_entries = std::mem::take(&mut self.sftp.local_entries);
                        self.sftp.remote_hidden_entries =
                            std::mem::take(&mut self.sftp.local_hidden_entries);
                        self.sftp.remote_hidden_summary = self.sftp.local_hidden_summary.take();
                        self.sftp.remote_marked = std::mem::take(&mut self.sftp.local_marked);
                        self.sftp.remote_filter = std::mem::take(&mut self.sftp.local_filter);
                        self.sftp.remote_panelized = self.sftp.local_panelized.take();
                        self.sftp.remote_dir_sizes = std::mem::take(&mut self.sftp.local_dir_sizes);
                        self.sftp.remote_whale_measured = None;
                        self.sftp.local_whale_measured = None;
                        self.sftp.remote_git = self.sftp.local_git.take();
                        self.sftp.remote_git_dir = self.sftp.local_git_dir.take();
                        self.sftp.remote_selected = self.sftp.local_selected;
                        self.sftp.local_selected = 0;
                        let _ = self.sftp.refresh_local();
                        self.sftp.active_pane = SftpPane::Remote;
                        self.set_info(format!(
                            "Disconnected {alias} (kept {} on right, Local on left)",
                            left.alias
                        ));
                    } else {
                        self.sftp.active_pane = SftpPane::Local;
                        if self.sftp.local_dual_pane {
                            if !self.sftp.right_local_dir.is_dir() {
                                self.sftp.right_local_dir = self.sftp.local_dir.clone();
                            }
                            let _ = self.sftp.refresh_right_local();
                        }
                        if self.sftp.transfer_cancel.is_some() {
                            let cancel_key =
                                self.settings.keybindings.label_for(ActionId::FilesCancelOp);
                            self.set_info(format!(
                                "Left {alias} — its transfer goes on in the background ({cancel_key} cancels it)"
                            ));
                        } else {
                            self.sftp.busy_label = None;
                            self.set_info(if failed {
                                format!("Closed the pane of {alias}")
                            } else {
                                format!("Disconnected SFTP session ({alias})")
                            });
                        }
                    }
                }
            }
        }
    }

    pub fn open_pane_host_picker(&mut self) {
        self.modal = Modal::PaneHostPicker(PaneHostPickerState {
            pane: self.sftp.active_pane,
            query: String::new(),
            selected: 0,
        });
    }

    /// A connection to `target` that is already open, for a command to go through.
    pub(super) fn shared_connection(&self, target: &route::SshTarget) -> Option<SharedConnection> {
        if let Some(socket) = self.control_masters.socket_for(target) {
            return Some(socket.into());
        }
        [SftpPane::Local, SftpPane::Remote]
            .into_iter()
            .filter(|pane| self.sftp.pane_remote_target(*pane) == Some(target))
            .find_map(|pane| self.sftp.pane_remote_client(pane)?.share())
    }

    pub fn retry_sftp_with_control_path(
        &mut self,
        pane: SftpPane,
        alias: &str,
        target: &route::SshTarget,
        initial_path: Option<String>,
        sock: PathBuf,
    ) {
        self.control_masters.register_owned(target, sock.clone());
        if let Some(host) = self.host_by_alias(alias).cloned() {
            self.connect_sftp_internal(pane, &host, initial_path, Some(sock), false);
        } else {
            self.set_error(format!(
                "Host '{alias}' is no longer in inventory; cannot reconnect SFTP"
            ));
        }
    }

    pub(super) fn connect_sftp_internal(
        &mut self,
        pane: SftpPane,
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
        let same_host = self.sftp.pane_remote_alias(pane) == Some(alias);
        let lost = self.sftp.pane_connection_lost(pane);
        if same_host
            && self.sftp.pane_remote_client(pane).is_some()
            && !lost
            && control_path.is_none()
        {
            if let Some(path) = explicit_path.or(landing_dir) {
                self.load_remote_dir_on(pane, path);
            } else {
                self.set_info(format!("Already connected to {alias}"));
            }
            return;
        }
        // Reconnecting brings back the directory that was open.
        let prev_dir = self.sftp.pane_remote_dir(pane).to_string();
        let explicit_path = explicit_path
            .or_else(|| (same_host && lost && !prev_dir.is_empty()).then_some(prev_dir));

        if self.interrupted_by_quitting().is_none() {
            self.sftp.busy_label = None;
        }

        let attempt_id = match pane {
            SftpPane::Local => {
                let next_gen = self
                    .sftp
                    .left_remote
                    .as_ref()
                    .map(|l| l.connect_gen)
                    .unwrap_or(self.sftp.connect_gen)
                    .wrapping_add(1);
                if !same_host {
                    if let Some(prev_alias) = self.sftp.pane_remote_alias(SftpPane::Local)
                        && self
                            .sftp
                            .remote_staged_origin
                            .as_ref()
                            .is_some_and(|(a, _)| a == prev_alias)
                        && self.sftp.remote_alias.as_deref() != Some(prev_alias)
                    {
                        self.sftp.remote_staged.clear();
                        self.sftp.remote_staged_origin = None;
                    }
                    self.sftp.local_panelized = None;
                    self.sftp.invalidate_pane_dir_sizes(SftpPane::Local);
                    self.sftp.local_hidden_entries.clear();
                    self.sftp.local_hidden_summary = None;
                    self.sftp.local_git = None;
                    self.sftp.local_git_dir = None;
                }
                self.sftp.left_remote = Some(LeftRemoteState {
                    alias: alias.to_string(),
                    target: initial_target,
                    client: None,
                    dir: String::new(),
                    connect_gen: next_gen,
                    connecting: true,
                    failure: None,
                });
                self.sftp.local_entries.clear();
                self.sftp.local_marked.clear();
                self.sftp.local_filter.clear();
                self.sftp.local_selected = 0;
                next_gen
            }
            SftpPane::Remote => {
                self.sftp.remote_client = None;
                if !same_host {
                    if let Some(prev_alias) = self.sftp.remote_alias.as_deref()
                        && self
                            .sftp
                            .remote_staged_origin
                            .as_ref()
                            .is_some_and(|(a, _)| a == prev_alias)
                        && self.sftp.pane_remote_alias(SftpPane::Local) != Some(prev_alias)
                    {
                        self.sftp.remote_staged.clear();
                        self.sftp.remote_staged_origin = None;
                    }
                    self.sftp.remote_panelized = None;
                    self.sftp.invalidate_pane_dir_sizes(SftpPane::Remote);
                    self.sftp.remote_hidden_entries.clear();
                    self.sftp.remote_hidden_summary = None;
                    self.sftp.remote_git = None;
                    self.sftp.remote_git_dir = None;
                    if let Some(cancel) = self.sftp.find_cancel.take() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
                self.sftp.remote_alias = Some(alias.to_string());
                self.sftp.remote_target = Some(initial_target);
                self.sftp.remote_entries.clear();
                self.sftp.remote_marked.clear();
                self.sftp.remote_filter.clear();
                self.sftp.remote_dir.clear();
                self.sftp.connect_gen = self.sftp.connect_gen.wrapping_add(1);
                self.sftp.connecting = true;
                self.sftp.remote_failure = None;
                self.sftp.connect_gen
            }
        };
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
                        .unwrap_or_else(|| route::SshTarget::new(host_owned.ssh_target()))
                } else {
                    route::SshTarget::new(host_owned.ssh_target())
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
                let (entries, hidden) = client
                    .list_dir_split(&start_dir, effective_show_hidden, sort)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(Box::new(SftpConnectPayload {
                    client,
                    start_dir,
                    entries,
                    hidden,
                    preselect_name,
                    warning,
                }))
            }
            .await;

            let _ = tx.send(AppEvent::SftpConnected {
                pane,
                attempt_id,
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

    pub(super) fn open_local_dir(&mut self, pane: SftpPane, dir: PathBuf) {
        if let Err(err) = self.sftp.open_local_dir(pane, dir) {
            self.set_error(err.to_string());
        } else {
            self.ensure_whale_sizes_current();
        }
    }

    pub(super) fn load_remote_dir(&mut self, path: String) {
        self.load_remote_dir_on(SftpPane::Remote, path);
    }

    pub(super) fn load_remote_dir_on(&mut self, pane: SftpPane, path: String) {
        let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
            return;
        };
        self.sftp.busy_label = Some(format!("Loading {path}..."));
        self.sftp.await_listing(pane, client.id);
        let show_hidden = self.sftp.show_hidden;
        let sort = self.sftp.sort;
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let result = client
                .list_dir_split(&path, show_hidden, sort)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(client.tag(AppEvent::RemoteDirLoaded { pane, path, result }));
        });
    }

    pub(super) fn trigger_remote_refresh_pane(&mut self, pane: SftpPane) {
        if self.sftp.pane_remote_client(pane).is_some()
            && !self.sftp.pane_connection_lost(pane)
            && !self.sftp.pane_remote_dir(pane).is_empty()
        {
            let dir = self.sftp.pane_remote_dir(pane).to_string();
            self.load_remote_dir_on(pane, dir);
        }
    }

    pub(super) fn trigger_remote_refresh(&mut self) {
        // The title already shows a lost connection: do not hide the message that led here.
        self.trigger_remote_refresh_pane(SftpPane::Remote);
        if self.sftp.has_left_remote() {
            self.trigger_remote_refresh_pane(SftpPane::Local);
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

    pub(super) fn prepare_transfer(&mut self, op: TransferOp) -> Option<CopyOptionsState> {
        if self.sftp.remote_client.is_none() && !self.sftp.is_local_dual_pane() {
            self.set_error("Connect to a host ('f') or open local dual-pane ('p') first");
            return None;
        }
        if self.sftp.transfer_cancel.is_some() {
            self.set_info("A transfer is already in progress (Ctrl+X to cancel)");
            return None;
        }

        let preserve = self.settings.default_preserve_attrs();
        let verb = if op == TransferOp::Move {
            "move"
        } else {
            "copy"
        };
        if self.sftp.is_local_dual_pane() {
            let (direction, mut items, dest_dir, panelized) = match self.sftp.active_pane {
                SftpPane::Local => (
                    TransferDirection::LocalLeftToRight,
                    self.sftp.marked_or_selected_local(),
                    self.sftp.right_local_dir.clone(),
                    self.sftp.local_panelized.is_some(),
                ),
                SftpPane::Remote => (
                    TransferDirection::LocalRightToLeft,
                    self.sftp.marked_or_selected_remote(),
                    self.sftp.local_dir.clone(),
                    self.sftp.remote_panelized.is_some(),
                ),
            };
            if panelized {
                normalize_panelized_transfer_names(&mut items);
            }
            if items.is_empty() {
                return None;
            }
            if let Some(dups) = find_batch_name_collisions(&items) {
                self.set_error(format!(
                    "Cannot {verb}: duplicate destination name(s) in batch ({}) — rename or transfer separately",
                    dups.join(", ")
                ));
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

        if self.sftp.is_remote_dual_pane() {
            let (direction, mut items, dst_pane, src_pane, panelized) = match self.sftp.active_pane
            {
                SftpPane::Local => (
                    TransferDirection::RemoteLeftToRight,
                    self.sftp.marked_or_selected_local(),
                    SftpPane::Remote,
                    SftpPane::Local,
                    self.sftp.local_panelized.is_some(),
                ),
                SftpPane::Remote => (
                    TransferDirection::RemoteRightToLeft,
                    self.sftp.marked_or_selected_remote(),
                    SftpPane::Local,
                    SftpPane::Remote,
                    self.sftp.remote_panelized.is_some(),
                ),
            };
            if panelized {
                normalize_panelized_transfer_names(&mut items);
            }
            if items.is_empty() {
                return None;
            }
            if let Some(dups) = find_batch_name_collisions(&items) {
                self.set_error(format!(
                    "Cannot {verb}: duplicate destination name(s) in batch ({}) — rename or transfer separately",
                    dups.join(", ")
                ));
                return None;
            }
            let dst_entries = match dst_pane {
                SftpPane::Local => &self.sftp.local_entries,
                SftpPane::Remote => &self.sftp.remote_entries,
            };
            let existing_dst: HashSet<&str> = dst_entries
                .iter()
                .filter(|e| !e.is_parent)
                .map(|e| e.name.as_str())
                .collect();
            let conflicts: Vec<String> = items
                .iter()
                .filter(|e| existing_dst.contains(e.name.as_str()))
                .map(|e| e.name.clone())
                .collect();
            let dst_alias = self
                .sftp
                .pane_remote_alias(dst_pane)
                .unwrap_or("remote")
                .to_string();
            let src_alias = self
                .sftp
                .pane_remote_alias(src_pane)
                .unwrap_or("remote")
                .to_string();
            let dst_dir = self.sftp.pane_remote_dir(dst_pane).to_string();
            let protected_alias = if self.is_protected_alias(&dst_alias) {
                Some(dst_alias.clone())
            } else if op == TransferOp::Move && self.is_protected_alias(&src_alias) {
                Some(src_alias)
            } else {
                None
            };
            return Some(CopyOptionsState {
                direction,
                op,
                items,
                conflicts,
                destination_label: format!("{dst_alias}:{dst_dir}"),
                protected_alias,
                preserve,
            });
        }

        match self.sftp.active_pane {
            SftpPane::Local => {
                let mut items = self.sftp.marked_or_selected_local();
                if self.sftp.local_panelized.is_some() {
                    normalize_panelized_transfer_names(&mut items);
                }
                if items.is_empty() {
                    return None;
                }
                if let Some(dups) = find_batch_name_collisions(&items) {
                    self.set_error(format!(
                        "Cannot {verb}: duplicate destination name(s) in batch ({}) — rename or transfer separately",
                        dups.join(", ")
                    ));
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
                let mut items = self.sftp.marked_or_selected_remote();
                if self.sftp.remote_panelized.is_some() {
                    normalize_panelized_transfer_names(&mut items);
                }
                if items.is_empty() {
                    return None;
                }
                if let Some(dups) = find_batch_name_collisions(&items) {
                    self.set_error(format!(
                        "Cannot {verb}: duplicate destination name(s) in batch ({}) — rename or transfer separately",
                        dups.join(", ")
                    ));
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

    pub(super) fn confirm_protected_remote_move(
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
    pub(super) fn start_or_guard_transfer(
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
            && matches!(
                direction,
                TransferDirection::Download
                    | TransferDirection::RemoteLeftToRight
                    | TransferDirection::RemoteRightToLeft
            )
            && let Some(alias) = protected_alias
        {
            self.confirm_protected_remote_move(&alias, direction, items, preserve);
            return;
        }
        self.execute_transfer(direction, op, items, preserve);
    }

    pub(super) fn trigger_transfer(&mut self) {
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

    pub(super) fn trigger_transfer_with_options(&mut self) {
        let Some(state) = self.prepare_transfer(TransferOp::Copy) else {
            return;
        };
        self.modal = Modal::CopyOptions(state);
    }

    pub(super) fn trigger_move(&mut self) {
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

    pub(super) fn execute_transfer(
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
        let from = match op {
            TransferOp::Copy => Vec::new(),
            TransferOp::Move => items.iter().map(|e| e.path.clone()).collect(),
        };
        let copies_in_local = |dir: &Path| -> Vec<String> {
            let copy = |e: &FileEntry| dir.join(&e.name).to_string_lossy().into_owned();
            items.iter().map(copy).collect()
        };
        let copies_in_remote = |dir: &str| -> Vec<String> {
            let copy = |e: &FileEntry| join_remote_path(dir, &e.name);
            items.iter().map(copy).collect()
        };
        if direction.is_local() {
            let dest_dir = match direction {
                TransferDirection::LocalLeftToRight => self.sftp.right_local_dir.clone(),
                TransferDirection::LocalRightToLeft | TransferDirection::LocalToCurrent => {
                    self.sftp.local_dir.clone()
                }
                _ => unreachable!(),
            };
            self.sftp.transfer_changes = TransferChanges {
                from,
                to: copies_in_local(&dest_dir),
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

        if direction.is_remote_to_remote() {
            let (src_pane, dst_pane) = match direction {
                TransferDirection::RemoteLeftToRight => (SftpPane::Local, SftpPane::Remote),
                TransferDirection::RemoteRightToLeft => (SftpPane::Remote, SftpPane::Local),
                _ => unreachable!(),
            };
            let (Some(src_client), Some(dst_client)) = (
                self.sftp.pane_remote_client(src_pane).cloned(),
                self.sftp.pane_remote_client(dst_pane).cloned(),
            ) else {
                self.set_error("Both remote panes must be connected for remote-to-remote transfer");
                return;
            };
            let dst_alias = self
                .sftp
                .pane_remote_alias(dst_pane)
                .unwrap_or("remote")
                .to_string();
            let dst_dir = self.sftp.pane_remote_dir(dst_pane).to_string();
            self.sftp.transfer_changes = TransferChanges {
                from,
                to: copies_in_remote(&dst_dir),
            };
            let destination = format!("{dst_alias}:{dst_dir}");
            let (doing, done) = match op {
                TransferOp::Copy => ("Copying", "Copied"),
                TransferOp::Move => ("Moving", "Moved"),
            };
            let item_count = items.len();
            self.sftp.transfer_destination = destination.clone();
            self.sftp.busy_label = Some(format!("{doing} {item_count} item(s)..."));
            self.set_info(format!("{doing} {item_count} item(s) -> {destination}"));

            let cancel = Arc::new(AtomicBool::new(false));
            self.sftp.transfer_cancel = Some(Arc::clone(&cancel));
            let tx = self.event_tx.clone();
            let progress_tx = tx.clone();
            let batch = TransferBatch::new(direction, cancel, move |progress| {
                let _ = progress_tx.send(AppEvent::TransferProgress(progress));
            })
            .with_preserve(preserve)
            .moving(op == TransferOp::Move);
            let connection = dst_client.id;
            tokio::spawn(async move {
                let res = RemoteSftpClient::transfer_remote_to_remote(
                    &src_client,
                    &dst_client,
                    &items,
                    &dst_dir,
                    op == TransferOp::Move,
                    &batch,
                )
                .await;
                let what = match items.as_slice() {
                    [item] => format!("'{}'", item.name),
                    _ => format!("{item_count} items"),
                };
                let result = res
                    .map(|loops| format!("{done} {what} -> {destination}{}", loops_note(&loops)))
                    .map_err(|e| e.to_string());
                let _ = tx.send(AppEvent::TransferFinished {
                    connection,
                    alias: dst_alias,
                    direction,
                    result,
                });
            });
            return;
        }

        let target_remote_pane = if direction == TransferDirection::UploadToLeft {
            SftpPane::Local
        } else {
            SftpPane::Remote
        };
        let Some(client) = self.sftp.pane_remote_client(target_remote_pane).cloned() else {
            self.set_error("Connect to a host first (Hosts tab -> press 'f')");
            return;
        };

        let connection = client.id;
        let alias = self
            .sftp
            .pane_remote_alias(target_remote_pane)
            .unwrap_or_default()
            .to_string();
        let (local_dir, remote_dir) = (
            self.sftp.local_dir.clone(),
            self.sftp.pane_remote_dir(target_remote_pane).to_string(),
        );
        self.sftp.transfer_changes = TransferChanges {
            from,
            to: if direction == TransferDirection::Download {
                copies_in_local(&local_dir)
            } else {
                copies_in_remote(&remote_dir)
            },
        };
        let (doing, done, destination) = match (direction, op) {
            (TransferDirection::Upload | TransferDirection::UploadToLeft, TransferOp::Copy) => {
                self.sftp.transfer_destination = format!("{alias}:{remote_dir}");
                ("Uploading", "Uploaded", format!("{alias}:{remote_dir}"))
            }
            (TransferDirection::Upload | TransferDirection::UploadToLeft, TransferOp::Move) => {
                self.sftp.transfer_destination = format!("{alias}:{remote_dir}");
                ("Moving", "Moved", format!("{alias}:{remote_dir}"))
            }
            (TransferDirection::Download, TransferOp::Copy) => {
                self.sftp.transfer_destination = local_dir.display().to_string();
                ("Downloading", "Downloaded", local_dir.display().to_string())
            }
            (TransferDirection::Download, TransferOp::Move) => {
                self.sftp.transfer_destination = local_dir.display().to_string();
                ("Moving", "Moved", local_dir.display().to_string())
            }
            _ => unreachable!(),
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
        .with_preserve(preserve)
        .moving(op == TransferOp::Move);
        tokio::spawn(async move {
            let skipped = match direction {
                TransferDirection::Upload | TransferDirection::UploadToLeft => {
                    client.upload(&items, &remote_dir, &batch).await
                }
                TransferDirection::Download => client.download(&items, &local_dir, &batch).await,
                _ => unreachable!(),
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
                                TransferDirection::Upload | TransferDirection::UploadToLeft => {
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

    pub(super) fn trigger_preview_selected(&mut self) {
        let pane = self.sftp.active_pane;
        if !self.sftp.pane_is_remote(pane) {
            let entry = match pane {
                SftpPane::Local => self.sftp.selected_local().cloned(),
                SftpPane::Remote => self.sftp.selected_remote().cloned(),
            };
            let Some(entry) = entry else {
                return;
            };
            if entry.is_hidden_summary {
                self.set_info("Press Enter or '.' to show hidden files");
                return;
            }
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
        let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
            self.set_error("No active SFTP session");
            return;
        };
        let entry = match pane {
            SftpPane::Local => self.sftp.selected_local().cloned(),
            SftpPane::Remote => self.sftp.selected_remote().cloned(),
        };
        let Some(entry) = entry else {
            return;
        };
        if entry.is_hidden_summary {
            self.set_info("Press Enter or '.' to show hidden files");
            return;
        }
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

    pub(super) fn trigger_dir_size(&mut self) {
        self.measure_pane_dir_sizes(self.sftp.active_pane, false, false);
    }

    pub(super) fn toggle_whale_mode(&mut self) {
        self.sftp.cancel_all_dir_sizes();
        self.sftp.local_whale_measured = None;
        self.sftp.remote_whale_measured = None;
        self.sftp.keeping_selection(|sftp| {
            sftp.whale_mode = !sftp.whale_mode;
            if sftp.whale_mode {
                sftp.sort_before_whale = Some(sftp.sort);
                sftp.sort = SftpSort::SizeDesc;
            } else if let Some(prev) = sftp.sort_before_whale.take() {
                sftp.sort = prev;
            }
            sftp.apply_sort();
        });
        if self.sftp.whale_mode {
            self.sftp.dir_size_error = None;
            self.ensure_whale_sizes_current();
            self.set_info("Disk usage ON (largest first — Ctrl+X stops counting)");
        } else {
            self.set_info("Disk usage OFF");
        }
    }

    /// Keep Disk Usage (`w`) sizes in sync whenever either pane navigates, toggles dotfiles,
    /// refreshes, or connects to a host.
    pub fn ensure_whale_sizes_current(&mut self) {
        if !self.sftp.whale_mode {
            return;
        }
        let panes: &[SftpPane] = if self.sftp.is_dual_pane() {
            &[SftpPane::Local, SftpPane::Remote]
        } else {
            &[SftpPane::Local]
        };
        for &pane in panes {
            if self.sftp.awaits_listing(pane) {
                continue;
            }
            let key = self.sftp.whale_measure_key(pane);
            let unchanged = match pane {
                SftpPane::Local => self.sftp.local_whale_measured == key,
                SftpPane::Remote => self.sftp.remote_whale_measured == key,
            };
            if unchanged {
                continue;
            }
            self.sftp.cancel_dir_size_pane(pane);
            match pane {
                SftpPane::Local => self.sftp.local_whale_measured = key.clone(),
                SftpPane::Remote => self.sftp.remote_whale_measured = key.clone(),
            }
            self.sftp.rebuild_hidden_summary(pane);
            if key.is_some() {
                self.measure_pane_dir_sizes(pane, true, true);
            }
        }
    }

    pub(super) fn trigger_quit_cd(&mut self) {
        let dir = if self.sftp.active_pane == SftpPane::Remote && self.sftp.is_local_dual_pane() {
            self.sftp.right_local_dir.clone()
        } else {
            self.sftp.local_dir.clone()
        };
        self.exit_cd_dir = Some(dir);
        self.quit_unless_busy();
    }

    pub(super) fn toggle_stage_active(&mut self) {
        let pane = self.sftp.active_pane;
        let is_remote_pane = self.sftp.pane_is_remote(pane);
        let targets = match pane {
            SftpPane::Local => self.sftp.marked_or_selected_local(),
            SftpPane::Remote => self.sftp.marked_or_selected_remote(),
        };
        if targets.is_empty() {
            self.set_info("Select an entry to stage");
            return;
        }
        let mut switched_host_note: Option<String> = None;
        if is_remote_pane {
            let alias = self
                .sftp
                .pane_remote_alias(pane)
                .unwrap_or_default()
                .to_string();
            let cid = self
                .sftp
                .pane_remote_client(pane)
                .map(|c| c.id)
                .unwrap_or(0);
            if !self.sftp.remote_staged.is_empty()
                && self
                    .sftp
                    .remote_staged_origin
                    .as_ref()
                    .is_some_and(|(a, _)| a != &alias)
            {
                self.sftp.remote_staged.clear();
                switched_host_note = Some(format!(" (switched remote basket to '{alias}')"));
            }
            self.sftp.remote_staged_origin = Some((alias, cid));
        }
        let (added, removed) = self.sftp.toggle_stage_entries(is_remote_pane, targets);
        if is_remote_pane && self.sftp.remote_staged.is_empty() {
            self.sftp.remote_staged_origin = None;
        }
        self.sftp.last_staged_is_remote = is_remote_pane;
        self.sftp.last_staged_pane = Some(pane);
        let total = if is_remote_pane {
            self.sftp.remote_staged.len()
        } else {
            self.sftp.local_staged.len()
        };
        let suffix = switched_host_note.as_deref().unwrap_or("");
        let open = self
            .settings
            .keybindings
            .label_for(ActionId::FilesOpenStaging);
        if added > 0 {
            self.set_success(format!(
                "Added {added} item(s) to the basket ({total} total — {open} to open it){suffix}"
            ));
        } else if removed > 0 {
            self.set_info(format!(
                "Removed {removed} item(s) from the basket ({total} left)"
            ));
        }
    }

    pub(super) fn open_staging_modal(&mut self) {
        let is_remote = if self.sftp.last_staged_is_remote && !self.sftp.remote_staged.is_empty() {
            true
        } else if !self.sftp.last_staged_is_remote && !self.sftp.local_staged.is_empty() {
            false
        } else if !self.sftp.remote_staged.is_empty() {
            true
        } else if !self.sftp.local_staged.is_empty() {
            false
        } else {
            self.sftp.pane_is_remote(self.sftp.active_pane)
        };
        self.modal = Modal::Staging(StagingModalState {
            is_remote,
            selected: 0,
        });
    }

    /// Resolve the destination directory label for `Ctrl+T` Copy/Move so the Staging modal
    /// always shows where items will land.
    pub fn staging_destination_label(&self, from_remote: bool) -> Option<String> {
        if !from_remote {
            if !self.sftp.is_dual_pane() {
                return Some(self.sftp.local_dir.display().to_string());
            }
            if self.sftp.is_local_dual_pane() {
                let target_pane = match self.sftp.last_staged_pane {
                    Some(src) if src != self.sftp.active_pane => self.sftp.active_pane,
                    _ => match self.sftp.active_pane {
                        SftpPane::Local => SftpPane::Remote,
                        SftpPane::Remote => SftpPane::Local,
                    },
                };
                let dir = match target_pane {
                    SftpPane::Local => &self.sftp.local_dir,
                    SftpPane::Remote => &self.sftp.right_local_dir,
                };
                return Some(dir.display().to_string());
            }
            if self.sftp.is_remote_dual_pane() {
                let pane = self.sftp.active_pane;
                return Some(format!(
                    "{}:{}",
                    self.sftp.pane_remote_alias(pane).unwrap_or("remote"),
                    self.sftp.pane_remote_dir(pane)
                ));
            }
            return Some(format!(
                "{}:{}",
                self.sftp.remote_alias.as_deref().unwrap_or("remote"),
                self.sftp.remote_dir
            ));
        }

        if self.sftp.is_remote_dual_pane() {
            let dst_pane = self.resolve_remote_staged_dest_pane()?;
            return Some(format!(
                "{}:{}",
                self.sftp.pane_remote_alias(dst_pane).unwrap_or("remote"),
                self.sftp.pane_remote_dir(dst_pane)
            ));
        }
        if self.sftp.has_right_remote() {
            return Some(self.sftp.local_dir.display().to_string());
        }
        None
    }

    fn resolve_remote_staged_dest_pane(&self) -> Option<SftpPane> {
        if !self.sftp.is_remote_dual_pane() {
            return None;
        }
        let left_alias = self.sftp.pane_remote_alias(SftpPane::Local);
        let right_alias = self.sftp.pane_remote_alias(SftpPane::Remote);
        if left_alias != right_alias
            && let Some((origin_alias, _)) = &self.sftp.remote_staged_origin
        {
            if left_alias == Some(origin_alias.as_str()) {
                return Some(SftpPane::Remote);
            }
            if right_alias == Some(origin_alias.as_str()) {
                return Some(SftpPane::Local);
            }
        }
        // Same host in both panes: switching panes makes the active pane the destination.
        match self.sftp.last_staged_pane {
            Some(src) if src != self.sftp.active_pane => Some(self.sftp.active_pane),
            _ => Some(match self.sftp.active_pane {
                SftpPane::Local => SftpPane::Remote,
                SftpPane::Remote => SftpPane::Local,
            }),
        }
    }

    pub(super) fn transfer_staged(&mut self, from_remote: bool, op: TransferOp) {
        let items = if from_remote {
            self.sftp.remote_staged.clone()
        } else {
            self.sftp.local_staged.clone()
        };
        if items.is_empty() {
            self.set_info("The basket is empty");
            return;
        }
        if from_remote && !self.sftp.has_remote() {
            self.set_error("Connect SFTP to transfer the remote items of the basket");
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

    pub(super) fn delete_staged(&mut self, from_remote: bool) {
        let targets = if from_remote {
            self.sftp.remote_staged.clone()
        } else {
            self.sftp.local_staged.clone()
        };
        if targets.is_empty() {
            self.set_info("The basket is empty");
            return;
        }
        if !from_remote {
            self.modal = Modal::Confirm {
                title: "Delete Local Items of the Basket".to_string(),
                message: deletion_question("local", &targets),
                guard: ConfirmGuard::YOnly,
                action: DeleteAction::LocalEntries {
                    entries: targets
                        .into_iter()
                        .map(|e| (PathBuf::from(e.path), e.name, e.is_dir))
                        .collect(),
                },
            };
        } else {
            let (pane, alias, connection) =
                if let Some((origin_alias, cid)) = self.sftp.remote_staged_origin.clone() {
                    let pane = if self.sftp.pane_remote_alias(SftpPane::Local)
                        == Some(origin_alias.as_str())
                    {
                        SftpPane::Local
                    } else {
                        SftpPane::Remote
                    };
                    (pane, origin_alias, Some(cid))
                } else {
                    let pane = if self.sftp.pane_is_remote(self.sftp.active_pane) {
                        self.sftp.active_pane
                    } else {
                        SftpPane::Remote
                    };
                    let alias = self
                        .sftp
                        .pane_remote_alias(pane)
                        .unwrap_or_default()
                        .to_string();
                    let cid = self.sftp.pane_remote_client(pane).map(|c| c.id);
                    (pane, alias, cid)
                };
            let question = deletion_question("remote", &targets);
            let protected = self.is_protected_alias(&alias);
            self.modal = Modal::Confirm {
                title: if protected {
                    "⚠ Protected Host — Delete Items of the Basket".to_string()
                } else {
                    "Delete Remote Items of the Basket".to_string()
                },
                message: if protected {
                    format!("⚠ '{alias}' is a protected host.\n{question}")
                } else {
                    question
                },
                guard: self.guard_for_host(&alias),
                action: DeleteAction::RemoteEntries {
                    pane,
                    connection,
                    alias,
                    entries: targets.into_iter().map(|e| (e.path, e.name)).collect(),
                },
            };
        }
    }

    pub(super) fn open_file_action_picker_from_pane(&mut self) {
        let pane = self.sftp.active_pane;
        let other_pane = match pane {
            SftpPane::Local => SftpPane::Remote,
            SftpPane::Remote => SftpPane::Local,
        };
        let is_remote = self.sftp.pane_is_remote(pane);
        let other_dir = if !self.sftp.is_dual_pane() {
            None
        } else if self.sftp.pane_is_remote(other_pane) {
            Some(self.sftp.pane_remote_dir(other_pane).to_string())
        } else {
            let p = match other_pane {
                SftpPane::Local => &self.sftp.local_dir,
                SftpPane::Remote => &self.sftp.right_local_dir,
            };
            Some(p.to_string_lossy().into_owned())
        };
        let (dir, entries, host_alias, ssh_target) = if is_remote {
            let entries = match pane {
                SftpPane::Local => self.sftp.marked_or_selected_local(),
                SftpPane::Remote => self.sftp.marked_or_selected_remote(),
            };
            (
                self.sftp.pane_remote_dir(pane).to_string(),
                entries,
                self.sftp.pane_remote_alias(pane).map(ToString::to_string),
                self.sftp.pane_remote_target(pane).cloned(),
            )
        } else if pane == SftpPane::Remote {
            let entries = self.sftp.marked_or_selected_remote();
            (
                self.sftp.right_local_dir.to_string_lossy().into_owned(),
                entries,
                None,
                None,
            )
        } else {
            let entries = self.sftp.marked_or_selected_local();
            (
                self.sftp.local_dir.to_string_lossy().into_owned(),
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

    pub(super) fn open_file_action_picker_from_staged(&mut self, is_remote: bool) {
        let items = if is_remote {
            self.sftp.remote_staged.clone()
        } else {
            self.sftp.local_staged.clone()
        };
        if items.is_empty() {
            self.set_info("The basket is empty");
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

    pub(super) fn confirm_or_run_file_action(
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

    pub(super) fn execute_file_action(
        &mut self,
        name: String,
        command: String,
        ctx: FileActionContext,
    ) {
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
            let shared = self.shared_connection(&target);
            let dir = ctx.dir.clone();
            tokio::spawn(async move {
                let status = snippets::run_remote_file_action(
                    cfg.as_deref(),
                    &target,
                    shared.as_ref(),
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

    pub(super) fn prepare_transfer_for_items(
        &mut self,
        op: TransferOp,
        from_remote: bool,
        items: Vec<FileEntry>,
    ) -> Option<CopyOptionsState> {
        if from_remote && !self.sftp.has_remote() {
            self.set_error("Connect to a host ('f') first");
            return None;
        }
        if self.sftp.transfer_cancel.is_some() {
            self.set_info("A transfer is already in progress (Ctrl+X to cancel)");
            return None;
        }
        let preserve = self.settings.default_preserve_attrs();
        let verb = if op == TransferOp::Move {
            "move"
        } else {
            "copy"
        };
        if let Some(dups) = find_batch_name_collisions(&items) {
            self.set_error(format!(
                "Cannot {verb}: duplicate destination name(s) in batch ({}) — rename or transfer separately",
                dups.join(", ")
            ));
            return None;
        }
        if !from_remote && !self.sftp.has_remote() {
            let (direction, dest_dir) = if !self.sftp.is_local_dual_pane() {
                (
                    TransferDirection::LocalToCurrent,
                    self.sftp.local_dir.clone(),
                )
            } else {
                let target_pane = match self.sftp.last_staged_pane {
                    Some(src) if src != self.sftp.active_pane => self.sftp.active_pane,
                    _ => match self.sftp.active_pane {
                        SftpPane::Local => SftpPane::Remote,
                        SftpPane::Remote => SftpPane::Local,
                    },
                };
                match target_pane {
                    SftpPane::Remote => (
                        TransferDirection::LocalLeftToRight,
                        self.sftp.right_local_dir.clone(),
                    ),
                    SftpPane::Local => (
                        TransferDirection::LocalRightToLeft,
                        self.sftp.local_dir.clone(),
                    ),
                }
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
            let target_pane = if self.sftp.is_remote_dual_pane() {
                self.sftp.active_pane
            } else {
                SftpPane::Remote
            };
            let direction = if target_pane == SftpPane::Local {
                TransferDirection::UploadToLeft
            } else {
                TransferDirection::Upload
            };
            let dst_entries = match target_pane {
                SftpPane::Local => &self.sftp.local_entries,
                SftpPane::Remote => &self.sftp.remote_entries,
            };
            let existing_remote: HashSet<&str> = dst_entries
                .iter()
                .filter(|e| !e.is_parent)
                .map(|e| e.name.as_str())
                .collect();
            let conflicts: Vec<String> = items
                .iter()
                .filter(|e| existing_remote.contains(e.name.as_str()))
                .map(|e| e.name.clone())
                .collect();
            let alias = self
                .sftp
                .pane_remote_alias(target_pane)
                .unwrap_or("remote")
                .to_string();
            let dir = self.sftp.pane_remote_dir(target_pane).to_string();
            let is_prod = self.is_protected_alias(&alias);
            let destination_label = format!("{alias}:{dir}");
            let protected_alias = is_prod.then_some(alias);
            Some(CopyOptionsState {
                direction,
                op,
                items,
                conflicts,
                destination_label,
                protected_alias,
                preserve,
            })
        } else if self.sftp.is_remote_dual_pane() {
            let dst_pane = self.resolve_remote_staged_dest_pane()?;
            let src_pane = match dst_pane {
                SftpPane::Local => SftpPane::Remote,
                SftpPane::Remote => SftpPane::Local,
            };
            let direction = match dst_pane {
                SftpPane::Remote => TransferDirection::RemoteLeftToRight,
                SftpPane::Local => TransferDirection::RemoteRightToLeft,
            };
            let dst_entries = match dst_pane {
                SftpPane::Local => &self.sftp.local_entries,
                SftpPane::Remote => &self.sftp.remote_entries,
            };
            let existing_dst: HashSet<&str> = dst_entries
                .iter()
                .filter(|e| !e.is_parent)
                .map(|e| e.name.as_str())
                .collect();
            let conflicts: Vec<String> = items
                .iter()
                .filter(|e| existing_dst.contains(e.name.as_str()))
                .map(|e| e.name.clone())
                .collect();
            let dst_alias = self
                .sftp
                .pane_remote_alias(dst_pane)
                .unwrap_or("remote")
                .to_string();
            let src_alias = self
                .sftp
                .pane_remote_alias(src_pane)
                .unwrap_or("remote")
                .to_string();
            let dst_dir = self.sftp.pane_remote_dir(dst_pane).to_string();
            let protected_alias = if self.is_protected_alias(&dst_alias) {
                Some(dst_alias.clone())
            } else if op == TransferOp::Move && self.is_protected_alias(&src_alias) {
                Some(src_alias)
            } else {
                None
            };
            Some(CopyOptionsState {
                direction,
                op,
                items,
                conflicts,
                destination_label: format!("{dst_alias}:{dst_dir}"),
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

    pub(super) fn measure_pane_dir_sizes(
        &mut self,
        pane: SftpPane,
        all_unmeasured: bool,
        quiet: bool,
    ) {
        let is_local_pane = !self.sftp.pane_is_remote(pane);

        let (all_entries, hidden_entries, visible, marked, selected, cached, panelized) = match pane
        {
            SftpPane::Local => (
                self.sftp
                    .local_panelized
                    .as_ref()
                    .map(|p| p.entries.as_slice())
                    .unwrap_or(&self.sftp.local_entries),
                self.sftp.local_hidden_entries.as_slice(),
                self.sftp.visible_local_entries(),
                &self.sftp.local_marked,
                self.sftp.selected_local().cloned(),
                &self.sftp.local_dir_sizes,
                self.sftp.local_panelized.is_some(),
            ),
            SftpPane::Remote => (
                self.sftp
                    .remote_panelized
                    .as_ref()
                    .map(|p| p.entries.as_slice())
                    .unwrap_or(&self.sftp.remote_entries),
                self.sftp.remote_hidden_entries.as_slice(),
                self.sftp.visible_remote_entries(),
                &self.sftp.remote_marked,
                self.sftp.selected_remote().cloned(),
                &self.sftp.remote_dir_sizes,
                self.sftp.remote_panelized.is_some(),
            ),
        };

        let marked_dirs: Vec<String> = visible
            .iter()
            .filter(|e| e.is_dir && !e.is_special() && !e.is_symlink && marked.contains(&e.path))
            .map(|e| e.path.clone())
            .collect();

        let mut targets: Vec<String> = if all_unmeasured {
            let mut list: Vec<String> = all_entries
                .iter()
                .filter(|e| {
                    e.is_dir && !e.is_special() && !e.is_symlink && !cached.contains_key(&e.path)
                })
                .map(|e| e.path.clone())
                .collect();
            if !self.sftp.show_hidden && !panelized {
                list.extend(
                    hidden_entries
                        .iter()
                        .filter(|e| {
                            e.is_dir
                                && !e.is_special()
                                && !e.is_symlink
                                && !cached.contains_key(&e.path)
                        })
                        .map(|e| e.path.clone()),
                );
            }
            list
        } else if !marked_dirs.is_empty() {
            marked_dirs
        } else if let Some(sel) = selected {
            if sel.is_hidden_summary {
                hidden_entries
                    .iter()
                    .filter(|e| e.is_dir && !e.is_special() && !e.is_symlink)
                    .map(|e| e.path.clone())
                    .collect()
            } else if sel.is_dir && !sel.is_special() {
                if sel.is_symlink {
                    self.set_info("Symlink does not occupy its target's disk space");
                    return;
                }
                vec![sel.path]
            } else {
                visible
                    .iter()
                    .filter(|e| e.is_dir && !e.is_special() && !e.is_symlink)
                    .map(|e| e.path.clone())
                    .collect()
            }
        } else {
            visible
                .iter()
                .filter(|e| e.is_dir && !e.is_special() && !e.is_symlink)
                .map(|e| e.path.clone())
                .collect()
        };

        if targets.is_empty() {
            if !all_unmeasured {
                self.set_info("No directories to measure in active pane");
            }
            return;
        }

        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };

        let count = targets.len();
        if self.sftp.whale_mode && !all_unmeasured {
            // Disk Usage was counting other directories: they come next.
            let pending = match pane {
                SftpPane::Local => &self.sftp.local_dir_size_pending,
                SftpPane::Remote => &self.sftp.remote_dir_size_pending,
            };
            let mut others: Vec<String> = pending
                .iter()
                .filter(|path| !targets.contains(path))
                .cloned()
                .collect();
            others.sort();
            targets.extend(others);
        }

        self.sftp.cancel_dir_size_pane(pane);
        let cancel = Arc::new(AtomicBool::new(false));
        let generation = match pane {
            SftpPane::Local => {
                self.sftp.local_dir_size_cancel = Some(Arc::clone(&cancel));
                for p in &targets {
                    self.sftp.local_dir_size_pending.insert(p.clone());
                }
                self.sftp.local_dir_size_gen
            }
            SftpPane::Remote => {
                self.sftp.remote_dir_size_cancel = Some(Arc::clone(&cancel));
                for p in &targets {
                    self.sftp.remote_dir_size_pending.insert(p.clone());
                }
                self.sftp.remote_dir_size_gen
            }
        };
        if !quiet {
            self.set_info(format!(
                "Calculating size of {count} directory(ies)… (Ctrl+X to cancel)"
            ));
        }

        let tx = self.event_tx.clone();
        if is_local_pane {
            let workers = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .clamp(1, 8);
            let scans = Arc::new(local::DirScans::new(targets));
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let scans = Arc::clone(&scans);
                let cancel = Arc::clone(&cancel);
                let tx = tx.clone();
                let handle = rt.spawn_blocking(move || {
                    scans.work(&cancel, |path, result| {
                        let (size, subdirs) = match result {
                            Ok(res) => (Some(res.total), res.subdirs),
                            Err(_) => (None, Vec::new()),
                        };
                        let _ = tx.send(AppEvent::DirSizeComputed {
                            pane,
                            generation,
                            path: path.to_string(),
                            size,
                            subdirs,
                        });
                    });
                });
                handles.push(handle.abort_handle());
            }
            match pane {
                SftpPane::Local => self.sftp.local_dir_size_tasks = handles,
                SftpPane::Remote => self.sftp.remote_dir_size_tasks = handles,
            }
            return;
        }

        let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
            self.sftp.cancel_dir_size_pane(pane);
            if !quiet {
                self.set_error("No active SFTP session");
            }
            return;
        };
        let alias = self
            .sftp
            .pane_remote_alias(pane)
            .unwrap_or_default()
            .to_string();
        let ssh_target = self
            .sftp
            .pane_remote_target(pane)
            .cloned()
            .unwrap_or_else(|| self.resolve_ssh_target(&alias));
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let shared = self.shared_connection(&ssh_target);
        let handle = rt.spawn(async move {
            let mut measured = 0;
            let on_size = |path: &str, size: Option<u64>| {
                measured += usize::from(size.is_some());
                let _ = tx.send(client.tag(AppEvent::DirSizeComputed {
                    pane,
                    generation,
                    path: path.to_string(),
                    size,
                    subdirs: Vec::new(),
                }));
            };
            let result = remote_dir_sizes(
                cfg.as_deref(),
                &ssh_target,
                hk,
                shared.as_ref(),
                &targets,
                on_size,
            )
            .await
            .map(|()| measured);
            let _ = tx.send(client.tag(AppEvent::DirSizeBatchFinished {
                pane,
                generation,
                quiet,
                result,
            }));
        });
        match pane {
            SftpPane::Local => self.sftp.local_dir_size_tasks = vec![handle.abort_handle()],
            SftpPane::Remote => self.sftp.remote_dir_size_tasks = vec![handle.abort_handle()],
        }
    }

    pub(super) fn trigger_file_diff(&mut self) {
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
            (Some(l), Some(r)) if !l.is_dir && !l.is_special() && !r.is_dir && !r.is_special() => {
                (l, r)
            }
            (Some(l), _)
                if !l.is_dir && !l.is_special() && self.sftp.active_pane == SftpPane::Local =>
            {
                if let Some(r) = self
                    .sftp
                    .remote_entries
                    .iter()
                    .find(|e| !e.is_dir && !e.is_special() && e.name == l.name)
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
            (_, Some(r))
                if !r.is_dir && !r.is_special() && self.sftp.active_pane == SftpPane::Remote =>
            {
                if let Some(l) = self
                    .sftp
                    .local_entries
                    .iter()
                    .find(|e| !e.is_dir && !e.is_special() && e.name == r.name)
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

        if self.sftp.is_local_dual_pane() {
            let left_path = PathBuf::from(&left_entry.path);
            let right_path = PathBuf::from(&right_entry.path);
            let left_name = left_entry.name.clone();
            let right_name = right_entry.name.clone();
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Diffing {}…", right_name));
                rt.spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        let left_bytes = local::read_file_limited(&left_path, MAX_DIFF_BYTES)
                            .map_err(|e| e.to_string())?;
                        if left_bytes[..left_bytes.len().min(8192)].contains(&0) {
                            return Err(format!(
                                "'{left_name}' is a binary file — cannot text-diff"
                            ));
                        }
                        let right_bytes = local::read_file_limited(&right_path, MAX_DIFF_BYTES)
                            .map_err(|e| e.to_string())?;
                        if right_bytes[..right_bytes.len().min(8192)].contains(&0) {
                            return Err(format!(
                                "'{right_name}' is a binary file — cannot text-diff"
                            ));
                        }
                        let left_txt = String::from_utf8_lossy(&left_bytes);
                        let right_txt = String::from_utf8_lossy(&right_bytes);
                        Ok(FileDiffState::from_texts(
                            format!("L:{left_name}"),
                            format!("R:{right_name}"),
                            &left_txt,
                            &right_txt,
                        ))
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("Diff worker failed: {e}")));
                    let _ = tx.send(AppEvent::FileDiffLoaded { result });
                });
                return;
            }
            let left_bytes = match local::read_file_limited(&left_path, MAX_DIFF_BYTES) {
                Ok(b) => b,
                Err(err) => {
                    self.set_error(err.to_string());
                    return;
                }
            };
            if left_bytes[..left_bytes.len().min(8192)].contains(&0) {
                self.set_error(format!("'{left_name}' is a binary file — cannot text-diff"));
                return;
            }
            let right_bytes = match local::read_file_limited(&right_path, MAX_DIFF_BYTES) {
                Ok(b) => b,
                Err(err) => {
                    self.set_error(err.to_string());
                    return;
                }
            };
            if right_bytes[..right_bytes.len().min(8192)].contains(&0) {
                self.set_error(format!(
                    "'{right_name}' is a binary file — cannot text-diff"
                ));
                return;
            }
            let left_txt = String::from_utf8_lossy(&left_bytes);
            let right_txt = String::from_utf8_lossy(&right_bytes);
            let diff = FileDiffState::from_texts(
                format!("L:{left_name}"),
                format!("R:{right_name}"),
                &left_txt,
                &right_txt,
            );
            self.modal = Modal::FileDiff(diff);
            return;
        }

        if self.sftp.is_remote_dual_pane() {
            let (Some(left_client), Some(right_client)) = (
                self.sftp.pane_remote_client(SftpPane::Local).cloned(),
                self.sftp.pane_remote_client(SftpPane::Remote).cloned(),
            ) else {
                self.set_error("Both remote panes must be connected to diff");
                return;
            };
            let left_alias = self
                .sftp
                .pane_remote_alias(SftpPane::Local)
                .unwrap_or("left")
                .to_string();
            let right_alias = self
                .sftp
                .pane_remote_alias(SftpPane::Remote)
                .unwrap_or("right")
                .to_string();
            let tx = self.event_tx.clone();
            self.sftp.busy_label = Some(format!("Loading diff for {}...", right_entry.name));
            tokio::spawn(async move {
                let result = match tokio::try_join!(
                    left_client.read_file_limited(&left_entry.path, MAX_DIFF_BYTES),
                    right_client.read_file_limited(&right_entry.path, MAX_DIFF_BYTES),
                ) {
                    Ok((left_bytes, right_bytes)) => {
                        if left_bytes[..left_bytes.len().min(8192)].contains(&0) {
                            Err(format!(
                                "'{}' is a binary file — cannot text-diff",
                                left_entry.name
                            ))
                        } else if right_bytes[..right_bytes.len().min(8192)].contains(&0) {
                            Err(format!(
                                "'{}' is a binary file — cannot text-diff",
                                right_entry.name
                            ))
                        } else {
                            let left_txt = String::from_utf8_lossy(&left_bytes);
                            let right_txt = String::from_utf8_lossy(&right_bytes);
                            Ok(FileDiffState::from_texts(
                                format!("{left_alias}:{}", left_entry.name),
                                format!("{right_alias}:{}", right_entry.name),
                                &left_txt,
                                &right_txt,
                            ))
                        }
                    }
                    Err(err) => Err(err.to_string()),
                };
                let _ = tx.send(right_client.tag(AppEvent::FileDiffLoaded { result }));
            });
            return;
        }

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

    pub(super) fn open_find_modal(&mut self) {
        let pane = self.sftp.active_pane;
        let is_remote = self.sftp.pane_is_remote(pane);
        if is_remote && self.sftp.pane_remote_client(pane).is_none() {
            self.set_error("Connect to a remote host first");
            return;
        }
        let root_label = if is_remote {
            format!(
                "{}:{}",
                self.sftp.pane_remote_alias(pane).unwrap_or("remote"),
                self.sftp.pane_remote_dir(pane)
            )
        } else {
            match pane {
                SftpPane::Local => self.sftp.local_dir.display().to_string(),
                SftpPane::Remote => self.sftp.right_local_dir.display().to_string(),
            }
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

    pub(super) fn start_find(&mut self, state: FindModalState) {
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
            self.sftp.busy_label = Some(format!("Searching '{label}'… (Ctrl+X to cancel)"));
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

        let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
            self.set_error("No active SFTP session");
            return;
        };
        let alias = self
            .sftp
            .pane_remote_alias(pane)
            .unwrap_or_default()
            .to_string();
        let ssh_target = self
            .sftp
            .pane_remote_target(pane)
            .cloned()
            .unwrap_or_else(|| self.resolve_ssh_target(&alias));
        let root_dir = self.sftp.pane_remote_dir(pane).to_string();
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let shared = self.shared_connection(&ssh_target);
        self.sftp.busy_label = Some(format!("Searching remote '{label}'…"));
        self.set_info(format!("Searching '{label}' on {alias}:{root_dir}…"));
        tokio::spawn(async move {
            let result = remote_find(
                cfg.as_deref(),
                &ssh_target,
                hk,
                shared.as_ref(),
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
}

/// Detect duplicate destination entry names within a single transfer batch (e.g. `a/config`
/// and `b/config` staged or panelized into the same target directory).
pub(crate) fn find_batch_name_collisions(items: &[FileEntry]) -> Option<Vec<String>> {
    let mut seen: HashSet<&str> = HashSet::with_capacity(items.len());
    let mut dups: Vec<String> = Vec::new();
    for item in items {
        if !seen.insert(item.name.as_str()) && !dups.iter().any(|d| d == &item.name) {
            dups.push(item.name.clone());
        }
    }
    (!dups.is_empty()).then_some(dups)
}
