use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::config::store;
use crate::sftp::transport::SharedConnection;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SnippetKind {
    #[default]
    Host,
    File,
    Any,
}

impl SnippetKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Host => "Host",
            Self::File => "File",
            Self::Any => "Any",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Host => Self::File,
            Self::File => Self::Any,
            Self::Any => Self::Host,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            Self::Host => Self::Any,
            Self::File => Self::Host,
            Self::Any => Self::File,
        }
    }

    pub fn matches_file(self) -> bool {
        matches!(self, Self::File | Self::Any)
    }

    pub fn matches_host(self) -> bool {
        matches!(self, Self::Host | Self::Any)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub kind: SnippetKind,
    /// Optional comma-separated extension filter for File actions (e.g. `tar.gz,tgz,zip`).
    #[serde(default)]
    pub ext_filter: String,
    /// Always ask confirmation before running.
    #[serde(default)]
    pub confirm: bool,
}

impl Snippet {
    pub fn matches_filename(&self, name: &str) -> bool {
        let raw = self.ext_filter.trim();
        if raw.is_empty() {
            return true;
        }
        let lower = name.to_ascii_lowercase();
        raw.split([',', ' ', ';']).any(|tok| {
            let ext = tok.trim().trim_start_matches('.').to_ascii_lowercase();
            !ext.is_empty() && lower.ends_with(&format!(".{ext}"))
        })
    }
}

#[derive(Debug, Clone)]
pub struct FileActionContext {
    pub is_remote: bool,
    pub host_alias: Option<String>,
    pub ssh_target: Option<crate::ssh::route::SshTarget>,
    pub dir: String,
    pub other_dir: Option<String>,
    pub primary_path: String,
    pub primary_name: String,
    pub files: Vec<String>,
}

pub use crate::ssh::sh_quote;

fn stem_of(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for compound in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"] {
        if lower.ends_with(compound) && name.len() > compound.len() {
            return &name[..name.len() - compound.len()];
        }
    }
    match name.rfind('.') {
        Some(idx) if idx > 0 => &name[..idx],
        _ => name,
    }
}

/// Expand `{path}`, `{name}`, `{stem}`, `{dir}`, `{other_dir}`, and `{files}` with POSIX shell quoting
/// in a single left-to-right pass so substituted values are never re-scanned as placeholders.
pub fn expand_file_command(template: &str, ctx: &FileActionContext) -> String {
    let files_joined = if ctx.files.is_empty() {
        sh_quote(&ctx.primary_path)
    } else {
        ctx.files
            .iter()
            .map(|f| sh_quote(f))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let other_dir = ctx.other_dir.as_deref().unwrap_or(&ctx.dir);
    let path_q = sh_quote(&ctx.primary_path);
    let name_q = sh_quote(&ctx.primary_name);
    let stem_q = sh_quote(stem_of(&ctx.primary_name));
    let dir_q = sh_quote(&ctx.dir);
    let other_dir_q = sh_quote(other_dir);

    let replacements: [(&str, &str); 6] = [
        ("{path}", &path_q),
        ("{name}", &name_q),
        ("{stem}", &stem_q),
        ("{dir}", &dir_q),
        ("{other_dir}", &other_dir_q),
        ("{files}", &files_joined),
    ];

    let mut out = String::with_capacity(template.len());
    let mut i = 0;
    while i < template.len() {
        let rest = &template[i..];
        if let Some((token, value)) = replacements.iter().find(|(tok, _)| rest.starts_with(tok)) {
            out.push_str(value);
            i += token.len();
        } else if let Some(ch) = rest.chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SnippetStore {
    pub snippets: Vec<Snippet>,
}

impl SnippetStore {
    pub fn store_path() -> PathBuf {
        crate::fsutil::ethyr_config_dir().join("snippets.json")
    }

    pub fn load() -> Self {
        store::load(&Self::store_path()).unwrap_or_else(Self::default_presets)
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let json = serde_json::to_string_pretty(self)?;
        store::save::<Self>(&Self::store_path(), &json)
    }

    pub fn default_file_presets() -> Vec<Snippet> {
        vec![
            Snippet {
                name: "Compress (.tar.gz)".into(),
                command: "tar -czf {stem}.tar.gz {files}".into(),
                description: "Create a gzipped tar archive from selected/staged items".into(),
                kind: SnippetKind::File,
                ext_filter: String::new(),
                confirm: false,
            },
            Snippet {
                name: "Extract archive".into(),
                command: "case {name} in *.zip) unzip -o {path};; *) tar -xf {path};; esac".into(),
                description: "Extract zip or tar archive into current directory".into(),
                kind: SnippetKind::File,
                ext_filter: "tar.gz,tgz,tar,tar.xz,tar.bz2,zip".into(),
                confirm: false,
            },
            Snippet {
                name: "Extract to opposite pane".into(),
                command: "case {name} in *.zip) unzip -o {path} -d {other_dir};; *) tar -xf {path} -C {other_dir};; esac".into(),
                description: "Extract archive directly into the opposite pane directory".into(),
                kind: SnippetKind::File,
                ext_filter: "tar.gz,tgz,tar,tar.xz,tar.bz2,zip".into(),
                confirm: false,
            },
            Snippet {
                name: "SHA-256 checksum".into(),
                command: "sha256sum {files} 2>/dev/null || shasum -a 256 {files}".into(),
                description: "Compute SHA-256 digest of selected/staged file(s)".into(),
                kind: SnippetKind::File,
                ext_filter: String::new(),
                confirm: false,
            },
            Snippet {
                name: "Inspect TLS cert".into(),
                command: "openssl x509 -in {path} -noout -subject -issuer -dates".into(),
                description: "Show X.509 certificate subject, issuer, and expiry dates".into(),
                kind: SnippetKind::File,
                ext_filter: "pem,crt,cer".into(),
                confirm: false,
            },
            Snippet {
                name: "Line / Word count".into(),
                command: "wc -lwc {files}".into(),
                description: "Count lines, words, and bytes".into(),
                kind: SnippetKind::Any,
                ext_filter: String::new(),
                confirm: false,
            },
        ]
    }

    pub fn default_presets() -> Self {
        let mut snippets = vec![
            Snippet {
                name: "Uptime & Load".into(),
                command: "uptime".into(),
                description: "Show system uptime and load averages".into(),
                kind: SnippetKind::Host,
                ext_filter: String::new(),
                confirm: false,
            },
            Snippet {
                name: "Disk Usage".into(),
                command: "df -hT -x tmpfs -x devtmpfs".into(),
                description: "Mounted filesystems and free disk space".into(),
                kind: SnippetKind::Host,
                ext_filter: String::new(),
                confirm: false,
            },
            Snippet {
                name: "Memory Usage".into(),
                command: "free -h".into(),
                description: "RAM and swap utilization".into(),
                kind: SnippetKind::Host,
                ext_filter: String::new(),
                confirm: false,
            },
            Snippet {
                name: "Docker Containers".into(),
                command: "docker ps --format 'table {{.Names}}\t{{.Status}}\t{{.Ports}}'".into(),
                description: "List running Docker containers".into(),
                kind: SnippetKind::Host,
                ext_filter: String::new(),
                confirm: false,
            },
            Snippet {
                name: "Failed Services".into(),
                command: "systemctl --failed --no-pager".into(),
                description: "Show failed systemd units".into(),
                kind: SnippetKind::Host,
                ext_filter: String::new(),
                confirm: false,
            },
            Snippet {
                name: "Listening Ports".into(),
                command: "ss -tulnp 2>/dev/null || netstat -tuln".into(),
                description: "Inspect listening TCP/UDP sockets".into(),
                kind: SnippetKind::Host,
                ext_filter: String::new(),
                confirm: false,
            },
        ];
        snippets.extend(Self::default_file_presets());
        Self { snippets }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnippetExecStatus {
    Running,
    Done {
        exit_code: i32,
        duration_ms: u128,
        output: String,
    },
    Error {
        duration_ms: u128,
        message: String,
    },
}

#[derive(Debug, Clone)]
pub struct SnippetHostResult {
    pub alias: String,
    pub status: SnippetExecStatus,
}

use crate::ssh::options::{
    HostKeyIssue, HostKeyPolicy, detect_host_key_issue, enrich_host_key_error,
};

#[derive(Debug, Clone)]
pub struct CommandExecOutcome {
    pub status: SnippetExecStatus,
    pub host_key_issue: Option<HostKeyIssue>,
}

/// Run a shell command on a single remote host over SSH with a 30s timeout,
/// returning both the formatted status and any detected OpenSSH host-key issue.
pub async fn run_command_on_host(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
    command: &str,
    host_key_policy: HostKeyPolicy,
) -> CommandExecOutcome {
    let started = Instant::now();
    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_tokio_option(&mut cmd);
    cmd.args(crate::ssh::options::NO_FORWARDS);
    cmd.args(host_key_policy.ssh_args());
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=8",
        "--",
        &ssh_target.dest,
        command,
    ]);

    match crate::ssh::run_capped_output(
        &mut cmd,
        Duration::from_secs(30),
        2 * 1024 * 1024,
        512 * 1024,
    )
    .await
    {
        Ok(out) => {
            let duration_ms = started.elapsed().as_millis();
            let exit_code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let host_key_issue = if !out.status.success() {
                detect_host_key_issue(&stderr)
            } else {
                None
            };
            let mut combined = stdout.trim_end().to_string();
            let err_enriched = enrich_host_key_error(
                &stderr,
                ssh_target.effective_host_for_error(),
                host_key_policy,
            );
            if !err_enriched.is_empty() {
                if !combined.is_empty() {
                    combined.push_str("\n--- stderr ---\n");
                }
                combined.push_str(&err_enriched);
            }
            if combined.is_empty() {
                combined = "(no output)".to_string();
            }
            CommandExecOutcome {
                status: SnippetExecStatus::Done {
                    exit_code,
                    duration_ms,
                    output: combined,
                },
                host_key_issue,
            }
        }
        Err(crate::ssh::CappedCmdError::Timeout) => CommandExecOutcome {
            status: SnippetExecStatus::Error {
                duration_ms: started.elapsed().as_millis(),
                message: "Command timed out after 30s".to_string(),
            },
            host_key_issue: None,
        },
        Err(err) => CommandExecOutcome {
            status: SnippetExecStatus::Error {
                duration_ms: started.elapsed().as_millis(),
                message: format!("Failed to spawn ssh: {err}"),
            },
            host_key_issue: None,
        },
    }
}

/// Run a shell command on a single remote host over SSH with a 30s timeout.
pub async fn run_snippet_on_host(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
    command: &str,
    host_key_policy: HostKeyPolicy,
) -> SnippetExecStatus {
    run_command_on_host(config_path, ssh_target, command, host_key_policy)
        .await
        .status
}

/// Run a file action locally via the host shell (`sh -c` on Unix, PowerShell on Windows) with a 60s timeout.
pub async fn run_local_file_action(dir: &str, command: &str) -> SnippetExecStatus {
    let started = Instant::now();
    #[cfg(unix)]
    let mut cmd = {
        let mut c = Command::new("sh");
        c.arg("-c").arg(command);
        c
    };
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", command]);
        c
    };
    if !dir.is_empty() && Path::new(dir).is_dir() {
        cmd.current_dir(dir);
    }
    match crate::ssh::run_capped_output(
        &mut cmd,
        Duration::from_secs(60),
        2 * 1024 * 1024,
        512 * 1024,
    )
    .await
    {
        Ok(out) => {
            let duration_ms = started.elapsed().as_millis();
            let exit_code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let mut combined = stdout.trim_end().to_string();
            let err_trim = stderr.trim_end();
            if !err_trim.is_empty() {
                if !combined.is_empty() {
                    combined.push_str("\n--- stderr ---\n");
                }
                combined.push_str(err_trim);
            }
            if combined.is_empty() {
                combined = "(no output)".to_string();
            }
            SnippetExecStatus::Done {
                exit_code,
                duration_ms,
                output: combined,
            }
        }
        Err(crate::ssh::CappedCmdError::Timeout) => SnippetExecStatus::Error {
            duration_ms: started.elapsed().as_millis(),
            message: "Action timed out after 60s (it cannot ask for a password here)".to_string(),
        },
        Err(err) => SnippetExecStatus::Error {
            duration_ms: started.elapsed().as_millis(),
            message: format!("Failed to spawn shell: {err}"),
        },
    }
}

/// Run a file action on a remote SSH host inside `dir` (reusing ControlMaster when available).
pub async fn run_remote_file_action(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
    shared: Option<&SharedConnection>,
    host_key_policy: HostKeyPolicy,
    dir: &str,
    command: &str,
) -> SnippetExecStatus {
    let started = Instant::now();
    let remote_cmd = if dir.is_empty() {
        command.to_string()
    } else {
        format!("cd -- {} && {command}", sh_quote(dir))
    };
    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_tokio_option(&mut cmd);
    cmd.args(crate::ssh::options::NO_FORWARDS);
    cmd.args(host_key_policy.ssh_args());
    cmd.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8"]);
    if let Some(shared) = shared {
        cmd.arg("-o")
            .arg("ControlMaster=auto")
            .arg("-o")
            .arg(format!("ControlPath={}", shared.socket().display()));
    }
    cmd.arg("--").arg(&ssh_target.dest).arg(remote_cmd);

    match crate::ssh::run_capped_output(
        &mut cmd,
        Duration::from_secs(60),
        2 * 1024 * 1024,
        512 * 1024,
    )
    .await
    {
        Ok(out) => {
            let duration_ms = started.elapsed().as_millis();
            let exit_code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let mut combined = stdout.trim_end().to_string();
            let err_enriched = enrich_host_key_error(
                &stderr,
                ssh_target.effective_host_for_error(),
                host_key_policy,
            );
            if !err_enriched.is_empty() {
                if !combined.is_empty() {
                    combined.push_str("\n--- stderr ---\n");
                }
                combined.push_str(&err_enriched);
            }
            if combined.is_empty() {
                combined = "(no output)".to_string();
            }
            SnippetExecStatus::Done {
                exit_code,
                duration_ms,
                output: combined,
            }
        }
        Err(crate::ssh::CappedCmdError::Timeout) => SnippetExecStatus::Error {
            duration_ms: started.elapsed().as_millis(),
            message: "Remote action timed out after 60s".to_string(),
        },
        Err(err) => SnippetExecStatus::Error {
            duration_ms: started.elapsed().as_millis(),
            message: format!("Failed to spawn ssh: {err}"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_file_placeholders_safely_and_matches_extensions() {
        let ctx = FileActionContext {
            is_remote: false,
            host_alias: None,
            ssh_target: None,
            dir: "/tmp/my dir".into(),
            other_dir: Some("/tmp/out".into()),
            primary_path: "/tmp/my dir/app's.tar.gz".into(),
            primary_name: "app's.tar.gz".into(),
            files: vec![
                "/tmp/my dir/app's.tar.gz".into(),
                "/tmp/my dir/other.txt".into(),
            ],
        };
        let expanded = expand_file_command(
            "tar -czf {stem}.bak -C {other_dir} {files} # {name} in {dir}",
            &ctx,
        );
        assert!(expanded.contains("'app'\\''s'.bak"), "{expanded}");
        assert!(expanded.contains("'/tmp/out'"), "{expanded}");
        assert!(expanded.contains("'/tmp/my dir/other.txt'"), "{expanded}");

        let extract = Snippet {
            name: "Extract".into(),
            command: "tar -xf {path}".into(),
            description: String::new(),
            kind: SnippetKind::File,
            ext_filter: "tar.gz, zip".into(),
            confirm: false,
        };
        assert!(extract.matches_filename("backup.tar.gz"));
        assert!(extract.matches_filename("ARCHIVE.ZIP"));
        assert!(!extract.matches_filename("notes.txt"));

        // Legacy JSON without kind/ext_filter/confirm deserializes cleanly as Host.
        let legacy = r#"{"name":"Uptime","command":"uptime","description":""}"#;
        let parsed: Snippet = serde_json::from_str(legacy).unwrap();
        assert_eq!(parsed.kind, SnippetKind::Host);
        assert!(!parsed.confirm);
        assert!(parsed.ext_filter.is_empty());
    }

    #[test]
    fn expand_file_command_prevents_second_pass_shell_injection() {
        let ctx = FileActionContext {
            is_remote: false,
            host_alias: None,
            ssh_target: None,
            dir: "/tmp/$(touch /tmp/pwned)".into(),
            other_dir: Some("/tmp/$(id)".into()),
            primary_path: "/tmp/$(touch /tmp/pwned)/{dir}".into(),
            primary_name: "{dir}".into(),
            files: vec!["/tmp/$(touch /tmp/pwned)/{other_dir}".into()],
        };
        let expanded = expand_file_command("wc -lwc {path} && ls {files}", &ctx);
        assert_eq!(
            expanded,
            "wc -lwc '/tmp/$(touch /tmp/pwned)/{dir}' && ls '/tmp/$(touch /tmp/pwned)/{other_dir}'"
        );
    }

    #[test]
    fn default_presets_serialize_and_deserialize() {
        let store = SnippetStore::default_presets();
        assert!(store.snippets.len() >= 5);
        let json = serde_json::to_string(&store).unwrap();
        let parsed: SnippetStore = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.snippets, store.snippets);
    }
}
