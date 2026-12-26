use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;

use crate::ssh::options::HostKeyPolicy;
use crate::ssh::snippets::sh_quote;

const GIT_TIMEOUT_SECS: u64 = 12;

#[derive(Debug, Clone)]
pub enum GitTarget {
    Local {
        dir: String,
    },
    Remote {
        alias: String,
        ssh_target: String,
        config_path: Option<PathBuf>,
        control_path: Option<PathBuf>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitFileBadge {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
    Conflicted,
    /// Directory containing at least one dirty descendant.
    DirDirty,
}

impl GitFileBadge {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
            Self::Untracked => "?",
            Self::Conflicted => "!",
            Self::DirDirty => "•",
        }
    }

    pub fn matches_filter(self, filter: &str) -> bool {
        match filter {
            "" => true,
            "m" | "mod" | "modified" => matches!(self, Self::Modified | Self::DirDirty),
            "a" | "add" | "added" => matches!(self, Self::Added | Self::DirDirty),
            "d" | "del" | "deleted" => matches!(self, Self::Deleted | Self::DirDirty),
            "?" | "u" | "untracked" => matches!(self, Self::Untracked | Self::DirDirty),
            "r" | "ren" | "renamed" => matches!(self, Self::Renamed | Self::DirDirty),
            "!" | "c" | "conflict" => matches!(self, Self::Conflicted | Self::DirDirty),
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitDirtyFile {
    pub rel_path: String,
    pub abs_path: String,
    pub index_status: char,
    pub worktree_status: char,
    pub badge: GitFileBadge,
    pub staged: bool,
    pub added_lines: Option<usize>,
    pub removed_lines: Option<usize>,
    pub sensitive: bool,
}

#[derive(Debug, Clone)]
pub struct GitRadar {
    pub repo_root: String,
    /// Directory the state was read from, relative to `repo_root`.
    dir_in_repo: String,
    /// That directory as the pane names it and as Git does, when a symbolic link makes them differ.
    link: Option<(String, String)>,
    pub repo_name: String,
    pub branch: String,
    pub head_short: String,
    pub ahead: usize,
    pub behind: usize,
    pub worktree_count: usize,
    pub branch_count: usize,
    pub tag_count: usize,
    pub nearest_tag: Option<String>,
    pub dirty_files: Vec<GitDirtyFile>,
    /// Map from absolute file or directory path to its Git status badge.
    pub badges: HashMap<String, GitFileBadge>,
}

impl GitRadar {
    pub fn dirty_count(&self) -> usize {
        self.dirty_files.len()
    }

    /// Compact title badge for `[2] Files` pane header.
    pub fn pane_badge(&self) -> String {
        let mut parts = vec![self.branch.clone()];
        if self.ahead > 0 || self.behind > 0 {
            let mut ab = String::new();
            if self.ahead > 0 {
                ab.push_str(&format!("↑{}", self.ahead));
            }
            if self.behind > 0 {
                ab.push_str(&format!("↓{}", self.behind));
            }
            parts.push(ab);
        }
        if !self.dirty_files.is_empty() {
            parts.push(format!("*{}", self.dirty_files.len()));
        }
        if self.worktree_count > 1 {
            parts.push(format!("wt:{}", self.worktree_count));
        }
        if let Some(tag) = &self.nearest_tag {
            parts.push(tag.clone());
        }
        format!(" [{}]", parts.join(" "))
    }

    /// Remember that the pane calls `dir` the directory this state was read from.
    fn read_from(mut self, dir: &str) -> Self {
        let shown = dir.trim_end_matches('/').to_string();
        let real = join_repo_path(&self.repo_root, &self.dir_in_repo);
        let real = real.trim_end_matches('/').to_string();
        self.link = (!shown.is_empty() && shown != real).then_some((shown, real));
        self
    }

    /// `abs_path`, a path of the pane, as Git knows it: with symbolic links resolved.
    pub fn real_path(&self, abs_path: &str) -> String {
        let norm = abs_path.trim_end_matches('/').to_string();
        if let Some((shown, real)) = &self.link
            && let Some(rest) = norm.strip_prefix(shown)
            && (rest.is_empty() || rest.starts_with('/'))
        {
            return format!("{real}{rest}");
        }
        norm
    }

    /// Like [`Self::real_path`], for a file of this computer chosen in any directory.
    pub fn real_local_path(&self, abs_path: &str) -> String {
        let path = Path::new(abs_path);
        // The file may itself be a link that the repository tracks: only its directory is resolved.
        let real = path.parent().zip(path.file_name()).and_then(|(dir, name)| {
            let real = dir.canonicalize().ok()?.join(name);
            real.starts_with(&self.repo_root).then_some(real)
        });
        match real {
            Some(real) => real.to_string_lossy().into_owned(),
            None => self.real_path(abs_path),
        }
    }

    pub fn badge_for_path(&self, abs_path: &str) -> Option<GitFileBadge> {
        self.badges.get(&self.real_path(abs_path)).copied()
    }

    pub fn rel_path_for(&self, abs_path: &str) -> Option<String> {
        path_under(&self.real_path(abs_path), &self.repo_root)
    }
}

/// Flag common secret/key/env files that AI agents sometimes touch or create accidentally.
pub fn is_sensitive_ai_path(rel_path: &str) -> bool {
    let lower = rel_path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if name == ".env"
        || (name.starts_with(".env.")
            && !name.ends_with(".example")
            && !name.ends_with(".sample")
            && !name.ends_with(".template"))
    {
        return true;
    }
    if name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.starts_with("id_ecdsa")
        || name == "credentials.json"
        || name == "secrets.yml"
        || name == "secrets.yaml"
        || name == "secrets.json"
        || name == ".npmrc"
        || name == ".pypirc"
    {
        return true;
    }
    [".pem", ".key", ".p12", ".pfx", ".jks", ".kdbx"]
        .iter()
        .any(|ext| name.ends_with(ext))
}

fn join_repo_path(repo_root: &str, rel_path: &str) -> String {
    let root = repo_root.trim_end_matches('/');
    let rel = rel_path.trim_start_matches('/');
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

/// Run a shell script locally or over SSH in `target.dir()`, returning stdout.
pub async fn run_shell_in_target(
    target: &GitTarget,
    script: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    match target {
        GitTarget::Local { dir } => {
            if dir.is_empty() || !Path::new(dir).is_dir() {
                return Err(format!("Directory does not exist: {dir}"));
            }
            let mut cmd = Command::new("sh");
            cmd.arg("-c").arg(script).current_dir(dir);
            match timeout(Duration::from_secs(timeout_secs), cmd.output()).await {
                Ok(Ok(out)) if out.status.success() => {
                    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
                }
                Ok(Ok(out)) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    Err(if err.is_empty() {
                        format!("git exited with {}", out.status.code().unwrap_or(-1))
                    } else {
                        err
                    })
                }
                Ok(Err(e)) => Err(format!("Failed to run sh: {e}")),
                Err(_) => Err("Git command timed out".to_string()),
            }
        }
        GitTarget::Remote {
            ssh_target,
            config_path,
            control_path,
            host_key_policy,
            dir,
            ..
        } => {
            let remote_script = format!("cd -- {} 2>/dev/null && ({script})", sh_quote(dir));
            let mut cmd = Command::new("ssh");
            if let Some(cfg) = config_path {
                cmd.arg("-F").arg(cfg);
            }
            cmd.args(crate::ssh::options::NO_FORWARDS);
            cmd.args([
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                host_key_policy.ssh_option_arg(),
                "-o",
                "ConnectTimeout=6",
            ]);
            if let Some(sock) = control_path {
                cmd.arg("-o")
                    .arg("ControlMaster=auto")
                    .arg("-o")
                    .arg(format!("ControlPath={}", sock.display()));
            }
            cmd.arg(ssh_target).arg(remote_script);
            match timeout(Duration::from_secs(timeout_secs), cmd.output()).await {
                Ok(Ok(out)) if out.status.success() => {
                    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
                }
                Ok(Ok(out)) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    Err(if err.is_empty() {
                        format!("remote git exited with {}", out.status.code().unwrap_or(-1))
                    } else {
                        err
                    })
                }
                Ok(Err(e)) => Err(format!("Failed to spawn ssh: {e}")),
                Err(_) => Err("Remote git command timed out".to_string()),
            }
        }
    }
}

/// Run a single git command with safely escaped arguments in `target`.
pub async fn run_git_args(
    target: &GitTarget,
    args: &[&str],
    timeout_secs: u64,
) -> Result<String, String> {
    match target {
        GitTarget::Local { dir } => {
            if dir.is_empty() || !Path::new(dir).is_dir() {
                return Err(format!("Directory does not exist: {dir}"));
            }
            let mut cmd = Command::new("git");
            cmd.arg("-C").arg(dir).args(args);
            match timeout(Duration::from_secs(timeout_secs), cmd.output()).await {
                Ok(Ok(out)) if out.status.success() => {
                    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
                }
                Ok(Ok(out)) => {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    Err(if err.is_empty() {
                        format!("git exited with {}", out.status.code().unwrap_or(-1))
                    } else {
                        err
                    })
                }
                Ok(Err(e)) => Err(format!("Failed to run git: {e}")),
                Err(_) => Err("Git command timed out".to_string()),
            }
        }
        GitTarget::Remote { .. } => {
            let quoted_args = args
                .iter()
                .map(|a| sh_quote(a))
                .collect::<Vec<_>>()
                .join(" ");
            let script = format!("git {quoted_args}");
            run_shell_in_target(target, &script, timeout_secs).await
        }
    }
}

const RADAR_SCRIPT: &str = r#"
root=$(git rev-parse --show-toplevel 2>/dev/null) || exit 1
printf 'ROOT\t%s\n' "$root"
printf 'PREFIX\t%s\n' "$(git rev-parse --show-prefix 2>/dev/null)"
printf 'HEAD\t%s\n' "$(git rev-parse --short HEAD 2>/dev/null || echo unborn)"
printf 'WT_COUNT\t%s\n' "$(git worktree list --porcelain 2>/dev/null | grep -c '^worktree ' || echo 1)"
printf 'BR_COUNT\t%s\n' "$(git branch --list 2>/dev/null | wc -l | tr -d ' ')"
printf 'TAG_COUNT\t%s\n' "$(git tag --list 2>/dev/null | wc -l | tr -d ' ')"
tag=$(git describe --tags --abbrev=0 2>/dev/null || true)
if [ -n "$tag" ]; then
  dist=$(git rev-list --count "${tag}..HEAD" 2>/dev/null || echo 0)
  printf 'TAG\t%s\t%s\n' "$tag" "$dist"
fi
printf -- '---STATUS---\n'
git -c core.quotepath=false status --porcelain=v1 -b -uall 2>/dev/null
printf -- '---NUMSTAT---\n'
git -c core.quotepath=false diff HEAD --numstat 2>/dev/null || git -c core.quotepath=false diff --numstat 2>/dev/null || true
"#;

/// Fetch Git radar (branch, ahead/behind, dirty files with +/- stats, worktree & tag counts)
/// in a single round-trip (local or remote SSH).
pub async fn fetch_git_radar(target: &GitTarget) -> Option<GitRadar> {
    let raw = run_shell_in_target(target, RADAR_SCRIPT, GIT_TIMEOUT_SECS)
        .await
        .ok()?;
    Some(parse_git_radar(&raw)?.read_from(target.dir()))
}

/// Synchronous local-only radar fetch (used by tests and quick local refreshes).
#[cfg(test)]
pub fn fetch_local_git_radar_blocking(dir: &Path) -> Option<GitRadar> {
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(RADAR_SCRIPT)
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    Some(parse_git_radar(&raw)?.read_from(&dir.to_string_lossy()))
}

pub fn parse_git_radar(raw: &str) -> Option<GitRadar> {
    let mut repo_root = String::new();
    let mut dir_in_repo = String::new();
    let mut head_short = String::new();
    let mut worktree_count: usize = 1;
    let mut branch_count: usize = 0;
    let mut tag_count: usize = 0;
    let mut nearest_tag: Option<String> = None;

    enum Section {
        Header,
        Status,
        Numstat,
    }
    let mut section = Section::Header;
    let mut status_lines: Vec<&str> = Vec::new();
    let mut numstats: HashMap<String, (usize, usize)> = HashMap::new();

    for line in raw.lines() {
        if line == "---STATUS---" {
            section = Section::Status;
            continue;
        }
        if line == "---NUMSTAT---" {
            section = Section::Numstat;
            continue;
        }
        match section {
            Section::Header => {
                let mut parts = line.split('\t');
                match parts.next() {
                    Some("ROOT") => repo_root = parts.next().unwrap_or("").trim().to_string(),
                    Some("PREFIX") => dir_in_repo = parts.next().unwrap_or("").to_string(),
                    Some("HEAD") => head_short = parts.next().unwrap_or("").trim().to_string(),
                    Some("WT_COUNT") => {
                        worktree_count = parts
                            .next()
                            .and_then(|s| s.trim().parse().ok())
                            .unwrap_or(1)
                            .max(1);
                    }
                    Some("BR_COUNT") => {
                        branch_count = parts
                            .next()
                            .and_then(|s| s.trim().parse().ok())
                            .unwrap_or(0);
                    }
                    Some("TAG_COUNT") => {
                        tag_count = parts
                            .next()
                            .and_then(|s| s.trim().parse().ok())
                            .unwrap_or(0);
                    }
                    Some("TAG") => {
                        let t = parts.next().unwrap_or("").trim();
                        let dist: usize = parts
                            .next()
                            .and_then(|s| s.trim().parse().ok())
                            .unwrap_or(0);
                        if !t.is_empty() {
                            nearest_tag = Some(if dist > 0 {
                                format!("{t}+{dist}")
                            } else {
                                t.to_string()
                            });
                        }
                    }
                    _ => {}
                }
            }
            Section::Status => {
                if !line.is_empty() {
                    status_lines.push(line);
                }
            }
            Section::Numstat => {
                let mut cols = line.splitn(3, '\t');
                if let (Some(add_s), Some(del_s), Some(path)) =
                    (cols.next(), cols.next(), cols.next())
                    && let (Ok(add), Ok(del)) = (add_s.parse::<usize>(), del_s.parse::<usize>())
                {
                    numstats.insert(path.trim().to_string(), (add, del));
                }
            }
        }
    }

    if repo_root.is_empty() {
        return None;
    }

    let mut branch = if head_short.is_empty() {
        "HEAD".to_string()
    } else {
        format!("@{head_short}")
    };
    let mut ahead = 0usize;
    let mut behind = 0usize;
    let mut dirty_files = Vec::new();
    let mut badges: HashMap<String, GitFileBadge> = HashMap::new();

    for line in status_lines {
        if let Some(hdr) = line.strip_prefix("## ") {
            parse_branch_header(hdr, &head_short, &mut branch, &mut ahead, &mut behind);
            continue;
        }
        if line.len() < 4 {
            continue;
        }
        let mut chars = line.chars();
        let x = chars.next().unwrap_or(' ');
        let y = chars.next().unwrap_or(' ');
        let raw_path = line[3..].trim();
        let rel_path = if let Some((_, dst)) = raw_path.split_once(" -> ") {
            dst.trim().trim_matches('"').to_string()
        } else {
            raw_path.trim_matches('"').to_string()
        };
        if rel_path.is_empty() {
            continue;
        }
        let (badge, staged) = classify_porcelain_xy(x, y);
        let abs_path = join_repo_path(&repo_root, &rel_path);
        let (added_lines, removed_lines) = numstats
            .get(&rel_path)
            .map(|&(a, d)| (Some(a), Some(d)))
            .unwrap_or((None, None));
        let sensitive = is_sensitive_ai_path(&rel_path);

        badges.insert(abs_path.clone(), badge);
        propagate_parent_dir_badges(&repo_root, &rel_path, &mut badges);

        dirty_files.push(GitDirtyFile {
            rel_path,
            abs_path,
            index_status: x,
            worktree_status: y,
            badge,
            staged,
            added_lines,
            removed_lines,
            sensitive,
        });
    }

    let repo_name = repo_root
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or("repo")
        .to_string();

    Some(GitRadar {
        repo_root,
        dir_in_repo,
        link: None,
        repo_name,
        branch,
        head_short,
        ahead,
        behind,
        worktree_count,
        branch_count,
        tag_count,
        nearest_tag,
        dirty_files,
        badges,
    })
}

fn parse_branch_header(
    hdr: &str,
    head_short: &str,
    branch: &mut String,
    ahead: &mut usize,
    behind: &mut usize,
) {
    if let Some(rest) = hdr.strip_prefix("No commits yet on ") {
        *branch = rest.trim().to_string();
        return;
    }
    if hdr.starts_with("HEAD (no branch)") {
        *branch = if head_short.is_empty() {
            "DETACHED".to_string()
        } else {
            format!("@{head_short}")
        };
        return;
    }
    let (name_part, track_part) = match hdr.split_once("...") {
        Some((l, r)) => (l, Some(r)),
        None => (hdr, None),
    };
    *branch = name_part.trim().to_string();

    if let Some(track) = track_part
        && let Some(start) = track.find('[')
        && let Some(end) = track[start + 1..].find(']')
    {
        let bracket = &track[start + 1..start + 1 + end];
        for tok in bracket.split(',') {
            let t = tok.trim();
            if let Some(n) = t.strip_prefix("ahead ") {
                *ahead = n.trim().parse().unwrap_or(0);
            } else if let Some(n) = t.strip_prefix("behind ") {
                *behind = n.trim().parse().unwrap_or(0);
            }
        }
    }
}

fn classify_porcelain_xy(x: char, y: char) -> (GitFileBadge, bool) {
    if matches!((x, y), ('U', _) | (_, 'U') | ('A', 'A') | ('D', 'D')) {
        return (GitFileBadge::Conflicted, false);
    }
    if x == '?' && y == '?' {
        return (GitFileBadge::Untracked, false);
    }
    let staged = x != ' ' && x != '?';
    let badge = if x == 'R' || y == 'R' {
        GitFileBadge::Renamed
    } else if x == 'A' {
        GitFileBadge::Added
    } else if x == 'D' || y == 'D' {
        GitFileBadge::Deleted
    } else {
        GitFileBadge::Modified
    };
    (badge, staged)
}

fn propagate_parent_dir_badges(
    repo_root: &str,
    rel_path: &str,
    badges: &mut HashMap<String, GitFileBadge>,
) {
    let mut cur = rel_path;
    while let Some((parent, _)) = cur.rsplit_once('/') {
        if parent.is_empty() {
            break;
        }
        let abs = join_repo_path(repo_root, parent);
        badges.entry(abs).or_insert(GitFileBadge::DirDirty);
        cur = parent;
    }
}

/// Read a file's content at a given git ref (`HEAD`, tag, branch, commit SHA).
/// Returns `Ok(String::new())` if the file did not exist at that ref (newly added / untracked).
pub async fn read_file_at_ref(
    target: &GitTarget,
    git_ref: &str,
    rel_path: &str,
) -> Result<String, String> {
    let spec = format!("{git_ref}:{rel_path}");
    match run_git_args(target, &["show", &spec], GIT_TIMEOUT_SECS).await {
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
        Err(err) => Err(err),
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
                "if [ -f {p} ]; then head -c {} {p}; fi",
                crate::sftp::diff::MAX_DIFF_BYTES,
                p = sh_quote(abs_path)
            );
            let out = run_shell_in_target(target, &script, GIT_TIMEOUT_SECS).await?;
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
                if p.is_dir() {
                    std::fs::remove_dir_all(p).map_err(|e| e.to_string())
                } else if p.exists() {
                    std::fs::remove_file(p).map_err(|e| e.to_string())
                } else {
                    Ok(())
                }
            }
            GitTarget::Remote { .. } => {
                let script = format!("rm -rf -- {}", sh_quote(abs_path));
                run_shell_in_target(target, &script, GIT_TIMEOUT_SECS)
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitGraphEntry {
    pub graph_prefix: String,
    pub sha: Option<String>,
    pub decorations: String,
    pub subject: String,
    pub rel_date: String,
    pub author: String,
    pub worktree_hint: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBranchInfo {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
    pub sha: String,
    pub upstream: String,
    pub track: String,
    pub ahead_head: usize,
    pub behind_head: usize,
    pub tree_prefix: String,
    pub rel_date: String,
    pub subject: String,
    pub merged_into_head: bool,
    pub worktree_path: Option<String>,
}

/// Convert verbose Git relative dates (`"28 minutes ago"`, `"4 days ago"`) into compact
/// fixed-width friendly labels (`"28m"`, `"4d"`, `"2w"`, `"3mo"`, `"1y"`).
pub fn compact_rel_age(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let mut parts = s.split_whitespace();
    let Some(num) = parts.next() else {
        return s.to_string();
    };
    let Some(unit) = parts.next() else {
        return s.to_string();
    };
    let u = unit.to_ascii_lowercase();
    let suffix = if u.starts_with("sec") {
        "s"
    } else if u.starts_with("min") {
        "m"
    } else if u.starts_with("hour") {
        "h"
    } else if u.starts_with("day") {
        "d"
    } else if u.starts_with("week") {
        "w"
    } else if u.starts_with("month") {
        "mo"
    } else if u.starts_with("year") {
        "y"
    } else {
        return s.to_string();
    };
    format!("{num}{suffix}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitTagInfo {
    pub name: String,
    pub full_ref: String,
    pub is_checkpoint: bool,
    pub sha: String,
    pub date: String,
    pub subject: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitWorktreeInfo {
    pub path: String,
    pub head_short: String,
    pub branch: String,
    pub is_bare: bool,
    pub is_detached: bool,
    pub is_current: bool,
    pub dirty_count: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitRefFileChange {
    pub status: char,
    pub rel_path: String,
    pub added: Option<usize>,
    pub removed: Option<usize>,
    pub sensitive: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitCommitMeta {
    pub sha: String,
    pub author: String,
    pub rel_date: String,
    pub decorations: String,
    pub subject: String,
    pub body: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMiniGraphLine {
    pub graph_prefix: String,
    pub sha: Option<String>,
    pub side: char, // '<' left/HEAD, '>' right/target, '-' boundary merge-base, ' ' connector
    pub decorations: String,
    pub subject: String,
    pub rel_date: String,
}

#[derive(Debug, Clone, Default)]
pub struct GitRefDiffSummary {
    pub label: String,
    pub left_ref: String,
    pub right_ref: String,
    pub files: Vec<GitRefFileChange>,
    pub commit_meta: Option<GitCommitMeta>,
    pub mini_graph: Vec<GitMiniGraphLine>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct GitTowerBundle {
    pub graph: Vec<GitGraphEntry>,
    pub branches: Vec<GitBranchInfo>,
    pub tags: Vec<GitTagInfo>,
    pub worktrees: Vec<GitWorktreeInfo>,
}

fn build_tower_script(all_branches: bool) -> String {
    let graph_scope = if all_branches { "--all" } else { "HEAD" };
    format!(
        r#"
root=$(git rev-parse --show-toplevel 2>/dev/null) || exit 1
printf 'ROOT\t%s\n' "$root"
printf -- '---WORKTREES---\n'
git worktree list --porcelain 2>/dev/null || true
printf -- '---WT_DIRTY---\n'
git worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p' | while IFS= read -r wt; do
  if [ -d "$wt" ]; then
    cnt=$(git -C "$wt" status --porcelain 2>/dev/null | wc -l | tr -d ' ')
    printf '%s\t%s\n' "$wt" "$cnt"
  fi
done
printf -- '---MERGED---\n'
git branch --merged HEAD --format='%(refname:short)' 2>/dev/null || true
printf -- '---BRANCHES---\n'
git for-each-ref --sort=-committerdate --format='%(HEAD)%09%(refname)%09%(refname:short)%09%(objectname:short)%09%(upstream:short)%09%(upstream:trackshort)%09%(committerdate:relative)%09%(contents:subject)' refs/heads refs/remotes 2>/dev/null | head -n 120
printf -- '---BRANCH_DIV---\n'
git for-each-ref --sort=-committerdate --format='%(refname:short)' refs/heads refs/remotes 2>/dev/null | head -n 60 | while IFS= read -r br; do
  case "$br" in */HEAD|"") continue ;; esac
  ab=$(git rev-list --left-right --count "HEAD...$br" 2>/dev/null || true)
  if [ -n "$ab" ]; then
    printf '%s\t%s\n' "$br" "$ab"
  fi
done
printf -- '---BRANCH_TOPO---\n'
git log --all --simplify-by-decoration --decorate=short -n 120 --format='%h%x1f%p%x1f%D' 2>/dev/null || true
printf -- '---CHECKPOINTS---\n'
git for-each-ref --sort=-committerdate --format='%(refname)%09%(refname:lstrip=3)%09%(objectname:short)%09%(committerdate:relative)%09%(contents:subject)' refs/ethyr/checkpoints 2>/dev/null | head -n 40
printf -- '---TAGS---\n'
git for-each-ref --sort=-creatordate --format='%(refname:short)%09%(objectname:short)%09%(creatordate:short)%09%(contents:subject)' refs/tags 2>/dev/null | head -n 80
printf -- '---GRAPH---\n'
git log --graph {graph_scope} --decorate=short --date=relative -n 100 --format='%x1f%h%x1f%D%x1f%s%x1f%cd%x1f%an' 2>/dev/null || true
"#
    )
}

pub async fn fetch_tower_bundle(
    target: &GitTarget,
    all_branches: bool,
) -> Result<GitTowerBundle, String> {
    let script = build_tower_script(all_branches);
    let raw = run_shell_in_target(target, &script, GIT_TIMEOUT_SECS).await?;
    Ok(parse_tower_bundle(&raw))
}

#[cfg(test)]
pub fn fetch_local_tower_bundle_blocking(dir: &Path) -> Option<GitTowerBundle> {
    let script = build_tower_script(true);
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(&script)
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(parse_tower_bundle(&String::from_utf8_lossy(&out.stdout)))
}

pub fn parse_tower_bundle(raw: &str) -> GitTowerBundle {
    enum Sec {
        Header,
        Worktrees,
        WtDirty,
        Merged,
        Branches,
        BranchDiv,
        BranchTopo,
        Checkpoints,
        Tags,
        Graph,
    }
    let mut sec = Sec::Header;
    let mut current_root = String::new();
    let mut wt_lines: Vec<&str> = Vec::new();
    let mut wt_dirty_map: HashMap<String, usize> = HashMap::new();
    let mut merged = std::collections::HashSet::<String>::new();
    let mut branch_lines: Vec<&str> = Vec::new();
    let mut branch_div_map: HashMap<String, (usize, usize)> = HashMap::new();
    let mut topo_lines: Vec<&str> = Vec::new();
    let mut checkpoint_lines: Vec<&str> = Vec::new();
    let mut tag_lines: Vec<&str> = Vec::new();
    let mut graph_lines: Vec<&str> = Vec::new();

    for line in raw.lines() {
        match line {
            "---WORKTREES---" => sec = Sec::Worktrees,
            "---WT_DIRTY---" => sec = Sec::WtDirty,
            "---MERGED---" => sec = Sec::Merged,
            "---BRANCHES---" => sec = Sec::Branches,
            "---BRANCH_DIV---" => sec = Sec::BranchDiv,
            "---BRANCH_TOPO---" => sec = Sec::BranchTopo,
            "---CHECKPOINTS---" => sec = Sec::Checkpoints,
            "---TAGS---" => sec = Sec::Tags,
            "---GRAPH---" => sec = Sec::Graph,
            _ => match sec {
                Sec::Header => {
                    if let Some(r) = line.strip_prefix("ROOT\t") {
                        current_root = r.trim().to_string();
                    }
                }
                Sec::Worktrees => wt_lines.push(line),
                Sec::WtDirty => {
                    if let Some((p, cnt)) = line.rsplit_once('\t')
                        && let Ok(n) = cnt.trim().parse::<usize>()
                    {
                        wt_dirty_map.insert(p.trim().trim_end_matches('/').to_string(), n);
                    }
                }
                Sec::Merged => {
                    let b = line.trim();
                    if !b.is_empty() {
                        merged.insert(b.to_string());
                    }
                }
                Sec::Branches => {
                    if !line.trim().is_empty() {
                        branch_lines.push(line);
                    }
                }
                Sec::BranchDiv => {
                    let cols: Vec<&str> = line.split('\t').collect();
                    if cols.len() >= 3
                        && let (Ok(behind), Ok(ahead)) = (
                            cols[1].trim().parse::<usize>(),
                            cols[2].trim().parse::<usize>(),
                        )
                    {
                        branch_div_map.insert(cols[0].trim().to_string(), (behind, ahead));
                    }
                }
                Sec::BranchTopo => {
                    if !line.trim().is_empty() {
                        topo_lines.push(line);
                    }
                }
                Sec::Checkpoints => {
                    if !line.trim().is_empty() {
                        checkpoint_lines.push(line);
                    }
                }
                Sec::Tags => {
                    if !line.trim().is_empty() {
                        tag_lines.push(line);
                    }
                }
                Sec::Graph => {
                    if !line.is_empty() {
                        graph_lines.push(line);
                    }
                }
            },
        }
    }

    let mut worktrees = parse_worktrees(&wt_lines, &current_root);
    for wt in &mut worktrees {
        let key = wt.path.trim_end_matches('/');
        if let Some(&n) = wt_dirty_map.get(key) {
            wt.dirty_count = Some(n);
        }
    }
    let mut wt_by_branch: HashMap<String, String> = HashMap::new();
    let mut wt_by_sha: HashMap<String, String> = HashMap::new();
    for wt in &worktrees {
        let short_dir = wt
            .path
            .trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or(&wt.path)
            .to_string();
        if !wt.branch.is_empty() && !wt.is_detached && !wt.is_bare {
            wt_by_branch.insert(wt.branch.clone(), wt.path.clone());
        }
        if !wt.head_short.is_empty() && !wt.is_current {
            wt_by_sha.insert(wt.head_short.clone(), short_dir);
        }
    }

    let mut branches = Vec::new();
    for line in branch_lines {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 8 {
            continue;
        }
        let full_ref = cols[1].trim();
        let name = cols[2].trim().to_string();
        if full_ref.ends_with("/HEAD") || name.is_empty() {
            continue;
        }
        let is_current = cols[0].trim() == "*";
        let is_remote = full_ref.starts_with("refs/remotes/");
        let worktree_path = if is_remote {
            None
        } else {
            wt_by_branch.get(&name).cloned()
        };
        let merged_into_head = !is_remote && !is_current && merged.contains(&name);
        let (behind_head, ahead_head) = branch_div_map.get(&name).copied().unwrap_or((0, 0));
        branches.push(GitBranchInfo {
            name,
            is_current,
            is_remote,
            sha: cols[3].trim().to_string(),
            upstream: cols[4].trim().to_string(),
            track: cols[5].trim().to_string(),
            ahead_head,
            behind_head,
            tree_prefix: String::new(),
            rel_date: cols[6].trim().to_string(),
            subject: cols[7].trim().to_string(),
            merged_into_head,
            worktree_path,
        });
    }
    branches = arrange_branches_as_tree(branches, &topo_lines);

    let mut tags = Vec::new();
    for line in checkpoint_lines {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let full_ref = cols[0].trim().to_string();
        let name = cols[1].trim().to_string();
        if full_ref.is_empty() || name.is_empty() {
            continue;
        }
        tags.push(GitTagInfo {
            name,
            full_ref,
            is_checkpoint: true,
            sha: cols[2].trim().to_string(),
            date: cols[3].trim().to_string(),
            subject: cols[4].trim().to_string(),
        });
    }
    for line in tag_lines {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 4 {
            continue;
        }
        let name = cols[0].trim().to_string();
        if name.is_empty() {
            continue;
        }
        tags.push(GitTagInfo {
            full_ref: format!("refs/tags/{name}"),
            name,
            is_checkpoint: false,
            sha: cols[1].trim().to_string(),
            date: cols[2].trim().to_string(),
            subject: cols[3].trim().to_string(),
        });
    }

    let mut graph = Vec::new();
    for line in graph_lines {
        if let Some((prefix, rest)) = line.split_once('\x1f') {
            let parts: Vec<&str> = rest.split('\x1f').collect();
            let sha = parts.first().copied().unwrap_or("").trim().to_string();
            let decorations = parts.get(1).copied().unwrap_or("").trim().to_string();
            let subject = parts.get(2).copied().unwrap_or("").trim().to_string();
            let rel_date = parts.get(3).copied().unwrap_or("").trim().to_string();
            let author = parts.get(4).copied().unwrap_or("").trim().to_string();
            let worktree_hint = wt_by_sha.get(&sha).cloned().or_else(|| {
                // Also match any non-current worktree whose branch appears in decorations
                worktrees.iter().find_map(|wt| {
                    if !wt.is_current
                        && !wt.is_detached
                        && !wt.branch.is_empty()
                        && decorations
                            .split(',')
                            .any(|d| d.trim() == wt.branch.as_str())
                    {
                        Some(
                            wt.path
                                .trim_end_matches('/')
                                .rsplit('/')
                                .next()
                                .unwrap_or(&wt.path)
                                .to_string(),
                        )
                    } else {
                        None
                    }
                })
            });
            graph.push(GitGraphEntry {
                graph_prefix: prefix.to_string(),
                sha: if sha.is_empty() { None } else { Some(sha) },
                decorations,
                subject,
                rel_date,
                author,
                worktree_hint,
            });
        } else {
            graph.push(GitGraphEntry {
                graph_prefix: line.to_string(),
                sha: None,
                decorations: String::new(),
                subject: String::new(),
                rel_date: String::new(),
                author: String::new(),
                worktree_hint: None,
            });
        }
    }

    GitTowerBundle {
        graph,
        branches,
        tags,
        worktrees,
    }
}

fn parse_worktrees(lines: &[&str], current_root: &str) -> Vec<GitWorktreeInfo> {
    let mut out = Vec::new();
    let mut cur_path = String::new();
    let mut cur_head = String::new();
    let mut cur_branch = String::new();
    let mut is_bare = false;
    let mut is_detached = false;

    let flush = |out: &mut Vec<GitWorktreeInfo>,
                 path: &mut String,
                 head: &mut String,
                 branch: &mut String,
                 bare: &mut bool,
                 detached: &mut bool| {
        if path.is_empty() {
            return;
        }
        let norm_cur = current_root.trim_end_matches('/');
        let norm_path = path.trim_end_matches('/');
        let head_short = if head.len() >= 7 {
            head[..7].to_string()
        } else {
            head.clone()
        };
        let label_branch = if *bare {
            "(bare)".to_string()
        } else if *detached || branch.is_empty() {
            format!("@{head_short}")
        } else {
            branch.clone()
        };
        out.push(GitWorktreeInfo {
            path: path.clone(),
            head_short,
            branch: label_branch,
            is_bare: *bare,
            is_detached: *detached,
            is_current: !norm_cur.is_empty() && norm_path == norm_cur,
            dirty_count: None,
        });
        path.clear();
        head.clear();
        branch.clear();
        *bare = false;
        *detached = false;
    };

    for line in lines {
        let t = line.trim();
        if t.is_empty() {
            flush(
                &mut out,
                &mut cur_path,
                &mut cur_head,
                &mut cur_branch,
                &mut is_bare,
                &mut is_detached,
            );
            continue;
        }
        if let Some(p) = t.strip_prefix("worktree ") {
            cur_path = p.trim().to_string();
        } else if let Some(h) = t.strip_prefix("HEAD ") {
            cur_head = h.trim().to_string();
        } else if let Some(b) = t.strip_prefix("branch ") {
            cur_branch = b
                .trim()
                .strip_prefix("refs/heads/")
                .unwrap_or(b.trim())
                .to_string();
        } else if t == "bare" {
            is_bare = true;
        } else if t == "detached" {
            is_detached = true;
        }
    }
    flush(
        &mut out,
        &mut cur_path,
        &mut cur_head,
        &mut cur_branch,
        &mut is_bare,
        &mut is_detached,
    );
    out
}

/// Build a clean parent-child visual tree of local branches using Git's simplified decoration
/// graph (`git log --all --simplify-by-decoration`), then append remote branches neatly below.
fn arrange_branches_as_tree(
    branches: Vec<GitBranchInfo>,
    topo_lines: &[&str],
) -> Vec<GitBranchInfo> {
    let mut locals: Vec<GitBranchInfo> = Vec::new();
    let mut remotes: Vec<GitBranchInfo> = Vec::new();
    for b in branches {
        if b.is_remote {
            remotes.push(b);
        } else {
            locals.push(b);
        }
    }
    if locals.is_empty() {
        return remotes;
    }

    // Parse simplified commit DAG: sha -> parent shas, plus sha -> local branch names on that commit.
    let mut parents_of: HashMap<String, Vec<String>> = HashMap::new();
    let mut branches_at_sha: HashMap<String, Vec<String>> = HashMap::new();
    let local_names: std::collections::HashSet<&str> =
        locals.iter().map(|b| b.name.as_str()).collect();
    for line in topo_lines {
        let parts: Vec<&str> = line.split('\x1f').collect();
        if parts.len() < 3 {
            continue;
        }
        let sha = parts[0].trim().to_string();
        let ps: Vec<String> = parts[1]
            .split_whitespace()
            .map(ToString::to_string)
            .collect();
        parents_of.insert(sha.clone(), ps);
        for tok in parts[2].split(',') {
            let t = tok.trim();
            let name = t.strip_prefix("HEAD -> ").unwrap_or(t).trim();
            if local_names.contains(name) {
                branches_at_sha
                    .entry(sha.clone())
                    .or_default()
                    .push(name.to_string());
            }
        }
    }

    // Choose the root branch: prefer current branch, else first local branch.
    let root_idx = locals.iter().position(|b| b.is_current).unwrap_or(0);
    let root_name = locals[root_idx].name.clone();
    let name_to_idx: HashMap<String, usize> = locals
        .iter()
        .enumerate()
        .map(|(i, b)| (b.name.clone(), i))
        .collect();

    // For every non-root local branch, BFS its ancestors in the simplified DAG to find the closest
    // local branch it was branched from (falling back to root_idx).
    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    for (idx, b) in locals.iter().enumerate() {
        if idx == root_idx {
            continue;
        }
        let mut parent_idx = root_idx;
        let mut visited = std::collections::HashSet::new();
        let mut queue = std::collections::VecDeque::new();
        if let Some(ps) = parents_of.get(&b.sha) {
            for p in ps {
                queue.push_back(p.clone());
            }
        }
        'bfs: while let Some(sha) = queue.pop_front() {
            if !visited.insert(sha.clone()) {
                continue;
            }
            if let Some(at_sha) = branches_at_sha.get(&sha) {
                // Prefer a non-root local branch if found strictly closer than root, else root.
                if let Some(found) = at_sha
                    .iter()
                    .find(|n| *n != &b.name && *n != &root_name)
                    .or_else(|| at_sha.iter().find(|n| *n != &b.name))
                    && let Some(&p_i) = name_to_idx.get(found)
                {
                    parent_idx = p_i;
                    break 'bfs;
                }
            }
            if let Some(ps) = parents_of.get(&sha) {
                for p in ps {
                    queue.push_back(p.clone());
                }
            }
        }
        children.entry(parent_idx).or_default().push(idx);
    }

    // DFS emit tree with crisp Unicode box connectors (`├─ `, `└─ `, `│  `).
    struct TreeEmitter<'a> {
        locals: &'a [GitBranchInfo],
        children: &'a HashMap<usize, Vec<usize>>,
        emitted: Vec<bool>,
        ordered: Vec<GitBranchInfo>,
    }

    impl TreeEmitter<'_> {
        fn emit(&mut self, idx: usize, prefix: &str, is_root: bool, is_last: bool) {
            if self.emitted[idx] {
                return;
            }
            self.emitted[idx] = true;
            let mut item = self.locals[idx].clone();
            item.tree_prefix = if is_root {
                String::new()
            } else if is_last {
                format!("{prefix}└─ ")
            } else {
                format!("{prefix}├─ ")
            };
            self.ordered.push(item);

            if let Some(kids) = self.children.get(&idx) {
                let next_prefix = if is_root {
                    String::new()
                } else if is_last {
                    format!("{prefix}   ")
                } else {
                    format!("{prefix}│  ")
                };
                let valid_kids: Vec<usize> =
                    kids.iter().copied().filter(|&k| !self.emitted[k]).collect();
                for (pos, &kid) in valid_kids.iter().enumerate() {
                    self.emit(kid, &next_prefix, false, pos + 1 == valid_kids.len());
                }
            }
        }
    }

    let mut emitter = TreeEmitter {
        locals: &locals,
        children: &children,
        emitted: vec![false; locals.len()],
        ordered: Vec::with_capacity(locals.len() + remotes.len()),
    };
    emitter.emit(root_idx, "", true, true);
    let mut ordered = emitter.ordered;
    let emitted = emitter.emitted;
    // Catch any cyclic/orphan local branch so none is ever dropped.
    for (idx, item) in locals.into_iter().enumerate() {
        if !emitted[idx] {
            ordered.push(item);
        }
    }
    ordered.extend(remotes);
    ordered
}

fn build_ref_changes_script(left_ref: &str, right_ref: &str, is_single_commit: bool) -> String {
    const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    let extra = if is_single_commit {
        r#"
printf -- '---COMMIT_META---\n'
git show -s --date=relative --format='%h%x1f%an%x1f%cd%x1f%D%x1f%s%n%b' "$right" 2>/dev/null || true
"#
    } else {
        r#"
printf -- '---MINIGRAPH---\n'
if [ "$left" != "4b825dc642cb6eb9a060e54bf8d69288fbee4904" ]; then
  git log --graph --decorate=short --date=relative --left-right --boundary -n 18 --format='%x1f%h%x1f%m%x1f%D%x1f%s%x1f%cd' "$left...$right" 2>/dev/null || true
fi
"#
    };
    format!(
        r#"
left={left}
right={right}
if [ -z "$left" ] || ! git rev-parse --verify --quiet "$left^{{commit}}" >/dev/null 2>&1; then
  left="{EMPTY_TREE}"
fi
printf 'LEFT\t%s\n' "$left"
printf -- '---STAT---\n'
git -c core.quotepath=false diff --name-status "$left" "$right" 2>/dev/null
printf -- '---NUMSTAT---\n'
git -c core.quotepath=false diff --numstat "$left" "$right" 2>/dev/null
{extra}
"#,
        left = sh_quote(left_ref),
        right = sh_quote(right_ref),
    )
}

#[derive(Debug, Clone)]
pub struct RefChangesPayload {
    pub resolved_left: String,
    pub files: Vec<GitRefFileChange>,
    pub commit_meta: Option<GitCommitMeta>,
    pub mini_graph: Vec<GitMiniGraphLine>,
}

/// Fetch changed files (`M`/`A`/`D`/`R` + `+ins/-del`) AND commit details or branch divergence
/// mini-graph in a single round-trip.
pub async fn fetch_ref_changes(
    target: &GitTarget,
    left_ref: &str,
    right_ref: &str,
    is_single_commit: bool,
) -> Result<RefChangesPayload, String> {
    let script = build_ref_changes_script(left_ref, right_ref, is_single_commit);
    let raw = run_shell_in_target(target, &script, GIT_TIMEOUT_SECS).await?;
    Ok(parse_ref_changes_payload(&raw))
}

#[cfg(test)]
pub fn fetch_local_ref_changes_blocking(
    dir: &Path,
    left_ref: &str,
    right_ref: &str,
    is_single_commit: bool,
) -> Option<RefChangesPayload> {
    let script = build_ref_changes_script(left_ref, right_ref, is_single_commit);
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(&script)
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(parse_ref_changes_payload(&String::from_utf8_lossy(
        &out.stdout,
    )))
}

pub fn parse_ref_changes_payload(raw: &str) -> RefChangesPayload {
    enum Sec {
        Head,
        Stat,
        Numstat,
        CommitMeta,
        MiniGraph,
    }
    let mut sec = Sec::Head;
    let mut resolved_left = String::new();
    let mut entries: Vec<(char, String)> = Vec::new();
    let mut numstats: HashMap<String, (usize, usize)> = HashMap::new();
    let mut meta_lines: Vec<&str> = Vec::new();
    let mut mini_lines: Vec<&str> = Vec::new();

    for line in raw.lines() {
        match line {
            "---STAT---" => sec = Sec::Stat,
            "---NUMSTAT---" => sec = Sec::Numstat,
            "---COMMIT_META---" => sec = Sec::CommitMeta,
            "---MINIGRAPH---" => sec = Sec::MiniGraph,
            _ => match sec {
                Sec::Head => {
                    if let Some(l) = line.strip_prefix("LEFT\t") {
                        resolved_left = l.trim().to_string();
                    }
                }
                Sec::Stat => {
                    let cols: Vec<&str> = line.split('\t').collect();
                    if cols.len() >= 2 {
                        let status = cols[0].chars().next().unwrap_or('M');
                        let path = if status == 'R' || status == 'C' {
                            cols.get(2).copied().unwrap_or(cols[1])
                        } else {
                            cols[1]
                        };
                        if !path.is_empty() {
                            entries.push((status, path.trim().to_string()));
                        }
                    }
                }
                Sec::Numstat => {
                    let cols: Vec<&str> = line.split('\t').collect();
                    if cols.len() >= 3
                        && let (Ok(a), Ok(d)) = (cols[0].parse::<usize>(), cols[1].parse::<usize>())
                    {
                        numstats.insert(cols[2].trim().to_string(), (a, d));
                    }
                }
                Sec::CommitMeta => meta_lines.push(line),
                Sec::MiniGraph => {
                    if !line.is_empty() {
                        mini_lines.push(line);
                    }
                }
            },
        }
    }

    let files = entries
        .into_iter()
        .map(|(status, rel_path)| {
            let (added, removed) = numstats
                .get(&rel_path)
                .map(|&(a, d)| (Some(a), Some(d)))
                .unwrap_or((None, None));
            let sensitive = is_sensitive_ai_path(&rel_path);
            GitRefFileChange {
                status,
                rel_path,
                added,
                removed,
                sensitive,
            }
        })
        .collect();

    let commit_meta = meta_lines.first().and_then(|first| {
        let parts: Vec<&str> = first.split('\x1f').collect();
        if parts.len() < 5 {
            return None;
        }
        let body: Vec<String> = meta_lines[1..]
            .iter()
            .map(|l| l.trim_end().to_string())
            .filter(|l| !l.is_empty())
            .collect();
        Some(GitCommitMeta {
            sha: parts[0].trim().to_string(),
            author: parts[1].trim().to_string(),
            rel_date: parts[2].trim().to_string(),
            decorations: parts[3].trim().to_string(),
            subject: parts[4].trim().to_string(),
            body,
        })
    });

    let mut mini_graph = Vec::new();
    for line in mini_lines {
        if let Some((prefix, rest)) = line.split_once('\x1f') {
            let parts: Vec<&str> = rest.split('\x1f').collect();
            let sha = parts.first().copied().unwrap_or("").trim().to_string();
            let side = parts
                .get(1)
                .copied()
                .and_then(|s| s.trim().chars().next())
                .unwrap_or(' ');
            let decorations = parts.get(2).copied().unwrap_or("").trim().to_string();
            let subject = parts.get(3).copied().unwrap_or("").trim().to_string();
            let rel_date = parts.get(4).copied().unwrap_or("").trim().to_string();
            mini_graph.push(GitMiniGraphLine {
                graph_prefix: prefix.to_string(),
                sha: if sha.is_empty() { None } else { Some(sha) },
                side,
                decorations,
                subject,
                rel_date,
            });
        } else {
            mini_graph.push(GitMiniGraphLine {
                graph_prefix: line.to_string(),
                sha: None,
                side: ' ',
                decorations: String::new(),
                subject: String::new(),
                rel_date: String::new(),
            });
        }
    }

    RefChangesPayload {
        resolved_left,
        files,
        commit_meta,
        mini_graph,
    }
}

pub async fn create_branch(
    target: &GitTarget,
    name: &str,
    start_point: Option<&str>,
) -> Result<(), String> {
    let mut args = vec!["checkout", "-b", name];
    if let Some(sp) = start_point
        && !sp.is_empty()
    {
        args.push(sp);
    }
    run_git_args(target, &args, GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn checkout_branch(target: &GitTarget, branch: &str) -> Result<(), String> {
    run_git_args(target, &["checkout", branch], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn delete_branch(target: &GitTarget, branch: &str, force: bool) -> Result<(), String> {
    let flag = if force { "-D" } else { "-d" };
    run_git_args(target, &["branch", flag, branch], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn remove_worktree(target: &GitTarget, wt_path: &str, force: bool) -> Result<(), String> {
    let args: Vec<&str> = if force {
        vec!["worktree", "remove", "--force", wt_path]
    } else {
        vec!["worktree", "remove", wt_path]
    };
    run_git_args(target, &args, GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

/// Create a non-destructive checkpoint snapshot stored under `refs/ethyr/checkpoints/<id>`.
/// Uses `git stash create` (falls back to `HEAD` if working tree is clean) so neither the
/// working tree nor `git stash list` is modified.
pub async fn create_checkpoint(target: &GitTarget, label: &str) -> Result<String, String> {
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
    let cp_name = if slug.is_empty() {
        format!("cp-{ts}")
    } else {
        format!("{ts}-{slug}")
    };
    let full_ref = format!("refs/ethyr/checkpoints/{cp_name}");
    let msg = format!("ethyr checkpoint: {cp_name}");
    let script = format!(
        r#"
sha=$(git stash create {msg} 2>/dev/null)
if [ -z "$sha" ]; then
  sha=$(git rev-parse HEAD 2>/dev/null) || exit 1
fi
git update-ref {full_ref} "$sha"
printf '%s\n' "$sha"
"#,
        msg = sh_quote(&msg),
        full_ref = sh_quote(&full_ref),
    );
    let _ = run_shell_in_target(target, &script, GIT_TIMEOUT_SECS).await?;
    Ok(cp_name)
}

pub async fn delete_checkpoint(target: &GitTarget, full_ref: &str) -> Result<(), String> {
    run_git_args(target, &["update-ref", "-d", full_ref], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn restore_file_from_ref(
    target: &GitTarget,
    git_ref: &str,
    rel_path: &str,
) -> Result<(), String> {
    run_git_args(
        target,
        &["checkout", git_ref, "--", rel_path],
        GIT_TIMEOUT_SECS,
    )
    .await
    .map(|_| ())
}

/// Format relative `@path` references for AI prompts (Claude Code / Antigravity / Cursor style).
pub fn build_ai_at_paths(paths: &[String], base_dir: &str) -> String {
    paths
        .iter()
        .map(|p| {
            let rel = path_under(p, base_dir).unwrap_or_else(|| p.clone());
            format!("@{rel}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn format_token_estimate(bytes: usize) -> String {
    let tokens = (bytes / 4).max(1);
    if tokens >= 1000 {
        format!("~{:.1}k tokens", tokens as f64 / 1000.0)
    } else {
        format!("~{tokens} tokens")
    }
}

/// Build a Markdown AI context bundle for local staged files (skips directories and binary files,
/// caps total output to `max_total_bytes`). Returns `(markdown, included_files, skipped_count)`.
pub fn build_local_ai_context_bundle(
    paths: &[String],
    base_dir: &str,
    max_total_bytes: usize,
) -> (String, usize, usize) {
    let mut out = String::new();
    let mut included = 0usize;
    let mut skipped = 0usize;

    for raw in paths {
        let p = Path::new(raw);
        if !p.is_file() {
            skipped += 1;
            continue;
        }
        let Ok(bytes) = std::fs::read(p) else {
            skipped += 1;
            continue;
        };
        if bytes[..bytes.len().min(8192)].contains(&0) {
            skipped += 1;
            continue;
        }
        if out.len() + bytes.len() > max_total_bytes && included > 0 {
            skipped += 1;
            continue;
        }
        let rel = path_under(raw, base_dir).unwrap_or_else(|| raw.clone());
        let lang = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        let text = String::from_utf8_lossy(&bytes);
        let body = if out.len() + text.len() > max_total_bytes {
            let cap = max_total_bytes.saturating_sub(out.len());
            let mut end = cap.min(text.len());
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}\n... (truncated)", &text[..end])
        } else {
            text.into_owned()
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("### `{rel}`\n```{lang}\n{body}"));
        if !body.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");
        included += 1;
    }

    (out, included, skipped)
}

/// Build a `git diff HEAD` Markdown snippet for the given local staged file paths.
pub fn build_local_git_diff_context(repo_root: &str, paths: &[String]) -> Result<String, String> {
    let root = repo_root.trim_end_matches('/');
    let rels: Vec<String> = paths.iter().filter_map(|p| path_under(p, root)).collect();
    if rels.is_empty() {
        return Err("No staged files belong to the active Git repository".to_string());
    }
    let mut cmd = std::process::Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .args(["diff", "HEAD", "--"])
        .args(&rels);
    let out = cmd.output().map_err(|e| e.to_string())?;
    let diff = String::from_utf8_lossy(&out.stdout).into_owned();
    if diff.trim().is_empty() {
        return Err("No git diff against HEAD for the staged file(s)".to_string());
    }
    Ok(format!("```diff\n{diff}```\n"))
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
            let local = fetch_git_radar(&target).await.unwrap();
            // The script sent to servers, run here by `sh`.
            let raw = run_shell_in_target(&target, RADAR_SCRIPT, 20)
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
*\trefs/heads/main\tmain\t1111111\torigin/main\t=\t2 hours ago\tRelease prep
 \trefs/heads/agent/refactor\tagent/refactor\t2222222\t\t\t5 minutes ago\tAgent UI split
 \trefs/heads/feat/done\tfeat/done\t3333333\t\t\t1 day ago\tMerged feature
---TAGS---
v0.2\t1111111\t2026-12-26\tRelease v0.2
v0.1\t3333333\t2026-12-20\tInitial release
---GRAPH---
* \x1f1111111\x1fHEAD -> main, tag: v0.2\x1fRelease prep\x1f2 hours ago\x1fAlice
|\\
| * \x1f2222222\x1fagent/refactor\x1fAgent UI split\x1f5 minutes ago\x1fBot
|/
* \x1f3333333\x1ftag: v0.1, feat/done\x1fInitial release\x1f1 day ago\x1fAlice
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

        assert_eq!(bundle.graph.len(), 5);
        assert_eq!(bundle.graph[0].sha.as_deref(), Some("1111111"));
        assert_eq!(bundle.graph[1].sha, None);
        assert_eq!(
            bundle.graph[2].worktree_hint.as_deref(),
            Some("app-wt-agent")
        );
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
        let payload = parse_ref_changes_payload(raw);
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
*\trefs/heads/develop\tdevelop\taaa1111\t\t\t10 minutes ago\tMain dev
 \trefs/heads/agent/ui\tagent/ui\tbbb2222\t\t\t5 minutes ago\tUI work
 \trefs/heads/agent/ui-tests\tagent/ui-tests\tccc3333\t\t\t2 minutes ago\tUI tests
---BRANCH_DIV---
develop\t0\t0
agent/ui\t0\t2
agent/ui-tests\t0\t3
---BRANCH_TOPO---
ccc3333\x1fbbb2222\x1fagent/ui-tests
bbb2222\x1faaa1111\x1fagent/ui
aaa1111\x1f\x1fHEAD -> develop
";
        let bundle = parse_tower_bundle(sample);
        assert_eq!(bundle.branches.len(), 3);
        assert_eq!(bundle.branches[0].name, "develop");
        assert_eq!(bundle.branches[0].tree_prefix, "");
        assert_eq!(bundle.branches[1].name, "agent/ui");
        assert_eq!(bundle.branches[1].tree_prefix, "└─ ");
        assert_eq!(bundle.branches[1].ahead_head, 2);
        assert_eq!(bundle.branches[2].name, "agent/ui-tests");
        assert_eq!(bundle.branches[2].tree_prefix, "   └─ ");
        assert_eq!(bundle.branches[2].ahead_head, 3);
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
refs/ethyr/checkpoints/20261226-pre-agent\t20261226-pre-agent\t9999999\t3 minutes ago\tethyr checkpoint: pre-agent
---TAGS---
v0.2\t1111111\t2026-12-26\tRelease v0.2
";
        let bundle = parse_tower_bundle(sample);
        assert_eq!(bundle.worktrees[0].dirty_count, Some(0));
        assert_eq!(bundle.worktrees[1].dirty_count, Some(4));
        assert_eq!(bundle.tags.len(), 2);
        assert!(bundle.tags[0].is_checkpoint);
        assert_eq!(bundle.tags[0].name, "20261226-pre-agent");
        assert!(!bundle.tags[1].is_checkpoint);
        assert_eq!(bundle.tags[1].name, "v0.2");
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
}
