use super::*;

impl App {
    /// Whether the event loop should wake periodically while idle (active tunnels, preview follow,
    /// or debounced editor validation).
    pub fn needs_periodic_tick(&self) -> bool {
        self.tunnels.active_count() > 0
            || matches!(&self.modal, Modal::FilePreview(p) if p.follow)
            || matches!(&self.modal, Modal::MiniEditor(ed) if ed.has_pending_validation())
            || matches!(
                &self.modal,
                Modal::TailscaleAuth(st) if !matches!(st.status, TailscaleAuthStatus::Failed(_))
            )
    }

    pub fn on_tick(&mut self) -> bool {
        let mut changed = false;
        if let Modal::TailscaleAuth(st) = &mut self.modal
            && !matches!(st.status, TailscaleAuthStatus::Failed(_))
        {
            st.spinner_tick = st.spinner_tick.wrapping_add(1);
            changed = true;
        }
        let exited = self.tunnels.poll_statuses();
        for (key, msg) in exited {
            self.set_error(format!(
                "Tunnel {} {} stopped: {msg}",
                key.host_alias, key.rule.spec
            ));
            changed = true;
        }
        if self.poll_preview_follow() {
            changed = true;
        }
        if let Modal::MiniEditor(ed) = &mut self.modal
            && ed.poll_debounced_validation()
        {
            changed = true;
        }
        if self.active_tab == ActiveTab::Sftp {
            self.ensure_git_radar_current();
            self.ensure_whale_sizes_current();
        }
        changed
    }

    /// Before the panes are read again: what a transfer changed, even when it failed halfway. On
    /// a host the panes have left, there is nothing to forget.
    fn forget_transferred_sizes(&mut self, direction: TransferDirection, same_connection: bool) {
        let TransferChanges { from, to } = std::mem::take(&mut self.sftp.transfer_changes);
        let (src, dst) = match direction {
            TransferDirection::Upload => (None, Some(SftpPane::Remote)),
            TransferDirection::UploadToLeft => (None, Some(SftpPane::Local)),
            TransferDirection::Download => (Some(SftpPane::Remote), None),
            TransferDirection::RemoteLeftToRight => (Some(SftpPane::Local), Some(SftpPane::Remote)),
            TransferDirection::RemoteRightToLeft => (Some(SftpPane::Remote), Some(SftpPane::Local)),
            _ => (None, None),
        };
        for (remote_pane, changed) in [(src, from), (dst, to)] {
            match remote_pane {
                _ if changed.is_empty() => {}
                None => self.sftp.forget_local_dir_sizes(&changed),
                Some(pane) if same_connection => {
                    self.sftp.forget_remote_dir_sizes(pane, &changed);
                }
                Some(_) => {}
            }
        }
    }

    fn forget_remote_file_size(&mut self, path: String) {
        let changed = [path];
        self.sftp
            .forget_remote_dir_sizes(SftpPane::Remote, &changed);
        self.sftp.forget_remote_dir_sizes(SftpPane::Local, &changed);
    }

    pub(super) fn poll_preview_follow(&mut self) -> bool {
        let (is_remote, path, offset) = match &mut self.modal {
            Modal::FilePreview(p) if p.follow && !p.poll_in_flight => {
                let interval = if p.is_remote {
                    Duration::from_millis(1000)
                } else {
                    Duration::from_millis(400)
                };
                if p.last_poll.elapsed() < interval {
                    return false;
                }
                p.last_poll = Instant::now();
                p.poll_in_flight = true;
                (p.is_remote, p.path.clone(), p.offset)
            }
            _ => return false,
        };
        if !is_remote {
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                let tx = self.event_tx.clone();
                rt.spawn(async move {
                    let path_buf = PathBuf::from(&path);
                    let result = tokio::task::spawn_blocking(move || {
                        local::read_follow_delta(&path_buf, offset, PREVIEW_MAX_BYTES)
                    })
                    .await
                    .map_err(|e| format!("follow task failed: {e}"))
                    .and_then(|r| r.map_err(|e| e.to_string()));
                    let _ = tx.send(AppEvent::PreviewFollowUpdate { path, result });
                });
                return false;
            }
            // Synchronous fallback when called from a non-async unit test without a Tokio runtime.
            if let Modal::FilePreview(p) = &mut self.modal {
                p.poll_in_flight = false;
                match local::read_follow_delta(&PathBuf::from(&path), offset, PREVIEW_MAX_BYTES) {
                    Ok(delta) => p.apply_follow_delta(delta),
                    Err(_) => {
                        p.follow = false;
                        p.follow_paused = false;
                    }
                }
            }
            return true;
        }
        let Some(client) = self.sftp.remote_client.clone() else {
            if let Modal::FilePreview(p) = &mut self.modal {
                p.poll_in_flight = false;
                p.follow = false;
            }
            return true;
        };
        let tx = self.event_tx.clone();
        tokio::spawn(async move {
            let result = client
                .read_follow_delta(&path, offset, PREVIEW_MAX_BYTES)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(client.tag(AppEvent::PreviewFollowUpdate { path, result }));
        });
        false
    }

    pub fn handle_async_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::TailscaleLoaded(discovery) => self.apply_tailscale_discovery(discovery),
            AppEvent::TailscaleAuthUrl { session_id, url } => {
                let mut matched_alias = None;
                if let Modal::TailscaleAuth(ref mut st) = self.modal
                    && st.session_id == session_id
                {
                    st.url = Some(url);
                    st.status = TailscaleAuthStatus::WaitingApproval;
                    matched_alias = Some(st.alias.clone());
                }
                if let Some(alias) = matched_alias {
                    self.set_info(format!(
                        "Tailscale auth URL ready for '{alias}' — press 'o' to open or 'c' to copy"
                    ));
                }
            }
            AppEvent::TailscaleAuthFinished { session_id, result } => {
                let matches_modal = matches!(
                    &self.modal,
                    Modal::TailscaleAuth(st) if st.session_id == session_id
                );
                if !matches_modal {
                    return;
                }
                self.tailscale_auth_task = None;
                match result {
                    Ok(()) => {
                        let Modal::TailscaleAuth(st) =
                            std::mem::replace(&mut self.modal, Modal::None)
                        else {
                            return;
                        };
                        self.set_success(format!("Tailscale SSH authenticated for '{}'", st.alias));
                        match st.retry {
                            TailscaleAuthRetry::None => {}
                            TailscaleAuthRetry::Ssh {
                                alias,
                                target,
                                landing_dir,
                                has_remote_command,
                            } => {
                                self.skip_next_ts_auth_probe = true;
                                self.pending_suspend = Some(PendingSuspend::Ssh {
                                    alias,
                                    target,
                                    landing_dir,
                                    has_remote_command,
                                });
                            }
                            TailscaleAuthRetry::RemoteTmuxAttach {
                                alias,
                                target,
                                session,
                                landing_dir,
                                has_remote_command,
                            } => {
                                self.skip_next_ts_auth_probe = true;
                                self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                                    alias,
                                    target,
                                    session,
                                    landing_dir,
                                    has_remote_command,
                                });
                            }
                            TailscaleAuthRetry::Sftp {
                                pane,
                                alias,
                                initial_path,
                            } => {
                                if let Some(host) = self.host_by_alias(&alias).cloned() {
                                    self.connect_sftp_internal(
                                        pane,
                                        &host,
                                        initial_path,
                                        None,
                                        false,
                                    );
                                }
                            }
                            TailscaleAuthRetry::Telemetry { alias } => {
                                if let Some(host) = self.host_by_alias(&alias).cloned() {
                                    self.trigger_telemetry(host);
                                }
                            }
                            TailscaleAuthRetry::RemoteTmux { alias, target } => {
                                self.open_remote_tmux_modal_raw(alias, target);
                            }
                        }
                    }
                    Err(err) => {
                        if let Modal::TailscaleAuth(ref mut st) = self.modal {
                            st.status = TailscaleAuthStatus::Failed(err.clone());
                        }
                        self.set_error(format!("Tailscale SSH auth failed: {err}"));
                    }
                }
            }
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
                let is_checking = |p: &PingStatus| matches!(p, PingStatus::Checking);
                if self.status.text.starts_with("Pinging ") && !self.pings.values().any(is_checking)
                {
                    let answers = self.pings.values().filter(|p| {
                        matches!(p, PingStatus::Online(_) | PingStatus::OnlineTailscale(_))
                    });
                    let (up, all) = (answers.count(), self.pings.len());
                    self.set_info(format!("{up} of {all} host(s) answered"));
                }
            }
            AppEvent::TelemetryResult { alias, result } => match result {
                Ok(data) => {
                    self.telemetry
                        .insert(alias.clone(), TelemetryState::Ready(data));
                    self.set_success(format!("Telemetry updated for '{alias}'"));
                }
                Err(err) => {
                    let host = self.host_by_alias(&alias).cloned();
                    let target = host
                        .as_ref()
                        .map(|h| self.effective_ssh_target(h))
                        .unwrap_or_else(|| route::SshTarget::new(&alias));
                    let is_ts_ssh = tailscale_auth::is_tailscale_ssh_target(host.as_ref(), &target);
                    self.telemetry
                        .insert(alias.clone(), TelemetryState::Error(err.clone()));
                    if tailscale_auth::is_tailscale_check_mode_error(&err, is_ts_ssh) {
                        if !self.start_tailscale_auth_from_background(
                            alias.clone(),
                            target,
                            TailscaleAuthRetry::Telemetry {
                                alias: alias.clone(),
                            },
                        ) {
                            self.set_error(format!("Telemetry '{alias}': {err}"));
                        }
                    } else {
                        self.set_error(format!("Telemetry '{alias}': {err}"));
                    }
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
                    let summary = format!("Snippet finished: {ok_count}/{total} succeeded");
                    if ok_count == total {
                        self.set_success(summary);
                    } else {
                        self.set_error(summary);
                    }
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
                let mut ts_reauth: Option<(String, route::SshTarget)> = None;
                let host = self.host_by_alias(&alias).cloned();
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
                            let target = state.ssh_target.clone();
                            let is_ts_ssh =
                                tailscale_auth::is_tailscale_ssh_target(host.as_ref(), &target);
                            if tailscale_auth::is_tailscale_check_mode_error(&err, is_ts_ssh) {
                                ts_reauth = Some((alias.clone(), target));
                            } else {
                                state.error = Some(err);
                            }
                        }
                    }
                }
                if let Some((alias, target)) = ts_reauth {
                    self.start_tailscale_auth(
                        alias.clone(),
                        target.clone(),
                        TailscaleAuthRetry::RemoteTmux { alias, target },
                    );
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
                pane,
                attempt_id,
                alias,
                target,
                port,
                user,
                initial_path,
                allow_interactive_retry,
                result,
            } => {
                let current_gen = match pane {
                    SftpPane::Local => self
                        .sftp
                        .left_remote
                        .as_ref()
                        .map(|l| l.connect_gen)
                        .unwrap_or(0),
                    SftpPane::Remote => self.sftp.connect_gen,
                };
                if attempt_id != current_gen {
                    return;
                }
                match pane {
                    SftpPane::Local => {
                        if let Some(left) = self.sftp.left_remote.as_mut() {
                            left.connecting = false;
                        }
                    }
                    SftpPane::Remote => self.sftp.connecting = false,
                }
                match result {
                    Ok(payload) => {
                        let SftpConnectPayload {
                            client,
                            start_dir,
                            mut entries,
                            hidden,
                            preselect_name,
                            warning,
                        } = *payload;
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
                        if let Some(ref name) = preselect_name
                            && name.starts_with('.')
                        {
                            self.sftp.show_hidden = true;
                        }
                        match pane {
                            SftpPane::Local => {
                                self.sftp.left_remote = Some(LeftRemoteState {
                                    alias: alias.clone(),
                                    target,
                                    client: Some(client),
                                    dir: start_dir.clone(),
                                    connect_gen: current_gen,
                                    connecting: false,
                                    failure: None,
                                });
                                sort_entries_with_sizes(
                                    &mut entries,
                                    self.sftp.sort,
                                    &self.sftp.local_dir_sizes,
                                    self.sftp.whale_mode,
                                );
                                self.sftp.local_entries = entries;
                                self.sftp.local_hidden_entries = hidden;
                                self.sftp.local_whale_measured = None;
                                self.sftp.rebuild_hidden_summary(SftpPane::Local);
                                self.sftp.local_filter.clear();
                                self.sftp.local_marked.clear();
                                self.sftp.local_selected = preselect_name
                                    .as_deref()
                                    .and_then(|name| {
                                        self.sftp
                                            .visible_local_entries()
                                            .iter()
                                            .position(|e| e.name == name)
                                    })
                                    .unwrap_or(0);
                                self.sftp.active_pane = SftpPane::Local;
                            }
                            SftpPane::Remote => {
                                self.sftp.remote_alias = Some(alias.clone());
                                self.sftp.remote_target = Some(target);
                                self.sftp.remote_client = Some(client);
                                self.sftp.remote_dir = start_dir.clone();
                                sort_entries_with_sizes(
                                    &mut entries,
                                    self.sftp.sort,
                                    &self.sftp.remote_dir_sizes,
                                    self.sftp.whale_mode,
                                );
                                self.sftp.remote_entries = entries;
                                self.sftp.remote_hidden_entries = hidden;
                                self.sftp.remote_whale_measured = None;
                                self.sftp.rebuild_hidden_summary(SftpPane::Remote);
                                self.sftp.remote_filter.clear();
                                self.sftp.remote_marked.clear();
                                self.sftp.remote_selected = preselect_name
                                    .as_deref()
                                    .and_then(|name| {
                                        self.sftp
                                            .visible_remote_entries()
                                            .iter()
                                            .position(|e| e.name == name)
                                    })
                                    .unwrap_or(0);
                            }
                        }
                        let focus_note = if pane == SftpPane::Local
                            || self.sftp.active_pane == SftpPane::Remote
                        {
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
                        self.ensure_whale_sizes_current();
                    }
                    Err(err) => {
                        let failure = Some(ConnectFailure {
                            message: err.trim().to_string(),
                            initial_path: initial_path.clone(),
                        });
                        match pane {
                            SftpPane::Local => {
                                if let Some(left) = self.sftp.left_remote.as_mut() {
                                    left.failure = failure;
                                }
                            }
                            SftpPane::Remote => self.sftp.remote_failure = failure,
                        }
                        if !self.sftp.used_while_connecting {
                            self.sftp.active_pane = pane;
                        }
                        // Nobody is asked in batch mode: OpenSSH can only show the fingerprint of a
                        // new host in a terminal.
                        let unknown_key =
                            options::detect_host_key_issue(&err) == Some(HostKeyIssue::Unknown);
                        if let Some(diag) = known_hosts::parse_changed_host_key(
                            &err,
                            &alias,
                            target.effective_host_for_error(),
                            port,
                        ) {
                            self.open_from_background(Modal::HostKeyDiag(HostKeyDiagModalState {
                                diagnostic: diag,
                                verified_out_of_band: false,
                            }));
                            self.set_error(format!(
                                "Host key changed for '{alias}' — connection aborted"
                            ));
                        } else if allow_interactive_retry && {
                            let host = self.host_by_alias(&alias);
                            let is_ts_ssh = tailscale_auth::is_tailscale_ssh_target(host, &target);
                            tailscale_auth::is_tailscale_check_mode_error(&err, is_ts_ssh)
                        } {
                            let opened = self.start_tailscale_auth_from_background(
                                alias.clone(),
                                target,
                                TailscaleAuthRetry::Sftp {
                                    pane,
                                    alias: alias.clone(),
                                    initial_path,
                                },
                            );
                            if !opened {
                                self.set_info(format!(
                                    "Tailscale SSH re-auth required for '{alias}' — close active dialog and retry"
                                ));
                            }
                        } else if allow_interactive_retry
                            && self.settings.sftp_interactive_auth.value
                            && std::io::stdin().is_terminal()
                            && (control_master::is_interactive_auth_error(&err) || unknown_key)
                            && (control_master::is_supported() || !unknown_key)
                        {
                            if !control_master::is_supported() {
                                self.set_error(format!(
                                    "SFTP auth refused for '{alias}' — OpenSSH on Windows does not support ControlMaster sockets; load your key in ssh-agent (`ssh-add`)"
                                ));
                                return;
                            }
                            let summary = err.lines().next().unwrap_or(&err).trim().to_string();
                            let opened = self.open_from_background(Modal::InteractiveAuthRetry(
                                InteractiveAuthModalState {
                                    pane,
                                    alias: alias.clone(),
                                    target,
                                    initial_path,
                                    error_summary: summary,
                                    unknown_key,
                                },
                            ));
                            self.set_info(if opened && unknown_key {
                                format!("First connection to '{alias}' — its host key is unknown")
                            } else if opened {
                                format!(
                                    "SFTP auth refused for '{alias}' — interactive OpenSSH retry available"
                                )
                            } else {
                                format!(
                                    "SFTP auth refused for '{alias}' — connect again to authenticate interactively"
                                )
                            });
                        } else {
                            // The pane has the reason.
                            self.set_error(format!("No SFTP connection to '{alias}'"));
                        }
                    }
                }
            }
            AppEvent::RemoteBookmarkJumpFailed {
                pane,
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
                        remote_alias: self.sftp.pane_remote_alias(pane).map(ToString::to_string),
                        field_idx: 1,
                        error: Some(error),
                    }));
                }
            }
            AppEvent::RemoteDirLoaded { pane, path, result } => {
                self.sftp.busy_label = None;
                self.sftp.listing_arrived(pane);
                match result {
                    Ok((mut entries, hidden)) => match pane {
                        SftpPane::Local => {
                            let same = self
                                .sftp
                                .left_remote
                                .as_ref()
                                .is_some_and(|l| l.dir == path);
                            if same {
                                self.sftp.update_left_remote_entries(entries, hidden);
                            } else {
                                let from = match self.sftp.left_remote.as_mut() {
                                    Some(left) => std::mem::replace(&mut left.dir, path),
                                    None => String::new(),
                                };
                                sort_entries_with_sizes(
                                    &mut entries,
                                    self.sftp.sort,
                                    &self.sftp.local_dir_sizes,
                                    self.sftp.whale_mode,
                                );
                                self.sftp.local_entries = entries;
                                self.sftp.local_hidden_entries = hidden;
                                self.sftp.rebuild_hidden_summary(SftpPane::Local);
                                self.sftp.arrive_from(pane, &from);
                            }
                            self.sftp.local_whale_measured = None;
                        }
                        SftpPane::Remote => {
                            if self.sftp.remote_dir == path {
                                self.sftp.update_remote_entries(entries, hidden);
                            } else {
                                let from = std::mem::replace(&mut self.sftp.remote_dir, path);
                                sort_entries_with_sizes(
                                    &mut entries,
                                    self.sftp.sort,
                                    &self.sftp.remote_dir_sizes,
                                    self.sftp.whale_mode,
                                );
                                self.sftp.remote_entries = entries;
                                self.sftp.remote_hidden_entries = hidden;
                                self.sftp.rebuild_hidden_summary(SftpPane::Remote);
                                self.sftp.arrive_from(pane, &from);
                            }
                            self.sftp.remote_whale_measured = None;
                        }
                    },
                    Err(err) => self.set_error(err),
                }
                self.ensure_whale_sizes_current();
            }
            // The user may have gone elsewhere meanwhile.
            AppEvent::RemoteDirRefreshed {
                pane,
                path,
                entries,
                hidden,
            } => match pane {
                SftpPane::Local => {
                    if self
                        .sftp
                        .left_remote
                        .as_ref()
                        .is_some_and(|l| l.dir == path)
                    {
                        self.sftp.update_left_remote_entries(entries, hidden);
                        self.sftp.local_whale_measured = None;
                        self.ensure_whale_sizes_current();
                    }
                }
                SftpPane::Remote => {
                    if self.sftp.remote_dir == path {
                        self.sftp.invalidate_pane_dir_sizes(SftpPane::Remote);
                        self.sftp.update_remote_entries(entries, hidden);
                        self.sftp.remote_whale_measured = None;
                        self.ensure_whale_sizes_current();
                    }
                }
            },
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
                } else if let AppEvent::RemoteOpFinished { result, .. } = *event {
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
                let same_connection =
                    direction.is_local() || self.is_current_connection(connection);
                self.forget_transferred_sizes(direction, same_connection);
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
                if !same_connection {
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
                            TransferDirection::Upload | TransferDirection::UploadToLeft => {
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
                            TransferDirection::RemoteLeftToRight => {
                                self.sftp.local_marked.clear();
                                self.trigger_remote_refresh();
                            }
                            TransferDirection::RemoteRightToLeft => {
                                self.sftp.remote_marked.clear();
                                self.trigger_remote_refresh();
                            }
                            _ => {}
                        }
                    }
                    Err(err) => {
                        self.set_error(err);
                        match direction {
                            TransferDirection::Upload
                            | TransferDirection::UploadToLeft
                            | TransferDirection::RemoteLeftToRight
                            | TransferDirection::RemoteRightToLeft => {
                                self.trigger_remote_refresh();
                            }
                            TransferDirection::Download => {
                                let _ = self.sftp.refresh_all_local();
                            }
                            _ => {}
                        }
                    }
                }
            }
            AppEvent::RemoteOpFinished {
                pane,
                changed,
                result,
            } => {
                self.sftp.busy_label = None;
                self.sftp.forget_remote_dir_sizes(pane, &changed);
                match result {
                    Ok(msg) => {
                        self.set_success(msg);
                        match pane {
                            SftpPane::Local => self.sftp.local_marked.clear(),
                            SftpPane::Remote => self.sftp.remote_marked.clear(),
                        }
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
            AppEvent::RemoteEditUploaded { path, result } => {
                self.finish_remote_write();
                match result {
                    Ok(msg) => {
                        self.set_success(msg);
                        self.forget_remote_file_size(path);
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
                        if self.status.text == super::editor::loading_message(&title) {
                            self.status.text.clear();
                        }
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
                        if let EditorTarget::RemoteSftp { remote_path, .. } = target {
                            self.forget_remote_file_size(remote_path);
                        }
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
            AppEvent::DirSizeComputed {
                pane,
                generation,
                path,
                size,
                subdirs,
            } => {
                let current_gen = match pane {
                    SftpPane::Local => self.sftp.local_dir_size_gen,
                    SftpPane::Remote => self.sftp.remote_dir_size_gen,
                };
                if generation != current_gen {
                    return;
                }
                let is_empty = match pane {
                    SftpPane::Local => {
                        self.sftp.local_dir_size_pending.remove(&path);
                        self.sftp.local_dir_size_pending.is_empty()
                    }
                    SftpPane::Remote => {
                        self.sftp.remote_dir_size_pending.remove(&path);
                        self.sftp.remote_dir_size_pending.is_empty()
                    }
                };
                let is_remote = pane == SftpPane::Remote;
                self.sftp.keeping_selection(|sftp| {
                    sftp.insert_extra_dir_sizes(is_remote, subdirs);
                    if let Some(sz) = size {
                        sftp.insert_dir_size(is_remote, path, sz);
                        sftp.rebuild_hidden_summary(pane);
                        if sftp.whale_mode || sftp.sort == SftpSort::SizeDesc {
                            sftp.apply_sort();
                        }
                    }
                });
                if is_empty {
                    match pane {
                        SftpPane::Local => {
                            self.sftp.local_dir_size_cancel = None;
                            self.sftp.local_dir_size_tasks.clear();
                        }
                        SftpPane::Remote => {
                            self.sftp.remote_dir_size_cancel = None;
                            self.sftp.remote_dir_size_tasks.clear();
                        }
                    }
                }
            }
            AppEvent::DirSizeBatchFinished {
                pane,
                generation,
                quiet,
                result,
            } => {
                let current_gen = match pane {
                    SftpPane::Local => self.sftp.local_dir_size_gen,
                    SftpPane::Remote => self.sftp.remote_dir_size_gen,
                };
                if generation != current_gen {
                    return;
                }
                // Those still pending will not be measured.
                self.sftp.cancel_dir_size_pane(pane);
                match result {
                    Ok(count) => {
                        self.sftp.dir_size_error = None;
                        if count > 0 && !quiet {
                            self.set_success(format!("Computed size for {count} directory(ies)"));
                        }
                    }
                    Err(err) => {
                        if !quiet || self.sftp.dir_size_error.as_ref() != Some(&err) {
                            self.set_error(format!("Dir size failed: {err}"));
                        }
                        self.sftp.dir_size_error = Some(err);
                    }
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
            AppEvent::LocalDeleteFinished {
                paths,
                count,
                errors,
            } => {
                self.sftp.busy_label = None;
                self.sftp.forget_local_dir_sizes(&paths);
                let _ = self.sftp.refresh_all_local();
                if errors.is_empty() {
                    self.set_success(format!("Deleted {count} local item(s)"));
                } else {
                    self.set_error(format!("Delete errors: {}", errors.join("; ")));
                }
            }
            AppEvent::ClipboardBundleReady { result } => match result {
                Ok((content, msg)) => {
                    crate::editor::write_system_clipboard(&content);
                    self.set_success(msg);
                }
                Err(err) => self.set_error(err),
            },
            AppEvent::GitRadarLoaded { pane, dir, radar } => {
                let current = self.git_target_for_pane(pane);
                if current.is_none_or(|target| target.dir() != dir) {
                    return;
                }
                match pane {
                    SftpPane::Local => self.sftp.local_git = radar.clone(),
                    SftpPane::Remote => self.sftp.remote_git = radar.clone(),
                }
                let tower_target = match &self.modal {
                    Modal::GitTower(tower) if tower.pane == pane => Some(tower.target.clone()),
                    _ => None,
                };
                if let (Some(target), Some(r)) = (&tower_target, &radar)
                    && !r.untrusted_commands.is_empty()
                {
                    self.ask_to_trust_repo(target, r);
                }
                if let Modal::GitTower(ref mut tower) = self.modal
                    && tower.pane == pane
                    && let Some(radar) = radar
                {
                    tower.radar = radar;
                    tower.clamp_selection();
                }
            }
            AppEvent::GitTowerBundleLoaded { pane, result } => {
                let mut should_load_diff = false;
                if let Some(tower) = self.git_tower()
                    && tower.pane == pane
                {
                    tower.loading = false;
                    tower.reading_older = false;
                    match result {
                        Ok(bundle) => {
                            let first_time = tower.bundle.branches.is_empty();
                            let commit = match tower.tab {
                                GitTowerTab::Graph => tower.selected_ref_name(),
                                _ => None,
                            };
                            tower.bundle = bundle;
                            if first_time || !commit.is_none_or(|c| tower.select_commit(&c)) {
                                tower.select_first();
                            }
                            tower.clamp_selection();
                            should_load_diff = tower.tab != GitTowerTab::Dirty;
                        }
                        Err(err) => {
                            self.set_error(format!("Git Tower load failed: {err}"));
                        }
                    }
                }
                if should_load_diff {
                    self.go_to_commit();
                    self.trigger_git_tower_ref_diff();
                }
            }
            AppEvent::GitMoreCommitsLoaded {
                pane,
                asked,
                result,
            } => self.more_commits_loaded(pane, asked, result),
            AppEvent::GitRefChangesLoaded {
                request_id,
                what,
                result,
            } => {
                if let Some(tower) = self.git_tower()
                    && tower.diff_request_id == request_id
                {
                    let shown = GitRefDiffSummary {
                        label: what.label,
                        kind: what.kind,
                        right_ref: what.right,
                        ..GitRefDiffSummary::default()
                    };
                    tower.ref_diff = match result {
                        Ok(payload) => {
                            tower.file_selected = 0;
                            GitRefDiffSummary {
                                left_ref: payload.resolved_left,
                                files: payload.files,
                                commit_meta: payload.commit_meta,
                                mini_graph: payload.mini_graph,
                                ..shown
                            }
                        }
                        Err(err) => GitRefDiffSummary {
                            error: Some(err),
                            ..shown
                        },
                    };
                }
            }
            AppEvent::GitDiffLoaded { result } => {
                self.show_from_git_tower(result.map(Modal::FileDiff));
            }
            AppEvent::GitFileLoaded { result } => {
                self.show_from_git_tower(result.map(Modal::FilePreview));
            }
            AppEvent::GitActionFinished {
                pane,
                message,
                result,
            } => {
                match result {
                    Ok(()) => self.set_success(message),
                    Err(err) => {
                        let lines: Vec<_> = err.lines().filter(|line| !line.is_empty()).collect();
                        self.set_error(format!("Git action failed: {}", lines.join(" ")));
                    }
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
                self.refresh_git_tower_bundle();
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
                                self.sftp.set_panelized(pane, view);
                                self.sftp.local_filter.clear();
                                self.sftp.local_marked.clear();
                                self.sftp.local_selected = 0;
                            }
                            SftpPane::Remote => {
                                self.sftp.set_panelized(pane, view);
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
                    let _ = tx.send(AppEvent::RemoteEditUploaded {
                        path: temp.remote_path.clone(),
                        result,
                    });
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

    pub(super) fn finish_remote_write(&mut self) {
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

    pub(super) fn quit_unless_busy(&mut self) {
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

    pub(super) fn is_current_connection(&self, connection: u64) -> bool {
        self.sftp.client_for_connection(connection).is_some()
    }

    /// Show what was opened from the Git window, or go back to it.
    fn show_from_git_tower(&mut self, result: Result<Modal, String>) {
        self.sftp.busy_label = None;
        match result {
            Ok(modal) => self.modal = modal,
            Err(err) => {
                self.return_to_git_tower();
                self.set_error(err);
            }
        }
    }

    pub(super) fn return_to_git_tower(&mut self) {
        if let Some(tower) = self.git_tower_return.take() {
            self.modal = Modal::GitTower(tower);
        }
    }

    /// Show the outcome of a background task, unless the user has a dialog open: replacing it
    /// would lose what they are typing. Returns whether it is shown.
    pub(super) fn open_from_background(&mut self, modal: Modal) -> bool {
        let free = matches!(self.modal, Modal::None);
        if free {
            self.modal = modal;
        }
        free
    }

    pub(super) fn note_use_while_connecting(&mut self) {
        if self.active_tab == ActiveTab::Sftp && self.sftp.connecting {
            self.sftp.used_while_connecting = true;
        }
    }
}
