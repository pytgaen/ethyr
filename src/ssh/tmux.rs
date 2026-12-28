use std::env;
use std::path::Path;
use std::process::{Command as StdCommand, Stdio};
use std::time::Duration;

use anyhow::{Context, bail};
use chrono::{DateTime, Local, TimeZone};
use tokio::process::Command as TokioCommand;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteTmuxSession {
    pub name: String,
    pub windows: u32,
    pub attached: bool,
    pub activity_ts: Option<i64>,
}

impl RemoteTmuxSession {
    pub fn activity_label(&self) -> String {
        self.activity_ts
            .and_then(|ts| Local.timestamp_opt(ts, 0).single())
            .map(|dt: DateTime<Local>| dt.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| "—".to_string())
    }
}

/// Detect whether `ethyr` is currently running inside a local `tmux` session.
pub fn in_local_tmux() -> bool {
    env::var("TMUX").is_ok_and(|v| !v.trim().is_empty())
}

/// Safely single-quote an argument for POSIX shells (`sh -c`).
pub fn shell_quote(s: &str) -> String {
    crate::ssh::shell_quote_compact(s)
}

/// Build the remote shell command that attaches/creates `session` via `tmux`,
/// applying an optional `landing_dir` ONLY when creating a new tmux session
/// (tmux `-c` preserves the working directory of existing sessions per Spec §5).
/// Falls back gracefully to an interactive login shell if `tmux` is not installed.
pub fn build_remote_attach_cmd(session: &str, landing_dir: Option<&str>) -> String {
    let q = shell_quote(session);
    if let Some(dir) = landing_dir {
        let dir_expr = crate::ssh::session::shell_dir_expr(dir);
        let raw_q = shell_quote(dir);
        format!(
            "target_dir={dir_expr}; if [ ! -d \"$target_dir\" ]; then printf 'ethyr: warning: landing directory not accessible: %s (falling back to $HOME)\\n' {raw_q} >&2; target_dir=\"$HOME\"; fi; if command -v tmux >/dev/null 2>&1; then exec tmux new-session -A -s {q} -c \"$target_dir\"; else cd \"$target_dir\" 2>/dev/null || true; exec \"${{SHELL:-/bin/sh}}\" -l; fi"
        )
    } else {
        format!(
            "if command -v tmux >/dev/null 2>&1; then exec tmux new-session -A -s {q}; else exec \"${{SHELL:-/bin/sh}}\" -l; fi"
        )
    }
}

use crate::ssh::options::{HostKeyPolicy, NO_FORWARDS, enrich_host_key_error};
use crate::ssh::route::SshTarget;

/// Build an `ssh` command string suitable for passing to local `tmux new-window` / `split-window`.
pub fn build_ssh_shell_command(
    config_path: Option<&Path>,
    ssh_target: &SshTarget,
    remote_tmux_session: Option<&str>,
    host_key_policy: HostKeyPolicy,
) -> String {
    let mut parts = vec!["ssh".to_string()];
    if let Some(cfg) = config_path {
        parts.push("-F".to_string());
        parts.push(shell_quote(&cfg.display().to_string()));
    }
    for opt in ssh_target.ssh_option_args() {
        parts.push("-o".to_string());
        parts.push(shell_quote(&opt));
    }
    parts.push("-o".to_string());
    parts.push(host_key_policy.ssh_option_arg().to_string());
    if let Some(sess) = remote_tmux_session {
        parts.push("-t".to_string());
        parts.push("--".to_string());
        parts.push(shell_quote(&ssh_target.dest));
        parts.push(shell_quote(&build_remote_attach_cmd(sess, None)));
    } else {
        parts.push("--".to_string());
        parts.push(shell_quote(&ssh_target.dest));
    }
    parts.join(" ")
}

/// List active remote `tmux` sessions on `ssh_target`.
pub async fn list_remote_sessions(
    config_path: Option<&Path>,
    ssh_target: &SshTarget,
    host_key_policy: HostKeyPolicy,
) -> Result<Vec<RemoteTmuxSession>, String> {
    let mut cmd = TokioCommand::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_tokio_option(&mut cmd);
    let remote_cmd = "if ! command -v tmux >/dev/null 2>&1; then echo '__NO_TMUX__'; exit 0; fi; tmux list-sessions -F '#{session_name}|#{session_windows}|#{session_attached}|#{session_activity}' 2>/dev/null || true";
    cmd.args(NO_FORWARDS);
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        host_key_policy.ssh_option_arg(),
        "-o",
        "ConnectTimeout=6",
        "--",
        &ssh_target.dest,
        remote_cmd,
    ]);

    let output = match crate::ssh::run_capped_output(
        &mut cmd,
        Duration::from_secs(8),
        256 * 1024,
        64 * 1024,
    )
    .await
    {
        Ok(out) => out,
        Err(crate::ssh::CappedCmdError::Timeout) => {
            return Err("Timed out listing remote tmux sessions".to_string());
        }
        Err(err) => return Err(format!("ssh error: {err}")),
    };

    if !output.status.success() {
        let raw_stderr = String::from_utf8_lossy(&output.stderr);
        if crate::ssh::tailscale_auth::is_tailscale_check_mode_error(
            &raw_stderr,
            ssh_target.port_override == Some(22),
        ) {
            return Err(crate::ssh::tailscale_auth::format_tailscale_auth_summary(
                &raw_stderr,
            ));
        }
        let enriched = enrich_host_key_error(
            &raw_stderr,
            ssh_target.effective_host_for_error(),
            host_key_policy,
        );
        let stderr = enriched
            .lines()
            .find(|l| !l.trim().is_empty() && !l.trim().starts_with("sign_and_send_pubkey:"))
            .or_else(|| enriched.lines().next())
            .unwrap_or("failed to query remote tmux")
            .trim()
            .to_string();
        return Err(stderr);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.lines().any(|l| l.trim() == "__NO_TMUX__") {
        return Err("tmux is not installed on the remote host".to_string());
    }

    Ok(parse_tmux_sessions(&stdout))
}

pub fn parse_tmux_sessions(raw: &str) -> Vec<RemoteTmuxSession> {
    let mut sessions = Vec::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('|').collect();
        if parts.len() < 3 {
            continue;
        }
        let name = parts[0].trim().to_string();
        if name.is_empty() {
            continue;
        }
        let windows = parts[1].trim().parse::<u32>().unwrap_or(1);
        let attached = parts[2].trim() != "0";
        let activity_ts = parts.get(3).and_then(|s| s.trim().parse::<i64>().ok());
        sessions.push(RemoteTmuxSession {
            name,
            windows,
            attached,
            activity_ts,
        });
    }
    sessions
}

/// Kill a remote `tmux` session.
pub async fn kill_remote_session(
    config_path: Option<&Path>,
    ssh_target: &SshTarget,
    session_name: &str,
    host_key_policy: HostKeyPolicy,
) -> Result<(), String> {
    let mut cmd = TokioCommand::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_tokio_option(&mut cmd);
    let remote_cmd = format!("tmux kill-session -t {}", shell_quote(session_name));
    cmd.args(NO_FORWARDS);
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        host_key_policy.ssh_option_arg(),
        "-o",
        "ConnectTimeout=6",
        "--",
        &ssh_target.dest,
        &remote_cmd,
    ]);

    match crate::ssh::run_capped_output(&mut cmd, Duration::from_secs(8), 64 * 1024, 64 * 1024)
        .await
    {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let err = enrich_host_key_error(
                &String::from_utf8_lossy(&out.stderr),
                ssh_target.effective_host_for_error(),
                host_key_policy,
            );
            Err(if err.is_empty() {
                "Failed to kill remote tmux session".to_string()
            } else {
                err
            })
        }
        Err(crate::ssh::CappedCmdError::Timeout) => {
            Err("Timed out killing remote tmux session".to_string())
        }
        Err(err) => Err(err.to_string()),
    }
}

/// Rename a remote `tmux` session.
pub async fn rename_remote_session(
    config_path: Option<&Path>,
    ssh_target: &SshTarget,
    old_name: &str,
    new_name: &str,
    host_key_policy: HostKeyPolicy,
) -> Result<(), String> {
    let mut cmd = TokioCommand::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_tokio_option(&mut cmd);
    let remote_cmd = format!(
        "tmux rename-session -t {} {}",
        shell_quote(old_name),
        shell_quote(new_name)
    );
    cmd.args(NO_FORWARDS);
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        host_key_policy.ssh_option_arg(),
        "-o",
        "ConnectTimeout=6",
        "--",
        &ssh_target.dest,
        &remote_cmd,
    ]);

    match crate::ssh::run_capped_output(&mut cmd, Duration::from_secs(8), 64 * 1024, 64 * 1024)
        .await
    {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => {
            let err = enrich_host_key_error(
                &String::from_utf8_lossy(&out.stderr),
                ssh_target.effective_host_for_error(),
                host_key_policy,
            );
            Err(if err.is_empty() {
                "Failed to rename remote tmux session".to_string()
            } else {
                err
            })
        }
        Err(crate::ssh::CappedCmdError::Timeout) => {
            Err("Timed out renaming remote tmux session".to_string())
        }
        Err(err) => Err(err.to_string()),
    }
}

/// Command attaching to a remote tmux session: `ssh -t <target> "tmux new-session -A -s <session>"`.
pub fn remote_attach_command(
    config_path: Option<&Path>,
    ssh_target: &SshTarget,
    session_name: &str,
    host_key_policy: HostKeyPolicy,
    landing_dir: Option<&str>,
    has_remote_command: bool,
) -> StdCommand {
    let mut cmd = StdCommand::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_std_option(&mut cmd);
    let effective_dir = if let Some(dir) = landing_dir {
        if has_remote_command {
            eprintln!(
                "ethyr: warning: host '{}' defines OpenSSH RemoteCommand; preserving RemoteCommand instead of applying # dir: {dir}",
                ssh_target.dest
            );
            None
        } else {
            Some(dir)
        }
    } else {
        None
    };
    cmd.args(["-o", host_key_policy.ssh_option_arg()])
        .arg("-t")
        .arg("--")
        .arg(&ssh_target.dest)
        .arg(build_remote_attach_cmd(session_name, effective_dir))
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    cmd
}

/// Open an SSH (or SSH+remote tmux) session in a new local `tmux` window.
pub fn open_in_local_tmux_window(
    config_path: Option<&Path>,
    window_name: &str,
    ssh_target: &SshTarget,
    remote_tmux_session: Option<&str>,
    host_key_policy: HostKeyPolicy,
) -> anyhow::Result<()> {
    if !in_local_tmux() {
        bail!("Not inside a local tmux session ($TMUX is unset)");
    }
    let ssh_cmd = build_ssh_shell_command(
        config_path,
        ssh_target,
        remote_tmux_session,
        host_key_policy,
    );
    let status = StdCommand::new("tmux")
        .args(["new-window", "-n", window_name, &ssh_cmd])
        .status()
        .context("Failed to run `tmux new-window`")?;
    if !status.success() {
        bail!("`tmux new-window` exited with {status}");
    }
    Ok(())
}

/// Open an SSH (or SSH+remote tmux) session in a vertical split pane of the current local `tmux` window.
pub fn open_in_local_tmux_split(
    config_path: Option<&Path>,
    ssh_target: &SshTarget,
    remote_tmux_session: Option<&str>,
    host_key_policy: HostKeyPolicy,
) -> anyhow::Result<()> {
    if !in_local_tmux() {
        bail!("Not inside a local tmux session ($TMUX is unset)");
    }
    let ssh_cmd = build_ssh_shell_command(
        config_path,
        ssh_target,
        remote_tmux_session,
        host_key_policy,
    );
    let status = StdCommand::new("tmux")
        .args(["split-window", "-h", &ssh_cmd])
        .status()
        .context("Failed to run `tmux split-window`")?;
    if !status.success() {
        bail!("`tmux split-window` exited with {status}");
    }
    Ok(())
}

/// Open a multi-host local `tmux` cluster (1 SSH pane per host, tiled layout, optional synchronize-panes).
///
/// - If already inside local `tmux`: opens a new window in the current tmux session.
/// - If outside local `tmux` (e.g. invoked from CLI): creates a new tmux session and returns the
///   command attaching to it.
pub fn open_local_tmux_cluster(
    config_path: Option<&Path>,
    window_name: &str,
    targets: &[(String, SshTarget)], // (alias, ssh_target)
    remote_tmux_session: Option<&str>,
    synchronize_panes: bool,
    host_key_policy: HostKeyPolicy,
) -> anyhow::Result<Option<StdCommand>> {
    if targets.is_empty() {
        bail!("No target hosts for tmux cluster");
    }

    let first_cmd = build_ssh_shell_command(
        config_path,
        &targets[0].1,
        remote_tmux_session,
        host_key_policy,
    );
    let inside_tmux = in_local_tmux();

    let target_window = if inside_tmux {
        let out = StdCommand::new("tmux")
            .args([
                "new-window",
                "-P",
                "-F",
                "#{session_name}:#{window_id}",
                "-n",
                window_name,
                &first_cmd,
            ])
            .output()
            .context("Failed to launch `tmux new-window` (is tmux installed?)")?;
        if !out.status.success() {
            bail!(
                "tmux new-window failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    } else {
        let sess_name = format!(
            "ethyr-{}",
            window_name.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "-")
        );
        let out = StdCommand::new("tmux")
            .args([
                "new-session",
                "-d",
                "-P",
                "-F",
                "#{session_name}:#{window_id}",
                "-s",
                &sess_name,
                "-n",
                window_name,
                &first_cmd,
            ])
            .output()
            .context("Failed to launch `tmux new-session` (is tmux installed?)")?;
        if !out.status.success() {
            bail!(
                "tmux new-session failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    for (_alias, target) in targets.iter().skip(1) {
        let ssh_cmd =
            build_ssh_shell_command(config_path, target, remote_tmux_session, host_key_policy);
        let status = StdCommand::new("tmux")
            .args(["split-window", "-t", &target_window, &ssh_cmd])
            .status()
            .context("Failed to split tmux pane")?;
        if !status.success() {
            bail!("tmux split-window exited with {status}");
        }
        let _ = StdCommand::new("tmux")
            .args(["select-layout", "-t", &target_window, "tiled"])
            .status();
    }

    let _ = StdCommand::new("tmux")
        .args(["select-layout", "-t", &target_window, "tiled"])
        .status();

    if synchronize_panes {
        let _ = StdCommand::new("tmux")
            .args([
                "set-window-option",
                "-t",
                &target_window,
                "synchronize-panes",
                "on",
            ])
            .status();
    }

    if inside_tmux {
        return Ok(None);
    }
    let session_part = target_window.split(':').next().unwrap_or(&target_window);
    let mut attach = StdCommand::new("tmux");
    attach
        .args(["attach-session", "-t", session_part])
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    Ok(Some(attach))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_remote_tmux_session_lines() {
        let raw = "main|3|1|1734765600\ndeploy|1|0|1734762000\n";
        let sessions = parse_tmux_sessions(raw);
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].name, "main");
        assert_eq!(sessions[0].windows, 3);
        assert!(sessions[0].attached);
        assert_eq!(sessions[1].name, "deploy");
        assert_eq!(sessions[1].windows, 1);
        assert!(!sessions[1].attached);
    }

    #[test]
    fn quotes_shell_args_and_builds_attach_command() {
        assert_eq!(shell_quote("main"), "main");
        assert_eq!(shell_quote("my session"), "'my session'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");

        let cmd = build_ssh_shell_command(
            Some(Path::new("/tmp/ssh cfg")),
            &SshTarget::new("prod.ts.net"),
            Some("work"),
            HostKeyPolicy::AcceptNew,
        );
        assert!(cmd.contains(
            "ssh -F '/tmp/ssh cfg' -o StrictHostKeyChecking=accept-new -t -- prod.ts.net"
        ));
        assert!(cmd.contains("tmux new-session -A -s work"));

        // `# dir:` applies `-c "$target_dir"` to tmux new-session (only affects new sessions, preserves existing)
        let attach_dir = build_remote_attach_cmd("main", Some("/srv/my app's dir"));
        assert!(attach_dir.contains("'/srv/my app'\\''s dir'"));
        assert!(attach_dir.contains("tmux new-session -A -s main -c \"$target_dir\""));
    }
}
