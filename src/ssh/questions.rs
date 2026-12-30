//! Programs that run behind the interface must not ask anything: the question would be written over
//! it, and the answer would take keys meant for ethyr.
//!
//! `BatchMode=yes` is not enough: `ssh` does not pass it on to the jump host, and Git starts `ssh`
//! without it. So `ssh` is told to get its answers from a small script, which has none.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use tokio::process::Command;

/// Set once the interface runs. The inner value is `None` when the script cannot be used here.
static REFUSAL: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Called by `ssh` and Git with the question as only argument. An empty answer to a password would
/// be sent to the server, three times, and servers block those who fail too often: `ssh` is stopped
/// instead. It goes on with the next key when a passphrase is missing, and explains an unknown host
/// key by itself.
#[cfg(unix)]
const SCRIPT: &str = r#"#!/bin/sh
# Written by ethyr, for the programs it runs behind its interface.
[ "$SSH_ASKPASS_PROMPT" = none ] && exit 0
case $1 in
  *'(yes/no'* | *://*) ;;
  *passphrase*) printf '%s\n' "${1%: } cannot be asked here: load the key with ssh-add" >&2 ;;
  *) printf '%s\n' "Authentication failed: it needs an answer to \"${1%: }\"" >&2; kill "$PPID" ;;
esac
exit 1
"#;

/// The terminal belongs to the interface from now on. On the command line, questions are welcome.
pub fn refuse_from_now_on() {
    let _ = REFUSAL.set(install_script());
}

/// Whether [`refuse_from_now_on`] was called.
#[cfg(unix)]
pub fn are_refused() -> bool {
    REFUSAL.get().is_some()
}

/// `ssh`, or a program that only starts `ssh`, asks nothing.
pub fn refuse(cmd: &mut Command) {
    if let Some(Some(script)) = REFUSAL.get() {
        answer_with(cmd, Some(script));
    }
}

/// [`refuse`] for Git and the user's own commands: a window the user has set up for passwords stays
/// in use, since it does not touch the terminal.
pub fn refuse_in_terminal(cmd: &mut Command) {
    if let Some(Some(script)) = REFUSAL.get() {
        answer_with(cmd, (!has_password_window()).then_some(script));
    }
}

/// Without a script, the one in the environment is used.
fn answer_with(cmd: &mut Command, script: Option<&Path>) {
    cmd.env("SSH_ASKPASS_REQUIRE", "force");
    if let Some(script) = script {
        cmd.env("SSH_ASKPASS", script);
    }
}

fn has_password_window() -> bool {
    let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    is_set("SSH_ASKPASS") && (is_set("DISPLAY") || is_set("WAYLAND_DISPLAY"))
}

#[cfg(unix)]
fn install_script() -> Option<PathBuf> {
    let path = super::control_master::socket_dir()
        .ok()?
        .join("no-questions");
    write_script(&path).then_some(path)
}

/// `false` when it does not run, as in a directory mounted with `noexec`.
#[cfg(unix)]
fn write_script(path: &Path) -> bool {
    use crate::fsutil::{WriteMode, atomic_write};
    use std::io::ErrorKind;
    use std::process::Stdio;
    use std::time::Duration;

    if atomic_write(path, SCRIPT.as_bytes(), WriteMode::Force(0o700)).is_err() {
        return false;
    }
    // A program started by another thread while the file was open for writing holds it for a moment,
    // and Linux does not run a file that is being written.
    for _ in 0..50 {
        let trial = std::process::Command::new(path)
            .env("SSH_ASKPASS_PROMPT", "none")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        match trial {
            Err(err) if err.kind() == ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(Duration::from_millis(10));
            }
            trial => return trial.is_ok_and(|status| status.success()),
        }
    }
    false
}

#[cfg(not(unix))]
fn install_script() -> Option<PathBuf> {
    None
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// What `ssh` does with a question: whether it goes on, and what the user can read.
    async fn ask(script: &Path, question: &str) -> (bool, String) {
        let mut ssh = Command::new("sh");
        ssh.args(["-c", "\"$SSH_ASKPASS\" \"$1\"; echo next", "ssh", question]);
        answer_with(&mut ssh, Some(script));
        let out = ssh.output().await.unwrap();
        (
            out.stdout == b"next\n",
            String::from_utf8(out.stderr).unwrap(),
        )
    }

    #[tokio::test]
    async fn a_question_gets_no_answer_and_a_password_is_never_sent() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("no-questions");
        assert!(write_script(&script));

        for question in ["me@jump's password: ", "(me@jump) Verification code: "] {
            let (goes_on, message) = ask(&script, question).await;
            assert!(!goes_on, "an empty answer would be sent");
            assert!(message.contains(question.trim_end_matches(": ")));
            // Files then offers to log in with OpenSSH itself.
            assert!(crate::ssh::control_master::is_interactive_auth_error(
                &message
            ));
        }

        let (goes_on, message) = ask(&script, "Enter passphrase for key '/k': ").await;
        assert!(goes_on, "another key may do");
        assert!(message.contains("'/k'") && message.contains("ssh-add"));

        for question in [
            "Are you sure you want to continue connecting (yes/no/[fingerprint])? ",
            "Password for 'https://me@example.org': ",
        ] {
            assert_eq!(ask(&script, question).await, (true, String::new()));
        }
    }
}
