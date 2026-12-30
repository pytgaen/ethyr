use super::*;

impl App {
    pub fn open_remote_tmux_modal(&mut self, host: &SshHost) {
        let target = self.effective_ssh_target(host);
        self.open_remote_tmux_modal_raw(host.alias.clone(), target);
    }

    pub fn open_remote_tmux_modal_raw(&mut self, alias: String, target: route::SshTarget) {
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

    /// Returns whether `alias` is in the list as it is filtered now.
    pub(super) fn select_host(&mut self, alias: &str) -> bool {
        let shown = self.filtered_host_indices();
        let position = shown.iter().position(|&i| self.hosts[i].alias == alias);
        self.host_selected = position.unwrap_or(self.host_selected);
        position.is_some()
    }

    pub(super) fn handle_host_manage_key(&mut self, mut state: HostManageState, key: KeyEvent) {
        let choices = HostManageState::CHOICES;
        let action = match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return,
            KeyCode::Enter => Some(choices[state.selected].1),
            KeyCode::Char(c) if key.modifiers.is_empty() => {
                let found = choices.iter().find(|(letter, _)| *letter == c);
                found.map(|(_, action)| *action)
            }
            _ => None,
        };
        let Some(action) = action else {
            let step = match key.code {
                KeyCode::Down | KeyCode::Char('j') => 1,
                KeyCode::Up | KeyCode::Char('k') => choices.len() - 1,
                _ => 0,
            };
            state.selected = (state.selected + step) % choices.len();
            self.modal = Modal::HostManage(state);
            return;
        };
        if matches!(action, ActionId::HostEdit | ActionId::HostDelete) {
            let Some(alias) = &state.alias else {
                self.set_info("No host is selected");
                self.modal = Modal::HostManage(state);
                return;
            };
            if !self.select_host(alias) {
                self.set_error(format!("'{alias}' is no longer in the list"));
                return;
            }
        }
        self.execute_action(action);
    }

    /// Unified `a` (Attach) behavior matching `ethyr session attach` / `ethyr session cluster`:
    /// - >= 2 marked hosts -> synchronized local tmux cluster on the marked selection
    /// - 1 marked host -> remote tmux attach (`main`) on that marked host
    /// - active tag filter (`g`) with >= 2 visible hosts -> synchronized tmux cluster on that tag
    /// - otherwise -> remote tmux attach (`main`) on the currently selected host
    pub(super) fn trigger_smart_attach(&mut self) {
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

    pub(super) fn launch_local_tmux_cluster(&mut self, window_name: String, chosen: Vec<SshHost>) {
        if chosen.is_empty() {
            self.set_error("No hosts to open in tmux cluster");
            return;
        }

        let targets: Vec<(String, route::SshTarget)> = chosen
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

    pub(super) fn trigger_ping(&mut self, host: SshHost) {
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

    /// Ping many hosts concurrently with bounded parallelism to avoid spawning hundreds of sockets/SSH procs at once.
    pub(super) fn trigger_ping_many(&mut self, targets: Vec<SshHost>) {
        let sem = Arc::new(tokio::sync::Semaphore::new(24));
        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        for host in targets {
            let alias = host.alias.clone();
            self.pings.insert(alias.clone(), PingStatus::Checking);
            let cfg = cfg.clone();
            let tx = self.event_tx.clone();
            let sem = Arc::clone(&sem);
            tokio::spawn(async move {
                let _permit = sem.acquire_owned().await;
                let status = ping::probe_host(cfg.as_deref(), &host, hk).await;
                let _ = tx.send(AppEvent::PingResult { alias, status });
            });
        }
    }

    pub(super) fn trigger_telemetry(&mut self, host: SshHost) {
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
                    route::tailscale_fallback_target(&host)
                        .unwrap_or_else(|| route::SshTarget::new(host.ssh_target()))
                } else {
                    route::SshTarget::new(host.ssh_target())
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

    pub(super) fn trigger_run_snippet(&mut self) {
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
            if self.snippet_scope == SnippetScope::MarkedHosts {
                let scope_key = self
                    .settings
                    .keybindings
                    .label_for(ActionId::SnippetCycleScope);
                self.set_error(format!(
                    "No marked hosts — mark hosts with Space in [1] Hosts or press '{scope_key}' to change scope"
                ));
            } else {
                self.set_error("No target hosts available");
            }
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

    pub(super) fn run_snippet(&mut self, snippet: Snippet, targets: Vec<SshHost>) {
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
        let sem = Arc::new(tokio::sync::Semaphore::new(16));

        for host in targets {
            let alias = host.alias.clone();
            let policy = self.route_policy_for(&alias);
            let cached = self.route_cache.get(&alias).copied();
            let cmd = snippet.command.clone();
            let cfg = self.custom_config_arg.clone();
            let hk = self.host_key_policy();
            let tx = self.event_tx.clone();
            let sem = Arc::clone(&sem);
            tokio::spawn(async move {
                let _permit = sem.acquire_owned().await;
                let target = if policy == RoutePolicy::AutoLanFirst
                    && let Some(kind) = cached
                {
                    if kind == RouteKind::TailscaleFallback {
                        route::tailscale_fallback_target(&host)
                            .unwrap_or_else(|| route::SshTarget::new(host.ssh_target()))
                    } else {
                        route::SshTarget::new(host.ssh_target())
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

    pub fn start_tailscale_auth(
        &mut self,
        alias: String,
        target: route::SshTarget,
        retry: TailscaleAuthRetry,
    ) {
        self.tailscale_auth_task = None;
        self.tailscale_auth_session_id = self.tailscale_auth_session_id.wrapping_add(1);
        let session_id = self.tailscale_auth_session_id;

        self.modal = Modal::TailscaleAuth(TailscaleAuthModalState {
            session_id,
            alias: alias.clone(),
            target: target.clone(),
            url: None,
            status: TailscaleAuthStatus::RequestingUrl,
            spinner_tick: 0,
            browser_note: None,
            retry,
        });
        self.set_info(format!("Tailscale SSH check-mode re-auth for '{alias}'..."));

        let cfg = self.custom_config_arg.clone();
        let hk = self.host_key_policy();
        let tx = self.event_tx.clone();
        let handle = tokio::spawn(async move {
            let tx_url = tx.clone();
            let result = tailscale_auth::run_tailscale_auth_session(
                cfg.as_deref(),
                &target,
                hk,
                move |url| {
                    let _ = tx_url.send(AppEvent::TailscaleAuthUrl { session_id, url });
                },
            )
            .await;
            let _ = tx.send(AppEvent::TailscaleAuthFinished { session_id, result });
        });
        self.tailscale_auth_task = Some(AbortOnDrop(handle.abort_handle()));
    }

    pub fn start_tailscale_auth_from_background(
        &mut self,
        alias: String,
        target: route::SshTarget,
        retry: TailscaleAuthRetry,
    ) -> bool {
        if !matches!(self.modal, Modal::None) {
            return false;
        }
        self.start_tailscale_auth(alias, target, retry);
        true
    }

    pub fn cancel_tailscale_auth(&mut self) {
        self.tailscale_auth_task = None;
        self.tailscale_auth_session_id = self.tailscale_auth_session_id.wrapping_add(1);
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
}
