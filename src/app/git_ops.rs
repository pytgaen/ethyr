use super::*;

impl App {
    pub(super) fn git_target_for_pane(&self, pane: SftpPane) -> Option<GitTarget> {
        if !self.sftp.pane_is_remote(pane) {
            let dir = match pane {
                SftpPane::Local => self.sftp.local_dir.to_string_lossy().into_owned(),
                SftpPane::Remote => self.sftp.right_local_dir.to_string_lossy().into_owned(),
            };
            return Some(GitTarget::Local { dir });
        }
        let dir = self.sftp.pane_remote_dir(pane);
        if self.sftp.pane_remote_client(pane).is_none() || dir.is_empty() {
            return None;
        }
        let alias = self
            .sftp
            .pane_remote_alias(pane)
            .unwrap_or("remote")
            .to_string();
        let ssh_target = self
            .sftp
            .pane_remote_target(pane)
            .cloned()
            .unwrap_or_else(|| self.resolve_ssh_target(&alias));
        let shared = self.shared_connection(&ssh_target);
        Some(GitTarget::Remote {
            alias,
            ssh_target,
            config_path: self.custom_config_arg.clone(),
            shared,
            host_key_policy: self.host_key_policy(),
            dir: dir.to_string(),
        })
    }

    pub fn ensure_git_radar_current(&mut self) {
        if self.sftp.has_left_remote() {
            let ldir = self.sftp.pane_remote_dir(SftpPane::Local).to_string();
            if self.sftp.pane_remote_client(SftpPane::Local).is_some() && !ldir.is_empty() {
                if self.sftp.local_git_dir.as_deref() != Some(ldir.as_str()) {
                    self.refresh_git_radar(SftpPane::Local);
                }
            } else if self.sftp.local_git.is_some() || self.sftp.local_git_dir.is_some() {
                self.sftp.local_git = None;
                self.sftp.local_git_dir = None;
            }
        } else {
            let local_dir = self.sftp.local_dir.to_string_lossy().into_owned();
            if self.sftp.local_git_dir.as_deref() != Some(local_dir.as_str()) {
                self.refresh_git_radar(SftpPane::Local);
            }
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

    const NAVIGATION_PAUSE: Duration = Duration::from_millis(150);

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
        let trusted = self.local_state.trusted_repos.clone();
        let client = match &target {
            GitTarget::Remote { .. } => self.sftp.pane_remote_client(pane).cloned(),
            GitTarget::Local { .. } => None,
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let task = rt.spawn(async move {
                if let Some(client) = client {
                    // Going through several directories only looks at the last one.
                    tokio::time::sleep(Self::NAVIGATION_PAUSE).await;
                    if !client.may_be_in_git_repo(&dir).await {
                        let radar = None;
                        let _ = tx.send(AppEvent::GitRadarLoaded { pane, dir, radar });
                        return;
                    }
                }
                let radar = git::fetch_git_radar(&target, &trusted).await;
                let _ = tx.send(AppEvent::GitRadarLoaded { pane, dir, radar });
            });
            let running = match pane {
                SftpPane::Local => &mut self.sftp.local_git_task,
                SftpPane::Remote => &mut self.sftp.remote_git_task,
            };
            if let Some(outdated) = running.replace(task.abort_handle()) {
                outdated.abort();
            }
        }
    }

    pub fn active_git_radar(&self) -> Option<&GitRadar> {
        match self.sftp.active_pane {
            SftpPane::Local => self.sftp.local_git.as_ref(),
            SftpPane::Remote => self.sftp.remote_git.as_ref(),
        }
    }

    pub(super) fn open_git_tower(&mut self) {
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
        if !radar.untrusted_commands.is_empty() {
            self.ask_to_trust_repo(&target, &radar);
            return;
        }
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

    /// Show what the repository would run. Only a deliberate `y` accepts it.
    pub(super) fn ask_to_trust_repo(&mut self, target: &GitTarget, radar: &GitRadar) {
        const MAX_COMMANDS: usize = 6;
        const MAX_CHARS: usize = 300;
        let place = match target {
            GitTarget::Local { .. } => "this computer".to_string(),
            GitTarget::Remote { alias, .. } => format!("'{alias}'"),
        };
        let mut message = format!(
            "{}\ndefines commands that Git runs on {place} whenever it compares files:\n",
            radar.repo_root
        );
        for command in radar.untrusted_commands.iter().take(MAX_COMMANDS) {
            let mut shown: String = command
                .chars()
                .take(MAX_CHARS)
                .map(|c| if c.is_control() { '·' } else { c })
                .collect();
            if command.chars().count() > MAX_CHARS {
                shown.push_str("… (cut, see .git/config)");
            }
            message.push_str(&format!("\n  {shown}"));
        }
        let hidden = radar.untrusted_commands.len().saturating_sub(MAX_COMMANDS);
        if hidden > 0 {
            message.push_str(&format!("\n  … and {hidden} more, see .git/config"));
        }
        message.push_str(
            "\n\nAccept only if you know where this repository comes from.\nYou are asked again if these commands change.",
        );
        self.modal = Modal::Confirm {
            title: "Trust This Repository?".to_string(),
            message,
            guard: ConfirmGuard::YOnly,
            action: DeleteAction::GitTrustRepo {
                key: target.trust_key(&radar.repo_root),
                commands: radar.untrusted_commands.clone(),
            },
        };
    }

    pub(super) fn revoke_git_trust(&mut self) {
        let pane = self.sftp.active_pane;
        let (Some(target), Some(radar)) = (self.git_target_for_pane(pane), self.active_git_radar())
        else {
            self.set_info("Not inside a Git repository");
            return;
        };
        let name = radar.repo_name.clone();
        let key = target.trust_key(&radar.repo_root);
        if self.local_state.revoke_repo_trust(&key) {
            self.refresh_git_radar(pane);
            self.set_success(format!("'{name}' is no longer trusted"));
        } else {
            self.set_info(format!("'{name}' was never trusted explicitly"));
        }
    }

    pub(super) fn refresh_git_tower_bundle(&mut self) {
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

    pub(super) fn trigger_git_tower_ref_diff(&mut self) {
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

    pub(super) fn launch_git_refs_diff(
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

    pub(super) fn spawn_git_checkout(
        &mut self,
        pane: SftpPane,
        target: GitTarget,
        branch: String,
        is_remote: bool,
    ) {
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let (message, result) = if is_remote {
                    match git::checkout_remote_branch(&target, &branch).await {
                        Ok(local) => (
                            format!("Switched to branch '{local}' (tracking '{branch}')"),
                            Ok(()),
                        ),
                        Err(err) => (String::new(), Err(err)),
                    }
                } else {
                    (
                        format!("Switched to branch '{branch}'"),
                        git::checkout_branch(&target, &branch).await,
                    )
                };
                let _ = tx.send(AppEvent::GitActionFinished {
                    pane,
                    message,
                    result,
                });
            });
        }
    }

    pub(super) fn spawn_git_fetch(&mut self, pane: SftpPane, target: GitTarget) {
        let tx = self.event_tx.clone();
        self.set_info("Fetching all Git remotes (--prune)…");
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                match git::fetch_all(&target).await {
                    Ok(msg) => {
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message: msg,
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

    pub(super) fn spawn_git_pull_ff(&mut self, pane: SftpPane, target: GitTarget) {
        let tx = self.event_tx.clone();
        self.set_info("Running git pull --ff-only…");
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                match git::pull_ff_only(&target).await {
                    Ok(msg) => {
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message: msg,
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

    pub(super) fn spawn_git_create_checkpoint(
        &mut self,
        pane: SftpPane,
        target: GitTarget,
        label: String,
    ) {
        let trusted = self.local_state.trusted_repos.clone();
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                match git::create_checkpoint(&target, &label, &trusted).await {
                    Ok(checkpoint) => {
                        let _ = tx.send(AppEvent::GitActionFinished {
                            pane,
                            message: checkpoint.summary(),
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

    pub(super) fn jump_to_worktree(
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

    pub(super) fn open_worktree_dual_pane(
        &mut self,
        is_remote: bool,
        wt_path: String,
        branch: String,
    ) {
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

    pub(super) fn panelize_git_ref_changes(
        &mut self,
        pane: SftpPane,
        repo_root: &str,
        diff: &GitRefDiffSummary,
    ) {
        if diff.files.is_empty() {
            self.set_info("No changed files to show");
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
            "Showing {count} changed file(s) from {}",
            diff.label
        ));
    }

    pub(super) fn try_trigger_git_head_diff_for_selected(&mut self) -> bool {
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

    pub(super) fn launch_git_head_diff(
        &mut self,
        target: GitTarget,
        rel_path: String,
        abs_path: String,
    ) {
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

    pub(super) fn spawn_git_stage_toggle(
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

    pub(super) fn panelize_git_dirty(&mut self, pane: SftpPane, radar: &GitRadar) {
        if radar.dirty_files.is_empty() {
            self.set_info("Working tree is clean — no file to show");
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
        self.set_success(format!(
            "Showing {count} file(s) changed since the last commit"
        ));
    }
}
