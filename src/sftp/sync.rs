use std::collections::HashMap;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};

use anyhow::Context;

use super::FileEntry;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffStatus {
    OnlyHere,
    Newer,
    Older,
    DiffSize,
    Same,
}

impl DiffStatus {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::OnlyHere => "+",
            Self::Newer => "▲",
            Self::Older => "▼",
            Self::DiffSize => "≠",
            Self::Same => "=",
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct PaneDiffSummary {
    pub local: HashMap<String, DiffStatus>,
    pub remote: HashMap<String, DiffStatus>,
    pub local_only: usize,
    pub remote_only: usize,
    pub changed: usize,
}

/// Compare local and remote directory listings by filename, size, and mtime (2s tolerance).
pub fn compute_pane_diff(
    local_entries: &[FileEntry],
    remote_entries: &[FileEntry],
) -> PaneDiffSummary {
    let mut summary = PaneDiffSummary::default();

    let local_map: HashMap<&str, &FileEntry> = local_entries
        .iter()
        .filter(|e| !e.is_parent)
        .map(|e| (e.name.as_str(), e))
        .collect();
    let remote_map: HashMap<&str, &FileEntry> = remote_entries
        .iter()
        .filter(|e| !e.is_parent)
        .map(|e| (e.name.as_str(), e))
        .collect();

    for (name, l) in &local_map {
        match remote_map.get(name) {
            None => {
                summary.local.insert(l.path.clone(), DiffStatus::OnlyHere);
                summary.local_only += 1;
            }
            Some(r) => {
                let (ls, rs) = compare_pair(l, r);
                if ls != DiffStatus::Same {
                    summary.changed += 1;
                }
                summary.local.insert(l.path.clone(), ls);
                summary.remote.insert(r.path.clone(), rs);
            }
        }
    }

    for (name, r) in &remote_map {
        if !local_map.contains_key(name) {
            summary.remote.insert(r.path.clone(), DiffStatus::OnlyHere);
            summary.remote_only += 1;
        }
    }

    summary
}

fn compare_pair(local: &FileEntry, remote: &FileEntry) -> (DiffStatus, DiffStatus) {
    if local.is_dir && remote.is_dir {
        return (DiffStatus::Same, DiffStatus::Same);
    }
    if local.is_dir != remote.is_dir {
        return (DiffStatus::DiffSize, DiffStatus::DiffSize);
    }

    if let (Some(lm), Some(rm)) = (local.modified, remote.modified) {
        let delta = lm.timestamp() - rm.timestamp();
        if delta > 2 {
            return (DiffStatus::Newer, DiffStatus::Older);
        }
        if delta < -2 {
            return (DiffStatus::Older, DiffStatus::Newer);
        }
    }

    if local.size != remote.size {
        (DiffStatus::DiffSize, DiffStatus::DiffSize)
    } else {
        (DiffStatus::Same, DiffStatus::Same)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDirection {
    LocalToRemote,
    RemoteToLocal,
}

impl SyncDirection {
    pub fn label(self) -> &'static str {
        match self {
            Self::LocalToRemote => "Local → Remote",
            Self::RemoteToLocal => "Remote → Local",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RsyncJob {
    pub direction: SyncDirection,
    pub host_alias: String,
    pub ssh_target: String,
    pub local_dir: String,
    pub remote_dir: String,
    pub dry_run: bool,
    pub delete_extra: bool,
}

use crate::ssh::options::HostKeyPolicy;

pub fn build_rsync_args(
    config_path: Option<&Path>,
    job: &RsyncJob,
    host_key_policy: HostKeyPolicy,
) -> Vec<String> {
    let mut args = vec![
        "-avz".to_string(),
        "--human-readable".to_string(),
        "--progress".to_string(),
    ];

    if job.dry_run {
        args.push("--dry-run".to_string());
        args.push("--itemize-changes".to_string());
    }
    if job.delete_extra {
        args.push("--delete".to_string());
    }

    let opt = host_key_policy.ssh_option_arg();
    let ssh_cmd = match config_path {
        Some(cfg) => format!("ssh -F {} -o {opt}", cfg.display()),
        None => format!("ssh -o {opt}"),
    };
    args.push("-e".to_string());
    args.push(ssh_cmd);

    let local_slash = ensure_trailing_slash(&job.local_dir);
    let remote_slash = format!(
        "{}:{}",
        job.ssh_target,
        ensure_trailing_slash(&job.remote_dir)
    );

    match job.direction {
        SyncDirection::LocalToRemote => {
            args.push(local_slash);
            args.push(remote_slash);
        }
        SyncDirection::RemoteToLocal => {
            args.push(remote_slash);
            args.push(local_slash);
        }
    }

    args
}

fn ensure_trailing_slash(path: &str) -> String {
    if path.ends_with('/') {
        path.to_string()
    } else {
        format!("{path}/")
    }
}

/// Run `rsync` interactively while the TUI is suspended so the user sees live progress / dry-run diff.
pub fn run_interactive_rsync(
    config_path: Option<&Path>,
    job: &RsyncJob,
    host_key_policy: HostKeyPolicy,
) -> anyhow::Result<ExitStatus> {
    let args = build_rsync_args(config_path, job, host_key_policy);
    let mode_tag = if job.dry_run { " [DRY RUN]" } else { "" };
    println!(
        "=== ethyr rsync ({}){mode_tag} ===\n$ rsync {}\n",
        job.direction.label(),
        args.join(" ")
    );

    let status = Command::new("rsync")
        .args(&args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .context("Failed to launch `rsync` (is rsync installed?)")?;

    let msg = if status.success() {
        "\nrsync finished. Press Enter to return to ethyr..."
    } else {
        "\nrsync failed. Press Enter to return to ethyr..."
    };
    let _ = write!(io::stdout(), "{msg}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().read_line(&mut line);

    Ok(status)
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone, Utc};

    use super::*;

    fn mk(name: &str, size: u64, ts: i64) -> FileEntry {
        FileEntry {
            name: name.into(),
            path: format!("/p/{name}"),
            is_dir: false,
            is_symlink: false,
            is_parent: false,
            size,
            modified: Some(Utc.timestamp_opt(ts, 0).unwrap().into()),
            mode: 0o644,
            permissions: "-rw-r--r--".into(),
        }
    }

    #[test]
    fn computes_pane_diff_statuses_accurately() {
        let local = vec![
            mk("same.txt", 100, 1000),
            mk("newer.txt", 120, 1050),
            mk("local_only.txt", 50, 1000),
            mk("diffsize.bin", 200, 1000),
        ];
        let remote = vec![
            mk("same.txt", 100, 1001),
            mk("newer.txt", 100, 1000),
            mk("remote_only.txt", 80, 1000),
            mk("diffsize.bin", 250, 1000),
        ];

        let diff = compute_pane_diff(&local, &remote);
        assert_eq!(diff.local_only, 1);
        assert_eq!(diff.remote_only, 1);
        assert_eq!(diff.changed, 2);
        assert_eq!(diff.local["/p/same.txt"], DiffStatus::Same);
        assert_eq!(diff.local["/p/newer.txt"], DiffStatus::Newer);
        assert_eq!(diff.remote["/p/newer.txt"], DiffStatus::Older);
        assert_eq!(diff.local["/p/local_only.txt"], DiffStatus::OnlyHere);
        assert_eq!(diff.remote["/p/remote_only.txt"], DiffStatus::OnlyHere);
        assert_eq!(diff.local["/p/diffsize.bin"], DiffStatus::DiffSize);
    }

    #[test]
    fn builds_rsync_args_with_flags_and_trailing_slashes() {
        let job = RsyncJob {
            direction: SyncDirection::LocalToRemote,
            host_alias: "prod".into(),
            ssh_target: "prod.ts.net".into(),
            local_dir: "/tmp/app".into(),
            remote_dir: "/srv/app".into(),
            dry_run: true,
            delete_extra: true,
        };
        let args = build_rsync_args(
            Some(Path::new("/tmp/ssh_cfg")),
            &job,
            HostKeyPolicy::AcceptNew,
        );
        assert!(args.contains(&"--dry-run".to_string()));
        assert!(args.contains(&"--delete".to_string()));
        assert!(
            args.contains(&"ssh -F /tmp/ssh_cfg -o StrictHostKeyChecking=accept-new".to_string())
        );
        assert_eq!(args[args.len() - 2], "/tmp/app/");
        assert_eq!(args[args.len() - 1], "prod.ts.net:/srv/app/");
    }
}
