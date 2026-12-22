pub mod client;
pub mod editor;
pub mod local;
pub mod sync;
pub mod transport;

use chrono::{DateTime, Local};

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub is_parent: bool,
    pub size: u64,
    pub modified: Option<DateTime<Local>>,
    pub mode: u32,
    pub permissions: String,
}

impl FileEntry {
    pub fn octal_mode(&self) -> String {
        format!("{:04o}", self.mode & 0o7777)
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

pub fn sort_entries(entries: &mut [FileEntry], sort: SftpSort) {
    entries.sort_by(|a, b| {
        b.is_parent
            .cmp(&a.is_parent)
            .then_with(|| b.is_dir.cmp(&a.is_dir))
            .then_with(|| match sort {
                SftpSort::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
                SftpSort::SizeDesc => b
                    .size
                    .cmp(&a.size)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
                SftpSort::ModifiedDesc => b
                    .modified
                    .cmp(&a.modified)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
            })
    });
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    Upload,
    Download,
}

impl TransferDirection {
    pub fn arrow(self) -> &'static str {
        match self {
            Self::Upload => "↑ Upload",
            Self::Download => "↓ Download",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TransferProgress {
    pub direction: TransferDirection,
    pub file_name: String,
    pub transferred: u64,
    pub total: u64,
    pub item_index: usize,
    pub item_count: usize,
    pub bytes_per_sec: f64,
    pub eta_secs: Option<u64>,
}

impl TransferProgress {
    pub fn ratio(&self) -> f64 {
        if self.total == 0 {
            1.0
        } else {
            (self.transferred as f64 / self.total as f64).clamp(0.0, 1.0)
        }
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
            size,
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
}
