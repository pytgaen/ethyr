pub mod control_master;
pub mod keys;
pub mod known_hosts;
pub mod options;
pub mod ping;
pub mod questions;
pub mod route;
pub mod session;
pub mod snippets;
pub mod tailscale;
pub mod tailscale_auth;
pub mod telemetry;
pub mod tmux;
pub mod tunnel;

use std::io;
use std::process::{Output, Stdio};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::process::{Child, Command};

/// `ssh` for a process that lives behind the TUI: a tunnel or the SFTP transport.
///
/// While Ethyr waits for an interactive program (`ssh`, an editor, `rsync`), Ctrl+C reaches every
/// process of the terminal's foreground group. An ignored signal stays ignored across `exec`, so
/// the background connections survive it, and they still stop when the terminal is closed.
pub fn background_ssh() -> Command {
    #[cfg(unix)]
    {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "trap '' INT QUIT; exec ssh \"$@\"", "ssh"]);
        cmd.kill_on_drop(true);
        questions::refuse(&mut cmd);
        cmd
    }
    #[cfg(not(unix))]
    {
        let mut cmd = Command::new("ssh");
        cmd.kill_on_drop(true);
        cmd
    }
}

/// Always POSIX single-quote `s` safely for `sh -c` / remote SSH shell commands.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// POSIX shell-quote `s`, omitting quotes only for non-empty safe ASCII tokens.
pub fn shell_quote_compact(s: &str) -> String {
    if !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':' | b'@')
        })
    {
        return s.to_string();
    }
    sh_quote(s)
}

/// Connect a TCP stream to `(host, port)` safely for both IPv4, IPv6 (bare or `[bracketed]`), and hostnames.
pub async fn connect_host_port(host: &str, port: u16) -> io::Result<TcpStream> {
    let clean = host
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host.trim());
    TcpStream::connect((clean, port)).await
}

#[derive(Debug)]
pub enum CappedCmdError {
    Spawn(io::Error),
    Wait(io::Error),
    Timeout,
}

impl std::fmt::Display for CappedCmdError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(e) | Self::Wait(e) => write!(f, "{e}"),
            Self::Timeout => f.write_str("timed out"),
        }
    }
}

/// Run an async child process with `.kill_on_drop(true)`, a hard timeout, and bounded stdout/stderr
/// buffers so hung or noisy subprocesses can neither leak orphans nor exhaust memory.
pub async fn run_capped_output(
    cmd: &mut Command,
    timeout_dur: Duration,
    max_stdout: usize,
    max_stderr: usize,
) -> Result<Output, CappedCmdError> {
    let mut child = spawn_captured(cmd)?;
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let work = async move {
        let read_out = async move {
            let mut buf = Vec::new();
            if let Some(pipe) = stdout_pipe {
                let _ = pipe.take(max_stdout as u64).read_to_end(&mut buf).await;
                // Drain any remaining bytes up to avoid SIGPIPE only if child isn't exiting;
                // dropping the pipe lets a runaway writer terminate cleanly.
            }
            buf
        };
        let read_err = async move {
            let mut buf = Vec::new();
            if let Some(pipe) = stderr_pipe {
                let _ = pipe.take(max_stderr as u64).read_to_end(&mut buf).await;
            }
            buf
        };
        let (stdout, stderr) = tokio::join!(read_out, read_err);
        let status = child.wait().await.map_err(CappedCmdError::Wait)?;
        Ok(Output {
            status,
            stdout,
            stderr,
        })
    };

    tokio::time::timeout(timeout_dur, work)
        .await
        .map_err(|_| CappedCmdError::Timeout)?
}

/// Like [`run_capped_output`], for a command whose answers are worth having one by one: `on_line`
/// gets each line of its output as it comes, and `timeout_dur` is how long to wait for the next.
/// The output returned only has the errors.
pub async fn run_reading_lines(
    cmd: &mut Command,
    timeout_dur: Duration,
    max_stdout: usize,
    max_stderr: usize,
    mut on_line: impl FnMut(&[u8]),
) -> Result<Output, CappedCmdError> {
    let mut child = spawn_captured(cmd)?;
    let stderr_pipe = child.stderr.take();
    let read_err = tokio::spawn(async move {
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe {
            let _ = pipe.take(max_stderr as u64).read_to_end(&mut buf).await;
        }
        buf
    });
    if let Some(pipe) = child.stdout.take() {
        let mut lines = BufReader::new(pipe.take(max_stdout as u64)).split(b'\n');
        while let Ok(Some(line)) = tokio::time::timeout(timeout_dur, lines.next_segment())
            .await
            .map_err(|_| CappedCmdError::Timeout)?
        {
            on_line(&line);
        }
    }
    let status = tokio::time::timeout(timeout_dur, child.wait())
        .await
        .map_err(|_| CappedCmdError::Timeout)?
        .map_err(CappedCmdError::Wait)?;
    // A shared connection left behind by `ssh` may keep the pipe open.
    let stderr = tokio::time::timeout(Duration::from_secs(1), read_err).await;
    Ok(Output {
        status,
        stdout: Vec::new(),
        stderr: stderr.ok().and_then(Result::ok).unwrap_or_default(),
    })
}

fn spawn_captured(cmd: &mut Command) -> Result<Child, CappedCmdError> {
    cmd.kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if cmd.as_std().get_program() == "ssh" {
        questions::refuse(cmd);
    } else {
        questions::refuse_in_terminal(cmd);
    }
    // Others, such as `sudo`, open the terminal themselves. In a group of its own, a program that
    // does is stopped before it asks, until the timeout ends it.
    #[cfg(unix)]
    if questions::are_refused() {
        cmd.process_group(0);
    }

    cmd.spawn().map_err(CappedCmdError::Spawn)
}
