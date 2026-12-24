use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use chrono::Local;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyFailureKind {
    FirstConnection,
    ChangedHostKey,
    AuthFailure,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyDiagnostic {
    pub kind: HostKeyFailureKind,
    pub alias: String,
    pub target: String,
    pub port: u16,
    pub known_hosts_path: Option<PathBuf>,
    pub line_number: Option<usize>,
    pub key_type: Option<String>,
    pub presented_fingerprint: Option<String>,
    pub raw_error: String,
}

impl HostKeyDiagnostic {
    pub fn can_safely_remove(&self) -> bool {
        self.kind == HostKeyFailureKind::ChangedHostKey
            && self.known_hosts_path.is_some()
            && self.line_number.is_some_and(|n| n >= 1)
    }

    pub fn verification_hint(&self) -> String {
        let host = self
            .target
            .split_once('@')
            .map(|(_, h)| h)
            .unwrap_or(&self.target);
        if self.port == 22 {
            format!(
                "Verify out-of-band (console / provider / admin), e.g. on the server run: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub (target: {host})"
            )
        } else {
            format!(
                "Verify out-of-band (console / provider / admin), e.g. on the server run: ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub (target: [{host}]:{})",
                self.port
            )
        }
    }
}

/// Classify an SSH error into FirstConnection, ChangedHostKey, AuthFailure, or Other.
pub fn classify_ssh_failure(raw_stderr: &str) -> HostKeyFailureKind {
    let lower = raw_stderr.to_ascii_lowercase();
    if lower.contains("remote host identification has changed")
        || lower.contains("offending ")
        || lower.contains("man-in-the-middle")
    {
        HostKeyFailureKind::ChangedHostKey
    } else if lower.contains("authenticity of host")
        || lower.contains("host key verification failed")
        || lower.contains("no ed25519 host key is known")
        || lower.contains("no ecdsa host key is known")
        || lower.contains("no rsa host key is known")
    {
        HostKeyFailureKind::FirstConnection
    } else if lower.contains("permission denied")
        || lower.contains("authentication failed")
        || lower.contains("publickey")
    {
        HostKeyFailureKind::AuthFailure
    } else {
        HostKeyFailureKind::Other
    }
}

/// Parse OpenSSH `REMOTE HOST IDENTIFICATION HAS CHANGED` details from stderr.
///
/// Extracts `Offending <TYPE> key in <PATH>:<LINE>` and any `SHA256:...` fingerprint.
pub fn parse_changed_host_key(
    raw_stderr: &str,
    alias: &str,
    target: &str,
    port: u16,
) -> Option<HostKeyDiagnostic> {
    if classify_ssh_failure(raw_stderr) != HostKeyFailureKind::ChangedHostKey {
        return None;
    }

    let mut known_hosts_path: Option<PathBuf> = None;
    let mut line_number: Option<usize> = None;
    let mut key_type: Option<String> = None;
    let mut presented_fingerprint: Option<String> = None;

    for line in raw_stderr.lines() {
        let trimmed = line.trim();
        // e.g. "Offending ED25519 key in /home/user/.ssh/known_hosts:42"
        // or   "Offending key for IP in /home/user/.ssh/known_hosts:17"
        if let Some(rest) = trimmed.strip_prefix("Offending ")
            && let Some((before_in, after_in)) = rest.split_once(" in ")
        {
            if key_type.is_none()
                && let Some(kt) = before_in.strip_suffix(" key")
                && !kt.contains(' ')
            {
                key_type = Some(kt.trim().to_string());
            }
            if known_hosts_path.is_none()
                && let Some((path_part, line_part)) = after_in.trim().rsplit_once(':')
                && let Ok(n) = line_part.trim().parse::<usize>()
                && n >= 1
            {
                known_hosts_path = Some(PathBuf::from(path_part.trim()));
                line_number = Some(n);
            }
        }

        // e.g. "ED25519 key fingerprint is SHA256:abcdef..."
        // or   "The fingerprint for the ED25519 key sent by the remote host is\nSHA256:..."
        if let Some(pos) = trimmed.find("SHA256:") {
            let fp = trimmed[pos..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('.');
            if !fp.is_empty() {
                presented_fingerprint = Some(fp.to_string());
            }
        }
    }

    Some(HostKeyDiagnostic {
        kind: HostKeyFailureKind::ChangedHostKey,
        alias: alias.to_string(),
        target: target.to_string(),
        port,
        known_hosts_path,
        line_number,
        key_type,
        presented_fingerprint,
        raw_error: raw_stderr.trim().to_string(),
    })
}

/// Safely back up `known_hosts` and remove ONLY the single 1-indexed offending line.
///
/// Spec §9:
/// - Never deletes anything automatically (caller must obtain explicit user verification + confirmation).
/// - If path or line number is ambiguous/out-of-bounds, or if backup fails, leaves file untouched.
pub fn remove_known_hosts_entry_safely(diag: &HostKeyDiagnostic) -> anyhow::Result<PathBuf> {
    if diag.kind != HostKeyFailureKind::ChangedHostKey {
        bail!("Diagnostic is not a changed host key error");
    }
    let Some(path) = &diag.known_hosts_path else {
        bail!("Ambiguous known_hosts location — refusing to modify file automatically");
    };
    let Some(line_num) = diag.line_number.filter(|&n| n >= 1) else {
        bail!("Ambiguous known_hosts line number — refusing to modify file automatically");
    };
    if !path.is_file() {
        bail!("known_hosts file does not exist: {}", path.display());
    }

    let content =
        fs::read_to_string(path).with_context(|| format!("Failed to read {}", path.display()))?;
    let mut lines: Vec<&str> = content.lines().collect();
    if line_num > lines.len() {
        bail!(
            "Line {line_num} is out of range for {} ({} lines) — refusing to modify",
            path.display(),
            lines.len()
        );
    }
    let target_line = lines[line_num - 1].trim();
    if target_line.is_empty() || target_line.starts_with('#') {
        bail!(
            "Line {line_num} of {} is blank or a comment — refusing to modify",
            path.display()
        );
    }

    // 1. Mandatory backup BEFORE any modification; abort on failure.
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let backup_dir = parent.join(".ethyr-backups");
    fs::create_dir_all(&backup_dir)
        .with_context(|| format!("Failed to create backup directory {}", backup_dir.display()))?;
    let stem = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("known_hosts");
    let ts = Local::now().format("%Y%m%d-%H%M%S-%3f");
    let backup_path = backup_dir.join(format!("{stem}.{ts}.bak"));
    fs::copy(path, &backup_path).with_context(|| {
        format!(
            "Backup failed ({} -> {}); leaving known_hosts untouched",
            path.display(),
            backup_path.display()
        )
    })?;

    // 2. Remove ONLY the identified entry line and write atomically with 0o600 permissions.
    lines.remove(line_num - 1);
    let mut updated = lines.join("\n");
    if content.ends_with('\n') || !updated.is_empty() {
        updated.push('\n');
    }

    let mut tmp = tempfile::Builder::new()
        .prefix(".ethyr-kh-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tmp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    tmp.write_all(updated.as_bytes())?;
    tmp.as_file().sync_all()?;
    tmp.persist(path)
        .map_err(|e| anyhow::anyhow!("Failed to replace {}: {}", path.display(), e.error))?;

    Ok(backup_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_changed_host_key_and_removes_only_offending_line_with_backup() {
        let dir = tempfile::tempdir().unwrap();
        let kh = dir.path().join("known_hosts");
        fs::write(
            &kh,
            "10.0.0.1 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA1\n\
             10.0.0.2 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA2\n\
             10.0.0.3 ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAA3\n",
        )
        .unwrap();

        let stderr = format!(
            "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
             @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n\
             @@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
             The fingerprint for the ED25519 key sent by the remote host is\n\
             SHA256:abc123XYZfingerprint.\n\
             Offending ED25519 key in {}:2\n\
             Host key for 10.0.0.2 has changed and you have requested strict checking.\n",
            kh.display()
        );

        let diag = parse_changed_host_key(&stderr, "api-prod", "deploy@10.0.0.2", 22).unwrap();
        assert!(diag.can_safely_remove());
        assert_eq!(diag.known_hosts_path.as_deref(), Some(kh.as_path()));
        assert_eq!(diag.line_number, Some(2));
        assert_eq!(diag.key_type.as_deref(), Some("ED25519"));
        assert_eq!(
            diag.presented_fingerprint.as_deref(),
            Some("SHA256:abc123XYZfingerprint")
        );

        let backup = remove_known_hosts_entry_safely(&diag).unwrap();
        assert!(backup.exists());

        let after = fs::read_to_string(&kh).unwrap();
        assert!(after.contains("10.0.0.1"));
        assert!(!after.contains("10.0.0.2"));
        assert!(after.contains("10.0.0.3"));
    }

    #[test]
    fn refuses_removal_when_diagnostic_is_ambiguous() {
        let diag = HostKeyDiagnostic {
            kind: HostKeyFailureKind::ChangedHostKey,
            alias: "api".into(),
            target: "10.0.0.2".into(),
            port: 22,
            known_hosts_path: None,
            line_number: None,
            key_type: None,
            presented_fingerprint: None,
            raw_error: "REMOTE HOST IDENTIFICATION HAS CHANGED".into(),
        };
        assert!(!diag.can_safely_remove());
        assert!(remove_known_hosts_entry_safely(&diag).is_err());
    }
}
