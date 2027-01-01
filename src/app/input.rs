use super::*;
use crate::ui::window_keys;

fn sanitize_single_line_paste(raw: &str) -> String {
    let trimmed = raw.trim_end_matches(['\r', '\n']);
    trimmed
        .replace("\r\n", " ")
        .replace(['\r', '\n'], " ")
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

impl App {
    /// Handle a raw terminal key event, updating live Shift state on standalone modifier
    /// press/release events (Kitty keyboard protocol) and forwarding normal key presses/repeats.
    pub fn handle_key_event(&mut self, key: KeyEvent) {
        if let KeyCode::Modifier(modifier) = key.code {
            match modifier {
                ModifierKeyCode::LeftShift => {
                    self.left_shift_held = key.kind != KeyEventKind::Release;
                    self.shift_held = self.left_shift_held || self.right_shift_held;
                }
                ModifierKeyCode::RightShift => {
                    self.right_shift_held = key.kind != KeyEventKind::Release;
                    self.shift_held = self.left_shift_held || self.right_shift_held;
                }
                _ => {}
            }
            return;
        }
        if matches!(key.kind, KeyEventKind::Press | KeyEventKind::Repeat) {
            self.handle_key(key);
        }
    }

    /// Clear tracked modifier state (e.g. on focus loss or before/after suspending the TUI).
    pub fn clear_modifier_state(&mut self) {
        self.left_shift_held = false;
        self.right_shift_held = false;
        self.shift_held = false;
    }

    /// Whether an inline text input (host search or SFTP filter) is currently focused.
    pub fn is_inline_text_input(&self) -> bool {
        (self.active_tab == ActiveTab::Hosts && self.search_active)
            || (self.active_tab == ActiveTab::Sftp && self.sftp.filter_active)
    }

    /// Handle a terminal bracketed-paste event (`Event::Paste`) safely without firing shortcuts.
    pub fn handle_paste(&mut self, raw: &str) {
        if raw.is_empty() {
            return;
        }
        self.note_use_while_connecting();
        let single_line = sanitize_single_line_paste(raw);
        if let Some(help) = &mut self.window_help {
            if help.typing {
                help.query.push_str(&single_line);
                help.scroll = 0;
            }
            return;
        }
        match &mut self.modal {
            Modal::MiniEditor(ed) => {
                ed.handle_paste(raw);
            }
            Modal::Input(state) => {
                state.insert_str(&single_line);
            }
            Modal::HostForm(form) => {
                let idx = form.field_idx;
                form.field_mut(idx).push_str(&single_line);
                form.error = None;
            }
            Modal::TunnelForm(form) => {
                if form.field_idx == 2 {
                    form.spec.push_str(&single_line);
                    form.error = None;
                }
            }
            Modal::SnippetForm(form) => {
                if let Some(field) = form.text_field_mut(form.field_idx) {
                    field.push_str(&single_line);
                    form.error = None;
                }
            }
            Modal::BookmarkForm(form) => {
                match form.field_idx {
                    0 => form.name.push_str(&single_line),
                    1 => form.path.push_str(&single_line),
                    _ => {}
                }
                form.error = None;
            }
            Modal::Find(state) => {
                if state.field_idx == 0 {
                    state.query.name_glob.push_str(&single_line);
                    state.error = None;
                } else if state.field_idx == 1 {
                    state.query.content_query.push_str(&single_line);
                    state.error = None;
                }
            }
            Modal::Help(help) if help.typing => {
                help.query.push_str(&single_line);
                help.scroll = 0;
            }
            Modal::Palette(p) => {
                p.query.push_str(&single_line);
                p.selected = 0;
                p.warning = None;
            }
            Modal::Bookmarks(b) => {
                b.query.push_str(&single_line);
                b.selected = 0;
            }
            Modal::History(h) => {
                if !h.confirm_clear && h.confirm_delete.is_none() {
                    h.query.push_str(&single_line);
                    h.selected = 0;
                }
            }
            Modal::FileActionPicker(p) => {
                p.query.push_str(&single_line);
                p.selected = 0;
            }
            Modal::PaneHostPicker(p) => {
                p.query.push_str(&single_line);
                p.selected = 0;
            }
            Modal::Settings(s) => {
                if let Some(buf) = &mut s.editing_buffer {
                    buf.push_str(&single_line);
                    s.error = None;
                } else if s.filter_active {
                    s.filter.push_str(&single_line);
                    s.selected = 0;
                }
            }
            Modal::FilePreview(p) => {
                if p.search_active {
                    p.search_query.push_str(&single_line);
                    p.recompute_matches();
                }
            }
            Modal::Confirm {
                guard: ConfirmGuard::TypeAlias { typed, .. },
                ..
            } => {
                typed.push_str(&single_line);
            }
            Modal::OverwriteGuard(g) => {
                if g.protected_alias.is_some() {
                    g.typed.push_str(&single_line);
                }
            }
            Modal::None => {
                if self.active_tab == ActiveTab::Hosts && self.search_active {
                    self.search_query.push_str(&single_line);
                    self.host_selected = 0;
                } else if self.active_tab == ActiveTab::Sftp && self.sftp.filter_active {
                    self.sftp.active_filter_mut().push_str(&single_line);
                    match self.sftp.active_pane {
                        SftpPane::Local => self.sftp.local_selected = 0,
                        SftpPane::Remote => self.sftp.remote_selected = 0,
                    }
                }
            }
            _ => {}
        }
    }

    pub fn handle_key(&mut self, key: KeyEvent) {
        self.drop_status_already_read();
        let before = (self.active_tab, self.status_changes);
        self.dispatch_key(key);
        self.drop_status_of_other_tab(before);
    }

    /// A message is about the tab it appeared in: leaving the tab clears it, unless it came with
    /// the change of tab.
    pub(super) fn drop_status_of_other_tab(&mut self, before: (ActiveTab, u64)) {
        if self.active_tab != before.0 && self.status_changes == before.1 {
            self.set_info("");
        }
    }

    fn dispatch_key(&mut self, key: KeyEvent) {
        self.note_use_while_connecting();
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && key.code == KeyCode::Char('c')
            && !matches!(self.modal, Modal::MiniEditor(_))
        {
            let already_asked = matches!(
                self.modal,
                Modal::Confirm {
                    action: DeleteAction::QuitApp,
                    ..
                }
            );
            if already_asked {
                self.should_quit = true;
            } else {
                self.quit_unless_busy();
            }
            return;
        }

        if matches!(self.modal, Modal::None) {
            self.window_help = None;
        } else {
            if let Some(help) = &mut self.window_help {
                if help.closed_by(key, self.ui_rects.help_max_scroll) {
                    self.window_help = None;
                }
            } else if self.asks_for_window_keys(key) {
                self.window_help = Some(HelpState::default());
            } else {
                self.handle_modal_key(key);
            }
            return;
        }

        // Allow opening Command Palette (`Ctrl+P` or `F7`) even while search/filter input is focused,
        // preserving search/filter state on Esc (Spec §2).
        if self.settings.keybindings.lookup_global(key) == Some(ActionId::CommandPalette)
            || (key.code == KeyCode::F(7) && key.modifiers == KeyModifiers::NONE)
        {
            self.open_command_palette();
            return;
        }

        if self.active_tab == ActiveTab::Hosts && self.search_active {
            self.handle_search_key(key);
            return;
        }

        if self.active_tab == ActiveTab::Sftp && self.sftp.filter_active {
            self.handle_sftp_filter_key(key);
            return;
        }

        if let Some(action) = self.settings.keybindings.lookup_global(key) {
            self.execute_action(action);
            return;
        }

        if key.modifiers == KeyModifiers::NONE {
            match key.code {
                KeyCode::F(1) => {
                    self.execute_action(ActionId::Help);
                    return;
                }
                KeyCode::F(9) => {
                    self.execute_action(ActionId::EditEthyrConfig);
                    return;
                }
                _ => {}
            }
        }

        let scope = ActionScope::from_tab(self.active_tab);
        if let Some(action) = self.settings.keybindings.lookup(scope, key) {
            self.execute_action(action);
            return;
        }

        match self.active_tab {
            ActiveTab::Hosts => self.handle_hosts_key(key),
            ActiveTab::Sftp => self.handle_sftp_key(key),
            ActiveTab::Tunnels => self.handle_tunnels_key(key),
            ActiveTab::Snippets => self.handle_snippets_key(key),
        }
    }

    /// `?`, or `F1` where a `?` is text.
    fn asks_for_window_keys(&self, key: KeyEvent) -> bool {
        window_keys::of(&self.modal, self).is_some_and(|window| match key.code {
            KeyCode::F(1) => key.modifiers.is_empty(),
            KeyCode::Char('?') => !window.typing,
            _ => false,
        })
    }

    pub(super) fn handle_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.search_query.clear();
                self.search_active = false;
                self.host_selected = 0;
            }
            KeyCode::Enter => {
                self.search_active = false;
                self.clamp_selections();
            }
            KeyCode::Backspace => {
                self.search_query.pop();
                self.host_selected = 0;
            }
            KeyCode::Down => {
                let len = self.filtered_host_indices().len();
                if len > 0 {
                    self.host_selected = (self.host_selected + 1) % len;
                }
            }
            KeyCode::Up => {
                let len = self.filtered_host_indices().len();
                if len > 0 {
                    self.host_selected = (self.host_selected + len - 1) % len;
                }
            }
            KeyCode::Char(c) => {
                self.search_query.push(c);
                self.host_selected = 0;
            }
            _ => {}
        }
    }

    pub(super) fn handle_sftp_filter_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Esc => {
                self.sftp.active_filter_mut().clear();
                self.sftp.filter_active = false;
                self.sftp.clamp_selections();
            }
            KeyCode::Enter => {
                self.sftp.filter_active = false;
                self.sftp.clamp_selections();
            }
            KeyCode::Backspace => {
                self.sftp.active_filter_mut().pop();
                match self.sftp.active_pane {
                    SftpPane::Local => self.sftp.local_selected = 0,
                    SftpPane::Remote => self.sftp.remote_selected = 0,
                }
            }
            KeyCode::Down => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + 1) % len;
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + 1) % len;
                    }
                }
            },
            KeyCode::Up => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + len - 1) % len;
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + len - 1) % len;
                    }
                }
            },
            KeyCode::Char(c) => {
                self.sftp.active_filter_mut().push(c);
                match self.sftp.active_pane {
                    SftpPane::Local => self.sftp.local_selected = 0,
                    SftpPane::Remote => self.sftp.remote_selected = 0,
                }
            }
            _ => {}
        }
    }

    pub(super) fn handle_hosts_key(&mut self, key: KeyEvent) {
        let count = self.filtered_host_indices().len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                if count > 0 {
                    self.host_selected = (self.host_selected + 1) % count;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if count > 0 {
                    self.host_selected = (self.host_selected + count - 1) % count;
                }
            }
            KeyCode::Home => {
                self.host_selected = 0;
            }
            KeyCode::End => {
                self.host_selected = count.saturating_sub(1);
            }
            KeyCode::PageDown => {
                if count > 0 {
                    self.host_selected = (self.host_selected + 10).min(count - 1);
                }
            }
            KeyCode::PageUp => {
                self.host_selected = self.host_selected.saturating_sub(10);
            }
            KeyCode::Esc => {
                if !self.search_query.is_empty() || self.tag_filter.is_some() {
                    self.search_query.clear();
                    self.tag_filter = None;
                    self.host_selected = 0;
                    self.set_info("Filters cleared");
                } else if !self.marked_hosts.is_empty() {
                    self.marked_hosts.clear();
                    self.set_info("Cleared marked hosts");
                }
            }
            KeyCode::Char('s') => {
                self.execute_action(ActionId::HostConnect);
            }
            // The key of Attach in Files, and here in v0.2.0. Not a fixed key: it can be bound.
            KeyCode::Char('A') if (key.modifiers - KeyModifiers::SHIFT).is_empty() => {
                self.execute_action(ActionId::HostAttach);
            }
            KeyCode::Char('t') => {
                self.active_tab = ActiveTab::Tunnels;
                self.clamp_selections();
            }
            KeyCode::F(4) if key.modifiers == KeyModifiers::NONE => {
                self.execute_action(ActionId::HostEdit);
            }
            KeyCode::F(6) if key.modifiers == KeyModifiers::NONE => {
                self.execute_action(ActionId::ToggleInspector);
            }
            _ => {}
        }
    }

    pub(super) fn handle_sftp_key(&mut self, key: KeyEvent) {
        let dual_pane = self.sftp.is_dual_pane();
        let right_local = self.sftp.is_local_dual_pane();
        if !dual_pane {
            self.sftp.active_pane = SftpPane::Local;
        }
        let pane = self.sftp.active_pane;
        if self.sftp.pane_failure(pane).is_some() {
            match key.code {
                KeyCode::Enter => return self.retry_connection(pane),
                KeyCode::Esc => return self.disconnect_pane_to_local(pane),
                _ => {}
            }
        }

        match key.code {
            // The key of "New file" until v0.2, next to `N`. Not a fixed key: it can be bound.
            KeyCode::Char('n') if key.modifiers.is_empty() => {
                self.execute_action(ActionId::FilesNewFile);
            }
            KeyCode::Tab => {
                if dual_pane {
                    self.sftp.active_pane = match self.sftp.active_pane {
                        SftpPane::Local => SftpPane::Remote,
                        SftpPane::Remote => SftpPane::Local,
                    };
                }
            }
            KeyCode::Left | KeyCode::Char('h') => {
                self.sftp.active_pane = SftpPane::Local;
            }
            KeyCode::Right | KeyCode::Char('l') => {
                if dual_pane {
                    self.sftp.active_pane = SftpPane::Remote;
                }
            }
            KeyCode::Down | KeyCode::Char('j') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + 1) % len;
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + 1) % len;
                    }
                }
            },
            KeyCode::Up | KeyCode::Char('k') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + len - 1) % len;
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + len - 1) % len;
                    }
                }
            },
            KeyCode::Home => match self.sftp.active_pane {
                SftpPane::Local => self.sftp.local_selected = 0,
                SftpPane::Remote => self.sftp.remote_selected = 0,
            },
            KeyCode::End => match self.sftp.active_pane {
                SftpPane::Local => {
                    self.sftp.local_selected =
                        self.sftp.visible_local_entries().len().saturating_sub(1);
                }
                SftpPane::Remote => {
                    self.sftp.remote_selected =
                        self.sftp.visible_remote_entries().len().saturating_sub(1);
                }
            },
            KeyCode::PageDown => match self.sftp.active_pane {
                SftpPane::Local => {
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        self.sftp.local_selected = (self.sftp.local_selected + 15).min(len - 1);
                    }
                }
                SftpPane::Remote => {
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        self.sftp.remote_selected = (self.sftp.remote_selected + 15).min(len - 1);
                    }
                }
            },
            KeyCode::PageUp => match self.sftp.active_pane {
                SftpPane::Local => {
                    self.sftp.local_selected = self.sftp.local_selected.saturating_sub(15);
                }
                SftpPane::Remote => {
                    self.sftp.remote_selected = self.sftp.remote_selected.saturating_sub(15);
                }
            },
            KeyCode::Char(':') => {
                self.open_file_action_picker_from_pane();
            }
            KeyCode::Char('u') => {
                self.trigger_transfer();
            }
            KeyCode::F(2) if key.modifiers == KeyModifiers::NONE => {
                self.execute_action(ActionId::FilesRename);
            }
            KeyCode::F(4) if key.modifiers.contains(KeyModifiers::SHIFT) => {
                self.execute_action(ActionId::FilesExternalEdit);
            }
            KeyCode::F(4) if key.modifiers == KeyModifiers::NONE => {
                self.execute_action(ActionId::FilesMiniEdit);
            }
            KeyCode::F(6) if key.modifiers == KeyModifiers::NONE => {
                self.execute_action(ActionId::FilesToggleDualPane);
            }
            KeyCode::Char(' ') => match self.sftp.active_pane {
                SftpPane::Local => {
                    let vis_len = self.sftp.visible_local_entries().len();
                    if let Some(entry) = self.sftp.selected_local().cloned()
                        && !entry.is_special()
                    {
                        if !self.sftp.local_marked.remove(&entry.path) {
                            self.sftp.local_marked.insert(entry.path);
                        }
                        if self.sftp.local_selected + 1 < vis_len {
                            self.sftp.local_selected += 1;
                        }
                    }
                }
                SftpPane::Remote => {
                    let vis_len = self.sftp.visible_remote_entries().len();
                    if let Some(entry) = self.sftp.selected_remote().cloned()
                        && !entry.is_special()
                    {
                        if !self.sftp.remote_marked.remove(&entry.path) {
                            self.sftp.remote_marked.insert(entry.path);
                        }
                        if self.sftp.remote_selected + 1 < vis_len {
                            self.sftp.remote_selected += 1;
                        }
                    }
                }
            },
            KeyCode::Enter => match self.sftp.active_pane {
                SftpPane::Local if self.sftp.has_left_remote() => {
                    if let Some(entry) = self.sftp.selected_local().cloned() {
                        if entry.is_hidden_summary {
                            self.execute_action(ActionId::FilesToggleHidden);
                        } else if entry.is_dir {
                            self.sftp.local_panelized = None;
                            self.load_remote_dir_on(SftpPane::Local, entry.path);
                        } else if self.sftp.local_panelized.is_some() {
                            let parent = parent_remote_path(&entry.path);
                            self.sftp.local_panelized = None;
                            self.load_remote_dir_on(SftpPane::Local, parent.clone());
                            self.set_info(format!("Jumped to remote {parent}"));
                        } else {
                            self.execute_action(ActionId::FilesPreview);
                        }
                    }
                }
                SftpPane::Local => {
                    if let Some(entry) = self.sftp.selected_local().cloned() {
                        if entry.is_hidden_summary {
                            self.execute_action(ActionId::FilesToggleHidden);
                        } else if entry.is_dir {
                            self.open_local_dir(SftpPane::Local, PathBuf::from(&entry.path));
                        } else if self.sftp.local_panelized.is_some() {
                            let target_path = PathBuf::from(&entry.path);
                            if let Some(parent) = target_path.parent() {
                                self.sftp.local_panelized = None;
                                self.sftp.local_dir = parent.to_path_buf();
                                self.sftp.local_filter.clear();
                                self.sftp.local_marked.clear();
                                if let Err(err) = self.sftp.refresh_local() {
                                    self.set_error(err.to_string());
                                } else if let Some(idx) = self
                                    .sftp
                                    .visible_local_entries()
                                    .iter()
                                    .position(|e| e.path == entry.path)
                                {
                                    self.sftp.local_selected = idx;
                                }
                                self.set_info(format!("Jumped to {}", parent.display()));
                            }
                        } else {
                            self.execute_action(ActionId::FilesPreview);
                        }
                    }
                }
                SftpPane::Remote if right_local => {
                    if let Some(entry) = self.sftp.selected_remote().cloned() {
                        if entry.is_hidden_summary {
                            self.execute_action(ActionId::FilesToggleHidden);
                        } else if entry.is_dir {
                            self.open_local_dir(SftpPane::Remote, PathBuf::from(&entry.path));
                        } else if self.sftp.remote_panelized.is_some() {
                            let target_path = PathBuf::from(&entry.path);
                            if let Some(parent) = target_path.parent() {
                                self.sftp.remote_panelized = None;
                                self.sftp.right_local_dir = parent.to_path_buf();
                                self.sftp.remote_filter.clear();
                                self.sftp.remote_marked.clear();
                                if let Err(err) = self.sftp.refresh_right_local() {
                                    self.set_error(err.to_string());
                                } else if let Some(idx) = self
                                    .sftp
                                    .visible_remote_entries()
                                    .iter()
                                    .position(|e| e.path == entry.path)
                                {
                                    self.sftp.remote_selected = idx;
                                }
                                self.set_info(format!("Jumped to {}", parent.display()));
                            }
                        } else {
                            self.execute_action(ActionId::FilesPreview);
                        }
                    }
                }
                SftpPane::Remote => {
                    if let Some(entry) = self.sftp.selected_remote().cloned() {
                        if entry.is_hidden_summary {
                            self.execute_action(ActionId::FilesToggleHidden);
                        } else if entry.is_dir {
                            self.sftp.remote_panelized = None;
                            self.load_remote_dir(entry.path);
                        } else if self.sftp.remote_panelized.is_some() {
                            let parent = parent_remote_path(&entry.path);
                            self.sftp.remote_panelized = None;
                            self.load_remote_dir(parent.clone());
                            self.set_info(format!("Jumped to remote {parent}"));
                        } else {
                            self.execute_action(ActionId::FilesPreview);
                        }
                    }
                }
            },
            KeyCode::Backspace => match self.sftp.active_pane {
                SftpPane::Local if self.sftp.has_left_remote() => {
                    if self.sftp.local_panelized.take().is_some() {
                        self.sftp.local_selected = 0;
                        self.sftp.rebuild_hidden_summary(SftpPane::Local);
                        self.ensure_whale_sizes_current();
                        self.set_info("Exited Find view");
                    } else if self.sftp.pane_remote_client(SftpPane::Local).is_some()
                        && self.sftp.pane_remote_dir(SftpPane::Local) != "/"
                    {
                        let parent = parent_remote_path(self.sftp.pane_remote_dir(SftpPane::Local));
                        self.load_remote_dir_on(SftpPane::Local, parent);
                    }
                }
                SftpPane::Local => {
                    if self.sftp.local_panelized.take().is_some() {
                        self.sftp.local_selected = 0;
                        self.sftp.rebuild_hidden_summary(SftpPane::Local);
                        self.ensure_whale_sizes_current();
                        self.set_info("Exited Find view");
                    } else if let Some(parent) = self.sftp.local_dir.parent() {
                        self.open_local_dir(SftpPane::Local, parent.to_path_buf());
                    }
                }
                SftpPane::Remote if right_local => {
                    if self.sftp.remote_panelized.take().is_some() {
                        self.sftp.remote_selected = 0;
                        self.sftp.rebuild_hidden_summary(SftpPane::Remote);
                        self.ensure_whale_sizes_current();
                        self.set_info("Exited Find view");
                    } else if let Some(parent) = self.sftp.right_local_dir.parent() {
                        self.open_local_dir(SftpPane::Remote, parent.to_path_buf());
                    }
                }
                SftpPane::Remote => {
                    if self.sftp.remote_panelized.take().is_some() {
                        self.sftp.remote_selected = 0;
                        self.sftp.rebuild_hidden_summary(SftpPane::Remote);
                        self.ensure_whale_sizes_current();
                        self.set_info("Exited Find view");
                    } else if self.sftp.remote_client.is_some() && self.sftp.remote_dir != "/" {
                        let parent = parent_remote_path(&self.sftp.remote_dir);
                        self.load_remote_dir(parent);
                    }
                }
            },
            KeyCode::Esc => {
                let active_panelized = match self.sftp.active_pane {
                    SftpPane::Local => self.sftp.local_panelized.is_some(),
                    SftpPane::Remote => self.sftp.remote_panelized.is_some(),
                };
                if !self.sftp.active_filter().is_empty() {
                    self.sftp.active_filter_mut().clear();
                    self.sftp.clamp_selections();
                    self.set_info("Cleared pane filter");
                } else if active_panelized {
                    self.execute_action(ActionId::FilesExitFind);
                } else {
                    let had_marks = match self.sftp.active_pane {
                        SftpPane::Local => !self.sftp.local_marked.is_empty(),
                        SftpPane::Remote => !self.sftp.remote_marked.is_empty(),
                    };
                    if had_marks {
                        match self.sftp.active_pane {
                            SftpPane::Local => self.sftp.local_marked.clear(),
                            SftpPane::Remote => self.sftp.remote_marked.clear(),
                        }
                        self.set_info("Cleared selection");
                    } else {
                        self.say_nothing_to_close();
                    }
                }
            }
            _ => {}
        }
    }

    /// `Esc` closes and cancels, and stops there: the same keys do other things in other tabs.
    fn say_nothing_to_close(&mut self) {
        let keys = &self.settings.keybindings;
        let (hosts, quit) = (
            keys.label_for(ActionId::TabHosts),
            keys.label_for(ActionId::Quit),
        );
        self.set_info(format!("Nothing to close — {hosts}: Hosts, {quit}: quit"));
    }

    pub(super) fn handle_tunnels_key(&mut self, key: KeyEvent) {
        let len = self.tunnels.entries(&self.hosts).len();
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 {
                    self.tunnel_selected = (self.tunnel_selected + 1) % len;
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if len > 0 {
                    self.tunnel_selected = (self.tunnel_selected + len - 1) % len;
                }
            }
            KeyCode::Home => {
                self.tunnel_selected = 0;
            }
            KeyCode::End => {
                self.tunnel_selected = len.saturating_sub(1);
            }
            KeyCode::PageDown => {
                if len > 0 {
                    self.tunnel_selected = (self.tunnel_selected + 10).min(len - 1);
                }
            }
            KeyCode::PageUp => {
                self.tunnel_selected = self.tunnel_selected.saturating_sub(10);
            }
            KeyCode::Char(' ') => {
                self.execute_action(ActionId::TunnelToggle);
            }
            KeyCode::Esc => self.say_nothing_to_close(),
            _ => {}
        }
    }

    pub(super) fn handle_snippets_key(&mut self, key: KeyEvent) {
        let len = self.visible_snippet_indices().len();
        match key.code {
            KeyCode::Tab => {
                self.snippet_focus = match self.snippet_focus {
                    SnippetFocus::List => SnippetFocus::Output,
                    SnippetFocus::Output => SnippetFocus::List,
                };
            }
            KeyCode::Down | KeyCode::Char('j') => match self.snippet_focus {
                SnippetFocus::List => {
                    if len > 0 {
                        self.snippet_selected = (self.snippet_selected + 1) % len;
                    }
                }
                SnippetFocus::Output => {
                    self.snippet_output_scroll = self.snippet_output_scroll.saturating_add(1);
                }
            },
            KeyCode::Up | KeyCode::Char('k') => match self.snippet_focus {
                SnippetFocus::List => {
                    if len > 0 {
                        self.snippet_selected = (self.snippet_selected + len - 1) % len;
                    }
                }
                SnippetFocus::Output => {
                    self.snippet_output_scroll = self.snippet_output_scroll.saturating_sub(1);
                }
            },
            KeyCode::Home => match self.snippet_focus {
                SnippetFocus::List => self.snippet_selected = 0,
                SnippetFocus::Output => self.snippet_output_scroll = 0,
            },
            KeyCode::End => match self.snippet_focus {
                SnippetFocus::List => self.snippet_selected = len.saturating_sub(1),
                SnippetFocus::Output => self.snippet_output_scroll = usize::MAX / 2,
            },
            KeyCode::PageDown | KeyCode::Char('J') => {
                self.snippet_output_scroll = self.snippet_output_scroll.saturating_add(10);
            }
            KeyCode::PageUp | KeyCode::Char('K') => {
                self.snippet_output_scroll = self.snippet_output_scroll.saturating_sub(10);
            }
            KeyCode::F(4) if key.modifiers == KeyModifiers::NONE => {
                self.execute_action(ActionId::SnippetEdit);
            }
            KeyCode::Esc => self.say_nothing_to_close(),
            _ => {}
        }
    }
}
