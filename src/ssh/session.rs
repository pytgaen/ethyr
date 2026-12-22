use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::Context;

use crate::ssh::options::HostKeyPolicy;

/// Launch the native OpenSSH client inheriting the current terminal stdio.
/// Must be called while the TUI has left alternate screen & disabled raw mode.
pub fn run_interactive_ssh(
    config_path: Option<&Path>,
    alias: &str,
    host_key_policy: HostKeyPolicy,
) -> anyhow::Result<ExitStatus> {
    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    cmd.args(["-o", host_key_policy.ssh_option_arg()])
        .arg(alias)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());

    let status = cmd
        .status()
        .with_context(|| format!("Failed to launch native `ssh` for host '{alias}'"))?;
    Ok(status)
}
