pub mod client;
pub mod diff;
pub mod editor;
pub mod find;
pub mod local;
pub mod session;
mod side_by_side;
pub mod sync;
pub mod sync_run;
pub mod transport;

use std::collections::HashMap;

use chrono::{DateTime, Local};

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_parent: bool,
    /// Synthetic `[hidden]` rollup row shown in Disk Usage (`w`) mode when dotfiles are hidden.
    pub is_hidden_summary: bool,
    pub size: u64,
    /// Actual allocated disk bytes (`st_blocks * 512` on Unix) when known locally.
    pub disk_usage: Option<u64>,
    pub modified: Option<DateTime<Local>>,
    pub mode: u32,
    pub permissions: String,
}

impl FileEntry {
    pub fn octal_mode(&self) -> String {
        format!("{:04o}", self.mode & 0o7777)
    }

    /// True for synthetic rows (`..` and `[hidden]`) that are not real filesystem entries.
    pub fn is_special(&self) -> bool {
        self.is_parent || self.is_hidden_summary
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SftpSort {
    Name,
    SizeDesc,
    ModifiedDesc,
}

impl SftpSort {
    pub fn next(self) -> Self {
        match self {
            Self::Name => Self::SizeDesc,
            Self::SizeDesc => Self::ModifiedDesc,
            Self::ModifiedDesc => Self::Name,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Name => "Name",
            Self::SizeDesc => "Size ↓",
            Self::ModifiedDesc => "Modified ↓",
        }
    }
}

pub fn effective_entry_size(entry: &FileEntry, dir_sizes: &HashMap<String, u64>) -> u64 {
    if entry.is_parent {
        0
    } else if entry.is_hidden_summary {
        entry.size
    } else if entry.is_symlink && entry.is_dir {
        0
    } else if entry.is_dir {
        dir_sizes.get(&entry.path).copied().unwrap_or(0)
    } else {
        entry.size
    }
}

/// Allocated disk space for an entry in Disk Usage (`w`) mode:
/// - `..` -> 0
/// - `[hidden]` summary -> its precomputed rollup bytes
/// - symlinks (to file or dir) -> own link blocks (typically 0), never their target
/// - directories -> measured recursive disk usage from `dir_sizes`
/// - regular files -> `disk_usage` (`st_blocks * 512` locally) or `size` when unavailable
pub fn entry_disk_usage(entry: &FileEntry, dir_sizes: &HashMap<String, u64>) -> u64 {
    if entry.is_parent {
        0
    } else if entry.is_hidden_summary {
        entry.size
    } else if entry.is_symlink {
        entry.disk_usage.unwrap_or(0)
    } else if entry.is_dir {
        dir_sizes.get(&entry.path).copied().unwrap_or(0)
    } else {
        entry.disk_usage.unwrap_or(entry.size)
    }
}

pub fn sort_entries(entries: &mut [FileEntry], sort: SftpSort) {
    sort_entries_with_sizes(entries, sort, &HashMap::new(), false);
}

pub fn sort_entries_with_sizes(
    entries: &mut [FileEntry],
    sort: SftpSort,
    dir_sizes: &HashMap<String, u64>,
    whale_mode: bool,
) {
    let use_measured = sort == SftpSort::SizeDesc && (whale_mode || !dir_sizes.is_empty());
    let size_of = |e: &FileEntry| {
        if whale_mode {
            entry_disk_usage(e, dir_sizes)
        } else {
            effective_entry_size(e, dir_sizes)
        }
    };
    entries.sort_by(|a, b| {
        b.is_parent
            .cmp(&a.is_parent)
            .then_with(|| {
                if use_measured {
                    std::cmp::Ordering::Equal
                } else {
                    b.is_hidden_summary
                        .cmp(&a.is_hidden_summary)
                        .then_with(|| b.is_dir.cmp(&a.is_dir))
                }
            })
            .then_with(|| match sort {
                SftpSort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SftpSort::SizeDesc => size_of(b)
                    .cmp(&size_of(a))
                    .then_with(|| b.is_hidden_summary.cmp(&a.is_hidden_summary))
                    .then_with(|| b.is_dir.cmp(&a.is_dir))
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
                SftpSort::ModifiedDesc => b
                    .modified
                    .cmp(&a.modified)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            })
    });
}

/// Parse a size comparison token like `>10M`, `<500K`, `>=1G`, `<2.5MB`.
/// Returns `(is_greater, threshold_bytes)`.
pub fn parse_size_filter_token(token: &str) -> Option<(bool, u64)> {
    let (is_gt, rest) = if let Some(r) = token.strip_prefix(">=") {
        (true, r)
    } else if let Some(r) = token.strip_prefix('>') {
        (true, r)
    } else if let Some(r) = token.strip_prefix("<=") {
        (false, r)
    } else {
        (false, token.strip_prefix('<')?)
    };
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let split = rest
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(rest.len());
    let num_str = &rest[..split];
    let unit = rest[split..].trim().to_ascii_uppercase();
    let val: f64 = num_str.parse().ok()?;
    if val < 0.0 || !val.is_finite() {
        return None;
    }
    let mult: f64 = match unit.as_str() {
        "" | "B" => 1.0,
        "K" | "KB" | "KIB" => 1024.0,
        "M" | "MB" | "MIB" => 1024.0 * 1024.0,
        "G" | "GB" | "GIB" => 1024.0 * 1024.0 * 1024.0,
        "T" | "TB" | "TIB" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        _ => return None,
    };
    Some((is_gt, (val * mult) as u64))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreserveAttrs {
    pub permissions: bool,
    pub timestamps: bool,
}

impl Default for PreserveAttrs {
    fn default() -> Self {
        Self {
            permissions: true,
            timestamps: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FollowDelta {
    Unchanged,
    Appended { bytes: Vec<u8>, new_offset: u64 },
    Truncated { bytes: Vec<u8>, new_offset: u64 },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TransferOp {
    #[default]
    Copy,
    Move,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    UploadToLeft,
    Download,
    LocalLeftToRight,
    LocalRightToLeft,
    LocalToCurrent,
    RemoteLeftToRight,
    RemoteRightToLeft,
}

impl TransferDirection {
    pub fn arrow(self) -> &'static str {
        self.arrow_for(TransferOp::Copy)
    }

    pub fn arrow_for(self, op: TransferOp) -> &'static str {
        match (self, op) {
            (Self::Upload | Self::UploadToLeft, TransferOp::Copy) => "↑ Upload",
            (Self::Download, TransferOp::Copy) => "↓ Download",
            (Self::LocalLeftToRight | Self::LocalToCurrent, TransferOp::Copy) => "→ Copy",
            (Self::LocalRightToLeft, TransferOp::Copy) => "← Copy",
            (Self::RemoteLeftToRight, TransferOp::Copy) => "→ Remote",
            (Self::RemoteRightToLeft, TransferOp::Copy) => "← Remote",
            (Self::Upload | Self::UploadToLeft, TransferOp::Move) => "↑ Move",
            (Self::Download, TransferOp::Move) => "↓ Move",
            (Self::LocalLeftToRight | Self::LocalToCurrent, TransferOp::Move) => "→ Move",
            (Self::LocalRightToLeft, TransferOp::Move) => "← Move",
            (Self::RemoteLeftToRight, TransferOp::Move) => "→ Move",
            (Self::RemoteRightToLeft, TransferOp::Move) => "← Move",
        }
    }

    pub fn is_local(self) -> bool {
        matches!(
            self,
            Self::LocalLeftToRight | Self::LocalRightToLeft | Self::LocalToCurrent
        )
    }

    pub fn is_remote_to_remote(self) -> bool {
        matches!(self, Self::RemoteLeftToRight | Self::RemoteRightToLeft)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileTotal {
    pub files: usize,
    pub bytes: u64,
}

impl FileTotal {
    pub fn add(&mut self, bytes: u64) {
        self.files += 1;
        self.bytes += bytes;
    }
}

/// What a transfer has to copy in all, everything inside its directories included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferSize {
    /// Directories are still being read, while the copy goes on.
    Counting,
    Known(FileTotal),
    Unknown,
}

#[derive(Debug, Clone)]
pub struct TransferProgress {
    pub direction: TransferDirection,
    /// The file being copied, how much of it is done and its size.
    pub file_name: String,
    pub transferred: u64,
    pub total: u64,
    /// Files finished so far, and all the bytes copied.
    pub copied: FileTotal,
    pub size: TransferSize,
    pub bytes_per_sec: f64,
    pub eta_secs: Option<u64>,
}

impl TransferProgress {
    /// How much of the whole transfer is done, 0 as long as its size is not known.
    pub fn ratio(&self) -> f64 {
        let (done, all) = match self.size {
            TransferSize::Known(size) if size.bytes > 0 => (self.copied.bytes, size.bytes),
            TransferSize::Known(size) => (self.copied.files as u64, size.files as u64),
            TransferSize::Counting | TransferSize::Unknown => return 0.0,
        };
        (done as f64 / all.max(1) as f64).clamp(0.0, 1.0)
    }

    pub fn file_ratio(&self) -> f64 {
        (self.transferred as f64 / self.total.max(1) as f64).clamp(0.0, 1.0)
    }

    pub fn speed_label(&self) -> String {
        if self.bytes_per_sec <= 0.0 {
            "—".to_string()
        } else {
            format!("{}/s", format_size(self.bytes_per_sec as u64))
        }
    }

    pub fn eta_label(&self) -> String {
        match self.eta_secs {
            Some(secs) if secs >= 3600 => {
                format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
            }
            Some(secs) if secs >= 60 => format!("{}m{:02}s", secs / 60, secs % 60),
            Some(secs) => format!("{secs}s"),
            None => "—".to_string(),
        }
    }
}

pub fn parse_octal_mode(raw: &str) -> Result<u32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4 || !trimmed.chars().all(|c| ('0'..='7').contains(&c))
    {
        return Err(format!(
            "Invalid octal mode '{trimmed}' (expected 3 or 4 octal digits like 644 or 0755)"
        ));
    }
    u32::from_str_radix(trimmed, 8).map_err(|_| format!("Invalid octal mode '{trimmed}'"))
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64;
    let mut unit = 0;
    while val >= 1024.0 && unit < UNITS.len() - 1 {
        val /= 1024.0;
        unit += 1;
    }
    format!("{val:.1} {}", UNITS[unit])
}

pub fn format_unix_mode(mode: u32, is_dir: bool, is_symlink: bool) -> String {
    let kind = if is_symlink {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    };
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    let mut s = String::with_capacity(10);
    s.push(kind);
    for (mask, ch) in bits {
        s.push(if mode & mask != 0 { ch } else { '-' });
    }
    s
}

pub fn join_remote_path(dir: &str, name: &str) -> String {
    if dir == "/" {
        format!("/{name}")
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

pub fn parent_remote_path(dir: &str) -> String {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        return "/".to_string();
    }
    match trimmed.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(idx) => trimmed[..idx].to_string(),
    }
}

/// Smart-case glob matcher supporting `*`, `?`, `[abc]`/`[!abc]`/`[a-z]`, and `{a,b}` alternatives.
/// Patterns without uppercase characters match case-insensitively; patterns with any uppercase
/// character match case-sensitively.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return false;
    }
    let case_sensitive = trimmed.chars().any(|c| c.is_uppercase());
    glob_match_with_case(trimmed, text, case_sensitive)
}

pub fn glob_match_with_case(pattern: &str, text: &str, case_sensitive: bool) -> bool {
    let alternatives = expand_braces(pattern);
    if case_sensitive {
        let t: Vec<char> = text.chars().collect();
        alternatives
            .iter()
            .any(|alt| glob_chars(&alt.chars().collect::<Vec<_>>(), &t))
    } else {
        let t: Vec<char> = text.to_lowercase().chars().collect();
        alternatives
            .iter()
            .any(|alt| glob_chars(&alt.to_lowercase().chars().collect::<Vec<_>>(), &t))
    }
}

fn expand_braces(pattern: &str) -> Vec<String> {
    let Some(open) = pattern.find('{') else {
        return vec![pattern.to_string()];
    };
    let rest = &pattern[open + 1..];
    let Some(close_rel) = rest.find('}') else {
        return vec![pattern.to_string()];
    };
    let prefix = &pattern[..open];
    let body = &rest[..close_rel];
    let suffix = &rest[close_rel + 1..];
    let mut out = Vec::new();
    for part in body.split(',') {
        let combined = format!("{prefix}{part}{suffix}");
        out.extend(expand_braces(&combined));
    }
    out
}

fn glob_chars(pat: &[char], text: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_pi: Option<usize> = None;
    let mut star_ti: usize = 0;

    while ti < text.len() {
        if pi < pat.len() && pat[pi] == '*' {
            star_pi = Some(pi);
            star_ti = ti;
            pi += 1;
        } else if pi < pat.len() && pat[pi] == '?' {
            pi += 1;
            ti += 1;
        } else if pi < pat.len() && pat[pi] == '[' {
            if let Some((matched, next_pi)) = match_char_class(pat, pi, text[ti]) {
                if matched {
                    pi = next_pi;
                    ti += 1;
                    continue;
                }
            } else if pat[pi] == text[ti] {
                pi += 1;
                ti += 1;
                continue;
            }
            if let Some(sp) = star_pi {
                pi = sp + 1;
                star_ti += 1;
                ti = star_ti;
            } else {
                return false;
            }
        } else if pi < pat.len() && pat[pi] == text[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            pi = sp + 1;
            star_ti += 1;
            ti = star_ti;
        } else {
            return false;
        }
    }

    while pi < pat.len() && pat[pi] == '*' {
        pi += 1;
    }
    pi == pat.len()
}

fn match_char_class(pat: &[char], start: usize, ch: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    if i >= pat.len() {
        return None;
    }
    let negate = pat[i] == '!' || pat[i] == '^';
    if negate {
        i += 1;
    }
    let mut matched = false;
    let first = i;
    while i < pat.len() {
        if pat[i] == ']' && i > first {
            return Some((if negate { !matched } else { matched }, i + 1));
        }
        if i + 2 < pat.len() && pat[i + 1] == '-' && pat[i + 2] != ']' {
            if ch >= pat[i] && ch <= pat[i + 2] {
                matched = true;
            }
            i += 3;
        } else {
            if ch == pat[i] {
                matched = true;
            }
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_path_helpers_handle_root_and_nested() {
        assert_eq!(join_remote_path("/", "etc"), "/etc");
        assert_eq!(join_remote_path("/var/log", "syslog"), "/var/log/syslog");
        assert_eq!(parent_remote_path("/var/log/syslog"), "/var/log");
        assert_eq!(parent_remote_path("/etc"), "/");
        assert_eq!(parent_remote_path("/"), "/");
    }

    #[test]
    fn formats_size_and_unix_mode() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_unix_mode(0o755, true, false), "drwxr-xr-x");
        assert_eq!(format_unix_mode(0o644, false, false), "-rw-r--r--");
    }

    #[test]
    fn parses_octal_modes() {
        assert_eq!(parse_octal_mode("644").unwrap(), 0o644);
        assert_eq!(parse_octal_mode("0755").unwrap(), 0o755);
        assert!(parse_octal_mode("888").is_err());
        assert!(parse_octal_mode("").is_err());
        assert!(parse_octal_mode("07555").is_err());
    }

    #[test]
    fn sorts_entries_keeping_parent_and_dirs_first() {
        let make = |name: &str, is_dir: bool, is_parent: bool, size: u64| FileEntry {
            name: name.into(),
            path: name.into(),
            is_dir,
            is_symlink: false,
            is_parent,
            is_hidden_summary: false,
            size,
            disk_usage: None,
            modified: None,
            mode: 0o644,
            permissions: "-rw-r--r--".into(),
        };
        let mut list = vec![
            make("small.txt", false, false, 10),
            make("big.log", false, false, 9999),
            make("alpha", true, false, 0),
            make("..", true, true, 0),
        ];
        sort_entries(&mut list, SftpSort::SizeDesc);
        assert_eq!(list[0].name, "..");
        assert_eq!(list[1].name, "alpha");
        assert_eq!(list[2].name, "big.log");
        assert_eq!(list[3].name, "small.txt");
    }

    #[test]
    fn glob_match_supports_wildcards_braces_classes_and_smart_case() {
        assert!(glob_match("*.log", "app.log"));
        assert!(glob_match("*.log", "APP.LOG")); // smart-case: lowercase pattern is case-insensitive
        assert!(!glob_match("*.LOG", "app.log")); // uppercase in pattern -> case-sensitive
        assert!(glob_match("*.LOG", "app.LOG"));
        assert!(glob_match("*.{yml,yaml}", "docker-compose.yaml"));
        assert!(glob_match("*.{yml,yaml}", "ci.yml"));
        assert!(!glob_match("*.{yml,yaml}", "ci.toml"));
        assert!(glob_match("file_?.txt", "file_1.txt"));
        assert!(!glob_match("file_?.txt", "file_12.txt"));
        assert!(glob_match("log_[0-9].txt", "log_7.txt"));
        assert!(!glob_match("log_[!0-9].txt", "log_7.txt"));
        assert!(glob_match("log_[!0-9].txt", "log_a.txt"));
        assert!(!glob_match("", "anything"));
    }

    #[test]
    fn parses_size_filter_tokens_and_sorts_with_measured_dir_sizes() {
        assert_eq!(
            parse_size_filter_token(">10M"),
            Some((true, 10 * 1024 * 1024))
        );
        assert_eq!(parse_size_filter_token("<500K"), Some((false, 500 * 1024)));
        assert_eq!(
            parse_size_filter_token(">=2G"),
            Some((true, 2 * 1024 * 1024 * 1024))
        );
        assert_eq!(parse_size_filter_token("invalid"), None);

        let make = |name: &str, is_dir: bool, size: u64| FileEntry {
            name: name.into(),
            path: format!("/tmp/{name}"),
            is_dir,
            is_symlink: false,
            is_parent: false,
            is_hidden_summary: false,
            size,
            disk_usage: None,
            modified: None,
            mode: 0o644,
            permissions: "-rw-r--r--".into(),
        };
        let mut list = vec![
            make("small_dir", true, 0),
            make("big_file.bin", false, 5000),
            make("huge_dir", true, 0),
        ];
        let mut sizes = HashMap::new();
        sizes.insert("/tmp/small_dir".to_string(), 100);
        sizes.insert("/tmp/huge_dir".to_string(), 9000);

        sort_entries_with_sizes(&mut list, SftpSort::SizeDesc, &sizes, true);
        assert_eq!(list[0].name, "huge_dir");
        assert_eq!(list[1].name, "big_file.bin");
        assert_eq!(list[2].name, "small_dir");
    }
}
