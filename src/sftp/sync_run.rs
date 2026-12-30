//! Folder synchronization: `rsync` runs behind the TUI, once or after every change.
//!
//! Each run compares both sides first (`--dry-run`). This gives the exact amount of work, which
//! rsync's own percentage does not, and a chance to stop before deleting more than expected.

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use chrono::{DateTime, Local};
use tokio::io::AsyncReadExt;
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use super::client::compute_speed_eta;
use super::sync::{RsyncFeatures, RsyncJob, SyncDirection, rsync_args};
use super::{FileTotal, TransferDirection, TransferProgress, TransferSize};
use crate::ssh::control_master::{socket_dir, socket_path_for};
use crate::ssh::options::{HostKeyPolicy, enrich_host_key_error};

/// While watching, more deletions than this in one go need a new confirmation.
const MAX_WATCHED_DELETIONS: usize = 50;
const MAX_LINES: usize = 2000;
const MAX_WARNINGS: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    New,
    Updated,
    Deleted,
    /// Same content: only the permissions, the owner or the date differ.
    Attributes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncChange {
    pub kind: ChangeKind,
    pub path: String,
    /// Size of the file when its content is copied, `None` for anything else.
    pub copied: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SyncCounts {
    pub copied: FileTotal,
    pub deleted: usize,
    /// Directories, links and attributes.
    pub others: usize,
}

impl SyncCounts {
    fn add(&mut self, change: &SyncChange) {
        match (change.kind, change.copied) {
            (ChangeKind::Deleted, _) => self.deleted += 1,
            (_, Some(bytes)) => self.copied.add(bytes),
            (_, None) => self.others += 1,
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug)]
pub enum SyncEvent {
    Comparing,
    /// The comparison is over and found this much to do.
    Copying(SyncCounts),
    Change(SyncChange),
    /// Files finished and bytes copied in this run.
    Progress(FileTotal),
    Warning(String),
    /// All the files left alone because they are newer at the destination.
    Kept(Vec<String>),
    RunDone {
        counts: SyncCounts,
        /// Why some of the files were left out.
        problem: Option<String>,
    },
    /// Waiting for the next change.
    Watching,
    Retrying {
        reason: String,
        delay: Duration,
    },
    Ended(SyncEnd),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEnd {
    Done,
    Stopped,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncPhase {
    Comparing,
    Copying,
    Watching,
    Retrying { reason: String, delay: Duration },
    Ended(SyncEnd),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncLine {
    Change(SyncChange),
    Warning(String),
    /// Newer at the destination, left alone.
    Kept(String),
    /// Start of the changes of one run, while watching.
    Run(DateTime<Local>),
}

/// A synchronization as the TUI shows it.
pub struct SyncState {
    pub id: u64,
    pub job: RsyncJob,
    pub phase: SyncPhase,
    /// What the current run has to do.
    planned: SyncCounts,
    progress: FileTotal,
    copy_started: Instant,
    current: String,
    /// How many files are newer at the destination.
    pub kept: usize,
    /// Everything done by the runs that are over.
    pub total: SyncCounts,
    pub runs: usize,
    pub last_run: Option<DateTime<Local>>,
    pub problem: Option<String>,
    pub lines: VecDeque<SyncLine>,
    /// First line shown, `None` to follow the end of the list.
    pub scroll: Option<usize>,
    stop: watch::Sender<bool>,
}

impl SyncState {
    pub fn new(id: u64, job: RsyncJob, stop: watch::Sender<bool>) -> Self {
        Self {
            id,
            job,
            phase: SyncPhase::Comparing,
            planned: SyncCounts::default(),
            progress: FileTotal::default(),
            copy_started: Instant::now(),
            current: String::new(),
            kept: 0,
            total: SyncCounts::default(),
            runs: 0,
            last_run: None,
            problem: None,
            lines: VecDeque::new(),
            scroll: None,
            stop,
        }
    }

    pub fn stop(&self) {
        let _ = self.stop.send(true);
    }

    pub fn is_active(&self) -> bool {
        !matches!(self.phase, SyncPhase::Ended(_))
    }

    /// A dry run found something to do: the next step is to do it.
    pub fn offers_the_real_run(&self) -> bool {
        self.job.dry_run && self.phase == SyncPhase::Ended(SyncEnd::Done) && !self.total.is_empty()
    }

    pub fn apply(&mut self, event: SyncEvent) {
        if self.phase == SyncPhase::Copying
            && matches!(event, SyncEvent::Retrying { .. } | SyncEvent::Ended(_))
        {
            // The run was cut short, but these files are there.
            self.total.copied.files += self.progress.files;
            if self.progress.files > 0 {
                self.total.copied.bytes += self.progress.bytes;
            }
        }
        match event {
            SyncEvent::Comparing => self.phase = SyncPhase::Comparing,
            SyncEvent::Copying(planned) => {
                self.phase = SyncPhase::Copying;
                self.planned = planned;
                self.progress = FileTotal::default();
                self.copy_started = Instant::now();
                self.current.clear();
                if self.job.watch {
                    self.push(SyncLine::Run(Local::now()));
                }
            }
            SyncEvent::Change(change) => {
                if change.copied.is_some() {
                    self.current.clone_from(&change.path);
                }
                self.push(SyncLine::Change(change));
            }
            SyncEvent::Progress(progress) => self.progress = progress,
            SyncEvent::Warning(text) => self.push(SyncLine::Warning(text)),
            SyncEvent::Kept(files) => {
                self.kept = files.len();
                for file in files.into_iter().take(MAX_WARNINGS) {
                    self.push(SyncLine::Kept(file));
                }
            }
            SyncEvent::RunDone { counts, problem } => {
                self.progress = FileTotal::default();
                self.runs += 1;
                self.problem = problem;
                self.last_run = Some(Local::now());
                self.total.copied.files += counts.copied.files;
                self.total.copied.bytes += counts.copied.bytes;
                self.total.deleted += counts.deleted;
                self.total.others += counts.others;
            }
            SyncEvent::Watching => self.phase = SyncPhase::Watching,
            SyncEvent::Retrying { reason, delay } => {
                self.phase = SyncPhase::Retrying { reason, delay };
            }
            SyncEvent::Ended(end) => self.phase = SyncPhase::Ended(end),
        }
    }

    fn push(&mut self, line: SyncLine) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
            self.scroll = self.scroll.map(|first| first.saturating_sub(1));
        }
        self.lines.push_back(line);
    }

    pub fn planned_files(&self) -> usize {
        self.planned.copied.files
    }

    /// Whether this copy lasts: a small one would only make the panes blink.
    pub fn is_long_copy(&self) -> bool {
        self.phase == SyncPhase::Copying
            && self.planned_files() > 0
            && self.copy_started.elapsed() > Duration::from_millis(700)
    }

    /// Progress of the copy going on.
    pub fn transfer(&self) -> Option<TransferProgress> {
        if self.phase != SyncPhase::Copying {
            return None;
        }
        let (bytes_per_sec, eta_secs) = compute_speed_eta(
            self.copy_started,
            self.progress.bytes,
            Some(self.planned.copied.bytes),
        );
        Some(TransferProgress {
            direction: match (self.job.direction, self.job.is_local()) {
                (SyncDirection::LocalToRemote, false) => TransferDirection::Upload,
                (SyncDirection::RemoteToLocal, false) => TransferDirection::Download,
                (SyncDirection::LocalToRemote, true) => TransferDirection::LocalLeftToRight,
                (SyncDirection::RemoteToLocal, true) => TransferDirection::LocalRightToLeft,
            },
            file_name: self.current.clone(),
            transferred: 0,
            total: 0,
            copied: self.progress,
            size: TransferSize::Known(self.planned.copied),
            bytes_per_sec,
            eta_secs,
        })
    }
}

/// How `rsync` reaches the host.
pub struct SshLink {
    /// Value of rsync's `-e`.
    command: String,
    target: String,
    policy: HostKeyPolicy,
    /// Connection opened by the first run and shared by the next ones.
    own_socket: Option<PathBuf>,
}

impl SshLink {
    /// No SSH transport: used when both sides of the sync are local directories.
    pub fn local() -> Self {
        Self {
            command: String::new(),
            target: String::new(),
            policy: HostKeyPolicy::AcceptNew,
            own_socket: None,
        }
    }

    /// `socket` is the connection Files already shares, when the user had to type a password.
    pub fn new(
        config_path: Option<&Path>,
        target: &crate::ssh::route::SshTarget,
        policy: HostKeyPolicy,
        socket: Option<&Path>,
    ) -> Self {
        let own_socket = match socket {
            Some(_) => None,
            None => socket_dir().ok().map(|dir| {
                socket_path_for(&dir, config_path, &format!("sync:{}", target.cache_key()))
            }),
        };
        let mut args = vec!["ssh".to_string()];
        if let Some(cfg) = config_path {
            args.extend(["-F".to_string(), cfg.display().to_string()]);
        }
        let mut option = |value: String| args.extend(["-o".to_string(), value]);
        for opt in target.ssh_option_args() {
            option(opt);
        }
        option("BatchMode=yes".into());
        if let Some(value) = policy.ssh_option() {
            option(value.to_string());
        }
        option("ConnectTimeout=10".into());
        option("ServerAliveInterval=15".into());
        // The tunnels of the host are none of rsync's business.
        option("ClearAllForwardings=yes".into());
        if let Some(path) = socket.or(own_socket.as_deref()) {
            option(format!("ControlPath={}", path.display()));
            option("ControlMaster=auto".into());
        }
        if own_socket.is_some() {
            option("ControlPersist=60".into());
        }
        Self {
            command: args
                .iter()
                .map(|arg| quote_for_rsync(arg))
                .collect::<Vec<_>>()
                .join(" "),
            target: target.dest.clone(),
            policy,
            own_socket,
        }
    }

    async fn close(&self) {
        let Some(socket) = self.own_socket.as_ref().filter(|s| s.exists()) else {
            return;
        };
        let _ = Command::new("ssh")
            .args(["-O", "exit", "-o"])
            .arg(format!("ControlPath={}", socket.display()))
            .arg("--")
            .arg(&self.target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .await;
    }
}

/// rsync splits the value of `-e` at spaces. It knows quotes, not backslashes.
fn quote_for_rsync(arg: &str) -> String {
    if arg.contains([' ', '\'', '"']) {
        format!("'{}'", arg.replace('\'', "''"))
    } else {
        arg.to_string()
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Output {
    Change(SyncChange),
    /// Newer at the destination.
    Kept(String),
    Progress {
        bytes: u64,
        files: Option<usize>,
    },
}

fn parse_change(line: &str) -> Option<SyncChange> {
    // openrsync, the rsync of macOS, has its own format for these: "*deleting a|b".
    if let Some(path) = line.strip_prefix("*deleting ")
        && !path.trim_start().starts_with("|0|")
    {
        return Some(SyncChange {
            kind: ChangeKind::Deleted,
            path: path.to_string(),
            copied: None,
        });
    }
    let mut parts = line.splitn(3, '|');
    let (what, size, path) = (parts.next()?, parts.next()?, parts.next()?);
    let kind = if what.starts_with("*deleting") {
        ChangeKind::Deleted
    } else if !matches!(what.len(), 9 | 11) || !what.starts_with(['<', '>', 'c', 'h', '.']) {
        // 11 characters since rsync 3.0, 9 before and on macOS.
        return None;
    } else if what.ends_with("+++++++") {
        ChangeKind::New
    } else if what.starts_with('.') {
        ChangeKind::Attributes
    } else {
        ChangeKind::Updated
    };
    let copied = what
        .starts_with(['<', '>'])
        .then(|| size.trim().parse().unwrap_or(0));
    let path = path.to_string();
    Some(SyncChange { kind, path, copied })
}

/// One line of rsync's output, see `rsync_args` for its format.
fn parse_output(line: &str) -> Option<Output> {
    if let Some(change) = parse_change(line) {
        return Some(Output::Change(change));
    }
    if let Some(path) = line.strip_suffix(" is newer") {
        return Some(Output::Kept(path.to_string()));
    }

    // "     21,266,435  70%   20.6MB/s    0:00:00 (xfr#2, to-chk=5/8)"
    let mut words = line.split_whitespace();
    let (bytes, percent) = (words.next()?, words.next()?);
    if !percent.ends_with('%') || !bytes.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    let digits: String = bytes.chars().filter(char::is_ascii_digit).collect();
    let files = line
        .split_once("(xfr#")
        .and_then(|(_, rest)| rest.split(',').next()?.parse().ok());
    Some(Output::Progress {
        bytes: digits.parse().ok()?,
        files,
    })
}

enum Failure {
    Stopped,
    /// Another try later may work.
    Temporary(String),
    Fatal(String),
}

/// One run of rsync that went to its end.
#[derive(Default)]
struct Pass {
    counts: SyncCounts,
    deleted: Vec<String>,
    kept: Vec<String>,
    warnings: Vec<String>,
    /// Some files could not be read or written; the others are copied.
    partial: bool,
}

struct Runner<F> {
    job: RsyncJob,
    link: SshLink,
    features: RsyncFeatures,
    emit: F,
    stop: watch::Receiver<bool>,
    /// Already shown: a file that cannot be read stays so from one run to the next.
    known_warnings: Vec<String>,
    known_kept: Vec<String>,
}

/// Run `job` until it is over or `stop` says so. The last event is always [`SyncEvent::Ended`].
pub async fn run(
    job: RsyncJob,
    link: SshLink,
    stop: watch::Receiver<bool>,
    emit: impl Fn(SyncEvent),
) {
    let end = match local_features().await {
        Ok(features) => {
            let mut runner = Runner {
                job,
                link,
                features,
                emit: &emit,
                stop,
                known_warnings: Vec::new(),
                known_kept: Vec::new(),
            };
            let end = runner.run().await;
            runner.link.close().await;
            end
        }
        Err(err) => SyncEnd::Failed(format!("{err:#}")),
    };
    emit(SyncEvent::Ended(end));
}

async fn local_features() -> anyhow::Result<RsyncFeatures> {
    let output = Command::new("rsync")
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .await
        .context("rsync cannot be run on this machine (is it installed?)")?;
    let output = String::from_utf8_lossy(&output.stdout);
    Ok(RsyncFeatures::from_version_output(&output))
}

impl<F: Fn(SyncEvent)> Runner<F> {
    async fn run(&mut self) -> SyncEnd {
        let mut succeeded = false;
        let mut failures = 0u32;
        loop {
            // Taken before the run: what changes meanwhile calls for another one.
            let seen = self.scan().await;
            let started = Instant::now();
            match self.run_once(succeeded).await {
                Ok(None) => {}
                Ok(Some(_)) if self.job.watch && !self.job.dry_run => {}
                Ok(Some(problem)) => return SyncEnd::Failed(problem),
                Err(Failure::Stopped) => return SyncEnd::Stopped,
                Err(Failure::Temporary(reason)) if succeeded => {
                    let delay = Duration::from_secs(60.min(5 << failures.min(4)));
                    failures += 1;
                    (self.emit)(SyncEvent::Retrying { reason, delay });
                    if self.stopped_during(sleep(delay)).await {
                        return SyncEnd::Stopped;
                    }
                    continue;
                }
                Err(Failure::Temporary(reason) | Failure::Fatal(reason)) => {
                    return SyncEnd::Failed(reason);
                }
            }
            succeeded = true;
            failures = 0;
            if !self.job.watch || self.job.dry_run {
                return SyncEnd::Done;
            }
            (self.emit)(SyncEvent::Watching);
            let took = started.elapsed();
            if self.wait_for_change(seen, took).await.is_err() {
                return SyncEnd::Stopped;
            }
        }
    }

    /// Compare, then copy. Returns why some of the files were left out, if so.
    async fn run_once(&mut self, unattended: bool) -> Result<Option<String>, Failure> {
        (self.emit)(SyncEvent::Comparing);
        let mut pass = self.rsync(true).await?;
        if !self.job.dry_run {
            if unattended && let Some(reason) = self.unexpected_deletions(&pass.deleted) {
                return Err(Failure::Fatal(reason));
            }
            let planned = std::mem::take(&mut pass.counts);
            if !planned.is_empty() {
                (self.emit)(SyncEvent::Copying(planned));
                pass = self.rsync(false).await?;
            }
        }
        let warnings: Vec<_> = pass.warnings.iter().map(|w| self.shorten(w)).collect();
        if warnings != self.known_warnings {
            for line in &warnings {
                (self.emit)(SyncEvent::Warning(line.clone()));
            }
            self.known_warnings = warnings;
        }
        if pass.kept != self.known_kept {
            (self.emit)(SyncEvent::Kept(pass.kept.clone()));
            self.known_kept = pass.kept;
        }
        let problem = pass
            .partial
            .then(|| "Some files could not be copied, see the list".to_string());
        (self.emit)(SyncEvent::RunDone {
            counts: pass.counts,
            problem: problem.clone(),
        });
        Ok(problem)
    }

    /// `rsync: [sender] send_files failed to open "/home/me/app/key": …`, without what everybody
    /// knows: rsync's inner workings and the directory being synchronized.
    fn shorten(&self, warning: &str) -> String {
        let text = openrsync_message(warning)
            .or_else(|| warning.strip_prefix("rsync: "))
            .unwrap_or(warning);
        let text = match text.split_once("] ") {
            Some((role, rest)) if role.starts_with('[') => rest,
            _ => text,
        };
        [&self.job.local_dir, &self.job.remote_dir]
            .into_iter()
            .map(|dir| format!("{}/", dir.trim_end_matches('/')))
            .fold(text.to_string(), |text, dir| {
                // openrsync starts with the name, without quotes.
                let text = text.strip_prefix(&dir).unwrap_or(&text);
                text.replace(&format!("\"{dir}"), "\"")
            })
    }

    /// Why nobody would want these deletions to happen while they look elsewhere: typically the
    /// source is a disk that is no longer mounted.
    fn unexpected_deletions(&self, deleted: &[String]) -> Option<String> {
        if deleted.is_empty() {
            return None;
        }
        let names = |dir: &str| -> Vec<String> {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .flatten()
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        let source_is_empty = if self.job.is_local() {
            let source_dir = match self.job.direction {
                SyncDirection::LocalToRemote => &self.job.local_dir,
                SyncDirection::RemoteToLocal => &self.job.remote_dir,
            };
            names(source_dir).is_empty()
        } else {
            match self.job.direction {
                SyncDirection::LocalToRemote => names(&self.job.local_dir).is_empty(),
                SyncDirection::RemoteToLocal => names(&self.job.local_dir)
                    .iter()
                    .all(|name| deleted.iter().any(|d| d.trim_end_matches('/') == name)),
            }
        };
        let what = if source_is_empty {
            "the source is now empty".to_string()
        } else if deleted.len() > MAX_WATCHED_DELETIONS {
            format!("{} deletions at once", deleted.len())
        } else {
            return None;
        };
        Some(format!(
            "Stopped before deleting anything: {what}. If this is expected, start the sync again."
        ))
    }

    /// Run rsync once and return what it did, or would do.
    async fn rsync(&mut self, dry_run: bool) -> Result<Pass, Failure> {
        let asked_for_names = self.features.names_kept_files;
        let result = self.try_rsync(dry_run).await;
        if asked_for_names && !self.features.names_kept_files {
            return self.try_rsync(dry_run).await;
        }
        result
    }

    async fn try_rsync(&mut self, dry_run: bool) -> Result<Pass, Failure> {
        let mut cmd = Command::new("rsync");
        cmd.args(rsync_args(
            &self.job,
            &self.link.command,
            dry_run,
            self.features,
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
        // Ctrl+C typed in a program ethyr has handed the terminal to is not for rsync.
        #[cfg(unix)]
        cmd.process_group(0);
        crate::ssh::questions::refuse(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|err| Failure::Fatal(format!("rsync cannot be run on this machine: {err}")))?;

        let messages = Arc::new(Mutex::new(Vec::new()));
        let mut reading = child.stderr.take().map(|mut stderr| {
            let messages = Arc::clone(&messages);
            tokio::spawn(async move {
                let mut chunk = [0u8; 4096];
                while let Ok(n @ 1..) = stderr.read(&mut chunk).await {
                    if let Ok(mut all) = messages.lock()
                        && all.len() < 64 * 1024
                    {
                        all.extend_from_slice(&chunk[..n]);
                    }
                }
            })
        });

        let mut pass = Pass::default();
        let mut stdout = child.stdout.take();
        let mut pending = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        while let Some(out) = &mut stdout {
            let n = tokio::select! {
                biased;
                () = stop_requested(&mut self.stop) => {
                    terminate(&mut child).await;
                    return Err(Failure::Stopped);
                }
                n = out.read(&mut chunk) => n.unwrap_or(0),
            };
            if n == 0 {
                break;
            }
            for &byte in &chunk[..n] {
                if !matches!(byte, b'\r' | b'\n') {
                    pending.push(byte);
                    continue;
                }
                let line = String::from_utf8_lossy(&pending).into_owned();
                pending.clear();
                match parse_output(&line) {
                    Some(Output::Change(change)) => {
                        pass.counts.add(&change);
                        if change.kind == ChangeKind::Deleted {
                            pass.deleted.push(change.path.clone());
                        }
                        // The comparison is only shown when it is what the user asked for.
                        if !dry_run || self.job.dry_run {
                            (self.emit)(SyncEvent::Change(change));
                        }
                    }
                    Some(Output::Progress { bytes, files }) if !dry_run => {
                        let files = files.unwrap_or(pass.counts.copied.files.saturating_sub(1));
                        (self.emit)(SyncEvent::Progress(FileTotal { files, bytes }));
                    }
                    Some(Output::Kept(path)) => pass.kept.push(path),
                    Some(Output::Progress { .. }) | None => {}
                }
            }
        }

        let status = tokio::select! {
            biased;
            () = stop_requested(&mut self.stop) => {
                terminate(&mut child).await;
                return Err(Failure::Stopped);
            }
            status = child.wait() => status.map_err(|err| Failure::Fatal(err.to_string()))?,
        };
        // An `ssh` left in the background for the next run may keep this pipe open.
        if let Some(task) = &mut reading
            && timeout(Duration::from_millis(500), &mut *task)
                .await
                .is_err()
        {
            task.abort();
        }
        let messages = messages.lock().map(|m| m.clone()).unwrap_or_default();
        let messages = String::from_utf8_lossy(&messages).into_owned();
        match status.code() {
            // 24: some files vanished while they were being copied, a normal thing.
            Some(0 | 24) => {}
            Some(23) => {
                pass.partial = true;
                pass.warnings = warnings(&messages);
            }
            code => {
                // The other side is macOS, or older than rsync 3.1.
                if messages.contains("--info") {
                    self.features.names_kept_files = false;
                }
                return Err(Failure::Temporary(self.explain(code, &messages)));
            }
        }
        Ok(pass)
    }

    fn explain(&self, code: Option<i32>, messages: &str) -> String {
        let last = warnings(messages).last().cloned();
        if self.job.is_local() {
            return match code {
                Some(code) => last.unwrap_or_else(|| format!("rsync failed (code {code})")),
                None => "rsync was killed".to_string(),
            };
        }
        let host = &self.job.host_alias;
        match code {
            Some(127) => format!("rsync is not installed on '{host}'"),
            _ if messages.contains("rsync: command not found")
                || messages.contains("rsync: not found") =>
            {
                format!("rsync is not installed on '{host}'")
            }
            Some(255 | 12) => match last {
                Some(_) => {
                    let (rsync, ssh): (Vec<_>, Vec<_>) = warnings(messages)
                        .into_iter()
                        .partition(|line| openrsync_message(line).is_some());
                    let ssh = if ssh.is_empty() { rsync } else { ssh }.join("\n");
                    let known = enrich_host_key_error(&ssh, &self.link.target, self.link.policy);
                    let line = known.lines().rfind(|l| !l.trim().is_empty());
                    format!("Connection to '{host}': {}", line.unwrap_or("failed"))
                }
                None => format!("Connection to '{host}' lost"),
            },
            Some(code) => last.unwrap_or_else(|| format!("rsync failed (code {code})")),
            None => "rsync was killed".to_string(),
        }
    }

    /// State of the source, when it is on this machine and watched.
    async fn scan(&self) -> Option<u64> {
        if !self.job.watch {
            return None;
        }
        let source_dir = if self.job.is_local() {
            match self.job.direction {
                SyncDirection::LocalToRemote => &self.job.local_dir,
                SyncDirection::RemoteToLocal => &self.job.remote_dir,
            }
        } else if self.job.direction == SyncDirection::LocalToRemote {
            &self.job.local_dir
        } else {
            return None;
        };
        let dir = PathBuf::from(source_dir);
        let abandoned = AbandonOnDrop::default();
        let flag = Arc::clone(&abandoned.0);
        tokio::task::spawn_blocking(move || tree_fingerprint(&dir, &flag))
            .await
            .ok()
    }

    /// Return once there may be something new to copy, `Err` when asked to stop.
    async fn wait_for_change(&mut self, seen: Option<u64>, run_took: Duration) -> Result<(), ()> {
        const SETTLE: Duration = Duration::from_millis(300);
        if !self.job.is_local() && self.job.direction == SyncDirection::RemoteToLocal {
            // Only a comparison can tell what changed over there.
            let pause = (run_took * 10).clamp(Duration::from_secs(5), Duration::from_secs(60));
            return match self.stopped_during(sleep(pause)).await {
                true => Err(()),
                false => Ok(()),
            };
        }
        loop {
            let started = Instant::now();
            let now = self.scan().await;
            if now != seen {
                // Let the build or the checkout in progress finish, within reason.
                let mut last = now;
                for _ in 0..10 {
                    if self.stopped_during(sleep(SETTLE)).await {
                        return Err(());
                    }
                    let now = self.scan().await;
                    if now == last {
                        break;
                    }
                    last = now;
                }
                return Ok(());
            }
            // At most a twentieth of the time goes into looking.
            let pause =
                (started.elapsed() * 20).clamp(Duration::from_secs(1), Duration::from_secs(30));
            if self.stopped_during(sleep(pause)).await {
                return Err(());
            }
        }
    }

    async fn stopped_during(&mut self, wait: impl Future<Output = ()>) -> bool {
        tokio::select! {
            () = stop_requested(&mut self.stop) => true,
            () = wait => false,
        }
    }
}

/// Returns when the user stops the sync, or when nobody can do it any more.
async fn stop_requested(stop: &mut watch::Receiver<bool>) {
    let _ = stop.wait_for(|stop| *stop).await;
}

/// End rsync the way that lets it remove its partial files.
async fn terminate(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id() {
        let _ = Command::new("/bin/sh")
            .args(["-c", "kill -TERM \"$1\"", "sh", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .await;
        if timeout(Duration::from_secs(2), child.wait()).await.is_ok() {
            return;
        }
    }
    let _ = child.kill().await;
}

/// `text` in a line of openrsync, the rsync of macOS: `rsync(1234): error: text`.
fn openrsync_message(line: &str) -> Option<&str> {
    let (process, text) = line.strip_prefix("rsync(")?.split_once("): ")?;
    process.parse::<u32>().ok()?;
    text.strip_prefix("error: ")
        .or_else(|| text.strip_prefix("warning: "))
}

/// What rsync and ssh complain about, without rsync's closing line about its own source code.
fn warnings(messages: &str) -> Vec<String> {
    messages
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("rsync error:"))
        .filter(|l| !l.starts_with("rsync: connection unexpectedly closed"))
        .filter(|l| openrsync_message(l) != Some("unexpected end of file"))
        .take(MAX_WARNINGS)
        .map(|l| l.chars().filter(|c| !c.is_control()).collect())
        .collect()
}

#[derive(Default)]
struct AbandonOnDrop(Arc<AtomicBool>);

impl Drop for AbandonOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Changes whenever a file under `dir` does. The dates of directories do not count: programs that
/// save through a temporary file change them all the time.
fn tree_fingerprint(dir: &Path, abandoned: &AtomicBool) -> u64 {
    let mut sum = 0u64;
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if abandoned.load(Ordering::Relaxed) {
                return sum;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            let mut hasher = DefaultHasher::new();
            path.hash(&mut hasher);
            #[cfg(unix)]
            std::os::unix::fs::PermissionsExt::mode(&meta.permissions()).hash(&mut hasher);
            if meta.is_dir() {
                dirs.push(path);
            } else {
                (meta.len(), meta.modified().ok()).hash(&mut hasher);
            }
            // The order in which entries are listed does not matter.
            sum = sum.wrapping_add(hasher.finish());
        }
    }
    sum
}

#[cfg(all(test, unix))]
#[path = "sync_run_tests.rs"]
mod tests;
