use std::collections::HashMap;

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
    pub fn label_for(self, is_local: bool) -> &'static str {
        match (self, is_local) {
            (Self::LocalToRemote, false) => "Local → Remote",
            (Self::RemoteToLocal, false) => "Remote → Local",
            (Self::LocalToRemote, true) => "Left → Right",
            (Self::RemoteToLocal, true) => "Right → Left",
        }
    }
}

#[derive(Debug, Clone)]
pub struct RsyncJob {
    pub direction: SyncDirection,
    pub host_alias: String,
    pub ssh_target: crate::ssh::route::SshTarget,
    pub local_dir: String,
    pub remote_dir: String,
    pub dry_run: bool,
    pub delete_extra: bool,
    /// Leave alone the files that are more recent at the destination.
    pub keep_newer: bool,
    /// Preserve file/directory permissions (`chmod`).
    pub preserve_permissions: bool,
    /// Preserve modified timestamps (`mtime`).
    pub preserve_timestamps: bool,
    /// Keep going, after every change of the source.
    pub watch: bool,
}

/// What the local rsync can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RsyncFeatures {
    /// Since 3.1: global progress.
    pub progress: bool,
    /// Since 3.1, on both sides: names the files left alone by `--update`.
    pub names_kept_files: bool,
    /// Since 3.2.4: remote paths are no longer read again by the remote shell.
    pub literal_paths: bool,
}

impl RsyncFeatures {
    /// `rsync  version 3.2.7  protocol version 31`. macOS has "openrsync" or rsync 2.6.9 instead.
    pub fn from_version_output(output: &str) -> Self {
        let version = output
            .strip_prefix("rsync")
            .and_then(|rest| rest.trim_start().strip_prefix("version "))
            .unwrap_or_default();
        let mut numbers = version.splitn(3, '.').map(|number| {
            let digits = number.split(|c: char| !c.is_ascii_digit()).next();
            digits.and_then(|d| d.parse::<u32>().ok()).unwrap_or(0)
        });
        let mut next = || numbers.next().unwrap_or(0);
        let version = (next(), next(), next());
        Self {
            progress: version >= (3, 1, 0),
            names_kept_files: version >= (3, 1, 0),
            literal_paths: version >= (3, 2, 4),
        }
    }
}

impl RsyncJob {
    /// Whether both sides of this sync are local directories (no SSH transport).
    pub fn is_local(&self) -> bool {
        self.ssh_target.is_empty()
    }

    /// Source and destination, as rsync wants them: the slash means "the content of".
    fn ends(&self, literal_paths: bool) -> (String, String) {
        let left = ensure_trailing_slash(&self.local_dir);
        if self.is_local() {
            let right = ensure_trailing_slash(&self.remote_dir);
            return match self.direction {
                SyncDirection::LocalToRemote => (left, right),
                SyncDirection::RemoteToLocal => (right, left),
            };
        }
        let remote_dir = ensure_trailing_slash(&self.remote_dir);
        let remote_dir = match shlex::try_quote(&remote_dir) {
            Ok(quoted) if !literal_paths => quoted.into_owned(),
            _ => remote_dir,
        };
        let remote = format!("{}:{remote_dir}", self.ssh_target.dest);
        match self.direction {
            SyncDirection::LocalToRemote => (left, remote),
            SyncDirection::RemoteToLocal => (remote, left),
        }
    }

    /// Primary mode flags: `-a` when preserving both permissions and timestamps,
    /// otherwise `-rl` with optional `p` / `t` (plus `z` for remote transfers).
    fn mode_flags(&self) -> &'static str {
        match (
            self.preserve_permissions,
            self.preserve_timestamps,
            self.is_local(),
        ) {
            (true, true, false) => "-az",
            (true, true, true) => "-a",
            (true, false, false) => "-rlpz",
            (true, false, true) => "-rlp",
            (false, true, false) => "-rltz",
            (false, true, true) => "-rlt",
            (false, false, false) => "-rlz",
            (false, false, true) => "-rl",
        }
    }

    /// The command without the options that only matter to ethyr.
    pub fn short_command(&self) -> String {
        let (source, destination) = self.ends(true);
        let flags = self.mode_flags();
        let dry_run = if self.dry_run { " --dry-run" } else { "" };
        let update = if self.keep_newer { " --update" } else { "" };
        let delete = if self.delete_extra { " --delete" } else { "" };
        format!("rsync {flags}{dry_run}{update}{delete} {source} {destination}")
    }
}

/// Arguments of one run. `ssh` is the command rsync connects with (unused for local-to-local sync).
pub fn rsync_args(
    job: &RsyncJob,
    ssh: &str,
    dry_run: bool,
    features: RsyncFeatures,
) -> Vec<String> {
    let mut args = vec![
        job.mode_flags().to_string(),
        // What happens to it, its size, its name.
        "--out-format=%i|%l|%n%L".to_string(),
    ];
    if dry_run {
        args.push("--dry-run".to_string());
    }
    if features.progress {
        args.push("--outbuf=L".to_string());
        args.push("--no-human-readable".to_string());
        if !dry_run {
            args.push("--info=progress2".to_string());
        }
    }
    if job.keep_newer {
        args.push("--update".to_string());
        if features.names_kept_files {
            args.push("--info=skip1".to_string());
        }
    }
    if job.delete_extra {
        args.push("--delete".to_string());
    }
    if !job.is_local() {
        args.extend(["-e".to_string(), ssh.to_string()]);
    }
    let (source, destination) = job.ends(features.literal_paths);
    args.push("--".to_string());
    args.extend([source, destination]);
    args
}

fn ensure_trailing_slash(path: &str) -> String {
    if path.ends_with('/') {
        path.to_string()
    } else {
        format!("{path}/")
    }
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
            is_hidden_summary: false,
            size,
            disk_usage: None,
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
            remote_dir: "/srv/my app".into(),
            dry_run: false,
            delete_extra: true,
            keep_newer: true,
            preserve_permissions: true,
            preserve_timestamps: true,
            watch: false,
        };
        let recent = RsyncFeatures::from_version_output("rsync  version 3.2.7  protocol");
        let args = rsync_args(&job, "ssh -F /tmp/ssh_cfg", false, recent);
        let has = |args: &[String], arg: &str| args.iter().any(|a| a == arg);
        assert!(has(&args, "--delete") && has(&args, "--info=progress2"));
        assert!(!has(&args, "--dry-run"));
        assert_eq!(
            args[args.len() - 5..],
            [
                "-e",
                "ssh -F /tmp/ssh_cfg",
                "--",
                "/tmp/app/",
                "prod.ts.net:/srv/my app/"
            ]
        );
        assert!(has(&rsync_args(&job, "ssh", true, recent), "--dry-run"));
        assert_eq!(
            job.short_command(),
            "rsync -az --update --delete /tmp/app/ prod.ts.net:/srv/my app/"
        );

        // The remote shell would cut the path in two; macOS knows nothing of --info.
        let old = RsyncFeatures::from_version_output("rsync  version 2.6.9  protocol");
        let args = rsync_args(&job, "ssh", false, old);
        assert_eq!(args.last().unwrap(), "prod.ts.net:'/srv/my app/'");
        assert!(has(&args, "--update"));
        assert!(!args.iter().any(|a| a.starts_with("--info")), "{args:?}");

        // Local-to-local sync omits -z and -e and uses plain local paths without quoting.
        let mut local_job = RsyncJob {
            direction: SyncDirection::LocalToRemote,
            host_alias: "Local".into(),
            ssh_target: crate::ssh::route::SshTarget::default(),
            local_dir: "/tmp/left".into(),
            remote_dir: "/tmp/right dir".into(),
            dry_run: false,
            delete_extra: false,
            keep_newer: true,
            preserve_permissions: true,
            preserve_timestamps: true,
            watch: false,
        };
        assert!(local_job.is_local());
        let local_args = rsync_args(&local_job, "", false, recent);
        assert_eq!(local_args[0], "-a");
        assert!(!local_args.iter().any(|a| a == "-e"));
        assert_eq!(local_args[local_args.len() - 3], "--");
        assert_eq!(local_args[local_args.len() - 2], "/tmp/left/");
        assert_eq!(local_args[local_args.len() - 1], "/tmp/right dir/");
        assert_eq!(
            local_job.short_command(),
            "rsync -a --update /tmp/left/ /tmp/right dir/"
        );

        // Separate permissions & timestamps toggles map to -rlp / -rlt / -rl (and +z for remote).
        local_job.preserve_timestamps = false;
        assert_eq!(rsync_args(&local_job, "", false, recent)[0], "-rlp");
        local_job.preserve_permissions = false;
        assert_eq!(rsync_args(&local_job, "", false, recent)[0], "-rl");
        local_job.preserve_timestamps = true;
        assert_eq!(rsync_args(&local_job, "", false, recent)[0], "-rlt");

        let mut remote_no_preserve = job.clone();
        remote_no_preserve.preserve_permissions = false;
        remote_no_preserve.preserve_timestamps = false;
        assert_eq!(
            rsync_args(&remote_no_preserve, "ssh", false, recent)[0],
            "-rlz"
        );
        remote_no_preserve.preserve_permissions = true;
        assert_eq!(
            rsync_args(&remote_no_preserve, "ssh", false, recent)[0],
            "-rlpz"
        );
        remote_no_preserve.preserve_permissions = false;
        remote_no_preserve.preserve_timestamps = true;
        assert_eq!(
            rsync_args(&remote_no_preserve, "ssh", false, recent)[0],
            "-rltz"
        );
    }

    #[test]
    fn the_version_tells_what_rsync_can_do() {
        for (output, progress, literal_paths) in [
            (
                "rsync  version 3.5.2-ga8306e06  protocol version 33\n",
                true,
                true,
            ),
            ("rsync  version 3.2.4  protocol version 31\n", true, true),
            (
                "rsync  version 3.2.4pre1  protocol version 31\n",
                true,
                true,
            ),
            ("rsync  version 3.2.3  protocol version 31\n", true, false),
            ("rsync  version v3.1.0  protocol version 31\n", false, false),
            ("rsync  version 3.0.9  protocol version 30\n", false, false),
            (
                "openrsync: protocol version 29\nrsync version 2.6.9 compatible\n",
                false,
                false,
            ),
        ] {
            assert_eq!(
                RsyncFeatures::from_version_output(output),
                RsyncFeatures {
                    progress,
                    names_kept_files: progress,
                    literal_paths
                },
                "{output}"
            );
        }
    }
}
