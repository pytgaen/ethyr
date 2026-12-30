use std::path::Path;
use std::process::{Command as StdCommand, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command as TokioCommand;
use tokio::time::timeout;

use crate::config::{HostSource, SshHost};
use crate::ssh::control_master;
use crate::ssh::options::{HostKeyPolicy, NO_FORWARDS};
use crate::ssh::route::{self, SshTarget};

const MAX_STDERR_BYTES: usize = 16 * 1024;
const AUTH_WAIT_TIMEOUT: Duration = Duration::from_secs(300);

/// Extract a Tailscale SSH check-mode authentication URL (e.g. `https://login.tailscale.com/a/...`
/// or a custom Headscale control URL) from OpenSSH stderr output.
///
/// Handles both single-line (`# To authenticate, visit: https://...`) and multi-line
/// (`# To authenticate, visit:\n#\n#     https://...`) formats.
pub fn extract_tailscale_auth_url(text: &str) -> Option<String> {
    let mut expect_url_next = false;

    for raw_line in text.lines() {
        let line = raw_line.trim().trim_start_matches('#').trim();
        let lower = line.to_ascii_lowercase();

        if lower.contains("to authenticate, visit")
            || lower.contains("tailscale ssh requires")
            || lower.contains("authenticate at")
        {
            if let Some(url) = find_https_url_in_line(line) {
                return Some(url);
            }
            expect_url_next = true;
            continue;
        }

        if expect_url_next {
            if line.is_empty() {
                continue;
            }
            if let Some(url) = find_https_url_in_line(line) {
                return Some(url);
            }
            expect_url_next = false;
        }

        if lower.contains("tailscale.com/a/")
            && let Some(url) = find_https_url_in_line(line)
        {
            return Some(url);
        }
    }

    None
}

fn find_https_url_in_line(line: &str) -> Option<String> {
    let start = line.find("https://")?;
    let rest = &line[start..];
    let token = rest.split_whitespace().next()?;
    let cleaned = token.trim_end_matches(|c: char| {
        matches!(c, '.' | ',' | ';' | ')' | ']' | '}' | '>' | '\'' | '"')
    });
    validate_https_url(cleaned).then(|| cleaned.to_string())
}

pub fn validate_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let host = rest.split('/').next().unwrap_or("");
    !host.is_empty() && !host.starts_with('-')
}

/// Returns `true` when `(host, target)` is actually connecting to a Tailscale SSH endpoint
/// (either via a Tailscale fallback route with port 22, a discovered Tailscale peer, or a
/// config entry whose `HostName` is itself the Tailscale node).
pub fn is_tailscale_ssh_target(host: Option<&SshHost>, target: &SshTarget) -> bool {
    let Some(host) = host else {
        return false;
    };
    let Some(ts) = &host.tailscale else {
        return false;
    };
    if !ts.tailscale_ssh {
        return false;
    }
    target.port_override == Some(22)
        || host.source == HostSource::Tailscale
        || !route::has_distinct_tailscale_route(host)
}

/// Detect whether an SSH/SFTP error indicates Tailscale SSH check-mode re-authentication.
///
/// Strictly excludes host-key mismatches and network errors.
pub fn is_tailscale_check_mode_error(stderr: &str, is_ts_ssh_target: bool) -> bool {
    if extract_tailscale_auth_url(stderr).is_some() {
        return true;
    }

    let lower = stderr.to_ascii_lowercase();
    if lower.contains("host key verification failed")
        || lower.contains("remote host identification has changed")
        || lower.contains("offending ")
        || lower.contains("connection refused")
        || lower.contains("could not resolve hostname")
        || lower.contains("no route to host")
        || lower.contains("network is unreachable")
    {
        return false;
    }

    if lower.contains("tailscale ssh requires")
        || lower.contains("permission denied (tailscale)")
        || lower.contains("(tailscale)")
    {
        return true;
    }

    is_ts_ssh_target && control_master::is_interactive_auth_error(stderr)
}

/// Produce a concise single-line summary for Tailscale SSH check-mode errors without losing the URL.
pub fn format_tailscale_auth_summary(stderr: &str) -> String {
    if let Some(url) = extract_tailscale_auth_url(stderr) {
        format!("Tailscale SSH check-mode re-auth required — {url}")
    } else {
        "Tailscale SSH check-mode re-auth required".to_string()
    }
}

/// Open an already-validated `https://` URL in the user's default browser without touching the TUI.
pub fn open_url_in_browser(url: &str) -> Result<(), String> {
    if !validate_https_url(url) {
        return Err("Refused to open invalid URL (expected https://)".to_string());
    }

    #[cfg(target_os = "macos")]
    {
        spawn_detached("open", &[url])
            .map_err(|e| format!("Failed to launch browser (`open`): {e}"))
    }

    #[cfg(target_os = "windows")]
    {
        spawn_detached("cmd", &["/C", "start", "", url])
            .map_err(|e| format!("Failed to launch browser (`start`): {e}"))
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if spawn_detached("xdg-open", &[url]).is_ok() {
            return Ok(());
        }
        if spawn_detached("wslview", &[url]).is_ok() {
            return Ok(());
        }
        Err("Could not launch browser (`xdg-open` not available) — press 'c' to copy URL".into())
    }
}

fn spawn_detached(program: &str, args: &[&str]) -> std::io::Result<()> {
    StdCommand::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
}

/// Fast non-interactive probe (`BatchMode=yes`, 2.5s timeout) to check whether a Tailscale SSH
/// target currently requires check-mode re-authentication before handing off the terminal.
///
/// Returns `true` ONLY when OpenSSH emits a Tailscale check-mode banner/URL or refuses
/// authentication in a way matching Tailscale check mode (never on network errors or host-key
/// mismatches, so regular SSH handoff reports those directly).
pub async fn probe_needs_tailscale_check_mode(
    config_path: Option<&Path>,
    target: &SshTarget,
    host_key_policy: HostKeyPolicy,
) -> bool {
    let mut cmd = TokioCommand::new("ssh");
    cmd.kill_on_drop(true);
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    target.apply_tokio_option(&mut cmd);
    cmd.args(NO_FORWARDS);
    cmd.args(host_key_policy.ssh_args());
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=2",
        "-o",
        "ConnectionAttempts=1",
        "--",
        &target.dest,
        "true",
    ]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    crate::ssh::questions::refuse(&mut cmd);

    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let Some(mut stderr) = child.stderr.take() else {
        let _ = child.kill().await;
        return false;
    };

    let probe = timeout(Duration::from_millis(2500), async {
        let mut collected = Vec::<u8>::new();
        let mut buf = [0u8; 512];
        loop {
            match stderr.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    let room = MAX_STDERR_BYTES.saturating_sub(collected.len());
                    if room > 0 {
                        collected.extend_from_slice(&buf[..n.min(room)]);
                    }
                    let text = String::from_utf8_lossy(&collected);
                    if extract_tailscale_auth_url(&text).is_some()
                        || text.to_ascii_lowercase().contains("tailscale ssh requires")
                    {
                        let _ = child.kill().await;
                        return true;
                    }
                }
                Err(_) => break,
            }
        }
        let Ok(status) = child.wait().await else {
            return false;
        };
        if status.success() {
            return false;
        }
        let text = String::from_utf8_lossy(&collected);
        is_tailscale_check_mode_error(&text, true)
    })
    .await;

    match probe {
        Ok(needs_check) => needs_check,
        Err(_) => {
            let _ = child.kill().await;
            false
        }
    }
}

/// Run a live OpenSSH check-mode session (`ssh ... true`) in the background with `BatchMode=no`
/// and `KbdInteractiveAuthentication=yes`.
///
/// - Streams `stderr` chunk-by-chunk and invokes `on_url` the moment Tailscale emits the check URL.
/// - Sets `PasswordAuthentication=no`, `PubkeyAuthentication=no`, `NumberOfPasswordPrompts=0`, and
///   `SSH_ASKPASS_REQUIRE=force` with `SSH_ASKPASS=false` so OpenSSH can never open `/dev/tty` or
///   corrupt the TUI if a host unexpectedly asks for an interactive password/TOTP prompt.
/// - Returns `Ok(())` as soon as the user approves in their browser (or immediately if already valid).
pub async fn run_tailscale_auth_session<F>(
    config_path: Option<&Path>,
    target: &SshTarget,
    host_key_policy: HostKeyPolicy,
    mut on_url: F,
) -> Result<(), String>
where
    F: FnMut(String),
{
    let mut cmd = TokioCommand::new("ssh");
    cmd.kill_on_drop(true);
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    target.apply_tokio_option(&mut cmd);
    cmd.args(NO_FORWARDS);
    cmd.args(host_key_policy.ssh_args());
    cmd.args([
        "-T",
        "-o",
        "BatchMode=no",
        "-o",
        "PasswordAuthentication=no",
        "-o",
        "PubkeyAuthentication=no",
        "-o",
        "KbdInteractiveAuthentication=yes",
        "-o",
        "NumberOfPasswordPrompts=0",
        "-o",
        "ConnectTimeout=15",
        "--",
        &target.dest,
        "true",
    ]);
    cmd.env("SSH_ASKPASS_REQUIRE", "force")
        .env("SSH_ASKPASS", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to spawn `ssh` for Tailscale auth: {e}"))?;

    let mut stderr = child
        .stderr
        .take()
        .ok_or_else(|| "Failed to capture OpenSSH stderr".to_string())?;

    let wait_res = timeout(AUTH_WAIT_TIMEOUT, async {
        let mut collected = Vec::<u8>::new();
        let mut buf = [0u8; 1024];
        let mut emitted_url: Option<String> = None;

        loop {
            match stderr.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => {
                    let room = MAX_STDERR_BYTES.saturating_sub(collected.len());
                    if room > 0 {
                        collected.extend_from_slice(&buf[..n.min(room)]);
                    }
                    let text = String::from_utf8_lossy(&collected);
                    if let Some(url) = extract_tailscale_auth_url(&text)
                        && emitted_url.as_deref() != Some(url.as_str())
                    {
                        emitted_url = Some(url.clone());
                        on_url(url);
                    }
                }
                Err(err) => {
                    let _ = child.kill().await;
                    return Err(format!("Failed reading OpenSSH stderr: {err}"));
                }
            }
        }

        let status = child
            .wait()
            .await
            .map_err(|e| format!("Failed waiting on OpenSSH: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            let text = String::from_utf8_lossy(&collected);
            let detail = text
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty() && !l.trim().starts_with('#'))
                .or_else(|| text.lines().find(|l| !l.trim().is_empty()))
                .unwrap_or("Tailscale SSH authentication failed or timed out")
                .trim()
                .to_string();
            Err(detail)
        }
    })
    .await;

    match wait_res {
        Ok(res) => res,
        Err(_) => {
            let _ = child.kill().await;
            Err("Tailscale SSH authentication timed out (5m)".to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::config::{HostSource, SshHost, TailscaleInfo};

    use super::*;

    #[test]
    fn extracts_tailscale_auth_url_from_single_and_multiline_banners() {
        let single = "\
# Tailscale SSH requires an additional check.
# To authenticate, visit: https://login.tailscale.com/a/0123456789abcdef
Permission denied (tailscale).
";
        assert_eq!(
            extract_tailscale_auth_url(single).as_deref(),
            Some("https://login.tailscale.com/a/0123456789abcdef")
        );

        let multiline = "\
# To authenticate, visit:
#
#     https://headscale.example.org/a/deadbeef1234.
#
";
        assert_eq!(
            extract_tailscale_auth_url(multiline).as_deref(),
            Some("https://headscale.example.org/a/deadbeef1234")
        );

        let bare = "Please visit https://login.tailscale.com/a/cafe0001 to continue.";
        assert_eq!(
            extract_tailscale_auth_url(bare).as_deref(),
            Some("https://login.tailscale.com/a/cafe0001")
        );

        // Rejects non-https and unrelated errors
        assert_eq!(
            extract_tailscale_auth_url("# To authenticate, visit: http://evil.example/a/123"),
            None
        );
        assert_eq!(
            extract_tailscale_auth_url("Host key verification failed."),
            None
        );
    }

    #[test]
    fn classifies_tailscale_check_mode_errors_and_targets() {
        let host = SshHost {
            alias: "lab1-server01--lan".into(),
            hostname: Some("192.168.1.3".into()),
            user: Some("devops".into()),
            session_user: None,
            port: Some(1022),
            identity_file: None,
            proxy_jump: None,
            forwards: Vec::new(),
            tags: vec!["tailscale".into(), "ts-ssh".into()],
            landing_dir: None,
            note: None,
            pinned: false,
            extra_options: Vec::new(),
            source: HostSource::SshConfig,
            tailscale: Some(TailscaleInfo {
                online: true,
                os: "linux".into(),
                tailscale_ip: Some("100.64.0.5".into()),
                dns_name: "lab1-server01.my-tailnet.ts.net".into(),
                tailscale_ssh: true,
            }),
            source_file: PathBuf::from("/tmp/config"),
            is_included: false,
            line_start: 0,
            line_end: 3,
        };

        let lan_target = SshTarget::new("lab1-server01--lan");
        let ts_target = SshTarget::with_hostname_and_port(
            "lab1-server01--lan",
            "lab1-server01.my-tailnet.ts.net",
            Some(22),
        );
        assert!(!is_tailscale_ssh_target(Some(&host), &lan_target));
        assert!(is_tailscale_ssh_target(Some(&host), &ts_target));

        // Explicit Tailscale stderr triggers even without target hint
        assert!(is_tailscale_check_mode_error(
            "Permission denied (tailscale).",
            false
        ));
        assert!(is_tailscale_check_mode_error(
            "# Tailscale SSH requires an additional check.",
            false
        ));
        // Generic keyboard-interactive refusal triggers only when targeting Tailscale SSH
        assert!(!is_tailscale_check_mode_error(
            "Permission denied (keyboard-interactive).",
            false
        ));
        assert!(is_tailscale_check_mode_error(
            "Permission denied (keyboard-interactive).",
            true
        ));
        // Never misclassifies host-key or network errors
        assert!(!is_tailscale_check_mode_error(
            "Host key verification failed.",
            true
        ));
        assert!(!is_tailscale_check_mode_error(
            "ssh: connect to host 100.64.0.5 port 22: Connection refused",
            true
        ));
    }
}
