use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};

use anyhow::Context;

use crate::config::expand_tilde;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshPublicKey {
    pub pub_path: PathBuf,
    pub private_path: PathBuf,
    /// Shortened path suitable for `~/.ssh/config` `IdentityFile` (e.g. `~/.ssh/id_ed25519`).
    pub display_private_path: String,
    pub name: String,
    pub key_type: String,
    pub comment: String,
    pub is_host_identity: bool,
}

pub fn default_ssh_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ssh")
}

/// Discover SSH public keys (`*.pub`) in `ssh_dir` (plus `host_identity` if outside `ssh_dir`).
pub fn discover_public_keys(ssh_dir: &Path, host_identity: Option<&str>) -> Vec<SshPublicKey> {
    let host_private = host_identity.map(|p| {
        let expanded = expand_tilde(p);
        strip_pub_suffix(&expanded)
    });

    let mut candidate_paths: Vec<PathBuf> = Vec::new();

    if let Ok(entries) = fs::read_dir(ssh_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("pub") {
                candidate_paths.push(path);
            }
        }
    }

    // If the host specifies an IdentityFile outside ~/.ssh whose .pub exists, include it too.
    if let Some(ref priv_path) = host_private {
        let pub_candidate = PathBuf::from(format!("{}.pub", priv_path.display()));
        if pub_candidate.is_file() && !candidate_paths.contains(&pub_candidate) {
            candidate_paths.push(pub_candidate);
        }
    }

    let mut keys: Vec<SshPublicKey> = candidate_paths
        .into_iter()
        .filter_map(|pub_path| parse_public_key_file(&pub_path, host_private.as_deref()))
        .collect();

    keys.sort_by(|a, b| {
        b.is_host_identity
            .cmp(&a.is_host_identity)
            .then_with(|| key_priority(&a.name).cmp(&key_priority(&b.name)))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    keys
}

fn key_priority(name: &str) -> u8 {
    match name {
        "id_ed25519.pub" => 0,
        "id_ed25519_sk.pub" => 1,
        "id_ecdsa.pub" => 2,
        "id_rsa.pub" => 3,
        _ => 10,
    }
}

fn strip_pub_suffix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(stripped) = s.strip_suffix(".pub") {
        PathBuf::from(stripped)
    } else {
        path.to_path_buf()
    }
}

pub fn shorten_home(path: &Path) -> String {
    if let Some(home) = dirs::home_dir()
        && let Ok(rel) = path.strip_prefix(&home)
    {
        return format!("~/{}", rel.display());
    }
    path.display().to_string()
}

pub fn parse_public_key_file(pub_path: &Path, host_private: Option<&Path>) -> Option<SshPublicKey> {
    let content = fs::read_to_string(pub_path).ok()?;
    let line = content
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;

    let (key_type, comment) = parse_public_key_line(line)?;
    let private_path = strip_pub_suffix(pub_path);
    let is_host_identity = host_private.is_some_and(|hp| {
        hp == private_path
            || (fs::canonicalize(hp).ok().is_some()
                && fs::canonicalize(hp).ok() == fs::canonicalize(&private_path).ok())
    });

    let name = pub_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("key.pub")
        .to_string();

    Some(SshPublicKey {
        display_private_path: shorten_home(&private_path),
        pub_path: pub_path.to_path_buf(),
        private_path,
        name,
        key_type,
        comment,
        is_host_identity,
    })
}

pub fn parse_public_key_line(line: &str) -> Option<(String, String)> {
    let mut parts = line.split_whitespace();
    let raw_type = parts.next()?;
    let _key_data = parts.next()?;
    let comment = parts.collect::<Vec<_>>().join(" ");

    let short_type = match raw_type {
        "ssh-ed25519" => "ed25519",
        "sk-ssh-ed25519@openssh.com" => "ed25519-sk",
        "ssh-rsa" => "rsa",
        t if t.starts_with("ecdsa-sha2-") => "ecdsa",
        t if t.starts_with("sk-ecdsa-") => "ecdsa-sk",
        other => other,
    };

    Some((short_type.to_string(), comment))
}

use crate::ssh::options::HostKeyPolicy;

/// Run `ssh-copy-id` interactively while the TUI is suspended so OpenSSH can prompt
/// for the remote password / key passphrase cleanly.
pub fn run_ssh_copy_id(
    config_path: Option<&Path>,
    target: &crate::ssh::route::SshTarget,
    pub_key_path: &Path,
    host_key_policy: HostKeyPolicy,
) -> anyhow::Result<ExitStatus> {
    let mut cmd = Command::new("ssh-copy-id");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    target.apply_std_option(&mut cmd);
    cmd.args(["-o", host_key_policy.ssh_option_arg()])
        .arg("-i")
        .arg(pub_key_path)
        .arg("--")
        .arg(&target.dest)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd
        .status()
        .with_context(|| format!("Failed to launch `ssh-copy-id` for '{target}'"))?;

    if !status.success() {
        wait_for_enter("\nssh-copy-id failed. Press Enter to return to ethyr...");
    }

    Ok(status)
}

/// Generate a new `ed25519` keypair interactively via `ssh-keygen` while TUI is suspended.
pub fn run_ssh_keygen_ed25519(
    target_private_path: &Path,
    comment: &str,
) -> anyhow::Result<ExitStatus> {
    if let Some(parent) = target_private_path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }

    let status = Command::new("ssh-keygen")
        .args(["-t", "ed25519", "-f"])
        .arg(target_private_path)
        .args(["-C", comment])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .context("Failed to launch `ssh-keygen`")?;

    if !status.success() {
        wait_for_enter("\nssh-keygen failed. Press Enter to return to ethyr...");
    }

    Ok(status)
}

fn wait_for_enter(prompt: &str) {
    let _ = write!(io::stdout(), "{prompt}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_public_key_types_and_comments() {
        let (t, c) =
            parse_public_key_line("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI test@workstation")
                .unwrap();
        assert_eq!(t, "ed25519");
        assert_eq!(c, "test@workstation");

        let (t2, c2) = parse_public_key_line("ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAB").unwrap();
        assert_eq!(t2, "rsa");
        assert_eq!(c2, "");
    }

    #[test]
    fn discovers_and_prioritizes_host_identity_and_ed25519() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("id_rsa.pub"),
            "ssh-rsa AAAAB3NzaC1yc2EAAAADAQABAAAB rsa@box\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("id_ed25519.pub"),
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI ed@box\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("custom_prod.pub"),
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI prod@box\n",
        )
        .unwrap();
        // Private key without .pub should be ignored
        fs::write(dir.path().join("id_ed25519"), "PRIVATE").unwrap();

        let custom_priv = dir.path().join("custom_prod");
        let keys = discover_public_keys(dir.path(), Some(&custom_priv.to_string_lossy()));
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0].name, "custom_prod.pub");
        assert!(keys[0].is_host_identity);
        assert_eq!(keys[1].name, "id_ed25519.pub");
        assert_eq!(keys[2].name, "id_rsa.pub");
    }
}
