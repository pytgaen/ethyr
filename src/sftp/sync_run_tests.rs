//! Tests of the sync against the real `rsync`, whose `ssh` is a script staying on this machine.
//! They are skipped where rsync is not installed.

use std::fs;
use std::os::unix::fs::PermissionsExt;

use tokio::sync::mpsc;

use super::*;

struct Bench {
    dir: tempfile::TempDir,
    job: RsyncJob,
}

struct Running {
    stop: watch::Sender<bool>,
    events: mpsc::UnboundedReceiver<SyncEvent>,
    state: SyncState,
}

impl Bench {
    fn new(direction: SyncDirection) -> Option<Self> {
        if std::process::Command::new("rsync")
            .arg("--version")
            .output()
            .is_err()
        {
            eprintln!("skipped: rsync is not installed");
            return None;
        }
        let dir = tempfile::tempdir().unwrap();
        let ssh = dir.path().join("fake ssh");
        // Leave out the options and the host, and do what the server would do.
        let script = "#!/bin/sh\necho run >> \"$0.log\"\n\
            [ -e \"$0.old\" ] && case \"$*\" in *--info*) echo 'rsync: --info=SKIP: unknown option' >&2; exit 1;; esac\n\
            [ -e \"$0.down\" ] && { echo 'ssh: Could not resolve hostname' >&2; exit 255; }\n\
            while [ \"$1\" != rsync ]; do shift; done\nexec sh -c \"$*\"\n";
        fs::write(&ssh, script).unwrap();
        fs::set_permissions(&ssh, fs::Permissions::from_mode(0o755)).unwrap();
        for side in ["here", "over there"] {
            fs::create_dir(dir.path().join(side)).unwrap();
        }
        let path = |name: &str| dir.path().join(name).display().to_string();
        let job = RsyncJob {
            direction,
            host_alias: "web".into(),
            ssh_target: "deploy@web".into(),
            local_dir: path("here"),
            remote_dir: path("over there"),
            dry_run: false,
            delete_extra: false,
            keep_newer: true,
            preserve_permissions: true,
            preserve_timestamps: true,
            watch: false,
        };
        Some(Self { dir, job })
    }

    fn here(&self, name: &str) -> PathBuf {
        self.dir.path().join("here").join(name)
    }

    fn there(&self, name: &str) -> PathBuf {
        self.dir.path().join("over there").join(name)
    }

    fn start(&self) -> Running {
        let link = SshLink {
            command: quote_for_rsync(&self.dir.path().join("fake ssh").display().to_string()),
            target: self.job.ssh_target.dest.clone(),
            policy: HostKeyPolicy::AcceptNew,
            own_socket: None,
        };
        let (stop, stopped) = watch::channel(false);
        let (tx, events) = mpsc::unbounded_channel();
        tokio::spawn(run(self.job.clone(), link, stopped, move |event| {
            let _ = tx.send(event);
        }));
        let state = SyncState::new(1, self.job.clone(), stop.clone());
        Running {
            stop,
            events,
            state,
        }
    }

    async fn finish(&self) -> SyncState {
        let mut running = self.start();
        running.until(|s| !s.is_active()).await;
        running.state
    }
}

impl Running {
    async fn until(&mut self, done: impl Fn(&SyncState) -> bool) {
        timeout(Duration::from_secs(20), async {
            while !done(&self.state) {
                let event = self.events.recv().await.expect("ended early");
                self.state.apply(event);
            }
        })
        .await
        .unwrap_or_else(|_| panic!("stuck: {:?} {:?}", self.state.phase, self.state.lines));
    }

    async fn watching_after(&mut self, runs: usize) {
        self.until(|s| s.runs >= runs && s.phase == SyncPhase::Watching)
            .await;
    }
}

fn changes(state: &SyncState) -> Vec<(ChangeKind, &str)> {
    let mut changes: Vec<_> = state
        .lines
        .iter()
        .filter_map(|line| match line {
            SyncLine::Change(c) => Some((c.kind, c.path.as_str())),
            _ => None,
        })
        .collect();
    changes.sort_by_key(|(_, path)| *path);
    changes
}

#[test]
fn output_lines_are_understood() {
    let change = |line| match parse_output(line) {
        Some(Output::Change(c)) => (c.kind, c.path, c.copied),
        other => panic!("{line}: {other:?}"),
    };
    let (new, updated) = (ChangeKind::New, ChangeKind::Updated);
    assert_eq!(
        change(">f+++++++++|30|a|b c.txt"),
        (new, "a|b c.txt".into(), Some(30))
    );
    assert_eq!(change("<f.st......|7|x"), (updated, "x".into(), Some(7)));
    assert_eq!(change("cd+++++++++|60|sub/"), (new, "sub/".into(), None));
    assert_eq!(change("cL+++++++++|5|l -> x"), (new, "l -> x".into(), None));
    assert_eq!(
        change("*deleting  |0|old"),
        (ChangeKind::Deleted, "old".into(), None)
    );
    assert_eq!(
        change(".f...p.....|3|m"),
        (ChangeKind::Attributes, "m".into(), None)
    );

    // The rsync of macOS.
    assert_eq!(change(">f+++++++|30|a|b"), (new, "a|b".into(), Some(30)));
    assert_eq!(change("<f.st....|7|x"), (updated, "x".into(), Some(7)));
    assert_eq!(change("cd+++++++|60|sub/"), (new, "sub/".into(), None));
    assert_eq!(
        change(".d..t....|60|sub/"),
        (ChangeKind::Attributes, "sub/".into(), None)
    );
    assert_eq!(
        change("*deleting sub/a|b|c"),
        (ChangeKind::Deleted, "sub/a|b|c".into(), None)
    );

    let progress = |line| match parse_output(line) {
        Some(Output::Progress { bytes, files }) => (bytes, files),
        other => panic!("{line}: {other:?}"),
    };
    assert_eq!(
        progress("     21,266,435  70%   20.6MB/s    0:00:00  "),
        (21_266_435, None)
    );
    assert_eq!(
        progress("     30000003  99%   20.7MB/s    0:00:01 (xfr#2, to-chk=5/8)"),
        (30_000_003, Some(2))
    );
    assert_eq!(
        parse_output("sub/a|b|c is newer"),
        Some(Output::Kept("sub/a|b|c".into()))
    );
    for noise in [
        "",
        "sending incremental file list",
        "cannot delete non-empty directory: a|b|c",
    ] {
        assert_eq!(parse_output(noise), None, "{noise}");
    }
}

#[test]
fn the_messages_of_the_rsync_of_macos_are_understood() {
    let text = "secret: open (2) in /tmp/a: Permission denied";
    assert_eq!(
        openrsync_message(&format!("rsync(812): error: {text}")),
        Some(text)
    );
    assert_eq!(openrsync_message("rsync: [sender] x"), None);
    assert_eq!(openrsync_message("ssh(1): error: x"), None);
    assert_eq!(
        warnings("ssh: no route\nrsync(812): error: unexpected end of file\n"),
        ["ssh: no route"]
    );
}

#[tokio::test]
async fn a_sync_reports_every_change_and_its_exact_size() {
    for direction in [SyncDirection::LocalToRemote, SyncDirection::RemoteToLocal] {
        let Some(mut b) = Bench::new(direction) else {
            return;
        };
        let (from, to) = match direction {
            SyncDirection::LocalToRemote => (b.here(""), b.there("")),
            SyncDirection::RemoteToLocal => (b.there(""), b.here("")),
        };
        fs::create_dir(from.join("sub")).unwrap();
        fs::write(from.join("sub/é new.txt"), "x".repeat(200_000)).unwrap();
        fs::write(from.join("same"), "same").unwrap();
        fs::write(from.join("changed"), "changed").unwrap();
        fs::write(to.join("changed"), "old").unwrap();
        fs::write(to.join("extra"), "extra").unwrap();
        fs::write(to.join("same"), "same").unwrap();
        let date = fs::metadata(from.join("same")).unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(to.join("same"))
            .unwrap()
            .set_modified(date)
            .unwrap();
        b.job.delete_extra = true;
        let expected = [
            (ChangeKind::Updated, "changed"),
            (ChangeKind::Deleted, "extra"),
            (ChangeKind::New, "sub/"),
            (ChangeKind::New, "sub/é new.txt"),
        ];
        let counts = SyncCounts {
            copied: FileTotal {
                files: 2,
                bytes: 200_007,
            },
            deleted: 1,
            others: 1,
        };

        // The dry run says the same without touching anything.
        b.job.dry_run = true;
        let state = b.finish().await;
        assert_eq!(changes(&state), expected);
        assert_eq!(state.total, counts);
        assert!(state.offers_the_real_run());
        assert_eq!(fs::read(to.join("changed")).unwrap(), b"old");
        assert!(to.join("extra").exists() && !to.join("sub").exists());

        b.job.dry_run = false;
        let mut running = b.start();
        if local_features().await.unwrap().progress {
            running.until(|s| s.progress == counts.copied).await;
        }
        running.until(|s| !s.is_active()).await;
        let state = running.state;
        assert_eq!(state.phase, SyncPhase::Ended(SyncEnd::Done));
        let mut done = changes(&state);
        let mut total = state.total;
        if done[0] == (ChangeKind::Attributes, "./") {
            // The rsync of macOS deletes first, then puts back the date of the directory.
            done.remove(0);
            total.others -= 1;
        }
        assert_eq!(done, expected);
        assert_eq!((total, state.planned), (counts, counts));
        assert!(!to.join("extra").exists());
        assert_eq!(
            fs::metadata(to.join("sub/é new.txt")).unwrap().len(),
            200_000
        );

        // Nothing left to do: no second connection to copy nothing.
        fs::write(b.dir.path().join("fake ssh.log"), "").unwrap();
        let state = b.finish().await;
        assert!(state.total.is_empty() && state.lines.is_empty());
        let log = fs::read_to_string(b.dir.path().join("fake ssh.log")).unwrap();
        assert_eq!(log, "run\n");
    }
}

#[tokio::test]
async fn files_that_are_newer_at_the_destination_are_kept_and_named() {
    let old = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    for direction in [SyncDirection::LocalToRemote, SyncDirection::RemoteToLocal] {
        let Some(mut b) = Bench::new(direction) else {
            return;
        };
        let (from, to) = match direction {
            SyncDirection::LocalToRemote => (b.here(""), b.there("")),
            SyncDirection::RemoteToLocal => (b.there(""), b.here("")),
        };
        for name in ["hot fix", "plain"] {
            fs::write(from.join(name), "from the source").unwrap();
        }
        fs::File::open(from.join("hot fix"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        fs::write(to.join("hot fix"), "done over there").unwrap();
        let read = |name: &str| fs::read_to_string(to.join(name)).unwrap();
        // The rsync of macOS keeps them without a word.
        let named = local_features().await.unwrap().names_kept_files;

        let state = b.finish().await;
        assert_eq!(state.phase, SyncPhase::Ended(SyncEnd::Done));
        assert_eq!(read("hot fix"), "done over there");
        assert_eq!(read("plain"), "from the source");
        assert_eq!(state.kept, usize::from(named));
        let kept = SyncLine::Kept("hot fix".into());
        assert_eq!(state.lines.contains(&kept), named);

        // A server that cannot name them keeps them all the same.
        fs::write(b.dir.path().join("fake ssh.old"), "").unwrap();
        fs::write(from.join("plain"), "changed since").unwrap();
        let state = b.finish().await;
        assert_eq!(state.phase, SyncPhase::Ended(SyncEnd::Done));
        assert_eq!(read("hot fix"), "done over there");
        assert_eq!(read("plain"), "changed since");
        assert_eq!(
            state.kept,
            usize::from(named && direction == SyncDirection::RemoteToLocal)
        );

        b.job.keep_newer = false;
        b.finish().await;
        assert_eq!(read("hot fix"), "from the source");
    }
}

#[tokio::test]
async fn failures_say_what_is_wrong() {
    let Some(b) = Bench::new(SyncDirection::LocalToRemote) else {
        return;
    };
    let failure = |state: &SyncState| match &state.phase {
        SyncPhase::Ended(SyncEnd::Failed(reason)) => reason.clone(),
        other => panic!("{other:?}"),
    };
    fs::write(b.here("a"), "a").unwrap();
    fs::write(b.here("secret"), "s").unwrap();
    fs::set_permissions(b.here("secret"), fs::Permissions::from_mode(0o000)).unwrap();
    // Root reads everything.
    if fs::read(b.here("secret")).is_err() {
        let state = b.finish().await;
        assert!(failure(&state).contains("could not be copied"));
        assert!(b.there("a").exists());
        let refused = |w: &str| {
            w.starts_with("send_files failed to open \"secret\": Permission denied")
                // macOS
                || (w.starts_with("secret: ") && w.ends_with("Permission denied"))
        };
        assert!(
            state
                .lines
                .iter()
                .any(|l| matches!(l, SyncLine::Warning(w) if refused(w))),
            "{:?}",
            state.lines
        );
    }

    fs::write(b.dir.path().join("fake ssh.down"), "").unwrap();
    let reason = failure(&b.finish().await);
    assert!(
        reason.starts_with("Connection to 'web': ssh: Could not"),
        "{reason}"
    );
}

#[tokio::test]
async fn watching_copies_what_changes_until_stopped() {
    let Some(mut b) = Bench::new(SyncDirection::LocalToRemote) else {
        return;
    };
    b.job.watch = true;
    b.job.delete_extra = true;
    fs::write(b.here("a"), "1").unwrap();
    fs::write(b.here("b"), "1").unwrap();
    let mut running = b.start();
    running.watching_after(1).await;
    assert_eq!(fs::read(b.there("a")).unwrap(), b"1");

    // Nothing changes: nothing runs.
    let quiet = timeout(Duration::from_millis(1500), running.events.recv()).await;
    assert!(quiet.is_err(), "{quiet:?}");

    fs::write(b.here("a"), "two").unwrap();
    fs::remove_file(b.here("b")).unwrap();
    running.watching_after(2).await;
    assert_eq!(fs::read(b.there("a")).unwrap(), b"two");
    assert!(!b.there("b").exists());

    // The network goes and comes back.
    fs::write(b.dir.path().join("fake ssh.down"), "").unwrap();
    fs::write(b.here("a"), "three").unwrap();
    running
        .until(|s| matches!(s.phase, SyncPhase::Retrying { .. }))
        .await;
    fs::remove_file(b.dir.path().join("fake ssh.down")).unwrap();
    running.watching_after(3).await;
    assert_eq!(fs::read(b.there("a")).unwrap(), b"three");

    running.stop.send(true).unwrap();
    running.until(|s| !s.is_active()).await;
    assert_eq!(running.state.phase, SyncPhase::Ended(SyncEnd::Stopped));
    assert_eq!(running.state.total.copied.files, 4);
}

#[tokio::test]
async fn watching_never_empties_the_other_side_by_itself() {
    let stopped = |state: &SyncState, why: &str| match &state.phase {
        SyncPhase::Ended(SyncEnd::Failed(reason)) => assert!(reason.contains(why), "{reason}"),
        other => panic!("{other:?}"),
    };
    let Some(mut b) = Bench::new(SyncDirection::LocalToRemote) else {
        return;
    };
    b.job.watch = true;
    b.job.delete_extra = true;
    fs::write(b.here("a"), "1").unwrap();
    let mut running = b.start();
    running.watching_after(1).await;
    // As when the disk of the source is unmounted.
    fs::remove_file(b.here("a")).unwrap();
    running.until(|s| !s.is_active()).await;
    stopped(&running.state, "source is now empty");
    assert!(b.there("a").exists());

    fs::write(b.here("a"), "1").unwrap();
    for i in 0..=MAX_WATCHED_DELETIONS {
        fs::write(b.here(&format!("f{i}")), "1").unwrap();
    }
    let mut running = b.start();
    running.watching_after(1).await;
    for i in 0..=MAX_WATCHED_DELETIONS {
        fs::remove_file(b.here(&format!("f{i}"))).unwrap();
    }
    running.until(|s| !s.is_active()).await;
    stopped(&running.state, "51 deletions");
    assert!(b.there("f0").exists());
}

#[test]
fn the_ssh_command_survives_spaces_and_shares_the_connection_of_files() {
    let link = SshLink::new(
        Some(Path::new("/home/me/my config")),
        &crate::ssh::route::SshTarget::new("web"),
        HostKeyPolicy::AcceptNew,
        Some(Path::new("/run/e.sock")),
    );
    assert!(
        link.command
            .starts_with("ssh -F '/home/me/my config' -o BatchMode=yes")
    );
    assert!(link.command.contains("-o ControlPath=/run/e.sock"));
    assert!(!link.command.contains("ControlPersist"), "not ours to keep");
    assert!(link.own_socket.is_none());
    assert_eq!(quote_for_rsync("it's"), "'it''s'");
}
