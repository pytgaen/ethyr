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
    Markdown,
    Sql,
    Python,
    Rust,
    JavaScript,
    Go,
    CLike,
    XmlHtml,
    Dockerfile,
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
        if lower == "dockerfile"
            || lower.starts_with("dockerfile.")
            || lower.ends_with(".dockerfile")
        {
            return Self::Dockerfile;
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
            "md" | "markdown" | "mdx" => Self::Markdown,
            "sql" => Self::Sql,
            "py" | "pyi" => Self::Python,
            "rs" => Self::Rust,
            "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" => Self::JavaScript,
            "go" => Self::Go,
            "c" | "h" | "cc" | "cpp" | "cxx" | "hpp" | "java" | "cs" => Self::CLike,
            "xml" | "html" | "htm" | "xhtml" | "svg" => Self::XmlHtml,
            _ => {
                if lower.ends_with("rc") {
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
            Self::Markdown => "MD",
            Self::Sql => "SQL",
            Self::Python => "PY",
            Self::Rust => "RS",
            Self::JavaScript => "JS/TS",
            Self::Go => "GO",
            Self::CLike => "C/C++",
            Self::XmlHtml => "XML",
            Self::Dockerfile => "DOCKER",
            Self::Plain => "TEXT",
        }
    }

    pub fn comment_prefix(self) -> &'static str {
        match self {
            Self::Json | Self::Rust | Self::JavaScript | Self::Go | Self::CLike => "//",
            Self::Sql => "--",
            _ => "#",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorDiagnostic {
    /// 0-indexed line number.
    pub line: usize,
    /// Optional 0-indexed column number.
    pub col: Option<usize>,
    pub message: String,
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
    pub search_case_sensitive: bool,
    pub search_whole_word: bool,
    pub diagnostics: Vec<EditorDiagnostic>,
    pub status_hint: Option<String>,
    pub clipboard: String,
    edit_seq: u64,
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
        let diagnostics = validate_buffer(syntax, &lines);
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
            search_case_sensitive: false,
            search_whole_word: false,
            diagnostics,
            status_hint: None,
            clipboard: String::new(),
            edit_seq: 0,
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
        self.edit_seq = self.edit_seq.wrapping_add(1);
    }

    pub fn refresh_diagnostics(&mut self) {
        self.diagnostics = validate_buffer(self.syntax, &self.lines);
    }

    pub fn diagnostic_on_line(&self, row: usize) -> Option<&EditorDiagnostic> {
        self.diagnostics.iter().find(|d| d.line == row)
    }

    pub fn jump_to_diagnostic(&mut self, forward: bool) {
        if self.diagnostics.is_empty() {
            self.status_hint = Some("No syntax errors".to_string());
            return;
        }
        let target = if forward {
            self.diagnostics
                .iter()
                .find(|d| d.line > self.cursor_row)
                .unwrap_or(&self.diagnostics[0])
                .clone()
        } else {
            self.diagnostics
                .iter()
                .rev()
                .find(|d| d.line < self.cursor_row)
                .or_else(|| self.diagnostics.last())
                .unwrap()
                .clone()
        };
        self.selection_anchor = None;
        self.cursor_row = target.line.min(self.lines.len().saturating_sub(1));
        let max_col = self.line_char_len(self.cursor_row);
        self.cursor_col = target.col.unwrap_or(0).min(max_col);
        self.status_hint = Some(format!("✗ L{}: {}", target.line + 1, target.message));
    }

    pub fn format_json(&mut self, pretty: bool) {
        if self.syntax != SyntaxKind::Json {
            self.status_hint = Some("JSON format/minify only applies to JSON files".to_string());
            return;
        }
        let raw = self.lines.join("\n");
        let parsed: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(_) => {
                self.refresh_diagnostics();
                self.jump_to_diagnostic(true);
                return;
            }
        };
        let formatted = if pretty {
            serde_json::to_string_pretty(&parsed)
        } else {
            serde_json::to_string(&parsed)
        };
        let Ok(out) = formatted else {
            return;
        };
        self.push_undo();
        self.lines = out.lines().map(ToString::to_string).collect();
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.selection_anchor = None;
        self.dirty = true;
        self.clamp_cursor();
        self.refresh_diagnostics();
        self.status_hint = Some(if pretty {
            "Formatted JSON (pretty)".to_string()
        } else {
            "Minified JSON".to_string()
        });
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
        self.edit_seq = self.edit_seq.wrapping_add(1);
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
        self.edit_seq = self.edit_seq.wrapping_add(1);
        self.clamp_cursor();
        self.status_hint = Some("Redo".to_string());
    }

    pub fn handle_key(&mut self, key: KeyEvent, page_height: usize) -> EditorCommand {
        let before_seq = self.edit_seq;
        let cmd = self.handle_key_inner(key, page_height);
        if self.edit_seq != before_seq {
            self.refresh_diagnostics();
        }
        cmd
    }

    fn handle_key_inner(&mut self, key: KeyEvent, page_height: usize) -> EditorCommand {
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
                    KeyCode::Char('c') | KeyCode::Char('C') if alt => {
                        self.search_case_sensitive = !self.search_case_sensitive;
                        if !query.is_empty() {
                            self.find_next(&query, false);
                        }
                        self.mode = EditorBarMode::Search { query };
                    }
                    KeyCode::Char('w') | KeyCode::Char('W') if alt => {
                        self.search_whole_word = !self.search_whole_word;
                        if !query.is_empty() {
                            self.find_next(&query, false);
                        }
                        self.mode = EditorBarMode::Search { query };
                    }
                    KeyCode::Char('p') | KeyCode::Char('P') if alt => {
                        if !query.is_empty() {
                            self.last_search = query.clone();
                            self.find_prev(&query);
                        }
                        self.mode = EditorBarMode::Search { query };
                    }
                    KeyCode::Enter if shift => {
                        if !query.is_empty() {
                            self.last_search = query.clone();
                            self.find_prev(&query);
                        }
                        self.mode = EditorBarMode::Search { query };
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
                    KeyCode::Char('c') | KeyCode::Char('C') if alt => {
                        self.search_case_sensitive = !self.search_case_sensitive;
                        if !find.is_empty() {
                            self.find_next(&find, false);
                        }
                        self.mode = EditorBarMode::Replace {
                            find,
                            replace,
                            focus_replace,
                        };
                    }
                    KeyCode::Char('w') | KeyCode::Char('W') if alt => {
                        self.search_whole_word = !self.search_whole_word;
                        if !find.is_empty() {
                            self.find_next(&find, false);
                        }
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

        // Alt shortcuts: move line up/down, word-wrap, syntax jump, JSON format/minify, prev match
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
                KeyCode::Char('e') => {
                    self.jump_to_diagnostic(!shift);
                    return EditorCommand::None;
                }
                KeyCode::Char('E') => {
                    self.jump_to_diagnostic(false);
                    return EditorCommand::None;
                }
                KeyCode::Char('f') | KeyCode::Char('F') => {
                    self.format_json(true);
                    return EditorCommand::None;
                }
                KeyCode::Char('m') | KeyCode::Char('M') => {
                    self.format_json(false);
                    return EditorCommand::None;
                }
                KeyCode::Char('p') | KeyCode::Char('P') => {
                    let q = self.last_search.clone();
                    if !q.is_empty() {
                        self.find_prev(&q);
                    }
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

    /// Count total matches for `query` and the 1-based index of the match at/before cursor.
    pub fn search_match_stats(&self, query: &str) -> (usize, usize) {
        if query.is_empty() {
            return (0, 0);
        }
        let mut total = 0usize;
        let mut current = 0usize;
        for (row, line) in self.lines.iter().enumerate() {
            for (start_col, _) in find_matches_in_line(
                line,
                query,
                self.search_case_sensitive,
                self.search_whole_word,
            ) {
                total += 1;
                if row < self.cursor_row || (row == self.cursor_row && start_col <= self.cursor_col)
                {
                    current = total;
                }
            }
        }
        if total > 0 && current == 0 {
            current = 1;
        }
        (current, total)
    }

    /// Forward search wrapping around the buffer (honors `search_case_sensitive` & `search_whole_word`).
    pub fn find_next(&mut self, query: &str, advance_past_cursor: bool) -> bool {
        if query.is_empty() || self.lines.is_empty() {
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
            let min_char = if offset == 0 { start_col } else { 0 };
            let matches = find_matches_in_line(
                &self.lines[row],
                query,
                self.search_case_sensitive,
                self.search_whole_word,
            );
            if let Some(&(char_col, _)) = matches.iter().find(|&&(s, _)| s >= min_char) {
                self.selection_anchor = None;
                self.cursor_row = row;
                self.cursor_col = char_col;
                let (cur, tot) = self.search_match_stats(query);
                self.status_hint = Some(format!(
                    "Match [{cur}/{tot}] at Ln {}, Col {}",
                    row + 1,
                    char_col + 1
                ));
                return true;
            }
        }
        self.status_hint = Some(format!("Not found: '{query}'"));
        false
    }

    /// Reverse search wrapping around the buffer (honors `search_case_sensitive` & `search_whole_word`).
    pub fn find_prev(&mut self, query: &str) -> bool {
        if query.is_empty() || self.lines.is_empty() {
            return false;
        }
        let n = self.lines.len();
        let start_row = self.cursor_row;

        for offset in 0..=n {
            let row = (start_row + n - (offset % n)) % n;
            let matches = find_matches_in_line(
                &self.lines[row],
                query,
                self.search_case_sensitive,
                self.search_whole_word,
            );
            let found = if offset == 0 {
                matches
                    .iter()
                    .rev()
                    .find(|&&(s, _)| s < self.cursor_col)
                    .copied()
            } else {
                matches.last().copied()
            };
            if let Some((char_col, _)) = found {
                self.selection_anchor = None;
                self.cursor_row = row;
                self.cursor_col = char_col;
                let (cur, tot) = self.search_match_stats(query);
                self.status_hint = Some(format!(
                    "Match [{cur}/{tot}] at Ln {}, Col {}",
                    row + 1,
                    char_col + 1
                ));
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
        let find_chars = find.chars().count();
        let at_match = find_matches_in_line(
            &self.lines[self.cursor_row],
            find,
            self.search_case_sensitive,
            self.search_whole_word,
        )
        .iter()
        .any(|&(s, _)| s == self.cursor_col);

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

    /// Replace every occurrence of `find` with `replace` in a single Undo step
    /// (honors `search_case_sensitive` & `search_whole_word`).
    pub fn replace_all(&mut self, find: &str, replace: &str) -> usize {
        if find.is_empty() {
            return 0;
        }
        let mut total = 0usize;
        let mut new_lines = Vec::with_capacity(self.lines.len());

        for line in &self.lines {
            let matches = find_matches_in_line(
                line,
                find,
                self.search_case_sensitive,
                self.search_whole_word,
            );
            if matches.is_empty() {
                new_lines.push(line.clone());
                continue;
            }
            let mut out = String::with_capacity(line.len());
            let mut last_b = 0usize;
            for (s_char, e_char) in matches {
                let s_b = char_to_byte_idx(line, s_char);
                let e_b = char_to_byte_idx(line, e_char);
                out.push_str(&line[last_b..s_b]);
                out.push_str(replace);
                last_b = e_b;
                total += 1;
            }
            out.push_str(&line[last_b..]);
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

    /// Find the matching `()[]{}` bracket pair if the cursor sits on or right after a bracket.
    pub fn matching_bracket(&self) -> Option<((usize, usize), (usize, usize))> {
        let row = self.cursor_row;
        let line = self.lines.get(row)?;
        let chars: Vec<char> = line.chars().collect();
        let (b_col, ch) = if self.cursor_col < chars.len() && is_bracket(chars[self.cursor_col]) {
            (self.cursor_col, chars[self.cursor_col])
        } else if self.cursor_col > 0
            && self.cursor_col - 1 < chars.len()
            && is_bracket(chars[self.cursor_col - 1])
        {
            (self.cursor_col - 1, chars[self.cursor_col - 1])
        } else {
            return None;
        };

        let (target, forward) = match ch {
            '(' => (')', true),
            '[' => (']', true),
            '{' => ('}', true),
            ')' => ('(', false),
            ']' => ('[', false),
            '}' => ('{', false),
            _ => return None,
        };

        const MAX_SCAN_LINES: usize = 500;
        let mut depth = 0usize;
        if forward {
            let end_row = (row + MAX_SCAN_LINES).min(self.lines.len());
            for (r, l) in self.lines.iter().enumerate().take(end_row).skip(row) {
                let cs: Vec<char> = l.chars().collect();
                let mut in_quote: Option<char> = None;
                let mut c = 0usize;
                while c < cs.len() {
                    let cur = cs[c];
                    if let Some(q) = in_quote {
                        if cur == '\\' && c + 1 < cs.len() {
                            c += 2;
                            continue;
                        }
                        if cur == q {
                            in_quote = None;
                        }
                        c += 1;
                        continue;
                    }
                    if cur == '"' || cur == '\'' {
                        in_quote = Some(cur);
                        c += 1;
                        continue;
                    }
                    if r == row && c < b_col {
                        c += 1;
                        continue;
                    }
                    if cur == ch {
                        depth += 1;
                    } else if cur == target {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return Some(((row, b_col), (r, c)));
                        }
                    }
                    c += 1;
                }
            }
        } else {
            let start_row = row.saturating_sub(MAX_SCAN_LINES);
            for r in (start_row..=row).rev() {
                let cs: Vec<char> = self.lines[r].chars().collect();
                // Pre-mark chars outside quotes on this line cleanly left-to-right.
                let mut outside = vec![true; cs.len()];
                let mut in_quote: Option<char> = None;
                let mut idx = 0usize;
                while idx < cs.len() {
                    let cur = cs[idx];
                    if let Some(q) = in_quote {
                        outside[idx] = false;
                        if cur == '\\' && idx + 1 < cs.len() {
                            outside[idx + 1] = false;
                            idx += 2;
                            continue;
                        }
                        if cur == q {
                            in_quote = None;
                        }
                        idx += 1;
                        continue;
                    }
                    if cur == '"' || cur == '\'' {
                        outside[idx] = false;
                        in_quote = Some(cur);
                    }
                    idx += 1;
                }
                let max_c = if r == row { b_col + 1 } else { cs.len() };
                for c in (0..max_c).rev() {
                    if !outside[c] {
                        continue;
                    }
                    let cur = cs[c];
                    if cur == ch {
                        depth += 1;
                    } else if cur == target {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return Some(((row, b_col), (r, c)));
                        }
                    }
                }
            }
        }
        None
    }
}

fn is_bracket(c: char) -> bool {
    matches!(c, '(' | ')' | '[' | ']' | '{' | '}')
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Find non-overlapping `(start_char, end_char)` match ranges in a single line.
pub fn find_matches_in_line(
    line: &str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    let line_chars: Vec<char> = if case_sensitive {
        line.chars().collect()
    } else {
        line.to_lowercase().chars().collect()
    };
    let q_chars: Vec<char> = if case_sensitive {
        query.chars().collect()
    } else {
        query.to_lowercase().chars().collect()
    };
    let qlen = q_chars.len();
    if qlen == 0 || qlen > line_chars.len() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i + qlen <= line_chars.len() {
        if line_chars[i..i + qlen] == q_chars[..] {
            let left_ok = !whole_word || i == 0 || !is_ident_char(line_chars[i - 1]);
            let right_ok =
                !whole_word || i + qlen == line_chars.len() || !is_ident_char(line_chars[i + qlen]);
            if left_ok && right_ok {
                out.push((i, i + qlen));
                i += qlen;
                continue;
            }
        }
        i += 1;
    }
    out
}

/// Lightweight live syntax validator for JSON, TOML, YAML (basic), and SSH config.
pub fn validate_buffer(syntax: SyntaxKind, lines: &[String]) -> Vec<EditorDiagnostic> {
    match syntax {
        SyntaxKind::Json => {
            let text = lines.join("\n");
            if text.trim().is_empty() {
                return Vec::new();
            }
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(_) => Vec::new(),
                Err(err) => {
                    let line = err.line().saturating_sub(1);
                    let col = Some(err.column().saturating_sub(1));
                    let raw = err.to_string();
                    let msg = raw
                        .split(" at line ")
                        .next()
                        .unwrap_or(&raw)
                        .trim()
                        .to_string();
                    vec![EditorDiagnostic {
                        line,
                        col,
                        message: msg,
                    }]
                }
            }
        }
        SyntaxKind::Toml => {
            let text = lines.join("\n");
            if text.trim().is_empty() {
                return Vec::new();
            }
            match toml::from_str::<toml::Value>(&text) {
                Ok(_) => Vec::new(),
                Err(err) => {
                    let (line, col) = err
                        .span()
                        .map(|r| byte_offset_to_line_col(&text, r.start))
                        .unwrap_or((0, 0));
                    vec![EditorDiagnostic {
                        line,
                        col: Some(col),
                        message: err.message().to_string(),
                    }]
                }
            }
        }
        SyntaxKind::Yaml => validate_yaml_basic(lines),
        SyntaxKind::SshConfig => validate_ssh_config_basic(lines),
        _ => Vec::new(),
    }
}

fn byte_offset_to_line_col(text: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(text.len());
    let mut line = 0usize;
    let mut last_nl = 0usize;
    for (idx, b) in text.as_bytes()[..clamped].iter().enumerate() {
        if *b == b'\n' {
            line += 1;
            last_nl = idx + 1;
        }
    }
    let col = text[last_nl..clamped].chars().count();
    (line, col)
}

fn validate_yaml_basic(lines: &[String]) -> Vec<EditorDiagnostic> {
    let mut diags = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(tab_col) = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .position(|c| c == '\t')
        {
            diags.push(EditorDiagnostic {
                line: row,
                col: Some(tab_col),
                message: "YAML forbids tab characters for indentation".to_string(),
            });
            continue;
        }
        if let Some(q) = unclosed_quote_on_line(line, '#') {
            diags.push(EditorDiagnostic {
                line: row,
                col: None,
                message: format!("unclosed string literal ({q})"),
            });
        }
    }
    diags
}

fn validate_ssh_config_basic(lines: &[String]) -> Vec<EditorDiagnostic> {
    let mut diags = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(q) = unclosed_quote_on_line(trimmed, '#') {
            diags.push(EditorDiagnostic {
                line: row,
                col: None,
                message: format!("unclosed quote ({q})"),
            });
            continue;
        }
        let mut parts = trimmed.splitn(2, |c: char| c.is_whitespace() || c == '=');
        let key = parts.next().unwrap_or("").trim();
        let val = parts
            .next()
            .unwrap_or("")
            .trim_start_matches([' ', '\t', '='])
            .trim();
        if key.eq_ignore_ascii_case("host") && val.is_empty() {
            diags.push(EditorDiagnostic {
                line: row,
                col: Some(0),
                message: "Host directive requires at least one pattern".to_string(),
            });
        } else if key.eq_ignore_ascii_case("port") {
            let port_tok = val.split_whitespace().next().unwrap_or("");
            if port_tok.parse::<u16>().ok().filter(|&p| p > 0).is_none() {
                diags.push(EditorDiagnostic {
                    line: row,
                    col: Some(0),
                    message: format!("invalid SSH Port '{port_tok}' (expected 1..65535)"),
                });
            }
        }
    }
    diags
}

fn unclosed_quote_on_line(line: &str, comment_char: char) -> Option<char> {
    let mut in_quote: Option<char> = None;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = in_quote {
            if c == '\\' && q == '"' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if c == q {
                in_quote = None;
            }
        } else {
            if c == comment_char && (i == 0 || chars[i - 1].is_whitespace()) {
                break;
            }
            if c == '"' || c == '\'' {
                // In YAML/SSH, an apostrophe inside a word (e.g., it's) isn't a quote open.
                let prev_ws = i == 0
                    || chars[i - 1].is_whitespace()
                    || chars[i - 1] == ':'
                    || chars[i - 1] == '=';
                if c == '"' || prev_ws {
                    in_quote = Some(c);
                }
            }
        }
        i += 1;
    }
    in_quote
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

    #[test]
    fn live_validation_detects_json_toml_yaml_and_ssh_errors_and_jumps() {
        // Broken JSON (missing comma on line 2 -> error reported at line 3)
        let mut json_ed = MiniEditor::from_bytes(
            "app.json".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/app.json")),
            b"{\n  \"a\": 1\n  \"b\": 2\n}\n",
        )
        .unwrap();
        assert_eq!(json_ed.diagnostics.len(), 1);
        assert_eq!(json_ed.diagnostics[0].line, 2);
        json_ed.handle_key(KeyEvent::new(KeyCode::Char('e'), KeyModifiers::ALT), 20);
        assert_eq!(json_ed.cursor_row, 2);

        // Broken TOML
        let toml_ed = MiniEditor::from_bytes(
            "config.toml".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/config.toml")),
            b"[general]\ntheme = \n",
        )
        .unwrap();
        assert_eq!(toml_ed.diagnostics.len(), 1);

        // Broken YAML (tab indentation)
        let yaml_ed = MiniEditor::from_bytes(
            "compose.yml".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/compose.yml")),
            b"services:\n\tweb: nginx\n",
        )
        .unwrap();
        assert_eq!(yaml_ed.diagnostics.len(), 1);
        assert_eq!(yaml_ed.diagnostics[0].line, 1);

        // Broken SSH config (invalid Port)
        let ssh_ed = MiniEditor::from_bytes(
            "config".into(),
            EditorTarget::SshConfig(PathBuf::from("/home/dev/.ssh/config")),
            b"Host prod\n    Port notaport\n",
        )
        .unwrap();
        assert_eq!(ssh_ed.diagnostics.len(), 1);
        assert_eq!(ssh_ed.diagnostics[0].line, 1);
    }

    #[test]
    fn json_pretty_and_minify_shortcuts_work_with_undo() {
        let mut ed = MiniEditor::from_bytes(
            "data.json".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/data.json")),
            b"{\"b\":2,\"a\":1}\n",
        )
        .unwrap();
        assert!(ed.diagnostics.is_empty());

        // Alt+f -> Pretty-print
        ed.handle_key(KeyEvent::new(KeyCode::Char('f'), KeyModifiers::ALT), 20);
        assert!(ed.lines.len() >= 4, "{:?}", ed.lines);
        assert!(ed.diagnostics.is_empty());

        // Alt+m -> Minify
        ed.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::ALT), 20);
        assert_eq!(ed.lines.len(), 1);
        assert!(!ed.lines[0].contains(' '));

        // Ctrl+z -> Undo restores pretty-printed lines
        ed.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL), 20);
        assert!(ed.lines.len() >= 4);
    }

    #[test]
    fn search_and_replace_honor_case_whole_word_and_prev_match() {
        let mut ed = MiniEditor::from_bytes(
            "notes.txt".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/notes.txt")),
            b"Port 22\nreport = 1\nport = 80\nPORT = 443\n",
        )
        .unwrap();

        // Default: case-insensitive, substring -> 4 matches
        assert_eq!(ed.search_match_stats("port"), (1, 4));

        // Whole-word ON -> excludes "report" -> 3 matches
        ed.search_whole_word = true;
        assert_eq!(ed.search_match_stats("port"), (1, 3));

        // Case-sensitive ON -> only lowercase "port" on line 3 -> 1 match
        ed.search_case_sensitive = true;
        assert_eq!(ed.search_match_stats("port"), (1, 1));
        assert!(ed.find_next("port", false));
        assert_eq!(ed.cursor_row, 2);

        // Replace All replaces only exact case + whole-word match
        let replaced = ed.replace_all("port", "listen_port");
        assert_eq!(replaced, 1);
        assert_eq!(ed.lines[0], "Port 22");
        assert_eq!(ed.lines[1], "report = 1");
        assert_eq!(ed.lines[2], "listen_port = 80");
        assert_eq!(ed.lines[3], "PORT = 443");

        // Reverse search wraps cleanly
        ed.search_case_sensitive = false;
        ed.search_whole_word = false;
        ed.cursor_row = 0;
        ed.cursor_col = 0;
        assert!(ed.find_prev("port"));
        assert_eq!(ed.cursor_row, 3);
    }

    #[test]
    fn bracket_matching_handles_nesting_and_ignores_strings() {
        let mut ed = MiniEditor::from_bytes(
            "main.rs".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/main.rs")),
            b"fn main() {\n    let s = \"}\";\n    call(a[0]);\n}\n",
        )
        .unwrap();
        assert_eq!(ed.syntax, SyntaxKind::Rust);

        // Cursor on opening '{' at (0, 10) matches closing '}' at (3, 0), skipping `"}"`!
        ed.cursor_row = 0;
        ed.cursor_col = 10;
        assert_eq!(ed.matching_bracket(), Some(((0, 10), (3, 0))));

        // Cursor on closing '}' at (3, 0) matches back to (0, 10).
        ed.cursor_row = 3;
        ed.cursor_col = 0;
        assert_eq!(ed.matching_bracket(), Some(((3, 0), (0, 10))));

        // Expanded language detection checks.
        assert_eq!(
            SyntaxKind::detect_for_path("README.md", "README.md"),
            SyntaxKind::Markdown
        );
        assert_eq!(
            SyntaxKind::detect_for_path("schema.sql", "schema.sql"),
            SyntaxKind::Sql
        );
        assert_eq!(
            SyntaxKind::detect_for_path("app.py", "app.py"),
            SyntaxKind::Python
        );
        assert_eq!(
            SyntaxKind::detect_for_path("Dockerfile", "Dockerfile"),
            SyntaxKind::Dockerfile
        );
        assert_eq!(
            SyntaxKind::detect_for_path("index.html", "index.html"),
            SyntaxKind::XmlHtml
        );
    }
}
