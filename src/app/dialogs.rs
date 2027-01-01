use super::*;

impl App {
    pub(super) fn transfer_new_items_only(&mut self, state: OverwriteGuardState) {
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
    pub(super) fn guard_for_host(&self, alias: &str) -> ConfirmGuard {
        if self.is_protected_alias(alias) {
            ConfirmGuard::type_alias(alias)
        } else {
            ConfirmGuard::YOnly
        }
    }

    /// Run rsync, asking first when it writes to a protected host or deletes files.
    pub(super) fn confirm_or_start_sync(&mut self, job: RsyncJob) {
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

    pub(super) fn execute_confirm_action(&mut self, action: DeleteAction) {
        match action {
            DeleteAction::Rsync { job } => self.start_sync(job),
            DeleteAction::RunSnippet { snippet, targets } => self.run_snippet(snippet, targets),
            DeleteAction::RunFileAction { name, command, ctx } => {
                self.execute_file_action(name, command, ctx)
            }
            DeleteAction::GitTrustRepo { key, commands } => {
                self.local_state.trust_repo(key, commands);
                let radar = match self.sftp.active_pane {
                    SftpPane::Local => self.sftp.local_git.as_mut(),
                    SftpPane::Remote => self.sftp.remote_git.as_mut(),
                };
                if let Some(radar) = radar {
                    radar.untrusted_commands.clear();
                }
                self.open_git_tower();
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
                is_remote,
            } => {
                self.spawn_git_checkout(pane, target, branch, is_remote);
            }
            DeleteAction::GitPullFf { pane, target } => {
                self.spawn_git_pull_ff(pane, target);
            }
            DeleteAction::GitDeleteBranch {
                pane,
                target,
                branch,
                force,
                contained_in,
            } => {
                let tx = self.event_tx.clone();
                let message = format!("Deleted branch '{branch}'");
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        let result =
                            git::delete_branch(&target, &branch, force, contained_in.as_deref())
                                .await;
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
                let deleted: Vec<String> = entries
                    .iter()
                    .map(|(path, ..)| path.to_string_lossy().into_owned())
                    .collect();
                self.sftp.local_marked.clear();
                if self.sftp.is_local_dual_pane() {
                    self.sftp.remote_marked.clear();
                }
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    let tx = self.event_tx.clone();
                    self.sftp.busy_label = Some(format!("Deleting {count} local item(s)..."));
                    let paths = deleted;
                    rt.spawn(async move {
                        let errors = tokio::task::spawn_blocking(move || {
                            let mut errors = Vec::new();
                            for (path, name, is_dir) in entries {
                                if let Err(err) = local::remove(&path, is_dir) {
                                    errors.push(format!("{name}: {err}"));
                                }
                            }
                            errors
                        })
                        .await
                        .unwrap_or_else(|e| vec![format!("Delete worker failed: {e}")]);
                        let _ = tx.send(AppEvent::LocalDeleteFinished {
                            paths,
                            count,
                            errors,
                        });
                    });
                } else {
                    let mut errors = Vec::new();
                    for (path, name, is_dir) in entries {
                        if let Err(err) = local::remove(&path, is_dir) {
                            errors.push(format!("{name}: {err}"));
                        }
                    }
                    self.sftp.forget_local_dir_sizes(&deleted);
                    let _ = self.sftp.refresh_all_local();
                    if errors.is_empty() {
                        self.set_success(format!("Deleted {count} local item(s)"));
                    } else {
                        self.set_error(format!("Delete errors: {}", errors.join("; ")));
                    }
                }
            }
            DeleteAction::RemoteEntries {
                pane,
                connection,
                alias,
                entries,
            } => {
                let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
                    self.set_error("No active SFTP session");
                    return;
                };
                if connection.is_some_and(|cid| client.id != cid)
                    || (!alias.is_empty()
                        && self.sftp.pane_remote_alias(pane) != Some(alias.as_str()))
                {
                    self.set_error(format!(
                        "Refused remote delete: active SFTP host changed (entries belonged to '{alias}')"
                    ));
                    return;
                }
                let count = entries.len();
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Deleting {count} remote item(s)..."));
                tokio::spawn(async move {
                    let result = async {
                        for (path, _name) in &entries {
                            client.remove(path).await?;
                        }
                        Ok::<String, anyhow::Error>(format!("Deleted {count} remote item(s)"))
                    }
                    .await
                    .map_err(|e| e.to_string());
                    let _ = tx.send(client.tag(AppEvent::RemoteOpFinished {
                        pane,
                        changed: entries.into_iter().map(|(path, _)| path).collect(),
                        result,
                    }));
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
            DeleteAction::AllTunnels => {
                self.tunnels.stop_all();
                self.set_info("Stopped all tunnels");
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

    pub(super) fn execute_input_action(&mut self, action: InputAction, value: String) {
        match action {
            InputAction::MkdirLocal(pane) => {
                let base_dir = match pane {
                    SftpPane::Local => self.sftp.local_dir.clone(),
                    SftpPane::Remote => self.sftp.right_local_dir.clone(),
                };
                match local::mkdir(&base_dir, &value) {
                    Ok(path) => {
                        self.sftp
                            .forget_local_dir_sizes(&[path.to_string_lossy().into_owned()]);
                        let _ = self.sftp.refresh_all_local();
                        self.set_success(format!("Created local directory '{value}'"));
                    }
                    Err(err) => self.set_error(err.to_string()),
                }
            }
            InputAction::MkdirRemote(pane) => {
                let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
                    self.set_error("Not connected");
                    return;
                };
                let target = join_remote_path(self.sftp.pane_remote_dir(pane), &value);
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Creating {value}..."));
                tokio::spawn(async move {
                    let result = client
                        .mkdir(&target)
                        .await
                        .map(|()| format!("Created remote directory '{value}'"))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(client.tag(AppEvent::RemoteOpFinished {
                        pane,
                        changed: vec![target],
                        result,
                    }));
                });
            }
            InputAction::NewFileLocal(pane) => {
                let base_dir = match pane {
                    SftpPane::Local => self.sftp.local_dir.clone(),
                    SftpPane::Remote => self.sftp.right_local_dir.clone(),
                };
                match local::create_file(&base_dir, &value) {
                    Ok(path) => {
                        if value.starts_with('.') {
                            self.sftp.show_hidden = true;
                        }
                        self.sftp
                            .forget_local_dir_sizes(&[path.to_string_lossy().into_owned()]);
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
            InputAction::NewFileRemote(pane) => {
                if value.is_empty()
                    || value == "."
                    || value == ".."
                    || value.contains('/')
                    || value.contains('\\')
                {
                    self.set_error(format!("Invalid file name '{value}'"));
                    return;
                }
                let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
                    self.set_error("Not connected");
                    return;
                };
                if value.starts_with('.') {
                    self.sftp.show_hidden = true;
                }
                let remote_path = join_remote_path(self.sftp.pane_remote_dir(pane), &value);
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Creating {value}..."));
                tokio::spawn(async move {
                    let result = client
                        .create_empty_file(&remote_path)
                        .await
                        .map(|()| format!("Created remote file '{value}' (press 'e' to edit)"))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(client.tag(AppEvent::RemoteOpFinished {
                        pane,
                        changed: vec![remote_path],
                        result,
                    }));
                });
            }
            InputAction::RenameLocal { old_path } => match local::rename(&old_path, &value) {
                Ok(new_path) => {
                    let changed = [old_path, new_path].map(|p| p.to_string_lossy().into_owned());
                    self.sftp.forget_local_dir_sizes(&changed);
                    let _ = self.sftp.refresh_all_local();
                    self.set_success(format!("Renamed to '{value}'"));
                }
                Err(err) => self.set_error(err.to_string()),
            },
            InputAction::RenameRemote { pane, old_path } => {
                let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
                    self.set_error("Not connected");
                    return;
                };
                let trimmed = value.trim();
                if trimmed.is_empty()
                    || trimmed == "."
                    || trimmed == ".."
                    || trimmed.contains('/')
                    || trimmed.contains('\\')
                {
                    self.set_error(format!("Invalid entry name: '{value}'"));
                    return;
                }
                let parent = parent_remote_path(&old_path);
                let new_path = join_remote_path(&parent, trimmed);
                let new_name = trimmed.to_string();
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Renaming to {new_name}..."));
                tokio::spawn(async move {
                    let result = client
                        .rename(&old_path, &new_path)
                        .await
                        .map(|()| format!("Renamed remote entry to '{new_name}'"))
                        .map_err(|e| e.to_string());
                    let _ = tx.send(client.tag(AppEvent::RemoteOpFinished {
                        pane,
                        changed: vec![old_path, new_path],
                        result,
                    }));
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
                            self.ensure_whale_sizes_current();
                            self.set_info(format!("Local dir: {}", dir.display()));
                        }
                    }
                    Err(err) => self.set_error(err.to_string()),
                }
            }
            InputAction::GoToRemotePath(pane) => {
                let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
                    self.set_error("Not connected");
                    return;
                };
                let current_dir = self.sftp.pane_remote_dir(pane).to_string();
                let show_hidden = self.sftp.show_hidden;
                let sort = self.sftp.sort;
                let tx = self.event_tx.clone();
                self.sftp.busy_label = Some(format!("Opening {value}..."));
                tokio::spawn(async move {
                    match client.resolve_dir(&current_dir, &value).await {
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
                            let _ = tx.send(client.tag(AppEvent::RemoteDirLoaded {
                                pane,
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
            InputAction::ChmodRemote { pane, path, name } => match parse_octal_mode(&value) {
                Ok(mode) => {
                    let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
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
                        let _ = tx.send(client.tag(AppEvent::RemoteOpFinished {
                            pane,
                            changed: vec![path],
                            result,
                        }));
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
}
