use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};

use crate::ssh::options::{HostKeyPolicy, NO_FORWARDS};
use crate::ssh::route::SshTarget;

/// OpenSSH ControlMaster relies on Unix domain sockets and is not supported by OpenSSH on Windows.
pub const fn is_supported() -> bool {
    cfg!(unix)
}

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
    let dir = if let Some(base) = dirs::runtime_dir()
        .or_else(dirs::cache_dir)
        .or_else(|| dirs::home_dir().map(|h| h.join(".cache")))
    {
        base.join("ethyr").join("cm")
    } else {
        // Last-resort fallback in temp dir: scope by current user/pid rather than a shared `/tmp/ethyr/cm`.
        let suffix = user_scope_tag();
        std::env::temp_dir().join(format!("ethyr-cm-{suffix}"))
    };
    crate::fsutil::ensure_private_dir(&dir).with_context(|| {
        format!(
            "Failed to prepare private ControlMaster socket dir {}",
            dir.display()
        )
    })?;
    Ok(dir)
}

fn user_scope_tag() -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(meta) = fs::metadata("/proc/self") {
            return format!("u{}", meta.uid());
        }
    }
    format!("p{}", std::process::id())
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

/// Where the Files connection number `id` can offer to share its login with the other commands
/// for the same host.
///
/// `None` when that is not possible, or when `~/.ssh/config` already says how connections to this
/// host are shared: that must keep working as the user set it up.
pub async fn socket_to_offer(
    config_path: Option<&Path>,
    target: &SshTarget,
    id: u64,
) -> Option<PathBuf> {
    if !is_supported() || user_shares_connections(config_path, target).await {
        return None;
    }
    let key = format!("files:{id}:{}", target.cache_key());
    let socket = socket_path_for(&socket_dir().ok()?, config_path, &key);
    can_hold_socket(&socket).then_some(socket)
}

/// Whether the SSH configuration has a `ControlPath` for this host. Yes when it cannot be read.
async fn user_shares_connections(config_path: Option<&Path>, target: &SshTarget) -> bool {
    let mut cmd = tokio::process::Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    target.apply_tokio_option(&mut cmd);
    cmd.args(["-G", "--", &target.dest]);
    let limit = Duration::from_secs(5);
    match crate::ssh::run_capped_output(&mut cmd, limit, 256 * 1024, 16 * 1024).await {
        Ok(out) if out.status.success() => has_control_path(&String::from_utf8_lossy(&out.stdout)),
        _ => true,
    }
}

fn has_control_path(resolved_config: &str) -> bool {
    resolved_config.lines().any(|line| {
        line.split_once(' ')
            .is_some_and(|(key, value)| key == "controlpath" && value != "none")
    })
}

/// `ssh` gives up on the whole connection when it cannot create its socket (path too long, file
/// system without sockets), so try first, under a name as long as the temporary one it uses.
fn can_hold_socket(path: &Path) -> bool {
    #[cfg(unix)]
    {
        let mut trial = path.as_os_str().to_owned();
        trial.push(".0123456789abcdef");
        let created = std::os::unix::net::UnixListener::bind(&trial).is_ok();
        let _ = fs::remove_file(&trial);
        created
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        false
    }
}

/// Tracks ONLY ControlMaster sockets created by this Ethyr process so we never disturb
/// external user-managed ControlMaster connections (Spec §6).
#[derive(Debug, Default)]
pub struct ControlMasterManager {
    owned: HashMap<String, (String, PathBuf)>,
}

impl ControlMasterManager {
    pub fn socket_for(&self, target: &SshTarget) -> Option<&Path> {
        self.owned
            .get(&target.cache_key())
            .map(|(_, path)| path.as_path())
    }

    pub fn register_owned(&mut self, target: &SshTarget, sock: PathBuf) {
        self.owned
            .insert(target.cache_key(), (target.dest.clone(), sock));
    }

    /// Close ONLY sockets created by Ethyr via `ssh -O exit`.
    pub fn close_all_owned(&mut self) {
        for (_, (dest, sock)) in self.owned.drain() {
            if sock.exists() {
                let _ = Command::new("ssh")
                    .args([
                        "-O",
                        "exit",
                        "-o",
                        &format!("ControlPath={}", sock.display()),
                        "--",
                        &dest,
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
    target: &SshTarget,
    host_key_policy: HostKeyPolicy,
    persist_seconds: u64,
) -> anyhow::Result<PathBuf> {
    if !is_supported() {
        bail!(
            "Interactive ControlMaster SFTP authentication is not supported by OpenSSH on Windows; \
             add your key to Windows ssh-agent (`ssh-add`) or connect via `ethyr ssh {}`",
            target.dest
        );
    }
    let dir = socket_dir()?;
    let sock = socket_path_for(&dir, config_path, &target.cache_key());
    if sock.exists() {
        let _ = fs::remove_file(&sock);
    }

    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    target.apply_std_option(&mut cmd);
    cmd.args(NO_FORWARDS);
    cmd.args(host_key_policy.ssh_args());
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
        "--",
        &target.dest,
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
    fn the_users_own_control_path_is_left_alone() {
        assert!(has_control_path(
            "user deploy\ncontrolmaster auto\ncontrolpath /home/me/.ssh/cm-1a2b\n"
        ));
        assert!(!has_control_path(
            "controlmaster false\ncontrolpersist no\n"
        ));
        assert!(!has_control_path("controlpath none\n"));
    }

    #[cfg(unix)]
    #[test]
    fn a_connection_is_only_shared_where_a_socket_can_exist() {
        let dir = tempfile::tempdir().unwrap();
        let socket = socket_path_for(dir.path(), None, "web");
        assert!(can_hold_socket(&socket));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);

        let deep = dir.path().join("d".repeat(90));
        fs::create_dir(&deep).unwrap();
        assert!(!can_hold_socket(&socket_path_for(&deep, None, "web")));
        assert!(!can_hold_socket(&dir.path().join("missing/e.sock")));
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
