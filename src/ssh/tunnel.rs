use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

use anyhow::{Context, bail};
use chrono::{DateTime, Local};
use tempfile::TempPath;
use tokio::io::AsyncReadExt;
use tokio::process::Child;

use crate::config::parser::{
    read_config, resolve_include_pattern, split_directive, split_inline_comment,
};
use crate::config::{ForwardRule, default_ssh_config_path};
use crate::ssh::background_ssh;
use crate::ssh::options::HostKeyPolicy;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TunnelKey {
    pub host_alias: String,
    pub rule: ForwardRule,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelStatus {
    Stopped,
    Running {
        pid: Option<u32>,
        started_at: DateTime<Local>,
    },
    Failed(String),
}

impl TunnelStatus {
    pub fn label(&self) -> String {
        match self {
            Self::Stopped => "stopped".to_string(),
            Self::Running { pid, .. } => match pid {
                Some(p) => format!("active (pid {p})"),
                None => "active".to_string(),
            },
            Self::Failed(err) => format!("failed: {err}"),
        }
    }
}

struct ManagedProcess {
    child: Child,
    pid: Option<u32>,
    started_at: DateTime<Local>,
    stderr_buf: Arc<Mutex<String>>,
    /// Sanitized per-tunnel SSH config stripped of `*Forward` directives so OpenSSH
    /// activates ONLY the single requested tunnel instead of all forwards on that host.
    _sanitized_config: Option<TempPath>,
}

#[derive(Debug, Clone)]
pub struct TunnelEntry {
    pub key: TunnelKey,
    pub from_config: bool,
    pub status: TunnelStatus,
}

/// Manages active background `ssh -N` tunnel processes.
pub struct TunnelManager {
    config_path: Option<PathBuf>,
    processes: HashMap<TunnelKey, ManagedProcess>,
    errors: HashMap<TunnelKey, String>,
    ad_hoc: Vec<TunnelKey>,
}

impl TunnelManager {
    pub fn new(config_path: Option<PathBuf>) -> Self {
        Self {
            config_path,
            processes: HashMap::new(),
            errors: HashMap::new(),
            ad_hoc: Vec::new(),
        }
    }

    pub fn register_ad_hoc(&mut self, key: TunnelKey) {
        if !self.ad_hoc.contains(&key) {
            self.ad_hoc.push(key);
        }
    }

    pub fn remove_ad_hoc(&mut self, key: &TunnelKey) {
        self.stop(key);
        self.ad_hoc.retain(|k| k != key);
        self.errors.remove(key);
    }

    pub fn start(
        &mut self,
        key: &TunnelKey,
        ssh_target: &str,
        host_key_policy: HostKeyPolicy,
    ) -> anyhow::Result<()> {
        if self.processes.contains_key(key) {
            return Ok(());
        }

        let cli_arg = key.rule.to_ssh_cli_arg();
        if cli_arg.is_empty() {
            bail!("Invalid forward rule specification");
        }

        let source_cfg = self
            .config_path
            .clone()
            .unwrap_or_else(default_ssh_config_path);
        let sanitized_config = build_sanitized_tunnel_config(&source_cfg)?;

        let mut cmd = background_ssh();
        if let Some(tmp) = &sanitized_config {
            cmd.arg("-F").arg(tmp);
        } else if let Some(cfg) = &self.config_path {
            cmd.arg("-F").arg(cfg);
        }
        cmd.args([
            "-N",
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            host_key_policy.ssh_option_arg(),
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ServerAliveInterval=30",
            "-o",
            "ServerAliveCountMax=3",
            key.rule.kind.ssh_flag(),
            &cli_arg,
            ssh_target,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to spawn SSH tunnel for '{}'", key.host_alias))?;
        let pid = child.id();

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        if let Some(mut stderr) = child.stderr.take() {
            let buf_clone = Arc::clone(&stderr_buf);
            tokio::spawn(async move {
                let mut data = Vec::new();
                if stderr.read_to_end(&mut data).await.is_ok() {
                    let text = String::from_utf8_lossy(&data).trim().to_string();
                    if let Ok(mut guard) = buf_clone.lock() {
                        *guard = text;
                    }
                }
            });
        }

        self.errors.remove(key);
        self.processes.insert(
            key.clone(),
            ManagedProcess {
                child,
                pid,
                started_at: Local::now(),
                stderr_buf,
                _sanitized_config: sanitized_config,
            },
        );

        Ok(())
    }

    pub fn stop(&mut self, key: &TunnelKey) -> bool {
        if let Some(mut proc) = self.processes.remove(key) {
            let _ = proc.child.start_kill();
            true
        } else {
            false
        }
    }

    pub fn toggle(
        &mut self,
        key: &TunnelKey,
        ssh_target: &str,
        host_key_policy: HostKeyPolicy,
    ) -> anyhow::Result<bool> {
        if self.processes.contains_key(key) {
            self.stop(key);
            Ok(false)
        } else {
            self.start(key, ssh_target, host_key_policy)?;
            Ok(true)
        }
    }

    /// Poll running tunnel processes and record any unexpected exits.
    pub fn poll_statuses(&mut self) -> Vec<(TunnelKey, String)> {
        let mut exited = Vec::new();
        let mut finished_keys = Vec::new();

        for (key, proc) in &mut self.processes {
            match proc.child.try_wait() {
                Ok(Some(status)) => {
                    let stderr = proc
                        .stderr_buf
                        .lock()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let msg = if !stderr.is_empty() {
                        stderr.lines().next().unwrap_or(&stderr).trim().to_string()
                    } else {
                        format!("exited with {status}")
                    };
                    finished_keys.push((key.clone(), msg));
                }
                Ok(None) => {}
                Err(err) => {
                    finished_keys.push((key.clone(), err.to_string()));
                }
            }
        }

        for (key, msg) in finished_keys {
            self.processes.remove(&key);
            self.errors.insert(key.clone(), msg.clone());
            exited.push((key, msg));
        }

        exited
    }

    pub fn status_of(&self, key: &TunnelKey) -> TunnelStatus {
        if let Some(proc) = self.processes.get(key) {
            TunnelStatus::Running {
                pid: proc.pid,
                started_at: proc.started_at,
            }
        } else if let Some(err) = self.errors.get(key) {
            TunnelStatus::Failed(err.clone())
        } else {
            TunnelStatus::Stopped
        }
    }

    pub fn active_count(&self) -> usize {
        self.processes.len()
    }

    /// `host (forward spec)` of each running tunnel, sorted.
    pub fn active_labels(&self) -> Vec<String> {
        let mut labels: Vec<String> = self
            .processes
            .keys()
            .map(|key| format!("{} ({})", key.host_alias, key.rule.spec))
            .collect();
        labels.sort();
        labels
    }

    pub fn active_count_for_host(&self, alias: &str) -> usize {
        self.processes
            .keys()
            .filter(|k| k.host_alias == alias)
            .count()
    }

    /// Build the unified list of tunnels from configured hosts + ad-hoc entries.
    pub fn entries(&self, hosts: &[crate::config::SshHost]) -> Vec<TunnelEntry> {
        let mut out = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for host in hosts {
            for rule in &host.forwards {
                let key = TunnelKey {
                    host_alias: host.alias.clone(),
                    rule: rule.clone(),
                };
                if seen.insert(key.clone()) {
                    out.push(TunnelEntry {
                        status: self.status_of(&key),
                        key,
                        from_config: true,
                    });
                }
            }
        }

        for key in &self.ad_hoc {
            if seen.insert(key.clone()) {
                out.push(TunnelEntry {
                    status: self.status_of(key),
                    key: key.clone(),
                    from_config: false,
                });
            }
        }

        out
    }

    pub fn stop_all(&mut self) {
        for (_, mut proc) in self.processes.drain() {
            let _ = proc.child.start_kill();
        }
    }
}

impl Drop for TunnelManager {
    fn drop(&mut self) {
        self.stop_all();
    }
}

/// Strip `LocalForward`, `RemoteForward`, and `DynamicForward` directives from an OpenSSH
/// config file (including recursively inlined `Include` files) into a temporary `0o600` file.
///
/// This guarantees that starting a single tunnel in `[3] Tunnels` via `-L`/`-R`/`-D` never
/// accidentally activates other configured forwards on the same host.
pub(crate) fn build_sanitized_tunnel_config(
    source_config: &Path,
) -> anyhow::Result<Option<TempPath>> {
    if !source_config.exists() {
        return Ok(None);
    }

    let mut visited = HashSet::new();
    let mut out = Vec::new();
    sanitize_config_recursive(source_config, &mut visited, &mut out);

    let mut tmp = tempfile::Builder::new()
        .prefix("ethyr-tunnel-sshcfg-")
        .suffix(".conf")
        .tempfile()
        .context("Failed to create temporary sanitized SSH config for tunnel")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tmp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    tmp.write_all(&out)
        .context("Failed to write sanitized SSH config for tunnel")?;
    tmp.flush()?;
    // Closed: on Windows, ssh cannot read a file that is still open here.
    Ok(Some(tmp.into_temp_path()))
}

fn sanitize_config_recursive(path: &Path, visited: &mut HashSet<PathBuf>, out: &mut Vec<u8>) {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canonical) {
        return;
    }
    let Ok((encoding, raw)) = read_config(path) else {
        return;
    };
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));

    for line in raw.lines() {
        if let Some((key, value)) = split_directive(line) {
            let key_l = key.to_ascii_lowercase();
            if key_l == "localforward" || key_l == "remoteforward" || key_l == "dynamicforward" {
                continue;
            }
            if key_l == "include" {
                let (inc_part, _) = split_inline_comment(value);
                for token in inc_part.split_whitespace() {
                    let pattern = token.trim_matches('"');
                    for inc_path in resolve_include_pattern(base_dir, pattern) {
                        sanitize_config_recursive(&inc_path, visited, out);
                    }
                }
                continue;
            }
        }
        // Always possible: this text was decoded from the same encoding.
        out.extend(encoding.encode(line).unwrap_or_default());
        out.push(b'\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitized_tunnel_config_isolates_single_forward_via_ssh_g() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        fs::write(
            &cfg,
            "\
Host multi-fwd
    HostName 10.0.0.5
    User deploy
    Port 2222
    LocalForward 5432 127.0.0.1:5432
    LocalForward 6379 127.0.0.1:6379
",
        )
        .unwrap();

        let sanitized = build_sanitized_tunnel_config(&cfg).unwrap().unwrap();
        let out = std::process::Command::new("ssh")
            .args([
                "-F",
                sanitized.to_str().unwrap(),
                "-G",
                "-L",
                "5432:127.0.0.1:5432",
                "multi-fwd",
            ])
            .output()
            .expect("ssh binary should be available");
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );

        let stdout = String::from_utf8_lossy(&out.stdout);
        let local_forwards: Vec<&str> = stdout
            .lines()
            .filter(|l| l.starts_with("localforward "))
            .collect();
        assert_eq!(local_forwards.len(), 1);
        assert!(local_forwards[0].contains("5432"));
        assert!(!local_forwards[0].contains("6379"));
        assert!(stdout.lines().any(|l| l == "hostname 10.0.0.5"));
        assert!(stdout.lines().any(|l| l == "user deploy"));
        assert!(stdout.lines().any(|l| l == "port 2222"));
    }
}
