//! Which branch each commit belongs to, and how to draw it with one row per commit.
//!
//! Git does not record the branch a commit was made on. As git-graph does, branches choose their
//! commits in order of importance, each following first parents from its tip until it meets a
//! commit that is already taken: that is where it was started from.

use std::cmp::Reverse;
use std::collections::HashMap;

/// Beyond this many lanes, branches started from the same commit share the way down to it.
const COMFORTABLE_LANES: usize = 8;

/// A commit, listed after all of its children.
#[derive(Debug, Clone, Default)]
pub struct LogCommit {
    pub sha: String,
    pub parents: Vec<String>,
    /// Only useful for merges, which name the branch they brought in.
    pub subject: String,
}

/// Where a branch is.
#[derive(Debug, Clone)]
pub struct BranchTip {
    pub name: String,
    pub is_remote: bool,
    pub sha: String,
}

impl BranchTip {
    /// The name without its remote: `origin/main` and `main` are the same branch for the reader.
    pub fn short_name(&self) -> &str {
        match self.name.split_once('/') {
            Some((_, name)) if self.is_remote => name,
            _ => &self.name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaneColor {
    /// `main`, `master`, `trunk` or the default branch.
    Main,
    Develop,
    Other(u8),
}

/// One row of the graph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaneRow {
    pub cells: Vec<(char, LaneColor)>,
    /// The cell of the commit itself.
    pub dot: usize,
    pub color: LaneColor,
    /// The branch of the commit, even once it is gone, when something names it.
    pub branch: Option<String>,
    /// The branch and the commit that merged it.
    pub merged_into: Option<(String, String)>,
}

/// What a branch is compared with: the one it was started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentBranch {
    pub name: String,
    /// The most recent position of that branch, here or on the remote.
    pub newest: String,
    pub newest_sha: String,
}

const MAIN: u8 = 0;
const DEVELOP: u8 = 1;
const RELEASE: u8 = 2;
const TOPIC: u8 = 3;
const UNNAMED: u8 = 4;

fn rank(name: &str, default_branch: Option<&str>) -> u8 {
    match name {
        "main" | "master" | "trunk" => MAIN,
        _ if default_branch == Some(name) => MAIN,
        "develop" | "dev" | "development" => DEVELOP,
        _ if ["release/", "release-", "hotfix/", "hotfix-"]
            .iter()
            .any(|prefix| name.starts_with(prefix)) =>
        {
            RELEASE
        }
        _ => TOPIC,
    }
}

/// The name of the `nth` branch a merge brought in, from what Git and forges write.
fn merged_name(subject: &str, nth: usize) -> Option<String> {
    if let Some(rest) = subject.strip_prefix("Merge pull request #") {
        let (owner, name) = rest.split_once(" from ")?.1.split_once('/')?;
        // Someone else's `main` is not ours.
        return Some(if rank(name, None) < RELEASE {
            format!("{owner}/{name}")
        } else {
            name.to_string()
        });
    }
    if let Some(rest) = subject.strip_prefix("Merged in ") {
        return Some(rest.split_once(" (pull request")?.0.to_string());
    }
    let several = subject.starts_with("Merge branches '");
    let one = subject.starts_with("Merge branch '")
        || subject.starts_with("Merge remote-tracking branch '");
    // `Merge branch 'main' of host:repo` is a pull: both sides are the same branch.
    if (!several && (!one || nth > 0)) || subject.contains("' of ") {
        return None;
    }
    let name = subject.split('\'').nth(1 + 2 * nth)?;
    let name = name.strip_prefix("origin/").unwrap_or(name);
    (!name.is_empty() && rank(name, None) >= RELEASE).then(|| name.to_string())
}

#[derive(Debug)]
struct Track {
    name: Option<String>,
    short_name: String,
    /// Whether the branch still exists.
    live: bool,
    rank: u8,
    /// From the newest to the oldest.
    commits: Vec<usize>,
    /// The commit it was started from. `None` for a root, or when it was not read.
    fork: Option<usize>,
    /// Goes on beyond what was read.
    cut: bool,
    newest: String,
}

#[derive(Debug, Default)]
pub struct History {
    shas: Vec<String>,
    index: HashMap<String, usize>,
    /// `None` for a parent that was not read.
    parents: Vec<Vec<Option<usize>>>,
    owner: Vec<usize>,
    tracks: Vec<Track>,
    /// The merges that brought in a commit, by commit.
    merged_by: HashMap<usize, Vec<usize>>,
    trunk: Option<ParentBranch>,
    default_branch: Option<String>,
}

impl History {
    /// `tips` of the same importance on the same commit: the first one owns it.
    pub fn new(commits: &[LogCommit], tips: &[BranchTip], default_branch: Option<&str>) -> Self {
        let index: HashMap<String, usize> = commits
            .iter()
            .enumerate()
            .map(|(i, c)| (c.sha.clone(), i))
            .collect();
        let parents: Vec<Vec<Option<usize>>> = commits
            .iter()
            .enumerate()
            .map(|(i, c)| {
                c.parents
                    .iter()
                    .map(|p| index.get(p).copied().filter(|&p| p > i))
                    .collect()
            })
            .collect();

        let mut merged_by: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, ps) in parents.iter().enumerate() {
            for p in ps.iter().skip(1).flatten() {
                merged_by.entry(*p).or_default().push(i);
            }
        }

        // The usual names come first. The default branch of the remote only counts without them.
        let default_branch = default_branch.filter(|_| {
            !tips
                .iter()
                .any(|t| rank(t.short_name(), None) == MAIN && index.contains_key(&t.sha))
        });
        let trunk = tips
            .iter()
            .min_by_key(|t| (rank(t.short_name(), default_branch), t.is_remote))
            .filter(|t| rank(t.short_name(), default_branch) <= DEVELOP)
            .map(|t| ParentBranch {
                name: t.name.clone(),
                newest: t.name.clone(),
                newest_sha: t.sha.clone(),
            });

        let mut history = Self {
            shas: commits.iter().map(|c| c.sha.clone()).collect(),
            index,
            parents,
            owner: vec![usize::MAX; commits.len()],
            tracks: Vec::new(),
            merged_by,
            trunk,
            default_branch: default_branch.map(ToString::to_string),
        };

        // The oldest first: a branch started from another one leaves it its commits.
        type Importance = (u8, u8, Reverse<usize>);
        let mut starts: Vec<(Importance, Option<&BranchTip>, Option<String>)> = Vec::new();
        for tip in tips {
            if let Some(&i) = history.index.get(&tip.sha) {
                let rank = rank(tip.short_name(), default_branch);
                starts.push(((rank, u8::from(tip.is_remote), Reverse(i)), Some(tip), None));
            }
        }
        for (i, commit) in commits.iter().enumerate() {
            for (nth, p) in history.parents[i].iter().skip(1).enumerate() {
                if let Some(p) = *p {
                    let name = merged_name(&commit.subject, nth);
                    let rank = name.as_deref().map_or(UNNAMED, |name| rank(name, None));
                    starts.push(((rank, 2, Reverse(p)), None, name));
                }
            }
        }
        starts.sort_by_key(|(importance, ..)| *importance);
        for ((rank, _, Reverse(i)), tip, name) in starts {
            history.trace(i, rank, tip, name);
        }
        // Tags, a detached HEAD.
        for i in 0..commits.len() {
            history.trace(i, UNNAMED, None, None);
        }
        history
    }

    fn trace(&mut self, start: usize, rank: u8, tip: Option<&BranchTip>, merged: Option<String>) {
        if self.owner[start] != usize::MAX {
            return;
        }
        let id = self.tracks.len();
        let mut commits = Vec::new();
        let mut at = start;
        let (fork, cut) = loop {
            self.owner[at] = id;
            commits.push(at);
            match self.parents[at].first() {
                None => break (None, false),
                Some(None) => break (None, true),
                Some(&Some(parent)) if self.owner[parent] != usize::MAX => {
                    break (Some(parent), false);
                }
                Some(&Some(parent)) => at = parent,
            }
        };

        // `origin/main` ahead of `main` is the same branch, a little further.
        if let (Some(tip), Some(fork)) = (tip, fork) {
            let same = self.owner[fork];
            let track = &mut self.tracks[same];
            if track.live && track.short_name == tip.short_name() && track.commits[0] == fork {
                for &commit in &commits {
                    self.owner[commit] = same;
                }
                commits.append(&mut track.commits);
                track.commits = commits;
                track.newest = tip.name.clone();
                return;
            }
        }
        let name = tip.map(|t| t.name.clone()).or(merged);
        self.tracks.push(Track {
            short_name: tip.map_or_else(String::new, |t| t.short_name().to_string()),
            newest: name.clone().unwrap_or_default(),
            name,
            live: tip.is_some(),
            rank,
            commits,
            fork,
            cut,
        });
    }

    /// Whether a branch of this name is one that others start from.
    pub fn is_shared_line(&self, short_name: &str) -> bool {
        rank(short_name, self.default_branch.as_deref()) <= DEVELOP
    }

    /// The colour of a branch that is not in the drawing.
    pub fn color_of(&self, tip: &BranchTip) -> LaneColor {
        match rank(tip.short_name(), self.default_branch.as_deref()) {
            MAIN => LaneColor::Main,
            DEVELOP => LaneColor::Develop,
            _ => LaneColor::Other(0),
        }
    }

    fn as_parent(&self, track: usize) -> Option<ParentBranch> {
        let track = &self.tracks[track];
        Some(ParentBranch {
            name: track.name.clone()?,
            newest: track.newest.clone(),
            newest_sha: self.shas[track.commits[0]].clone(),
        })
    }

    /// The existing branch this one was started from. `None` for the main one.
    pub fn parent_of(&self, tip: &BranchTip) -> Option<ParentBranch> {
        let Some(&at) = self.index.get(&tip.sha) else {
            // Too old to have been read: all that is left to say is what it adds to the main one.
            return self.trunk.clone().filter(|t| t.name != tip.name);
        };
        let own = |track: &Track| track.live && track.short_name == tip.short_name();
        let mut next = Some(self.owner[at]);
        for _ in 0..=self.tracks.len() {
            let id = next?;
            let track = &self.tracks[id];
            if track.live && !own(track) {
                return self.as_parent(id);
            }
            if track.cut {
                return self.trunk.clone().filter(|_| track.rank != MAIN);
            }
            // The commits of a branch that is gone live on in the one that merged it.
            let merged_into = (!track.live)
                .then(|| self.merged_by.get(&track.commits[0]))
                .flatten()
                .map(|merges| self.owner[merges[0]])
                .filter(|&into| into != id && !own(&self.tracks[into]));
            next = merged_into.or_else(|| track.fork.map(|fork| self.owner[fork]));
        }
        None
    }

    /// How many commits each side has that the other one lacks, unless that goes beyond what was
    /// read.
    pub fn ahead_behind(&self, sha: &str, other: &str) -> Option<(usize, usize)> {
        let reach = |sha: &str| {
            let mut seen = vec![false; self.shas.len()];
            let mut todo = vec![*self.index.get(sha)?];
            while let Some(i) = todo.pop() {
                if !std::mem::replace(&mut seen[i], true) {
                    todo.extend(self.parents[i].iter().flatten());
                }
            }
            Some(seen)
        };
        let (here, there) = (reach(sha)?, reach(other)?);
        let only = |a: &[bool], b: &[bool]| {
            let mut count = 0;
            for i in (0..a.len()).filter(|&i| a[i] && !b[i]) {
                if self.parents[i].contains(&None) {
                    return None;
                }
                count += 1;
            }
            Some(count)
        };
        Some((only(&here, &there)?, only(&there, &here)?))
    }

    /// Draws these commits, in the order they were read. All of them must be known.
    pub fn draw<'a>(&self, shas: impl Iterator<Item = &'a str>) -> Vec<LaneRow> {
        let shown: Vec<usize> = shas
            .filter_map(|sha| self.index.get(sha).copied())
            .collect();
        let mut plan = self.lay_out(&shown, false);
        if plan.width > COMFORTABLE_LANES {
            plan = self.lay_out(&shown, true);
        }
        self.render(&shown, &plan)
    }

    /// Lanes, and what links them. Rows are those of `shown`; one past the last means "goes on".
    fn lay_out(&self, shown: &[usize], share: bool) -> Plan {
        let end = shown.len();
        let row_of: HashMap<usize, usize> =
            shown.iter().enumerate().map(|(row, &c)| (c, row)).collect();
        let merges_of = |commit: usize| {
            self.merged_by
                .get(&commit)
                .into_iter()
                .flatten()
                .filter_map(|merge| row_of.get(merge).copied())
        };

        let mut lanes: Vec<Lane> = Vec::new();
        let mut lane_of_track: HashMap<usize, usize> = HashMap::new();
        for (row, &commit) in shown.iter().enumerate() {
            let id = self.owner[commit];
            let track = &self.tracks[id];
            let lane = *lane_of_track.entry(id).or_insert_with(|| {
                lanes.push(Lane {
                    track: id,
                    // A merged branch hangs from its merge.
                    start: merges_of(commit).min().unwrap_or(row).min(row),
                    commits: Vec::new(),
                    last: row,
                    stop: end,
                    target: None,
                    side: false,
                    column: 0,
                });
                lanes.len() - 1
            });
            let lane = &mut lanes[lane];
            lane.commits.push(row);
            lane.last = row;
            if track.commits.last() == Some(&commit) && !track.cut {
                lane.target = track.fork;
                lane.stop = match track.fork {
                    Some(fork) => row_of.get(&fork).copied().unwrap_or(end),
                    None => row,
                };
            }
        }

        // A branch started from the tip of another one goes straight on from it.
        let mut order: Vec<usize> = (0..lanes.len()).collect();
        order.sort_by_key(|&l| Reverse(lanes[l].commits[0]));
        for upper in order {
            let Some(&row) = lanes[upper].target.and_then(|t| row_of.get(&t)) else {
                continue;
            };
            let lower = lane_of_track[&self.owner[shown[row]]];
            let rank = |l: usize| self.tracks[lanes[l].track].rank;
            let same_group = match rank(upper) {
                MAIN | DEVELOP => false,
                RELEASE => rank(lower) == RELEASE,
                _ => rank(lower) >= TOPIC,
            };
            if same_group
                && lanes[lower].commits.first() == Some(&row)
                && lanes[lower].start >= lanes[upper].start
            {
                let below = std::mem::take(&mut lanes[lower].commits);
                let (last, stop, target) =
                    (lanes[lower].last, lanes[lower].stop, lanes[lower].target);
                // Nothing is left to draw of it.
                (lanes[lower].stop, lanes[lower].target) = (lanes[lower].start, None);
                let lane = &mut lanes[upper];
                lane.commits.extend(below);
                (lane.last, lane.stop, lane.target) = (last, stop, target);
                for lane in lane_of_track.values_mut().filter(|lane| **lane == lower) {
                    *lane = upper;
                }
            }
        }

        let mut links: Vec<Link> = Vec::new();
        for (row, &commit) in shown.iter().enumerate() {
            let own = lane_of_track[&self.owner[commit]];
            for parent in self.parents[commit].iter().skip(1).flatten() {
                let parent_row = row_of.get(parent).copied();
                let joined = lane_of_track
                    .get(&self.owner[*parent])
                    .copied()
                    .filter(|&l| {
                        // Joining a lane says "the next commit below", so it has to be that one.
                        let lane = &lanes[l];
                        lane.start <= row
                            && lane.commits.iter().copied().find(|&r| r > row) == parent_row
                            && (parent_row.is_some() || lane.stop == end)
                    });
                let lane = joined.unwrap_or_else(|| {
                    lanes.push(Lane {
                        track: self.owner[*parent],
                        start: row,
                        commits: Vec::new(),
                        last: row,
                        stop: parent_row.unwrap_or(end),
                        target: Some(*parent),
                        side: true,
                        column: 0,
                    });
                    lanes.len() - 1
                });
                if lane != own {
                    links.push(Link { row, own, lane });
                }
            }
        }

        if share {
            let mut waiting: HashMap<usize, usize> = HashMap::new();
            let mut by_last: Vec<usize> = (0..lanes.len()).collect();
            by_last.sort_by_key(|&l| (lanes[l].last, lanes[l].side));
            for l in by_last {
                let Some(target) = lanes[l].target else {
                    continue;
                };
                let Some(&host) = waiting.get(&target) else {
                    waiting.insert(target, l);
                    continue;
                };
                let row = lanes[l].last;
                if lanes[host].last == row {
                    continue;
                }
                lanes[l].stop = row;
                lanes[l].target = None;
                if lanes[l].side {
                    // Nothing is left of it: the merge goes straight to the shared lane.
                    for link in links.iter_mut().filter(|link| link.lane == l) {
                        link.lane = host;
                    }
                } else {
                    links.push(Link {
                        row,
                        own: l,
                        lane: host,
                    });
                }
            }
        }
        for (l, lane) in lanes.iter().enumerate() {
            if let Some(&owner) = shown.get(lane.stop)
                && lane.target.is_some()
            {
                links.push(Link {
                    row: lane.stop,
                    own: lane_of_track[&self.owner[owner]],
                    lane: l,
                });
            }
        }
        links.retain(|link| link.own != link.lane);

        // The main branch stays on the left, then releases, development and the rest.
        let group = |lane: &Lane| match self.tracks[lane.track].rank {
            _ if lane.side => 3,
            MAIN => 0,
            RELEASE => 1,
            DEVELOP => 2,
            _ => 3,
        };
        let mut order: Vec<usize> = (0..lanes.len())
            .filter(|&l| match lanes[l].side {
                true => lanes[l].stop > lanes[l].last,
                false => !lanes[l].commits.is_empty(),
            })
            .collect();
        order.sort_by_key(|&l| (group(&lanes[l]), lanes[l].start, lanes[l].stop));
        let mut taken: Vec<Vec<(usize, usize)>> = Vec::new();
        let (mut first, mut current) = (0, 0);
        for l in order {
            if group(&lanes[l]) != current {
                current = group(&lanes[l]);
                first = taken.len();
            }
            let (start, stop) = (lanes[l].start, lanes[l].stop);
            let free = |column: &Vec<(usize, usize)>| {
                column.iter().all(|&(from, to)| start > to || stop < from)
            };
            let column = (first..taken.len())
                .find(|&c| free(&taken[c]))
                .unwrap_or_else(|| {
                    taken.push(Vec::new());
                    taken.len() - 1
                });
            taken[column].push((start, stop));
            lanes[l].column = column;
        }
        Plan {
            lanes,
            lane_of_track,
            links,
            width: taken.len(),
        }
    }

    fn render(&self, shown: &[usize], plan: &Plan) -> Vec<LaneRow> {
        const UP: u8 = 1;
        const DOWN: u8 = 2;
        const LEFT: u8 = 4;
        const RIGHT: u8 = 8;
        let color = |lane: &Lane| match self.tracks[lane.track].rank {
            MAIN => LaneColor::Main,
            DEVELOP => LaneColor::Develop,
            _ => LaneColor::Other((lane.column % 3) as u8),
        };

        let mut grid = vec![vec![(0u8, LaneColor::Main); plan.width * 2]; shown.len()];
        for lane in &plan.lanes {
            for row in grid
                .iter_mut()
                .take(lane.stop.min(shown.len()))
                .skip(lane.start + 1)
            {
                row[lane.column * 2] = (UP | DOWN, color(lane));
            }
        }
        // The nearest first: each stretch has the colour of the first lane it leads to.
        let mut links: Vec<&Link> = plan.links.iter().collect();
        links.sort_by_key(|link| {
            plan.lanes[link.own]
                .column
                .abs_diff(plan.lanes[link.lane].column)
        });
        for link in links {
            let lane = &plan.lanes[link.lane];
            let (from, to) = (plan.lanes[link.own].column * 2, lane.column * 2);
            if from == to {
                continue;
            }
            let row = &mut grid[link.row];
            for cell in &mut row[from.min(to) + 1..from.max(to)] {
                // Where lines cross, the lane stays on top.
                if cell.0 == UP | DOWN {
                    continue;
                }
                if cell.0 == 0 {
                    cell.1 = color(lane);
                }
                cell.0 |= LEFT | RIGHT;
            }
            let cell = &mut row[to];
            if cell.0 & (UP | DOWN) == 0 {
                cell.1 = color(lane);
            }
            cell.0 |= if to > from { LEFT } else { RIGHT };
            if lane.stop == link.row {
                cell.0 |= UP;
            } else if lane.start == link.row {
                cell.0 |= DOWN;
            }
        }

        shown
            .iter()
            .zip(grid)
            .map(|(&commit, cells)| {
                let id = self.owner[commit];
                let track = &self.tracks[id];
                let lane = &plan.lanes[plan.lane_of_track[&id]];
                let dot = lane.column * 2;
                let mut cells: Vec<(char, LaneColor)> = cells
                    .into_iter()
                    .map(|(lines, color)| {
                        let drawn = match lines {
                            0 => ' ',
                            l if l == LEFT | RIGHT => '─',
                            l if l == DOWN | LEFT => '╮',
                            l if l == DOWN | RIGHT => '╭',
                            l if l == UP | LEFT => '╯',
                            l if l == UP | RIGHT => '╰',
                            l if l == UP | DOWN | LEFT => '┤',
                            l if l == UP | DOWN | RIGHT => '├',
                            l if l == DOWN | LEFT | RIGHT => '┬',
                            l if l == UP | LEFT | RIGHT => '┴',
                            l if l == UP | DOWN | LEFT | RIGHT => '┼',
                            _ => '│',
                        };
                        (drawn, color)
                    })
                    .collect();
                let is_merge = self.parents[commit].len() > 1;
                cells[dot] = (if is_merge { '○' } else { '●' }, color(lane));
                while cells.last().is_some_and(|cell| cell.0 == ' ') {
                    cells.pop();
                }
                let merged_into = self
                    .merged_by
                    .get(&track.commits[0])
                    .and_then(|merges| merges.first())
                    .and_then(|&merge| {
                        let into = &self.tracks[self.owner[merge]];
                        Some((into.name.clone()?, self.shas[merge].clone()))
                    });
                LaneRow {
                    cells,
                    dot,
                    color: color(lane),
                    branch: track.name.clone(),
                    merged_into,
                }
            })
            .collect()
    }
}

struct Lane {
    track: usize,
    start: usize,
    commits: Vec<usize>,
    /// Below this row, it only leads to its target.
    last: usize,
    stop: usize,
    /// The commit it leads to.
    target: Option<usize>,
    /// Leads a merge to a commit that is not the next one of its lane.
    side: bool,
    column: usize,
}

/// A line on the row of a commit, from its lane to another one.
struct Link {
    row: usize,
    own: usize,
    lane: usize,
}

struct Plan {
    lanes: Vec<Lane>,
    lane_of_track: HashMap<usize, usize>,
    links: Vec<Link>,
    width: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One commit per line: `sha parent parent… | subject`.
    fn log(lines: &str) -> Vec<LogCommit> {
        lines
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(|l| {
                let (ids, subject) = l.split_once('|').unwrap_or((l, ""));
                let mut ids = ids.split_whitespace().map(ToString::to_string);
                LogCommit {
                    sha: ids.next().unwrap(),
                    parents: ids.collect(),
                    subject: subject.trim().to_string(),
                }
            })
            .collect()
    }

    fn tip(name: &str, sha: &str) -> BranchTip {
        BranchTip {
            name: name.to_string(),
            is_remote: name.starts_with("origin/"),
            sha: sha.to_string(),
        }
    }

    fn drawing(rows: &[LaneRow]) -> Vec<String> {
        rows.iter()
            .map(|r| r.cells.iter().map(|c| c.0).collect())
            .collect()
    }

    fn draw(history: &History, commits: &[LogCommit]) -> Vec<LaneRow> {
        history.draw(commits.iter().map(|c| c.sha.as_str()))
    }

    fn parent(history: &History, name: &str, sha: &str) -> Option<String> {
        history.parent_of(&tip(name, sha)).map(|p| p.name)
    }

    #[test]
    fn a_branch_starts_and_ends_on_the_rows_of_commits() {
        let commits = log("
            m3 m2 f2 | Merge pull request #7 from ann/feature/login
            f2 f1
            f1 m1
            m2 m1
            m1
        ");
        let history = History::new(&commits, &[tip("main", "m3")], None);
        let rows = draw(&history, &commits);
        assert_eq!(drawing(&rows), ["○─╮", "│ ●", "│ ●", "● │", "●─╯"]);
        assert_eq!(rows[0].color, LaneColor::Main);
        assert_eq!(rows[4].color, LaneColor::Main);
        // The branch is gone, its name is not.
        assert_eq!(rows[1].branch.as_deref(), Some("feature/login"));
        assert_eq!(
            rows[1].merged_into,
            Some(("main".to_string(), "m3".to_string()))
        );
    }

    #[test]
    fn branches_find_the_one_they_were_started_from_whatever_is_checked_out() {
        // The hotfix is merged in main only, the release in both.
        let commits = log("
            r2 r1
            r1 d3
            x1 d3
            d3 d2 v1 | Merge branch 'release/1.1' into develop
            m3 m2 h1 | Merge branch 'hotfix/timeout'
            h1 m2
            m2 m1 v1 | Merge branch 'release/1.1'
            v1 d2
            o1 d2
            d2 d1
            d1 m1
            m1
        ");
        let tips = [
            tip("feature/retry", "r2"),
            tip("feature/metrics", "x1"),
            tip("develop", "d3"),
            tip("main", "m3"),
            tip("hotfix/timeout", "h1"),
            tip("release/1.1", "v1"),
            tip("feature/old", "o1"),
        ];
        let history = History::new(&commits, &tips, None);
        let of = |name: &str, sha: &str| parent(&history, name, sha);
        assert_eq!(of("main", "m3"), None);
        assert_eq!(of("develop", "d3").as_deref(), Some("main"));
        assert_eq!(of("hotfix/timeout", "h1").as_deref(), Some("main"));
        for (name, sha) in [
            ("feature/retry", "r2"),
            ("feature/metrics", "x1"),
            ("release/1.1", "v1"),
            ("feature/old", "o1"),
        ] {
            assert_eq!(of(name, sha).as_deref(), Some("develop"), "{name}");
        }
        assert_eq!(history.ahead_behind("r2", "d3"), Some((2, 0)));
        assert_eq!(history.ahead_behind("o1", "d3"), Some((1, 2)));
        assert_eq!(history.ahead_behind("v1", "d3"), Some((0, 1)));
        assert_eq!(
            drawing(&draw(&history, &commits)),
            [
                "        ●",
                "        ●",
                "        │ ●",
                "  ╭───○─┴─╯",
                "○─│─╮ │",
                "│ │ ● │",
                "○─┼─╯ │",
                "│ ●   │",
                "│ │   │ ●",
                "│ ╰───●─╯",
                "│     ●",
                "●─────╯",
            ]
        );
    }

    #[test]
    fn main_is_one_branch_here_and_on_the_remote() {
        // Nobody pulled for a while: the branch comes from what is on the remote.
        let commits = log("
            f1 m3
            m3 m2
            m2 m1
            m1
        ");
        let tips = [
            tip("main", "m1"),
            tip("feature/login", "f1"),
            tip("origin/main", "m3"),
        ];
        let history = History::new(&commits, &tips, None);
        let main = history.parent_of(&tips[1]).unwrap();
        assert_eq!(
            (main.name.as_str(), main.newest.as_str()),
            ("main", "origin/main")
        );
        assert_eq!(history.ahead_behind("f1", &main.newest_sha), Some((1, 0)));
        assert_eq!(drawing(&draw(&history, &commits)), ["  ●", "●─╯", "●", "●"]);

        // A default branch of another name, and one that forked from it long ago.
        let history = History::new(
            &log("n1 n0"),
            &[tip("origin/next", "n1"), tip("old", "gone")],
            Some("next"),
        );
        let next = Some("origin/next".to_string());
        assert_eq!(parent(&history, "old", "gone"), next);
        assert_eq!(parent(&history, "origin/next", "n1"), None);
        assert_eq!(history.ahead_behind("gone", "n1"), None);
    }

    #[test]
    fn a_branch_can_start_from_another_one() {
        let commits = log("
            b1 a2
            a2 a1
            a1 m1
            m1
        ");
        let tips = [tip("main", "m1"), tip("ui-tests", "b1"), tip("ui", "a2")];
        let history = History::new(&commits, &tips, None);
        assert_eq!(parent(&history, "ui-tests", "b1").as_deref(), Some("ui"));
        assert_eq!(parent(&history, "ui", "a2").as_deref(), Some("main"));
        let rows = draw(&history, &commits);
        assert_eq!(drawing(&rows), ["  ●", "  ●", "  ●", "●─╯"]);
        assert_eq!(rows[0].branch.as_deref(), Some("ui-tests"));
        assert_eq!(rows[1].branch.as_deref(), Some("ui"));
    }

    #[test]
    fn counts_are_given_only_when_they_are_sure() {
        let history = History::new(&log("a1 m2\n m2 m1\n b1 older"), &[], None);
        assert_eq!(history.ahead_behind("a1", "m2"), Some((1, 0)));
        assert_eq!(history.ahead_behind("b1", "a1"), None);
        assert_eq!(history.ahead_behind("a1", "unknown"), None);
    }

    #[test]
    fn merges_name_the_branch_they_brought_in() {
        for (subject, nth, expected) in [
            (
                "Merge pull request #12 from ann/fix/login",
                0,
                Some("fix/login"),
            ),
            ("Merge pull request #12 from ann/main", 0, Some("ann/main")),
            ("Merge branch 'fix/login' into 'main'", 0, Some("fix/login")),
            ("Merge remote-tracking branch 'origin/fix'", 0, Some("fix")),
            (
                "Merged in fix/login (pull request #3)",
                0,
                Some("fix/login"),
            ),
            ("Merge branches 'a', 'b' and 'c'", 2, Some("c")),
            ("Merge branch 'main' of github.com:ann/app", 0, None),
            ("Merge branch 'main' into fix/login", 0, None),
            ("Merge branch '", 0, None),
            ("fix: login", 0, None),
        ] {
            assert_eq!(merged_name(subject, nth).as_deref(), expected, "{subject}");
        }
    }

    /// From each commit, the lanes and the links of its row lead to its parents and to no other.
    fn assert_leads_to_parents(history: &History, shown: &[usize], share: bool) {
        let plan = history.lay_out(shown, share);
        for (row, &commit) in shown.iter().enumerate() {
            let next = |lane: usize| {
                let lane = &plan.lanes[lane];
                match lane.commits.iter().find(|&&r| r > row) {
                    Some(&next) => Some(shown[next]),
                    None => lane.target,
                }
            };
            let own = plan.lane_of_track[&history.owner[commit]];
            let mut led: Vec<usize> = next(own).into_iter().collect();
            led.extend(
                plan.links
                    .iter()
                    .filter(|link| link.row == row && plan.lanes[link.lane].stop != row)
                    .filter_map(|link| next(link.lane)),
            );
            led.sort_unstable();
            let mut parents: Vec<usize> =
                history.parents[commit].iter().flatten().copied().collect();
            parents.sort_unstable();
            assert_eq!(led, parents, "row {row}, shared {share}: {shown:?}");
        }
    }

    /// Any history: every line leads somewhere, and every commit has its row.
    #[test]
    fn lines_never_stop_in_the_middle_of_nowhere() {
        let mut seed = 7u64;
        let mut random = |below: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % below.max(1)
        };
        for round in 0..400 {
            let n = 2 + random(40);
            let mut commits: Vec<LogCommit> = Vec::new();
            for i in 0..n {
                // Some parents are beyond what was read.
                let mut parents = Vec::new();
                for _ in 0..[1, 1, 1, 2, 2, 3, 0][random(7)] {
                    let parent = format!("c{}", i + 1 + random(6));
                    if !parents.contains(&parent) {
                        parents.push(parent);
                    }
                }
                commits.push(LogCommit {
                    sha: format!("c{i}"),
                    parents,
                    subject: String::new(),
                });
            }
            let names = [
                "main",
                "develop",
                "origin/main",
                "release/1",
                "a",
                "b",
                "origin/b",
                "c",
            ];
            let tips: Vec<BranchTip> = names[..random(names.len() + 1)]
                .iter()
                .map(|name| tip(name, &format!("c{}", random(n))))
                .collect();
            let history = History::new(&commits, &tips, None);
            for t in &tips {
                if let Some(parent) = history.parent_of(t) {
                    assert_ne!(parent.name, t.name, "round {round}");
                }
            }
            // The whole history, then only what the first commit leads to.
            let mut reached = vec![false; n];
            reached[0] = true;
            for i in 0..n {
                for p in history.parents[i].iter().flatten() {
                    reached[*p] |= reached[i];
                }
            }
            for only_reached in [false, true] {
                let shown: Vec<&str> = (0..n)
                    .filter(|&i| reached[i] || !only_reached)
                    .map(|i| commits[i].sha.as_str())
                    .collect();
                let rows = history.draw(shown.iter().copied());
                assert_eq!(rows.len(), shown.len());
                let indices: Vec<usize> = shown.iter().map(|sha| history.index[*sha]).collect();
                for share in [false, true] {
                    assert_leads_to_parents(&history, &indices, share);
                }
                let drawn = drawing(&rows);
                let picture = drawn.join("\n");
                let at = |row: usize, col: usize| {
                    drawn
                        .get(row)
                        .map_or(' ', |l| l.chars().nth(col).unwrap_or(' '))
                };
                for (row, line) in drawn.iter().enumerate() {
                    assert_eq!(
                        line.chars().filter(|c| "●○".contains(*c)).count(),
                        1,
                        "{picture}"
                    );
                    for (col, c) in line.chars().enumerate() {
                        let here = format!("round {round}, row {row}, column {col}:\n{picture}");
                        if "│╯╰┤├┴┼".contains(c) {
                            assert!(row > 0 && "│╮╭┤├┬┼●○".contains(at(row - 1, col)), "{here}");
                        }
                        if "│╮╭┤├┬┼".contains(c) && row + 1 < drawn.len() {
                            assert!("│╯╰┤├┴┼●○".contains(at(row + 1, col)), "{here}");
                        }
                        if "─╮╯┤┬┴┼".contains(c) {
                            assert!(col > 0 && "─╭╰├┬┴┼●○│".contains(at(row, col - 1)), "{here}");
                        }
                        if "─╭╰├┬┴┼".contains(c) {
                            assert!("─╮╯┤┬┴┼●○│".contains(at(row, col + 1)), "{here}");
                        }
                    }
                }
            }
        }
    }
}
