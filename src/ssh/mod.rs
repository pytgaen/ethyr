pub mod control_master;
pub mod keys;
pub mod known_hosts;
pub mod options;
pub mod ping;
pub mod route;
pub mod session;
pub mod snippets;
pub mod tailscale;
pub mod telemetry;
pub mod tmux;
pub mod tunnel;

/// `ssh` for a process that lives behind the TUI: a tunnel or the SFTP transport.
///
/// While Ethyr waits for an interactive program (`ssh`, an editor, `rsync`), Ctrl+C reaches every
/// process of the terminal's foreground group. An ignored signal stays ignored across `exec`, so
/// the background connections survive it, and they still stop when the terminal is closed.
pub fn background_ssh() -> tokio::process::Command {
    #[cfg(unix)]
    {
        let mut cmd = tokio::process::Command::new("/bin/sh");
        cmd.args(["-c", "trap '' INT QUIT; exec ssh \"$@\"", "ssh"]);
        cmd
    }
    #[cfg(not(unix))]
    tokio::process::Command::new("ssh")
}
