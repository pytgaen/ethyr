use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, bail};

use crate::ssh::options::{HostKeyPolicy, NO_FORWARDS};

/// Detect whether an SSH/SFTP error is an authentication failure eligible for interactive
/// OpenSSH retry (password, passphrase, keyboard-interactive / 2FA).
///
/// Strictly excludes network errors and host-key verification / changed-key errors (Spec §6).
pub fn is_interactive_auth_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("host key verification failed")
        || lower.contains("remote host identification has changed")
        || lower.contains("offending ")
        || lower.contains("connection refused")
        || lower.contains("timed out")
        || lower.contains("could not resolve hostname")
        || lower.contains("no route to host")
        || lower.contains("network is unreachable")
    {
        return false;
    }

    lower.contains("permission denied")
        || lower.contains("authentication failed")
        || lower.contains("keyboard-interactive")
        || lower.contains("password")
        || lower.contains("passphrase")
        || lower.contains("too many authentication failures")
}

/// Private socket directory owned by Ethyr with `0o700` permissions on Unix.
pub fn socket_dir() -> anyhow::Result<PathBuf> {
    let base = dirs::runtime_dir()
        .or_else(dirs::cache_dir)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("ethyr").join("cm");
    fs::create_dir_all(&dir).with_context(|| {
        format!(
            "Failed to create ControlMaster socket dir {}",
            dir.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

/// Deterministic short socket path inside `dir` (avoids the 104-byte Unix domain socket limit).
pub fn socket_path_for(dir: &Path, config_path: Option<&Path>, target: &str) -> PathBuf {
    // Simple 64-bit FNV-1a hash of (pid, config_path, target)
    let mut hash: u64 = 0xcbf29ce484222325;
    let mix = |h: &mut u64, bytes: &[u8]| {
        for &b in bytes {
            *h ^= u64::from(b);
            *h = h.wrapping_mul(0x100000001b3);
        }
    };
    mix(&mut hash, &std::process::id().to_le_bytes());
    if let Some(cfg) = config_path {
        mix(&mut hash, cfg.to_string_lossy().as_bytes());
    }
    mix(&mut hash, b"\0");
    mix(&mut hash, target.as_bytes());
    dir.join(format!("e-{hash:016x}.sock"))
}

/// Tracks ONLY ControlMaster sockets created by this Ethyr process so we never disturb
/// external user-managed ControlMaster connections (Spec §6).
#[derive(Debug, Default)]
pub struct ControlMasterManager {
    owned: HashMap<String, PathBuf>,
}

impl ControlMasterManager {
    pub fn socket_for(&self, target: &str) -> Option<&Path> {
        self.owned.get(target).map(PathBuf::as_path)
    }

    pub fn register_owned(&mut self, target: String, sock: PathBuf) {
        self.owned.insert(target, sock);
    }

    /// Close ONLY sockets created by Ethyr via `ssh -O exit`.
    pub fn close_all_owned(&mut self) {
        for (target, sock) in self.owned.drain() {
            if sock.exists() {
                let _ = Command::new("ssh")
                    .args([
                        "-O",
                        "exit",
                        "-o",
                        &format!("ControlPath={}", sock.display()),
                        &target,
                    ])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                let _ = fs::remove_file(&sock);
            }
        }
    }
}

impl Drop for ControlMasterManager {
    fn drop(&mut self) {
        self.close_all_owned();
    }
}

/// Launch interactive OpenSSH authentication (while TUI is suspended) to establish a
/// ControlMaster connection in Ethyr's private socket directory.
///
/// Secrets entered by the user stay strictly inside OpenSSH; Ethyr never reads or logs them.
pub fn run_interactive_master_auth(
    config_path: Option<&Path>,
    target: &str,
    host_key_policy: HostKeyPolicy,
    persist_seconds: u64,
) -> anyhow::Result<PathBuf> {
    let dir = socket_dir()?;
    let sock = socket_path_for(&dir, config_path, target);
    if sock.exists() {
        let _ = fs::remove_file(&sock);
    }

    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    cmd.args(NO_FORWARDS);
    cmd.args([
        "-M",
        "-N",
        "-f",
        "-o",
        "ControlMaster=yes",
        "-o",
        &format!("ControlPath={}", sock.display()),
        "-o",
        &format!("ControlPersist={persist_seconds}s"),
        "-o",
        host_key_policy.ssh_option_arg(),
        target,
    ])
    .stdin(Stdio::inherit())
    .stdout(Stdio::inherit())
    .stderr(Stdio::inherit());

    let status = cmd
        .status()
        .with_context(|| format!("Failed to launch interactive OpenSSH auth for '{target}'"))?;

    if !status.success() {
        let _ = fs::remove_file(&sock);
        bail!("Interactive SSH authentication for '{target}' failed or was cancelled ({status})");
    }
    Ok(sock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_interactive_auth_errors_and_excludes_network_and_host_keys() {
        assert!(is_interactive_auth_error(
            "deploy@api: Permission denied (publickey,password,keyboard-interactive)."
        ));
        assert!(is_interactive_auth_error(
            "Permission denied (keyboard-interactive)."
        ));
        assert!(!is_interactive_auth_error("Host key verification failed."));
        assert!(!is_interactive_auth_error(
            "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! Permission denied"
        ));
        assert!(!is_interactive_auth_error(
            "ssh: connect to host 10.0.0.1 port 22: Connection refused"
        ));
        assert!(!is_interactive_auth_error(
            "ssh: Could not resolve hostname nope.local: Name or service not known"
        ));
    }

    #[test]
    fn generates_short_deterministic_socket_path() {
        let dir = Path::new("/tmp/ethyr-cm");
        let p1 = socket_path_for(dir, None, "deploy@very-long-hostname.example.internal");
        let p2 = socket_path_for(dir, None, "deploy@very-long-hostname.example.internal");
        let p3 = socket_path_for(dir, None, "root@very-long-hostname.example.internal");
        assert_eq!(p1, p2);
        assert_ne!(p1, p3);
        assert!(p1.to_string_lossy().len() < 60);
    }
}
