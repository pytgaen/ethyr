use super::*;

impl HelpState {
    /// Whether `key` closes the list; any other key scrolls or searches.
    pub(super) fn closed_by(&mut self, key: KeyEvent, last: usize) -> bool {
        let page = 15;
        match key.code {
            KeyCode::Esc if self.typing || !self.query.is_empty() => *self = Self::default(),
            KeyCode::Down => self.scroll += 1,
            KeyCode::Up => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::PageDown => self.scroll += page,
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(page),
            KeyCode::Home => self.scroll = 0,
            KeyCode::End => self.scroll = last,
            KeyCode::Enter if self.typing => self.typing = false,
            KeyCode::Esc | KeyCode::F(1) | KeyCode::Enter => return true,
            _ if self.typing => {
                edit_typed_text(&mut self.query, key);
                self.scroll = 0;
            }
            KeyCode::Char('/') => self.typing = true,
            KeyCode::Char('?' | 'q') => return true,
            KeyCode::Char('j') => self.scroll += 1,
            KeyCode::Char('k') => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Char(' ') => self.scroll += page,
            KeyCode::Char('g') => self.scroll = 0,
            KeyCode::Char('G') => self.scroll = last,
            _ => {}
        }
        self.scroll = self.scroll.min(last);
        false
    }
}

impl App {
    /// Files of the basket and the directory to name them from: the repository, or the pane without
    /// one. Both are as Git knows them, with symbolic links resolved.
    pub(super) fn basket_paths(&self, is_remote: bool) -> (String, Vec<String>) {
        let (items, radar) = if is_remote {
            (&self.sftp.remote_staged, &self.sftp.remote_git)
        } else {
            (&self.sftp.local_staged, &self.sftp.local_git)
        };
        let Some(radar) = radar else {
            let base = if is_remote {
                self.sftp.remote_dir.clone()
            } else {
                self.sftp.local_dir.to_string_lossy().into_owned()
            };
            return (base, items.iter().map(|e| e.path.clone()).collect());
        };
        let real = |e: &FileEntry| {
            if is_remote {
                radar.real_path(&e.path)
            } else {
                radar.real_local_path(&e.path)
            }
        };
        (radar.repo_root.clone(), items.iter().map(real).collect())
    }

    pub(super) fn handle_modal_key(&mut self, key: KeyEvent) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            Modal::None => {}
            Modal::Palette(mut state) => self.handle_palette_key(&mut state, key),
            Modal::Settings(mut state) => self.handle_settings_key(&mut state, key),
            Modal::Bookmarks(mut state) => self.handle_bookmarks_key(&mut state, key),
            Modal::BookmarkForm(mut form) => self.handle_bookmark_form_key(&mut form, key),
            Modal::History(mut state) => self.handle_history_key(&mut state, key),
            Modal::InteractiveAuthRetry(state) => match key.code {
                KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.pending_suspend = Some(PendingSuspend::InteractiveSftpAuth {
                        pane: state.pane,
                        alias: state.alias,
                        target: state.target,
                        initial_path: state.initial_path,
                    });
                }
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.set_info("Interactive SFTP authentication cancelled");
                }
                _ => {
                    self.modal = Modal::InteractiveAuthRetry(state);
                }
            },
            Modal::TailscaleAuth(mut state) => match key.code {
                KeyCode::Esc => {
                    self.cancel_tailscale_auth();
                    self.set_info("Tailscale SSH re-authentication cancelled");
                }
                KeyCode::Enter | KeyCode::Char('o') | KeyCode::Char('O') => {
                    if let Some(url) = state.url.as_deref() {
                        match tailscale_auth::open_url_in_browser(url) {
                            Ok(()) => {
                                state.browser_note = Some(
                                    "Opened auth URL in browser — waiting for approval…".into(),
                                );
                            }
                            Err(err) => {
                                state.browser_note = Some(err);
                            }
                        }
                    } else {
                        state.browser_note =
                            Some("Waiting for Tailscale to emit the auth URL…".into());
                    }
                    self.modal = Modal::TailscaleAuth(state);
                }
                KeyCode::Char('c')
                | KeyCode::Char('C')
                | KeyCode::Char('y')
                | KeyCode::Char('Y') => {
                    if let Some(url) = state.url.as_deref() {
                        crate::editor::write_system_clipboard(url);
                        state.browser_note = Some("Copied auth URL to clipboard".into());
                    } else {
                        state.browser_note = Some("No auth URL yet".into());
                    }
                    self.modal = Modal::TailscaleAuth(state);
                }
                KeyCode::Char('r') | KeyCode::Char('R')
                    if matches!(state.status, TailscaleAuthStatus::Failed(_)) =>
                {
                    self.start_tailscale_auth(state.alias, state.target, state.retry);
                }
                _ => {
                    self.modal = Modal::TailscaleAuth(state);
                }
            },
            Modal::HostKeyDiag(mut state) => match key.code {
                KeyCode::Esc => {
                    self.set_info("Connection aborted — known_hosts left unchanged");
                }
                KeyCode::Char(' ') if state.diagnostic.can_safely_remove() => {
                    state.verified_out_of_band = !state.verified_out_of_band;
                    self.modal = Modal::HostKeyDiag(state);
                }
                KeyCode::Enter | KeyCode::Char('r') | KeyCode::Char('R') => {
                    if !state.diagnostic.can_safely_remove() {
                        self.set_info("Connection aborted — known_hosts left unchanged");
                    } else if state.verified_out_of_band {
                        match known_hosts::remove_known_hosts_entry_safely(
                            &state.diagnostic,
                            self.custom_config_arg.as_deref(),
                        ) {
                            Ok(backup) => {
                                self.set_success(format!(
                                    "Backed up known_hosts ({}) & removed offending entry — retry connection to verify via OpenSSH",
                                    backup.display()
                                ));
                            }
                            Err(err) => {
                                self.set_error(format!(
                                    "Could not update known_hosts (file left intact): {err}"
                                ));
                            }
                        }
                    } else {
                        self.modal = Modal::HostKeyDiag(state);
                    }
                }
                _ => {
                    self.modal = Modal::HostKeyDiag(state);
                }
            },
            Modal::Help(mut help) => {
                if self.settings.keybindings.lookup_global(key) == Some(ActionId::CommandPalette)
                    || (key.code == KeyCode::F(7) && key.modifiers == KeyModifiers::NONE)
                {
                    self.open_command_palette();
                    return;
                }
                if help.closed_by(key, self.ui_rects.help_max_scroll) {
                    return;
                }
                self.modal = Modal::Help(help);
            }
            Modal::MiniEditor(mut editor) => {
                let page_h = (self.ui_rects.editor.text_area.height as usize).max(12);
                match editor.handle_key(key, page_h) {
                    EditorCommand::Close => {
                        if self.standalone_editor {
                            self.should_quit = true;
                        }
                    }
                    EditorCommand::Save => {
                        self.save_mini_editor(&mut editor);
                        self.modal = Modal::MiniEditor(editor);
                    }
                    EditorCommand::None => {
                        self.modal = Modal::MiniEditor(editor);
                    }
                }
            }
            Modal::CopyOptions(mut state) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.set_info("Transfer cancelled");
                }
                KeyCode::Char('p' | 'P') => {
                    state.preserve.permissions = !state.preserve.permissions;
                    self.modal = Modal::CopyOptions(state);
                }
                KeyCode::Char('t' | 'T') => {
                    state.preserve.timestamps = !state.preserve.timestamps;
                    self.modal = Modal::CopyOptions(state);
                }
                KeyCode::Enter => {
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
                _ => {
                    self.modal = Modal::CopyOptions(state);
                }
            },
            Modal::OverwriteGuard(mut state) => match (key.code, &state.protected_alias) {
                (KeyCode::Esc, _) => {
                    self.set_info("Transfer cancelled");
                }
                (KeyCode::Tab, _) | (KeyCode::Char('s' | 'S'), None) => {
                    self.transfer_new_items_only(state);
                }
                (KeyCode::Char('o' | 'O'), None) => {
                    self.execute_transfer(state.direction, state.op, state.items, state.preserve);
                }
                (KeyCode::Enter, Some(alias)) if state.typed.trim() == alias => {
                    self.execute_transfer(state.direction, state.op, state.items, state.preserve);
                }
                (_, Some(_)) => {
                    edit_typed_text(&mut state.typed, key);
                    self.modal = Modal::OverwriteGuard(state);
                }
                _ => {
                    self.modal = Modal::OverwriteGuard(state);
                }
            },
            Modal::FilePreview(mut preview) => {
                let max_scroll = preview.lines.len().saturating_sub(1);
                if preview.search_active {
                    match key.code {
                        KeyCode::Esc => {
                            preview.search_active = false;
                            preview.search_query.clear();
                            preview.recompute_matches();
                        }
                        KeyCode::Enter => {
                            preview.search_active = false;
                            preview.jump_to_current_match();
                        }
                        KeyCode::F(3) if key.modifiers.contains(KeyModifiers::SHIFT) => {
                            preview.jump_prev_match();
                        }
                        KeyCode::F(3) => {
                            preview.jump_next_match();
                        }
                        KeyCode::Backspace => {
                            preview.search_query.pop();
                            preview.recompute_matches();
                            preview.jump_to_current_match();
                        }
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            preview.search_query.clear();
                            preview.recompute_matches();
                        }
                        KeyCode::Char(c)
                            if !key.modifiers.contains(KeyModifiers::CONTROL)
                                && !key.modifiers.contains(KeyModifiers::ALT) =>
                        {
                            preview.search_query.push(c);
                            preview.recompute_matches();
                            preview.jump_to_current_match();
                        }
                        _ => {}
                    }
                    self.modal = Modal::FilePreview(preview);
                } else {
                    match key.code {
                        KeyCode::Esc => {
                            if !preview.search_query.is_empty() {
                                preview.search_query.clear();
                                preview.recompute_matches();
                                self.modal = Modal::FilePreview(preview);
                            }
                        }
                        KeyCode::Char('q') | KeyCode::Char('v') => {}
                        KeyCode::Char('/') => {
                            preview.search_active = true;
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('n') => {
                            preview.jump_next_match();
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('N') => {
                            preview.jump_prev_match();
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::F(3) if key.modifiers.contains(KeyModifiers::SHIFT) => {
                            if preview.search_query.is_empty() {
                                preview.search_active = true;
                            } else {
                                preview.jump_prev_match();
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::F(3) => {
                            if preview.search_query.is_empty() {
                                preview.search_active = true;
                            } else {
                                preview.jump_next_match();
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('h') => {
                            preview.toggle_hex();
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('f') => {
                            if preview.follow && preview.follow_paused {
                                preview.follow_paused = false;
                                preview.scroll = preview.lines.len().saturating_sub(1);
                                self.modal = Modal::FilePreview(preview);
                            } else if preview.follow {
                                preview.follow = false;
                                preview.follow_paused = false;
                                self.modal = Modal::FilePreview(preview);
                            } else if !preview.is_remote {
                                match local::read_tail_preview(
                                    &PathBuf::from(&preview.path),
                                    PREVIEW_MAX_BYTES,
                                ) {
                                    Ok((bytes, new_offset, from_tail)) => {
                                        preview.apply_tail_snapshot(bytes, new_offset, from_tail);
                                        preview.follow = true;
                                        preview.follow_paused = false;
                                        preview.last_poll = Instant::now();
                                    }
                                    Err(err) => self.set_error(err.to_string()),
                                }
                                self.modal = Modal::FilePreview(preview);
                            } else if let Some(client) = self.sftp.remote_client.clone() {
                                let path = preview.path.clone();
                                preview.poll_in_flight = true;
                                self.modal = Modal::FilePreview(preview);
                                let tx = self.event_tx.clone();
                                tokio::spawn(async move {
                                    let result = client
                                        .read_tail_preview(&path, PREVIEW_MAX_BYTES)
                                        .await
                                        .map_err(|e| e.to_string());
                                    let _ = tx.send(
                                        client.tag(AppEvent::PreviewFollowInit { path, result }),
                                    );
                                });
                            } else {
                                self.modal = Modal::FilePreview(preview);
                            }
                        }
                        KeyCode::Down | KeyCode::Char('j') => {
                            preview.scroll = (preview.scroll + 1).min(max_scroll);
                            if preview.follow && preview.scroll >= max_scroll {
                                preview.follow_paused = false;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Up | KeyCode::Char('k') => {
                            preview.scroll = preview.scroll.saturating_sub(1);
                            if preview.follow {
                                preview.follow_paused = true;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::PageDown => {
                            preview.scroll = (preview.scroll + 15).min(max_scroll);
                            if preview.follow && preview.scroll >= max_scroll {
                                preview.follow_paused = false;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::PageUp => {
                            preview.scroll = preview.scroll.saturating_sub(15);
                            if preview.follow {
                                preview.follow_paused = true;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('d') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            preview.scroll = (preview.scroll + 15).min(max_scroll);
                            if preview.follow && preview.scroll >= max_scroll {
                                preview.follow_paused = false;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            preview.scroll = preview.scroll.saturating_sub(15);
                            if preview.follow {
                                preview.follow_paused = true;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Home | KeyCode::Char('g') => {
                            preview.scroll = 0;
                            if preview.follow {
                                preview.follow_paused = true;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::End | KeyCode::Char('G') => {
                            preview.scroll = max_scroll;
                            if preview.follow {
                                preview.follow_paused = false;
                            }
                            self.modal = Modal::FilePreview(preview);
                        }
                        KeyCode::Char('e') | KeyCode::F(4)
                            if !key.modifiers.contains(KeyModifiers::SHIFT) =>
                        {
                            // Jump straight from preview into built-in mini editor
                            if preview.is_remote {
                                self.trigger_mini_edit_remote(preview.path, preview.name);
                            } else if std::path::Path::new(&preview.path)
                                == self.settings.config_path
                            {
                                self.open_ethyr_config_in_mini_editor();
                            } else {
                                self.open_local_file_in_mini_editor(
                                    PathBuf::from(preview.path),
                                    preview.name,
                                );
                            }
                        }
                        KeyCode::Char('E') | KeyCode::F(4) => {
                            // Jump straight from preview into external $EDITOR
                            if preview.is_remote {
                                self.trigger_edit_remote(preview.path, preview.name);
                            } else {
                                self.pending_suspend = Some(PendingSuspend::EditLocal {
                                    path: PathBuf::from(preview.path),
                                });
                            }
                        }
                        _ => {
                            self.modal = Modal::FilePreview(preview);
                        }
                    }
                }
            }
            Modal::FileDiff(mut diff) => {
                let max_scroll = diff.display_len().saturating_sub(1);
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {
                        if let Some(tower) = self.git_tower_return.take() {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        diff.scroll = (diff.scroll + 1).min(max_scroll);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        diff.scroll = diff.scroll.saturating_sub(1);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::PageDown => {
                        diff.scroll = (diff.scroll + 15).min(max_scroll);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::PageUp => {
                        diff.scroll = diff.scroll.saturating_sub(15);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Home | KeyCode::Char('g') => {
                        diff.scroll = 0;
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::End | KeyCode::Char('G') => {
                        diff.scroll = max_scroll;
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Char('n') => {
                        diff.jump_next_hunk();
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Char('N') => {
                        diff.jump_prev_hunk();
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Char('s') => {
                        diff.side_by_side = !diff.side_by_side;
                        let new_max = diff.display_len().saturating_sub(1);
                        diff.scroll = diff.scroll.min(new_max);
                        self.modal = Modal::FileDiff(diff);
                    }
                    KeyCode::Char('c') => {
                        diff.compact_context = !diff.compact_context;
                        let new_max = diff.display_len().saturating_sub(1);
                        diff.scroll = diff.scroll.min(new_max);
                        self.modal = Modal::FileDiff(diff);
                    }
                    _ => {
                        self.modal = Modal::FileDiff(diff);
                    }
                }
            }
            Modal::Find(mut state) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    state.field_idx = (state.field_idx + 1) % FindModalState::FIELD_COUNT;
                    self.modal = Modal::Find(state);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    state.field_idx = (state.field_idx + FindModalState::FIELD_COUNT - 1)
                        % FindModalState::FIELD_COUNT;
                    self.modal = Modal::Find(state);
                }
                KeyCode::Left if state.field_idx >= 2 => {
                    state.field_idx = if state.field_idx == 2 {
                        4
                    } else {
                        state.field_idx - 1
                    };
                    self.modal = Modal::Find(state);
                }
                KeyCode::Right if state.field_idx >= 2 => {
                    state.field_idx = if state.field_idx == 4 {
                        2
                    } else {
                        state.field_idx + 1
                    };
                    self.modal = Modal::Find(state);
                }
                KeyCode::Char(' ') if state.field_idx >= 2 => {
                    match state.field_idx {
                        2 => state.query.include_hidden = !state.query.include_hidden,
                        3 => state.query.case_sensitive = !state.query.case_sensitive,
                        4 => state.query.skip_ignored = !state.query.skip_ignored,
                        _ => {}
                    }
                    self.modal = Modal::Find(state);
                }
                KeyCode::Backspace if state.field_idx < 2 => {
                    if state.field_idx == 0 {
                        state.query.name_glob.pop();
                    } else {
                        state.query.content_query.pop();
                    }
                    state.error = None;
                    self.modal = Modal::Find(state);
                }
                KeyCode::Char('u')
                    if key.modifiers.contains(KeyModifiers::CONTROL) && state.field_idx < 2 =>
                {
                    if state.field_idx == 0 {
                        state.query.name_glob.clear();
                    } else {
                        state.query.content_query.clear();
                    }
                    state.error = None;
                    self.modal = Modal::Find(state);
                }
                KeyCode::Enter => {
                    self.start_find(state);
                }
                KeyCode::Char(c)
                    if state.field_idx < 2
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    if state.field_idx == 0 {
                        state.query.name_glob.push(c);
                    } else {
                        state.query.content_query.push(c);
                    }
                    state.error = None;
                    self.modal = Modal::Find(state);
                }
                _ => {
                    self.modal = Modal::Find(state);
                }
            },
            Modal::PaneHostPicker(mut state) => {
                let entries = self.pane_host_picker_entries(&state);
                let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
                match key.code {
                    KeyCode::Esc => {}
                    KeyCode::Down => {
                        if !entries.is_empty() {
                            state.selected = (state.selected + 1) % entries.len();
                        }
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    KeyCode::Up => {
                        if !entries.is_empty() {
                            state.selected = (state.selected + entries.len() - 1) % entries.len();
                        }
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    KeyCode::Char('n') | KeyCode::Char('j') if ctrl => {
                        if !entries.is_empty() {
                            state.selected = (state.selected + 1) % entries.len();
                        }
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    KeyCode::Char('p') | KeyCode::Char('k') if ctrl => {
                        if !entries.is_empty() {
                            state.selected = (state.selected + entries.len() - 1) % entries.len();
                        }
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    KeyCode::Char('u') if ctrl => {
                        state.query.clear();
                        state.selected = 0;
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    KeyCode::Home => {
                        state.selected = 0;
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    KeyCode::End => {
                        state.selected = entries.len().saturating_sub(1);
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    KeyCode::Backspace => {
                        state.query.pop();
                        state.selected = 0;
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    KeyCode::Enter => {
                        if let Some(choice) =
                            entries.get(state.selected.min(entries.len().saturating_sub(1)))
                        {
                            match choice {
                                None => {
                                    self.disconnect_pane_to_local(state.pane);
                                }
                                Some(host) => {
                                    // Connecting a host to the left pane while right is local/single
                                    // connects right pane first so Local <-> Remote stays natural,
                                    // unless right pane already has a remote host.
                                    let target_pane = if state.pane == SftpPane::Local
                                        && !self.sftp.has_right_remote()
                                    {
                                        SftpPane::Remote
                                    } else {
                                        state.pane
                                    };
                                    self.connect_sftp_on_pane(target_pane, host, None);
                                }
                            }
                        } else {
                            self.modal = Modal::PaneHostPicker(state);
                        }
                    }
                    KeyCode::Char(c) if !ctrl => {
                        state.query.push(c);
                        state.selected = 0;
                        self.modal = Modal::PaneHostPicker(state);
                    }
                    _ => {
                        self.modal = Modal::PaneHostPicker(state);
                    }
                }
            }
            Modal::Staging(mut state) => {
                let len = if state.is_remote {
                    self.sftp.remote_staged.len()
                } else {
                    self.sftp.local_staged.len()
                };
                match key.code {
                    KeyCode::Esc | KeyCode::Char('q') => {}
                    KeyCode::Tab if self.sftp.has_remote() => {
                        state.is_remote = !state.is_remote;
                        state.selected = 0;
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        if len > 0 {
                            state.selected = (state.selected + 1) % len;
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        if len > 0 {
                            state.selected = (state.selected + len - 1) % len;
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Home => {
                        state.selected = 0;
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::End => {
                        state.selected = len.saturating_sub(1);
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::PageDown => {
                        if len > 0 {
                            state.selected = (state.selected + 10).min(len - 1);
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::PageUp => {
                        state.selected = state.selected.saturating_sub(10);
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('d') | KeyCode::Backspace | KeyCode::Delete => {
                        let basket = if state.is_remote {
                            &mut self.sftp.remote_staged
                        } else {
                            &mut self.sftp.local_staged
                        };
                        if !basket.is_empty() {
                            let idx = state.selected.min(basket.len() - 1);
                            basket.remove(idx);
                            if state.selected >= basket.len() && !basket.is_empty() {
                                state.selected = basket.len() - 1;
                            }
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('X') => {
                        if state.is_remote {
                            self.sftp.remote_staged.clear();
                        } else {
                            self.sftp.local_staged.clear();
                        }
                        state.selected = 0;
                        self.set_info("Basket emptied");
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('Y') => {
                        let items = if state.is_remote {
                            &self.sftp.remote_staged
                        } else {
                            &self.sftp.local_staged
                        };
                        if !items.is_empty() {
                            let paths: Vec<&str> = items.iter().map(|e| e.path.as_str()).collect();
                            crate::editor::write_system_clipboard(&paths.join("\n"));
                            self.set_success(format!(
                                "Copied {} path(s) from the basket to clipboard",
                                paths.len()
                            ));
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('@') => {
                        let (base, paths) = self.basket_paths(state.is_remote);
                        if !paths.is_empty() {
                            let refs = git::build_ai_at_paths(&paths, &base);
                            crate::editor::write_system_clipboard(&refs);
                            self.set_success(format!(
                                "Copied {} @ref(s) for AI prompt",
                                paths.len()
                            ));
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('A') => {
                        if state.is_remote {
                            self.set_info(
                                "AI Markdown bundle works on local files of the basket (use '@' for remote @refs)",
                            );
                        } else if !self.sftp.local_staged.is_empty() {
                            let (base, paths) = self.basket_paths(false);
                            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                                let tx = self.event_tx.clone();
                                self.set_info("Building AI context bundle...");
                                rt.spawn(async move {
                                    let res = tokio::task::spawn_blocking(move || {
                                        let (bundle, inc, skipped) =
                                            git::build_local_ai_context_bundle(
                                                &paths,
                                                &base,
                                                512 * 1024,
                                            );
                                        if inc == 0 {
                                            Err("No readable text files in the basket (skipped dirs/binaries)".to_string())
                                        } else {
                                            let tok = git::format_token_estimate(bundle.len());
                                            let skip_note = if skipped > 0 {
                                                format!(", {skipped} skipped")
                                            } else {
                                                String::new()
                                            };
                                            Ok((
                                                bundle,
                                                format!("Copied AI context: {inc} file(s) ({tok}{skip_note})"),
                                            ))
                                        }
                                    })
                                    .await
                                    .unwrap_or_else(|e| Err(format!("AI context failed: {e}")));
                                    let _ = tx.send(AppEvent::ClipboardBundleReady { result: res });
                                });
                            } else {
                                let (bundle, inc, skipped) =
                                    git::build_local_ai_context_bundle(&paths, &base, 512 * 1024);
                                if inc == 0 {
                                    self.set_error(
                                        "No readable text files in the basket (skipped dirs/binaries)",
                                    );
                                } else {
                                    let tok = git::format_token_estimate(bundle.len());
                                    crate::editor::write_system_clipboard(&bundle);
                                    let skip_note = if skipped > 0 {
                                        format!(", {skipped} skipped")
                                    } else {
                                        String::new()
                                    };
                                    self.set_success(format!(
                                        "Copied AI context: {inc} file(s) ({tok}{skip_note})"
                                    ));
                                }
                            }
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('g') => {
                        if state.is_remote {
                            self.set_info(
                                "Git diff context copy works on local files of the basket",
                            );
                        } else if self
                            .sftp
                            .local_git
                            .as_ref()
                            .is_some_and(|radar| !radar.untrusted_commands.is_empty())
                        {
                            self.set_error(
                                "This repository runs its own commands — press G in Files to review them first",
                            );
                        } else if self.sftp.local_git.is_some() {
                            let (repo_root, paths) = self.basket_paths(false);
                            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                                let tx = self.event_tx.clone();
                                self.set_info("Collecting git diff for the basket...");
                                rt.spawn(async move {
                                    let count = paths.len();
                                    let res = tokio::task::spawn_blocking(move || {
                                        git::build_local_git_diff_context(&repo_root, &paths).map(
                                            |diff_md| {
                                                let tok =
                                                    git::format_token_estimate(diff_md.len());
                                                (
                                                    diff_md,
                                                    format!("Copied git diff for {count} item(s) of the basket ({tok})"),
                                                )
                                            },
                                        )
                                    })
                                    .await
                                    .unwrap_or_else(|e| Err(format!("Git diff failed: {e}")));
                                    let _ = tx.send(AppEvent::ClipboardBundleReady { result: res });
                                });
                            } else {
                                match git::build_local_git_diff_context(&repo_root, &paths) {
                                    Ok(diff_md) => {
                                        let tok = git::format_token_estimate(diff_md.len());
                                        crate::editor::write_system_clipboard(&diff_md);
                                        self.set_success(format!(
                                            "Copied git diff for {} item(s) of the basket ({tok})",
                                            paths.len()
                                        ));
                                    }
                                    Err(err) => self.set_error(err),
                                }
                            }
                        } else {
                            self.set_error("Not inside a local Git repository");
                        }
                        self.modal = Modal::Staging(state);
                    }
                    KeyCode::Char('c') => {
                        self.transfer_staged(state.is_remote, TransferOp::Copy);
                    }
                    KeyCode::Char('m') => {
                        self.transfer_staged(state.is_remote, TransferOp::Move);
                    }
                    KeyCode::Char('D') => {
                        self.delete_staged(state.is_remote);
                    }
                    KeyCode::Char('!') | KeyCode::Char(':') => {
                        self.open_file_action_picker_from_staged(state.is_remote);
                    }
                    _ => {
                        self.modal = Modal::Staging(state);
                    }
                }
            }
            Modal::GitTower(mut tower) => {
                if tower.filter_active {
                    let mut changed = false;
                    match key.code {
                        KeyCode::Esc => {
                            tower.filter_active = false;
                            if !tower.filter.is_empty() {
                                tower.filter.clear();
                                tower.selected = 0;
                                tower.clamp_selection();
                                changed = true;
                            }
                        }
                        KeyCode::Enter => {
                            tower.filter_active = false;
                        }
                        KeyCode::Backspace => {
                            tower.filter.pop();
                            tower.selected = 0;
                            tower.clamp_selection();
                            changed = true;
                        }
                        KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                            tower.filter.clear();
                            tower.selected = 0;
                            tower.clamp_selection();
                            changed = true;
                        }
                        KeyCode::Char(c)
                            if !key.modifiers.contains(KeyModifiers::CONTROL)
                                && !key.modifiers.contains(KeyModifiers::ALT) =>
                        {
                            tower.filter.push(c);
                            tower.selected = 0;
                            tower.clamp_selection();
                            changed = true;
                        }
                        _ => {}
                    }
                    let reload = changed && tower.tab != GitTowerTab::Dirty;
                    self.modal = Modal::GitTower(tower);
                    if reload {
                        self.trigger_git_tower_ref_diff();
                    }
                    return;
                }
                match key.code {
                    KeyCode::Esc => {
                        if !tower.filter.is_empty() {
                            tower.filter.clear();
                            tower.selected = 0;
                            tower.clamp_selection();
                            let reload = tower.tab != GitTowerTab::Dirty;
                            self.modal = Modal::GitTower(tower);
                            if reload {
                                self.trigger_git_tower_ref_diff();
                            }
                        }
                    }
                    KeyCode::Char('q') => {}
                    KeyCode::Char('/') => {
                        tower.filter_active = true;
                        tower.focus = GitTowerFocus::Left;
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Char('1') => {
                        tower.tab = GitTowerTab::Graph;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('2') => {
                        tower.tab = GitTowerTab::Branches;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('3') => {
                        tower.tab = GitTowerTab::Worktrees;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('4') => {
                        tower.tab = GitTowerTab::Tags;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('5') => {
                        tower.tab = GitTowerTab::Dirty;
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Char(']') => {
                        tower.tab = tower.tab.next();
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('[') => {
                        tower.tab = tower.tab.prev();
                        tower.focus = GitTowerFocus::Left;
                        tower.selected = 0;
                        tower.clamp_selection();
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Tab | KeyCode::BackTab => {
                        if tower.tab != GitTowerTab::Dirty {
                            tower.focus = match tower.focus {
                                GitTowerFocus::Left => GitTowerFocus::Files,
                                GitTowerFocus::Files => GitTowerFocus::Left,
                            };
                        }
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Char('a') if tower.tab == GitTowerTab::Graph => {
                        tower.graph_all_branches = !tower.graph_all_branches;
                        tower.selected = 0;
                        tower.loading = true;
                        let mode = if tower.graph_all_branches {
                            "All branches"
                        } else {
                            "Current branch only"
                        };
                        self.set_info(format!("Git Graph scope: {mode}"));
                        self.modal = Modal::GitTower(tower);
                        self.refresh_git_tower_bundle();
                    }
                    KeyCode::Char('n') if tower.tab == GitTowerTab::Branches => {
                        let start_point = tower.selected_branch().map(|b| b.name.clone());
                        let prompt = match &start_point {
                            Some(sp) => format!("Branch name (from '{sp}'):"),
                            None => "Branch name (from HEAD):".to_string(),
                        };
                        let pane = tower.pane;
                        let target = tower.target.clone();
                        self.modal = Modal::input(
                            "New Git Branch",
                            prompt,
                            "",
                            InputAction::GitCreateBranch {
                                pane,
                                target,
                                start_point,
                            },
                        );
                    }
                    KeyCode::Left | KeyCode::Char('h') => {
                        tower.focus = GitTowerFocus::Left;
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Right | KeyCode::Char('l') if tower.tab != GitTowerTab::Dirty => {
                        tower.focus = GitTowerFocus::Files;
                        self.modal = Modal::GitTower(tower);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        let mut reload_diff = false;
                        match tower.focus {
                            GitTowerFocus::Left => {
                                tower.move_selection(true);
                                reload_diff = tower.tab != GitTowerTab::Dirty;
                            }
                            GitTowerFocus::Files => {
                                let flen = tower.ref_diff.files.len();
                                if flen > 0 {
                                    tower.file_selected = (tower.file_selected + 1) % flen;
                                }
                            }
                        }
                        self.modal = Modal::GitTower(tower);
                        if reload_diff {
                            self.trigger_git_tower_ref_diff();
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        let mut reload_diff = false;
                        match tower.focus {
                            GitTowerFocus::Left => {
                                tower.move_selection(false);
                                reload_diff = tower.tab != GitTowerTab::Dirty;
                            }
                            GitTowerFocus::Files => {
                                let flen = tower.ref_diff.files.len();
                                if flen > 0 {
                                    tower.file_selected = (tower.file_selected + flen - 1) % flen;
                                }
                            }
                        }
                        self.modal = Modal::GitTower(tower);
                        if reload_diff {
                            self.trigger_git_tower_ref_diff();
                        }
                    }
                    KeyCode::Home => {
                        let mut reload_diff = false;
                        match tower.focus {
                            GitTowerFocus::Left => {
                                tower.selected = 0;
                                reload_diff = tower.tab != GitTowerTab::Dirty;
                            }
                            GitTowerFocus::Files => {
                                tower.file_selected = 0;
                            }
                        }
                        self.modal = Modal::GitTower(tower);
                        if reload_diff {
                            self.trigger_git_tower_ref_diff();
                        }
                    }
                    KeyCode::End => {
                        let mut reload_diff = false;
                        match tower.focus {
                            GitTowerFocus::Left => {
                                tower.selected = tower.list_len().saturating_sub(1);
                                reload_diff = tower.tab != GitTowerTab::Dirty;
                            }
                            GitTowerFocus::Files => {
                                tower.file_selected = tower.ref_diff.files.len().saturating_sub(1);
                            }
                        }
                        self.modal = Modal::GitTower(tower);
                        if reload_diff {
                            self.trigger_git_tower_ref_diff();
                        }
                    }
                    KeyCode::PageDown => {
                        let mut reload_diff = false;
                        match tower.focus {
                            GitTowerFocus::Left => {
                                let len = tower.list_len();
                                if len > 0 {
                                    tower.selected = (tower.selected + 10).min(len - 1);
                                    reload_diff = tower.tab != GitTowerTab::Dirty;
                                }
                            }
                            GitTowerFocus::Files => {
                                let flen = tower.ref_diff.files.len();
                                if flen > 0 {
                                    tower.file_selected = (tower.file_selected + 10).min(flen - 1);
                                }
                            }
                        }
                        self.modal = Modal::GitTower(tower);
                        if reload_diff {
                            self.trigger_git_tower_ref_diff();
                        }
                    }
                    KeyCode::PageUp => {
                        let mut reload_diff = false;
                        match tower.focus {
                            GitTowerFocus::Left => {
                                tower.selected = tower.selected.saturating_sub(10);
                                reload_diff = tower.tab != GitTowerTab::Dirty;
                            }
                            GitTowerFocus::Files => {
                                tower.file_selected = tower.file_selected.saturating_sub(10);
                            }
                        }
                        self.modal = Modal::GitTower(tower);
                        if reload_diff {
                            self.trigger_git_tower_ref_diff();
                        }
                    }
                    KeyCode::Char('b') if tower.tab != GitTowerTab::Dirty => {
                        if let Some(sel_ref) = tower.selected_ref_name() {
                            if tower.base_ref.as_deref() == Some(sel_ref.as_str()) {
                                tower.base_ref = None;
                                self.set_info("Cleared pinned Git base ref");
                            } else {
                                self.set_info(format!(
                                    "Pinned base ref '{sel_ref}' — navigate to compare (B to clear)"
                                ));
                                tower.base_ref = Some(sel_ref);
                            }
                            self.modal = Modal::GitTower(tower);
                            self.trigger_git_tower_ref_diff();
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('B') => {
                        tower.base_ref = None;
                        self.set_info("Cleared pinned Git base ref");
                        self.modal = Modal::GitTower(tower);
                        self.trigger_git_tower_ref_diff();
                    }
                    KeyCode::Char('K') => {
                        let pane = tower.pane;
                        let target = tower.target.clone();
                        let label = tower.radar.branch.clone();
                        tower.loading = true;
                        self.modal = Modal::GitTower(tower);
                        self.spawn_git_create_checkpoint(pane, target, label);
                    }
                    KeyCode::Char('=') if tower.tab == GitTowerTab::Worktrees => {
                        if let Some(wt) = tower.selected_worktree().cloned() {
                            if wt.is_bare {
                                self.set_error("Cannot open a bare worktree in Files");
                                self.modal = Modal::GitTower(tower);
                            } else {
                                self.open_worktree_dual_pane(
                                    tower.target.is_remote(),
                                    wt.path,
                                    wt.branch,
                                );
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::F(5) => {
                        tower.loading = true;
                        let pane = tower.pane;
                        self.modal = Modal::GitTower(tower);
                        self.refresh_git_radar(pane);
                        self.refresh_git_tower_bundle();
                    }
                    KeyCode::Char('f') => {
                        let pane = tower.pane;
                        let target = tower.target.clone();
                        tower.loading = true;
                        self.modal = Modal::GitTower(tower);
                        self.spawn_git_fetch(pane, target);
                    }
                    KeyCode::Char('P') => {
                        let protected_alias = match &tower.target {
                            GitTarget::Remote { alias, .. } if self.is_protected_alias(alias) => {
                                Some(alias.clone())
                            }
                            _ => None,
                        };
                        let pane = tower.pane;
                        let target = tower.target.clone();
                        let branch = tower.radar.branch.clone();
                        if let Some(alias) = protected_alias {
                            self.modal = Modal::Confirm {
                                title: format!("⚠ Protected Host — Pull (ff-only) {branch}"),
                                message: format!(
                                    "Run `git pull --ff-only` on branch '{branch}' of protected host '{alias}'?"
                                ),
                                guard: ConfirmGuard::type_alias(&alias),
                                action: DeleteAction::GitPullFf { pane, target },
                            };
                        } else if tower.radar.dirty_count() > 0 {
                            self.modal = Modal::Confirm {
                                title: "Git Pull --ff-only (Dirty Tree)".to_string(),
                                message: format!(
                                    "Working tree has {} uncommitted change(s). Run `git pull --ff-only` on '{branch}'?",
                                    tower.radar.dirty_count()
                                ),
                                guard: ConfirmGuard::YOnly,
                                action: DeleteAction::GitPullFf { pane, target },
                            };
                        } else {
                            tower.loading = true;
                            self.modal = Modal::GitTower(tower);
                            self.spawn_git_pull_ff(pane, target);
                        }
                    }
                    KeyCode::Char('F') => {
                        if tower.tab == GitTowerTab::Dirty {
                            if let Some(file) = tower.selected_dirty().cloned() {
                                let target = tower.target.clone();
                                self.git_tower_return = Some(tower);
                                self.launch_git_head_diff(target, file.rel_path, file.abs_path);
                            } else {
                                self.modal = Modal::GitTower(tower);
                            }
                        } else if let Some(file) = tower
                            .ref_diff
                            .files
                            .get(
                                tower
                                    .file_selected
                                    .min(tower.ref_diff.files.len().saturating_sub(1)),
                            )
                            .cloned()
                        {
                            let target = tower.target.clone();
                            let left = tower.ref_diff.left_ref.clone();
                            let right = tower.ref_diff.right_ref.clone();
                            self.git_tower_return = Some(tower);
                            self.launch_git_refs_diff(target, left, right, file.rel_path);
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Enter => {
                        if tower.tab == GitTowerTab::Dirty {
                            if let Some(file) = tower.selected_dirty().cloned() {
                                let target = tower.target.clone();
                                self.git_tower_return = Some(tower);
                                self.launch_git_head_diff(target, file.rel_path, file.abs_path);
                            } else {
                                self.modal = Modal::GitTower(tower);
                            }
                        } else if tower.focus == GitTowerFocus::Files {
                            if let Some(file) = tower
                                .ref_diff
                                .files
                                .get(
                                    tower
                                        .file_selected
                                        .min(tower.ref_diff.files.len().saturating_sub(1)),
                                )
                                .cloned()
                            {
                                let target = tower.target.clone();
                                let left = tower.ref_diff.left_ref.clone();
                                let right = tower.ref_diff.right_ref.clone();
                                self.git_tower_return = Some(tower);
                                self.launch_git_refs_diff(target, left, right, file.rel_path);
                            } else {
                                self.modal = Modal::GitTower(tower);
                            }
                        } else if tower.tab == GitTowerTab::Worktrees {
                            if let Some(wt) = tower.selected_worktree().cloned() {
                                if wt.is_bare {
                                    self.set_error("Cannot jump into a bare worktree");
                                    self.modal = Modal::GitTower(tower);
                                } else {
                                    self.jump_to_worktree(
                                        tower.pane,
                                        tower.target.is_remote(),
                                        wt.path,
                                        wt.branch,
                                    );
                                }
                            } else {
                                self.modal = Modal::GitTower(tower);
                            }
                        } else {
                            if !tower.ref_diff.files.is_empty() {
                                tower.focus = GitTowerFocus::Files;
                            }
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('e') if tower.tab == GitTowerTab::Dirty => {
                        if let Some(file) = tower.selected_dirty().cloned() {
                            let name = file
                                .rel_path
                                .rsplit('/')
                                .next()
                                .unwrap_or(&file.rel_path)
                                .to_string();
                            if tower.target.is_remote() {
                                self.trigger_mini_edit_remote(file.abs_path, name);
                            } else {
                                self.open_local_file_in_mini_editor(
                                    PathBuf::from(&file.abs_path),
                                    name,
                                );
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('s') | KeyCode::Char(' ') if tower.tab == GitTowerTab::Dirty => {
                        if let Some(file) = tower.selected_dirty().cloned() {
                            let pane = tower.pane;
                            let target = tower.target.clone();
                            tower.loading = true;
                            self.modal = Modal::GitTower(tower);
                            self.spawn_git_stage_toggle(pane, target, file.rel_path, file.staged);
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('u') if tower.tab == GitTowerTab::Dirty => {
                        if let Some(file) = tower.selected_dirty().cloned() {
                            let is_untracked = file.badge == git::GitFileBadge::Untracked;
                            let verb = if is_untracked {
                                "Delete untracked file"
                            } else {
                                "Revert changes to HEAD for"
                            };
                            let (title, guard) = match &tower.target {
                                GitTarget::Remote { alias, .. }
                                    if self.is_protected_alias(alias) =>
                                {
                                    (
                                        format!("⚠ Protected Host — Revert {}", file.rel_path),
                                        ConfirmGuard::type_alias(alias),
                                    )
                                }
                                _ => ("Confirm Git Revert".to_string(), ConfirmGuard::YOnly),
                            };
                            let pane = tower.pane;
                            let target = tower.target.clone();
                            self.modal = Modal::Confirm {
                                title,
                                message: format!("{verb} '{}'?", file.rel_path),
                                guard,
                                action: DeleteAction::GitRevertFile {
                                    pane,
                                    target,
                                    rel_path: file.rel_path,
                                    abs_path: file.abs_path,
                                    is_untracked,
                                },
                            };
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('c') if tower.tab == GitTowerTab::Branches => {
                        if let Some(br) = tower.selected_branch().cloned() {
                            if br.is_current {
                                self.set_info(format!("Already on branch '{}'", br.name));
                                self.modal = Modal::GitTower(tower);
                            } else if let Some(wt) = &br.worktree_path {
                                self.set_info(format!(
                                    "Branch '{}' is checked out in worktree {wt}",
                                    br.name
                                ));
                                self.modal = Modal::GitTower(tower);
                            } else {
                                let protected_alias = match &tower.target {
                                    GitTarget::Remote { alias, .. }
                                        if self.is_protected_alias(alias) =>
                                    {
                                        Some(alias.clone())
                                    }
                                    _ => None,
                                };
                                let pane = tower.pane;
                                let target = tower.target.clone();
                                let action_verb = if br.is_remote {
                                    "Track & switch to"
                                } else {
                                    "Switch to"
                                };
                                if let Some(alias) = protected_alias {
                                    self.modal = Modal::Confirm {
                                        title: format!("⚠ Protected Host — Switch {}", br.name),
                                        message: format!(
                                            "{action_verb} branch '{}' on protected host '{alias}'?",
                                            br.name
                                        ),
                                        guard: ConfirmGuard::type_alias(&alias),
                                        action: DeleteAction::GitCheckoutBranch {
                                            pane,
                                            target,
                                            branch: br.name,
                                            is_remote: br.is_remote,
                                        },
                                    };
                                } else if tower.radar.dirty_count() > 0 {
                                    self.modal = Modal::Confirm {
                                        title: "Switch Branch (Dirty Tree)".to_string(),
                                        message: format!(
                                            "Working tree has {} uncommitted change(s). {action_verb} '{}'?",
                                            tower.radar.dirty_count(),
                                            br.name
                                        ),
                                        guard: ConfirmGuard::YOnly,
                                        action: DeleteAction::GitCheckoutBranch {
                                            pane,
                                            target,
                                            branch: br.name,
                                            is_remote: br.is_remote,
                                        },
                                    };
                                } else {
                                    tower.loading = true;
                                    self.modal = Modal::GitTower(tower);
                                    self.spawn_git_checkout(pane, target, br.name, br.is_remote);
                                }
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('d') if tower.tab == GitTowerTab::Branches => {
                        if let Some(br) = tower.selected_branch().cloned() {
                            if br.is_current {
                                self.set_error("Cannot delete the currently checked-out branch");
                                self.modal = Modal::GitTower(tower);
                            } else if br.is_remote {
                                self.set_error("Remote tracking branches cannot be deleted here");
                                self.modal = Modal::GitTower(tower);
                            } else if br.worktree_path.is_some() {
                                self.set_error(
                                    "Remove the branch's worktree first before deleting it",
                                );
                                self.modal = Modal::GitTower(tower);
                            } else {
                                let force = !br.merged_into_head;
                                let (title, guard) = match &tower.target {
                                    GitTarget::Remote { alias, .. }
                                        if self.is_protected_alias(alias) =>
                                    {
                                        (
                                            format!("⚠ Protected Host — Delete Branch {}", br.name),
                                            ConfirmGuard::type_alias(alias),
                                        )
                                    }
                                    _ => (
                                        if force {
                                            "Force-Delete Unmerged Branch".to_string()
                                        } else {
                                            "Delete Merged Branch".to_string()
                                        },
                                        ConfirmGuard::YOnly,
                                    ),
                                };
                                let msg = if force {
                                    format!(
                                        "Branch '{}' is NOT merged into HEAD. Force-delete with `git branch -D`?",
                                        br.name
                                    )
                                } else {
                                    format!("Delete merged local branch '{}'?", br.name)
                                };
                                let pane = tower.pane;
                                let target = tower.target.clone();
                                self.modal = Modal::Confirm {
                                    title,
                                    message: msg,
                                    guard,
                                    action: DeleteAction::GitDeleteBranch {
                                        pane,
                                        target,
                                        branch: br.name,
                                        force,
                                    },
                                };
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('d') if tower.tab == GitTowerTab::Worktrees => {
                        if let Some(wt) = tower.selected_worktree().cloned() {
                            if wt.is_current {
                                self.set_error("Cannot remove the currently active worktree");
                                self.modal = Modal::GitTower(tower);
                            } else if wt.is_bare {
                                self.set_error("Cannot remove the main bare repository");
                                self.modal = Modal::GitTower(tower);
                            } else {
                                let dirty = wt.dirty_count.unwrap_or(0);
                                let force = dirty > 0;
                                let (title, guard) = match &tower.target {
                                    GitTarget::Remote { alias, .. }
                                        if self.is_protected_alias(alias) =>
                                    {
                                        (
                                            format!(
                                                "⚠ Protected Host — Remove Worktree {}",
                                                wt.branch
                                            ),
                                            ConfirmGuard::type_alias(alias),
                                        )
                                    }
                                    _ => (
                                        if force {
                                            "Force-Remove Dirty Worktree".to_string()
                                        } else {
                                            "Remove Git Worktree".to_string()
                                        },
                                        ConfirmGuard::YOnly,
                                    ),
                                };
                                let msg = if force {
                                    format!(
                                        "Worktree '{}' ({}) has {dirty} uncommitted change(s). Force-remove with `--force`?",
                                        wt.path, wt.branch
                                    )
                                } else {
                                    format!("Remove worktree '{}' ({})?", wt.path, wt.branch)
                                };
                                let pane = tower.pane;
                                let target = tower.target.clone();
                                self.modal = Modal::Confirm {
                                    title,
                                    message: msg,
                                    guard,
                                    action: DeleteAction::GitRemoveWorktree {
                                        pane,
                                        target,
                                        wt_path: wt.path,
                                        force,
                                    },
                                };
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('d') if tower.tab == GitTowerTab::Tags => {
                        if let Some(tag) = tower.selected_tag().cloned() {
                            if !tag.is_checkpoint {
                                self.set_info(
                                "Only Ethyr [CP] checkpoints can be deleted here (Git tags are read-only)",
                            );
                                self.modal = Modal::GitTower(tower);
                            } else {
                                let pane = tower.pane;
                                let target = tower.target.clone();
                                self.modal = Modal::Confirm {
                                    title: "Delete Git Checkpoint".to_string(),
                                    message: format!("Delete checkpoint '{}'?", tag.name),
                                    guard: ConfirmGuard::YOnly,
                                    action: DeleteAction::GitDeleteCheckpoint {
                                        pane,
                                        target,
                                        full_ref: tag.full_ref,
                                        name: tag.name,
                                    },
                                };
                            }
                        } else {
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('R') if tower.tab == GitTowerTab::Tags => {
                        if let Some(tag) = tower.selected_tag().cloned()
                            && let Some(file) = tower
                                .ref_diff
                                .files
                                .get(
                                    tower
                                        .file_selected
                                        .min(tower.ref_diff.files.len().saturating_sub(1)),
                                )
                                .cloned()
                        {
                            let git_ref = if tag.is_checkpoint {
                                tag.full_ref.clone()
                            } else {
                                tag.name.clone()
                            };
                            let (title, guard) = match &tower.target {
                                GitTarget::Remote { alias, .. }
                                    if self.is_protected_alias(alias) =>
                                {
                                    (
                                        format!("⚠ Protected Host — Restore {}", file.rel_path),
                                        ConfirmGuard::type_alias(alias),
                                    )
                                }
                                _ => (
                                    "Restore File from Snapshot/Tag".to_string(),
                                    ConfirmGuard::YOnly,
                                ),
                            };
                            let pane = tower.pane;
                            let target = tower.target.clone();
                            self.modal = Modal::Confirm {
                                title,
                                message: format!(
                                    "Overwrite '{}' in working tree with version from '{}'?",
                                    file.rel_path, tag.name
                                ),
                                guard,
                                action: DeleteAction::GitRestoreFileFromRef {
                                    pane,
                                    target,
                                    git_ref,
                                    rel_path: file.rel_path,
                                },
                            };
                        } else {
                            self.set_info("Select a tag/checkpoint with changed files to restore");
                            self.modal = Modal::GitTower(tower);
                        }
                    }
                    KeyCode::Char('p') => {
                        if tower.tab == GitTowerTab::Dirty {
                            self.panelize_git_dirty(tower.pane, &tower.radar);
                        } else {
                            self.panelize_git_ref_changes(
                                tower.pane,
                                &tower.radar.repo_root,
                                &tower.ref_diff,
                            );
                        }
                    }
                    _ => {
                        self.modal = Modal::GitTower(tower);
                    }
                }
            }
            Modal::FileActionPicker(mut state) => {
                if key.modifiers.contains(KeyModifiers::CONTROL) {
                    match key.code {
                        KeyCode::Char('n') => {
                            self.modal = Modal::SnippetForm(SnippetFormState::new_with_kind(
                                SnippetKind::File,
                            ));
                            return;
                        }
                        KeyCode::Char('u') => {
                            state.query.clear();
                            state.selected = 0;
                            self.modal = Modal::FileActionPicker(state);
                            return;
                        }
                        KeyCode::Char('j') => {
                            let len = self.filtered_file_actions(&state).len();
                            if len > 0 {
                                state.selected = (state.selected + 1) % len;
                            }
                            self.modal = Modal::FileActionPicker(state);
                            return;
                        }
                        KeyCode::Char('k') | KeyCode::Char('p') => {
                            let len = self.filtered_file_actions(&state).len();
                            if len > 0 {
                                state.selected = (state.selected + len - 1) % len;
                            }
                            self.modal = Modal::FileActionPicker(state);
                            return;
                        }
                        KeyCode::Char('r') => {
                            let raw = state.query.trim();
                            let cmd_tpl = raw.strip_prefix('!').unwrap_or(raw).trim();
                            if cmd_tpl.is_empty() {
                                self.set_info("Type a command first (e.g. !stat {path})");
                                self.modal = Modal::FileActionPicker(state);
                            } else {
                                let resolved = expand_file_command(cmd_tpl, &state.ctx);
                                self.confirm_or_run_file_action(
                                    "Ad-hoc command".to_string(),
                                    resolved,
                                    state.ctx,
                                    false,
                                );
                            }
                            return;
                        }
                        _ => {}
                    }
                }
                match key.code {
                    KeyCode::Esc => {}
                    KeyCode::Tab => {
                        state.show_all_ext = !state.show_all_ext;
                        state.selected = 0;
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Down => {
                        let len = self.filtered_file_actions(&state).len();
                        if len > 0 {
                            state.selected = (state.selected + 1) % len;
                        }
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Up => {
                        let len = self.filtered_file_actions(&state).len();
                        if len > 0 {
                            state.selected = (state.selected + len - 1) % len;
                        }
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Home => {
                        state.selected = 0;
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::End => {
                        let len = self.filtered_file_actions(&state).len();
                        state.selected = len.saturating_sub(1);
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::PageDown => {
                        let len = self.filtered_file_actions(&state).len();
                        if len > 0 {
                            state.selected = (state.selected + 10).min(len - 1);
                        }
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::PageUp => {
                        state.selected = state.selected.saturating_sub(10);
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Backspace => {
                        state.query.pop();
                        state.selected = 0;
                        self.modal = Modal::FileActionPicker(state);
                    }
                    KeyCode::Enter => {
                        let raw = state.query.trim();
                        if let Some(ad_hoc) = raw.strip_prefix('!').map(str::trim)
                            && !ad_hoc.is_empty()
                        {
                            let resolved = expand_file_command(ad_hoc, &state.ctx);
                            self.confirm_or_run_file_action(
                                "Ad-hoc command".to_string(),
                                resolved,
                                state.ctx,
                                false,
                            );
                            return;
                        }
                        let matches = self.filtered_file_actions(&state);
                        if let Some(&idx) =
                            matches.get(state.selected.min(matches.len().saturating_sub(1)))
                            && let Some(snip) = self.snippets.snippets.get(idx).cloned()
                        {
                            let resolved = expand_file_command(&snip.command, &state.ctx);
                            self.confirm_or_run_file_action(
                                snip.name,
                                resolved,
                                state.ctx,
                                snip.confirm,
                            );
                        } else if !raw.is_empty() {
                            self.set_info(
                                "No matching snippet — prefix with '!' or press Ctrl+R to run an ad-hoc command",
                            );
                            self.modal = Modal::FileActionPicker(state);
                        } else {
                            self.modal = Modal::FileActionPicker(state);
                        }
                    }
                    KeyCode::Char(c) => {
                        state.query.push(c);
                        state.selected = 0;
                        self.modal = Modal::FileActionPicker(state);
                    }
                    _ => {
                        self.modal = Modal::FileActionPicker(state);
                    }
                }
            }
            Modal::ActionOutput(mut state) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    state.scroll = state.scroll.saturating_add(1);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    state.scroll = state.scroll.saturating_sub(1);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::PageDown => {
                    state.scroll = state.scroll.saturating_add(15);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::PageUp => {
                    state.scroll = state.scroll.saturating_sub(15);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::Char('g') | KeyCode::Home => {
                    state.scroll = 0;
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::Char('G') | KeyCode::End => {
                    let lines = match &state.status {
                        SnippetExecStatus::Done { output, .. } => output.lines().count(),
                        SnippetExecStatus::Error { message, .. } => message.lines().count(),
                        SnippetExecStatus::Running => 1,
                    };
                    state.scroll = lines.saturating_sub(1);
                    self.modal = Modal::ActionOutput(state);
                }
                KeyCode::Char('Y') => {
                    let text = match &state.status {
                        SnippetExecStatus::Done { output, .. } => output.clone(),
                        SnippetExecStatus::Error { message, .. } => message.clone(),
                        SnippetExecStatus::Running => String::new(),
                    };
                    if !text.is_empty() {
                        crate::editor::write_system_clipboard(&text);
                        self.set_success("Copied action output to clipboard");
                    }
                    self.modal = Modal::ActionOutput(state);
                }
                _ => {
                    self.modal = Modal::ActionOutput(state);
                }
            },
            Modal::HostForm(mut form) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    form.field_idx = (form.field_idx + 1) % HostFormState::FIELD_COUNT;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.field_idx = (form.field_idx + HostFormState::FIELD_COUNT - 1)
                        % HostFormState::FIELD_COUNT;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::Left if form.field_idx == 4 && !form.key_choices.is_empty() => {
                    form.cycle_identity_key(false);
                    form.error = None;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::Right if form.field_idx == 4 && !form.key_choices.is_empty() => {
                    form.cycle_identity_key(true);
                    form.error = None;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::Backspace => {
                    form.field_mut(form.field_idx).pop();
                    if form.field_idx == 4 {
                        form.key_idx = None;
                    }
                    form.error = None;
                    self.modal = Modal::HostForm(form);
                }
                KeyCode::Enter => {
                    if let Err(err) = form.draft.validate() {
                        form.error = Some(err);
                        self.modal = Modal::HostForm(form);
                        return;
                    }
                    match writer::upsert_host(
                        &self.config_path,
                        form.original_alias.as_deref(),
                        &form.draft,
                    ) {
                        Ok(backup) => {
                            let alias = form.draft.alias.trim().to_string();
                            self.reload_config();
                            let bak_note = if backup.is_some() {
                                " (backup created)"
                            } else {
                                ""
                            };
                            self.set_success(format!("Saved host '{alias}'{bak_note}"));
                        }
                        Err(err) => {
                            form.error = Some(err.to_string());
                            self.modal = Modal::HostForm(form);
                        }
                    }
                }
                KeyCode::Char(c) => {
                    form.field_mut(form.field_idx).push(c);
                    if form.field_idx == 4 {
                        form.key_idx = None;
                    }
                    form.error = None;
                    self.modal = Modal::HostForm(form);
                }
                _ => {
                    self.modal = Modal::HostForm(form);
                }
            },
            Modal::TunnelForm(mut form) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    form.field_idx = (form.field_idx + 1) % TunnelFormState::FIELD_COUNT;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.field_idx = (form.field_idx + TunnelFormState::FIELD_COUNT - 1)
                        % TunnelFormState::FIELD_COUNT;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Left => {
                    match form.field_idx {
                        0 if !form.host_choices.is_empty() => {
                            form.host_idx = (form.host_idx + form.host_choices.len() - 1)
                                % form.host_choices.len();
                        }
                        1 => {
                            form.kind = match form.kind {
                                ForwardKind::Local => ForwardKind::Dynamic,
                                ForwardKind::Remote => ForwardKind::Local,
                                ForwardKind::Dynamic => ForwardKind::Remote,
                            };
                        }
                        3 => form.persist_to_config = !form.persist_to_config,
                        _ => {}
                    }
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Right => {
                    match form.field_idx {
                        0 if !form.host_choices.is_empty() => {
                            form.host_idx = (form.host_idx + 1) % form.host_choices.len();
                        }
                        1 => {
                            form.kind = match form.kind {
                                ForwardKind::Local => ForwardKind::Remote,
                                ForwardKind::Remote => ForwardKind::Dynamic,
                                ForwardKind::Dynamic => ForwardKind::Local,
                            };
                        }
                        3 => form.persist_to_config = !form.persist_to_config,
                        _ => {}
                    }
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Char(' ') if form.field_idx == 3 => {
                    form.persist_to_config = !form.persist_to_config;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Backspace if form.field_idx == 2 => {
                    form.spec.pop();
                    form.error = None;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Char(c) if form.field_idx == 2 => {
                    form.spec.push(c);
                    form.error = None;
                    self.modal = Modal::TunnelForm(form);
                }
                KeyCode::Enter => {
                    let Some(host_alias) = form.selected_host().map(ToString::to_string) else {
                        form.error = Some("No host selected".to_string());
                        self.modal = Modal::TunnelForm(form);
                        return;
                    };
                    let rule = match ForwardRule::from_user_input(form.kind, &form.spec) {
                        Ok(r) => r,
                        Err(e) => {
                            form.error = Some(e);
                            self.modal = Modal::TunnelForm(form);
                            return;
                        }
                    };
                    let key = TunnelKey {
                        host_alias: host_alias.clone(),
                        rule: rule.clone(),
                    };
                    let is_config_backed = self
                        .hosts
                        .iter()
                        .find(|h| h.alias == host_alias)
                        .is_some_and(|h| !h.is_tailscale_discovered() && !h.is_included);
                    if form.persist_to_config && is_config_backed {
                        match writer::add_forward(&self.config_path, &host_alias, &rule) {
                            Ok(_) => self.reload_config(),
                            Err(err) => {
                                form.error = Some(err.to_string());
                                self.modal = Modal::TunnelForm(form);
                                return;
                            }
                        }
                    } else {
                        self.tunnels.register_ad_hoc(key.clone());
                    }
                    let target = self.resolve_ssh_target(&host_alias);
                    let hk = self.host_key_policy();
                    match self.tunnels.start(&key, &target, hk) {
                        Ok(()) => self.set_success(format!(
                            "Created & started {} tunnel on {} ({})",
                            rule.kind.label(),
                            host_alias,
                            rule.spec
                        )),
                        Err(err) => self.set_error(format!("Saved tunnel, failed to start: {err}")),
                    }
                }
                _ => {
                    self.modal = Modal::TunnelForm(form);
                }
            },
            Modal::CopyKey(mut state) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    if !state.keys.is_empty() {
                        state.selected = (state.selected + 1) % state.keys.len();
                    }
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if !state.keys.is_empty() {
                        state.selected = (state.selected + state.keys.len() - 1) % state.keys.len();
                    }
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::Home => {
                    state.selected = 0;
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::End => {
                    state.selected = state.keys.len().saturating_sub(1);
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::PageDown => {
                    if !state.keys.is_empty() {
                        state.selected = (state.selected + 10).min(state.keys.len() - 1);
                    }
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::PageUp => {
                    state.selected = state.selected.saturating_sub(10);
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::Char(' ') => {
                    if !state.host_read_only {
                        state.update_identity_file = !state.update_identity_file;
                    }
                    self.modal = Modal::CopyKey(state);
                }
                KeyCode::Char('g') => {
                    let default_name = format!(
                        "id_ed25519_{}",
                        state.host_alias.replace(
                            |c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_',
                            "_"
                        )
                    );
                    self.modal = Modal::input_selected(
                        "Generate New ed25519 SSH Key",
                        format!(
                            "Key filename inside {} (creates <name> & <name>.pub):",
                            keys::default_ssh_dir().display()
                        ),
                        default_name,
                        InputAction::GenerateSshKey {
                            host_alias: state.host_alias,
                        },
                    );
                }
                KeyCode::Enter => {
                    if let Some(chosen) = state.keys.get(state.selected).cloned() {
                        self.pending_suspend = Some(PendingSuspend::CopyKey {
                            alias: state.host_alias,
                            target: state.ssh_target,
                            key: chosen,
                            update_identity_file: state.update_identity_file
                                && !state.host_read_only,
                        });
                    } else {
                        self.set_info("No public key found — press 'g' to generate an ed25519 key");
                        self.modal = Modal::CopyKey(state);
                    }
                }
                _ => {
                    self.modal = Modal::CopyKey(state);
                }
            },
            Modal::SnippetForm(mut form) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Tab | KeyCode::Down => {
                    form.field_idx = (form.field_idx + 1) % SnippetFormState::FIELD_COUNT;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.field_idx = (form.field_idx + SnippetFormState::FIELD_COUNT - 1)
                        % SnippetFormState::FIELD_COUNT;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Left if form.field_idx == 2 => {
                    form.kind = form.kind.prev();
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Right | KeyCode::Char(' ') if form.field_idx == 2 => {
                    form.kind = form.kind.next();
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if form.field_idx == 4 => {
                    form.confirm = !form.confirm;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Backspace => {
                    if let Some(buf) = form.text_field_mut(form.field_idx) {
                        buf.pop();
                    }
                    form.error = None;
                    self.modal = Modal::SnippetForm(form);
                }
                KeyCode::Enter => {
                    let name = form.name.trim().to_string();
                    let command = form.command.trim().to_string();
                    let description = form.description.trim().to_string();
                    let ext_filter = form.ext_filter.trim().to_string();
                    if name.is_empty() || command.is_empty() {
                        form.error = Some("Name and Command are required".to_string());
                        self.modal = Modal::SnippetForm(form);
                        return;
                    }
                    let item = Snippet {
                        name: name.clone(),
                        command,
                        description,
                        kind: form.kind,
                        ext_filter,
                        confirm: form.confirm,
                    };
                    if let Some(idx) = form.edit_index
                        && idx < self.snippets.snippets.len()
                    {
                        self.snippets.snippets[idx] = item;
                    } else {
                        self.snippets.snippets.push(item);
                        let vis_len = self.visible_snippet_indices().len();
                        self.snippet_selected = vis_len.saturating_sub(1);
                    }
                    self.clamp_selections();
                    match self.snippets.save() {
                        Ok(()) => self.set_success(format!("Saved snippet '{name}'")),
                        Err(err) => self.set_error(format!("Failed to save snippets: {err}")),
                    }
                }
                KeyCode::Char(c) => {
                    if let Some(buf) = form.text_field_mut(form.field_idx) {
                        buf.push(c);
                    }
                    form.error = None;
                    self.modal = Modal::SnippetForm(form);
                }
                _ => {
                    self.modal = Modal::SnippetForm(form);
                }
            },
            Modal::SyncConfirm(mut job) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {
                    self.set_info("Sync cancelled");
                }
                KeyCode::Tab | KeyCode::Char('d') | KeyCode::Left | KeyCode::Right => {
                    job.direction = match job.direction {
                        SyncDirection::LocalToRemote => SyncDirection::RemoteToLocal,
                        SyncDirection::RemoteToLocal => SyncDirection::LocalToRemote,
                    };
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('n') => {
                    job.dry_run = !job.dry_run;
                    job.watch &= !job.dry_run;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('x') => {
                    job.delete_extra = !job.delete_extra;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('u') => {
                    job.keep_newer = !job.keep_newer;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('p') => {
                    job.preserve_permissions = !job.preserve_permissions;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('t') => {
                    job.preserve_timestamps = !job.preserve_timestamps;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Char('w') => {
                    job.watch = !job.watch;
                    job.dry_run &= !job.watch;
                    self.modal = Modal::SyncConfirm(job);
                }
                KeyCode::Enter => self.confirm_or_start_sync(job),
                _ => {
                    self.modal = Modal::SyncConfirm(job);
                }
            },
            Modal::SyncRun => self.handle_sync_run_key(key),
            Modal::RemoteTmux(mut state) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => {}
                KeyCode::Down | KeyCode::Char('j') => {
                    if !state.sessions.is_empty() {
                        state.selected = (state.selected + 1) % state.sessions.len();
                    }
                    self.modal = Modal::RemoteTmux(state);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if !state.sessions.is_empty() {
                        state.selected =
                            (state.selected + state.sessions.len() - 1) % state.sessions.len();
                    }
                    self.modal = Modal::RemoteTmux(state);
                }
                KeyCode::Home => {
                    state.selected = 0;
                    self.modal = Modal::RemoteTmux(state);
                }
                KeyCode::End => {
                    state.selected = state.sessions.len().saturating_sub(1);
                    self.modal = Modal::RemoteTmux(state);
                }
                KeyCode::PageDown => {
                    if !state.sessions.is_empty() {
                        state.selected = (state.selected + 10).min(state.sessions.len() - 1);
                    }
                    self.modal = Modal::RemoteTmux(state);
                }
                KeyCode::PageUp => {
                    state.selected = state.selected.saturating_sub(10);
                    self.modal = Modal::RemoteTmux(state);
                }
                KeyCode::Enter => {
                    if let Some(sess) = state.sessions.get(state.selected).cloned() {
                        if let Some(host) = self.host_by_alias(&state.host_alias).cloned() {
                            self.launch_remote_attach_for_host(&host, sess.name);
                        } else {
                            self.local_state.record_connection(&state.host_alias);
                            self.record_history(
                                &state.host_alias,
                                None,
                                ConnectionKind::Tmux,
                                Some(&sess.name),
                            );
                            self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                session: sess.name,
                                landing_dir: None,
                                has_remote_command: false,
                            });
                        }
                    } else if !state.loading {
                        let def = self.settings.default_session.value.clone();
                        if let Some(host) = self.host_by_alias(&state.host_alias).cloned() {
                            self.launch_remote_attach_for_host(&host, def);
                        } else {
                            self.local_state.record_connection(&state.host_alias);
                            self.record_history(
                                &state.host_alias,
                                None,
                                ConnectionKind::Tmux,
                                Some(&def),
                            );
                            self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                session: def,
                                landing_dir: None,
                                has_remote_command: false,
                            });
                        }
                    } else {
                        self.modal = Modal::RemoteTmux(state);
                    }
                }
                KeyCode::Char('a') => {
                    let def = self.settings.default_session.value.clone();
                    if let Some(host) = self.host_by_alias(&state.host_alias).cloned() {
                        self.launch_remote_attach_for_host(&host, def);
                    } else {
                        self.local_state.record_connection(&state.host_alias);
                        self.record_history(
                            &state.host_alias,
                            None,
                            ConnectionKind::Tmux,
                            Some(&def),
                        );
                        self.pending_suspend = Some(PendingSuspend::RemoteTmuxAttach {
                            alias: state.host_alias,
                            target: state.ssh_target,
                            session: def,
                            landing_dir: None,
                            has_remote_command: false,
                        });
                    }
                }
                KeyCode::Char('n') => {
                    self.modal = Modal::input_selected(
                        format!("New Remote Tmux Session ({})", state.host_alias),
                        "Session name:",
                        "main",
                        InputAction::NewRemoteTmuxSession {
                            alias: state.host_alias,
                            target: state.ssh_target,
                        },
                    );
                }
                KeyCode::Char('r') | KeyCode::F(2) => {
                    if let Some(sess) = state.sessions.get(state.selected).cloned() {
                        self.modal = Modal::input_selected(
                            format!("Rename Tmux Session ({})", state.host_alias),
                            format!("New name for '{}':", sess.name),
                            sess.name.clone(),
                            InputAction::RenameRemoteTmuxSession {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                old_name: sess.name,
                            },
                        );
                    } else {
                        self.modal = Modal::RemoteTmux(state);
                    }
                }
                KeyCode::Char('d') => {
                    if let Some(sess) = state.sessions.get(state.selected).cloned() {
                        self.modal = Modal::Confirm {
                            title: "Kill Remote Tmux Session".to_string(),
                            message: format!(
                                "Kill tmux session '{}' on '{}'?\nEverything running in it is terminated.",
                                sess.name, state.host_alias
                            ),
                            guard: self.guard_for_host(&state.host_alias),
                            action: DeleteAction::RemoteTmuxSession {
                                alias: state.host_alias,
                                target: state.ssh_target,
                                session_name: sess.name,
                            },
                        };
                    } else {
                        self.modal = Modal::RemoteTmux(state);
                    }
                }
                KeyCode::F(5) => {
                    self.open_remote_tmux_modal_raw(state.host_alias, state.ssh_target);
                }
                _ => {
                    self.modal = Modal::RemoteTmux(state);
                }
            },
            Modal::Confirm {
                title,
                message,
                mut guard,
                action,
            } => {
                let accepted = match (&mut guard, key.code) {
                    (_, KeyCode::Esc) => Some(false),
                    (ConfirmGuard::TypeAlias { expected, typed }, code) => {
                        let done = code == KeyCode::Enter && typed.trim() == expected.as_str();
                        edit_typed_text(typed, key);
                        done.then_some(true)
                    }
                    (_, KeyCode::Char('y' | 'Y')) | (ConfirmGuard::EnterOrY, KeyCode::Enter) => {
                        Some(true)
                    }
                    (_, KeyCode::Char('n' | 'N')) => Some(false),
                    _ => None,
                };
                match (accepted, action) {
                    (Some(true), action) => self.execute_confirm_action(action),
                    (Some(false), DeleteAction::Rsync { job }) => {
                        self.modal = Modal::SyncConfirm(job);
                    }
                    (Some(false), _) => self.set_info("Cancelled"),
                    (None, action) => {
                        self.modal = Modal::Confirm {
                            title,
                            message,
                            guard,
                            action,
                        };
                    }
                }
            }
            Modal::Input(mut state) => match key.code {
                KeyCode::Esc => {}
                KeyCode::Backspace => {
                    if state.selected_all {
                        state.value.clear();
                        state.cursor = 0;
                        state.selected_all = false;
                    } else if state.cursor > 0 {
                        let mut chars: Vec<char> = state.value.chars().collect();
                        let idx = (state.cursor - 1).min(chars.len().saturating_sub(1));
                        if idx < chars.len() {
                            chars.remove(idx);
                            state.value = chars.into_iter().collect();
                            state.cursor = idx;
                        }
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Delete => {
                    if state.selected_all {
                        state.value.clear();
                        state.cursor = 0;
                        state.selected_all = false;
                    } else {
                        let mut chars: Vec<char> = state.value.chars().collect();
                        if state.cursor < chars.len() {
                            chars.remove(state.cursor);
                            state.value = chars.into_iter().collect();
                        }
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Right => {
                    let len = state.value.chars().count();
                    if state.selected_all {
                        state.selected_all = false;
                        state.cursor = len;
                    } else {
                        state.cursor = (state.cursor + 1).min(len);
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::End => {
                    state.selected_all = false;
                    state.cursor = state.value.chars().count();
                    self.modal = Modal::Input(state);
                }
                KeyCode::Left => {
                    if state.selected_all {
                        state.selected_all = false;
                        state.cursor = 0;
                    } else {
                        state.cursor = state.cursor.saturating_sub(1);
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Home => {
                    state.selected_all = false;
                    state.cursor = 0;
                    self.modal = Modal::Input(state);
                }
                KeyCode::Tab => {
                    if let InputAction::GoToLocalPath(pane) = &state.action {
                        state.selected_all = false;
                        let base_dir = match pane {
                            SftpPane::Local => self.sftp.local_dir.clone(),
                            SftpPane::Remote => self.sftp.right_local_dir.clone(),
                        };
                        if let Some(completed) = local::complete_dir_path(&base_dir, &state.value) {
                            state.value = completed;
                            state.cursor = state.value.chars().count();
                        }
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Char('a') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.selected_all = !state.value.is_empty();
                    state.cursor = state.value.chars().count();
                    self.modal = Modal::Input(state);
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    state.value.clear();
                    state.cursor = 0;
                    state.selected_all = false;
                    self.modal = Modal::Input(state);
                }
                KeyCode::Char('d')
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && matches!(state.action, InputAction::OverrideHostUser { .. }) =>
                {
                    if let Some(u) = current_os_user() {
                        state.value = u;
                        state.cursor = state.value.chars().count();
                        state.selected_all = false;
                    }
                    self.modal = Modal::Input(state);
                }
                KeyCode::Enter => {
                    let trimmed = state.value.trim().to_string();
                    if !trimmed.is_empty()
                        || matches!(state.action, InputAction::OverrideHostUser { .. })
                    {
                        self.execute_input_action(state.action, trimmed);
                    }
                }
                KeyCode::Char(c)
                    if !key.modifiers.contains(KeyModifiers::CONTROL)
                        && !key.modifiers.contains(KeyModifiers::ALT) =>
                {
                    if state.selected_all {
                        state.value.clear();
                        state.cursor = 0;
                        state.selected_all = false;
                    }
                    let mut chars: Vec<char> = state.value.chars().collect();
                    let idx = state.cursor.min(chars.len());
                    chars.insert(idx, c);
                    state.value = chars.into_iter().collect();
                    state.cursor = idx + 1;
                    self.modal = Modal::Input(state);
                }
                _ => {
                    self.modal = Modal::Input(state);
                }
            },
        }
    }
}
