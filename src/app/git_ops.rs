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
        let mut tower = GitTowerState::new(pane, target, radar);
        tower.loading = true;
        self.modal = Modal::GitTower(Box::new(tower));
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

    /// The Git window, even while a file that was opened from it is shown.
    pub(super) fn git_tower(&mut self) -> Option<&mut GitTowerState> {
        match &mut self.modal {
            Modal::GitTower(tower) => Some(tower),
            _ => self.git_tower_return.as_deref_mut(),
        }
    }

    pub(super) fn refresh_git_tower_bundle(&mut self) {
        const MAX_COMMITS: usize = 5000;
        let Some(tower) = self.git_tower() else {
            return;
        };
        let (pane, target, all_branches) =
            (tower.pane, tower.target.clone(), tower.graph_all_branches);
        // As many commits as before, to stay on the same one.
        let commits = tower.bundle.graph.len();
        let commits = commits.clamp(git::GRAPH_COMMITS, MAX_COMMITS);
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let result = git::fetch_tower_bundle(&target, all_branches, commits).await;
                let _ = tx.send(AppEvent::GitTowerBundleLoaded { pane, result });
            });
        }
    }

    /// Reads the commits the selection is about to reach, or those up to `going_to`.
    pub(super) fn read_more_commits(&mut self) {
        let Some(tower) = self.git_tower() else {
            return;
        };
        let Some(asked) = tower.more_commits_to_read() else {
            return;
        };
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return;
        };
        tower.reading_older = true;
        let (pane, target) = (tower.pane, tower.target.clone());
        let tx = self.event_tx.clone();
        rt.spawn(async move {
            let result = git::fetch_more_commits(&target, &asked).await;
            let _ = tx.send(AppEvent::GitMoreCommitsLoaded {
                pane,
                asked,
                result,
            });
        });
    }

    pub(super) fn more_commits_loaded(
        &mut self,
        pane: SftpPane,
        asked: MoreCommits,
        result: Result<String, String>,
    ) {
        let Some(tower) = self.git_tower() else {
            return;
        };
        if tower.pane != pane || tower.graph_all_branches != asked.all_branches {
            return;
        }
        tower.reading_older = false;
        let raw = match result {
            Ok(raw) => raw,
            Err(err) => {
                tower.going_to = None;
                self.set_error(format!("Reading older commits failed: {err}"));
                return;
            }
        };
        let selected = tower.selected_ref_name();
        if !tower.bundle.show_more(&raw, &asked) {
            tower.loading = true;
            self.refresh_git_tower_bundle();
            return;
        }
        if tower.tab != GitTowerTab::Graph {
            return;
        }
        if let Some(commit) = selected {
            tower.select_commit(&commit);
        }
        let going_to = tower.going_to.take();
        let arrival = going_to.map(|commit| match tower.select_commit(&commit) {
            true => format!("{commit} is {} commits back", tower.selected + 1),
            false => {
                let read = tower.bundle.graph.len();
                format!("{commit} is not in the last {read} commits")
            }
        });
        // The list may have been empty before.
        let compared = tower.comparison_spec().map(|what| what.right);
        let moved = compared.is_some_and(|right| right != tower.ref_diff.right_ref);
        if moved {
            self.trigger_git_tower_ref_diff();
        }
        if let Some(arrival) = arrival {
            self.set_info(arrival);
            // What was read stops there: go on, to show what is around.
            self.read_more_commits();
        }
    }

    /// Selects the commit the graph was opened for, after reading what is missing.
    pub(super) fn go_to_commit(&mut self) {
        let Some(tower) = self.git_tower() else {
            return;
        };
        let Some(commit) = tower.going_to.clone().filter(|_| !tower.loading) else {
            return;
        };
        if tower.select_commit(&commit) {
            tower.going_to = None;
        } else if !tower.graph_all_branches {
            tower.graph_all_branches = true;
            tower.loading = true;
            self.refresh_git_tower_bundle();
        } else if tower.bundle.has_older {
            self.read_more_commits();
            self.set_info(format!("Looking for {commit} in older commits…"));
        } else {
            tower.going_to = None;
            self.set_info(format!("{commit} is not in the graph"));
        }
    }

    /// Opens the selected file as it was in the selected version.
    pub(super) fn show_git_file_version(&mut self, tower: Box<GitTowerState>) {
        let Some(file) = tower.selected_file().cloned() else {
            self.modal = Modal::GitTower(tower);
            return;
        };
        let version = tower.version_of(&file);
        let target = tower.target.clone();
        self.git_tower_return = Some(tower);
        let shown = version.trim_start_matches("refs/ethyr/checkpoints/");
        let shown = shown.to_string();
        self.sftp.busy_label = Some(format!("Reading {} in {shown}…", file.rel_path));
        let tx = self.event_tx.clone();
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                let path = file.rel_path;
                let result = git::read_file_version(&target, &version, &path, PREVIEW_MAX_BYTES)
                    .await
                    .map(|(bytes, size)| {
                        let name = path.rsplit('/').next().unwrap_or(&path).to_string();
                        let truncated = size > bytes.len() as u64;
                        let is_remote = target.is_remote();
                        FilePreviewState {
                            version: Some(shown),
                            ..FilePreviewState::from_bytes(
                                name, path, is_remote, size, &bytes, truncated,
                            )
                        }
                    });
                let _ = tx.send(AppEvent::GitFileLoaded { result });
            });
        }
    }

    pub(super) fn trigger_git_tower_ref_diff(&mut self) {
        let tx = self.event_tx.clone();
        let Some(tower) = self.git_tower() else {
            return;
        };
        if tower.tab == GitTowerTab::Dirty {
            return;
        }
        // Going through several commits only looks at the last one.
        let outdated = tower.diff_task.take().filter(|task| !task.is_finished());
        if let Some(outdated) = &outdated {
            outdated.abort();
        }
        let Some(what) = tower.comparison_spec() else {
            tower.ref_diff = GitRefDiffSummary::default();
            return;
        };
        tower.diff_request_id += 1;
        tower.ref_diff = GitRefDiffSummary {
            label: what.label.clone(),
            kind: what.kind,
            left_ref: what.left.clone(),
            right_ref: what.right.clone(),
            loading: true,
            ..GitRefDiffSummary::default()
        };
        tower.file_selected = 0;
        let (target, request_id) = (tower.target.clone(), tower.diff_request_id);
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let task = rt.spawn(async move {
                if outdated.is_some() {
                    tokio::time::sleep(Self::NAVIGATION_PAUSE).await;
                }
                let result = git::fetch_ref_changes(&target, &what).await;
                let _ = tx.send(AppEvent::GitRefChangesLoaded {
                    request_id,
                    what,
                    result,
                });
            });
            tower.diff_task = Some(task.abort_handle());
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
                    is_hidden_summary: false,
                    size,
                    disk_usage: None,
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
                self.sftp.set_panelized(pane, view);
                self.sftp.local_filter.clear();
                self.sftp.local_selected = 0;
            }
            SftpPane::Remote => {
                self.sftp.set_panelized(pane, view);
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
                    is_hidden_summary: false,
                    size,
                    disk_usage: None,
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
                self.sftp.set_panelized(pane, view);
                self.sftp.local_filter.clear();
                self.sftp.local_selected = 0;
            }
            SftpPane::Remote => {
                self.sftp.set_panelized(pane, view);
                self.sftp.remote_filter.clear();
                self.sftp.remote_selected = 0;
            }
        }
        self.set_success(format!(
            "Showing {count} file(s) changed since the last commit"
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 700 commits on `main`, a tag on the 50th, and a branch started from the 100th.
    fn long_history(dir: &Path) -> PathBuf {
        let repo = dir.join("repo");
        let git = |args: &[&str]| {
            let mut command = std::process::Command::new("git");
            command
                .args(args)
                .env("GIT_CONFIG_GLOBAL", dir.join("none"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdin(std::process::Stdio::piped());
            command
        };
        let path = repo.to_str().unwrap();
        assert!(
            git(&["init", "-qb", "main", path])
                .status()
                .unwrap()
                .success()
        );
        let mut history = String::new();
        let mut commit = |branch: &str, n: usize, from: &str| {
            let subject = format!("{branch} {n}");
            history.push_str(&format!(
                "commit refs/heads/{branch}\ncommitter A <a@b.c> {} +0000\ndata {}\n{subject}\n{from}M 100644 inline f.txt\ndata {}\n{subject}\n",
                1_700_000_000 + n * 60,
                subject.len(),
                subject.len(),
            ));
            if (branch, n) == ("main", 50) {
                history.push_str("tag v0.1\nfrom refs/heads/main\ntagger A <a@b.c> 1700000000 +0000\ndata 3\nold\n");
            }
        };
        for n in 1..=100 {
            commit("main", n, "");
        }
        commit("old/topic", 101, "from refs/heads/main\n");
        for n in 101..=700 {
            commit("main", n, "");
        }
        let mut import = git(&["-C", path, "fast-import", "--quiet"])
            .spawn()
            .unwrap();
        let mut stdin = import.stdin.take().unwrap();
        stdin.write_all(history.as_bytes()).unwrap();
        drop(stdin);
        assert!(import.wait().unwrap().success());
        assert!(
            git(&["-C", path, "reset", "-q", "--hard"])
                .status()
                .unwrap()
                .success()
        );
        repo
    }

    fn app_on(dir: &Path, repo: &Path) -> App {
        let cfg = dir.join("config");
        std::fs::write(&cfg, "Host web\n").unwrap();
        let mut app = App::new(Some(cfg)).unwrap();
        app.active_tab = ActiveTab::Sftp;
        app.sftp.local_dir = repo.to_path_buf();
        app.sftp.active_pane = SftpPane::Local;
        let target = app.git_target_for_pane(SftpPane::Local).unwrap();
        let mut tower = GitTowerState::new(SftpPane::Local, target, GitRadar::default());
        tower.loading = true;
        app.modal = Modal::GitTower(Box::new(tower));
        app.refresh_git_tower_bundle();
        app
    }

    /// Handles what comes from the background until nothing is expected any more.
    async fn settle(app: &mut App) {
        let waiting = |app: &mut App| {
            app.sftp.busy_label.is_some()
                || app.git_tower().is_some_and(|tower| {
                    tower.loading || tower.reading_older || tower.ref_diff.loading
                })
        };
        while waiting(app) {
            let event = tokio::time::timeout(Duration::from_secs(20), app.event_rx.recv());
            let event = event.await.expect("nothing came").unwrap();
            app.handle_async_event(event);
        }
    }

    async fn press(app: &mut App, keys: &str) {
        for key in keys.chars() {
            let code = match key {
                '↓' => KeyCode::Down,
                '⇟' => KeyCode::PageDown,
                '⤓' => KeyCode::End,
                '⏎' => KeyCode::Enter,
                '⎋' => KeyCode::Esc,
                key => KeyCode::Char(key),
            };
            app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
        }
        settle(app).await;
    }

    fn tower(app: &App) -> &GitTowerState {
        match &app.modal {
            Modal::GitTower(tower) => tower,
            _ => panic!("the Git window is not shown"),
        }
    }

    /// The selected commit, and how many were read.
    fn commit(app: &App) -> (String, usize) {
        let tower = tower(app);
        let sha = tower.selected_ref_name().expect("nothing is selected");
        let graph = &tower.bundle.graph;
        let entry = graph.iter().find(|entry| entry.sha == sha).unwrap();
        assert_eq!(tower.tab, GitTowerTab::Graph);
        assert_eq!(
            tower.ref_diff.right_ref, sha,
            "the details are those of the commit"
        );
        (entry.subject.clone(), graph.len())
    }

    fn at(subject: &str, read: usize) -> (String, usize) {
        (subject.to_string(), read)
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_graph_goes_on_as_one_scrolls() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_on(dir.path(), &long_history(dir.path()));
        settle(&mut app).await;
        assert_eq!(commit(&app), at("main 700", 100));
        press(&mut app, "⇟⇟⇟⇟").await;
        assert_eq!(commit(&app), at("main 660", 100));
        press(&mut app, "⇟").await;
        assert_eq!(
            commit(&app),
            at("main 650", 400),
            "read before it is needed"
        );

        // A refresh stays where one was.
        app.refresh_git_tower_bundle();
        tower_mut(&mut app).loading = true;
        settle(&mut app).await;
        assert_eq!(commit(&app), at("main 650", 400));

        press(&mut app, "⤓").await;
        assert_eq!(commit(&app), at("main 301", 701));
        press(&mut app, "⤓").await;
        assert_eq!(commit(&app), at("main 1", 701));
        assert!(!tower(&app).bundle.has_older);
        press(&mut app, "↓").await;
        assert_eq!(
            commit(&app),
            at("main 700", 701),
            "it starts again at the end"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_filter_searches_older_commits_on_demand() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = app_on(dir.path(), &long_history(dir.path()));
        settle(&mut app).await;
        press(&mut app, "/topic 101").await;
        assert_eq!(tower(&app).bundle.graph.len(), 100, "not while typing");
        press(&mut app, "⏎").await;
        assert_eq!(commit(&app).0, "old/topic 101");
        press(&mut app, "⎋/main 65").await;
        press(&mut app, "⏎").await;
        assert_eq!(tower(&app).list_len(), 11);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_graph_opens_on_what_was_selected() {
        let dir = tempfile::tempdir().unwrap();
        let repo = long_history(dir.path());
        let mut app = app_on(dir.path(), &repo);
        settle(&mut app).await;
        // `old/topic` comes after `main`, and is far away in the graph.
        press(&mut app, "2").await;
        press(&mut app, "↓1").await;
        assert_eq!(commit(&app).0, "old/topic 101");

        // From the current branch only, a commit of another one brings all of them back.
        press(&mut app, "a").await;
        assert!(!tower(&app).graph_all_branches);
        assert_eq!(tower(&app).selected, 0, "it is not on the current branch");
        press(&mut app, "2").await;
        press(&mut app, "↓1").await;
        assert!(tower(&app).graph_all_branches);
        assert_eq!(commit(&app).0, "old/topic 101");

        // An annotated tag names another object. A filter that hides the commit goes away.
        let mut app = app_on(dir.path(), &repo);
        settle(&mut app).await;
        press(&mut app, "4/v0.1⏎1").await;
        assert_eq!(commit(&app).0, "main 50");
        assert_eq!(tower(&app).filter, "");

        // Going elsewhere meanwhile is what counts.
        let mut app = app_on(dir.path(), &repo);
        settle(&mut app).await;
        press(&mut app, "41↓").await;
        assert_eq!(commit(&app).0, "main 699");
        press(&mut app, "413").await;
        assert_eq!(tower(&app).tab, GitTowerTab::Worktrees);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_opens_as_it_was_and_closes_on_the_git_window() {
        let dir = tempfile::tempdir().unwrap();
        let repo = long_history(dir.path());
        let mut app = app_on(dir.path(), &repo);
        settle(&mut app).await;
        let shown = |app: &App| match &app.modal {
            Modal::FilePreview(preview) => {
                (preview.version.clone().unwrap(), preview.lines.join("\n"))
            }
            _ => panic!("no file is shown"),
        };
        press(&mut app, "↓↓").await;
        let sha = tower(&app).selected_ref_name().unwrap();
        for close in ["⎋", "q", "v"] {
            press(&mut app, "v").await;
            assert_eq!(shown(&app), (sha.clone(), "main 698".to_string()));
            // Neither editing nor following: this is not the file itself.
            press(&mut app, "eEf").await;
            assert_eq!(shown(&app).0, sha);
            press(&mut app, close).await;
            assert_eq!(commit(&app).0, "main 698");
        }
        // A tag is on the left of its comparison.
        press(&mut app, "4").await;
        press(&mut app, "v").await;
        assert_eq!(shown(&app), at_version("v0.1", "main 50"));
        press(&mut app, "⎋2").await;
        press(&mut app, "↓").await;
        press(&mut app, "v").await;
        assert_eq!(shown(&app), at_version("old/topic", "old/topic 101"));
    }

    fn at_version(version: &str, content: &str) -> (String, String) {
        (version.to_string(), content.to_string())
    }

    fn tower_mut(app: &mut App) -> &mut GitTowerState {
        app.git_tower().unwrap()
    }
}
