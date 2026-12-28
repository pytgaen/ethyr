use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};
use tempfile::TempDir;

/// Resolve the user's preferred terminal editor from an optional configured editor,
/// `$VISUAL`, `$EDITOR`, or sensible fallbacks.
pub fn resolve_editor_command(configured: Option<&str>) -> Vec<String> {
    let raw = configured
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| env::var("VISUAL").ok().filter(|s| !s.trim().is_empty()))
        .or_else(|| env::var("EDITOR").ok().filter(|s| !s.trim().is_empty()))
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad".to_string()
            } else {
                "vi".to_string()
            }
        });

    shlex::split(&raw).unwrap_or_else(|| vec![raw])
}

/// Open a local file in the configured editor or `$VISUAL` / `$EDITOR`.
/// Must be called while the TUI is suspended (or from CLI).
pub fn open_in_editor_with(path: &Path, configured: Option<&str>) -> anyhow::Result<()> {
    let parts = resolve_editor_command(configured);
    let Some((program, args)) = parts.split_first() else {
        bail!("Empty editor command");
    };

    let status = Command::new(program)
        .args(args)
        .arg(path)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .with_context(|| format!("Failed to launch editor '{program}'"))?;

    if !status.success() {
        bail!("Editor '{program}' exited with {status}");
    }
    Ok(())
}

/// Prepared temporary file for editing a remote SFTP file in `$EDITOR`.
pub struct RemoteEditTemp {
    dir: TempDir,
    pub local_path: PathBuf,
    pub remote_path: String,
    pub file_name: String,
    pub original_bytes: Vec<u8>,
}

impl RemoteEditTemp {
    pub fn prepare(remote_path: String, file_name: String, bytes: Vec<u8>) -> anyhow::Result<Self> {
        let dir = tempfile::Builder::new()
            .prefix("ethyr-edit-")
            .tempdir()
            .context("Failed to create temp directory for remote edit")?;

        // Sanitize filename to avoid path traversal while keeping extension for syntax highlighting.
        let safe_name = Path::new(&file_name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("remote_file");
        let local_path = dir.path().join(safe_name);
        fs::write(&local_path, &bytes)
            .with_context(|| format!("Failed to write temp file {}", local_path.display()))?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&local_path, fs::Permissions::from_mode(0o600));
        }

        Ok(Self {
            dir,
            local_path,
            remote_path,
            file_name,
            original_bytes: bytes,
        })
    }

    /// While set, the edited copy stays on disk whatever happens to ethyr: it may be the only
    /// place holding the user's work.
    pub fn keep_on_disk(&mut self, keep: bool) {
        self.dir.disable_cleanup(keep);
    }

    /// Returns `Some(new_bytes)` if the edited file differs from the original content.
    pub fn read_if_modified(&self) -> anyhow::Result<Option<Vec<u8>>> {
        let current = fs::read(&self.local_path).with_context(|| {
            format!(
                "Failed to read edited temp file {}",
                self.local_path.display()
            )
        })?;
        if current == self.original_bytes {
            Ok(None)
        } else {
            Ok(Some(current))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_modified_and_unmodified_remote_edit_temp() {
        let temp = RemoteEditTemp::prepare(
            "/etc/nginx/nginx.conf".into(),
            "nginx.conf".into(),
            b"worker_processes 1;\n".to_vec(),
        )
        .unwrap();

        assert!(temp.local_path.ends_with("nginx.conf"));
        assert!(temp.read_if_modified().unwrap().is_none());

        fs::write(&temp.local_path, b"worker_processes auto;\n").unwrap();
        assert_eq!(
            temp.read_if_modified().unwrap(),
            Some(b"worker_processes auto;\n".to_vec())
        );
    }
}
