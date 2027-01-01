use super::*;

pub(super) fn loading_message(file_name: &str) -> String {
    format!("Loading '{file_name}'...")
}

impl App {
    pub(super) fn open_raw_ssh_config_in_mini_editor(&mut self) {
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

    pub(super) fn open_local_file_in_mini_editor(&mut self, path: PathBuf, file_name: String) {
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

    pub(super) fn trigger_mini_edit_selected(&mut self) {
        let pane = self.sftp.active_pane;
        if !self.sftp.pane_is_remote(pane) {
            let entry = match pane {
                SftpPane::Local => self.sftp.selected_local().cloned(),
                SftpPane::Remote => self.sftp.selected_remote().cloned(),
            };
            let Some(entry) = entry else {
                return;
            };
            if entry.is_dir || entry.is_special() {
                self.set_info("Cannot open a directory in editor");
                return;
            }
            self.open_local_file_in_mini_editor(PathBuf::from(entry.path), entry.name);
            return;
        }
        let entry = match pane {
            SftpPane::Local => self.sftp.selected_local().cloned(),
            SftpPane::Remote => self.sftp.selected_remote().cloned(),
        };
        let Some(entry) = entry else {
            return;
        };
        if entry.is_dir || entry.is_special() {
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
        self.trigger_mini_edit_remote_on(pane, entry.path, entry.name);
    }

    pub(super) fn trigger_mini_edit_remote(&mut self, remote_path: String, file_name: String) {
        self.trigger_mini_edit_remote_on(SftpPane::Remote, remote_path, file_name);
    }

    pub(super) fn trigger_mini_edit_remote_on(
        &mut self,
        pane: SftpPane,
        remote_path: String,
        file_name: String,
    ) {
        let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
            self.set_error("No active SFTP session");
            return;
        };
        let host_alias = self
            .sftp
            .pane_remote_alias(pane)
            .unwrap_or("remote")
            .to_string();
        let is_prod = self.is_protected_alias(&host_alias);
        let tx = self.event_tx.clone();
        self.sftp.busy_label = Some(format!("Opening {file_name} in editor..."));
        self.set_info(loading_message(&file_name));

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

    pub(super) fn save_mini_editor(&mut self, editor: &mut MiniEditor) {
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

    pub(super) fn trigger_edit_selected(&mut self) {
        let pane = self.sftp.active_pane;
        if !self.sftp.pane_is_remote(pane) {
            let entry = match pane {
                SftpPane::Local => self.sftp.selected_local().cloned(),
                SftpPane::Remote => self.sftp.selected_remote().cloned(),
            };
            let Some(entry) = entry else {
                return;
            };
            if entry.is_dir || entry.is_special() {
                self.set_info("Cannot open a directory in $EDITOR");
                return;
            }
            self.pending_suspend = Some(PendingSuspend::EditLocal {
                path: PathBuf::from(entry.path),
            });
            return;
        }
        let entry = match pane {
            SftpPane::Local => self.sftp.selected_local().cloned(),
            SftpPane::Remote => self.sftp.selected_remote().cloned(),
        };
        let Some(entry) = entry else {
            return;
        };
        if entry.is_dir || entry.is_special() {
            self.set_info("Cannot open a directory in $EDITOR");
            return;
        }
        self.trigger_edit_remote_on(pane, entry.path, entry.name);
    }

    pub(super) fn trigger_edit_remote(&mut self, remote_path: String, file_name: String) {
        let pane = if self.sftp.pane_is_remote(self.sftp.active_pane) {
            self.sftp.active_pane
        } else {
            SftpPane::Remote
        };
        self.trigger_edit_remote_on(pane, remote_path, file_name);
    }

    pub(super) fn trigger_edit_remote_on(
        &mut self,
        pane: SftpPane,
        remote_path: String,
        file_name: String,
    ) {
        let Some(client) = self.sftp.pane_remote_client(pane).cloned() else {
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
}
