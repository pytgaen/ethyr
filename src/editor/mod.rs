mod clipboard;
mod search;
mod validate;

pub use clipboard::*;
pub use search::*;
pub use validate::*;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::Style;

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
        Self::detect_for_path(name, &target.location_label())
    }

    pub fn detect_for_path(name: &str, path: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        let path_norm = path.replace('\\', "/").to_ascii_lowercase();
        let in_dot_ssh = path_norm.contains("/.ssh/") || path_norm.starts_with(".ssh/");
        let in_ssh_config_d = path_norm.contains("/.ssh/config.d/")
            || path_norm.starts_with(".ssh/config.d/")
            || path_norm.contains("/etc/ssh/ssh_config.d/")
            || path_norm.contains("/etc/ssh/sshd_config.d/");
        if in_ssh_config_d
            || (in_dot_ssh && (lower == "config" || lower.starts_with("config.")))
            || matches!(
                lower.as_str(),
                "ssh_config" | "ssh-config" | "sshd_config" | "sshd-config"
            )
            || lower.ends_with(".sshconfig")
            || lower.ends_with(".ssh_config")
        {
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

    /// Fallback content-based detection when path/extension alone resolves to `Plain`
    /// (e.g. an OpenSSH config file named `config` or `homelab` outside `~/.ssh/`, or a script with shebang).
    pub fn detect_with_content(name: &str, path: &str, lines: &[String]) -> Self {
        let by_path = Self::detect_for_path(name, path);
        if by_path != Self::Plain {
            return by_path;
        }
        Self::detect_from_content(lines)
    }

    pub fn detect_from_content(lines: &[String]) -> Self {
        if let Some(first) = lines.first().map(|l| l.trim())
            && let Some(shebang) = first.strip_prefix("#!")
        {
            let lower = shebang.to_ascii_lowercase();
            if lower.contains("python") {
                return Self::Python;
            }
            if lower.contains("bash")
                || lower.contains("zsh")
                || lower.contains("fish")
                || lower.ends_with("/sh")
                || lower.contains(" sh")
            {
                return Self::Shell;
            }
        }

        let mut has_host_or_match = false;
        let mut has_ssh_directive = false;
        let mut inspected = 0usize;
        for line in lines {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            inspected += 1;
            if inspected > 40 {
                break;
            }
            let mut parts = trimmed.splitn(2, |c: char| c.is_whitespace() || c == '=');
            let key = parts.next().unwrap_or("").trim();
            let val = parts
                .next()
                .unwrap_or("")
                .trim_start_matches([' ', '\t', '='])
                .trim();
            if val.is_empty() {
                continue;
            }
            if key.eq_ignore_ascii_case("host") || key.eq_ignore_ascii_case("match") {
                has_host_or_match = true;
            } else if key.eq_ignore_ascii_case("hostname")
                || key.eq_ignore_ascii_case("identityfile")
                || key.eq_ignore_ascii_case("proxyjump")
                || key.eq_ignore_ascii_case("identitiesonly")
                || key.eq_ignore_ascii_case("localforward")
                || key.eq_ignore_ascii_case("remoteforward")
                || key.eq_ignore_ascii_case("dynamicforward")
                || key.eq_ignore_ascii_case("forwardagent")
                || key.eq_ignore_ascii_case("serveraliveinterval")
                || key.eq_ignore_ascii_case("controlmaster")
                || key.eq_ignore_ascii_case("stricthostkeychecking")
                || key.eq_ignore_ascii_case("user")
                || key.eq_ignore_ascii_case("port")
            {
                has_ssh_directive = true;
            }
            if has_host_or_match && has_ssh_directive {
                return Self::SshConfig;
            }
        }
        Self::Plain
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

const VALIDATION_DEBOUNCE_MS: u64 = 250;
const MAX_SYNTAX_LINE_CACHE: usize = 256;

#[derive(Debug, Clone)]
struct UndoDelta {
    /// First line index modified by the edit.
    start_row: usize,
    /// Number of lines in `self.lines` produced by the edit (to be replaced on undo).
    new_len: usize,
    /// Original slice of lines before the edit (restored on undo).
    old_lines: Vec<String>,
    cursor_row: usize,
    cursor_col: usize,
}

type SearchStatsKey = (u64, String, bool, bool, usize, usize);
type BracketPair = ((usize, usize), (usize, usize));
type BracketCacheKey = (u64, usize, usize);

type SyntaxCacheKey = (u64, crate::ui::theme::ThemeName, bool, String, bool, bool);

#[derive(Debug, Default, Clone)]
struct EditorRenderCache {
    search_stats: Option<(SearchStatsKey, (usize, usize))>,
    bracket: Option<(BracketCacheKey, Option<BracketPair>)>,
    syntax_key: SyntaxCacheKey,
    syntax_lines: HashMap<(usize, bool), Vec<Style>>,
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
    validation_due: Option<Instant>,
    undo_stack: Vec<UndoDelta>,
    redo_stack: Vec<UndoDelta>,
    render_cache: EditorRenderCache,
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

        let detected = SyntaxKind::detect(&title, &target);
        let syntax = if detected == SyntaxKind::Plain {
            SyntaxKind::detect_from_content(&lines)
        } else {
            detected
        };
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
            validation_due: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            render_cache: EditorRenderCache::default(),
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
        let len = self.lines.len();
        self.with_undo_range(0, len, |ed| {
            ed.lines = loaded.lines;
            ed.encoding = loaded.encoding;
            ed.use_crlf = loaded.use_crlf;
            ed.trailing_newline = loaded.trailing_newline;
            ed.selection_anchor = None;
            ed.clamp_cursor();
        });
        self.baseline = Some(bytes);
        self.dirty = false;
        self.refresh_diagnostics();
        self.status_hint = Some("Reloaded (Ctrl+Z brings your edits back)".to_string());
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

    /// Execute an edit that only modifies `self.lines[start_row..end_row_excl]` and record a
    /// minimal `UndoDelta` (storing only the replaced lines instead of cloning the whole buffer).
    pub(super) fn with_undo_range<F: FnOnce(&mut Self)>(
        &mut self,
        start_row: usize,
        end_row_excl: usize,
        edit: F,
    ) {
        let end_clamped = end_row_excl.min(self.lines.len());
        let start_clamped = start_row.min(end_clamped);
        let old_lines = self.lines[start_clamped..end_clamped].to_vec();
        let old_total = self.lines.len();
        let cursor_row = self.cursor_row;
        let cursor_col = self.cursor_col;

        edit(self);

        let removed_len = end_clamped - start_clamped;
        let new_len =
            (removed_len as isize + self.lines.len() as isize - old_total as isize).max(0) as usize;
        if self.undo_stack.len() >= MAX_UNDO_HISTORY {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(UndoDelta {
            start_row: start_clamped,
            new_len,
            old_lines,
            cursor_row,
            cursor_col,
        });
        self.redo_stack.clear();
        self.edit_seq = self.edit_seq.wrapping_add(1);
    }

    /// Line range `[start, end_excl)` covered by the current selection, or the cursor line if none.
    fn active_edit_range(&self) -> (usize, usize) {
        let (s, e) = self.selected_line_bounds();
        (s, (e + 1).min(self.lines.len()))
    }

    pub fn refresh_diagnostics(&mut self) {
        self.diagnostics = validate_buffer(self.syntax, &self.lines);
        self.validation_due = None;
    }

    pub fn has_pending_validation(&self) -> bool {
        self.validation_due.is_some()
    }

    /// Run debounced syntax validation once the quiet window has elapsed.
    /// Returns `true` if diagnostics were refreshed.
    pub fn poll_debounced_validation(&mut self) -> bool {
        if self.validation_due.is_some_and(|due| Instant::now() >= due) {
            self.refresh_diagnostics();
            true
        } else {
            false
        }
    }

    /// Cached per-line syntax + search highlight styles, invalidated automatically on edits or
    /// search query changes.
    pub fn cached_line_styles(
        &mut self,
        row: usize,
        is_cur_line: bool,
        search_query: &str,
        search_case: bool,
        search_word: bool,
        compute: impl FnOnce(&str) -> Vec<Style>,
    ) -> Vec<Style> {
        let theme = crate::ui::theme::current_theme();
        let no_color = crate::ui::theme::is_no_color();
        let key = &mut self.render_cache.syntax_key;
        if key.0 != self.edit_seq
            || key.1 != theme
            || key.2 != no_color
            || key.3 != search_query
            || key.4 != search_case
            || key.5 != search_word
        {
            *key = (
                self.edit_seq,
                theme,
                no_color,
                search_query.to_string(),
                search_case,
                search_word,
            );
            self.render_cache.syntax_lines.clear();
        }
        if let Some(cached) = self.render_cache.syntax_lines.get(&(row, is_cur_line)) {
            return cached.clone();
        }
        if self.render_cache.syntax_lines.len() >= MAX_SYNTAX_LINE_CACHE {
            self.render_cache.syntax_lines.clear();
        }
        let styles = compute(&self.lines[row]);
        self.render_cache
            .syntax_lines
            .insert((row, is_cur_line), styles.clone());
        styles
    }

    pub fn diagnostic_on_line(&self, row: usize) -> Option<&EditorDiagnostic> {
        self.diagnostics.iter().find(|d| d.line == row)
    }

    pub fn jump_to_diagnostic(&mut self, forward: bool) {
        if self.validation_due.is_some() {
            self.refresh_diagnostics();
        }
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
        let len = self.lines.len();
        self.with_undo_range(0, len, |ed| {
            ed.lines = out.lines().map(ToString::to_string).collect();
            if ed.lines.is_empty() {
                ed.lines.push(String::new());
            }
            ed.selection_anchor = None;
            ed.dirty = true;
            ed.clamp_cursor();
        });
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
        let start = prev.start_row.min(self.lines.len());
        let end = (start + prev.new_len).min(self.lines.len());
        let restored_len = prev.old_lines.len();
        let replaced: Vec<String> = self.lines.splice(start..end, prev.old_lines).collect();
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.redo_stack.push(UndoDelta {
            start_row: start,
            new_len: restored_len,
            old_lines: replaced,
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        });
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
        let start = next.start_row.min(self.lines.len());
        let end = (start + next.new_len).min(self.lines.len());
        let restored_len = next.old_lines.len();
        let replaced: Vec<String> = self.lines.splice(start..end, next.old_lines).collect();
        if self.lines.is_empty() {
            self.lines.push(String::new());
        }
        self.undo_stack.push(UndoDelta {
            start_row: start,
            new_len: restored_len,
            old_lines: replaced,
            cursor_row: self.cursor_row,
            cursor_col: self.cursor_col,
        });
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
        if matches!(cmd, EditorCommand::Save) {
            if self.validation_due.is_some() {
                self.refresh_diagnostics();
            }
        } else if self.edit_seq != before_seq {
            // Debounce validation so typing fast on large JSON/TOML/YAML buffers stays snappy.
            self.validation_due =
                Some(Instant::now() + Duration::from_millis(VALIDATION_DEBOUNCE_MS));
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
                    KeyCode::F(3) if shift => {
                        if !query.is_empty() {
                            self.last_search = query.clone();
                            self.find_prev(&query);
                        }
                        self.mode = EditorBarMode::Search { query };
                    }
                    KeyCode::F(3) => {
                        if !query.is_empty() {
                            self.last_search = query.clone();
                            self.find_next(&query, true);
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
            KeyCode::F(1) => {
                self.status_hint = Some(
                    "Ctrl+S Save • Ctrl+F/H Find/Repl • F3/⇧F3 Next/Prev • F4/⇧F4 JSON • F8 Diag • Alt+Z Wrap"
                        .to_string(),
                );
            }
            KeyCode::F(3) if shift => {
                let q = self.last_search.clone();
                if q.is_empty() {
                    let initial = self.single_line_selection().unwrap_or_default();
                    self.mode = EditorBarMode::Search { query: initial };
                } else {
                    self.find_prev(&q);
                }
            }
            KeyCode::F(3) => {
                let q = self.last_search.clone();
                if q.is_empty() {
                    let initial = self.single_line_selection().unwrap_or_default();
                    self.mode = EditorBarMode::Search { query: initial };
                } else {
                    self.find_next(&q, true);
                }
            }
            KeyCode::F(4) if shift => {
                self.format_json(false);
            }
            KeyCode::F(4) => {
                self.format_json(true);
            }
            KeyCode::F(8) if shift => {
                self.jump_to_diagnostic(false);
            }
            KeyCode::F(8) => {
                self.jump_to_diagnostic(true);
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
            let (s, e) = self.active_edit_range();
            self.clipboard = sel.clone();
            write_system_clipboard(&sel);
            self.with_undo_range(s, e, |ed| {
                ed.delete_selection_raw();
                ed.dirty = true;
            });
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

    /// Handle a terminal bracketed-paste payload without triggering any keybindings.
    pub fn handle_paste(&mut self, text: &str) {
        if text.is_empty() || self.conflict.is_some() || self.confirm_close || self.saving {
            return;
        }
        let single_line = || -> String {
            text.replace("\r\n", " ")
                .replace(['\r', '\n'], " ")
                .chars()
                .filter(|c| !c.is_control())
                .collect()
        };
        match &mut self.mode {
            EditorBarMode::Normal => {
                self.insert_multiline_text(text);
                self.refresh_diagnostics();
                self.status_hint = Some("Pasted".to_string());
            }
            EditorBarMode::Search { query } => {
                query.push_str(&single_line());
                self.last_search = query.clone();
            }
            EditorBarMode::Replace {
                find,
                replace,
                focus_replace,
            } => {
                let cleaned = single_line();
                if *focus_replace {
                    replace.push_str(&cleaned);
                } else {
                    find.push_str(&cleaned);
                    self.last_search = find.clone();
                }
            }
            EditorBarMode::GoToLine { value } => {
                value.extend(text.chars().filter(|c| c.is_ascii_digit()));
            }
        }
    }

    /// Insert arbitrary (possibly multi-line) text at the cursor, replacing any active selection.
    pub fn insert_multiline_text(&mut self, text: &str) {
        let (s, e) = self.active_edit_range();
        self.with_undo_range(s, e, |ed| {
            ed.delete_selection_raw();
            let normalized = text.replace("\r\n", "\n");
            let parts: Vec<&str> = normalized.split('\n').collect();
            if parts.len() == 1 {
                let b = char_to_byte_idx(&ed.lines[ed.cursor_row], ed.cursor_col);
                ed.lines[ed.cursor_row].insert_str(b, parts[0]);
                ed.cursor_col += parts[0].chars().count();
            } else {
                let b = char_to_byte_idx(&ed.lines[ed.cursor_row], ed.cursor_col);
                let tail = ed.lines[ed.cursor_row].split_off(b);
                ed.lines[ed.cursor_row].push_str(parts[0]);
                let mut insert_at = ed.cursor_row + 1;
                for mid in &parts[1..parts.len() - 1] {
                    ed.lines.insert(insert_at, (*mid).to_string());
                    insert_at += 1;
                }
                let last_part = parts[parts.len() - 1];
                let final_line = format!("{last_part}{tail}");
                ed.lines.insert(insert_at, final_line);
                ed.cursor_row = insert_at;
                ed.cursor_col = last_part.chars().count();
            }
            ed.dirty = true;
        });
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
        let (s, e) = self.active_edit_range();
        self.with_undo_range(s, e, |ed| {
            ed.delete_selection_raw();
            let byte_idx = char_to_byte_idx(&ed.lines[ed.cursor_row], ed.cursor_col);
            ed.lines[ed.cursor_row].insert(byte_idx, c);
            ed.cursor_col += 1;
            ed.dirty = true;
        });
    }

    fn insert_str(&mut self, s: &str) {
        let (start, end) = self.active_edit_range();
        self.with_undo_range(start, end, |ed| {
            ed.delete_selection_raw();
            let byte_idx = char_to_byte_idx(&ed.lines[ed.cursor_row], ed.cursor_col);
            ed.lines[ed.cursor_row].insert_str(byte_idx, s);
            ed.cursor_col += s.chars().count();
            ed.dirty = true;
        });
    }

    fn insert_newline_auto_indent(&mut self) {
        let (s, e) = self.active_edit_range();
        self.with_undo_range(s, e, |ed| {
            ed.delete_selection_raw();
            let byte_idx = char_to_byte_idx(&ed.lines[ed.cursor_row], ed.cursor_col);
            let indent: String = ed.lines[ed.cursor_row]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .take(ed.cursor_col)
                .collect();
            let tail = ed.lines[ed.cursor_row].split_off(byte_idx);
            let indent_chars = indent.chars().count();
            let new_line = format!("{indent}{tail}");
            ed.cursor_row += 1;
            ed.lines.insert(ed.cursor_row, new_line);
            ed.cursor_col = indent_chars;
            ed.dirty = true;
        });
    }

    fn indent_selected_lines(&mut self) {
        let (start, end) = self.selected_line_bounds();
        self.with_undo_range(start, end + 1, |ed| {
            for line in &mut ed.lines[start..=end] {
                line.insert_str(0, "    ");
            }
            if let Some((ar, ac)) = ed.selection_anchor
                && ar >= start
                && ar <= end
            {
                ed.selection_anchor = Some((ar, ac + 4));
            }
            if ed.cursor_row >= start && ed.cursor_row <= end {
                ed.cursor_col += 4;
            }
            ed.dirty = true;
        });
    }

    fn unindent_lines(&mut self) {
        let (start, end) = self.selected_line_bounds();
        let mut any_changed = false;
        self.with_undo_range(start, end + 1, |ed| {
            for row in start..=end {
                let line = &mut ed.lines[row];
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
                    if row == ed.cursor_row {
                        ed.cursor_col = ed.cursor_col.saturating_sub(removed);
                    }
                    if let Some((ar, ac)) = ed.selection_anchor
                        && ar == row
                    {
                        ed.selection_anchor = Some((ar, ac.saturating_sub(removed)));
                    }
                }
            }
            if any_changed {
                ed.dirty = true;
            }
        });
        if !any_changed {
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

        self.with_undo_range(start, end + 1, |ed| {
            for row in start..=end {
                let line = &mut ed.lines[row];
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
                        line.replace_range(
                            indent_bytes..indent_bytes + prefix_with_space.len(),
                            "",
                        );
                        if row == ed.cursor_row {
                            ed.cursor_col = ed
                                .cursor_col
                                .saturating_sub(prefix_with_space.chars().count());
                        }
                    } else if line[indent_bytes..].starts_with(prefix) {
                        line.replace_range(indent_bytes..indent_bytes + prefix.len(), "");
                        if row == ed.cursor_row {
                            ed.cursor_col = ed.cursor_col.saturating_sub(prefix.chars().count());
                        }
                    }
                } else {
                    line.insert_str(indent_bytes, &prefix_with_space);
                    if row == ed.cursor_row {
                        ed.cursor_col += prefix_with_space.chars().count();
                    }
                }
            }
            ed.dirty = true;
            ed.clamp_cursor();
        });
    }

    fn move_lines_up(&mut self) {
        let (start, end) = self.selected_line_bounds();
        if start == 0 {
            return;
        }
        self.with_undo_range(start - 1, end + 1, |ed| {
            let above = ed.lines.remove(start - 1);
            ed.lines.insert(end, above);
            ed.cursor_row -= 1;
            if let Some((ar, ac)) = ed.selection_anchor {
                ed.selection_anchor = Some((ar.saturating_sub(1), ac));
            }
            ed.dirty = true;
        });
    }

    fn move_lines_down(&mut self) {
        let (start, end) = self.selected_line_bounds();
        if end + 1 >= self.lines.len() {
            return;
        }
        self.with_undo_range(start, end + 2, |ed| {
            let below = ed.lines.remove(end + 1);
            ed.lines.insert(start, below);
            ed.cursor_row += 1;
            if let Some((ar, ac)) = ed.selection_anchor {
                ed.selection_anchor = Some(((ar + 1).min(ed.lines.len() - 1), ac));
            }
            ed.dirty = true;
        });
    }

    fn backspace(&mut self) {
        if self.selection_range().is_some() {
            let (s, e) = self.active_edit_range();
            self.with_undo_range(s, e, |ed| {
                ed.delete_selection_raw();
                ed.dirty = true;
            });
            return;
        }
        if self.cursor_col > 0 {
            let row = self.cursor_row;
            self.with_undo_range(row, row + 1, |ed| {
                let start = char_to_byte_idx(&ed.lines[row], ed.cursor_col - 1);
                let end = char_to_byte_idx(&ed.lines[row], ed.cursor_col);
                ed.lines[row].replace_range(start..end, "");
                ed.cursor_col -= 1;
                ed.dirty = true;
            });
        } else if self.cursor_row > 0 {
            let row = self.cursor_row;
            self.with_undo_range(row - 1, row + 1, |ed| {
                let cur = ed.lines.remove(row);
                ed.cursor_row -= 1;
                let prev_len = ed.line_char_len(ed.cursor_row);
                ed.lines[ed.cursor_row].push_str(&cur);
                ed.cursor_col = prev_len;
                ed.dirty = true;
            });
        }
    }

    fn delete_char(&mut self) {
        if self.selection_range().is_some() {
            let (s, e) = self.active_edit_range();
            self.with_undo_range(s, e, |ed| {
                ed.delete_selection_raw();
                ed.dirty = true;
            });
            return;
        }
        let len = self.line_char_len(self.cursor_row);
        if self.cursor_col < len {
            let row = self.cursor_row;
            self.with_undo_range(row, row + 1, |ed| {
                let start = char_to_byte_idx(&ed.lines[row], ed.cursor_col);
                let end = char_to_byte_idx(&ed.lines[row], ed.cursor_col + 1);
                ed.lines[row].replace_range(start..end, "");
                ed.dirty = true;
            });
        } else if self.cursor_row + 1 < self.lines.len() {
            let row = self.cursor_row;
            self.with_undo_range(row, row + 2, |ed| {
                let next = ed.lines.remove(row + 1);
                ed.lines[row].push_str(&next);
                ed.dirty = true;
            });
        }
    }

    fn delete_current_line(&mut self) {
        let row = self.cursor_row;
        self.with_undo_range(row, row + 1, |ed| {
            ed.selection_anchor = None;
            if ed.lines.len() == 1 {
                ed.lines[0].clear();
                ed.cursor_col = 0;
            } else {
                ed.lines.remove(row);
                ed.clamp_cursor();
            }
            ed.dirty = true;
        });
        self.status_hint = Some("Deleted line".to_string());
    }

    fn duplicate_current_line(&mut self) {
        let row = self.cursor_row;
        self.with_undo_range(row, row + 1, |ed| {
            ed.selection_anchor = None;
            let copy = ed.lines[row].clone();
            ed.cursor_row += 1;
            ed.lines.insert(ed.cursor_row, copy);
            ed.dirty = true;
        });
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

    #[test]
    fn delta_undo_stores_only_modified_lines_and_roundtrips_cleanly() {
        let mut content = String::new();
        for i in 0..1000 {
            content.push_str(&format!("line_{i:04} = value_{i:04}\n"));
        }
        let mut ed = MiniEditor::from_bytes(
            "big.toml".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/big.toml")),
            content.as_bytes(),
        )
        .unwrap();

        ed.cursor_row = 500;
        ed.cursor_col = 0;
        for ch in "hello".chars() {
            ed.handle_key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE), 20);
        }
        assert!(ed.lines[500].starts_with("helloline_0500"));
        assert!(ed.has_pending_validation());

        // Each of the 5 single-line edits must store only 1 line, never 1000.
        let stored_lines: usize = ed.undo_stack.iter().map(|d| d.old_lines.len()).sum();
        assert_eq!(stored_lines, 5, "expected O(1) lines per undo delta");

        for _ in 0..5 {
            ed.handle_key(KeyEvent::new(KeyCode::Char('z'), KeyModifiers::CONTROL), 20);
        }
        assert_eq!(ed.lines[500], "line_0500 = value_0500");

        for _ in 0..5 {
            ed.handle_key(KeyEvent::new(KeyCode::Char('y'), KeyModifiers::CONTROL), 20);
        }
        assert!(ed.lines[500].starts_with("helloline_0500"));
    }

    #[test]
    fn unicode_case_folding_search_and_replace_does_not_drift_indices() {
        // 'İ' (U+0130) expands to 2 chars ("i\u{307}") under `.to_lowercase()`.
        let mut ed = MiniEditor::from_bytes(
            "unicode.txt".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/unicode.txt")),
            "İSTANBUL foo bar FOO\n".as_bytes(),
        )
        .unwrap();

        let matches = find_matches_in_line(&ed.lines[0], "foo", false, false);
        assert_eq!(matches, vec![(9, 12), (17, 20)]);

        let replaced = ed.replace_all("foo", "baz");
        assert_eq!(replaced, 2);
        assert_eq!(ed.lines[0], "İSTANBUL baz bar baz");
    }

    #[test]
    fn ssh_config_detection_and_indented_comment_highlighting() {
        assert_eq!(
            SyntaxKind::detect_for_path("proxmox", "/home/dev/.ssh/config.d/proxmox"),
            SyntaxKind::SshConfig
        );
        assert_eq!(
            SyntaxKind::detect_for_path("ssh-config", "/tmp/examples/ssh-config"),
            SyntaxKind::SshConfig
        );
        assert_eq!(
            SyntaxKind::detect_for_path("config.local", "/home/dev/.ssh/config.local"),
            SyntaxKind::SshConfig
        );

        let sample = "\
Host lab1-proxmox-n01
    HostName 192.168.1.7
    Port 22
    User root
    # IdentityFile ~/.ssh/id_ed25519_gitlab
";
        // Even a plain filename outside ~/.ssh/ is detected as SSH Config from its content.
        let ed = MiniEditor::from_bytes(
            "config".into(),
            EditorTarget::LocalFile(PathBuf::from("/tmp/config")),
            sample.as_bytes(),
        )
        .unwrap();
        assert_eq!(ed.syntax, SyntaxKind::SshConfig);

        let comment_line = &ed.lines[4];
        let styles = crate::ui::editor_syntax::style_line_chars(
            comment_line,
            ed.syntax,
            "",
            false,
            false,
            crate::ui::theme::bg_surface(),
        );
        let expected_fg = Some(crate::ui::theme::text_muted());
        assert!(
            styles.iter().all(|s| s.fg == expected_fg
                && s.add_modifier.contains(ratatui::style::Modifier::ITALIC)),
            "indented `# IdentityFile` must be styled as an italic muted comment: {styles:?}"
        );
    }
}
