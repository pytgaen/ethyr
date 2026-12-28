use std::path::Path;
use std::process::{Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use tokio::process::Command as TokioCommand;

/// OpenSSH `StrictHostKeyChecking` policy applied by `ethyr` on SSH / SFTP / run / tunnel calls.
///
/// `Inherit` is the default because an option on the command line wins over `~/.ssh/config`: any
/// other default would silently loosen a `StrictHostKeyChecking yes` written there.
///
/// Ethyr never disables verification itself (`StrictHostKeyChecking=no` is intentionally excluded):
/// - `Inherit` (`inherit`): passes nothing, so `~/.ssh/config` and OpenSSH defaults decide, exactly
///   as they do for a plain `ssh`.
/// - `AcceptNew` (`accept-new`): auto-accepts brand-new host fingerprints and stores them in
///   `~/.ssh/known_hosts`, while still rejecting changed keys (MITM or reinstalled VM).
/// - `Ask` (`ask`): prompts interactively and rejects unknown hosts during
///   non-interactive batch commands (`ethyr run`, SFTP, telemetry, tunnels).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum HostKeyPolicy {
    /// Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
    #[default]
    #[value(name = "inherit")]
    Inherit,
    /// Auto-accept and save unknown host keys (TOFU); still rejects changed keys
    #[value(name = "accept-new")]
    AcceptNew,
    /// OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands
    #[value(name = "ask")]
    Ask,
}

impl HostKeyPolicy {
    /// `StrictHostKeyChecking=...` to pass with `-o`, unless OpenSSH decides on its own.
    pub fn ssh_option(self) -> Option<&'static str> {
        match self {
            Self::Inherit => None,
            Self::AcceptNew => Some("StrictHostKeyChecking=accept-new"),
            Self::Ask => Some("StrictHostKeyChecking=ask"),
        }
    }

    /// The same as `ssh` arguments, possibly none.
    pub fn ssh_args(self) -> impl Iterator<Item = &'static str> {
        self.ssh_option().into_iter().flat_map(|opt| ["-o", opt])
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Inherit => "inherit",
            Self::AcceptNew => "accept-new",
            Self::Ask => "ask",
        }
    }

    pub fn long_label(self) -> &'static str {
        match self {
            Self::Inherit => "inherit (follow StrictHostKeyChecking from ~/.ssh/config)",
            Self::AcceptNew => "accept-new (TOFU — auto-accept unknown keys, block changed keys)",
            Self::Ask => "ask (prompt interactively for unknown keys, reject in non-TTY batch)",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Inherit => Self::AcceptNew,
            Self::AcceptNew => Self::Ask,
            Self::Ask => Self::Inherit,
        }
    }
}

/// Classification of OpenSSH host-key verification errors from stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostKeyIssue {
    /// Host fingerprint is not yet present in `~/.ssh/known_hosts`.
    Unknown,
    /// The same, and `StrictHostKeyChecking yes` forbids adding it from a prompt.
    UnknownStrict,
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
    if lower.contains("you have requested strict checking") {
        return Some(HostKeyIssue::UnknownStrict);
    }
    if lower.contains("host key verification failed") || lower.contains(UNKNOWN_KEY_MESSAGE) {
        return Some(HostKeyIssue::Unknown);
    }
    None
}

/// Start of the message [`enrich_host_key_error`] gives for an unknown key, lowercase.
const UNKNOWN_KEY_MESSAGE: &str = "unknown host key for '";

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
        Some(HostKeyIssue::Unknown) if policy != HostKeyPolicy::AcceptNew => format!(
            "Unknown host key for '{host_only}'. Connect once via SSH to verify its fingerprint, run `ethyr host validate -i`, or use `--host-key accept-new`."
        ),
        Some(HostKeyIssue::UnknownStrict) => format!(
            "'{host_only}' is not in known_hosts and you have requested strict checking (StrictHostKeyChecking yes). Verify its key, then add it to known_hosts yourself."
        ),
        _ => trimmed.to_string(),
    }
}

/// Launch OpenSSH interactively solely to verify/accept an unknown host fingerprint
/// (`StrictHostKeyChecking=ask`, `BatchMode=no`, `NumberOfPasswordPrompts=0`).
///
/// A host whose configuration says `StrictHostKeyChecking yes` stays strict under
/// [`HostKeyPolicy::Inherit`]: OpenSSH then refuses the key and explains why.
///
/// Uses OpenSSH natively so `ProxyJump`, custom `Port`, `HostName`, `HashKnownHosts`,
/// and `UserKnownHostsFile` are all respected identically to a normal `ssh` call.
pub fn prompt_accept_host_key(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
    policy: HostKeyPolicy,
) -> anyhow::Result<()> {
    let keep_strict =
        policy == HostKeyPolicy::Inherit && requires_known_key(config_path, ssh_target);
    let mut cmd = StdCommand::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_std_option(&mut cmd);
    cmd.args(NO_FORWARDS);
    if !keep_strict {
        cmd.args(HostKeyPolicy::Ask.ssh_args());
    }
    cmd.args([
        "-T",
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

/// Whether the SSH configuration of this host says `StrictHostKeyChecking yes`.
fn requires_known_key(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
) -> bool {
    let mut cmd = StdCommand::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_std_option(&mut cmd);
    cmd.args(["-G", "--", &ssh_target.dest]);
    cmd.stdin(Stdio::null()).output().is_ok_and(|out| {
        // `ssh -G` prints `yes` as `true`.
        String::from_utf8_lossy(&out.stdout).lines().any(|l| {
            matches!(
                l,
                "stricthostkeychecking true" | "stricthostkeychecking yes"
            )
        })
    })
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
        Some(HostKeyIssue::Unknown | HostKeyIssue::UnknownStrict) => (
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
    cmd.args(policy.ssh_args());
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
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
            HostKeyPolicy::AcceptNew.ssh_option(),
            Some("StrictHostKeyChecking=accept-new")
        );
        assert_eq!(
            HostKeyPolicy::Ask.ssh_option(),
            Some("StrictHostKeyChecking=ask")
        );
    }

    /// `StrictHostKeyChecking yes` of the user survives everything Ethyr adds by default.
    #[test]
    fn default_policy_never_loosens_the_ssh_config() {
        if StdCommand::new("ssh").arg("-V").output().is_err() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(
            &cfg,
            "Host strict\n    HostName 127.0.0.1\n    StrictHostKeyChecking yes\n\
             Host plain\n    HostName 127.0.0.1\n    StrictHostKeyChecking ask\n",
        )
        .unwrap();
        let effective = |policy: HostKeyPolicy| {
            let out = StdCommand::new("ssh")
                .arg("-F")
                .arg(&cfg)
                .args(policy.ssh_args())
                .args(["-G", "--", "strict"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .find_map(|l| l.strip_prefix("stricthostkeychecking ").map(str::to_string))
                .unwrap()
        };
        assert!(HostKeyPolicy::default().ssh_args().next().is_none());
        assert!(["true", "yes"].contains(&effective(HostKeyPolicy::default()).as_str()));
        // What used to happen on every connection:
        assert_eq!(effective(HostKeyPolicy::AcceptNew), "accept-new");

        assert!(requires_known_key(Some(&cfg), &"strict".into()));
        assert!(!requires_known_key(Some(&cfg), &"plain".into()));
    }

    #[test]
    fn strict_checking_is_told_apart_from_a_key_the_user_may_accept() {
        let strict = "No ED25519 host key is known for srv and you have requested strict checking.\n\
Host key verification failed.";
        assert_eq!(
            detect_host_key_issue(strict),
            Some(HostKeyIssue::UnknownStrict)
        );
        let msg = enrich_host_key_error(strict, "srv", HostKeyPolicy::Inherit);
        assert!(msg.contains("strict checking"), "{msg}");
        assert!(!msg.contains("accept-new"), "{msg}");

        // The rewritten message is still recognized further up, where the prompt is offered.
        for policy in [HostKeyPolicy::Inherit, HostKeyPolicy::Ask] {
            let msg = enrich_host_key_error("Host key verification failed.", "srv", policy);
            assert_eq!(detect_host_key_issue(&msg), Some(HostKeyIssue::Unknown));
        }
        let msg = enrich_host_key_error(strict, "srv", HostKeyPolicy::Inherit);
        assert_eq!(
            detect_host_key_issue(&msg),
            Some(HostKeyIssue::UnknownStrict)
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
        assert!(msg.contains("Unknown host key"));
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
