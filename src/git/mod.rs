mod ai_context;
mod branches;
mod lanes;
mod ops;
mod radar;
mod submodules;
mod tower;
mod trust;

pub use ai_context::*;
pub use branches::*;
pub use lanes::*;
pub use ops::*;
pub use radar::*;
pub use submodules::*;
pub use tower::*;
pub use trust::*;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;

use crate::sftp::transport::SharedConnection;
use crate::ssh::options::HostKeyPolicy;
use crate::ssh::snippets::sh_quote;
use crate::ssh::{CappedCmdError, run_capped_output};

const GIT_TIMEOUT_SECS: u64 = 12;
const DEFAULT_GIT_MAX_STDOUT: usize = 4 * 1024 * 1024;
const DEFAULT_GIT_MAX_STDERR: usize = 256 * 1024;

#[derive(Debug, Clone)]

pub enum GitTarget {
    Local {
        dir: String,
    },
    Remote {
        alias: String,
        ssh_target: crate::ssh::route::SshTarget,
        config_path: Option<PathBuf>,
        /// Connection to go through instead of opening one.
        shared: Option<SharedConnection>,
        host_key_policy: HostKeyPolicy,
        dir: String,
    },
}

impl GitTarget {
    pub fn dir(&self) -> &str {
        match self {
            Self::Local { dir } | Self::Remote { dir, .. } => dir,
        }
    }

    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }

    pub fn scope_label(&self) -> String {
        match self {
            Self::Local { .. } => "Local".to_string(),
            Self::Remote { alias, .. } => format!("Remote: {alias}"),
        }
    }
}

fn normalize_git_path(path: &str) -> String {
    path.replace('\\', "/").trim_end_matches('/').to_string()
}

fn join_repo_path(repo_root: &str, rel_path: &str) -> String {
    let root = normalize_git_path(repo_root);
    let rel = rel_path.replace('\\', "/");
    let rel = rel.trim_start_matches('/');
    if root.is_empty() {
        format!("/{rel}")
    } else {
        format!("{root}/{rel}")
    }
}

/// `path` relative to `base`, when it is under that directory.
fn path_under(path: &str, base: &str) -> Option<String> {
    // Git writes `C:/app` where Windows writes `C:\app`.
    let [path, base] = [path, base].map(|p| match cfg!(windows) {
        true => p.replace('\\', "/"),
        false => p.to_string(),
    });
    let rest = path.strip_prefix(base.trim_end_matches('/'))?;
    let rel = rest.strip_prefix('/')?.trim_start_matches('/');
    (!rel.is_empty()).then(|| rel.to_string())
}

/// Read-only: see [`GitMode::ReadOnly`].
pub(super) async fn run_local_git_opt(dir: &Path, args: &[&str]) -> Option<String> {
    if !dir.is_dir() {
        return None;
    }
    let mut cmd = Command::from(git_command(dir, GitMode::ReadOnly));
    cmd.args(args);
    match run_capped_output(
        &mut cmd,
        Duration::from_secs(GIT_TIMEOUT_SECS),
        DEFAULT_GIT_MAX_STDOUT,
        DEFAULT_GIT_MAX_STDERR,
    )
    .await
    {
        Ok(out) if out.status.success() => Some(String::from_utf8_lossy(&out.stdout).into_owned()),
        _ => None,
    }
}

#[cfg(test)]
pub(super) fn run_local_git_blocking_opt(dir: &Path, args: &[&str]) -> Option<String> {
    if !dir.is_dir() {
        return None;
    }
    let out = git_command(dir, GitMode::ReadOnly)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Run a shell script locally or over SSH in `target.dir()`, returning stdout.
pub async fn run_shell_in_target(
    target: &GitTarget,
    mode: GitMode,
    script: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    run_shell_in_target_capped(target, mode, script, timeout_secs, DEFAULT_GIT_MAX_STDOUT).await
}

pub async fn run_shell_in_target_capped(
    target: &GitTarget,
    mode: GitMode,
    script: &str,
    timeout_secs: u64,
    max_stdout: usize,
) -> Result<String, String> {
    let out = run_shell_for_bytes(target, mode, script, timeout_secs, max_stdout).await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

async fn run_shell_for_bytes(
    target: &GitTarget,
    mode: GitMode,
    script: &str,
    timeout_secs: u64,
    max_stdout: usize,
) -> Result<Vec<u8>, String> {
    let script = format!("{}{script}", shell_prelude(mode));
    match target {
        GitTarget::Local { dir } => {
            if dir.is_empty() || !Path::new(dir).is_dir() {
                return Err(format!("Directory does not exist: {dir}"));
            }
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script).current_dir(dir);
            match run_capped_output(
                &mut cmd,
                Duration::from_secs(timeout_secs),
                max_stdout,
                DEFAULT_GIT_MAX_STDERR,
            )
            .await
            {
                Ok(out) if out.status.success() => Ok(out.stdout),
                Ok(out) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    Err(if err.is_empty() {
                        format!("git exited with {}", out.status.code().unwrap_or(-1))
                    } else {
                        err
                    })
                }
                Err(CappedCmdError::Timeout) => Err("Git command timed out".to_string()),
                Err(e) => Err(format!("Failed to run sh: {e}")),
            }
        }
        GitTarget::Remote {
            ssh_target,
            config_path,
            shared,
            host_key_policy,
            dir,
            ..
        } => {
            let remote_script = format!("cd -- {} 2>/dev/null && ({script})", sh_quote(dir));
            let mut cmd = Command::new("ssh");
            if let Some(cfg) = config_path {
                cmd.arg("-F").arg(cfg);
            }
            ssh_target.apply_tokio_option(&mut cmd);
            cmd.args(crate::ssh::options::NO_FORWARDS);
            cmd.args(host_key_policy.ssh_args());
            cmd.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=6"]);
            if let Some(shared) = shared {
                cmd.arg("-o")
                    .arg("ControlMaster=auto")
                    .arg("-o")
                    .arg(format!("ControlPath={}", shared.socket().display()));
            }
            cmd.arg("--").arg(&ssh_target.dest).arg(remote_script);
            match run_capped_output(
                &mut cmd,
                Duration::from_secs(timeout_secs),
                max_stdout,
                DEFAULT_GIT_MAX_STDERR,
            )
            .await
            {
                Ok(out) if out.status.success() => Ok(out.stdout),
                Ok(out) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    Err(if err.is_empty() {
                        format!("remote git exited with {}", out.status.code().unwrap_or(-1))
                    } else {
                        err
                    })
                }
                Err(CappedCmdError::Timeout) => Err("Remote git command timed out".to_string()),
                Err(e) => Err(format!("Failed to spawn ssh: {e}")),
            }
        }
    }
}

/// Run a git command the user asked for, with safely escaped arguments, in `target`.
pub async fn run_git_args(
    target: &GitTarget,
    args: &[&str],
    timeout_secs: u64,
) -> Result<String, String> {
    run_git_args_capped(
        target,
        GitMode::Write,
        args,
        timeout_secs,
        DEFAULT_GIT_MAX_STDOUT,
    )
    .await
}

pub async fn run_git_args_capped(
    target: &GitTarget,
    mode: GitMode,
    args: &[&str],
    timeout_secs: u64,
    max_stdout: usize,
) -> Result<String, String> {
    match target {
        GitTarget::Local { dir } => {
            run_local_git(dir, mode, &[], args, timeout_secs, max_stdout).await
        }
        GitTarget::Remote { .. } => {
            let quoted_args = args
                .iter()
                .map(|a| sh_quote(a))
                .collect::<Vec<_>>()
                .join(" ");
            let script = format!("git {quoted_args}");
            run_shell_in_target_capped(target, mode, &script, timeout_secs, max_stdout).await
        }
    }
}

async fn run_local_git(
    dir: &str,
    mode: GitMode,
    env: &[(&str, &std::ffi::OsStr)],
    args: &[&str],
    timeout_secs: u64,
    max_stdout: usize,
) -> Result<String, String> {
    if dir.is_empty() || !Path::new(dir).is_dir() {
        return Err(format!("Directory does not exist: {dir}"));
    }
    let mut cmd = Command::from(git_command(Path::new(dir), mode));
    cmd.envs(env.iter().copied()).args(args);
    match run_capped_output(
        &mut cmd,
        Duration::from_secs(timeout_secs),
        max_stdout,
        DEFAULT_GIT_MAX_STDERR,
    )
    .await
    {
        Ok(out) if out.status.success() => Ok(String::from_utf8_lossy(&out.stdout).into_owned()),
        Ok(out) => {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(if err.is_empty() {
                format!("git exited with {}", out.status.code().unwrap_or(-1))
            } else {
                err
            })
        }
        Err(CappedCmdError::Timeout) => Err("Git command timed out".to_string()),
        Err(e) => Err(format!("Failed to run git: {e}")),
    }
}

/// Reject ref/branch names that could be parsed as Git CLI options or contain control characters.
pub(crate) fn validate_git_ref(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("Git ref cannot be empty".to_string());
    }
    if trimmed.starts_with('-') {
        return Err(format!(
            "Invalid Git ref '{trimmed}' (cannot start with '-')"
        ));
    }
    if trimmed.contains(['\n', '\r', '\0']) {
        return Err("Git ref cannot contain control characters".to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_git_radar_status_numstat_and_parent_badges() {
        let sample = "\
ROOT\t/home/dev/demo
HEAD\t84a28de
WT_COUNT\t3
BR_COUNT\t7
TAG_COUNT\t2
TAG\tv0.2\t14
---STATUS---
## main...origin/main [ahead 2, behind 1]
 M src/app.rs
A  src/git.rs
?? .env.local
---NUMSTAT---
42\t7\tsrc/app.rs
120\t0\tsrc/git.rs
";
        let radar = parse_git_radar(sample).expect("radar");
        assert_eq!(radar.branch, "main");
        assert_eq!(radar.ahead, 2);
        assert_eq!(radar.behind, 1);
        assert_eq!(radar.worktree_count, 3);
        assert_eq!(radar.branch_count, 7);
        assert_eq!(radar.tag_count, 2);
        assert_eq!(radar.nearest_tag.as_deref(), Some("v0.2+14"));
        assert_eq!(radar.pane_badge(), " [main ↑2↓1 *3 wt:3 v0.2+14]");
        assert_eq!(radar.dirty_files.len(), 3);

        assert_eq!(
            radar.badge_for_path("/home/dev/demo/src/app.rs"),
            Some(GitFileBadge::Modified)
        );
        assert_eq!(
            radar.badge_for_path("/home/dev/demo/src"),
            Some(GitFileBadge::DirDirty)
        );
        assert_eq!(radar.dirty_files[0].added_lines, Some(42));
        assert_eq!(radar.dirty_files[0].removed_lines, Some(7));
        assert!(radar.dirty_files[1].staged);
        assert!(radar.dirty_files[2].sensitive);
        assert!(!radar.dirty_files[0].sensitive);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_repository_opened_through_a_link_shows_its_changes() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "commit.gpgsign=false"])
                .args(args)
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        std::fs::write(repo.join("src/app.rs"), "one\n").unwrap();
        git(&["add", "."]);
        git(&["commit", "-qm", "first"]);
        std::fs::write(repo.join("src/app.rs"), "two\n").unwrap();
        std::os::unix::fs::symlink(&repo, dir.path().join("link")).unwrap();
        std::os::unix::fs::symlink(repo.join("src"), dir.path().join("sources")).unwrap();

        for (opened, file) in [
            ("repo", "src/app.rs"),
            ("link", "src/app.rs"),
            ("link/src", "app.rs"),
            ("sources", "app.rs"),
        ] {
            let opened = dir.path().join(opened).display().to_string();
            let file = format!("{opened}/{file}");
            let target = GitTarget::Local {
                dir: opened.clone(),
            };
            let local = fetch_git_radar(&target, &TrustedRepos::default())
                .await
                .unwrap();
            // The script sent to servers, run here by `sh`.
            let script = radar::radar_script(false);
            let raw = run_shell_in_target(&target, GitMode::ReadOnly, &script, 20)
                .await
                .unwrap();
            let remote = parse_git_radar(&raw).unwrap().read_from(&opened);
            for radar in [local, remote] {
                assert_eq!(
                    radar.badge_for_path(&file),
                    Some(GitFileBadge::Modified),
                    "{file}"
                );
                assert_eq!(radar.rel_path_for(&file).as_deref(), Some("src/app.rs"));
                let paths = [radar.real_path(&file)];
                let diff = build_local_git_diff_context(&radar.repo_root, &paths).unwrap();
                assert!(diff.contains("+two"), "{diff}");
                // Only what is under the directory opened is reached through the link.
                let other = format!("{opened}-other/app.rs");
                assert_eq!(radar.real_path(&other), other);
            }
        }
    }

    #[test]
    fn sensitive_ai_path_flags_secrets_but_ignores_examples() {
        assert!(is_sensitive_ai_path(".env"));
        assert!(is_sensitive_ai_path("deploy/.env.production"));
        assert!(is_sensitive_ai_path("certs/server.key"));
        assert!(is_sensitive_ai_path("id_ed25519"));
        assert!(!is_sensitive_ai_path(".env.example"));
        assert!(!is_sensitive_ai_path("src/app.rs"));
    }

    #[test]
    fn parses_tower_bundle_graph_branches_tags_and_worktrees() {
        let sample = "\
ROOT\t/srv/app
---WORKTREES---
worktree /srv/app
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/app-wt-agent
HEAD 2222222222222222222222222222222222222222
branch refs/heads/agent/refactor

---MERGED---
main
feat/done
---BRANCHES---
*\trefs/heads/main\tmain\t1111111\torigin/main\t=\t\t2 hours ago\tRelease prep
 \trefs/heads/agent/refactor\tagent/refactor\t2222222\t\t\t\t5 minutes ago\tAgent UI split
 \trefs/heads/feat/done\tfeat/done\t3333333\t\t\t\t1 day ago\tMerged feature
---TAGS---
v0.2\t1111111\t2026-12-26\t\tRelease v0.2
v0.1\t3333333\t2026-12-20\t\tInitial release
---TOPOLOGY---
2222222 3333333
1111111 3333333
3333333
---GRAPH---
2222222\x1f3333333\x1fagent/refactor\x1fAgent UI split\x1f5 minutes ago\x1fBot
1111111\x1f3333333\x1fHEAD -> main, tag: v0.2\x1fRelease prep\x1f2 hours ago\x1fAlice
3333333\x1f\x1ftag: v0.1, feat/done\x1fInitial release\x1f1 day ago\x1fAlice
";
        let bundle = parse_tower_bundle(sample);
        assert_eq!(bundle.worktrees.len(), 2);
        assert!(bundle.worktrees[0].is_current);
        assert_eq!(bundle.worktrees[1].branch, "agent/refactor");

        assert_eq!(bundle.branches.len(), 3);
        assert!(bundle.branches[0].is_current);
        assert_eq!(
            bundle.branches[1].worktree_path.as_deref(),
            Some("/srv/app-wt-agent")
        );
        assert!(bundle.branches[2].merged_into_head);

        assert_eq!(bundle.tags.len(), 2);
        assert_eq!(bundle.tags[0].name, "v0.2");

        assert_eq!(bundle.graph.len(), 3);
        assert_eq!(bundle.graph[0].sha, "2222222");
        assert_eq!(
            bundle.graph[0].worktree_hint.as_deref(),
            Some("app-wt-agent")
        );
        assert_eq!(bundle.graph[1].subject, "Release prep");
        assert_eq!(bundle.graph[1].lanes.branch.as_deref(), Some("main"));
    }

    #[test]
    fn parses_ref_changes_and_numstats() {
        let raw = "\
LEFT\tv0.1
---STAT---
M\tsrc/app.rs
A\t.env
D\told.txt
---NUMSTAT---
18\t4\tsrc/app.rs
5\t0\t.env
0\t12\told.txt
";
        let payload = parse_ref_changes_payload(raw, &RefComparison::default());
        assert_eq!(payload.resolved_left, "v0.1");
        assert_eq!(payload.files.len(), 3);
        assert_eq!(payload.files[0].added, Some(18));
        assert_eq!(payload.files[0].removed, Some(4));
        assert!(payload.files[1].sensitive);
        assert_eq!(payload.files[2].status, 'D');
    }

    #[test]
    fn compacts_relative_dates_and_builds_branch_tree_with_divergence() {
        assert_eq!(compact_rel_age("28 minutes ago"), "28m");
        assert_eq!(compact_rel_age("5 hours ago"), "5h");
        assert_eq!(compact_rel_age("4 days ago"), "4d");
        assert_eq!(compact_rel_age("3 months ago"), "3mo");

        let sample = "\
ROOT\t/srv/app
---BRANCHES---
*\trefs/heads/develop\tdevelop\taaa1111\t\t\t\t10 minutes ago\tMain dev
 \trefs/heads/agent/ui\tagent/ui\tbbb2222\t\t\t\t5 minutes ago\tUI work
 \trefs/heads/agent/ui-tests\tagent/ui-tests\tccc3333\t\t\t\t2 minutes ago\tUI tests
---TOPOLOGY---
ccc3333 bbb2222
bbb2222 bbb1111
bbb1111 aaa1111
aaa1111
";
        let bundle = parse_tower_bundle(sample);
        assert_eq!(bundle.branches.len(), 3);
        assert_eq!(bundle.branches[0].name, "develop");
        assert_eq!(bundle.branches[0].tree_prefix, "");
        assert_eq!(bundle.branches[1].name, "agent/ui");
        assert_eq!(bundle.branches[1].tree_prefix, "└─ ");
        assert_eq!(bundle.branches[1].apart, Some((2, 0)));
        assert_eq!(bundle.branches[2].name, "agent/ui-tests");
        assert_eq!(bundle.branches[2].tree_prefix, "   └─ ");
        assert_eq!(bundle.branches[2].apart, Some((1, 0)));
    }

    #[test]
    fn parses_worktree_dirty_counts_and_checkpoints() {
        let sample = "\
ROOT\t/srv/app
---WORKTREES---
worktree /srv/app
HEAD 1111111111111111111111111111111111111111
branch refs/heads/main

worktree /srv/app-wt
HEAD 2222222222222222222222222222222222222222
branch refs/heads/agent/fix

---WT_DIRTY---
/srv/app\t0
/srv/app-wt\t4
---CHECKPOINTS---
refs/ethyr/checkpoints/20261226-pre-agent\t20261226-pre-agent\t9999999\t3 minutes ago\t1111111111111111111111111111111111111111 8888888\tethyr checkpoint: pre-agent
---TAGS---
v0.2\t7777777\t2026-12-26\t1111111\tRelease v0.2
";
        let bundle = parse_tower_bundle(sample);
        assert_eq!(bundle.worktrees[0].dirty_count, Some(0));
        assert_eq!(bundle.worktrees[1].dirty_count, Some(4));
        assert_eq!(bundle.tags.len(), 2);
        assert!(bundle.tags[0].is_checkpoint);
        assert_eq!(bundle.tags[0].name, "20261226-pre-agent");
        assert!(!bundle.tags[1].is_checkpoint);
        assert_eq!(bundle.tags[1].name, "v0.2");
        assert_eq!(bundle.tags[1].subject, "Release v0.2");
        // Neither the object of the tag nor the one of the checkpoint is in the graph.
        for tag in &bundle.tags {
            assert!(same_commit(&tag.commit, "1111111"), "{tag:?}");
        }
    }

    #[test]
    fn a_directory_whose_name_only_starts_the_same_is_outside_the_repository() {
        let radar = parse_git_radar("ROOT\t/srv/app\nHEAD\tabc1234\n").unwrap();
        let paths = ["/srv/app-old/x.rs", "/srv/app/x.rs", "/srv/app"].map(String::from);
        assert_eq!(
            build_ai_at_paths(&paths, "/srv/app/"),
            "@/srv/app-old/x.rs @x.rs @/srv/app"
        );
        let rel = |path: &String| radar.rel_path_for(path);
        assert_eq!(
            paths.each_ref().map(rel),
            [None, Some("x.rs".to_string()), None]
        );
        let err = build_local_git_diff_context("/srv/app", &paths[..1]).unwrap_err();
        assert!(err.starts_with("No staged files belong"), "{err}");
        assert_eq!(build_ai_at_paths(&["/etc/hosts".into()], "/"), "@etc/hosts");

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("app-old")).unwrap();
        let file = dir.path().join("app-old/x.rs").display().to_string();
        std::fs::write(&file, "one\n").unwrap();
        let base = dir.path().join("app").display().to_string();
        let (md, _, _) = build_local_ai_context_bundle(std::slice::from_ref(&file), &base, 1024);
        assert!(md.contains(&format!("### `{file}`")), "{md}");
    }

    #[test]
    fn builds_ai_at_paths_and_markdown_context_bundle() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("src").join("app.rs");
        let b = dir.path().join("bin.dat");
        std::fs::create_dir_all(a.parent().unwrap()).unwrap();
        std::fs::write(&a, "fn main() {}\n").unwrap();
        std::fs::write(&b, [0u8, 1, 2, 3]).unwrap();

        let paths = vec![
            a.to_string_lossy().into_owned(),
            b.to_string_lossy().into_owned(),
        ];
        let base = dir.path().to_string_lossy();
        assert_eq!(build_ai_at_paths(&paths, &base), "@src/app.rs @bin.dat");

        let (md, inc, skipped) = build_local_ai_context_bundle(&paths, &base, 64 * 1024);
        assert_eq!(inc, 1);
        assert_eq!(skipped, 1);
        assert!(md.contains("### `src/app.rs`"), "{md}");
        assert!(md.contains("```rs\nfn main() {}\n```"), "{md}");
    }

    #[test]
    fn validate_git_ref_rejects_option_injection_and_control_chars() {
        assert!(validate_git_ref("main").is_ok());
        assert!(validate_git_ref("refs/ethyr/checkpoints/cp-1").is_ok());
        assert!(validate_git_ref("-oProxyCommand=id").is_err());
        assert!(validate_git_ref("--upload-pack=evil").is_err());
        assert!(validate_git_ref("").is_err());
        assert!(validate_git_ref("main\nEvil").is_err());
    }

    #[tokio::test]
    async fn fetch_pull_ff_and_checkout_remote_branch_work_on_local_repos() {
        let dir = tempfile::tempdir().unwrap();
        let origin = dir.path().join("origin.git");
        let work1 = dir.path().join("work1");
        let work2 = dir.path().join("work2");

        let git_ok = |cwd: &Path, args: &[&str]| {
            let st = std::process::Command::new("git")
                .current_dir(cwd)
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };

        std::fs::create_dir_all(&origin).unwrap();
        git_ok(&origin, &["init", "--bare", "-b", "main"]);

        git_ok(dir.path(), &["clone", origin.to_str().unwrap(), "work1"]);
        git_ok(&work1, &["config", "user.email", "test@example.com"]);
        git_ok(&work1, &["config", "user.name", "Test"]);
        std::fs::write(work1.join("a.txt"), "v1\n").unwrap();
        git_ok(&work1, &["add", "a.txt"]);
        git_ok(&work1, &["commit", "-m", "init"]);
        git_ok(&work1, &["push", "-u", "origin", "main"]);

        git_ok(dir.path(), &["clone", origin.to_str().unwrap(), "work2"]);
        git_ok(&work2, &["config", "user.email", "test@example.com"]);
        git_ok(&work2, &["config", "user.name", "Test"]);

        // Push a new commit on main AND a new branch `feature` from work1.
        std::fs::write(work1.join("a.txt"), "v2\n").unwrap();
        git_ok(&work1, &["commit", "-am", "second"]);
        git_ok(&work1, &["push"]);
        git_ok(&work1, &["checkout", "-b", "feature"]);
        std::fs::write(work1.join("feat.txt"), "feat\n").unwrap();
        git_ok(&work1, &["add", "feat.txt"]);
        git_ok(&work1, &["commit", "-m", "feat"]);
        git_ok(&work1, &["push", "-u", "origin", "feature"]);

        let target = GitTarget::Local {
            dir: work2.to_string_lossy().into_owned(),
        };
        // 1) Fetch picks up origin/feature and new main commit.
        fetch_all(&target).await.unwrap();
        // 2) Fast-forward pull updates work2's a.txt to v2.
        pull_ff_only(&target).await.unwrap();
        // Git for Windows ends lines its own way.
        let text = std::fs::read_to_string(work2.join("a.txt")).unwrap();
        assert_eq!(text.trim_end(), "v2");
        // 3) Switch to remote-tracking branch origin/feature creates local tracking branch.
        let local = checkout_remote_branch(&target, "origin/feature")
            .await
            .unwrap();
        assert_eq!(local, "feature");
        assert!(work2.join("feat.txt").exists());
    }
}
