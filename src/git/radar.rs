use super::*;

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

#[derive(Debug, Clone, Default)]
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
    /// Commands the repository would run and nobody accepted yet. The changes are then unknown.
    pub untrusted_commands: Vec<String>,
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
        if !self.untrusted_commands.is_empty() {
            parts.push("⚠ untrusted".to_string());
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
    pub(super) fn read_from(mut self, dir: &str) -> Self {
        let shown = normalize_git_path(dir);
        let real = normalize_git_path(&join_repo_path(&self.repo_root, &self.dir_in_repo));
        self.link = (!shown.is_empty() && shown != real).then_some((shown, real));
        self
    }

    /// `abs_path`, a path of the pane, as Git knows it: with symbolic links resolved.
    pub fn real_path(&self, abs_path: &str) -> String {
        let norm = normalize_git_path(abs_path);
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

/// `trusted`: compare files even if that runs commands the repository defines.
///
/// Submodules have a configuration of their own, so only their commit is compared.
pub(super) fn radar_script(trusted: bool) -> String {
    let trusted = if trusted { "1" } else { "" };
    format!("trusted={trusted}\n{}{RADAR_SCRIPT}", repo_commands_fn())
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
commands=
[ -n "$trusted" ] || commands=$(repo_commands "$root")
if [ -n "$commands" ]; then
  printf '%s\n' "$commands" | while IFS= read -r line; do printf 'EXEC\t%s\n' "$line"; done
  printf -- '---STATUS---\n## %s\n' "$(git symbolic-ref --short -q HEAD || echo 'HEAD (no branch)')"
  exit 0
fi
printf -- '---STATUS---\n'
git -c core.quotepath=false status --porcelain=v1 -b -unormal --ignore-submodules=dirty 2>/dev/null
printf -- '---NUMSTAT---\n'
git -c core.quotepath=false diff --no-ext-diff --ignore-submodules=dirty HEAD --numstat 2>/dev/null || git -c core.quotepath=false diff --no-ext-diff --ignore-submodules=dirty --numstat 2>/dev/null || true
"#;

const STATUS_ARGS: &[&str] = &[
    "-c",
    "core.quotepath=false",
    "status",
    "--porcelain=v1",
    "-b",
    "-unormal",
    "--ignore-submodules=dirty",
];
const NUMSTAT_ARGS: &[&str] = &[
    "-c",
    "core.quotepath=false",
    "diff",
    "--no-ext-diff",
    "--ignore-submodules=dirty",
    "--numstat",
];
const NUMSTAT_HEAD_ARGS: &[&str] = &[
    "-c",
    "core.quotepath=false",
    "diff",
    "--no-ext-diff",
    "--ignore-submodules=dirty",
    "HEAD",
    "--numstat",
];

async fn fetch_local_git_radar_raw(dir: &Path, trusted: bool) -> Option<String> {
    let root = run_local_git_opt(dir, &["rev-parse", "--show-toplevel"])
        .await?
        .trim()
        .to_string();
    if root.is_empty() {
        return None;
    }
    let head = run_local_git_opt(dir, &["rev-parse", "--short", "HEAD"])
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unborn".to_string());
    let prefix = run_local_git_opt(dir, &["rev-parse", "--show-prefix"])
        .await
        .unwrap_or_default();
    let prefix = prefix.trim_end_matches(['\r', '\n']);
    let wt_count = run_local_git_opt(dir, &["worktree", "list", "--porcelain"])
        .await
        .map(|s| s.lines().filter(|l| l.starts_with("worktree ")).count())
        .unwrap_or(1)
        .max(1);
    let br_count = run_local_git_opt(dir, &["branch", "--list"])
        .await
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    let tag_count = run_local_git_opt(dir, &["tag", "--list"])
        .await
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);

    let mut out = format!(
        "ROOT\t{root}\nPREFIX\t{prefix}\nHEAD\t{head}\nWT_COUNT\t{wt_count}\nBR_COUNT\t{br_count}\nTAG_COUNT\t{tag_count}\n"
    );
    if let Some(tag) = run_local_git_opt(dir, &["describe", "--tags", "--abbrev=0"])
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let range = format!("{tag}..HEAD");
        let dist = run_local_git_opt(dir, &["rev-list", "--count", &range])
            .await
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "0".to_string());
        out.push_str(&format!("TAG\t{tag}\t{dist}\n"));
    }
    if !trusted {
        let commands = repo_commands(Path::new(&root)).await;
        if !commands.is_empty() {
            for line in commands.lines() {
                out.push_str(&format!("EXEC\t{line}\n"));
            }
            let branch = run_local_git_opt(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
                .await
                .unwrap_or_else(|| "HEAD (no branch)".to_string());
            out.push_str(&format!("---STATUS---\n## {}\n", branch.trim()));
            return Some(out);
        }
    }
    out.push_str("---STATUS---\n");
    if let Some(status) = run_local_git_opt(dir, STATUS_ARGS).await {
        out.push_str(&status);
        if !status.ends_with('\n') && !status.is_empty() {
            out.push('\n');
        }
    }
    out.push_str("---NUMSTAT---\n");
    let numstat = match run_local_git_opt(dir, NUMSTAT_HEAD_ARGS).await {
        Some(s) => Some(s),
        None => run_local_git_opt(dir, NUMSTAT_ARGS).await,
    };
    if let Some(ns) = numstat {
        out.push_str(&ns);
    }
    Some(out)
}

/// Fetch Git radar (branch, ahead/behind, dirty files with +/- stats, worktree & tag counts)
/// in a single round-trip on SSH or direct git calls locally.
///
/// A repository that defines commands `trusted` does not cover is described without its changes:
/// finding those would run the commands. See [`GitRadar::untrusted_commands`].
pub async fn fetch_git_radar(target: &GitTarget, trusted: &TrustedRepos) -> Option<GitRadar> {
    let read = |raw: &str| Some(parse_git_radar(raw)?.read_from(target.dir()));
    let radar = read(&fetch_radar_raw(target, false).await?)?;
    if radar.untrusted_commands.is_empty()
        || !trusted.covers(
            &target.trust_key(&radar.repo_root),
            &radar.untrusted_commands,
        )
    {
        return Some(radar);
    }
    read(&fetch_radar_raw(target, true).await?)
}

pub(super) async fn fetch_radar_raw(target: &GitTarget, trusted: bool) -> Option<String> {
    match target {
        GitTarget::Local { dir } => fetch_local_git_radar_raw(Path::new(dir), trusted).await,
        GitTarget::Remote { .. } => run_shell_in_target(
            target,
            GitMode::ReadOnly,
            &radar_script(trusted),
            GIT_TIMEOUT_SECS,
        )
        .await
        .ok(),
    }
}

/// Synchronous local-only radar fetch (used by tests and quick local refreshes).
#[cfg(test)]
pub fn fetch_local_git_radar_blocking(dir: &Path) -> Option<GitRadar> {
    let root = run_local_git_blocking_opt(dir, &["rev-parse", "--show-toplevel"])?
        .trim()
        .to_string();
    if root.is_empty() {
        return None;
    }
    let head = run_local_git_blocking_opt(dir, &["rev-parse", "--short", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unborn".to_string());
    let prefix =
        run_local_git_blocking_opt(dir, &["rev-parse", "--show-prefix"]).unwrap_or_default();
    let prefix = prefix.trim_end_matches(['\r', '\n']);
    let wt_count = run_local_git_blocking_opt(dir, &["worktree", "list", "--porcelain"])
        .map(|s| s.lines().filter(|l| l.starts_with("worktree ")).count())
        .unwrap_or(1)
        .max(1);
    let br_count = run_local_git_blocking_opt(dir, &["branch", "--list"])
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    let tag_count = run_local_git_blocking_opt(dir, &["tag", "--list"])
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
        .unwrap_or(0);
    let mut out = format!(
        "ROOT\t{root}\nPREFIX\t{prefix}\nHEAD\t{head}\nWT_COUNT\t{wt_count}\nBR_COUNT\t{br_count}\nTAG_COUNT\t{tag_count}\n"
    );
    if let Some(tag) = run_local_git_blocking_opt(dir, &["describe", "--tags", "--abbrev=0"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        let range = format!("{tag}..HEAD");
        let dist = run_local_git_blocking_opt(dir, &["rev-list", "--count", &range])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "0".to_string());
        out.push_str(&format!("TAG\t{tag}\t{dist}\n"));
    }
    out.push_str("---STATUS---\n");
    if let Some(status) = run_local_git_blocking_opt(dir, STATUS_ARGS) {
        out.push_str(&status);
        if !status.ends_with('\n') && !status.is_empty() {
            out.push('\n');
        }
    }
    out.push_str("---NUMSTAT---\n");
    let numstat = run_local_git_blocking_opt(dir, NUMSTAT_HEAD_ARGS)
        .or_else(|| run_local_git_blocking_opt(dir, NUMSTAT_ARGS));
    if let Some(ns) = numstat {
        out.push_str(&ns);
    }
    Some(parse_git_radar(&out)?.read_from(&dir.to_string_lossy()))
}

pub fn parse_git_radar(raw: &str) -> Option<GitRadar> {
    let mut repo_root = String::new();
    let mut dir_in_repo = String::new();
    let mut head_short = String::new();
    let mut worktree_count: usize = 1;
    let mut branch_count: usize = 0;
    let mut tag_count: usize = 0;
    let mut nearest_tag: Option<String> = None;
    let mut untrusted_commands = Vec::new();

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
                if let Some(command) = line.strip_prefix("EXEC\t") {
                    untrusted_commands.extend(parse_repo_command(command));
                    continue;
                }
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
        let mut chars = line.chars();
        let Some(x) = chars.next() else {
            continue;
        };
        let Some(y) = chars.next() else {
            continue;
        };
        let Some(_sep) = chars.next() else {
            continue;
        };
        let raw_path = chars.as_str().trim();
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

    let repo_root = normalize_git_path(&repo_root);
    let repo_name = repo_root.rsplit('/').next().unwrap_or("repo").to_string();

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
        untrusted_commands,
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
