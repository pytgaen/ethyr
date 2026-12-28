use std::collections::HashSet;
use std::ffi::OsStr;

use super::*;

/// Returns `Ok(String::new())` if the file did not exist at that ref (newly added / untracked).
pub async fn read_file_at_ref(
    target: &GitTarget,
    git_ref: &str,
    rel_path: &str,
) -> Result<String, String> {
    validate_git_ref(git_ref)?;
    let spec = format!("{git_ref}:{rel_path}");
    match run_git_args_capped(
        target,
        GitMode::ReadOnly,
        &["show", "--no-ext-diff", "--no-textconv", &spec, "--"],
        GIT_TIMEOUT_SECS,
        crate::sftp::diff::MAX_DIFF_BYTES,
    )
    .await
    {
        Ok(content) => {
            if content.as_bytes()[..content.len().min(8192)].contains(&0) {
                return Err(format!("'{rel_path}' at {git_ref} is binary"));
            }
            Ok(content)
        }
        Err(err)
            if err.contains("does not exist")
                || err.contains("exists on disk, but not in")
                || err.contains("invalid object name")
                || err.contains("Path '") =>
        {
            Ok(String::new())
        }
        Err(err) => Err(explain_missing(err, &spec)),
    }
}

fn explain_missing(err: String, spec: &str) -> String {
    if err.contains("promisor") || err.contains("lazy fetching") {
        return format!(
            "'{spec}' is not in this partial clone yet — run `git show {spec}` in a shell to download it"
        );
    }
    err
}

/// Prints the size of the file, then its first `max` bytes.
pub(super) fn build_file_version_script(spec: &str, max: usize) -> String {
    let spec = sh_quote(spec);
    format!(
        "size=$(git cat-file -s {spec}) || exit 1\nprintf '%s\\n' \"$size\"\ngit cat-file blob {spec} | head -c {max}"
    )
}

pub(super) fn split_first_line(out: &[u8]) -> (String, &[u8]) {
    let mut parts = out.splitn(2, |&b| b == b'\n');
    let line = String::from_utf8_lossy(parts.next().unwrap_or_default()).into_owned();
    (line, parts.next().unwrap_or_default())
}

/// The first `max` bytes of a file as it was in `git_ref`, and its whole size.
pub async fn read_file_version(
    target: &GitTarget,
    git_ref: &str,
    rel_path: &str,
    max: usize,
) -> Result<(Vec<u8>, u64), String> {
    validate_git_ref(git_ref)?;
    let spec = format!("{git_ref}:{rel_path}");
    let parse_size = |size: &str| {
        let size = size.trim().parse::<u64>();
        size.map_err(|_| format!("'{spec}' is not a file"))
    };
    let GitTarget::Local { dir } = target else {
        let script = build_file_version_script(&spec, max);
        let out = run_shell_for_bytes(
            target,
            GitMode::ReadOnly,
            &script,
            GIT_TIMEOUT_SECS,
            max + 32,
        )
        .await
        .map_err(|err| explain_missing(err, &spec))?;
        let (size, bytes) = split_first_line(&out);
        return Ok((bytes.to_vec(), parse_size(&size)?));
    };

    let size = run_git_args_capped(
        target,
        GitMode::ReadOnly,
        &["cat-file", "-s", &spec],
        GIT_TIMEOUT_SECS,
        DEFAULT_GIT_MAX_STDOUT,
    )
    .await
    .map_err(|err| explain_missing(err, &spec))?;
    let size = parse_size(&size)?;
    let mut cmd = Command::from(git_command(Path::new(dir), GitMode::ReadOnly));
    cmd.args(["cat-file", "blob", &spec]);
    let timeout = Duration::from_secs(GIT_TIMEOUT_SECS);
    match run_capped_output(&mut cmd, timeout, max, DEFAULT_GIT_MAX_STDERR).await {
        // Git fails when it is stopped in the middle of a large file.
        Ok(out) if out.status.success() || out.stdout.len() == max => Ok((out.stdout, size)),
        Ok(out) => Err(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        Err(err) => Err(format!("Failed to read '{spec}': {err}")),
    }
}

/// Read the working-tree content of `abs_path` (local or remote SSH).
pub async fn read_working_file(target: &GitTarget, abs_path: &str) -> Result<String, String> {
    match target {
        GitTarget::Local { .. } => {
            let p = Path::new(abs_path);
            if !p.exists() {
                return Ok(String::new());
            }
            let bytes = crate::sftp::local::read_file_limited(p, crate::sftp::diff::MAX_DIFF_BYTES)
                .map_err(|e| e.to_string())?;
            if bytes[..bytes.len().min(8192)].contains(&0) {
                return Err(format!("'{abs_path}' is a binary file — cannot text-diff"));
            }
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
        GitTarget::Remote { .. } => {
            let script = format!(
                "if [ -f {p} ]; then head -c {} -- {p}; fi",
                crate::sftp::diff::MAX_DIFF_BYTES,
                p = sh_quote(abs_path)
            );
            let out =
                run_shell_in_target(target, GitMode::ReadOnly, &script, GIT_TIMEOUT_SECS).await?;
            if out.as_bytes()[..out.len().min(8192)].contains(&0) {
                return Err(format!("'{abs_path}' is a binary file — cannot text-diff"));
            }
            Ok(out)
        }
    }
}

pub async fn stage_file(target: &GitTarget, rel_path: &str) -> Result<(), String> {
    run_git_args(target, &["add", "--", rel_path], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn unstage_file(target: &GitTarget, rel_path: &str) -> Result<(), String> {
    match run_git_args(target, &["reset", "HEAD", "--", rel_path], GIT_TIMEOUT_SECS).await {
        Ok(_) => Ok(()),
        Err(_) => run_git_args(
            target,
            &["rm", "--cached", "--", rel_path],
            GIT_TIMEOUT_SECS,
        )
        .await
        .map(|_| ()),
    }
}

pub async fn revert_file(
    target: &GitTarget,
    rel_path: &str,
    abs_path: &str,
    is_untracked: bool,
) -> Result<(), String> {
    if is_untracked {
        match target {
            GitTarget::Local { .. } => {
                let p = Path::new(abs_path);
                let Ok(meta) = std::fs::symlink_metadata(p) else {
                    return Ok(());
                };
                if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
                    std::fs::remove_dir_all(p).map_err(|e| e.to_string())
                } else {
                    std::fs::remove_file(p).map_err(|e| e.to_string())
                }
            }
            GitTarget::Remote { .. } => {
                let script = format!("rm -rf -- {}", sh_quote(abs_path));
                run_shell_in_target(target, GitMode::Write, &script, GIT_TIMEOUT_SECS)
                    .await
                    .map(|_| ())
            }
        }
    } else {
        // Restore both index and working tree to HEAD.
        let _ = run_git_args(target, &["reset", "HEAD", "--", rel_path], GIT_TIMEOUT_SECS).await;
        run_git_args(
            target,
            &["checkout", "HEAD", "--", rel_path],
            GIT_TIMEOUT_SECS,
        )
        .await
        .map(|_| ())
    }
}

pub async fn create_branch(
    target: &GitTarget,
    name: &str,
    start_point: Option<&str>,
) -> Result<(), String> {
    validate_git_ref(name)?;
    let mut args = vec!["checkout", "-b", name];
    if let Some(sp) = start_point
        && !sp.is_empty()
    {
        validate_git_ref(sp)?;
        args.push(sp);
    }
    run_git_args(target, &args, GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

const GIT_NETWORK_TIMEOUT_SECS: u64 = 30;

pub async fn fetch_all(target: &GitTarget) -> Result<String, String> {
    let out = run_git_args(
        target,
        &["fetch", "--all", "--prune"],
        GIT_NETWORK_TIMEOUT_SECS,
    )
    .await?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        Ok("Fetched all remotes (--prune)".to_string())
    } else {
        Ok(format!(
            "Fetched all remotes: {}",
            trimmed.lines().next().unwrap_or("done")
        ))
    }
}

pub async fn pull_ff_only(target: &GitTarget) -> Result<String, String> {
    let out = run_git_args(target, &["pull", "--ff-only"], GIT_NETWORK_TIMEOUT_SECS).await?;
    let first = out.lines().next().unwrap_or("Already up to date.").trim();
    Ok(format!("Pull (ff-only): {first}"))
}

pub async fn checkout_branch(target: &GitTarget, branch: &str) -> Result<(), String> {
    validate_git_ref(branch)?;
    run_git_args(target, &["checkout", branch, "--"], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

/// Switch to a remote-tracking branch (e.g. `origin/feature`): creates a local tracking branch
/// via `git checkout --track <remote_branch>`, or switches to the existing local branch if it
/// already exists.
pub async fn checkout_remote_branch(
    target: &GitTarget,
    remote_branch: &str,
) -> Result<String, String> {
    validate_git_ref(remote_branch)?;
    let local_name = remote_branch
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or(remote_branch);
    validate_git_ref(local_name)?;
    match run_git_args(
        target,
        &["checkout", "--track", remote_branch],
        GIT_TIMEOUT_SECS,
    )
    .await
    {
        Ok(_) => Ok(local_name.to_string()),
        Err(err) if err.contains("already exists") => {
            run_git_args(target, &["checkout", local_name, "--"], GIT_TIMEOUT_SECS).await?;
            Ok(local_name.to_string())
        }
        Err(err) => Err(err),
    }
}

/// `contained_in` is a branch said to have all of its commits, which is checked again.
pub async fn delete_branch(
    target: &GitTarget,
    branch: &str,
    force: bool,
    contained_in: Option<&str>,
) -> Result<(), String> {
    validate_git_ref(branch)?;
    if let Some(parent) = contained_in.filter(|_| force) {
        validate_git_ref(parent)?;
        let full = format!("refs/heads/{branch}");
        let check = ["merge-base", "--is-ancestor", &full, parent];
        run_git_args(target, &check, GIT_TIMEOUT_SECS)
            .await
            .map_err(|_| {
                format!("'{branch}' has commits that {parent} does not have: press F5 to see them")
            })?;
    }
    let flag = if force { "-D" } else { "-d" };
    run_git_args(target, &["branch", flag, "--", branch], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn remove_worktree(target: &GitTarget, wt_path: &str, force: bool) -> Result<(), String> {
    let args: Vec<&str> = if force {
        vec!["worktree", "remove", "--force", "--", wt_path]
    } else {
        vec!["worktree", "remove", "--", wt_path]
    };
    run_git_args(target, &args, GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

/// Reading every new file of a big directory takes longer than looking at a repository.
const CHECKPOINT_TIMEOUT_SECS: u64 = 60;

/// Checkpoints are commits nobody signs, and must work before `user.email` is set.
const CHECKPOINT_IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "ethyr"),
    ("GIT_AUTHOR_EMAIL", "ethyr@localhost"),
    ("GIT_COMMITTER_NAME", "ethyr"),
    ("GIT_COMMITTER_EMAIL", "ethyr@localhost"),
];
/// Record everything but ignored files. Line endings are no reason to leave a file out.
const ADD_EVERYTHING: [&str; 5] = ["-c", "core.safecrlf=false", "add", "-A", "--ignore-errors"];
const LIST_LEFT_OUT: [&str; 6] = [
    "ls-files",
    "--others",
    "--modified",
    "--exclude-standard",
    "--",
    ":/",
];
const LIST_SAVED: [&str; 4] = ["diff-tree", "-r", "--no-renames", "--raw"];
/// How Git records a repository inside another one: which commit it is at, and none of its files.
pub(super) const NESTED_REPOSITORY: &str = "160000";

/// What a new checkpoint holds.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Checkpoint {
    pub name: String,
    /// Files that differ from `HEAD`.
    pub changed: usize,
    /// Those that `HEAD` does not have.
    pub new: usize,
    /// New repositories inside this one. Their files are not saved.
    pub nested: usize,
    /// Files Git could not read, and what it says about them.
    pub left_out: Option<(usize, String)>,
    pub submodules: Submodules,
}

impl Checkpoint {
    /// `saved` gives the mode and the status of each file that differs from `HEAD`.
    fn new<'a>(
        name: String,
        saved: impl Iterator<Item = (&'a str, &'a str)>,
        left_out: Option<(&str, &str)>,
    ) -> Self {
        let (mut changed, mut new, mut nested) = (0, 0, 0);
        for (mode, status) in saved {
            let is_new = status == "A";
            if is_new && mode == NESTED_REPOSITORY {
                nested += 1;
            } else {
                changed += 1;
                new += usize::from(is_new);
            }
        }
        Self {
            name,
            changed,
            new,
            nested,
            left_out: left_out.and_then(|(files, error)| {
                let count = files.lines().collect::<HashSet<_>>().len();
                let error = error
                    .lines()
                    .find(|l| l.starts_with("error:"))
                    .or(error.lines().next())
                    .unwrap_or_default();
                (count > 0).then(|| (count, error.to_string()))
            }),
            submodules: Submodules::default(),
        }
    }

    pub fn summary(&self) -> String {
        let mut out = format!("Saved checkpoint '{}' (see [4] Tags/CP): ", self.name);
        match (self.changed, self.new) {
            (0, _) if self.nested > 0 => out.push_str("no changed file"),
            (0, _) => out.push_str("no change since the last commit"),
            (changed, 0) => out.push_str(&format!("{changed} changed file(s)")),
            (changed, new) => out.push_str(&format!("{changed} changed file(s), {new} new")),
        }
        if self.nested > 0 {
            let nested = self.nested;
            out.push_str(&format!(
                " — ⚠ {nested} nested repository(ies) without their files"
            ));
        }
        if let Some((count, error)) = &self.left_out {
            out.push_str(&format!(" — ⚠ {count} file(s) left out: {error}"));
        }
        out.push_str(&self.submodules.warning());
        out
    }
}

/// Save the working tree, new files included, under `refs/ethyr/checkpoints/<name>`. Neither the
/// files, the index nor `git stash list` change: a copy of the index does the work.
///
/// The commit is shaped like a stash, so `git stash apply <ref>` brings everything back.
pub async fn create_checkpoint(
    target: &GitTarget,
    label: &str,
    trusted: &TrustedRepos,
) -> Result<Checkpoint, String> {
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let slug: String = label
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let slug = slug.trim_matches('-');
    let name = if slug.is_empty() {
        format!("cp-{ts}")
    } else {
        format!("{ts}-{slug}")
    };
    let create = async {
        match target {
            GitTarget::Local { dir } => create_local_checkpoint(dir, name).await,
            GitTarget::Remote { .. } => {
                let script = checkpoint_script(&name);
                let out =
                    run_shell_in_target(target, GitMode::Write, &script, CHECKPOINT_TIMEOUT_SECS)
                        .await?;
                Ok(parse_checkpoint(name, &out))
            }
        }
    };
    let (created, submodules) = tokio::join!(create, Submodules::find(target, trusted));
    Ok(Checkpoint {
        submodules,
        ..created?
    })
}

async fn create_local_checkpoint(dir: &str, name: String) -> Result<Checkpoint, String> {
    let git = async |index: Option<&Path>, args: &[&str]| {
        let mut env: Vec<(&str, &OsStr)> = CHECKPOINT_IDENTITY
            .iter()
            .map(|(name, value)| (*name, OsStr::new(*value)))
            .collect();
        env.extend(index.map(|index| ("GIT_INDEX_FILE", index.as_os_str())));
        super::run_local_git(
            dir,
            GitMode::Write,
            &env,
            args,
            CHECKPOINT_TIMEOUT_SECS,
            // About 150 bytes for each file saved: a forgotten `node_modules` has 100,000.
            64 * 1024 * 1024,
        )
        .await
        .map(|out| out.trim().to_string())
    };

    let head = git(None, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])
        .await
        .map_err(|_| "the repository has no commits yet".to_string())?;
    let copies = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (staged, everything) = (copies.path().join("staged"), copies.path().join("all"));
    let index = Path::new(dir).join(git(None, &["rev-parse", "--git-path", "index"]).await?);
    if index.exists() {
        for copy in [&staged, &everything] {
            copy_with_date(&index, copy).map_err(|e| e.to_string())?;
        }
    }

    let added = git(Some(&everything), &ADD_EVERYTHING).await;
    let left_out = match &added {
        Ok(_) => None,
        Err(err) => Some((git(Some(&everything), &LIST_LEFT_OUT).await?, err)),
    };
    let tree = git(Some(&everything), &["write-tree"]).await?;
    // Fails in the middle of a merge.
    let staged_tree = git(Some(&staged), &["write-tree"]).await;
    let staged_tree = staged_tree.unwrap_or_else(|_| tree.clone());

    let head_tree = git(None, &["rev-parse", "HEAD^{tree}"]).await?;
    let commit = if tree == head_tree && staged_tree == head_tree {
        head.clone()
    } else {
        let title = format!("ethyr checkpoint: {name}");
        let index_title = format!("index of {name}");
        let index_args = ["commit-tree", "-p", &head, "-m", &index_title, &staged_tree];
        let index_commit = git(None, &index_args).await?;
        let args = [
            "commit-tree",
            "-p",
            &head,
            "-p",
            &index_commit,
            "-m",
            &title,
            &tree,
        ];
        git(None, &args).await?
    };
    let full_ref = format!("refs/ethyr/checkpoints/{name}");
    git(None, &["update-ref", &full_ref, &commit]).await?;
    let saved = git(None, &[&LIST_SAVED[..], &[&head, &commit]].concat()).await?;
    let left_out = left_out
        .as_ref()
        .map(|(files, err)| (files.as_str(), err.as_str()));
    // `:<old mode> <new mode> <old id> <new id> <status>\t<path>`
    let saved = saved.lines().filter_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        Some((fields.nth(1)?, fields.nth(2)?))
    });
    Ok(Checkpoint::new(name, saved, left_out))
}

/// Git compares the date of the index with those of the files to tell which ones it must read
/// again. With a newer index it would miss an edit made within a second of the last `git add`.
fn copy_with_date(from: &Path, to: &Path) -> std::io::Result<()> {
    let date = std::fs::metadata(from)?.modified()?;
    std::fs::copy(from, to)?;
    std::fs::OpenOptions::new()
        .write(true)
        .open(to)?
        .set_modified(date)
}

/// [`create_local_checkpoint`] for a server, in one go. See [`parse_checkpoint`].
fn checkpoint_script(name: &str) -> String {
    let identity: String = CHECKPOINT_IDENTITY
        .iter()
        .map(|(name, value)| format!("{name}={value}; export {name}\n"))
        .collect();
    format!(
        r#"
{identity}
head=$(git rev-parse --verify --quiet 'HEAD^{{commit}}') || {{
  echo 'the repository has no commits yet' >&2; exit 1
}}
copies=$(mktemp -d) || exit 1
with() {{ (GIT_INDEX_FILE="$copies/$1"; export GIT_INDEX_FILE; shift; git "$@"); }}
save() {{
  index=$(git rev-parse --git-path index) || return
  if [ -f "$index" ]; then
    cp -p "$index" "$copies/staged" && cp -p "$index" "$copies/all" || return
  fi
  with all {add} >/dev/null 2>"$copies/errors" || with all {left_out} >"$copies/left-out" || return
  tree=$(with all write-tree) || return
  staged_tree=$(with staged write-tree 2>/dev/null) || staged_tree=$tree
  head_tree=$(git rev-parse 'HEAD^{{tree}}') || return
  if [ "$tree" = "$head_tree" ] && [ "$staged_tree" = "$head_tree" ]; then
    commit=$head
  else
    index_commit=$(git commit-tree -p "$head" -m {index_title} "$staged_tree") || return
    commit=$(git commit-tree -p "$head" -p "$index_commit" -m {title} "$tree") || return
  fi
  git update-ref {full_ref} "$commit" || return
  git {saved} "$head" "$commit" | cut -f1 | cut -d' ' -f2,5
  if [ -s "$copies/left-out" ]; then
    printf -- '---LEFT OUT---
'; cat "$copies/left-out"
    printf -- '---ERRORS---
'; cat "$copies/errors"
  fi
}}
save
code=$?
rm -rf -- "$copies"
exit $code
"#,
        add = ADD_EVERYTHING.join(" "),
        left_out = LIST_LEFT_OUT.join(" "),
        saved = LIST_SAVED.join(" "),
        title = sh_quote(&format!("ethyr checkpoint: {name}")),
        index_title = sh_quote(&format!("index of {name}")),
        full_ref = sh_quote(&format!("refs/ethyr/checkpoints/{name}")),
    )
}

fn parse_checkpoint(name: String, out: &str) -> Checkpoint {
    let (saved, rest) = out.split_once("---LEFT OUT---\n").unwrap_or((out, ""));
    let saved = saved.lines().filter_map(|line| line.split_once(' '));
    Checkpoint::new(name, saved, rest.split_once("---ERRORS---\n"))
}

pub async fn delete_checkpoint(target: &GitTarget, full_ref: &str) -> Result<(), String> {
    validate_git_ref(full_ref)?;
    if !full_ref.starts_with("refs/ethyr/checkpoints/") {
        return Err(format!(
            "Refusing to delete non-checkpoint ref '{full_ref}'"
        ));
    }
    run_git_args(target, &["update-ref", "-d", full_ref], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn restore_file_from_ref(
    target: &GitTarget,
    git_ref: &str,
    rel_path: &str,
) -> Result<(), String> {
    validate_git_ref(git_ref)?;
    run_git_args(
        target,
        &["checkout", git_ref, "--", rel_path],
        GIT_TIMEOUT_SECS,
    )
    .await
    .map(|_| ())
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;

    use super::*;

    struct Repo {
        dir: tempfile::TempDir,
    }

    impl Repo {
        fn new() -> Self {
            let repo = Self {
                dir: tempfile::tempdir().unwrap(),
            };
            repo.git(&["init", "-q", "-b", "main"]);
            repo
        }

        fn with_a_commit() -> Self {
            let repo = Self::new();
            repo.write("kept.txt", "same\n");
            repo.write("edited.txt", "before\n");
            repo.write("removed.txt", "gone\n");
            repo.write(".gitignore", "*.log\n");
            repo.git(&["add", "."]);
            repo.git(&["commit", "-q", "-m", "init"]);
            repo
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.path().join(name)
        }

        fn write(&self, name: &str, text: &str) {
            let path = self.path(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }

        fn read(&self, name: &str) -> String {
            std::fs::read_to_string(self.path(name)).unwrap_or_default()
        }

        fn git(&self, args: &[&str]) -> String {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(self.dir.path())
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
            String::from_utf8(out.stdout).unwrap()
        }

        /// Save it both ways, from `subdir`: as for a local repository, and with the script sent
        /// to servers. They must agree on everything.
        async fn checkpoint(&self, subdir: &str) -> Result<Checkpoint, String> {
            let dir = self.path(subdir).to_string_lossy().into_owned();
            let before = self.git(&["status", "--porcelain", "-uall"]);

            let local = create_local_checkpoint(&dir, "local".into()).await;
            let target = GitTarget::Local { dir };
            let script = checkpoint_script("remote");
            let remote = run_shell_in_target(&target, GitMode::Write, &script, 20)
                .await
                .map(|out| parse_checkpoint("local".into(), &out));
            assert_eq!(local, remote);

            assert_eq!(self.git(&["status", "--porcelain", "-uall"]), before);
            assert_eq!(self.git(&["stash", "list"]), "");
            if local.is_ok() {
                let tree = |name| self.git(&["rev-parse", &format!("{}^{{tree}}", at(name))]);
                assert_eq!(tree("local"), tree("remote"));
            }
            local
        }
    }

    fn at(name: &str) -> String {
        format!("refs/ethyr/checkpoints/{name}")
    }

    #[tokio::test]
    async fn a_checkpoint_holds_everything_but_ignored_files() {
        let repo = Repo::with_a_commit();
        repo.write("edited.txt", "after\n");
        std::fs::remove_file(repo.path("removed.txt")).unwrap();
        repo.write("staged.txt", "staged\n");
        repo.git(&["add", "staged.txt"]);
        repo.write("staged.txt", "staged, then edited\n");
        repo.write("new/agent file.rs", "fn new() {}\n");
        repo.write("sub/deep/other.rs", "fn other() {}\n");
        repo.write("debug.log", "ignored\n");

        let saved = repo.checkpoint("sub/deep").await.unwrap();
        assert_eq!((saved.changed, saved.new), (5, 3), "{saved:?}");
        assert_eq!(saved.left_out, None);
        let summary = saved.summary();
        assert!(summary.ends_with("5 changed file(s), 3 new"), "{summary}");

        let files = repo.git(&["ls-tree", "-r", "--name-only", &at("local")]);
        let expected = [
            ".gitignore",
            "edited.txt",
            "kept.txt",
            "new/agent file.rs",
            "staged.txt",
            "sub/deep/other.rs",
        ];
        assert_eq!(files.lines().collect::<Vec<_>>(), expected);

        // One file, as `R` does.
        std::fs::remove_dir_all(repo.path("new")).unwrap();
        let target = GitTarget::Local {
            dir: repo.dir.path().to_string_lossy().into_owned(),
        };
        restore_file_from_ref(&target, &at("remote"), "new/agent file.rs")
            .await
            .unwrap();
        assert_eq!(repo.read("new/agent file.rs"), "fn new() {}\n");

        // Everything, with Git alone.
        for name in ["local", "remote"] {
            repo.git(&["reset", "-q", "--hard"]);
            repo.git(&["clean", "-fdq"]);
            assert_eq!(repo.read("sub/deep/other.rs"), "");
            repo.git(&["stash", "apply", "-q", &at(name)]);
            assert_eq!(repo.read("sub/deep/other.rs"), "fn other() {}\n");
            assert_eq!(repo.read("staged.txt"), "staged, then edited\n");
            assert_eq!(repo.read("edited.txt"), "after\n");
            assert!(!repo.path("removed.txt").exists());
        }
    }

    #[tokio::test]
    async fn only_new_files_are_enough_for_a_checkpoint() {
        let repo = Repo::with_a_commit();
        let clean = repo.checkpoint("").await.unwrap();
        assert_eq!((clean.changed, clean.new), (0, 0));
        assert!(clean.summary().contains("no change since the last commit"));
        assert_eq!(
            repo.git(&["rev-parse", &at("local")]),
            repo.git(&["rev-parse", "HEAD"])
        );

        repo.write("new.rs", "fn new() {}\n");
        let saved = repo.checkpoint("").await.unwrap();
        assert_eq!((saved.changed, saved.new), (1, 1));
        let content = repo.git(&["show", &format!("{}:new.rs", at("local"))]);
        assert_eq!(content, "fn new() {}\n");
    }

    #[tokio::test]
    async fn what_a_checkpoint_cannot_hold_is_said() {
        let err = Repo::new().checkpoint("").await.unwrap_err();
        assert_eq!(err, "the repository has no commits yet");

        let repo = Repo::with_a_commit();
        repo.write("new.rs", "fn new() {}\n");
        repo.write("secret.key", "private\n");
        let secret = repo.path("secret.key");
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&secret).is_ok() {
            return; // root reads everything
        }
        let saved = repo.checkpoint("").await.unwrap();
        assert_eq!((saved.changed, saved.new), (1, 1));
        let (count, error) = saved.left_out.clone().unwrap();
        assert!(count == 1 && error.contains("secret.key"), "{saved:?}");
        assert!(saved.summary().contains("⚠ 1 file(s) left out"));
    }

    #[tokio::test]
    async fn the_files_of_a_nested_repository_are_not_saved_and_it_is_said() {
        let repo = Repo::with_a_commit();
        repo.write("new.rs", "fn new() {}\n");
        repo.write("tool/main.rs", "fn main() {}\n");
        repo.git(&["init", "-q", "tool"]);
        // Without a commit Git refuses it, but must still save the rest.
        let saved = repo.checkpoint("").await.unwrap();
        assert_eq!((saved.changed, saved.new, saved.nested), (1, 1, 0));
        let (count, error) = saved.left_out.unwrap();
        assert!(count == 1 && error.contains("tool"), "{error}");

        repo.git(&["-C", "tool", "add", "."]);
        repo.git(&["-C", "tool", "commit", "-q", "-m", "init"]);
        let saved = repo.checkpoint("").await.unwrap();
        assert_eq!((saved.changed, saved.new, saved.nested), (1, 1, 1));
        assert_eq!(saved.left_out, None);
        let summary = saved.summary();
        assert!(summary.contains("⚠ 1 nested repository"), "{summary}");
    }

    #[tokio::test]
    async fn an_edit_right_after_git_add_is_not_missed() {
        let repo = Repo::with_a_commit();
        let then = std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let date = |name: &str| {
            let file = std::fs::File::options().write(true).open(repo.path(name));
            file.unwrap().set_modified(then).unwrap();
        };
        // Same size and same second: only the date of the index gives it away.
        repo.git(&["config", "core.trustctime", "false"]);
        date("kept.txt");
        repo.git(&["add", "kept.txt"]);
        repo.write("kept.txt", "diff\n");
        date("kept.txt");
        date(".git/index");

        let saved = repo.checkpoint("").await.unwrap();
        assert_eq!((saved.changed, saved.new), (1, 0));
        let content = repo.git(&["show", &format!("{}:kept.txt", at("local"))]);
        assert_eq!(content, "diff\n");
    }

    #[tokio::test]
    async fn a_checkpoint_can_be_saved_in_the_middle_of_a_merge() {
        let repo = Repo::with_a_commit();
        repo.git(&["checkout", "-q", "-b", "side"]);
        repo.write("edited.txt", "side\n");
        repo.git(&["commit", "-qam", "side"]);
        repo.git(&["checkout", "-q", "main"]);
        repo.write("edited.txt", "main\n");
        repo.git(&["commit", "-qam", "main"]);
        let merge = std::process::Command::new("git")
            .arg("-C")
            .arg(repo.dir.path())
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["merge", "-q", "side"])
            .output()
            .unwrap();
        assert!(!merge.status.success());

        let saved = repo.checkpoint("").await.unwrap();
        assert_eq!((saved.changed, saved.new), (1, 0));
        let content = repo.git(&["show", &format!("{}:edited.txt", at("local"))]);
        assert!(
            content.contains("<<<<<<<") && content.contains("side"),
            "{content}"
        );
    }
}
