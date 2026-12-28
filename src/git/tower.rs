use super::*;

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

pub(super) fn build_tower_script(all_branches: bool) -> String {
    let graph_scope = if all_branches { "--all" } else { "HEAD" };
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

async fn fetch_local_tower_bundle_raw(dir: &Path, all_branches: bool) -> Result<String, String> {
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
            "--format=%(HEAD)%09%(refname)%09%(refname:short)%09%(objectname:short)%09%(upstream:short)%09%(upstream:trackshort)%09%(committerdate:relative)%09%(contents:subject)",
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

    out.push_str("---BRANCH_DIV---\n");
    if let Some(br_names) = run_local_git_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await
    {
        for br in br_names.lines().take(60) {
            let br = br.trim();
            if br.is_empty() || br.ends_with("/HEAD") {
                continue;
            }
            let range = format!("HEAD...{br}");
            if let Some(ab) =
                run_local_git_opt(dir, &["rev-list", "--left-right", "--count", &range])
                    .await
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            {
                out.push_str(&format!("{br}\t{ab}\n"));
            }
        }
    }

    out.push_str("---BRANCH_TOPO---\n");
    if let Some(topo) = run_local_git_opt(
        dir,
        &[
            "log",
            "--all",
            "--simplify-by-decoration",
            "--decorate=short",
            "-n",
            "120",
            "--format=%h%x1f%p%x1f%D",
        ],
    )
    .await
    {
        out.push_str(&topo);
        if !topo.ends_with('\n') && !topo.is_empty() {
            out.push('\n');
        }
    }

    out.push_str("---CHECKPOINTS---\n");
    if let Some(cps) = run_local_git_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%09%(refname:lstrip=3)%09%(objectname:short)%09%(committerdate:relative)%09%(contents:subject)",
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
            "--format=%(refname:short)%09%(objectname:short)%09%(creatordate:short)%09%(contents:subject)",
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
    let mut graph_args = vec!["log", "--graph"];
    if all_branches {
        graph_args.push("--all");
    }
    graph_args.extend([
        "--decorate=short",
        "--date=relative",
        "-n",
        "100",
        "--format=%x1f%h%x1f%D%x1f%s%x1f%cd%x1f%an",
    ]);
    if let Some(graph) = run_local_git_opt(dir, &graph_args).await {
        out.push_str(&graph);
    }

    Ok(out)
}

pub async fn fetch_tower_bundle(
    target: &GitTarget,
    all_branches: bool,
) -> Result<GitTowerBundle, String> {
    let raw = match target {
        GitTarget::Local { dir } => {
            fetch_local_tower_bundle_raw(Path::new(dir), all_branches).await?
        }
        GitTarget::Remote { .. } => {
            let script = build_tower_script(all_branches);
            run_shell_in_target(target, GitMode::ReadOnly, &script, GIT_TIMEOUT_SECS).await?
        }
    };
    Ok(parse_tower_bundle(&raw))
}

#[cfg(test)]
pub fn fetch_local_tower_bundle_blocking(dir: &Path) -> Option<GitTowerBundle> {
    let root = run_local_git_blocking_opt(dir, &["rev-parse", "--show-toplevel"])?
        .trim()
        .to_string();
    if root.is_empty() {
        return None;
    }
    let mut out = format!("ROOT\t{root}\n---WORKTREES---\n");
    let wt_porcelain =
        run_local_git_blocking_opt(dir, &["worktree", "list", "--porcelain"]).unwrap_or_default();
    out.push_str(&wt_porcelain);
    if !wt_porcelain.ends_with('\n') && !wt_porcelain.is_empty() {
        out.push('\n');
    }
    out.push_str("---WT_DIRTY---\n");
    for line in wt_porcelain.lines() {
        if let Some(wt) = line.strip_prefix("worktree ") {
            let wt_path = Path::new(wt.trim());
            if wt_path.is_dir() {
                let cnt = run_local_git_blocking_opt(wt_path, &["status", "--porcelain"])
                    .map(|s| s.lines().filter(|l| !l.is_empty()).count())
                    .unwrap_or(0);
                out.push_str(&format!("{}\t{cnt}\n", wt.trim()));
            }
        }
    }
    out.push_str("---MERGED---\n");
    if let Some(merged) = run_local_git_blocking_opt(
        dir,
        &["branch", "--merged", "HEAD", "--format=%(refname:short)"],
    ) {
        out.push_str(&merged);
        if !merged.ends_with('\n') && !merged.is_empty() {
            out.push('\n');
        }
    }
    out.push_str("---BRANCHES---\n");
    if let Some(branches) = run_local_git_blocking_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(HEAD)%09%(refname)%09%(refname:short)%09%(objectname:short)%09%(upstream:short)%09%(upstream:trackshort)%09%(committerdate:relative)%09%(contents:subject)",
            "refs/heads",
            "refs/remotes",
        ],
    ) {
        for line in branches.lines().take(120) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("---BRANCH_DIV---\n");
    if let Some(br_names) = run_local_git_blocking_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)",
            "refs/heads",
            "refs/remotes",
        ],
    ) {
        for br in br_names.lines().take(60) {
            let br = br.trim();
            if br.is_empty() || br.ends_with("/HEAD") {
                continue;
            }
            let range = format!("HEAD...{br}");
            if let Some(ab) =
                run_local_git_blocking_opt(dir, &["rev-list", "--left-right", "--count", &range])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            {
                out.push_str(&format!("{br}\t{ab}\n"));
            }
        }
    }
    out.push_str("---BRANCH_TOPO---\n");
    if let Some(topo) = run_local_git_blocking_opt(
        dir,
        &[
            "log",
            "--all",
            "--simplify-by-decoration",
            "--decorate=short",
            "-n",
            "120",
            "--format=%h%x1f%p%x1f%D",
        ],
    ) {
        out.push_str(&topo);
        if !topo.ends_with('\n') && !topo.is_empty() {
            out.push('\n');
        }
    }
    out.push_str("---CHECKPOINTS---\n");
    if let Some(cps) = run_local_git_blocking_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)%09%(refname:lstrip=3)%09%(objectname:short)%09%(committerdate:relative)%09%(contents:subject)",
            "refs/ethyr/checkpoints",
        ],
    ) {
        for line in cps.lines().take(40) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("---TAGS---\n");
    if let Some(tags) = run_local_git_blocking_opt(
        dir,
        &[
            "for-each-ref",
            "--sort=-creatordate",
            "--format=%(refname:short)%09%(objectname:short)%09%(creatordate:short)%09%(contents:subject)",
            "refs/tags",
        ],
    ) {
        for line in tags.lines().take(80) {
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("---GRAPH---\n");
    if let Some(graph) = run_local_git_blocking_opt(
        dir,
        &[
            "log",
            "--graph",
            "--all",
            "--decorate=short",
            "--date=relative",
            "-n",
            "100",
            "--format=%x1f%h%x1f%D%x1f%s%x1f%cd%x1f%an",
        ],
    ) {
        out.push_str(&graph);
    }
    Some(parse_tower_bundle(&out))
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
git show -s --date=relative --format='%h%x1f%an%x1f%cd%x1f%D%x1f%s%n%b' "$right" -- 2>/dev/null || true
"#
    } else {
        r#"
printf -- '---MINIGRAPH---\n'
if [ "$left" != "4b825dc642cb6eb9a060e54bf8d69288fbee4904" ]; then
  git log --graph --decorate=short --date=relative --left-right --boundary -n 18 --format='%x1f%h%x1f%m%x1f%D%x1f%s%x1f%cd' "$left...$right" -- 2>/dev/null || true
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
git -c core.quotepath=false diff --find-renames --name-status "$left" "$right" -- 2>/dev/null ||
  git -c core.quotepath=false diff --no-renames --name-status "$left" "$right" -- 2>/dev/null
printf -- '---NUMSTAT---\n'
git -c core.quotepath=false diff --numstat "$left" "$right" -- 2>/dev/null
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

async fn fetch_local_ref_changes_raw(
    dir: &Path,
    left_ref: &str,
    right_ref: &str,
    is_single_commit: bool,
) -> Result<String, String> {
    const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    if !dir.is_dir() {
        return Err(format!("Directory does not exist: {}", dir.display()));
    }
    let resolved_left = if left_ref.trim().is_empty() {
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
    if is_single_commit {
        out.push_str("---COMMIT_META---\n");
        if let Some(meta) = run_local_git_opt(
            dir,
            &[
                "show",
                "-s",
                "--date=relative",
                "--format=%h%x1f%an%x1f%cd%x1f%D%x1f%s%n%b",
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
        if resolved_left != EMPTY_TREE {
            let range = format!("{resolved_left}...{right_ref}");
            if let Some(mg) = run_local_git_opt(
                dir,
                &[
                    "log",
                    "--graph",
                    "--decorate=short",
                    "--date=relative",
                    "--left-right",
                    "--boundary",
                    "-n",
                    "18",
                    "--format=%x1f%h%x1f%m%x1f%D%x1f%s%x1f%cd",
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
    left_ref: &str,
    right_ref: &str,
    is_single_commit: bool,
) -> Result<RefChangesPayload, String> {
    if !left_ref.trim().is_empty() {
        validate_git_ref(left_ref)?;
    }
    validate_git_ref(right_ref)?;
    let raw = match target {
        GitTarget::Local { dir } => {
            fetch_local_ref_changes_raw(Path::new(dir), left_ref, right_ref, is_single_commit)
                .await?
        }
        GitTarget::Remote { .. } => {
            let script = build_ref_changes_script(left_ref, right_ref, is_single_commit);
            run_shell_in_target(target, GitMode::ReadOnly, &script, GIT_TIMEOUT_SECS).await?
        }
    };
    Ok(parse_ref_changes_payload(&raw))
}

#[cfg(test)]
pub fn fetch_local_ref_changes_blocking(
    dir: &Path,
    left_ref: &str,
    right_ref: &str,
    is_single_commit: bool,
) -> Option<RefChangesPayload> {
    const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    if !dir.is_dir() {
        return None;
    }
    let resolved_left = if left_ref.trim().is_empty() {
        EMPTY_TREE.to_string()
    } else {
        let verify = format!("{left_ref}^{{commit}}");
        if run_local_git_blocking_opt(dir, &["rev-parse", "--verify", "--quiet", &verify]).is_some()
        {
            left_ref.to_string()
        } else {
            EMPTY_TREE.to_string()
        }
    };
    let mut out = format!("LEFT\t{resolved_left}\n---STAT---\n");
    if let Some(stat) = run_local_git_blocking_opt(
        dir,
        &[
            "-c",
            "core.quotepath=false",
            "diff",
            "--name-status",
            &resolved_left,
            right_ref,
            "--",
        ],
    ) {
        out.push_str(&stat);
        if !stat.ends_with('\n') && !stat.is_empty() {
            out.push('\n');
        }
    }
    out.push_str("---NUMSTAT---\n");
    if let Some(numstat) = run_local_git_blocking_opt(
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
    ) {
        out.push_str(&numstat);
        if !numstat.ends_with('\n') && !numstat.is_empty() {
            out.push('\n');
        }
    }
    if is_single_commit {
        out.push_str("---COMMIT_META---\n");
        if let Some(meta) = run_local_git_blocking_opt(
            dir,
            &[
                "show",
                "-s",
                "--date=relative",
                "--format=%h%x1f%an%x1f%cd%x1f%D%x1f%s%n%b",
                right_ref,
                "--",
            ],
        ) {
            out.push_str(&meta);
        }
    } else {
        out.push_str("---MINIGRAPH---\n");
        if resolved_left != EMPTY_TREE {
            let range = format!("{resolved_left}...{right_ref}");
            if let Some(mg) = run_local_git_blocking_opt(
                dir,
                &[
                    "log",
                    "--graph",
                    "--decorate=short",
                    "--date=relative",
                    "--left-right",
                    "--boundary",
                    "-n",
                    "18",
                    "--format=%x1f%h%x1f%m%x1f%D%x1f%s%x1f%cd",
                    &range,
                    "--",
                ],
            ) {
                out.push_str(&mg);
            }
        }
    }
    Some(parse_ref_changes_payload(&out))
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
