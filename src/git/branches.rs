//! The branches of a repository: where each one comes from, what it adds, and whether it is
//! published.

use std::collections::HashMap;

use super::*;

/// How a branch compares with its copy on the remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteState {
    NotPushed,
    Same,
    Differs {
        ahead: usize,
        behind: usize,
    },
    /// Not the same, in a way older than the history that was read.
    DiffersSomehow,
    /// It was there, and has been deleted since.
    Deleted,
    /// There is no such branch here.
    OnlyThere,
    /// Another remote than the one the branch follows.
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitBranchInfo {
    pub name: String,
    pub is_current: bool,
    pub is_remote: bool,
    pub sha: String,
    pub remote: RemoteState,
    /// The branch it was started from, as far as the history tells.
    pub parent: Option<ParentBranch>,
    /// How many commits it has that its parent lacks, and the other way round.
    pub apart: Option<(usize, usize)>,
    pub tree_prefix: String,
    /// Whether the tree shows it right under `parent`.
    pub under_parent: bool,
    pub color: LaneColor,
    pub rel_date: String,
    pub subject: String,
    pub merged_into_head: bool,
    pub worktree_path: Option<String>,
}

impl GitBranchInfo {
    /// The branch that already has everything this one has.
    pub fn contained_in(&self) -> Option<&ParentBranch> {
        self.parent
            .as_ref()
            .filter(|_| self.apart.is_some_and(|(ahead, _)| ahead == 0))
    }

    /// Whether the branch it was started from has its commits, and others since. A branch that was
    /// just created is not done.
    pub fn is_done(&self) -> bool {
        self.contained_in().is_some() && self.apart.is_some_and(|(_, behind)| behind > 0)
    }
}

/// A line of `git for-each-ref`, before it is compared with anything.
pub(super) struct BranchRef<'a> {
    pub is_current: bool,
    pub tip: BranchTip,
    pub upstream: &'a str,
    /// `[ahead 1, behind 2]`, `[gone]` or nothing.
    pub track: &'a str,
    pub rel_date: &'a str,
    pub subject: &'a str,
}

pub(super) const BRANCH_FORMAT: &str = "--format=%(HEAD)%09%(refname)%09%(refname:short)%09%(objectname:short)%09%(upstream:short)%09%(upstream:track)%09%(symref)%09%(committerdate:relative)%09%(contents:subject)";

/// The branches, and the default one of the remote.
pub(super) fn parse_branch_refs<'a>(lines: &[&'a str]) -> (Vec<BranchRef<'a>>, Option<&'a str>) {
    let mut refs = Vec::new();
    let mut default_branch = None;
    for line in lines {
        let cols: Vec<&str> = line.splitn(9, '\t').map(str::trim).collect();
        let &[
            head,
            full,
            name,
            sha,
            upstream,
            track,
            symref,
            rel_date,
            subject,
        ] = &cols[..]
        else {
            continue;
        };
        if full.ends_with("/HEAD") {
            let target = symref.strip_prefix("refs/remotes/");
            default_branch =
                default_branch.or_else(|| target?.split_once('/').map(|(_, name)| name));
        } else if !name.is_empty() {
            refs.push(BranchRef {
                is_current: head == "*",
                tip: BranchTip {
                    name: name.to_string(),
                    is_remote: full.starts_with("refs/remotes/"),
                    sha: sha.to_string(),
                },
                upstream,
                track,
                rel_date,
                subject,
            });
        }
    }
    (refs, default_branch)
}

fn parse_track(track: &str) -> RemoteState {
    if track.contains("gone") {
        return RemoteState::Deleted;
    }
    let count = |word: &str| {
        track
            .split(|c: char| !c.is_ascii_alphanumeric())
            .skip_while(|part| *part != word)
            .find_map(|part| part.parse().ok())
            .unwrap_or(0)
    };
    match (count("ahead"), count("behind")) {
        (0, 0) => RemoteState::Same,
        (ahead, behind) => RemoteState::Differs { ahead, behind },
    }
}

/// The copy of a branch on the remote, and how they differ.
fn remote_copy<'a>(
    branch: &BranchRef,
    refs: &'a [BranchRef],
    history: &History,
) -> (Option<&'a str>, RemoteState) {
    let name = branch.tip.name.as_str();
    let remote = |wanted: &dyn Fn(&BranchTip) -> bool| {
        refs.iter()
            .map(|other| &other.tip)
            .find(|tip| tip.is_remote && wanted(tip))
    };
    let upstream = remote(&|tip| tip.name == branch.upstream);
    if parse_track(branch.track) == RemoteState::Deleted {
        return (None, RemoteState::Deleted);
    }
    // `git switch -c topic origin/main` makes `origin/main` the upstream of `topic`. That is where
    // it starts from, not a copy of it.
    let is_copy =
        |tip: &&BranchTip| tip.short_name() == name || !history.is_shared_line(tip.short_name());
    if let Some(copy) = upstream.filter(is_copy) {
        return (Some(&copy.name), parse_track(branch.track));
    }
    match remote(&|tip| tip.short_name() == name) {
        Some(copy) if copy.sha == branch.tip.sha => (Some(&copy.name), RemoteState::Same),
        Some(copy) => (
            Some(&copy.name),
            match history.ahead_behind(&branch.tip.sha, &copy.sha) {
                Some((ahead, behind)) => RemoteState::Differs { ahead, behind },
                None => RemoteState::DiffersSomehow,
            },
        ),
        None => (None, RemoteState::NotPushed),
    }
}

/// One entry per branch: the copy of a local branch on the remote is not another one.
pub(super) fn describe_branches(
    refs: &[BranchRef],
    history: &History,
    merged_into_head: &std::collections::HashSet<String>,
    worktree_of: &HashMap<String, String>,
) -> Vec<GitBranchInfo> {
    let states: Vec<(Option<&str>, RemoteState)> = refs
        .iter()
        .map(|branch| match branch.tip.is_remote {
            true => (None, RemoteState::OnlyThere),
            false => remote_copy(branch, refs, history),
        })
        .collect();
    refs.iter()
        .zip(&states)
        .filter_map(|(branch, &(_, mut state))| {
            let tip = &branch.tip;
            if tip.is_remote {
                if states.iter().any(|(copy, _)| *copy == Some(&tip.name)) {
                    return None;
                }
                let also_here = refs
                    .iter()
                    .any(|other| !other.tip.is_remote && other.tip.name == tip.short_name());
                if also_here {
                    state = RemoteState::Other;
                }
            }
            let parent = history.parent_of(tip);
            let apart = parent
                .as_ref()
                .and_then(|parent| history.ahead_behind(&tip.sha, &parent.newest_sha));
            Some(GitBranchInfo {
                name: tip.name.clone(),
                is_current: branch.is_current,
                is_remote: tip.is_remote,
                sha: tip.sha.clone(),
                remote: state,
                parent,
                apart,
                tree_prefix: String::new(),
                under_parent: false,
                color: history.color_of(tip),
                rel_date: branch.rel_date.to_string(),
                subject: branch.subject.to_string(),
                merged_into_head: !tip.is_remote
                    && !branch.is_current
                    && merged_into_head.contains(&tip.name),
                worktree_path: worktree_of
                    .get(&tip.name)
                    .filter(|_| !tip.is_remote)
                    .cloned(),
            })
        })
        .collect()
}

/// Local branches under the one they were started from, those with something of their own first,
/// then the branches that only exist on a remote.
pub(super) fn arrange_as_tree(branches: &mut Vec<GitBranchInfo>) {
    let (remotes, locals): (Vec<_>, Vec<_>) = branches.drain(..).partition(|b| b.is_remote);
    // The parent may only exist on the remote: its own parent then holds the branch.
    let parent_of = |branch: &GitBranchInfo| -> Option<usize> {
        let mut parent = branch.parent.as_ref();
        for _ in 0..=remotes.len() {
            let name = &parent?.name;
            if let Some(found) = locals.iter().position(|b| b.name == *name) {
                return Some(found);
            }
            parent = remotes
                .iter()
                .find(|b| b.name == *name)
                .and_then(|b| b.parent.as_ref());
        }
        None
    };
    let parents: Vec<Option<usize>> = locals.iter().map(parent_of).collect();

    struct Tree<'a> {
        locals: &'a [GitBranchInfo],
        parents: &'a [Option<usize>],
        placed: Vec<bool>,
        out: Vec<GitBranchInfo>,
    }
    impl Tree<'_> {
        fn place(&mut self, at: usize, indent: &str, joint: &str) {
            if std::mem::replace(&mut self.placed[at], true) {
                return;
            }
            let mut branch = self.locals[at].clone();
            branch.tree_prefix = format!("{indent}{joint}");
            branch.under_parent = self.parents[at].is_some_and(|p| {
                Some(&self.locals[p].name) == branch.parent.as_ref().map(|parent| &parent.name)
            });
            self.out.push(branch);
            let indent = match joint {
                "" => String::new(),
                "├─ " => format!("{indent}│  "),
                _ => format!("{indent}   "),
            };
            let mut children: Vec<usize> = (0..self.locals.len())
                .filter(|&child| self.parents[child] == Some(at) && !self.placed[child])
                .collect();
            children.sort_by_key(|&child| self.locals[child].is_done());
            for (i, &child) in children.iter().enumerate() {
                let last = i + 1 == children.len();
                self.place(child, &indent, if last { "└─ " } else { "├─ " });
            }
        }
    }
    let mut tree = Tree {
        locals: &locals,
        parents: &parents,
        placed: vec![false; locals.len()],
        out: Vec::with_capacity(locals.len() + remotes.len()),
    };
    let mut roots: Vec<usize> = (0..locals.len())
        .filter(|&i| parents[i].is_none())
        .collect();
    roots.sort_by_key(|&i| locals[i].color != LaneColor::Main);
    // Whatever the history says, no branch is left out.
    for root in roots.into_iter().chain(0..locals.len()) {
        tree.place(root, "", "");
    }
    *branches = tree.out;
    branches.extend(remotes);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clone and its remote, with a branch in every state. `at` counts days, so that nothing
    /// depends on when the test runs.
    struct Repo {
        dir: tempfile::TempDir,
        at: std::cell::Cell<u64>,
    }

    impl Repo {
        fn work(&self) -> PathBuf {
            self.dir.path().join("work")
        }

        fn git(&self, args: &[&str]) {
            let date = format!("{} +0000", 1_700_000_000 + self.at.get() * 86_400);
            let out = std::process::Command::new("git")
                .args([
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "init.defaultBranch=main",
                ])
                .args(args)
                .current_dir(self.work())
                .env("GIT_CONFIG_GLOBAL", self.dir.path().join("none"))
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .envs([("GIT_AUTHOR_NAME", "Ann"), ("GIT_COMMITTER_NAME", "Ann")])
                .envs([
                    ("GIT_AUTHOR_EMAIL", "a@b.c"),
                    ("GIT_COMMITTER_EMAIL", "a@b.c"),
                ])
                .envs([("GIT_AUTHOR_DATE", &date), ("GIT_COMMITTER_DATE", &date)])
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        }

        fn commit(&self, subject: &str) {
            self.at.set(self.at.get() + 1);
            let file = format!("f{}.txt", self.at.get());
            std::fs::write(self.work().join(&file), subject).unwrap();
            self.git(&["add", &file]);
            self.git(&["commit", "-qm", subject]);
        }

        fn merge(&self, branch: &str) {
            self.at.set(self.at.get() + 1);
            self.git(&["merge", "-q", "--no-ff", "--no-edit", branch]);
        }

        fn new() -> Self {
            let repo = Self {
                dir: tempfile::tempdir().unwrap(),
                at: std::cell::Cell::new(0),
            };
            std::fs::create_dir(repo.work()).unwrap();
            repo.git(&["init", "-q", "--bare", "../origin.git"]);
            repo.git(&["init", "-q"]);
            repo.git(&["remote", "add", "origin", "../origin.git"]);
            repo.commit("first");
            repo.git(&["switch", "-qc", "develop"]);
            repo.commit("next version");
            for branch in ["release/1.1", "feature/login"] {
                repo.git(&["switch", "-qc", branch, "develop"]);
                repo.commit(branch);
                repo.git(&["push", "-qu", "origin", branch]);
                repo.git(&["switch", "-q", "develop"]);
                repo.merge(branch);
            }
            repo.git(&["switch", "-qc", "hotfix/timeout", "main"]);
            repo.commit("timeout");
            repo.git(&["switch", "-q", "main"]);
            repo.merge("hotfix/timeout");
            repo.git(&["switch", "-qc", "feature/there", "develop"]);
            repo.commit("someone else's work");
            repo.git(&["push", "-q", "origin", "feature/there", "main", "develop"]);
            repo.git(&["switch", "-q", "develop"]);
            repo.git(&["branch", "-qD", "feature/there"]);
            // `origin/develop` becomes its upstream, but is no copy of it.
            repo.git(&["switch", "-qc", "feature/retry", "origin/develop"]);
            repo.commit("retry");
            repo.commit("retry again");
            repo.git(&["branch", "just-created"]);
            // Someone pushed to develop, and deleted a merged branch.
            repo.git(&["switch", "-q", "develop"]);
            repo.commit("pushed from elsewhere");
            repo.git(&["push", "-qu", "origin", "develop"]);
            repo.git(&["reset", "-q", "--hard", "HEAD~1"]);
            repo.git(&["push", "-q", "origin", "--delete", "release/1.1"]);
            repo.git(&["fetch", "-q", "--prune"]);
            repo.git(&["switch", "-q", "feature/retry"]);
            repo
        }

        fn target(&self) -> GitTarget {
            GitTarget::Local {
                dir: self.work().to_string_lossy().into_owned(),
            }
        }
    }

    fn told(bundle: &GitTowerBundle) -> Vec<String> {
        bundle
            .branches
            .iter()
            .map(|b| {
                let parent = b.parent.as_ref().map_or("-", |parent| &parent.name);
                format!(
                    "{}{} {:?} {parent} {:?}",
                    b.tree_prefix, b.name, b.remote, b.apart
                )
            })
            .collect()
    }

    #[tokio::test]
    async fn branches_tell_where_they_come_from_and_whether_they_are_published() {
        let repo = Repo::new();
        let bundle = fetch_tower_bundle(&repo.target(), true, GRAPH_COMMITS)
            .await
            .unwrap();
        let expected = [
            "main Same - None",
            "├─ develop Differs { ahead: 0, behind: 1 } main Some((5, 2))",
            "│  ├─ feature/retry NotPushed develop Some((2, 1))",
            "│  │  └─ just-created NotPushed feature/retry Some((0, 0))",
            "│  ├─ feature/login Same develop Some((0, 2))",
            "│  └─ release/1.1 Deleted develop Some((0, 4))",
            "└─ hotfix/timeout NotPushed main Some((0, 1))",
            "origin/feature/there OnlyThere develop Some((1, 1))",
        ];
        assert_eq!(told(&bundle), expected);
        assert_eq!(bundle.remote_name, Some(Some("origin".to_string())));
        // Where one is does not change where branches come from.
        repo.git(&["switch", "-q", "hotfix/timeout"]);
        let elsewhere = fetch_tower_bundle(&repo.target(), true, GRAPH_COMMITS)
            .await
            .unwrap();
        assert_eq!(told(&elsewhere), expected);

        // The script sent to servers tells the same, and so does the graph of one branch.
        for all_branches in [true, false] {
            let local = fetch_tower_bundle(&repo.target(), all_branches, GRAPH_COMMITS)
                .await
                .unwrap();
            let script = build_tower_script(all_branches, GRAPH_COMMITS, 3000);
            let raw = run_shell_in_target(&repo.target(), GitMode::ReadOnly, &script, 20)
                .await
                .unwrap();
            let remote = parse_tower_bundle(&raw);
            assert_eq!(told(&local), told(&remote));
            assert_eq!(local.graph, remote.graph);
            assert_eq!(local.graph.len(), if all_branches { 12 } else { 2 });
        }
    }

    #[tokio::test]
    async fn a_branch_is_compared_with_the_commit_it_was_started_from() {
        let repo = Repo::new();
        let what = RefComparison {
            left: "origin/develop".to_string(),
            right: "feature/retry".to_string(),
            label: String::new(),
            kind: CompareKind::SinceFork,
        };
        let local = fetch_ref_changes(&repo.target(), &what).await.unwrap();
        let files: Vec<&str> = local.files.iter().map(|f| f.rel_path.as_str()).collect();
        assert_eq!(files.len(), 2, "not what develop did since: {files:?}");
        let commits: Vec<(&str, bool)> = local
            .mini_graph
            .iter()
            .map(|line| (line.subject.as_str(), line.is_merge_base))
            .collect();
        assert_eq!(
            commits,
            [
                ("retry again", false),
                ("retry", false),
                ("Merge branch 'feature/login' into develop", true),
            ]
        );
        let drawn: Vec<String> = local
            .mini_graph
            .iter()
            .map(|line| line.lanes.cells.iter().map(|cell| cell.0).collect())
            .collect();
        assert_eq!(drawn, ["  ●", "  ●", "●─╯"]);

        let script = build_ref_changes_script(&what);
        let raw = run_shell_in_target(&repo.target(), GitMode::ReadOnly, &script, 20)
            .await
            .unwrap();
        let remote = parse_ref_changes_payload(&raw, &what);
        assert_eq!(local.resolved_left, remote.resolved_left);
        assert_eq!(local.files, remote.files);
        assert_eq!(local.mini_graph, remote.mini_graph);
    }

    #[tokio::test]
    async fn the_current_branch_keeps_its_name_and_colour_in_a_comparison() {
        let repo = Repo::new();
        let what = RefComparison {
            left: "main".to_string(),
            right: "HEAD".to_string(),
            label: String::new(),
            kind: CompareKind::Versions,
        };
        for (branch, color) in [
            ("develop", LaneColor::Develop),
            ("feature/retry", LaneColor::Other(0)),
        ] {
            repo.git(&["switch", "-q", branch]);
            let changes = fetch_ref_changes(&repo.target(), &what).await.unwrap();
            let mut lines = changes.mini_graph.iter();
            let tip = lines.find(|line| line.decorations.starts_with("HEAD -> "));
            let tip = &tip.unwrap().lanes;
            assert_eq!((tip.branch.as_deref(), tip.color), (Some(branch), color));
        }
    }

    #[tokio::test]
    async fn branches_older_than_the_first_read_are_described_too() {
        let repo = Repo::new();
        let whole = fetch_tower_bundle(&repo.target(), true, GRAPH_COMMITS)
            .await
            .unwrap();
        for topology in 1..12 {
            let bundle = fetch_bundle_with(&repo.target(), true, GRAPH_COMMITS, topology)
                .await
                .unwrap();
            assert_eq!(told(&bundle), told(&whole), "{topology} commits at first");
            assert_eq!(bundle.graph, whole.graph);
        }
    }

    #[tokio::test]
    async fn a_merged_branch_is_deleted_only_if_it_still_is() {
        let repo = Repo::new();
        // Merged in develop, which is not the current branch: `git branch -d` would refuse.
        repo.git(&["switch", "-q", "main"]);
        let delete =
            async |branch, parent| delete_branch(&repo.target(), branch, true, Some(parent)).await;
        assert_eq!(delete("release/1.1", "origin/develop").await, Ok(()));
        let refused = delete("feature/retry", "origin/develop").await.unwrap_err();
        assert!(refused.contains("press F5"), "{refused}");
        repo.git(&["rev-parse", "--verify", "refs/heads/feature/retry"]);
    }

    #[tokio::test]
    async fn a_graph_read_in_several_times_is_the_same_as_at_once() {
        let repo = Repo::new();
        let target = repo.target();
        for all_branches in [true, false] {
            let whole = fetch_tower_bundle(&target, all_branches, 1000)
                .await
                .unwrap();
            let count = whole.graph.len();
            assert!(!whole.has_older);
            for first in 1..=count {
                let start = fetch_tower_bundle(&target, all_branches, first)
                    .await
                    .unwrap();
                assert!(start.has_older, "nobody knows yet that {first} is the last");
                let mut asked = MoreCommits {
                    all_branches,
                    count: 1000,
                    until: None,
                };
                let raw = fetch_more_commits(&target, &asked).await.unwrap();
                let mut read = start.clone();
                assert!(read.show_more(&raw, &asked));
                assert_eq!(read.graph, whole.graph);
                assert_eq!(told(&read), told(&whole));
                assert!(!read.has_older);

                asked.until = Some(whole.graph[first - 1].sha.clone());
                let raw = fetch_more_commits(&target, &asked).await.unwrap();
                let script = build_more_commits_script(&asked);
                let remote = run_shell_in_target(&target, GitMode::ReadOnly, &script, 20)
                    .await
                    .unwrap();
                assert_eq!(raw, remote);
                let mut read = start.clone();
                assert!(read.show_more(&raw, &asked) && read.has_older);
                assert_eq!(read.graph, start.graph);
            }
        }

        // Someone commits meanwhile: branches are not where they were.
        let mut old = fetch_tower_bundle(&target, true, 3).await.unwrap();
        repo.commit("meanwhile");
        let asked = MoreCommits {
            all_branches: true,
            count: 1000,
            until: None,
        };
        let raw = fetch_more_commits(&target, &asked).await.unwrap();
        assert!(!old.show_more(&raw, &asked));
    }

    #[tokio::test]
    async fn a_file_is_read_as_it_was_in_a_version() {
        let repo = Repo::new();
        let target = repo.target();
        let path = "été 'x'.bin";
        let binary: Vec<u8> = (0..=255).cycle().take(300_000).collect();
        std::fs::write(repo.work().join(path), &binary).unwrap();
        repo.git(&["add", path]);
        repo.git(&["commit", "-qm", "binary"]);
        std::fs::write(repo.work().join(path), "now").unwrap();

        for (version, path, max, expected) in [
            ("HEAD", path, 1000, &binary[..1000]),
            ("HEAD", path, 400_000, &binary[..]),
            ("main", "f1.txt", 1000, b"first".as_slice()),
        ] {
            let size = if path == "f1.txt" { 5 } else { 300_000 };
            let (bytes, whole) = read_file_version(&target, version, path, max)
                .await
                .unwrap();
            assert!(bytes == expected && whole == size, "{version}:{path} {max}");

            let script = build_file_version_script(&format!("{version}:{path}"), max);
            let out = run_shell_for_bytes(&target, GitMode::ReadOnly, &script, 20, max + 32)
                .await
                .unwrap();
            let (line, bytes) = split_first_line(&out);
            assert!(bytes == expected && line == size.to_string(), "{script}");
        }
        for (version, path) in [
            ("HEAD", "nowhere.txt"),
            ("nope", "f1.txt"),
            ("-x", "f1.txt"),
        ] {
            let read = read_file_version(&target, version, path, 1000).await;
            assert!(read.is_err(), "{version}:{path} {read:?}");
        }
    }

    #[test]
    fn reads_how_far_the_remote_is() {
        for (track, expected) in [
            ("", RemoteState::Same),
            ("[gone]", RemoteState::Deleted),
            (
                "[ahead 2]",
                RemoteState::Differs {
                    ahead: 2,
                    behind: 0,
                },
            ),
            (
                "[behind 3]",
                RemoteState::Differs {
                    ahead: 0,
                    behind: 3,
                },
            ),
            (
                "[ahead 2, behind 31]",
                RemoteState::Differs {
                    ahead: 2,
                    behind: 31,
                },
            ),
        ] {
            assert_eq!(parse_track(track), expected, "{track}");
        }
    }
}
