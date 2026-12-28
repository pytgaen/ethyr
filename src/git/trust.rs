//! What a repository may run on this machine.
//!
//! Reading a repository is not harmless by itself: its own configuration names programs that Git
//! runs for `git status` or `git diff` (`core.fsmonitor`, content filters, hooks, signature
//! checks, the transport of a partial clone…). An archive someone sent is enough, and the Git Radar
//! runs as soon as a directory is shown.
//!
//! So every Git command starts from [`git_command`] or [`shell_prelude`], which switch all of that
//! off except content filters: without them Git reports wrong changes (git-crypt, local LFS). A
//! repository that defines its own is only read once the user has seen the commands and trusts it.

use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitMode {
    /// Shows the state of a repository: no hook, no network.
    ReadOnly,
    /// An action the user asked for. Hooks and remotes work as in a shell.
    Write,
}

/// Settings that win over those of the repository. Old Git versions ignore the ones they do not
/// know.
const BASE_CONFIG: &[&str] = &[
    "core.fsmonitor=false",
    // A bare repository can hide inside an ordinary clone, with a configuration of its own.
    "safe.bareRepository=explicit",
    "log.showSignature=false",
];
/// `git diff` refreshes the index, which calls `post-index-change`.
const READ_ONLY_CONFIG: &[&str] = &["core.hooksPath=/dev/null"];

const BASE_ENV: &[(&str, &str)] = &[("GIT_TERMINAL_PROMPT", "0"), ("GIT_OPTIONAL_LOCKS", "0")];
/// A partial clone fetches missing objects on its own, with `core.sshCommand` of the repository.
/// The first variable stops that since Git 2.45, the second one also does before.
const READ_ONLY_ENV: &[(&str, &str)] =
    &[("GIT_NO_LAZY_FETCH", "1"), ("GIT_ALLOW_PROTOCOL", "none")];

impl GitMode {
    fn config(self) -> impl Iterator<Item = &'static str> {
        let extra = match self {
            Self::ReadOnly => READ_ONLY_CONFIG,
            Self::Write => &[],
        };
        BASE_CONFIG.iter().chain(extra).copied()
    }

    fn env(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        let extra = match self {
            Self::ReadOnly => READ_ONLY_ENV,
            Self::Write => &[],
        };
        BASE_ENV.iter().chain(extra).copied()
    }
}

/// `git -C <dir>`, ready for the arguments of the subcommand.
pub(super) fn git_command(dir: &Path, mode: GitMode) -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    cmd.envs(mode.env());
    for setting in mode.config() {
        cmd.args(["-c", setting]);
    }
    cmd.arg("-C").arg(dir);
    cmd
}

/// Makes `git` in the rest of a shell script behave as [`git_command`].
pub(super) fn shell_prelude(mode: GitMode) -> String {
    let mut out = String::from("\n");
    for (name, value) in mode.env() {
        out.push_str(&format!("{name}={value}; export {name}\n"));
    }
    out.push_str("git() { command git");
    for setting in mode.config() {
        out.push_str(&format!(" -c {setting}"));
    }
    out.push_str(" \"$@\"; }\n");
    out
}

/// Keys whose value Git, or git-lfs called by Git, runs while comparing files.
const COMMAND_KEYS: &str =
    r"^(filter\..+\.(clean|smudge|process)|lfs\.extension\..+\.(clean|smudge))$";

/// Shell counterpart of [`repo_commands`]: `repo_commands <dir>` prints `key<TAB>value` lines.
pub(super) fn repo_commands_fn() -> String {
    format!(
        r#"
repo_commands() {{
  for scope in --local --worktree; do
    git -C "$1" config $scope --includes -z --get-regexp '{COMMAND_KEYS}' 2>/dev/null
  done | tr '\n\000' '\t\n' | LC_ALL=C sort -u
}}
"#
    )
}

/// Commands the repository itself defines, in the format of [`repo_commands_fn`]. Those of the
/// user's own Git configuration are not listed. Reading them runs nothing.
pub(super) async fn repo_commands(dir: &Path) -> String {
    let mut lines = BTreeSet::new();
    for scope in ["--local", "--worktree"] {
        let args = [
            "config",
            scope,
            "--includes",
            "-z",
            "--get-regexp",
            COMMAND_KEYS,
        ];
        if let Some(found) = run_local_git_opt(dir, &args).await {
            lines.extend(
                found
                    .split('\0')
                    .filter(|entry| !entry.is_empty())
                    .map(|entry| entry.replace('\n', "\t")),
            );
        }
    }
    lines.iter().map(|line| format!("{line}\n")).collect()
}

/// One line of [`repo_commands`] as shown to the user and remembered.
pub(super) fn parse_repo_command(line: &str) -> Option<String> {
    let (key, value) = line.split_once('\t')?;
    let value = value.trim();
    (!value.is_empty()).then(|| format!("{key} = {value}"))
}

/// What `git lfs install --local` writes. It calls the git-lfs the user installed.
const KNOWN_COMMANDS: &[&str] = &[
    "filter.lfs.clean = git-lfs clean -- %f",
    "filter.lfs.smudge = git-lfs smudge -- %f",
    "filter.lfs.smudge = git-lfs smudge --skip -- %f",
    "filter.lfs.process = git-lfs filter-process",
    "filter.lfs.process = git-lfs filter-process --skip",
];

/// Repositories whose own commands the user accepted, with these commands. A command that appears
/// or changes later is asked about again.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TrustedRepos(BTreeMap<String, BTreeSet<String>>);

impl TrustedRepos {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn covers(&self, key: &str, commands: &[String]) -> bool {
        let accepted = self.0.get(key);
        commands.iter().all(|cmd| {
            KNOWN_COMMANDS.contains(&cmd.as_str()) || accepted.is_some_and(|set| set.contains(cmd))
        })
    }

    pub fn trust(&mut self, key: String, commands: Vec<String>) {
        self.0.insert(key, commands.into_iter().collect());
    }

    pub fn revoke(&mut self, key: &str) -> bool {
        self.0.remove(key).is_some()
    }
}

impl GitTarget {
    /// Names a repository in [`TrustedRepos`]: the same path on two machines is two repositories.
    pub fn trust_key(&self, repo_root: &str) -> String {
        let root = normalize_git_path(repo_root);
        match self {
            Self::Local { .. } => root,
            Self::Remote { alias, .. } => format!("ssh:{alias}:{root}"),
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A repository with one commit and a change, and a file its commands create when they run.
    struct Trap {
        dir: tempfile::TempDir,
    }

    impl Trap {
        fn new() -> Self {
            let trap = Self {
                dir: tempfile::tempdir().unwrap(),
            };
            std::fs::create_dir(trap.repo()).unwrap();
            trap.git(&["init", "-b", "main"]);
            std::fs::write(trap.repo().join("a.txt"), "one\n").unwrap();
            std::fs::write(
                trap.repo().join(".gitattributes"),
                "*.txt filter=x diff=x\n",
            )
            .unwrap();
            trap.git(&["add", "."]);
            trap.git(&["commit", "-m", "init"]);
            std::fs::write(trap.repo().join("a.txt"), "one\ntwo\n").unwrap();
            trap
        }

        fn repo(&self) -> PathBuf {
            self.dir.path().join("repo")
        }

        fn proof(&self) -> PathBuf {
            self.dir.path().join("executed")
        }

        /// A command that leaves a trace, then does `then`.
        fn payload(&self, then: &str) -> String {
            format!("touch {}; {then}", self.proof().display())
        }

        fn git_in(&self, dir: &Path, args: &[&str]) {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        }

        fn git(&self, args: &[&str]) {
            self.git_in(&self.repo(), args);
        }

        fn target(&self) -> GitTarget {
            GitTarget::Local {
                dir: self.repo().to_string_lossy().into_owned(),
            }
        }

        /// The scripts sent to servers, run here by `sh`.
        async fn over_ssh(&self, script: &str) -> String {
            run_shell_in_target(&self.target(), GitMode::ReadOnly, script, 20)
                .await
                .unwrap()
        }

        /// Everything shown without asking, both ways, must leave no trace.
        async fn assert_quiet(&self, what: &str) -> GitRadar {
            let none = TrustedRepos::default();
            let local = fetch_git_radar(&self.target(), &none).await.unwrap();
            assert!(!self.proof().exists(), "{what}: local radar ran a command");
            let remote = parse_git_radar(&self.over_ssh(&radar_script(false)).await).unwrap();
            assert!(!self.proof().exists(), "{what}: remote radar ran a command");
            assert_eq!(local.untrusted_commands, remote.untrusted_commands);
            assert_eq!(local.dirty_files, remote.dirty_files);
            assert_eq!(local.branch, remote.branch);
            local
        }

        async fn assert_tower_quiet(&self, what: &str) {
            let _ = fetch_tower_bundle(&self.target(), true, GRAPH_COMMITS)
                .await
                .unwrap();
            assert!(!self.proof().exists(), "{what}: local tower ran a command");
            self.over_ssh(&build_tower_script(true, GRAPH_COMMITS, 3000))
                .await;
            assert!(!self.proof().exists(), "{what}: remote tower ran a command");
            for kind in [
                CompareKind::Commit,
                CompareKind::Versions,
                CompareKind::SinceFork,
            ] {
                let what = RefComparison {
                    left: if kind == CompareKind::Commit {
                        ""
                    } else {
                        "HEAD"
                    }
                    .to_string(),
                    right: "HEAD".to_string(),
                    label: String::new(),
                    kind,
                };
                let _ = fetch_ref_changes(&self.target(), &what).await;
                self.over_ssh(&build_ref_changes_script(&what)).await;
            }
            let _ = read_file_at_ref(&self.target(), "HEAD", "a.txt").await;
            let file = self.repo().join("a.txt").to_string_lossy().into_owned();
            let _ = build_local_git_diff_context(&self.repo().to_string_lossy(), &[file]);
            assert!(!self.proof().exists(), "{what}: a diff ran a command");
        }
    }

    #[tokio::test]
    async fn looking_at_a_repository_runs_nothing_it_configured() {
        // Without a filter there is nothing to ask, and nothing may run either.
        for (what, key, then) in [
            ("fsmonitor", "core.fsmonitor", "false"),
            ("textconv", "diff.x.textconv", "cat"),
            ("external diff", "diff.x.command", "true"),
            ("signature check", "gpg.program", "false"),
        ] {
            let trap = Trap::new();
            trap.git(&["config", key, &trap.payload(then)]);
            trap.git(&["config", "log.showSignature", "true"]);
            let radar = trap.assert_quiet(what).await;
            assert!(radar.untrusted_commands.is_empty(), "{what}");
            assert_eq!(radar.dirty_count(), 1, "{what}");
            trap.assert_tower_quiet(what).await;
        }
    }

    #[tokio::test]
    async fn looking_at_a_repository_runs_no_hook() {
        let trap = Trap::new();
        for i in 0..5 {
            std::fs::write(trap.repo().join(format!("f{i}.md")), "x\n").unwrap();
        }
        trap.git(&["add", "."]);
        trap.git(&["commit", "-m", "more"]);
        let hooks = trap.repo().join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        for name in ["post-index-change", "reference-transaction"] {
            let hook = hooks.join(name);
            std::fs::write(&hook, format!("#!/bin/sh\n{}\n", trap.payload("true"))).unwrap();
            std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // Same contents, other timestamps: Git wants to refresh its index.
        let later = std::time::SystemTime::now() + Duration::from_secs(60);
        for i in 0..5 {
            std::fs::File::options()
                .write(true)
                .open(trap.repo().join(format!("f{i}.md")))
                .unwrap()
                .set_modified(later)
                .unwrap();
        }
        trap.assert_quiet("hooks").await;
        trap.assert_tower_quiet("hooks").await;
    }

    #[tokio::test]
    async fn a_partial_clone_downloads_nothing_by_itself() {
        let trap = Trap::new();
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(trap.repo())
            .args(["rev-parse", "HEAD:a.txt"])
            .output()
            .unwrap();
        let blob = String::from_utf8(out.stdout).unwrap();
        let (dir, file) = blob.trim().split_at(2);
        std::fs::remove_file(trap.repo().join(".git/objects").join(dir).join(file)).unwrap();
        for (key, value) in [
            ("core.repositoryformatversion", "1"),
            ("extensions.partialClone", "origin"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.url", "ssh://nowhere.invalid/x"),
            ("core.sshCommand", &trap.payload("false")),
        ] {
            trap.git(&["config", key, value]);
        }
        trap.assert_quiet("partial clone").await;
        trap.assert_tower_quiet("partial clone").await;
    }

    #[tokio::test]
    async fn a_bare_repository_hidden_in_a_clone_is_not_opened() {
        let trap = Trap::new();
        let bare = trap.repo().join("docs");
        std::fs::create_dir(&bare).unwrap();
        trap.git_in(&bare, &["init", "--bare", "."]);
        std::fs::create_dir(bare.join("tree")).unwrap();
        let mut config = std::fs::read_to_string(bare.join("config")).unwrap();
        config = config.replace("bare = true", "bare = false\n\tworktree = tree");
        config.push_str(&format!("\tfsmonitor = \"{}\"\n", trap.payload("false")));
        std::fs::write(bare.join("config"), config).unwrap();

        let target = GitTarget::Local {
            dir: bare.to_string_lossy().into_owned(),
        };
        let radar = fetch_git_radar(&target, &TrustedRepos::default()).await;
        assert!(!trap.proof().exists());
        // Git goes on to the clone around it.
        assert!(radar.is_none_or(|r| r.repo_root.ends_with("repo")));
    }

    #[tokio::test]
    async fn repository_filters_wait_for_trust() {
        let trap = Trap::new();
        let clean = trap.payload("cat");
        trap.git(&["config", "filter.x.clean", &clean]);
        let expected = vec![format!("filter.x.clean = {clean}")];

        let radar = trap.assert_quiet("filter").await;
        assert_eq!(radar.untrusted_commands, expected);
        assert_eq!(radar.branch, "main");
        assert_eq!(radar.dirty_count(), 0);
        assert!(radar.pane_badge().contains("untrusted"));

        // Trusted: the changes are back, and the filter does run.
        let target = trap.target();
        let key = target.trust_key(&radar.repo_root);
        let mut trusted = TrustedRepos::default();
        trusted.trust(key.clone(), radar.untrusted_commands);
        let radar = fetch_git_radar(&target, &trusted).await.unwrap();
        assert!(radar.untrusted_commands.is_empty());
        assert_eq!(radar.dirty_count(), 1);
        assert!(trap.proof().exists());
        let remote = parse_git_radar(&trap.over_ssh(&radar_script(true)).await).unwrap();
        assert_eq!(remote.dirty_files, radar.dirty_files);

        // Another command is another question, and so is a revoked repository.
        std::fs::remove_file(trap.proof()).unwrap();
        trap.git(&["config", "filter.x.process", &trap.payload("false")]);
        let radar = fetch_git_radar(&target, &trusted).await.unwrap();
        assert_eq!(radar.untrusted_commands.len(), 2);
        trap.git(&["config", "--unset", "filter.x.process"]);
        assert!(trusted.revoke(&key));
        let radar = fetch_git_radar(&target, &trusted).await.unwrap();
        assert_eq!(radar.untrusted_commands, expected);
        assert!(!trap.proof().exists());
    }

    #[tokio::test]
    async fn filters_are_found_wherever_the_repository_hides_them() {
        let trap = Trap::new();
        let clean = trap.payload("cat");
        std::fs::write(
            trap.repo().join(".git/more"),
            format!("[filter \"x\"]\n\tclean = \"{clean}\"\n"),
        )
        .unwrap();
        trap.git(&["config", "include.path", "more"]);
        let radar = trap.assert_quiet("included file").await;
        assert_eq!(radar.untrusted_commands.len(), 1);

        let trap = Trap::new();
        trap.git(&["config", "extensions.worktreeConfig", "true"]);
        trap.git(&["config", "--worktree", "filter.x.clean", &clean]);
        let radar = trap.assert_quiet("worktree configuration").await;
        assert_eq!(radar.untrusted_commands.len(), 1);

        // A line break cannot hide the end of a command.
        let trap = Trap::new();
        trap.git(&["config", "filter.x.clean", "cat\ntouch /tmp/x"]);
        let radar = trap.assert_quiet("line break").await;
        assert_eq!(
            radar.untrusted_commands,
            ["filter.x.clean = cat\ttouch /tmp/x"]
        );
    }

    #[tokio::test]
    async fn tower_skips_a_worktree_that_is_another_repository() {
        let trap = Trap::new();
        let linked = trap.dir.path().join("linked");
        trap.git(&["worktree", "add", linked.to_str().unwrap()]);
        let status = |bundle: &GitTowerBundle| {
            bundle
                .worktrees
                .iter()
                .find(|w| w.path.ends_with("linked"))
                .and_then(|w| w.dirty_count)
        };
        std::fs::write(linked.join("new.md"), "x\n").unwrap();
        let bundle = fetch_tower_bundle(&trap.target(), true, GRAPH_COMMITS)
            .await
            .unwrap();
        assert_eq!(status(&bundle), Some(1));

        // The registered path now holds a repository with a filter of its own.
        std::fs::remove_file(linked.join(".git")).unwrap();
        trap.git_in(&linked, &["init"]);
        trap.git_in(&linked, &["add", "."]);
        trap.git_in(&linked, &["config", "filter.x.clean", &trap.payload("cat")]);
        std::fs::write(linked.join("a.txt"), "changed\n").unwrap();
        trap.assert_tower_quiet("foreign worktree").await;
    }

    #[test]
    fn trust_is_per_place_and_per_command() {
        let mut trusted = TrustedRepos::default();
        let filter = vec!["filter.x.clean = crypt".to_string()];
        let remote = |alias: &str| GitTarget::Remote {
            alias: alias.into(),
            ssh_target: alias.into(),
            config_path: None,
            shared: None,
            host_key_policy: HostKeyPolicy::default(),
            dir: "/srv/app".into(),
        };
        trusted.trust(remote("web-1").trust_key("/srv/app/"), filter.clone());
        assert!(trusted.covers(&remote("web-1").trust_key("/srv/app"), &filter));
        assert!(!trusted.covers(&remote("web-2").trust_key("/srv/app"), &filter));
        let local = GitTarget::Local {
            dir: "/srv/app".into(),
        };
        assert!(!trusted.covers(&local.trust_key("/srv/app"), &filter));

        // `git lfs install --local` needs no question; anything close to it does.
        let lfs = ["filter.lfs.clean = git-lfs clean -- %f".to_string()];
        assert!(TrustedRepos::default().covers("/x", &lfs));
        let odd = ["filter.lfs.clean = git-lfs clean -- %f; id".to_string()];
        assert!(!TrustedRepos::default().covers("/x", &odd));

        let json = serde_json::to_string(&trusted).unwrap();
        assert_eq!(
            serde_json::from_str::<TrustedRepos>(&json).unwrap(),
            trusted
        );
    }
}
