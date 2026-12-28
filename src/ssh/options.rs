use std::path::Path;
use std::process::{Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use tokio::process::Command as TokioCommand;

/// OpenSSH `StrictHostKeyChecking` policy applied by `ethyr` on SSH / SFTP / run / tunnel calls.
///
/// Never disables verification (`StrictHostKeyChecking=no` is intentionally excluded):
/// - `AcceptNew` (`accept-new`): auto-accepts brand-new host fingerprints and stores them in
///   `~/.ssh/known_hosts`, while still rejecting changed keys (MITM or reinstalled VM).
/// - `Ask` (`ask`): OpenSSH default — prompts interactively and rejects unknown hosts during
///   non-interactive batch commands (`ethyr run`, SFTP, telemetry, tunnels).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum HostKeyPolicy {
    /// Auto-accept and save unknown host keys (TOFU); still rejects changed keys
    #[default]
    #[value(name = "accept-new")]
    AcceptNew,
    /// OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands
    #[value(name = "ask")]
    Ask,
}

impl HostKeyPolicy {
    /// OpenSSH `-o` option string (`StrictHostKeyChecking=...`).
    pub fn ssh_option_arg(self) -> &'static str {
        match self {
            Self::AcceptNew => "StrictHostKeyChecking=accept-new",
            Self::Ask => "StrictHostKeyChecking=ask",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::AcceptNew => "accept-new",
            Self::Ask => "ask",
        }
    }

    pub fn long_label(self) -> &'static str {
        match self {
            Self::AcceptNew => "accept-new (TOFU — auto-accept unknown keys, block changed keys)",
            Self::Ask => "ask (prompt interactively for unknown keys, reject in non-TTY batch)",
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::AcceptNew => Self::Ask,
            Self::Ask => Self::AcceptNew,
        }
    }
}

/// Classification of OpenSSH host-key verification errors from stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyIssue {
    /// Host fingerprint is not yet present in `~/.ssh/known_hosts`.
    Unknown,
    /// Host fingerprint already exists in `~/.ssh/known_hosts` and has CHANGED.
    Changed,
}

/// Detect whether OpenSSH stderr failed due to an unknown or changed host key.
pub fn detect_host_key_issue(stderr: &str) -> Option<HostKeyIssue> {
    let lower = stderr.to_lowercase();
    if lower.contains("remote host identification has changed")
        || lower.contains("offending")
        || (lower.contains("host key for") && lower.contains("has changed"))
    {
        return Some(HostKeyIssue::Changed);
    }
    if lower.contains("host key verification failed") {
        return Some(HostKeyIssue::Unknown);
    }
    None
}

/// Extract the host portion (stripping optional `user@`) from an SSH target.
pub fn strip_user_prefix(ssh_target: &str) -> &str {
    ssh_target
        .split_once('@')
        .map(|(_, h)| h)
        .unwrap_or(ssh_target)
}

/// For the connections Ethyr opens for itself. Otherwise `ssh` also opens every `LocalForward` and
/// `RemoteForward` of the host, and takes the ports its tunnels need.
pub const NO_FORWARDS: [&str; 2] = ["-o", "ClearAllForwardings=yes"];

/// Inspect OpenSSH stderr for host-key verification errors and return a concise,
/// actionable diagnostic message when relevant.
pub fn enrich_host_key_error(stderr: &str, ssh_target: &str, policy: HostKeyPolicy) -> String {
    let trimmed = stderr.trim();
    let host_only = strip_user_prefix(ssh_target);

    match detect_host_key_issue(trimmed) {
        Some(HostKeyIssue::Changed) => format!(
            "Host key CHANGED for '{host_only}' (reinstalled server or MITM). Reset with: ssh-keygen -R {host_only}"
        ),
        Some(HostKeyIssue::Unknown) if policy == HostKeyPolicy::Ask => format!(
            "Unknown host key for '{host_only}' (policy: ask). Connect once via SSH, run `ethyr host validate -i`, or use `--host-key accept-new`."
        ),
        _ => trimmed.to_string(),
    }
}

/// Launch OpenSSH interactively solely to verify/accept an unknown host fingerprint
/// (`StrictHostKeyChecking=ask`, `BatchMode=no`, `NumberOfPasswordPrompts=0`).
///
/// Uses OpenSSH natively so `ProxyJump`, custom `Port`, `HostName`, `HashKnownHosts`,
/// and `UserKnownHostsFile` are all respected identically to a normal `ssh` call.
pub fn prompt_accept_host_key(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
) -> anyhow::Result<()> {
    let mut cmd = StdCommand::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_std_option(&mut cmd);
    cmd.args(NO_FORWARDS);
    cmd.args([
        "-T",
        "-o",
        "StrictHostKeyChecking=ask",
        "-o",
        "BatchMode=no",
        "-o",
        "NumberOfPasswordPrompts=0",
        "-o",
        "ConnectTimeout=8",
        "--",
        &ssh_target.dest,
        "true",
    ])
    .stdin(Stdio::inherit())
    .stdout(Stdio::inherit())
    .stderr(Stdio::inherit());

    let _status = cmd.status().with_context(|| {
        format!("Failed to launch interactive ssh host-key check for '{ssh_target}'")
    })?;
    Ok(())
}

/// Result status for `ethyr host validate`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HostValidationStatus {
    Ok,
    AuthFailed,
    UnknownKey,
    KeyChanged,
    Unreachable,
}

impl HostValidationStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "OK",
            Self::AuthFailed => "AUTH",
            Self::UnknownKey => "UNKNOWN-KEY",
            Self::KeyChanged => "KEY-CHANGED",
            Self::Unreachable => "UNREACHABLE",
        }
    }

    pub fn is_ok(self) -> bool {
        self == Self::Ok
    }
}

#[derive(Debug, Clone)]
pub struct HostValidationOutcome {
    pub status: HostValidationStatus,
    pub duration_ms: u128,
    pub detail: String,
}

/// Classify a non-zero `ssh -o BatchMode=yes ... exit` stderr output for `host validate`.
pub fn classify_validation_failure(
    stderr: &str,
    ssh_target: &str,
    policy: HostKeyPolicy,
) -> (HostValidationStatus, String) {
    let host_only = strip_user_prefix(ssh_target);
    match detect_host_key_issue(stderr) {
        Some(HostKeyIssue::Changed) => (
            HostValidationStatus::KeyChanged,
            format!("Host key CHANGED — reset with: ssh-keygen -R {host_only}"),
        ),
        Some(HostKeyIssue::Unknown) => (
            HostValidationStatus::UnknownKey,
            "Fingerprint not in ~/.ssh/known_hosts".to_string(),
        ),
        None => {
            if crate::ssh::tailscale_auth::is_tailscale_check_mode_error(stderr, false) {
                return (
                    HostValidationStatus::AuthFailed,
                    crate::ssh::tailscale_auth::format_tailscale_auth_summary(stderr),
                );
            }
            let lower = stderr.to_lowercase();
            if lower.contains("permission denied")
                || lower.contains("too many authentication failures")
                || lower.contains("no more authentication methods")
                || lower.contains("publickey")
            {
                let first = stderr
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("Authentication failed")
                    .trim()
                    .to_string();
                (HostValidationStatus::AuthFailed, first)
            } else {
                let msg = enrich_host_key_error(stderr, ssh_target, policy);
                let first = msg
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("Connection failed")
                    .trim()
                    .to_string();
                (HostValidationStatus::Unreachable, first)
            }
        }
    }
}

/// Probe a host's connectivity, host key status, and batch SSH auth.
pub async fn probe_host_validation(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
    policy: HostKeyPolicy,
    connect_timeout_secs: u64,
) -> HostValidationOutcome {
    let started = Instant::now();
    let mut cmd = TokioCommand::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_tokio_option(&mut cmd);
    let timeout_opt = format!("ConnectTimeout={connect_timeout_secs}");
    cmd.args(NO_FORWARDS);
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        policy.ssh_option_arg(),
        "-o",
        &timeout_opt,
        "-o",
        "ConnectionAttempts=1",
        "--",
        &ssh_target.dest,
        "exit",
    ]);

    let overall_timeout = Duration::from_secs(connect_timeout_secs.saturating_add(3));
    match crate::ssh::run_capped_output(&mut cmd, overall_timeout, 64 * 1024, 64 * 1024).await {
        Ok(out) => {
            let duration_ms = started.elapsed().as_millis();
            if out.status.success() {
                return HostValidationOutcome {
                    status: HostValidationStatus::Ok,
                    duration_ms,
                    detail: "Host key trusted & auth OK".to_string(),
                };
            }
            let stderr = String::from_utf8_lossy(&out.stderr);
            let (status, detail) =
                classify_validation_failure(&stderr, ssh_target.effective_host_for_error(), policy);
            HostValidationOutcome {
                status,
                duration_ms,
                detail,
            }
        }
        Err(crate::ssh::CappedCmdError::Timeout) => HostValidationOutcome {
            status: HostValidationStatus::Unreachable,
            duration_ms: started.elapsed().as_millis(),
            detail: format!("Timed out after {connect_timeout_secs}s"),
        },
        Err(err) => HostValidationOutcome {
            status: HostValidationStatus::Unreachable,
            duration_ms: started.elapsed().as_millis(),
            detail: format!("Failed to spawn ssh: {err}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_key_policy_serializes_cleanly() {
        assert_eq!(
            serde_json::to_string(&HostKeyPolicy::AcceptNew).unwrap(),
            "\"accept-new\""
        );
        assert_eq!(
            serde_json::to_string(&HostKeyPolicy::Ask).unwrap(),
            "\"ask\""
        );
        assert_eq!(
            serde_json::from_str::<HostKeyPolicy>("\"accept-new\"").unwrap(),
            HostKeyPolicy::AcceptNew
        );
        assert_eq!(
            serde_json::from_str::<HostKeyPolicy>("\"ask\"").unwrap(),
            HostKeyPolicy::Ask
        );
        assert_eq!(
            HostKeyPolicy::AcceptNew.ssh_option_arg(),
            "StrictHostKeyChecking=accept-new"
        );
        assert_eq!(
            HostKeyPolicy::Ask.ssh_option_arg(),
            "StrictHostKeyChecking=ask"
        );
    }

    #[test]
    fn enriches_changed_and_unknown_host_key_errors() {
        let changed = "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\n\
Host key verification failed.";
        let msg = enrich_host_key_error(changed, "devops@192.168.1.28", HostKeyPolicy::AcceptNew);
        assert!(msg.contains("CHANGED"));
        assert!(msg.contains("ssh-keygen -R 192.168.1.28"));

        let unknown = "Host key verification failed.";
        let msg = enrich_host_key_error(unknown, "prod-1", HostKeyPolicy::Ask);
        assert!(msg.contains("policy: ask"));
        assert!(msg.contains("--host-key accept-new"));

        let other = "Permission denied (publickey).";
        assert_eq!(
            enrich_host_key_error(other, "prod-1", HostKeyPolicy::AcceptNew),
            other
        );
    }

    #[test]
    fn classifies_host_validation_failures_accurately() {
        let (st, msg) = classify_validation_failure(
            "Host key verification failed.\n",
            "devops@srv-1",
            HostKeyPolicy::Ask,
        );
        assert_eq!(st, HostValidationStatus::UnknownKey);
        assert!(msg.contains("known_hosts"));

        let (st, msg) = classify_validation_failure(
            "WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!\nHost key verification failed.",
            "root@10.0.0.5",
            HostKeyPolicy::AcceptNew,
        );
        assert_eq!(st, HostValidationStatus::KeyChanged);
        assert!(msg.contains("ssh-keygen -R 10.0.0.5"));

        let (st, _) = classify_validation_failure(
            "devops@srv-1: Permission denied (publickey,password).",
            "devops@srv-1",
            HostKeyPolicy::Ask,
        );
        assert_eq!(st, HostValidationStatus::AuthFailed);

        let (st, _) = classify_validation_failure(
            "ssh: connect to host 10.0.0.9 port 22: Connection timed out",
            "10.0.0.9",
            HostKeyPolicy::Ask,
        );
        assert_eq!(st, HostValidationStatus::Unreachable);
    }
}
