use std::io;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use anyhow::{Context as _, bail};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::{Duration, timeout};

/// Only the first part of what `ssh` prints is kept: enough for any error message.
const MAX_STDERR_BYTES: usize = 64 * 1024;

/// Bidirectional async byte stream backed by an OpenSSH `ssh -T <host> -s sftp` subprocess.
///
/// Using OpenSSH as the transport layer inherits 100% of `~/.ssh/config`:
/// `ProxyJump`, `ProxyCommand`, `Include`, `ControlMaster`, ssh-agent, FIDO2/YubiKey, etc.
pub struct SshSftpStream {
    stdin: ChildStdin,
    stdout: ChildStdout,
}

impl AsyncRead for SshSftpStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdout).poll_read(cx, buf)
    }
}

impl AsyncWrite for SshSftpStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stdin).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdin).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stdin).poll_shutdown(cx)
    }
}

/// A stream whose end can be waited for.
///
/// russh-sftp drops the stream once the other side has closed it, but leaves the requests already
/// sent waiting for their timeout.
pub struct WatchedStream<S> {
    stream: S,
    _open: watch::Sender<()>,
}

impl<S> WatchedStream<S> {
    pub fn new(stream: S) -> (Self, StreamEnd) {
        let (open, end) = watch::channel(());
        let stream = Self {
            stream,
            _open: open,
        };
        (stream, StreamEnd(end))
    }
}

/// Tells when a [`WatchedStream`] is gone.
#[derive(Clone)]
pub struct StreamEnd(watch::Receiver<()>);

impl StreamEnd {
    pub fn reached(&self) -> bool {
        self.0.has_changed().is_err()
    }

    pub async fn wait(&self) {
        // Nothing is ever sent: this only returns when the sender is dropped.
        while self.0.clone().changed().await.is_ok() {}
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for WatchedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for WatchedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// What `ssh` has printed so far.
#[derive(Clone, Default)]
pub struct SshMessages {
    buffer: Arc<Mutex<Vec<u8>>>,
    /// Bytes to ignore: login banners are printed there too.
    skip: usize,
}

impl SshMessages {
    /// Only what is printed from now on.
    pub fn starting_now(&self) -> Self {
        Self {
            buffer: Arc::clone(&self.buffer),
            skip: self.buffer.lock().map_or(0, |b| b.len()),
        }
    }

    pub fn last_line(&self) -> Option<String> {
        let buffer = self.buffer.lock().ok()?;
        let text = String::from_utf8_lossy(buffer.get(self.skip..)?);
        let line = text.lines().rev().map(str::trim).find(|l| !l.is_empty())?;
        Some(line.to_string())
    }
}

pub struct SshTransportHandle {
    pub child: Child,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_task: Option<JoinHandle<()>>,
}

impl SshTransportHandle {
    pub fn messages(&self) -> SshMessages {
        SshMessages {
            buffer: Arc::clone(&self.stderr),
            skip: 0,
        }
    }

    pub fn last_stderr(&self) -> String {
        self.stderr
            .lock()
            .map(|g| String::from_utf8_lossy(&g).trim().to_string())
            .unwrap_or_default()
    }

    /// What `ssh` printed, once it has stopped. The wait is short because a ProxyCommand or a
    /// ControlMaster started by `ssh` may hold the pipe open.
    pub async fn final_stderr(&mut self) -> String {
        if let Some(task) = self.stderr_task.take() {
            let _ = timeout(Duration::from_millis(300), task).await;
        }
        self.last_stderr()
    }
}

impl Drop for SshTransportHandle {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

use crate::ssh::background_ssh;
use crate::ssh::options::{HostKeyPolicy, NO_FORWARDS};

fn sftp_command(
    config_path: Option<&Path>,
    target: &crate::ssh::route::SshTarget,
    host_key_policy: HostKeyPolicy,
    control_path: Option<&Path>,
) -> Command {
    let mut cmd = background_ssh();
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    target.apply_tokio_option(&mut cmd);
    if let Some(cp) = control_path {
        cmd.args([
            "-o",
            "ControlMaster=auto",
            "-o",
            &format!("ControlPath={}", cp.display()),
        ]);
    }
    cmd.args(NO_FORWARDS);
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        host_key_policy.ssh_option_arg(),
        "-o",
        "ConnectTimeout=10",
        "-o",
        // Three missed replies end `ssh`: a dead network is noticed within a minute.
        "ServerAliveInterval=15",
        "-s",
        "--",
        &target.dest,
        "sftp",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);
    cmd
}

pub fn spawn_sftp_subsystem(
    config_path: Option<&Path>,
    target: &crate::ssh::route::SshTarget,
    host_key_policy: HostKeyPolicy,
    control_path: Option<&Path>,
) -> anyhow::Result<(SshSftpStream, SshTransportHandle)> {
    let mut child = sftp_command(config_path, target, host_key_policy, control_path)
        .spawn()
        .with_context(|| format!("Failed to launch `ssh -s sftp` for '{target}'"))?;

    let stdin = match child.stdin.take() {
        Some(s) => s,
        None => bail!("Failed to acquire stdin of ssh subprocess"),
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => bail!("Failed to acquire stdout of ssh subprocess"),
    };

    let stderr_buf = Arc::new(Mutex::new(Vec::new()));
    let stderr_task = child.stderr.take().map(|mut stderr| {
        let buf_clone = Arc::clone(&stderr_buf);
        tokio::spawn(async move {
            let mut chunk = [0u8; 4096];
            while let Ok(n) = stderr.read(&mut chunk).await {
                if n == 0 {
                    break;
                }
                if let Ok(mut buf) = buf_clone.lock() {
                    let room = MAX_STDERR_BYTES.saturating_sub(buf.len());
                    buf.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
        })
    });

    let stream = SshSftpStream { stdin, stdout };
    let handle = SshTransportHandle {
        child,
        stderr: stderr_buf,
        stderr_task,
    };
    Ok((stream, handle))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_leaves_the_forwarded_ports_to_the_tunnels() {
        let cmd = sftp_command(
            None,
            &crate::ssh::route::SshTarget::new("web"),
            HostKeyPolicy::AcceptNew,
            None,
        );
        let args: Vec<_> = cmd.as_std().get_args().collect();
        let option = args.iter().position(|a| *a == "ClearAllForwardings=yes");
        let sep = args.iter().position(|a| *a == "--");
        let subsys = args.iter().position(|a| *a == "-s");
        let host = args.iter().position(|a| *a == "web");
        assert!(option.is_some() && option < host, "{args:?}");
        assert!(
            subsys.is_some() && sep.is_some() && subsys < sep && sep < host,
            "{args:?}"
        );
    }
}
