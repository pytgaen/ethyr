use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::text_encoding::TextEncoding;

/// Maximum file size allowed in the built-in mini-editor (2 MiB).
pub const MAX_EDITOR_BYTES: usize = 2 * 1024 * 1024;
const MAX_UNDO_HISTORY: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorTarget {
    LocalFile(PathBuf),
    RemoteSftp {
        remote_path: String,
        host_alias: String,
        is_prod: bool,
    },
    SshConfig(PathBuf),
    EthyrConfig(PathBuf),
}

impl EditorTarget {
    pub fn is_prod(&self) -> bool {
        matches!(self, Self::RemoteSftp { is_prod: true, .. })
    }

    pub fn location_label(&self) -> String {
        match self {
            Self::LocalFile(p) => p.display().to_string(),
            Self::RemoteSftp {
                remote_path,
                host_alias,
                ..
            } => format!("{host_alias}:{remote_path}"),
            Self::SshConfig(p) => format!("SSH Config ({})", p.display()),
            Self::EthyrConfig(p) => format!("Ethyr Config ({})", p.display()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyntaxKind {
    SshConfig,
    Yaml,
    Toml,
    Json,
    Ini,
    Shell,
    Nginx,
    Plain,
}

impl SyntaxKind {
    pub fn detect(name: &str, target: &EditorTarget) -> Self {
        if matches!(target, EditorTarget::SshConfig(_)) {
            return Self::SshConfig;
        }
        if matches!(target, EditorTarget::EthyrConfig(_)) {
            return Self::Toml;
        }
        let lower = name.to_ascii_lowercase();
        if lower == "config" && target.location_label().contains(".ssh") {
            return Self::SshConfig;
        }
        Self::detect_for_path(name, &target.location_label())
    }

    pub fn detect_for_path(name: &str, path: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower == "config" && path.contains(".ssh") {
            return Self::SshConfig;
        }
        if lower == ".env" || lower.starts_with(".env.") || lower.ends_with(".env") {
            return Self::Ini;
        }
        if lower.ends_with("nginx.conf") || lower.contains("nginx") && lower.ends_with(".conf") {
            return Self::Nginx;
        }
        let ext = Path::new(&lower)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("");
        match ext {
            "yml" | "yaml" => Self::Yaml,
            "toml" => Self::Toml,
            "json" | "jsonc" => Self::Json,
            "ini" | "cfg" | "service" | "timer" | "socket" | "unit" | "env" => Self::Ini,
            "sh" | "bash" | "zsh" | "fish" | "bashrc" | "zshrc" | "profile" => Self::Shell,
            "conf" => Self::Nginx,
            _ => {
                if lower == "dockerfile" || lower.ends_with("rc") {
                    Self::Shell
                } else {
                    Self::Plain
                }
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::SshConfig => "SSH",
            Self::Yaml => "YAML",
            Self::Toml => "TOML",
            Self::Json => "JSON",
            Self::Ini => "INI",
            Self::Shell => "SH",
            Self::Nginx => "CONF",
            Self::Plain => "TEXT",
        }
    }

    pub fn comment_prefix(self) -> &'static str {
        match self {
            Self::Json => "//",
            _ => "#",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorBarMode {
    Normal,
    Search {
        query: String,
    },
    Replace {
        find: String,
        replace: String,
        focus_replace: bool,
    },
    GoToLine {
        value: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorCommand {
    None,
    Save,
    Close,
}

/// The file was changed by someone else since it was loaded, so the save was held back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditConflict {
    /// Content found instead of the baseline, `None` when the file is gone.
    pub found: Option<Vec<u8>>,
}

#[derive(Debug, Clone)]
struct UndoSnapshot {
    lines: Vec<String>,
    cursor_row: usize,
    cursor_col: usize,
}

/// Pure-Rust ergonomic non-modal mini-editor (`micro`-lite):
/// UTF-8 char cursor, selection + copy/cut/paste (with OSC 52 / system clipboard),
/// auto-indent, unindent, toggle-comment, move-line, search & replace, word-wrap,
/// undo/redo, go-to-line, and mouse click/drag selection.
#[derive(Debug, Clone)]
pub struct MiniEditor {
    pub title: String,
    pub target: EditorTarget,
    pub syntax: SyntaxKind,
    pub lines: Vec<String>,
    pub encoding: TextEncoding,
    pub use_crlf: bool,
    pub trailing_newline: bool,
    pub cursor_row: usize,
    pub cursor_col: usize,
    pub selection_anchor: Option<(usize, usize)>,
    pub scroll_row: usize,
    pub scroll_col: usize,
    pub word_wrap: bool,
    pub dirty: bool,
    pub saving: bool,
    pub confirm_close: bool,
    /// Content of the file when it was loaded or last saved, `None` when it did not exist.
    pub baseline: Option<Vec<u8>>,
    /// Set while the user must choose what to do with somebody else's change.
    pub conflict: Option<EditConflict>,
    pub mode: EditorBarMode,
    pub last_search: String,
    pub status_hint: Option<String>,
    pub clipboard: String,
    undo_stack: Vec<UndoSnapshot>,
    redo_stack: Vec<UndoSnapshot>,
}

/// Text of a file split into editor lines.
struct LoadedText {
    lines: Vec<String>,
    encoding: TextEncoding,
    use_crlf: bool,
    trailing_newline: bool,
}

impl LoadedText {
    fn parse(title: &str, bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_EDITOR_BYTES {
            return Err(format!(
                "File '{title}' is too large for built-in editor ({} bytes > 2 MiB) — press 'E' for external $EDITOR",
                bytes.len()
            ));
        }
        if is_likely_binary(bytes) {
            return Err(format!(
                "Binary file '{title}' cannot be edited in text editor — press 'v' for hex preview or 'E' for $EDITOR"
            ));
        }

        if TextEncoding::is_mixed(bytes) {
            return Err(format!(
                "File '{title}' mixes UTF-8 with another encoding, the built-in editor would damage it — press 'E' for external $EDITOR"
            ));
        }
        let (encoding, text) = TextEncoding::decode(bytes);
        // With mixed line endings, each `\r` stays in its line and is written back as it was.
        let newlines = text.matches('\n').count();
        let use_crlf = newlines > 0 && text.matches("\r\n").count() == newlines;
        let sep = if use_crlf { "\r\n" } else { "\n" };
        // A lone line ending is an empty first line, unlike an empty file.
        let ended = text.strip_suffix(sep).filter(|rest| !rest.is_empty());
        Ok(Self {
            lines: ended
                .unwrap_or(&text)
                .split(sep)
                .map(ToString::to_string)
                .collect(),
            encoding,
            use_crlf,
            trailing_newline: ended.is_some() || text.is_empty(),
        })
    }
}

impl MiniEditor {
    /// Construct a `MiniEditor` from raw file bytes, rejecting binary files or oversized files.
    pub fn from_bytes(title: String, target: EditorTarget, bytes: &[u8]) -> Result<Self, String> {
        let LoadedText {
            lines,
            encoding,
            use_crlf,
            trailing_newline,
        } = LoadedText::parse(&title, bytes)?;

        let syntax = SyntaxKind::detect(&title, &target);
        Ok(Self {
            title,
            target,
            syntax,
            lines,
            encoding,
            use_crlf,
            trailing_newline,
            cursor_row: 0,
            cursor_col: 0,
            selection_anchor: None,
            scroll_row: 0,
            scroll_col: 0,
            word_wrap: false,
            dirty: false,
            saving: false,
            confirm_close: false,
            baseline: Some(bytes.to_vec()),
            conflict: None,
            mode: EditorBarMode::Normal,
            last_search: String::new(),
            status_hint: None,
            clipboard: String::new(),
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    /// Reconstruct the file text preserving original line endings.
    pub fn content(&self) -> String {
        let sep = if self.use_crlf { "\r\n" } else { "\n" };
        let mut out = self.lines.join(sep);
        if self.trailing_newline && !out.is_empty() {
            out.push_str(sep);
        }
        out
    }

    /// What saving writes: the text in the encoding the file already has.
    pub fn content_bytes(&self) -> Result<Vec<u8>, String> {
        self.encoding.encode(&self.content()).map_err(|c| {
            format!(
                "this file is in {}, which has no '{c}': remove it to save",
                self.encoding.label()
            )
        })
    }

    /// Record that `data` is now what the file holds. Edits typed while the save was running
    /// stay unsaved.
    pub fn mark_saved(&mut self, data: Vec<u8>) {
        self.saving = false;
        self.dirty = self.content_bytes().as_ref() != Ok(&data);
        self.baseline = Some(data);
    }

    /// Hold the save back and ask the user what to do with the change made by someone else.
    pub fn enter_conflict(&mut self, found: Option<Vec<u8>>) {
        self.saving = false;
        self.confirm_close = false;
        self.mode = EditorBarMode::Normal;
        self.status_hint = None;
        self.conflict = Some(EditConflict { found });
    }

    /// Replace the text with `bytes`, the file's current content. Ctrl+Z brings the edits back.
    fn reload(&mut self, bytes: Vec<u8>) {
        let loaded = match LoadedText::parse(&self.title, &bytes) {
            Ok(loaded) => loaded,
            Err(err) => {
                self.status_hint = Some(err);
                return;
            }
        };
        self.push_undo();
        self.lines = loaded.lines;
        self.encoding = loaded.encoding;
        self.use_crlf = loaded.use_crlf;
        self.trailing_newline = loaded.trailing_newline;
        self.selection_anchor = None;
        self.clamp_cursor();
        self.baseline = Some(bytes);
        self.dirty = false;
        self.status_hint = Some("Reloaded (Ctrl+z brings your edits back)".to_string());
    }

    pub fn line_char_len(&self, row: usize) -> usize {
        self.lines.get(row).map(|l| l.chars().count()).unwrap_or(0)
    }

    /// Ordered `(start, end)` selection range if a non-empty selection is active.
    pub fn selection_range(&self) -> Option<((usize, usize), (usize, usize))> {
        let anchor = self.selection_anchor?;
        let cursor = (self.cursor_row, self.cursor_col);
        if anchor == cursor {
            None
        } else if anchor < cursor {
            Some((anchor, cursor))
        } else {
            Some((cursor, anchor))
        }
    }

    /// Extract currently selected text (if any).
    pub fn selected_text(&self) -> Option<String> {
        let ((sr, sc), (er, ec)) = self.selection_range()?;
        if sr == er {
            let line = &self.lines[sr];
            let s_b = char_to_byte_idx(line, sc);
            let e_b = char_to_byte_idx(line, ec);
            return Some(line[s_b..e_b].to_string());
        }
        let mut out = String::new();
        let first = &self.lines[sr];
        out.push_str(&first[char_to_byte_idx(first, sc)..]);
        for line in &self.lines[(sr + 1)..er] {
            out.push('\n');
            out.push_str(line);
        }
        out.push('\n');
        let last = &self.lines[er];
        out.push_str(&last[..char_to_byte_idx(last, ec)]);
        Some(out)
    }

    fn clamp_cursor(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.cursor_row = self.cursor_row.min(self.lines.len() - 1);
        let max_col = self.line_char_len(self.cursor_row);
        self.cursor_col = self.cursor_col.min(max_col);
    }

    /// Keep cursor inside the visible viewport (`view_height` rows × `view_width` cols).
    pub fn ensure_cursor_visible(&mut self, view_height: usize, view_width: usize) {
        if view_height > 0 {
            if self.cursor_row < self.scroll_row {
                self.scroll_row = self.cursor_row;
            } else if self.cursor_row >= self.scroll_row + view_height {
                self.scroll_row = self.cursor_row + 1 - view_height;
            }
        }
        if self.word_wrap {
            self.scroll_col = 0;
        } else if view_width > 0 {
            if self.cursor_col < self.scroll_col {
                self.scroll_col = self.cursor_col;
            } else if self.cursor_col >= self.scroll_col + view_width {
                self.scroll_col = self.cursor_col + 1 - view_width;
            }
        }
    }

    /// Place cursor directly from a logical `(row, col)` (used by mouse click / drag).
    pub fn set_cursor_from_mouse(&mut self, row: usize, col: usize, extend_selection: bool) {
        self.confirm_close = false;
        let target_row = row.min(self.lines.len().saturating_sub(1));
        let max_col = self.line_char_len(target_row);
        let target_col = col.min(max_col);
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some((self.cursor_row, self.cursor_col));
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor_row = target_row;
        self.cursor_col = target_col;
    }

    pub fn scroll_lines(&mut self, delta: isize) {
        let max_scroll = self.lines.len().saturating_sub(1);
        if delta < 0 {
            self.scroll_row = self.scroll_row.saturating_sub(delta.unsigned_abs());
        } else {
            self.scroll_row = (self.scroll_row + delta as usize).min(max_scroll);
        }
    }

    fn push_undo(&mut self) {
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(UndoSnapshot {
            lines: self.lines.clone(),
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        });
        self.redo_stack.clear();
    }

    fn undo(&mut self) {
        let Some(prev) = self.undo_stack.pop() else {
            self.status_hint = Some("Nothing to undo".to_string());
            return;
        };
        self.redo_stack.push(UndoSnapshot {
            lines: self.lines.clone(),
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        });
        self.lines = prev.lines;
        self.cursor_row = prev.cursor_row;
        self.cursor_col = prev.cursor_col;
        self.selection_anchor = None;
        self.dirty = true;
        self.clamp_cursor();
        self.status_hint = Some("Undo".to_string());
    }

    fn redo(&mut self) {
        let Some(next) = self.redo_stack.pop() else {
            self.status_hint = Some("Nothing to redo".to_string());
            return;
        };
        self.undo_stack.push(UndoSnapshot {
            lines: self.lines.clone(),
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        });
        self.lines = next.lines;
        self.cursor_row = next.cursor_row;
        self.cursor_col = next.cursor_col;
        self.selection_anchor = None;
        self.dirty = true;
        self.clamp_cursor();
        self.status_hint = Some("Redo".to_string());
    }

    pub fn handle_key(&mut self, key: KeyEvent, page_height: usize) -> EditorCommand {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        // The file changed behind the editor's back: no key may overwrite it by accident.
        if let Some(conflict) = self.conflict.take() {
            match (key.code, conflict.found) {
                (KeyCode::Esc, _) => {
                    self.status_hint = Some("Not saved".to_string());
                }
                (KeyCode::Char('o' | 'O'), found) if !ctrl && !alt => {
                    self.baseline = found;
                    return EditorCommand::Save;
                }
                (KeyCode::Char('r' | 'R'), Some(found)) if !ctrl && !alt => self.reload(found),
                (_, found) => self.conflict = Some(EditConflict { found }),
            }
            return EditorCommand::None;
        }

        // Save always works regardless of inline prompt state.
        if ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')) {
            if self.saving {
                return EditorCommand::None;
            }
            self.confirm_close = false;
            self.mode = EditorBarMode::Normal;
            return EditorCommand::Save;
        }

        // Unsaved-changes confirmation bar.
        if self.confirm_close {
            return match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => EditorCommand::Close,
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                    self.confirm_close = false;
                    self.status_hint = None;
                    EditorCommand::None
                }
                _ => EditorCommand::None,
            };
        }

        // Inline search / replace / go-to-line bars.
        match std::mem::replace(&mut self.mode, EditorBarMode::Normal) {
            EditorBarMode::Search { mut query } => {
                match key.code {
                    KeyCode::Esc => {
                        self.mode = EditorBarMode::Normal;
                    }
                    KeyCode::Enter => {
                        if !query.is_empty() {
                            self.last_search = query.clone();
                            self.find_next(&query, true);
                        }
                        self.mode = EditorBarMode::Search { query };
                    }
                    KeyCode::Backspace => {
                        query.pop();
                        self.last_search = query.clone();
                        if !query.is_empty() {
                            self.find_next(&query, false);
                        }
                        self.mode = EditorBarMode::Search { query };
                    }
                    KeyCode::Char(c) if !ctrl && !alt => {
                        query.push(c);
                        self.last_search = query.clone();
                        self.find_next(&query, false);
                        self.mode = EditorBarMode::Search { query };
                    }
                    _ => {
                        self.mode = EditorBarMode::Search { query };
                    }
                }
                return EditorCommand::None;
            }
            EditorBarMode::Replace {
                mut find,
                mut replace,
                mut focus_replace,
            } => {
                match key.code {
                    KeyCode::Esc => {
                        self.mode = EditorBarMode::Normal;
                    }
                    KeyCode::Tab | KeyCode::BackTab => {
                        focus_replace = !focus_replace;
                        self.mode = EditorBarMode::Replace {
                            find,
                            replace,
                            focus_replace,
                        };
                    }
                    KeyCode::Char('a') | KeyCode::Char('A') if ctrl || alt => {
                        let count = self.replace_all(&find, &replace);
                        self.last_search = find.clone();
                        self.status_hint = Some(format!("Replaced {count} occurrence(s)"));
                        self.mode = EditorBarMode::Normal;
                    }
                    KeyCode::Enter => {
                        if !focus_replace {
                            if !find.is_empty() {
                                self.last_search = find.clone();
                                self.find_next(&find, false);
                            }
                            focus_replace = true;
                        } else if !find.is_empty() {
                            self.last_search = find.clone();
                            self.replace_current_and_next(&find, &replace);
                        }
                        self.mode = EditorBarMode::Replace {
                            find,
                            replace,
                            focus_replace,
                        };
                    }
                    KeyCode::Backspace => {
                        if focus_replace {
                            replace.pop();
                        } else {
                            find.pop();
                            self.last_search = find.clone();
                        }
                        self.mode = EditorBarMode::Replace {
                            find,
                            replace,
                            focus_replace,
                        };
                    }
                    KeyCode::Char(c) if !ctrl && !alt => {
                        if focus_replace {
                            replace.push(c);
                        } else {
                            find.push(c);
                            self.last_search = find.clone();
                            self.find_next(&find, false);
                        }
                        self.mode = EditorBarMode::Replace {
                            find,
                            replace,
                            focus_replace,
                        };
                    }
                    _ => {
                        self.mode = EditorBarMode::Replace {
                            find,
                            replace,
                            focus_replace,
                        };
                    }
                }
                return EditorCommand::None;
            }
            EditorBarMode::GoToLine { mut value } => {
                match key.code {
                    KeyCode::Esc => {
                        self.mode = EditorBarMode::Normal;
                    }
                    KeyCode::Enter => {
                        if let Ok(line_num) = value.trim().parse::<usize>()
                            && line_num >= 1
                        {
                            self.selection_anchor = None;
                            self.cursor_row = (line_num - 1).min(self.lines.len() - 1);
                            self.cursor_col = 0;
                            self.status_hint = Some(format!("Line {}", self.cursor_row + 1));
                        }
                        self.mode = EditorBarMode::Normal;
                    }
                    KeyCode::Backspace => {
                        value.pop();
                        self.mode = EditorBarMode::GoToLine { value };
                    }
                    KeyCode::Char(c) if c.is_ascii_digit() => {
                        value.push(c);
                        self.mode = EditorBarMode::GoToLine { value };
                    }
                    _ => {
                        self.mode = EditorBarMode::GoToLine { value };
                    }
                }
                return EditorCommand::None;
            }
            EditorBarMode::Normal => {}
        }

        self.status_hint = None;

        // Alt shortcuts: move line up/down, toggle word-wrap
        if alt && !ctrl {
            match key.code {
                KeyCode::Up => {
                    self.move_lines_up();
                    return EditorCommand::None;
                }
                KeyCode::Down => {
                    self.move_lines_down();
                    return EditorCommand::None;
                }
                KeyCode::Char('z') | KeyCode::Char('Z') => {
                    self.word_wrap = !self.word_wrap;
                    if self.word_wrap {
                        self.scroll_col = 0;
                    }
                    self.status_hint = Some(if self.word_wrap {
                        "Word wrap: ON".to_string()
                    } else {
                        "Word wrap: OFF".to_string()
                    });
                    return EditorCommand::None;
                }
                _ => return EditorCommand::None,
            }
        }

        // Ctrl shortcuts
        if ctrl {
            match key.code {
                KeyCode::Char('q') | KeyCode::Char('Q') => {
                    return self.request_close();
                }
                KeyCode::Char('a') | KeyCode::Char('A') => {
                    self.select_all();
                    return EditorCommand::None;
                }
                KeyCode::Char('c') | KeyCode::Char('C') => {
                    self.copy_selection_or_line();
                    return EditorCommand::None;
                }
                KeyCode::Char('x') | KeyCode::Char('X') => {
                    self.cut_selection_or_line();
                    return EditorCommand::None;
                }
                KeyCode::Char('v') | KeyCode::Char('V') => {
                    self.paste_clipboard();
                    return EditorCommand::None;
                }
                KeyCode::Char('f') | KeyCode::Char('F') => {
                    let initial = self
                        .single_line_selection()
                        .unwrap_or_else(|| self.last_search.clone());
                    self.mode = EditorBarMode::Search { query: initial };
                    return EditorCommand::None;
                }
                KeyCode::Char('h') | KeyCode::Char('H') => {
                    let initial = self
                        .single_line_selection()
                        .unwrap_or_else(|| self.last_search.clone());
                    self.mode = EditorBarMode::Replace {
                        find: initial,
                        replace: String::new(),
                        focus_replace: false,
                    };
                    return EditorCommand::None;
                }
                KeyCode::Char('n') | KeyCode::Char('N') => {
                    let q = self.last_search.clone();
                    if !q.is_empty() {
                        self.find_next(&q, true);
                    }
                    return EditorCommand::None;
                }
                KeyCode::Char('g') | KeyCode::Char('G') => {
                    self.mode = EditorBarMode::GoToLine {
                        value: String::new(),
                    };
                    return EditorCommand::None;
                }
                KeyCode::Char('z') | KeyCode::Char('Z') => {
                    self.undo();
                    return EditorCommand::None;
                }
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.redo();
                    return EditorCommand::None;
                }
                KeyCode::Char('k') | KeyCode::Char('K') => {
                    self.delete_current_line();
                    return EditorCommand::None;
                }
                KeyCode::Char('d') | KeyCode::Char('D') => {
                    self.duplicate_current_line();
                    return EditorCommand::None;
                }
                // Terminals emit `Ctrl+/` as either `Char('/')` or `Char('_')` with CONTROL.
                KeyCode::Char('/') | KeyCode::Char('_') => {
                    self.toggle_comment();
                    return EditorCommand::None;
                }
                KeyCode::Left => {
                    self.begin_or_clear_selection(shift);
                    self.move_word_left();
                    return EditorCommand::None;
                }
                KeyCode::Right => {
                    self.begin_or_clear_selection(shift);
                    self.move_word_right();
                    return EditorCommand::None;
                }
                KeyCode::Home => {
                    self.begin_or_clear_selection(shift);
                    self.cursor_row = 0;
                    self.cursor_col = 0;
                    return EditorCommand::None;
                }
                KeyCode::End => {
                    self.begin_or_clear_selection(shift);
                    self.cursor_row = self.lines.len().saturating_sub(1);
                    self.cursor_col = self.line_char_len(self.cursor_row);
                    return EditorCommand::None;
                }
                _ => return EditorCommand::None,
            }
        }

        match key.code {
            KeyCode::Esc => {
                if self.selection_anchor.is_some() {
                    self.selection_anchor = None;
                    return EditorCommand::None;
                }
                return self.request_close();
            }
            KeyCode::F(3) => {
                let q = self.last_search.clone();
                if !q.is_empty() {
                    self.find_next(&q, true);
                }
            }
            KeyCode::Left => {
                self.begin_or_clear_selection(shift);
                if self.cursor_col > 0 {
                    self.cursor_col -= 1;
                } else if self.cursor_row > 0 {
                    self.cursor_row -= 1;
                    self.cursor_col = self.line_char_len(self.cursor_row);
                }
            }
            KeyCode::Right => {
                self.begin_or_clear_selection(shift);
                let len = self.line_char_len(self.cursor_row);
                if self.cursor_col < len {
                    self.cursor_col += 1;
                } else if self.cursor_row + 1 < self.lines.len() {
                    self.cursor_row += 1;
                    self.cursor_col = 0;
                }
            }
            KeyCode::Up => {
                self.begin_or_clear_selection(shift);
                if self.cursor_row > 0 {
                    self.cursor_row -= 1;
                    self.clamp_cursor();
                }
            }
            KeyCode::Down => {
                self.begin_or_clear_selection(shift);
                if self.cursor_row + 1 < self.lines.len() {
                    self.cursor_row += 1;
                    self.clamp_cursor();
                }
            }
            KeyCode::Home => {
                self.begin_or_clear_selection(shift);
                let first_non_ws = self.lines[self.cursor_row]
                    .chars()
                    .take_while(|c| c.is_whitespace())
                    .count();
                if self.cursor_col == first_non_ws {
                    self.cursor_col = 0;
                } else {
                    self.cursor_col = first_non_ws;
                }
            }
            KeyCode::End => {
                self.begin_or_clear_selection(shift);
                self.cursor_col = self.line_char_len(self.cursor_row);
            }
            KeyCode::PageUp => {
                self.begin_or_clear_selection(shift);
                let jump = page_height.max(1);
                self.cursor_row = self.cursor_row.saturating_sub(jump);
                self.scroll_row = self.scroll_row.saturating_sub(jump);
                self.clamp_cursor();
            }
            KeyCode::PageDown => {
                self.begin_or_clear_selection(shift);
                let jump = page_height.max(1);
                let max_row = self.lines.len().saturating_sub(1);
                self.cursor_row = (self.cursor_row + jump).min(max_row);
                self.scroll_row = (self.scroll_row + jump).min(max_row);
                self.clamp_cursor();
            }
            KeyCode::Enter => self.insert_newline_auto_indent(),
            KeyCode::Tab => {
                if self.selection_range().is_some() {
                    self.indent_selected_lines();
                } else {
                    self.insert_str("    ");
                }
            }
            KeyCode::BackTab => self.unindent_lines(),
            KeyCode::Backspace => self.backspace(),
            KeyCode::Delete => self.delete_char(),
            KeyCode::Char(c) => self.insert_char(c),
            _ => {}
        }

        EditorCommand::None
    }

    fn begin_or_clear_selection(&mut self, shift: bool) {
        if shift {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some((self.cursor_row, self.cursor_col));
            }
        } else {
            self.selection_anchor = None;
        }
    }

    fn single_line_selection(&self) -> Option<String> {
        let ((sr, _), (er, _)) = self.selection_range()?;
        if sr == er { self.selected_text() } else { None }
    }

    fn selected_line_bounds(&self) -> (usize, usize) {
        if let Some(((sr, _), (er, ec))) = self.selection_range() {
            let end_row = if er > sr && ec == 0 { er - 1 } else { er };
            (sr, end_row)
        } else {
            (self.cursor_row, self.cursor_row)
        }
    }

    fn select_all(&mut self) {
        self.selection_anchor = Some((0, 0));
        self.cursor_row = self.lines.len().saturating_sub(1);
        self.cursor_col = self.line_char_len(self.cursor_row);
        self.status_hint = Some("Selected all".to_string());
    }

    /// Delete active selection without pushing a separate undo snapshot (caller pushes undo).
    fn delete_selection_raw(&mut self) -> bool {
        let Some(((sr, sc), (er, ec))) = self.selection_range() else {
            self.selection_anchor = None;
            return false;
        };
        if sr == er {
            let line = &mut self.lines[sr];
            let s_b = char_to_byte_idx(line, sc);
            let e_b = char_to_byte_idx(line, ec);
            line.replace_range(s_b..e_b, "");
        } else {
            let prefix_end = char_to_byte_idx(&self.lines[sr], sc);
            let suffix_start = char_to_byte_idx(&self.lines[er], ec);
            let suffix = self.lines[er][suffix_start..].to_string();
            self.lines[sr].truncate(prefix_end);
            self.lines[sr].push_str(&suffix);
            self.lines.drain((sr + 1)..=er);
        }
        self.cursor_row = sr;
        self.cursor_col = sc;
        self.selection_anchor = None;
        true
    }

    fn copy_selection_or_line(&mut self) {
        let (text, label) = if let Some(sel) = self.selected_text() {
            let len = sel.chars().count();
            (sel, format!("Copied {len} char(s)"))
        } else {
            let line = format!("{}\n", self.lines[self.cursor_row]);
            (line, "Copied line".to_string())
        };
        self.clipboard = text.clone();
        write_system_clipboard(&text);
        self.status_hint = Some(label);
    }

    fn cut_selection_or_line(&mut self) {
        if let Some(sel) = self.selected_text() {
            self.push_undo();
            self.clipboard = sel.clone();
            write_system_clipboard(&sel);
            self.delete_selection_raw();
            self.dirty = true;
            self.status_hint = Some("Cut selection".to_string());
        } else {
            let line = format!("{}\n", self.lines[self.cursor_row]);
            self.clipboard = line.clone();
            write_system_clipboard(&line);
            self.delete_current_line();
            self.status_hint = Some("Cut line".to_string());
        }
    }

    fn paste_clipboard(&mut self) {
        let text = if !self.clipboard.is_empty() {
            self.clipboard.clone()
        } else {
            read_system_clipboard().unwrap_or_default()
        };
        if text.is_empty() {
            self.status_hint = Some("Clipboard empty".to_string());
            return;
        }
        self.insert_multiline_text(&text);
        self.status_hint = Some("Pasted".to_string());
    }

    /// Insert arbitrary (possibly multi-line) text at the cursor, replacing any active selection.
    pub fn insert_multiline_text(&mut self, text: &str) {
        self.push_undo();
        self.delete_selection_raw();
        let normalized = text.replace("\r\n", "\n");
        let parts: Vec<&str> = normalized.split('\n').collect();
        if parts.len() == 1 {
            let b = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col);
            self.lines[self.cursor_row].insert_str(b, parts[0]);
            self.cursor_col += parts[0].chars().count();
        } else {
            let b = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col);
            let tail = self.lines[self.cursor_row].split_off(b);
            self.lines[self.cursor_row].push_str(parts[0]);
            let mut insert_at = self.cursor_row + 1;
            for mid in &parts[1..parts.len() - 1] {
                self.lines.insert(insert_at, (*mid).to_string());
                insert_at += 1;
            }
            let last_part = parts[parts.len() - 1];
            let final_line = format!("{last_part}{tail}");
            self.lines.insert(insert_at, final_line);
            self.cursor_row = insert_at;
            self.cursor_col = last_part.chars().count();
        }
        self.dirty = true;
    }

    fn request_close(&mut self) -> EditorCommand {
        if self.dirty {
            self.confirm_close = true;
            EditorCommand::None
        } else {
            EditorCommand::Close
        }
    }

    fn insert_char(&mut self, c: char) {
        self.push_undo();
        self.delete_selection_raw();
        let byte_idx = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col);
        self.lines[self.cursor_row].insert(byte_idx, c);
        self.cursor_col += 1;
        self.dirty = true;
    }

    fn insert_str(&mut self, s: &str) {
        self.push_undo();
        self.delete_selection_raw();
        let byte_idx = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col);
        self.lines[self.cursor_row].insert_str(byte_idx, s);
        self.cursor_col += s.chars().count();
        self.dirty = true;
    }

    fn insert_newline_auto_indent(&mut self) {
        self.push_undo();
        self.delete_selection_raw();
        let byte_idx = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col);
        let indent: String = self.lines[self.cursor_row]
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .take(self.cursor_col)
            .collect();
        let tail = self.lines[self.cursor_row].split_off(byte_idx);
        let indent_chars = indent.chars().count();
        let new_line = format!("{indent}{tail}");
        self.cursor_row += 1;
        self.lines.insert(self.cursor_row, new_line);
        self.cursor_col = indent_chars;
        self.dirty = true;
    }

    fn indent_selected_lines(&mut self) {
        let (start, end) = self.selected_line_bounds();
        self.push_undo();
        for line in &mut self.lines[start..=end] {
            line.insert_str(0, "    ");
        }
        if let Some((ar, ac)) = self.selection_anchor
            && ar >= start
            && ar <= end
        {
            self.selection_anchor = Some((ar, ac + 4));
        }
        if self.cursor_row >= start && self.cursor_row <= end {
            self.cursor_col += 4;
        }
        self.dirty = true;
    }

    fn unindent_lines(&mut self) {
        let (start, end) = self.selected_line_bounds();
        let mut any_changed = false;
        self.push_undo();
        for row in start..=end {
            let line = &mut self.lines[row];
            let removed = if line.starts_with('\t') {
                line.remove(0);
                1
            } else {
                let spaces = line.chars().take(4).take_while(|&c| c == ' ').count();
                if spaces > 0 {
                    line.drain(..spaces);
                }
                spaces
            };
            if removed > 0 {
                any_changed = true;
                if row == self.cursor_row {
                    self.cursor_col = self.cursor_col.saturating_sub(removed);
                }
                if let Some((ar, ac)) = self.selection_anchor
                    && ar == row
                {
                    self.selection_anchor = Some((ar, ac.saturating_sub(removed)));
                }
            }
        }
        if any_changed {
            self.dirty = true;
        } else {
            self.undo_stack.pop();
        }
    }

    fn toggle_comment(&mut self) {
        let prefix = self.syntax.comment_prefix();
        let prefix_with_space = format!("{prefix} ");
        let (start, end) = self.selected_line_bounds();

        let all_commented = (start..=end)
            .filter(|&r| !self.lines[r].trim().is_empty())
            .all(|r| self.lines[r].trim_start().starts_with(prefix));

        self.push_undo();
        for row in start..=end {
            let line = &mut self.lines[row];
            if line.trim().is_empty() {
                continue;
            }
            let indent_bytes = line
                .char_indices()
                .find(|(_, c)| !c.is_whitespace())
                .map(|(i, _)| i)
                .unwrap_or(0);
            if all_commented {
                if line[indent_bytes..].starts_with(&prefix_with_space) {
                    line.replace_range(indent_bytes..indent_bytes + prefix_with_space.len(), "");
                    if row == self.cursor_row {
                        self.cursor_col = self
                            .cursor_col
                            .saturating_sub(prefix_with_space.chars().count());
                    }
                } else if line[indent_bytes..].starts_with(prefix) {
                    line.replace_range(indent_bytes..indent_bytes + prefix.len(), "");
                    if row == self.cursor_row {
                        self.cursor_col = self.cursor_col.saturating_sub(prefix.chars().count());
                    }
                }
            } else {
                line.insert_str(indent_bytes, &prefix_with_space);
                if row == self.cursor_row {
                    self.cursor_col += prefix_with_space.chars().count();
                }
            }
        }
        self.dirty = true;
        self.clamp_cursor();
    }

    fn move_lines_up(&mut self) {
        let (start, end) = self.selected_line_bounds();
        if start == 0 {
            return;
        }
        self.push_undo();
        let above = self.lines.remove(start - 1);
        self.lines.insert(end, above);
        self.cursor_row -= 1;
        if let Some((ar, ac)) = self.selection_anchor {
            self.selection_anchor = Some((ar.saturating_sub(1), ac));
        }
        self.dirty = true;
    }

    fn move_lines_down(&mut self) {
        let (start, end) = self.selected_line_bounds();
        if end + 1 >= self.lines.len() {
            return;
        }
        self.push_undo();
        let below = self.lines.remove(end + 1);
        self.lines.insert(start, below);
        self.cursor_row += 1;
        if let Some((ar, ac)) = self.selection_anchor {
            self.selection_anchor = Some(((ar + 1).min(self.lines.len() - 1), ac));
        }
        self.dirty = true;
    }

    fn backspace(&mut self) {
        if self.selection_range().is_some() {
            self.push_undo();
            self.delete_selection_raw();
            self.dirty = true;
            return;
        }
        if self.cursor_col > 0 {
            self.push_undo();
            let start = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col - 1);
            let end = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col);
            self.lines[self.cursor_row].replace_range(start..end, "");
            self.cursor_col -= 1;
            self.dirty = true;
        } else if self.cursor_row > 0 {
            self.push_undo();
            let cur = self.lines.remove(self.cursor_row);
            self.cursor_row -= 1;
            let prev_len = self.line_char_len(self.cursor_row);
            self.lines[self.cursor_row].push_str(&cur);
            self.cursor_col = prev_len;
            self.dirty = true;
        }
    }

    fn delete_char(&mut self) {
        if self.selection_range().is_some() {
            self.push_undo();
            self.delete_selection_raw();
            self.dirty = true;
            return;
        }
        let len = self.line_char_len(self.cursor_row);
        if self.cursor_col < len {
            self.push_undo();
            let start = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col);
            let end = char_to_byte_idx(&self.lines[self.cursor_row], self.cursor_col + 1);
            self.lines[self.cursor_row].replace_range(start..end, "");
            self.dirty = true;
        } else if self.cursor_row + 1 < self.lines.len() {
            self.push_undo();
            let next = self.lines.remove(self.cursor_row + 1);
            self.lines[self.cursor_row].push_str(&next);
            self.dirty = true;
        }
    }

    fn delete_current_line(&mut self) {
        self.push_undo();
        self.selection_anchor = None;
        if self.lines.len() == 1 {
            self.lines[0].clear();
            self.cursor_col = 0;
        } else {
            self.lines.remove(self.cursor_row);
            self.clamp_cursor();
        }
        self.dirty = true;
        self.status_hint = Some("Deleted line".to_string());
    }

    fn duplicate_current_line(&mut self) {
        self.push_undo();
        self.selection_anchor = None;
        let copy = self.lines[self.cursor_row].clone();
        self.cursor_row += 1;
        self.lines.insert(self.cursor_row, copy);
        self.dirty = true;
        self.status_hint = Some("Duplicated line".to_string());
    }

    fn move_word_left(&mut self) {
        if self.cursor_col == 0 {
            if self.cursor_row > 0 {
                self.cursor_row -= 1;
                self.cursor_col = self.line_char_len(self.cursor_row);
            }
            return;
        }
        let chars: Vec<char> = self.lines[self.cursor_row].chars().collect();
        let mut c = self.cursor_col.min(chars.len());
        while c > 0 && !is_word_char(chars[c - 1]) {
            c -= 1;
        }
        while c > 0 && is_word_char(chars[c - 1]) {
            c -= 1;
        }
        self.cursor_col = c;
    }

    fn move_word_right(&mut self) {
        let chars: Vec<char> = self.lines[self.cursor_row].chars().collect();
        if self.cursor_col >= chars.len() {
            if self.cursor_row + 1 < self.lines.len() {
                self.cursor_row += 1;
                self.cursor_col = 0;
            }
            return;
        }
        let mut c = self.cursor_col;
        while c < chars.len() && is_word_char(chars[c]) {
            c += 1;
        }
        while c < chars.len() && !is_word_char(chars[c]) {
            c += 1;
        }
        self.cursor_col = c;
    }

    /// Case-insensitive forward search wrapping around the buffer.
    pub fn find_next(&mut self, query: &str, advance_past_cursor: bool) -> bool {
        let needle = query.to_lowercase();
        if needle.is_empty() || self.lines.is_empty() {
            return false;
        }
        let n = self.lines.len();
        let start_row = self.cursor_row;
        let start_col = if advance_past_cursor {
            self.cursor_col + 1
        } else {
            self.cursor_col
        };

        for offset in 0..=n {
            let row = (start_row + offset) % n;
            let line_lower = self.lines[row].to_lowercase();
            let min_char = if offset == 0 { start_col } else { 0 };
            let start_byte = char_to_byte_idx(&line_lower, min_char);
            if let Some(rel_byte) = line_lower[start_byte..].find(&needle) {
                let match_byte = start_byte + rel_byte;
                let char_col = line_lower[..match_byte].chars().count();
                self.selection_anchor = None;
                self.cursor_row = row;
                self.cursor_col = char_col;
                self.status_hint = Some(format!("Match at Ln {}, Col {}", row + 1, char_col + 1));
                return true;
            }
        }
        self.status_hint = Some(format!("Not found: '{query}'"));
        false
    }

    /// Replace the match at cursor (or jump to first match) and advance to the next occurrence.
    pub fn replace_current_and_next(&mut self, find: &str, replace: &str) -> bool {
        if find.is_empty() {
            return false;
        }
        let needle = find.to_lowercase();
        let find_chars = find.chars().count();

        let line = &self.lines[self.cursor_row];
        let cur_byte = char_to_byte_idx(line, self.cursor_col);
        let at_match = line[cur_byte..]
            .chars()
            .take(find_chars)
            .collect::<String>()
            .to_lowercase()
            == needle;

        if !at_match && !self.find_next(find, false) {
            return false;
        }

        self.push_undo();
        let line = &mut self.lines[self.cursor_row];
        let s_b = char_to_byte_idx(line, self.cursor_col);
        let e_b = char_to_byte_idx(line, self.cursor_col + find_chars);
        line.replace_range(s_b..e_b, replace);
        self.cursor_col += replace.chars().count();
        self.selection_anchor = None;
        self.dirty = true;

        if !self.find_next(find, false) {
            self.status_hint = Some("Replaced (no more matches)".to_string());
        }
        true
    }

    /// Replace every case-insensitive occurrence of `find` with `replace` in a single Undo step.
    pub fn replace_all(&mut self, find: &str, replace: &str) -> usize {
        if find.is_empty() {
            return 0;
        }
        let needle = find.to_lowercase();
        let find_chars = find.chars().count();
        let mut total = 0usize;
        let mut new_lines = Vec::with_capacity(self.lines.len());

        for line in &self.lines {
            let mut out = String::with_capacity(line.len());
            let mut cursor_char = 0usize;
            let total_chars = line.chars().count();
            while cursor_char < total_chars {
                let s_b = char_to_byte_idx(line, cursor_char);
                let rest_lower = line[s_b..].to_lowercase();
                if let Some(rel_b) = rest_lower.find(&needle) {
                    let match_offset_chars = rest_lower[..rel_b].chars().count();
                    let match_start_char = cursor_char + match_offset_chars;
                    let match_start_b = char_to_byte_idx(line, match_start_char);
                    let match_end_b = char_to_byte_idx(line, match_start_char + find_chars);
                    out.push_str(&line[s_b..match_start_b]);
                    out.push_str(replace);
                    cursor_char = match_start_char + find_chars;
                    total += 1;
                    if match_end_b == match_start_b {
                        break;
                    }
                } else {
                    out.push_str(&line[s_b..]);
                    break;
                }
            }
            new_lines.push(out);
        }

        if total > 0 {
            self.push_undo();
            self.lines = new_lines;
            self.selection_anchor = None;
            self.clamp_cursor();
            self.dirty = true;
        }
        total
    }
}

pub fn char_to_byte_idx(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

fn is_likely_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|&b| b == 0)
}

/// Best-effort write to the terminal/OS clipboard via OSC 52 (works over SSH & tmux!)
/// plus native clipboard command fallback when available locally.
#[cfg(not(test))]
pub fn write_system_clipboard(text: &str) {
    use std::io::{IsTerminal, Write};
    if std::io::stdout().is_terminal() {
        let encoded = base64_encode(text.as_bytes());
        let mut stdout = std::io::stdout();
        let _ = write!(stdout, "\x1b]52;c;{encoded}\x07");
        let _ = stdout.flush();
    }
    if std::env::var_os("SSH_CONNECTION").is_none() {
        use std::process::{Command, Stdio};
        let candidates: &[(&str, &[&str])] = if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            &[("wl-copy", &[])]
        } else {
            &[
                ("pbcopy", &[]),
                ("xclip", &["-in", "-selection", "clipboard"]),
                ("xsel", &["--clipboard", "--input"]),
            ]
        };
        for (bin, args) in candidates {
            if let Ok(mut child) = Command::new(bin)
                .args(*args)
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                if let Some(mut stdin) = child.stdin.take() {
                    let _ = stdin.write_all(text.as_bytes());
                }
                let _ = child.wait();
                break;
            }
        }
    }
}

#[cfg(test)]
pub fn write_system_clipboard(_text: &str) {}

/// Best-effort read from OS clipboard (`wl-paste`, `xclip`, `pbpaste`).
#[cfg(not(test))]
fn read_system_clipboard() -> Option<String> {
    use std::process::Command;
    for (bin, args) in [
        ("wl-paste", &["--no-newline"][..]),
        ("xclip", &["-o", "-selection", "clipboard"][..]),
        ("xsel", &["--clipboard", "--output"][..]),
        ("pbpaste", &[][..]),
    ] {
        if let Ok(out) = Command::new(bin).args(args).output()
            && out.status.success()
        {
            let s = String::from_utf8_lossy(&out.stdout).to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

#[cfg(test)]
fn read_system_clipboard() -> Option<String> {
    None
}

#[cfg(not(test))]
fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn mk_ctrl(c: char) -> KeyEvent {
        KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
    }

    fn mk_shift(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::SHIFT)
    }

    fn mk_alt(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::ALT)
    }

    #[test]
    fn handles_unicode_editing_auto_indent_and_undo_redo() {
        let mut ed = MiniEditor::from_bytes(
            "config.yaml".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/config.yaml")),
            "server:\n    host: café\n".as_bytes(),
        )
        .unwrap();
        assert_eq!(ed.syntax, SyntaxKind::Yaml);
        assert!(!ed.dirty);

        // Move to end of line 2 ("    host: café") and press Enter -> auto-indents 4 spaces
        ed.handle_key(mk_key(KeyCode::Down), 20);
        ed.handle_key(mk_key(KeyCode::End), 20);
        ed.handle_key(mk_key(KeyCode::Enter), 20);
        assert_eq!(ed.cursor_row, 2);
        assert_eq!(ed.cursor_col, 4);

        // Type "port: 8080"
        for c in "port: 8080".chars() {
            ed.handle_key(mk_key(KeyCode::Char(c)), 20);
        }
        assert_eq!(ed.lines[2], "    port: 8080");
        assert!(ed.dirty);

        // Undo / redo works cleanly
        ed.handle_key(mk_ctrl('z'), 20);
        assert_eq!(ed.lines[2], "    port: 808");
        ed.handle_key(mk_ctrl('y'), 20);
        assert_eq!(ed.lines[2], "    port: 8080");

        // Unsaved close asks confirmation before closing
        assert_eq!(ed.handle_key(mk_key(KeyCode::Esc), 20), EditorCommand::None);
        assert!(ed.confirm_close);
        assert_eq!(
            ed.handle_key(mk_key(KeyCode::Char('y')), 20),
            EditorCommand::Close
        );
    }

    #[test]
    fn search_wraps_and_go_to_line_jumps() {
        let mut ed = MiniEditor::from_bytes(
            "ssh_config".into(),
            EditorTarget::SshConfig(PathBuf::from("/tmp/config")),
            b"Host alpha\n    HostName 10.0.0.1\nHost beta\n    HostName 10.0.0.2\n",
        )
        .unwrap();
        assert_eq!(ed.syntax, SyntaxKind::SshConfig);

        assert!(ed.find_next("hostname", false));
        assert_eq!(ed.cursor_row, 1);
        assert!(ed.find_next("hostname", true));
        assert_eq!(ed.cursor_row, 3);
        // Wraps back to line 1
        assert!(ed.find_next("hostname", true));
        assert_eq!(ed.cursor_row, 1);

        // Go-to-line 3
        ed.handle_key(mk_ctrl('g'), 20);
        ed.handle_key(mk_key(KeyCode::Char('3')), 20);
        ed.handle_key(mk_key(KeyCode::Enter), 20);
        assert_eq!(ed.cursor_row, 2);
    }

    #[test]
    fn selection_copy_cut_paste_and_replace_all_work_cleanly() {
        let mut ed = MiniEditor::from_bytes(
            "app.env".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/app.env")),
            b"FOO=bar\nBAZ=bar\n",
        )
        .unwrap();

        // Select "FOO" with Shift+Right x3 and copy
        for _ in 0..3 {
            ed.handle_key(mk_shift(KeyCode::Right), 20);
        }
        assert_eq!(ed.selected_text().as_deref(), Some("FOO"));
        ed.handle_key(mk_ctrl('c'), 20);
        assert_eq!(ed.clipboard, "FOO");

        // Cut selection -> line becomes "=bar"
        ed.handle_key(mk_ctrl('x'), 20);
        assert_eq!(ed.lines[0], "=bar");

        // Paste it back -> "FOO=bar"
        ed.handle_key(mk_ctrl('v'), 20);
        assert_eq!(ed.lines[0], "FOO=bar");

        // Replace All "bar" -> "qux" in one atomic Undo step
        let count = ed.replace_all("bar", "qux");
        assert_eq!(count, 2);
        assert_eq!(ed.lines, vec!["FOO=qux", "BAZ=qux"]);
        ed.handle_key(mk_ctrl('z'), 20);
        assert_eq!(ed.lines, vec!["FOO=bar", "BAZ=bar"]);
    }

    #[test]
    fn toggle_comment_move_line_unindent_and_word_wrap() {
        let mut ed = MiniEditor::from_bytes(
            "service.yaml".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/service.yaml")),
            b"    first: 1\n    second: 2\n",
        )
        .unwrap();

        // Toggle comment on line 0
        ed.handle_key(mk_ctrl('/'), 20);
        assert_eq!(ed.lines[0], "    # first: 1");
        ed.handle_key(mk_ctrl('/'), 20);
        assert_eq!(ed.lines[0], "    first: 1");

        // Move line 0 down -> swaps with line 1
        ed.handle_key(mk_alt(KeyCode::Down), 20);
        assert_eq!(ed.lines, vec!["    second: 2", "    first: 1"]);
        assert_eq!(ed.cursor_row, 1);

        // Unindent line 1 (Shift+Tab / BackTab)
        ed.handle_key(mk_key(KeyCode::BackTab), 20);
        assert_eq!(ed.lines[1], "first: 1");

        // Toggle word-wrap with Alt+z
        assert!(!ed.word_wrap);
        ed.handle_key(mk_alt(KeyCode::Char('z')), 20);
        assert!(ed.word_wrap);
    }

    #[test]
    fn rejects_binary_and_oversized_files() {
        let bin = MiniEditor::from_bytes(
            "app.bin".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/app.bin")),
            b"\x7fELF\x00\x01\x02",
        );
        assert!(bin.is_err());

        let huge = vec![b'a'; MAX_EDITOR_BYTES + 1];
        let res = MiniEditor::from_bytes(
            "huge.log".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/huge.log")),
            &huge,
        );
        assert!(res.is_err());
    }

    #[test]
    fn a_conflict_waits_for_an_explicit_choice() {
        let open = || {
            let mut ed = MiniEditor::from_bytes(
                "app.conf".into(),
                EditorTarget::LocalFile(PathBuf::from("/tmp/app.conf")),
                b"port=1\n",
            )
            .unwrap();
            ed.handle_key(mk_key(KeyCode::Char('#')), 20);
            ed.enter_conflict(Some(b"port=2\n".to_vec()));
            ed
        };

        // Saving again or typing must not go through.
        let mut ed = open();
        for key in [
            mk_ctrl('s'),
            mk_key(KeyCode::Char('x')),
            mk_key(KeyCode::Enter),
        ] {
            assert!(matches!(ed.handle_key(key, 20), EditorCommand::None));
            assert!(ed.conflict.is_some());
        }
        assert_eq!(ed.content(), "#port=1\n");
        ed.handle_key(mk_key(KeyCode::Esc), 20);
        assert!(ed.conflict.is_none() && ed.dirty);
        assert_eq!(ed.baseline.as_deref(), Some(&b"port=1\n"[..]));

        // Overwriting is only valid against the version that was shown.
        let mut ed = open();
        assert!(matches!(
            ed.handle_key(mk_key(KeyCode::Char('o')), 20),
            EditorCommand::Save
        ));
        assert_eq!(ed.baseline.as_deref(), Some(&b"port=2\n"[..]));
        assert_eq!(ed.content(), "#port=1\n");

        // Loading their version keeps mine one undo away.
        let mut ed = open();
        ed.handle_key(mk_key(KeyCode::Char('r')), 20);
        assert_eq!(ed.content(), "port=2\n");
        assert!(!ed.dirty);
        ed.handle_key(mk_ctrl('z'), 20);
        assert_eq!(ed.content(), "#port=1\n");
        assert!(ed.dirty);
    }

    fn load(bytes: &[u8]) -> Result<MiniEditor, String> {
        let target = EditorTarget::LocalFile(PathBuf::from("/tmp/f.conf"));
        MiniEditor::from_bytes("f.conf".into(), target, bytes)
    }

    #[test]
    fn saving_without_editing_gives_back_the_same_bytes() {
        let all_high: Vec<u8> = (0x80..=0xff).collect();
        let files: [&[u8]; 14] = [
            b"",
            b"\n",
            b"\r\n",
            b"\n\n",
            b"a",
            b"a\n",
            b"a\n\n\n",
            b"a\r\nb\r\n",
            b"a\r\nb\r\n\r\n",
            b"mixed\r\nendings\n",
            b"old mac\rfile\r",
            "\u{feff}caf\u{e9} \u{2192} \u{65e5}\u{672c}\n".as_bytes(),
            b"# r\xe9seau \x80 50\xa0000 \x93x\x94\r\nport = 1\r\n",
            &all_high,
        ];
        for bytes in files {
            let ed = load(bytes).unwrap();
            assert_eq!(ed.content_bytes().unwrap(), bytes, "{:?}", ed.lines);
        }
    }

    #[test]
    fn a_windows_1252_file_stays_in_its_encoding() {
        let mut ed = load(b"# r\xe9seau\nport = 1\n").unwrap();
        assert_eq!(ed.encoding, TextEncoding::Windows1252);
        assert_eq!(ed.lines[0], "# réseau");
        for c in "é€".chars() {
            ed.handle_key(mk_key(KeyCode::Char(c)), 20);
        }
        assert_eq!(
            ed.content_bytes().unwrap(),
            b"\xe9\x80# r\xe9seau\nport = 1\n"
        );
        // Not representable: refused rather than replaced by '?'.
        ed.handle_key(mk_key(KeyCode::Char('→')), 20);
        assert!(ed.content_bytes().unwrap_err().contains('→'));

        let err = load(b"caf\xc3\xa9 and caf\xe9\n").unwrap_err();
        assert!(err.contains("mixes UTF-8"), "{err}");
    }
}
