use std::path::Path;
use std::time::{Duration, Instant};

use tokio::process::Command;
use tokio::time::timeout;

use crate::config::SshHost;
use crate::ssh::options::{HostKeyPolicy, NO_FORWARDS};
use crate::ssh::{CappedCmdError, connect_host_port, route, run_capped_output};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PingStatus {
    Unknown,
    Checking,
    Online(u128),
    OnlineTailscale(u128),
    Offline(String),
}

impl PingStatus {
    pub fn display_short(&self) -> String {
        match self {
            Self::Unknown => "—".to_string(),
            Self::Checking => "...".to_string(),
            Self::Online(ms) => format!("{ms} ms"),
            Self::OnlineTailscale(ms) => format!("ts:{ms}ms"),
            Self::Offline(_) => "down".to_string(),
        }
    }
}

/// Probe reachability and latency of an SSH host.
///
/// - Direct hosts: fast TCP connect to `<HostName>:<Port>` with 2.5s timeout.
/// - Hosts behind `ProxyJump`: probes via `ssh -o BatchMode=yes -o ConnectTimeout=3` so
///   bastion routing is respected.
pub async fn probe_host(
    config_path: Option<&Path>,
    host: &SshHost,
    host_key_policy: HostKeyPolicy,
) -> PingStatus {
    let start = Instant::now();

    if host.proxy_jump.is_some() {
        return probe_via_ssh(config_path, &host.alias, host_key_policy, start).await;
    }

    let lan_timeout = if route::has_tailscale_fallback(host) {
        Duration::from_millis(600)
    } else {
        Duration::from_millis(2500)
    };

    match timeout(
        lan_timeout,
        connect_host_port(host.effective_host(), host.effective_port()),
    )
    .await
    {
        Ok(Ok(_stream)) => PingStatus::Online(start.elapsed().as_millis()),
        lan_err => {
            if route::has_tailscale_fallback(host)
                && let Some(ts) = &host.tailscale
            {
                let ts_host = ts
                    .tailscale_ip
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(ts.dns_name.as_str());
                let ts_port = if ts.tailscale_ssh {
                    22
                } else {
                    host.effective_port()
                };
                let ts_start = Instant::now();
                if let Ok(Ok(_)) = timeout(
                    Duration::from_millis(2000),
                    connect_host_port(ts_host, ts_port),
                )
                .await
                {
                    return PingStatus::OnlineTailscale(ts_start.elapsed().as_millis());
                }
            }
            match lan_err {
                Ok(Err(err)) => PingStatus::Offline(err.to_string()),
                Err(_) => PingStatus::Offline("timeout".to_string()),
                Ok(Ok(_)) => unreachable!(),
            }
        }
    }
}

/// Why the jump host did not let `ssh` through. The host itself was not reached: `ssh` does not know
/// its address, and says "UNKNOWN port 65535".
fn jump_host_failure(stderr: &str) -> Option<String> {
    let (before, _) = stderr.split_once("UNKNOWN port 65535")?;
    let reason = before
        .lines()
        .rev()
        .skip(1)
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.contains("exchange_identification"));
    Some(format!("jump host: {}", reason.unwrap_or("no answer")))
}

async fn probe_via_ssh(
    config_path: Option<&Path>,
    alias: &str,
    host_key_policy: HostKeyPolicy,
    start: Instant,
) -> PingStatus {
    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    cmd.args(NO_FORWARDS);
    cmd.args(host_key_policy.ssh_args());
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=3",
        "-o",
        "ConnectionAttempts=1",
        "--",
        alias,
        "exit",
    ]);

    match run_capped_output(&mut cmd, Duration::from_secs(4), 16 * 1024, 64 * 1024).await {
        Ok(out) => {
            let ms = start.elapsed().as_millis();
            if out.status.success() {
                return PingStatus::Online(ms);
            }
            let raw = String::from_utf8_lossy(&out.stderr);
            let stderr = raw.to_lowercase();
            if let Some(reason) = jump_host_failure(&raw) {
                return PingStatus::Offline(reason);
            }
            // If SSH reached the server and only failed authentication or did not know its key, the
            // host is online.
            if stderr.contains("permission denied")
                || stderr.contains("publickey")
                || crate::ssh::options::detect_host_key_issue(&stderr).is_some()
            {
                PingStatus::Online(ms)
            } else {
                let first_line = raw
                    .lines()
                    .next()
                    .unwrap_or("unreachable")
                    .trim()
                    .to_string();
                PingStatus::Offline(first_line)
            }
        }
        Err(CappedCmdError::Timeout) => PingStatus::Offline("timeout".to_string()),
        Err(err) => PingStatus::Offline(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_jump_host_that_refuses_does_not_make_the_host_look_online() {
        let refused = "Warning: old\nHost key verification failed.\n\
            kex_exchange_identification: Connection closed by remote host\n\
            Connection closed by UNKNOWN port 65535\n";
        assert_eq!(
            jump_host_failure(refused).as_deref(),
            Some("jump host: Host key verification failed.")
        );
        assert_eq!(
            jump_host_failure("Connection closed by UNKNOWN port 65535").as_deref(),
            Some("jump host: no answer")
        );
        // The host itself answered.
        assert_eq!(
            jump_host_failure("me@web: Permission denied (publickey).\n"),
            None
        );
    }
}
