use std::io;
use std::path::Path;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use anyhow::{Context as _, bail};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, ReadBuf};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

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

pub struct SshTransportHandle {
    pub child: Child,
    pub stderr: Arc<Mutex<String>>,
}

impl SshTransportHandle {
    pub fn last_stderr(&self) -> String {
        self.stderr
            .lock()
            .map(|g| g.trim().to_string())
            .unwrap_or_default()
    }
}

impl Drop for SshTransportHandle {
    fn drop(&mut self) {
        let _ = self.child.start_kill();
    }
}

use crate::ssh::options::HostKeyPolicy;

pub fn spawn_sftp_subsystem(
    config_path: Option<&Path>,
    alias: &str,
    host_key_policy: HostKeyPolicy,
    control_path: Option<&Path>,
) -> anyhow::Result<(SshSftpStream, SshTransportHandle)> {
    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    if let Some(cp) = control_path {
        cmd.args([
            "-o",
            "ControlMaster=auto",
            "-o",
            &format!("ControlPath={}", cp.display()),
        ]);
    }
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        host_key_policy.ssh_option_arg(),
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=30",
        alias,
        "-s",
        "sftp",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("Failed to launch `ssh -s sftp` for '{alias}'"))?;

    let stdin = match child.stdin.take() {
        Some(s) => s,
        None => bail!("Failed to acquire stdin of ssh subprocess"),
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => bail!("Failed to acquire stdout of ssh subprocess"),
    };

    let stderr_buf = Arc::new(Mutex::new(String::new()));
    if let Some(mut stderr) = child.stderr.take() {
        let buf_clone = Arc::clone(&stderr_buf);
        tokio::spawn(async move {
            let mut bytes = Vec::new();
            if stderr.read_to_end(&mut bytes).await.is_ok() {
                let text = String::from_utf8_lossy(&bytes).trim().to_string();
                if let Ok(mut guard) = buf_clone.lock() {
                    *guard = text;
                }
            }
        });
    }

    let stream = SshSftpStream { stdin, stdout };
    let handle = SshTransportHandle {
        child,
        stderr: stderr_buf,
    };
    Ok((stream, handle))
}
