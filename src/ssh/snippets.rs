use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::process::Command;
use tokio::time::timeout;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SnippetStore {
    pub snippets: Vec<Snippet>,
}

impl SnippetStore {
    pub fn store_path() -> PathBuf {
        crate::fsutil::ethyr_config_dir().join("snippets.json")
    }

    pub fn load() -> Self {
        let path = Self::store_path();
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(store) = serde_json::from_str::<Self>(&raw)
        {
            return store;
        }
        Self::default_presets()
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::store_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        fs::write(path, json)?;
        Ok(())
    }

    pub fn default_presets() -> Self {
        Self {
            snippets: vec![
                Snippet {
                    name: "Uptime & Load".into(),
                    command: "uptime".into(),
                    description: "Show system uptime and load averages".into(),
                },
                Snippet {
                    name: "Disk Usage".into(),
                    command: "df -hT -x tmpfs -x devtmpfs".into(),
                    description: "Mounted filesystems and free disk space".into(),
                },
                Snippet {
                    name: "Memory Usage".into(),
                    command: "free -h".into(),
                    description: "RAM and swap utilization".into(),
                },
                Snippet {
                    name: "Docker Containers".into(),
                    command: "docker ps --format 'table {{.Names}}\t{{.Status}}\t{{.Ports}}'"
                        .into(),
                    description: "List running Docker containers".into(),
                },
                Snippet {
                    name: "Failed Services".into(),
                    command: "systemctl --failed --no-pager".into(),
                    description: "Show failed systemd units".into(),
                },
                Snippet {
                    name: "Listening Ports".into(),
                    command: "ss -tulnp 2>/dev/null || netstat -tuln".into(),
                    description: "Inspect listening TCP/UDP sockets".into(),
                },
            ],
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnippetExecStatus {
    Running,
    Done {
        exit_code: i32,
        duration_ms: u128,
        output: String,
    },
    Error {
        duration_ms: u128,
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct SnippetHostResult {
    pub alias: String,
    pub status: SnippetExecStatus,
}

use crate::ssh::options::{
    HostKeyIssue, HostKeyPolicy, detect_host_key_issue, enrich_host_key_error,
};

#[derive(Debug, Clone)]
pub struct CommandExecOutcome {
    pub status: SnippetExecStatus,
    pub host_key_issue: Option<HostKeyIssue>,
}

/// Run a shell command on a single remote host over SSH with a 30s timeout,
/// returning both the formatted status and any detected OpenSSH host-key issue.
pub async fn run_command_on_host(
    config_path: Option<&Path>,
    ssh_target: &str,
    command: &str,
    host_key_policy: HostKeyPolicy,
) -> CommandExecOutcome {
    let started = Instant::now();
    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        host_key_policy.ssh_option_arg(),
        "-o",
        "ConnectTimeout=8",
        ssh_target,
        command,
    ]);

    match timeout(Duration::from_secs(30), cmd.output()).await {
        Ok(Ok(out)) => {
            let duration_ms = started.elapsed().as_millis();
            let exit_code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let host_key_issue = if !out.status.success() {
                detect_host_key_issue(&stderr)
            } else {
                None
            };
            let mut combined = stdout.trim_end().to_string();
            let err_enriched = enrich_host_key_error(&stderr, ssh_target, host_key_policy);
            if !err_enriched.is_empty() {
                if !combined.is_empty() {
                    combined.push_str("\n--- stderr ---\n");
                }
                combined.push_str(&err_enriched);
            }
            if combined.is_empty() {
                combined = "(no output)".to_string();
            }
            CommandExecOutcome {
                status: SnippetExecStatus::Done {
                    exit_code,
                    duration_ms,
                    output: combined,
                },
                host_key_issue,
            }
        }
        Ok(Err(err)) => CommandExecOutcome {
            status: SnippetExecStatus::Error {
                duration_ms: started.elapsed().as_millis(),
                message: format!("Failed to spawn ssh: {err}"),
            },
            host_key_issue: None,
        },
        Err(_) => CommandExecOutcome {
            status: SnippetExecStatus::Error {
                duration_ms: started.elapsed().as_millis(),
                message: "Command timed out after 30s".to_string(),
            },
            host_key_issue: None,
        },
    }
}

/// Run a shell command on a single remote host over SSH with a 30s timeout.
pub async fn run_snippet_on_host(
    config_path: Option<&Path>,
    ssh_target: &str,
    command: &str,
    host_key_policy: HostKeyPolicy,
) -> SnippetExecStatus {
    run_command_on_host(config_path, ssh_target, command, host_key_policy)
        .await
        .status
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_presets_serialize_and_deserialize() {
        let store = SnippetStore::default_presets();
        assert!(store.snippets.len() >= 5);
        let json = serde_json::to_string(&store).unwrap();
        let parsed: SnippetStore = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.snippets, store.snippets);
    }
}
