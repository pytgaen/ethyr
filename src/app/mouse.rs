use super::*;

impl App {
    pub fn handle_mouse(&mut self, mouse: MouseEvent) {
        let col = mouse.column;
        let row = mouse.row;

        if !matches!(self.modal, Modal::None) {
            if !self.click_button(mouse) {
                self.handle_modal_mouse(mouse);
            }
            return;
        }

        match mouse.kind {
            MouseEventKind::ScrollUp => self.handle_mouse_scroll(col, row, true),
            MouseEventKind::ScrollDown => self.handle_mouse_scroll(col, row, false),
            MouseEventKind::Down(MouseButton::Left) => {
                self.note_use_while_connecting();
                let now = Instant::now();
                let is_double = self.last_click.is_some_and(|(t, c, r)| {
                    c == col && r == row && now.duration_since(t) <= Duration::from_millis(400)
                });
                self.last_click = if is_double {
                    None
                } else {
                    Some((now, col, row))
                };
                self.handle_mouse_left_click(col, row, is_double);
            }
            _ => {}
        }
    }

    /// Returns whether `mouse` was a click on a button of the open dialog.
    pub(super) fn click_button(&mut self, mouse: MouseEvent) -> bool {
        let (col, row) = (mouse.column, mouse.row);
        let hit = self
            .ui_rects
            .buttons
            .iter()
            .find(|(area, _)| UiRects::contains(*area, col, row));
        let (Some(&(_, key)), MouseEventKind::Down(MouseButton::Left)) = (hit, mouse.kind) else {
            return false;
        };
        let now = Instant::now();
        let again = self.last_button_click.is_some_and(|(t, c, r)| {
            (c, r) == (col, row) && now.duration_since(t) <= Duration::from_millis(400)
        });
        self.last_button_click = Some((now, col, row));
        // A double click must not also confirm the dialog that the first click has opened.
        if !(again && matches!(key.code, KeyCode::Enter | KeyCode::Char('y'))) {
            // They belong to the dialog as it was: the next frame says where they are now.
            self.ui_rects.buttons.clear();
            self.handle_key(key);
        }
        true
    }

    fn check_double_click(&mut self, col: u16, row: u16) -> bool {
        let now = Instant::now();
        let is_double = self.last_click.is_some_and(|(t, c, r)| {
            c == col && r == row && now.duration_since(t) <= Duration::from_millis(400)
        });
        self.last_click = if is_double {
            None
        } else {
            Some((now, col, row))
        };
        is_double
    }

    fn clicked_modal_list_index(&self, col: u16, row: u16) -> Option<usize> {
        let list = &self.ui_rects.modal_list;
        if !UiRects::contains(list.list_area, col, row) {
            return None;
        }
        let rel_row = row.saturating_sub(list.list_area.y) as usize;
        list.row_map.get(rel_row).copied().flatten()
    }

    pub(super) fn handle_modal_mouse(&mut self, mouse: MouseEvent) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            Modal::FilePreview(mut preview) => {
                let max_scroll = preview.lines.len().saturating_sub(1);
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        preview.scroll = preview.scroll.saturating_sub(3);
                        if preview.follow {
                            preview.follow_paused = true;
                        }
                    }
                    MouseEventKind::ScrollDown => {
                        preview.scroll = (preview.scroll + 3).min(max_scroll);
                        if preview.follow && preview.scroll >= max_scroll {
                            preview.follow_paused = false;
                        }
                    }
                    _ => {}
                }
                self.modal = Modal::FilePreview(preview);
            }
            Modal::FileDiff(mut diff) => {
                let max_scroll = diff.display_len().saturating_sub(1);
                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        diff.scroll = diff.scroll.saturating_sub(3);
                    }
                    MouseEventKind::ScrollDown => {
                        diff.scroll = (diff.scroll + 3).min(max_scroll);
                    }
                    _ => {}
                }
                self.modal = Modal::FileDiff(diff);
            }
            Modal::CopyKey(mut state) => {
                let len = state.keys.len();
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = (state.selected + len - 1) % len;
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1) % len;
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::CopyKey(state);
            }
            Modal::Help(mut scroll) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => scroll = scroll.saturating_sub(3),
                    MouseEventKind::ScrollDown => {
                        scroll = (scroll + 3).min(self.ui_rects.help_max_scroll);
                    }
                    _ => {}
                }
                self.modal = Modal::Help(scroll);
            }
            Modal::SyncRun => {
                let code = match mouse.kind {
                    MouseEventKind::ScrollUp => KeyCode::Up,
                    MouseEventKind::ScrollDown => KeyCode::Down,
                    _ => KeyCode::Null,
                };
                for _ in 0..3 {
                    self.handle_sync_run_key(KeyEvent::new(code, KeyModifiers::NONE));
                }
            }
            Modal::Palette(mut state) => {
                let len = self.palette_filtered_items(&state).len();
                let mut activate_enter = false;
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = state.selected.saturating_sub(1);
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1).min(len - 1);
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            let is_double = self.check_double_click(mouse.column, mouse.row);
                            if let Some(idx) =
                                self.clicked_modal_list_index(mouse.column, mouse.row)
                                && idx < len
                            {
                                state.selected = idx;
                                if is_double {
                                    activate_enter = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::Palette(state);
                if activate_enter {
                    self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Modal::Bookmarks(mut state) => {
                let len = self.filtered_bookmark_indices(&state).len();
                let mut activate_enter = false;
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = state.selected.saturating_sub(1);
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1).min(len - 1);
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            let is_double = self.check_double_click(mouse.column, mouse.row);
                            if let Some(idx) =
                                self.clicked_modal_list_index(mouse.column, mouse.row)
                                && idx < len
                            {
                                state.selected = idx;
                                if is_double {
                                    activate_enter = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::Bookmarks(state);
                if activate_enter {
                    self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Modal::History(mut state) => {
                let len = self.filtered_history_indices(&state).len();
                let mut activate_enter = false;
                if len > 0 && !state.confirm_clear && state.confirm_delete.is_none() {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = state.selected.saturating_sub(1);
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1).min(len - 1);
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            let is_double = self.check_double_click(mouse.column, mouse.row);
                            if let Some(idx) =
                                self.clicked_modal_list_index(mouse.column, mouse.row)
                                && idx < len
                            {
                                state.selected = idx;
                                if is_double {
                                    activate_enter = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::History(state);
                if activate_enter {
                    self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Modal::Staging(mut state) => {
                let len = if state.is_remote {
                    self.sftp.remote_staged.len()
                } else {
                    self.sftp.local_staged.len()
                };
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = state.selected.saturating_sub(1);
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1).min(len - 1);
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            let _ = self.check_double_click(mouse.column, mouse.row);
                            if let Some(idx) =
                                self.clicked_modal_list_index(mouse.column, mouse.row)
                                && idx < len
                            {
                                state.selected = idx;
                            }
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::Staging(state);
            }
            Modal::PaneHostPicker(mut state) => {
                let len = self.pane_host_picker_entries(&state).len();
                let mut activate_enter = false;
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = state.selected.saturating_sub(1);
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1).min(len - 1);
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            let is_double = self.check_double_click(mouse.column, mouse.row);
                            if let Some(idx) =
                                self.clicked_modal_list_index(mouse.column, mouse.row)
                                && idx < len
                            {
                                state.selected = idx;
                                if is_double {
                                    activate_enter = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::PaneHostPicker(state);
                if activate_enter {
                    self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Modal::Settings(mut state) => {
                let len = self.filtered_settings(&state).len();
                let mut activate_enter = false;
                if len > 0 && state.editing_buffer.is_none() {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = state.selected.saturating_sub(1);
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1).min(len - 1);
                        }
                        MouseEventKind::Down(MouseButton::Left) => {
                            let is_double = self.check_double_click(mouse.column, mouse.row);
                            if let Some(idx) =
                                self.clicked_modal_list_index(mouse.column, mouse.row)
                                && idx < len
                            {
                                state.filter_active = false;
                                state.selected = idx;
                                if is_double {
                                    activate_enter = true;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::Settings(state);
                if activate_enter {
                    self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Modal::MiniEditor(mut editor) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => editor.scroll_lines(-3),
                    MouseEventKind::ScrollDown => editor.scroll_lines(3),
                    MouseEventKind::Down(MouseButton::Left)
                    | MouseEventKind::Drag(MouseButton::Left) => {
                        let rect = self.ui_rects.editor.text_area;
                        if UiRects::contains(rect, mouse.column, mouse.row) {
                            let rel_col = mouse.column.saturating_sub(rect.x) as usize;
                            let rel_row = mouse.row.saturating_sub(rect.y) as usize;
                            let extend = matches!(mouse.kind, MouseEventKind::Drag(_));
                            if let Some(&(logical_row, start_col)) =
                                self.ui_rects.editor.visual_row_map.get(rel_row)
                            {
                                editor.set_cursor_from_mouse(
                                    logical_row,
                                    start_col + rel_col,
                                    extend,
                                );
                            }
                        }
                    }
                    _ => {}
                }
                self.modal = Modal::MiniEditor(editor);
            }
            Modal::ActionOutput(mut state) => {
                match mouse.kind {
                    MouseEventKind::ScrollUp => state.scroll = state.scroll.saturating_sub(3),
                    MouseEventKind::ScrollDown => state.scroll = state.scroll.saturating_add(3),
                    _ => {}
                }
                self.modal = Modal::ActionOutput(state);
            }
            Modal::GitTower(mut tower) => {
                let col = mouse.column;
                let row = mouse.row;
                let gt = self.ui_rects.git_tower.clone();
                let mut moved_ref = false;
                let mut activate_enter = false;

                match mouse.kind {
                    MouseEventKind::ScrollUp => {
                        if UiRects::contains(gt.files_table, col, row)
                            && tower.tab != GitTowerTab::Dirty
                        {
                            tower.focus = GitTowerFocus::Files;
                            if !tower.ref_diff.files.is_empty() {
                                tower.file_selected = tower.file_selected.saturating_sub(1);
                            }
                        } else {
                            tower.focus = GitTowerFocus::Left;
                            tower.move_selection(false);
                            moved_ref = tower.tab != GitTowerTab::Dirty;
                        }
                    }
                    MouseEventKind::ScrollDown => {
                        if UiRects::contains(gt.files_table, col, row)
                            && tower.tab != GitTowerTab::Dirty
                        {
                            tower.focus = GitTowerFocus::Files;
                            let flen = tower.ref_diff.files.len();
                            if flen > 0 {
                                tower.file_selected = (tower.file_selected + 1).min(flen - 1);
                            }
                        } else {
                            tower.focus = GitTowerFocus::Left;
                            tower.move_selection(true);
                            moved_ref = tower.tab != GitTowerTab::Dirty;
                        }
                    }
                    MouseEventKind::Down(MouseButton::Left) => {
                        let now = Instant::now();
                        let is_double = self.last_click.is_some_and(|(t, c, r)| {
                            c == col
                                && r == row
                                && now.duration_since(t) <= Duration::from_millis(400)
                        });
                        self.last_click = if is_double {
                            None
                        } else {
                            Some((now, col, row))
                        };

                        if let Some(&(_, tab)) = gt
                            .tabs
                            .iter()
                            .find(|(rect, _)| UiRects::contains(*rect, col, row))
                        {
                            tower.filter_active = false;
                            if tower.tab != tab {
                                tower.tab = tab;
                                tower.focus = GitTowerFocus::Left;
                                tower.selected = 0;
                                tower.clamp_selection();
                                moved_ref = tower.tab != GitTowerTab::Dirty;
                            } else {
                                tower.focus = GitTowerFocus::Left;
                            }
                        } else if UiRects::contains(gt.filter_pill, col, row) {
                            if tower.filter_active {
                                tower.filter_active = false;
                            } else if !tower.filter.is_empty() {
                                tower.filter.clear();
                                tower.selected = 0;
                                tower.clamp_selection();
                                moved_ref = tower.tab != GitTowerTab::Dirty;
                            } else {
                                tower.filter_active = true;
                                tower.focus = GitTowerFocus::Left;
                            }
                        } else if UiRects::contains(gt.top_pane, col, row) {
                            tower.filter_active = false;
                            tower.focus = GitTowerFocus::Left;
                            let rel_row = if gt.top_has_header {
                                UiRects::table_body_row(gt.top_pane, col, row)
                            } else {
                                UiRects::bordered_list_row(gt.top_pane, col, row)
                            };
                            if let Some(rel_row) = rel_row {
                                let idx = gt.top_offset + rel_row;
                                let selectable = if tower.tab == GitTowerTab::Graph {
                                    tower
                                        .visible_graph_indices()
                                        .get(idx)
                                        .and_then(|&i| tower.bundle.graph.get(i))
                                        .is_some_and(|e| e.sha.is_some())
                                } else {
                                    idx < tower.list_len()
                                };
                                if selectable {
                                    let changed = tower.selected != idx;
                                    tower.selected = idx;
                                    tower.clamp_selection();
                                    moved_ref = changed && tower.tab != GitTowerTab::Dirty;
                                    if is_double {
                                        activate_enter = true;
                                    }
                                }
                            }
                        } else if UiRects::contains(gt.files_table, col, row)
                            && tower.tab != GitTowerTab::Dirty
                        {
                            tower.filter_active = false;
                            tower.focus = GitTowerFocus::Files;
                            if let Some(rel_row) =
                                UiRects::bordered_list_row(gt.files_table, col, row)
                            {
                                let idx = gt.files_offset + rel_row;
                                if idx < tower.ref_diff.files.len() {
                                    tower.file_selected = idx;
                                    if is_double {
                                        activate_enter = true;
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }

                self.modal = Modal::GitTower(tower);
                if moved_ref {
                    self.trigger_git_tower_ref_diff();
                }
                if activate_enter {
                    self.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
            }
            Modal::FileActionPicker(mut state) => {
                let len = self.filtered_file_actions(&state).len();
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = state.selected.saturating_sub(1);
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1).min(len - 1);
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::FileActionPicker(state);
            }
            Modal::RemoteTmux(mut state) => {
                let len = state.sessions.len();
                if len > 0 {
                    match mouse.kind {
                        MouseEventKind::ScrollUp => {
                            state.selected = (state.selected + len - 1) % len;
                        }
                        MouseEventKind::ScrollDown => {
                            state.selected = (state.selected + 1) % len;
                        }
                        _ => {}
                    }
                }
                self.modal = Modal::RemoteTmux(state);
            }
            other => {
                self.modal = other;
            }
        }
    }

    pub(super) fn handle_mouse_scroll(&mut self, col: u16, row: u16, up: bool) {
        match self.active_tab {
            ActiveTab::Hosts => {
                if UiRects::contains(self.ui_rects.hosts_inspector, col, row)
                    && self.ui_rects.hosts_inspector_max_scroll > 0
                {
                    if up {
                        self.host_inspector_scroll = self.host_inspector_scroll.saturating_sub(2);
                    } else {
                        self.host_inspector_scroll = (self.host_inspector_scroll + 2)
                            .min(self.ui_rects.hosts_inspector_max_scroll);
                    }
                    return;
                }
                let len = self.filtered_host_indices().len();
                if len > 0 {
                    if up {
                        self.host_selected = self.host_selected.saturating_sub(1);
                    } else {
                        self.host_selected = (self.host_selected + 1).min(len - 1);
                    }
                }
            }
            ActiveTab::Sftp => {
                if UiRects::contains(self.ui_rects.sftp_local, col, row) {
                    self.sftp.active_pane = SftpPane::Local;
                    let len = self.sftp.visible_local_entries().len();
                    if len > 0 {
                        if up {
                            self.sftp.local_selected = self.sftp.local_selected.saturating_sub(1);
                        } else {
                            self.sftp.local_selected = (self.sftp.local_selected + 1).min(len - 1);
                        }
                    }
                } else if UiRects::contains(self.ui_rects.sftp_remote, col, row) {
                    self.sftp.active_pane = SftpPane::Remote;
                    let len = self.sftp.visible_remote_entries().len();
                    if len > 0 {
                        if up {
                            self.sftp.remote_selected = self.sftp.remote_selected.saturating_sub(1);
                        } else {
                            self.sftp.remote_selected =
                                (self.sftp.remote_selected + 1).min(len - 1);
                        }
                    }
                }
            }
            ActiveTab::Tunnels => {
                let len = self.tunnels.entries(&self.hosts).len();
                if len > 0 {
                    if up {
                        self.tunnel_selected = self.tunnel_selected.saturating_sub(1);
                    } else {
                        self.tunnel_selected = (self.tunnel_selected + 1).min(len - 1);
                    }
                }
            }
            ActiveTab::Snippets => {
                if UiRects::contains(self.ui_rects.snippets_output, col, row) {
                    self.snippet_focus = SnippetFocus::Output;
                    if up {
                        self.snippet_output_scroll = self.snippet_output_scroll.saturating_sub(3);
                    } else {
                        self.snippet_output_scroll = self.snippet_output_scroll.saturating_add(3);
                    }
                } else {
                    self.snippet_focus = SnippetFocus::List;
                    let len = self.visible_snippet_indices().len();
                    if len > 0 {
                        if up {
                            self.snippet_selected = self.snippet_selected.saturating_sub(1);
                        } else {
                            self.snippet_selected = (self.snippet_selected + 1).min(len - 1);
                        }
                    }
                }
            }
        }
    }

    /// Text of the tabs, which are three columns apart.
    pub fn tab_labels(&self) -> [String; 4] {
        let syncing = if self.sync_is_active() { "⟳ " } else { "" };
        let files = match &self.sftp.remote_alias {
            Some(alias) if self.sftp.remote_client.is_some() => {
                format!(" [2] Files ({alias}) {syncing}")
            }
            _ => format!(" [2] Files {syncing}"),
        };
        let tunnels = match self.tunnels.active_count() {
            0 => " [3] Tunnels ".to_string(),
            count => format!(" [3] Tunnels ({count} active) "),
        };
        [
            " [1] Hosts ".to_string(),
            files,
            tunnels,
            " [4] Snippets ".to_string(),
        ]
    }

    pub(super) fn handle_mouse_left_click(&mut self, col: u16, row: u16, is_double: bool) {
        // 1. Header tab bar clicks (Ratatui `Tabs` adds 1-col padding on both sides + 1-col "│" divider)
        if UiRects::contains(self.ui_rects.header, col, row) {
            let rel_x = col.saturating_sub(self.ui_rects.header.x);
            let mut pos = 0u16;
            let [t0, t1, t2, t3] = self.tab_labels().map(|label| {
                let start = pos;
                let end = start + crate::ui::text::width(&label) as u16 + 2;
                pos = end + 1;
                (start, end)
            });

            if rel_x >= t0.0 && rel_x < t0.1 {
                self.active_tab = ActiveTab::Hosts;
                self.search_active = false;
            } else if rel_x >= t1.0 && rel_x < t1.1 {
                self.active_tab = ActiveTab::Sftp;
                self.search_active = false;
            } else if rel_x >= t2.0 && rel_x < t2.1 {
                self.active_tab = ActiveTab::Tunnels;
                self.search_active = false;
                self.clamp_selections();
            } else if rel_x >= t3.0 && rel_x < t3.1 {
                self.active_tab = ActiveTab::Snippets;
                self.search_active = false;
                if !self.marked_hosts.is_empty() {
                    self.snippet_scope = SnippetScope::MarkedHosts;
                }
                self.clamp_selections();
            }
            return;
        }

        match self.active_tab {
            ActiveTab::Hosts => {
                if let Some(rel_row) = UiRects::table_body_row(self.ui_rects.hosts_table, col, row)
                {
                    let visual_idx = self.ui_rects.hosts_scroll_offset + rel_row;
                    if let Some(Some(host_pos)) = self.ui_rects.hosts_row_map.get(visual_idx) {
                        self.host_selected = *host_pos;
                        self.search_active = false;
                        if is_double && let Some(host) = self.selected_host().cloned() {
                            self.launch_ssh_for_host(&host);
                        }
                    }
                }
            }
            ActiveTab::Sftp => {
                if UiRects::contains(self.ui_rects.sftp_local, col, row) {
                    self.sftp.active_pane = SftpPane::Local;
                    self.sftp.filter_active = false;
                    if let Some(rel_row) =
                        UiRects::table_body_row(self.ui_rects.sftp_local, col, row)
                    {
                        let idx = self.ui_rects.sftp_local_offset + rel_row;
                        if idx < self.sftp.visible_local_entries().len() {
                            self.sftp.local_selected = idx;
                            if is_double
                                && let Some(entry) = self.sftp.selected_local().cloned()
                                && entry.is_dir
                            {
                                if self.sftp.has_left_remote() {
                                    self.load_remote_dir_on(SftpPane::Local, entry.path);
                                } else {
                                    self.sftp.local_dir = PathBuf::from(&entry.path);
                                    self.sftp.local_filter.clear();
                                    self.sftp.local_marked.clear();
                                    self.sftp.local_selected = 0;
                                    if let Err(err) = self.sftp.refresh_local() {
                                        self.set_error(err.to_string());
                                    }
                                }
                            }
                        }
                    }
                } else if UiRects::contains(self.ui_rects.sftp_remote, col, row) {
                    self.sftp.active_pane = SftpPane::Remote;
                    self.sftp.filter_active = false;
                    if let Some(rel_row) =
                        UiRects::table_body_row(self.ui_rects.sftp_remote, col, row)
                    {
                        let idx = self.ui_rects.sftp_remote_offset + rel_row;
                        if idx < self.sftp.visible_remote_entries().len() {
                            self.sftp.remote_selected = idx;
                            if is_double
                                && let Some(entry) = self.sftp.selected_remote().cloned()
                                && entry.is_dir
                            {
                                if self.sftp.is_local_dual_pane() {
                                    self.sftp.right_local_dir = PathBuf::from(&entry.path);
                                    self.sftp.remote_filter.clear();
                                    self.sftp.remote_marked.clear();
                                    self.sftp.remote_selected = 0;
                                    if let Err(err) = self.sftp.refresh_right_local() {
                                        self.set_error(err.to_string());
                                    }
                                } else {
                                    self.load_remote_dir(entry.path);
                                }
                            }
                        }
                    }
                }
            }
            ActiveTab::Tunnels => {
                if let Some(rel_row) =
                    UiRects::table_body_row(self.ui_rects.tunnels_table, col, row)
                {
                    let idx = self.ui_rects.tunnels_offset + rel_row;
                    let entries = self.tunnels.entries(&self.hosts);
                    if idx < entries.len() {
                        self.tunnel_selected = idx;
                        if is_double {
                            let entry = &entries[idx];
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
                }
            }
            ActiveTab::Snippets => {
                if UiRects::contains(self.ui_rects.snippets_scope_bar, col, row) {
                    self.snippet_scope = self.snippet_scope.next(!self.marked_hosts.is_empty());
                    self.set_info(format!("Target scope: {}", self.snippet_scope.label()));
                } else if UiRects::contains(self.ui_rects.snippets_list, col, row) {
                    self.snippet_focus = SnippetFocus::List;
                    if let Some(rel_row) =
                        UiRects::table_body_row(self.ui_rects.snippets_list, col, row)
                    {
                        let idx = self.ui_rects.snippets_list_offset + rel_row;
                        if idx < self.visible_snippet_indices().len() {
                            self.snippet_selected = idx;
                            if is_double {
                                self.trigger_run_snippet();
                            }
                        }
                    }
                } else if UiRects::contains(self.ui_rects.snippets_output, col, row) {
                    self.snippet_focus = SnippetFocus::Output;
                }
            }
        }
    }
}
