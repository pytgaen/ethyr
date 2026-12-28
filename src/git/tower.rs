use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitGraphEntry {
    pub sha: String,
    pub lanes: LaneRow,
    pub is_merge: bool,
    pub decorations: String,
    pub subject: String,
    pub rel_date: String,
    pub author: String,
    pub worktree_hint: Option<String>,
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
    /// The commit it names, or the one a checkpoint was made on.
    pub commit: String,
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

/// A commit of a comparison.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitMiniGraphLine {
    pub lanes: LaneRow,
    pub sha: String,
    /// Where both sides separated.
    pub is_merge_base: bool,
    pub decorations: String,
    pub subject: String,
    pub rel_date: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompareKind {
    /// A single commit with the one before.
    #[default]
    Commit,
    /// Two versions with each other.
    Versions,
    /// What the right side did since it left the left one.
    SinceFork,
}

/// What the bottom of the Git window compares.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RefComparison {
    pub left: String,
    pub right: String,
    pub label: String,
    pub kind: CompareKind,
}

#[derive(Debug, Clone, Default)]
pub struct GitRefDiffSummary {
    pub label: String,
    pub kind: CompareKind,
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
    /// Whether the graph goes on after the commits that were read.
    pub has_older: bool,
    pub branches: Vec<GitBranchInfo>,
    /// `None` without any remote branch, `Some(None)` with several remotes.
    pub remote_name: Option<Option<String>>,
    pub tags: Vec<GitTagInfo>,
    pub worktrees: Vec<GitWorktreeInfo>,
    log: CommitLog,
}

/// What the lanes of the graph are computed from.
#[derive(Debug, Clone, Default)]
struct CommitLog {
    commits: Vec<LogCommit>,
    tips: Vec<BranchTip>,
    default_branch: Option<String>,
}

impl CommitLog {
    /// Adds what the graph tells: subjects, and commits older than the history that was read.
    /// `false` when there are newer ones: the repository has changed.
    fn learn(&mut self, lines: &[GraphLine]) -> bool {
        let mut known: HashMap<&str, &mut String> = HashMap::new();
        let mut unknown = Vec::new();
        for commit in &mut self.commits {
            known.insert(&commit.sha, &mut commit.subject);
        }
        for line in lines {
            match known.get_mut(line.sha) {
                Some(subject) => **subject = line.subject.to_string(),
                None => unknown.push(line.commit()),
            }
        }
        let is_known = |sha: &String| known.contains_key(sha.as_str());
        let only_older = !unknown.iter().any(|new| new.parents.iter().any(is_known));
        self.commits.extend(unknown);
        only_older
    }

    fn history(&self) -> History {
        History::new(&self.commits, &self.tips, self.default_branch.as_deref())
    }
}

/// Both may be abbreviated, and not to the same length.
pub fn same_commit(a: &str, b: &str) -> bool {
    !a.is_empty() && !b.is_empty() && (a.starts_with(b) || b.starts_with(a))
}

impl GitTowerBundle {
    /// Shows what [`fetch_more_commits`] read. `false` when the repository has changed: branches
    /// have to be read again too.
    pub fn show_more(&mut self, raw: &str, asked: &MoreCommits) -> bool {
        let lines: Vec<GraphLine> = raw.lines().filter_map(GraphLine::parse).collect();
        if lines.is_empty() || !self.log.learn(&lines) {
            return false;
        }
        self.draw_graph(&lines);
        // Reading stops at the wanted commit, which is seldom the last one.
        self.has_older = lines.len() == asked.count
            || (asked.until.as_ref())
                .is_some_and(|until| lines.last().is_some_and(|l| same_commit(l.sha, until)));
        true
    }

    fn draw_graph(&mut self, lines: &[GraphLine]) {
        let lanes = self.log.history().draw(lines.iter().map(|line| line.sha));
        self.graph = lines
            .iter()
            .zip(lanes)
            .map(|(line, lanes)| line.entry(lanes, &self.worktrees))
            .collect();
        self.color_branches();
    }

    /// Branches have the same colour in their tab and in the graph.
    fn color_branches(&mut self) {
        let rows: HashMap<&str, &LaneRow> = self
            .graph
            .iter()
            .map(|entry| (entry.sha.as_str(), &entry.lanes))
            .collect();
        for branch in &mut self.branches {
            if let Some(lane) = rows.get(branch.sha.as_str())
                && lane.branch.as_ref() == Some(&branch.name)
            {
                branch.color = lane.color;
            }
        }
    }
}

/// A longer graph. It is read again from the start: its order depends on what was committed
/// meanwhile, so that nothing tells where to go on from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MoreCommits {
    pub all_branches: bool,
    pub count: usize,
    /// Stop at this commit.
    pub until: Option<String>,
}

/// The commits the graph starts with, and those that tell where branches come from.
pub const GRAPH_COMMITS: usize = 100;
pub const MAX_GRAPH_COMMITS: usize = 100_000;
/// Enough for most branches. Older ones take a second, longer read.
const TOPOLOGY_COMMITS: usize = 3000;
const LONG_TOPOLOGY_COMMITS: usize = 50_000;
const TOPOLOGY_SECTION: &str = "---TOPOLOGY---\n";
const AFTER_TOPOLOGY: &str = "---CHECKPOINTS---\n";
const GRAPH_FORMAT: &str = "--format=%h%x1f%p%x1f%D%x1f%s%x1f%cd%x1f%an";
/// Stashes and checkpoints are left out: each one is made of several commits.
const EVERY_BRANCH: [&str; 4] = [
    "--exclude=refs/stash",
    "--exclude=refs/ethyr/*",
    "--exclude=refs/notes/*",
    "--all",
];
const CHECKPOINT_FORMAT: &str = "--format=%(refname)%09%(refname:lstrip=3)%09%(objectname:short)%09%(committerdate:relative)%09%(parent)%09%(contents:subject)";
const TAG_FORMAT: &str = "--format=%(refname:short)%09%(objectname:short)%09%(creatordate:short)%09%(*objectname:short)%09%(contents:subject)";

fn graph_args(all_branches: bool, count: usize) -> Vec<String> {
    let mut args = vec!["log", "--topo-order"];
    if all_branches {
        args.extend(EVERY_BRANCH);
    } else {
        args.push("HEAD");
    }
    args.extend(["--decorate=short", "--date=relative", GRAPH_FORMAT]);
    let mut args: Vec<String> = args.into_iter().map(ToString::to_string).collect();
    args.extend([format!("--max-count={count}"), "--".to_string()]);
    args
}

fn topology_args(count: usize) -> Vec<String> {
    let mut args = vec!["log", "--topo-order"];
    args.extend(EVERY_BRANCH);
    args.push("--format=%h %p");
    let mut args: Vec<String> = args.into_iter().map(ToString::to_string).collect();
    args.extend([format!("--max-count={count}"), "--".to_string()]);
    args
}

fn git_command_line(args: &[String]) -> String {
    let args: Vec<String> = args.iter().map(|arg| sh_quote(arg)).collect();
    format!("git {}", args.join(" "))
}

pub(super) fn build_more_commits_script(asked: &MoreCommits) -> String {
    let log = git_command_line(&graph_args(asked.all_branches, asked.count));
    match &asked.until {
        None => log,
        Some(until) => format!(
            "until=$(git rev-parse --short --verify {}) || exit 1\n{log} | sed \"/^$until/q\"",
            sh_quote(&format!("{until}^{{commit}}"))
        ),
    }
}

/// For [`GitTowerBundle::show_more`].
pub async fn fetch_more_commits(target: &GitTarget, asked: &MoreCommits) -> Result<String, String> {
    const MAX_BYTES: usize = 32 * 1024 * 1024;
    if let Some(until) = &asked.until {
        validate_git_ref(until)?;
    }
    if target.is_remote() {
        let script = build_more_commits_script(asked);
        return run_shell_in_target_capped(
            target,
            GitMode::ReadOnly,
            &script,
            GIT_TIMEOUT_SECS,
            MAX_BYTES,
        )
        .await;
    }
    let run = async |args: &[&str]| {
        run_git_args_capped(target, GitMode::ReadOnly, args, GIT_TIMEOUT_SECS, MAX_BYTES).await
    };
    let args = graph_args(asked.all_branches, asked.count);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let Some(until) = &asked.until else {
        return run(&args).await;
    };
    let until = format!("{until}^{{commit}}");
    let until = run(&["rev-parse", "--short", "--verify", &until]).await?;
    let mut raw = run(&args).await?;
    let line = raw
        .split_inclusive('\n')
        .scan(0, |end, line| {
            *end += line.len();
            Some((*end, line))
        })
        .find(|(_, line)| line.starts_with(until.trim()));
    if let Some((end, _)) = line {
        raw.truncate(end);
    }
    Ok(raw)
}

pub(super) fn build_tower_script(all_branches: bool, commits: usize, topology: usize) -> String {
    let graph = git_command_line(&graph_args(all_branches, commits));
    let topology = git_command_line(&topology_args(topology));
    let repo_commands_fn = repo_commands_fn();
    format!(
        r#"{repo_commands_fn}
root=$(git rev-parse --show-toplevel 2>/dev/null) || exit 1
printf 'ROOT\t%s\n' "$root"
root_commands=$(repo_commands "$root")
printf -- '---WORKTREES---\n'
git worktree list --porcelain 2>/dev/null || true
printf -- '---WT_DIRTY---\n'
git worktree list --porcelain 2>/dev/null | sed -n 's/^worktree //p' | while IFS= read -r wt; do
  # The path comes from the repository and may be another one, with commands nobody accepted.
  if [ -d "$wt" ] && [ "$(repo_commands "$wt")" = "$root_commands" ]; then
    cnt=$(git -C "$wt" status --porcelain --ignore-submodules=dirty 2>/dev/null | wc -l | tr -d ' ')
    printf '%s\t%s\n' "$wt" "$cnt"
  fi
done
printf -- '---MERGED---\n'
git branch --merged HEAD --format='%(refname:short)' 2>/dev/null || true
printf -- '---BRANCHES---\n'
git for-each-ref --sort=-committerdate '{BRANCH_FORMAT}' refs/heads refs/remotes 2>/dev/null | head -n 120
printf -- '---TOPOLOGY---\n'
{topology} 2>/dev/null || true
printf -- '---CHECKPOINTS---\n'
git for-each-ref --sort=-committerdate '{CHECKPOINT_FORMAT}' refs/ethyr/checkpoints 2>/dev/null | head -n 40
printf -- '---TAGS---\n'
git for-each-ref --sort=-creatordate '{TAG_FORMAT}' refs/tags 2>/dev/null | head -n 80
printf -- '---GRAPH---\n'
{graph} 2>/dev/null || true
"#
    )
}

async fn fetch_local_tower_bundle_raw(
    dir: &Path,
    all_branches: bool,
    commits: usize,
    topology: usize,
) -> Result<String, String> {
    let root = run_local_git_opt(dir, &["rev-parse", "--show-toplevel"])
        .await
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("Not a Git repository: {}", dir.display()))?;

    let mut out = format!("ROOT\t{root}\n---WORKTREES---\n");
    let wt_porcelain = run_local_git_opt(dir, &["worktree", "list", "--porcelain"])
        .await
        .unwrap_or_default();
    out.push_str(&wt_porcelain);
    if !wt_porcelain.ends_with('\n') && !wt_porcelain.is_empty() {
        out.push('\n');
    }

    let root_commands = repo_commands(Path::new(&root)).await;
    out.push_str("---WT_DIRTY---\n");
    for line in wt_porcelain.lines() {
        if let Some(wt) = line.strip_prefix("worktree ") {
            let wt_path = Path::new(wt.trim());
            // The path comes from the repository and may be another one, with commands nobody
            // accepted.
            if wt_path.is_dir() && repo_commands(wt_path).await == root_commands {
                let cnt = run_local_git_opt(
                    wt_path,
                    &["status", "--porcelain", "--ignore-submodules=dirty"],
                )
                .await
                .map(|s| s.lines().filter(|l| !l.is_empty()).count())
                .unwrap_or(0);
                out.push_str(&format!("{}\t{cnt}\n", wt.trim()));
            }
        }
    }

    out.push_str("---MERGED---\n");
    if let Some(merged) = run_local_git_opt(
        dir,
        &["branch", "--merged", "HEAD", "--format=%(refname:short)"],
    )
    .await
    {
        out.push_str(&merged);
        if !merged.ends_with('\n') && !merged.is_empty() {
            out.push('\n');
        }
    }

    out.push_str("---BRANCHES---\n");
    if let Some(branches) = run_local_git_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            BRANCH_FORMAT,
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await
    {
        for line in branches.lines().take(120) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("---TOPOLOGY---\n");
    let topology = topology_args(topology);
    let topology: Vec<&str> = topology.iter().map(String::as_str).collect();
    if let Some(topology) = run_local_git_opt(dir, &topology).await {
        out.push_str(&topology);
        out.push('\n');
    }
    out.push_str("---CHECKPOINTS---\n");
    if let Some(cps) = run_local_git_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            CHECKPOINT_FORMAT,
            "refs/ethyr/checkpoints",
        ],
    )
    .await
    {
        for line in cps.lines().take(40) {
            out.push_str(line);
            out.push('\n');
        }
    }

    out.push_str("---TAGS---\n");
    if let Some(tags) = run_local_git_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-creatordate",
            TAG_FORMAT,
            "refs/tags",
        ],
    )
    .await
    {
        for line in tags.lines().take(80) {
            out.push_str(line);
            out.push('\n');
        }
    }

    out.push_str("---GRAPH---\n");
    let graph_args = graph_args(all_branches, commits);
    let graph_args: Vec<&str> = graph_args.iter().map(String::as_str).collect();
    if let Some(graph) = run_local_git_opt(dir, &graph_args).await {
        out.push_str(&graph);
    }

    Ok(out)
}

/// `commits` is how many the graph starts with.
pub async fn fetch_tower_bundle(
    target: &GitTarget,
    all_branches: bool,
    commits: usize,
) -> Result<GitTowerBundle, String> {
    fetch_bundle_with(target, all_branches, commits, TOPOLOGY_COMMITS).await
}

pub(super) async fn fetch_bundle_with(
    target: &GitTarget,
    all_branches: bool,
    commits: usize,
    topology: usize,
) -> Result<GitTowerBundle, String> {
    let mut raw = match target {
        GitTarget::Local { dir } => {
            fetch_local_tower_bundle_raw(Path::new(dir), all_branches, commits, topology).await?
        }
        GitTarget::Remote { .. } => {
            let script = build_tower_script(all_branches, commits, topology);
            run_shell_in_target(target, GitMode::ReadOnly, &script, GIT_TIMEOUT_SECS).await?
        }
    };
    let mut bundle = parse_tower_bundle(&raw);
    let is_unclear = |branch: &GitBranchInfo| {
        branch.remote == RemoteState::DiffersSomehow
            || (branch.parent.is_some() && branch.apart.is_none())
    };
    if bundle.log.commits.len() >= topology && bundle.branches.iter().any(is_unclear) {
        // One longer read says everything, where each branch would take a walk through history.
        const MAX_BYTES: usize = 8 * 1024 * 1024;
        let args = topology_args(LONG_TOPOLOGY_COMMITS);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let longer = run_git_args_capped(
            target,
            GitMode::ReadOnly,
            &args,
            GIT_TIMEOUT_SECS,
            MAX_BYTES,
        )
        .await;
        if let Ok(longer) = longer
            && let Some(start) = raw.find(TOPOLOGY_SECTION)
            && let Some(end) = raw.find(AFTER_TOPOLOGY)
        {
            raw.replace_range(start + TOPOLOGY_SECTION.len()..end, &longer);
            bundle = parse_tower_bundle(&raw);
        }
    }
    bundle.has_older = bundle.graph.len() == commits;
    Ok(bundle)
}

#[cfg(test)]
fn block_on<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(work)
}

#[cfg(test)]
pub fn fetch_local_tower_bundle_blocking(dir: &Path) -> Option<GitTowerBundle> {
    let dir = dir.to_string_lossy().into_owned();
    block_on(fetch_tower_bundle(
        &GitTarget::Local { dir },
        true,
        GRAPH_COMMITS,
    ))
    .ok()
}

pub fn parse_tower_bundle(raw: &str) -> GitTowerBundle {
    enum Sec {
        Header,
        Worktrees,
        WtDirty,
        Merged,
        Branches,
        Topology,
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
            "---TOPOLOGY---" => sec = Sec::Topology,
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
                Sec::Topology => {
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
    let wt_by_branch: HashMap<String, String> = worktrees
        .iter()
        .filter(|wt| !wt.branch.is_empty() && !wt.is_detached && !wt.is_bare)
        .map(|wt| (wt.branch.clone(), wt.path.clone()))
        .collect();

    let graph_lines: Vec<GraphLine> = graph_lines
        .into_iter()
        .filter_map(GraphLine::parse)
        .collect();
    let (refs, default_branch) = parse_branch_refs(&branch_lines);
    // Two branches on the same commit: it belongs to the published one. The current branch does not
    // matter, or the tree would change with it.
    let mut tips: Vec<BranchTip> = refs.iter().map(|branch| branch.tip.clone()).collect();
    let published = |tip: &BranchTip| {
        refs.iter()
            .any(|other| other.tip.is_remote && other.tip.short_name() == tip.name)
    };
    tips.sort_by_cached_key(|tip| (!published(tip), tip.name.clone()));
    let mut log = CommitLog {
        commits: topo_lines
            .iter()
            .filter_map(|line| {
                let mut shas = line.split_whitespace().map(ToString::to_string);
                Some(LogCommit {
                    sha: shas.next()?,
                    parents: shas.collect(),
                    subject: String::new(),
                })
            })
            .collect(),
        tips,
        default_branch: default_branch.map(ToString::to_string),
    };
    log.learn(&graph_lines);
    let history = log.history();
    let mut branches = describe_branches(&refs, &history, &merged, &wt_by_branch);
    arrange_as_tree(&mut branches);
    let mut remotes: Vec<&str> = refs
        .iter()
        .filter(|branch| branch.tip.is_remote)
        .filter_map(|branch| Some(branch.tip.name.split_once('/')?.0))
        .collect();
    remotes.sort_unstable();
    remotes.dedup();
    let remote_name = match remotes[..] {
        [] => None,
        [only] => Some(Some(only.to_string())),
        _ => Some(None),
    };

    let mut tags = Vec::new();
    for line in checkpoint_lines {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 6 {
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
            commit: cols[4].split(' ').next().unwrap_or("").to_string(),
            date: cols[3].trim().to_string(),
            subject: cols[5].trim().to_string(),
        });
    }
    for line in tag_lines {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 5 {
            continue;
        }
        let name = cols[0].trim().to_string();
        if name.is_empty() {
            continue;
        }
        // An annotated tag is an object of its own.
        let commit = [cols[3], cols[1]].map(str::trim);
        let commit = commit.into_iter().find(|sha| !sha.is_empty());
        tags.push(GitTagInfo {
            full_ref: format!("refs/tags/{name}"),
            name,
            is_checkpoint: false,
            sha: cols[1].trim().to_string(),
            commit: commit.unwrap_or("").to_string(),
            date: cols[2].trim().to_string(),
            subject: cols[4].trim().to_string(),
        });
    }

    let mut bundle = GitTowerBundle {
        graph: Vec::new(),
        has_older: false,
        branches,
        remote_name,
        tags,
        worktrees,
        log,
    };
    bundle.draw_graph(&graph_lines);
    bundle
}

struct GraphLine<'a> {
    sha: &'a str,
    parents: &'a str,
    decorations: &'a str,
    subject: &'a str,
    rel_date: &'a str,
    author: &'a str,
}

impl<'a> GraphLine<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let mut parts = line.split('\x1f').map(str::trim);
        let sha = parts.next().filter(|sha| !sha.is_empty())?;
        let mut next = || parts.next().unwrap_or("");
        Some(Self {
            sha,
            parents: next(),
            decorations: next(),
            subject: next(),
            rel_date: next(),
            author: next(),
        })
    }

    fn commit(&self) -> LogCommit {
        LogCommit {
            sha: self.sha.to_string(),
            parents: self
                .parents
                .split_whitespace()
                .map(ToString::to_string)
                .collect(),
            subject: self.subject.to_string(),
        }
    }

    fn entry(&self, lanes: LaneRow, worktrees: &[GitWorktreeInfo]) -> GitGraphEntry {
        // A worktree on this commit, or on a branch of this commit.
        let elsewhere = || worktrees.iter().filter(|wt| !wt.is_current);
        let worktree = elsewhere()
            .find(|wt| same_commit(&wt.head_short, self.sha))
            .or_else(|| {
                elsewhere().find(|wt| {
                    !wt.is_detached
                        && !wt.branch.is_empty()
                        && self.decorations.split(',').any(|d| d.trim() == wt.branch)
                })
            });
        GitGraphEntry {
            sha: self.sha.to_string(),
            lanes,
            is_merge: self.parents.split_whitespace().count() > 1,
            decorations: self.decorations.to_string(),
            subject: self.subject.to_string(),
            rel_date: self.rel_date.to_string(),
            author: self.author.to_string(),
            worktree_hint: worktree.map(|wt| {
                let dir = wt.path.trim_end_matches('/');
                dir.rsplit('/').next().unwrap_or(dir).to_string()
            }),
        }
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
        let head_short: String = head.chars().take(7).collect();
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

const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
const COMMIT_FORMAT: &str = "--format=%h%x1f%an%x1f%cd%x1f%D%x1f%s%n%b";
const MINI_GRAPH_FORMAT: &str = "--format=%h%x1f%p%x1f%m%x1f%D%x1f%s%x1f%cd";
const MINI_GRAPH_COMMITS: &str = "18";

pub(super) fn build_ref_changes_script(what: &RefComparison) -> String {
    let find_fork = match what.kind {
        CompareKind::SinceFork => {
            r#"
fork=$(git merge-base "$left" "$right" 2>/dev/null) && left=$(git rev-parse --short "$fork")"#
        }
        CompareKind::Commit | CompareKind::Versions => "",
    };
    let dots = match what.kind {
        CompareKind::SinceFork => "..",
        CompareKind::Commit | CompareKind::Versions => "...",
    };
    let extra = match what.kind {
        CompareKind::Commit => format!(
            r#"
printf -- '---COMMIT_META---\n'
git log -1 --date=relative '{COMMIT_FORMAT}' "$right" -- 2>/dev/null || true
"#
        ),
        CompareKind::Versions | CompareKind::SinceFork => format!(
            r#"
printf -- '---MINIGRAPH---\n'
if [ "$from" != "{EMPTY_TREE}" ]; then
  git log --topo-order --decorate=short --date=relative --boundary -n {MINI_GRAPH_COMMITS} '{MINI_GRAPH_FORMAT}' "$from{dots}$right" -- 2>/dev/null || true
fi
"#
        ),
    };
    format!(
        r#"
left={left}
right={right}
if [ -z "$left" ] || ! git rev-parse --verify --quiet "$left^{{commit}}" >/dev/null 2>&1; then
  left="{EMPTY_TREE}"
fi
from=$left{find_fork}
printf 'LEFT\t%s\n' "$left"
printf -- '---STAT---\n'
git -c core.quotepath=false diff --find-renames --name-status "$left" "$right" -- 2>/dev/null ||
  git -c core.quotepath=false diff --no-renames --name-status "$left" "$right" -- 2>/dev/null
printf -- '---NUMSTAT---\n'
git -c core.quotepath=false diff --numstat "$left" "$right" -- 2>/dev/null
{extra}
"#,
        left = sh_quote(&what.left),
        right = sh_quote(&what.right),
    )
}

#[derive(Debug, Clone)]
pub struct RefChangesPayload {
    pub resolved_left: String,
    pub files: Vec<GitRefFileChange>,
    pub commit_meta: Option<GitCommitMeta>,
    pub mini_graph: Vec<GitMiniGraphLine>,
}

async fn fetch_local_ref_changes_raw(dir: &Path, what: &RefComparison) -> Result<String, String> {
    let (left_ref, right_ref) = (what.left.as_str(), what.right.as_str());
    if !dir.is_dir() {
        return Err(format!("Directory does not exist: {}", dir.display()));
    }
    let from = if left_ref.trim().is_empty() {
        EMPTY_TREE.to_string()
    } else {
        let verify = format!("{left_ref}^{{commit}}");
        if run_local_git_opt(dir, &["rev-parse", "--verify", "--quiet", &verify])
            .await
            .is_some()
        {
            left_ref.to_string()
        } else {
            EMPTY_TREE.to_string()
        }
    };

    let mut resolved_left = from.clone();
    if what.kind == CompareKind::SinceFork
        && let Some(fork) = run_local_git_opt(dir, &["merge-base", &from, right_ref]).await
        && let Some(fork) = run_local_git_opt(dir, &["rev-parse", "--short", fork.trim()]).await
    {
        resolved_left = fork.trim().to_string();
    }

    let mut out = format!("LEFT\t{resolved_left}\n---STAT---\n");
    let name_status = |renames| {
        [
            "-c",
            "core.quotepath=false",
            "diff",
            renames,
            "--name-status",
            &resolved_left,
            right_ref,
            "--",
        ]
    };
    // A partial clone may lack the contents rename detection compares.
    let stat = match run_local_git_opt(dir, &name_status("--find-renames")).await {
        Some(stat) => Some(stat),
        None => run_local_git_opt(dir, &name_status("--no-renames")).await,
    };
    if let Some(stat) = stat {
        out.push_str(&stat);
        if !stat.ends_with('\n') && !stat.is_empty() {
            out.push('\n');
        }
    }
    out.push_str("---NUMSTAT---\n");
    if let Some(numstat) = run_local_git_opt(
        dir,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--numstat",
            &resolved_left,
            right_ref,
            "--",
        ],
    )
    .await
    {
        out.push_str(&numstat);
        if !numstat.ends_with('\n') && !numstat.is_empty() {
            out.push('\n');
        }
    }
    if what.kind == CompareKind::Commit {
        out.push_str("---COMMIT_META---\n");
        if let Some(meta) = run_local_git_opt(
            dir,
            &[
                "log",
                "-1",
                "--date=relative",
                COMMIT_FORMAT,
                right_ref,
                "--",
            ],
        )
        .await
        {
            out.push_str(&meta);
        }
    } else {
        out.push_str("---MINIGRAPH---\n");
        if from != EMPTY_TREE {
            let range = match what.kind {
                CompareKind::SinceFork => format!("{from}..{right_ref}"),
                CompareKind::Commit | CompareKind::Versions => format!("{from}...{right_ref}"),
            };
            if let Some(mg) = run_local_git_opt(
                dir,
                &[
                    "log",
                    "--topo-order",
                    "--decorate=short",
                    "--date=relative",
                    "--boundary",
                    "-n",
                    MINI_GRAPH_COMMITS,
                    MINI_GRAPH_FORMAT,
                    &range,
                    "--",
                ],
            )
            .await
            {
                out.push_str(&mg);
            }
        }
    }
    Ok(out)
}

/// Fetch changed files (`M`/`A`/`D`/`R` + `+ins/-del`) AND commit details or branch divergence
/// mini-graph in a single round-trip on SSH or direct git calls locally.
pub async fn fetch_ref_changes(
    target: &GitTarget,
    what: &RefComparison,
) -> Result<RefChangesPayload, String> {
    if !what.left.trim().is_empty() {
        validate_git_ref(&what.left)?;
    }
    validate_git_ref(&what.right)?;
    let raw = match target {
        GitTarget::Local { dir } => fetch_local_ref_changes_raw(Path::new(dir), what).await?,
        GitTarget::Remote { .. } => {
            let script = build_ref_changes_script(what);
            run_shell_in_target(target, GitMode::ReadOnly, &script, GIT_TIMEOUT_SECS).await?
        }
    };
    Ok(parse_ref_changes_payload(&raw, what))
}

#[cfg(test)]
pub fn fetch_local_ref_changes_blocking(
    dir: &Path,
    what: &RefComparison,
) -> Option<RefChangesPayload> {
    let dir = dir.to_string_lossy().into_owned();
    block_on(fetch_ref_changes(&GitTarget::Local { dir }, what)).ok()
}

pub fn parse_ref_changes_payload(raw: &str, what: &RefComparison) -> RefChangesPayload {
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

    let mini_graph = parse_mini_graph(&mini_lines, what);

    RefChangesPayload {
        resolved_left,
        files,
        commit_meta,
        mini_graph,
    }
}

fn parse_mini_graph(lines: &[&str], what: &RefComparison) -> Vec<GitMiniGraphLine> {
    const LEFT: &str = "<";
    const RIGHT: &str = ">";
    const BOUNDARY: &str = "-";
    // Sha, parents, side, decorations, subject, date.
    let lines: Vec<[&str; 6]> = lines
        .iter()
        .filter_map(|line| {
            let mut parts = line.split('\x1f').map(str::trim);
            let fields: [&str; 6] = std::array::from_fn(|_| parts.next().unwrap_or(""));
            (!fields[0].is_empty()).then_some(fields)
        })
        .collect();
    let commits: Vec<LogCommit> = lines
        .iter()
        .map(|[sha, parents, side, _, subject, _]| LogCommit {
            sha: sha.to_string(),
            parents: parents
                .split_whitespace()
                // What comes before the comparison is not part of it.
                .filter(|parent| *side != BOUNDARY || lines.iter().any(|l| l[0] == *parent))
                .map(ToString::to_string)
                .collect(),
            subject: subject.to_string(),
        })
        .collect();
    let tip = |name: &str, line: &[&str; 6]| {
        // The branch one is on has its own colour, whatever it is called here.
        let current = (line[3].split(", ")).find_map(|label| label.strip_prefix("HEAD -> "));
        let name = current.filter(|_| name == "HEAD").unwrap_or(name);
        BranchTip {
            name: name.to_string(),
            is_remote: name.starts_with("origin/") || name.starts_with("upstream/"),
            sha: line[0].to_string(),
        }
    };
    let first = |side: &str| lines.iter().find(|line| line[2] == side);
    let mut tips: Vec<BranchTip> = Vec::new();
    match first(LEFT) {
        Some(line) => tips.push(tip(&what.left, line)),
        // The left side did nothing since: it is where both separated.
        None => tips.extend(
            lines
                .iter()
                .filter(|line| line[2] == BOUNDARY)
                .map(|line| tip(&what.left, line)),
        ),
    }
    tips.extend(first(RIGHT).map(|line| tip(&what.right, line)));
    let lanes = History::new(&commits, &tips, None).draw(lines.iter().map(|line| line[0]));
    lines
        .iter()
        .zip(lanes)
        .map(
            |(&[sha, _, side, decorations, subject, rel_date], lanes)| GitMiniGraphLine {
                lanes,
                sha: sha.to_string(),
                is_merge_base: side == BOUNDARY,
                decorations: decorations.to_string(),
                subject: subject.to_string(),
                rel_date: rel_date.to_string(),
            },
        )
        .collect()
}
