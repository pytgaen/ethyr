use std::path::Path;
use std::process::{Command, Stdio};

use crate::ssh::options::HostKeyPolicy;
use crate::ssh::route::SshTarget;
use crate::ssh::tmux::shell_quote;

/// Build a remote POSIX shell command that changes into `landing_dir` (treating it as literal data,
/// preserving spaces and single quotes) before `exec`ing the user's login shell.
/// If `landing_dir` is inaccessible, prints a clear warning and falls back to `$HOME`.
pub fn build_landing_dir_shell_cmd(landing_dir: &str) -> String {
    let dir_expr = shell_dir_expr(landing_dir);
    let raw_q = shell_quote(landing_dir);
    format!(
        "if ! cd {dir_expr} 2>/dev/null; then printf 'ethyr: warning: landing directory not accessible: %s (falling back to $HOME)\\n' {raw_q} >&2; cd \"$HOME\" || true; fi; exec \"${{SHELL:-/bin/sh}}\" -l"
    )
}

/// Quote a landing directory path safely for POSIX `sh`, expanding leading `~` or `~/`.
pub fn shell_dir_expr(landing_dir: &str) -> String {
    if landing_dir == "~" {
        "\"$HOME\"".to_string()
    } else if let Some(rest) = landing_dir.strip_prefix("~/") {
        format!("\"$HOME\"/{}", shell_quote(rest))
    } else {
        shell_quote(landing_dir)
    }
}

/// Give the terminal to `cmd` for good. Must be called after leaving TUI mode.
///
/// On Unix, replaces the `ethyr` process via `exec(2)` so `ethyr` exits immediately
/// with zero background memory/process residue.
pub fn replace_process(mut cmd: Command) -> anyhow::Result<()> {
    let program = cmd.get_program().to_string_lossy().into_owned();

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = cmd.exec();
        Err(anyhow::Error::new(err).context(format!("Failed to launch `{program}`")))
    }

    #[cfg(not(unix))]
    {
        use anyhow::Context;
        let status = cmd
            .status()
            .with_context(|| format!("Failed to launch `{program}`"))?;
        if !status.success() {
            std::process::exit(status.code().unwrap_or(1));
        }
        Ok(())
    }
}

/// Native OpenSSH client opening an interactive shell on `target`, in its landing directory.
pub fn interactive_ssh_command(
    config_path: Option<&Path>,
    target: &SshTarget,
    host_key_policy: HostKeyPolicy,
    landing_dir: Option<&str>,
    has_remote_command: bool,
) -> Command {
    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    target.apply_std_option(&mut cmd);
    cmd.args(["-o", host_key_policy.ssh_option_arg()]);

    if let Some(dir) = landing_dir {
        if has_remote_command {
            eprintln!(
                "ethyr: warning: host '{}' defines OpenSSH RemoteCommand; preserving RemoteCommand instead of applying # dir: {dir}",
                target.dest
            );
            cmd.arg("--").arg(&target.dest);
        } else {
            cmd.arg("-t")
                .arg("--")
                .arg(&target.dest)
                .arg(build_landing_dir_shell_cmd(dir));
        }
    } else {
        cmd.arg("--").arg(&target.dest);
    }

    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn landing_dir_shell_cmd_quotes_spaces_apostrophes_and_tilde_safely() {
        let with_quotes = build_landing_dir_shell_cmd("/srv/my app's dir");
        assert!(with_quotes.contains("'/srv/my app'\\''s dir'"));
        assert!(with_quotes.contains("falling back to $HOME"));

        let with_tilde = build_landing_dir_shell_cmd("~/work/my project");
        assert!(with_tilde.contains("\"$HOME\"/'work/my project'"));

        let home_only = build_landing_dir_shell_cmd("~");
        assert!(home_only.contains("cd \"$HOME\""));
    }
}
