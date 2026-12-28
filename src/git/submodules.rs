//! Submodules with changes a checkpoint does not hold.
//!
//! A checkpoint records which commit each submodule is at, and none of its files. Finding out
//! which ones have uncommitted changes means running `git status` in them, and so the content
//! filters each of them defines: see [`super::trust`].

use super::*;

/// The index of a big repository is long to list, and only its submodules matter here.
const MAX_INDEX_LISTING: usize = 64 * 1024 * 1024;

/// Submodules a checkpoint does not fully hold, by path from the root of the repository.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Submodules {
    pub unsaved: Vec<String>,
    /// Those that would run commands nobody has accepted.
    pub unchecked: Vec<String>,
    /// Why the others are not known.
    pub error: Option<String>,
}

/// A submodule, with the commands it defines.
#[derive(Debug, Default, PartialEq, Eq)]
struct Submodule {
    root: String,
    commands: Vec<String>,
}

impl Submodules {
    pub(super) async fn find(target: &GitTarget, trusted: &TrustedRepos) -> Self {
        match Self::check(target, trusted).await {
            Ok(found) => found,
            Err(error) => Self {
                error: Some(error),
                ..Self::default()
            },
        }
    }

    async fn check(target: &GitTarget, trusted: &TrustedRepos) -> Result<Self, String> {
        let (top, found) = match target {
            GitTarget::Local { dir } => list_local(dir).await?,
            GitTarget::Remote { .. } => parse_list(&run_read_only(target, &list_script()).await?),
        };
        let name = |root: &str| {
            let inside = root.strip_prefix(&top).unwrap_or(root);
            inside.trim_start_matches('/').to_string()
        };
        let (allowed, refused): (Vec<_>, Vec<_>) = found
            .into_iter()
            .partition(|sub| trusted.covers(&target.trust_key(&sub.root), &sub.commands));
        let mut out = Self {
            unchecked: refused.iter().map(|sub| name(&sub.root)).collect(),
            ..Self::default()
        };
        if allowed.is_empty() {
            return Ok(out);
        }
        let states = match target {
            GitTarget::Local { .. } => local_states(&allowed).await,
            GitTarget::Remote { .. } => run_read_only(target, &states_script(&allowed)).await?,
        };
        for line in states.lines() {
            match line.split_once('\t') {
                Some(("CHANGED", root)) => out.unsaved.push(name(root)),
                Some(("UNKNOWN", root)) => {
                    out.error = Some(format!("cannot read {}", name(root)));
                }
                _ => {}
            }
        }
        Ok(out)
    }

    /// What to add to the message about the checkpoint, empty when nothing is missing.
    pub(super) fn warning(&self) -> String {
        let mut out = String::new();
        for (names, what) in [
            (&self.unsaved, "changes inside are not saved"),
            (
                &self.unchecked,
                "not checked, it defines its own Git commands",
            ),
        ] {
            if let Some((first, others)) = names.split_first() {
                out.push_str(&format!(" — ⚠ submodule {first}"));
                if !others.is_empty() {
                    out.push_str(&format!(" and {} more", others.len()));
                }
                out.push_str(&format!(": {what}"));
            }
        }
        if let Some(error) = &self.error {
            let error = error.lines().next().unwrap_or_default();
            out.push_str(&format!(" — ⚠ submodules not checked: {error}"));
        }
        out
    }
}

async fn run_read_only(target: &GitTarget, script: &str) -> Result<String, String> {
    run_shell_in_target(target, GitMode::ReadOnly, script, GIT_TIMEOUT_SECS).await
}

async fn read_local(dir: &str, args: &[&str]) -> Result<String, String> {
    run_local_git(
        dir,
        GitMode::ReadOnly,
        &[],
        args,
        GIT_TIMEOUT_SECS,
        MAX_INDEX_LISTING,
    )
    .await
}

/// Root of the repository, and all its submodules, those of submodules included.
async fn list_local(dir: &str) -> Result<(String, Vec<Submodule>), String> {
    let top = read_local(dir, &["rev-parse", "--show-toplevel"]).await?;
    let top = top.trim_end_matches(['\r', '\n']).to_string();
    let mut found = Vec::new();
    let mut parents = vec![top.clone()];
    while let Some(parent) = parents.pop() {
        let index = match read_local(&parent, &["ls-files", "-s", "-z"]).await {
            Err(err) if parent == top => return Err(err),
            // Its state will tell that it cannot be read.
            index => index.unwrap_or_default(),
        };
        for entry in index.split('\0') {
            // `<mode> <id> <stage>\t<path>`
            let Some((_, path)) = entry
                .split_once('\t')
                .filter(|_| entry.starts_with(ops::NESTED_REPOSITORY))
            else {
                continue;
            };
            let root = format!("{parent}/{path}");
            if !Path::new(&root).join(".git").exists() {
                continue; // not cloned
            }
            let commands = repo_commands(Path::new(&root)).await;
            found.push(Submodule {
                commands: commands.lines().filter_map(parse_repo_command).collect(),
                root: root.clone(),
            });
            parents.push(root);
        }
    }
    found.sort_by(|a, b| a.root.cmp(&b.root));
    found.dedup(); // listed several times during a merge
    Ok((top, found))
}

/// [`list_local`] for a server. See [`parse_list`].
fn list_script() -> String {
    format!(
        r#"{repo_commands}
list() (
  git -C "$1" ls-files -s -z | tr '\000' '\n' | grep '^{nested} ' |
    while read -r mode id stage path; do
      [ -e "$1/$path/.git" ] || continue
      printf 'SUBMODULE\t%s\n' "$1/$path"
      repo_commands "$1/$path"
      list "$1/$path"
    done
)
top=$(git rev-parse --show-toplevel) || exit 1
printf 'TOP\t%s\n' "$top"
list "$top"
exit 0
"#,
        repo_commands = trust::repo_commands_fn(),
        nested = ops::NESTED_REPOSITORY,
    )
}

fn parse_list(out: &str) -> (String, Vec<Submodule>) {
    let mut top = String::new();
    let mut found: Vec<Submodule> = Vec::new();
    for line in out.lines() {
        if let Some(path) = line.strip_prefix("TOP\t") {
            top = path.to_string();
        } else if let Some(root) = line.strip_prefix("SUBMODULE\t") {
            found.push(Submodule {
                root: root.to_string(),
                commands: Vec::new(),
            });
        } else if let Some(sub) = found.last_mut() {
            sub.commands.extend(parse_repo_command(line));
        }
    }
    found.sort_by(|a, b| a.root.cmp(&b.root));
    found.dedup(); // listed several times during a merge
    (top, found)
}

/// Each submodule is listed by itself: the state of those inside does not count.
const STATUS: [&str; 3] = ["status", "--porcelain", "--ignore-submodules=dirty"];

/// `CHANGED` or `UNKNOWN`, a tab and the root of the submodule, for those concerned.
async fn local_states(submodules: &[Submodule]) -> String {
    let mut out = String::new();
    for Submodule { root, .. } in submodules {
        match read_local(root, &STATUS).await {
            Ok(changes) if changes.is_empty() => {}
            Ok(_) => out.push_str(&format!("CHANGED\t{root}\n")),
            Err(_) => out.push_str(&format!("UNKNOWN\t{root}\n")),
        }
    }
    out
}

/// [`local_states`] for a server.
fn states_script(submodules: &[Submodule]) -> String {
    let checks: String = submodules
        .iter()
        .map(|sub| format!("check {}\n", sh_quote(&sub.root)))
        .collect();
    format!(
        r#"
check() {{
  if changes=$(git -C "$1" {status} 2>/dev/null); then
    [ -z "$changes" ] || printf 'CHANGED\t%s\n' "$1"
  else
    printf 'UNKNOWN\t%s\n' "$1"
  fi
}}
{checks}exit 0
"#,
        status = STATUS.join(" "),
    )
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// `app` with the submodules `lib` and `tools/fmt`, the latter with a submodule `deep`.
    struct Tree {
        dir: tempfile::TempDir,
    }

    impl Tree {
        fn new() -> Self {
            let tree = Self {
                dir: tempfile::tempdir().unwrap(),
            };
            for name in ["src-lib", "src-fmt", "src-deep", "app"] {
                std::fs::create_dir(tree.dir.path().join(name)).unwrap();
                tree.git(name, &["init", "-q", "-b", "main"]);
                tree.write(name, "a.txt", "one\n");
                tree.commit(name);
            }
            tree.git(
                "src-fmt",
                &["submodule", "--quiet", "add", "../src-deep", "deep"],
            );
            tree.commit("src-fmt");
            for (from, to) in [("../src-lib", "lib"), ("../src-fmt", "tools/fmt")] {
                tree.git("app", &["submodule", "--quiet", "add", from, to]);
            }
            tree.git(
                "app",
                &["submodule", "--quiet", "update", "--init", "--recursive"],
            );
            tree.commit("app");
            tree
        }

        fn root(&self) -> String {
            let root = std::fs::canonicalize(self.dir.path()).unwrap();
            root.to_string_lossy().into_owned()
        }

        fn write(&self, repo: &str, name: &str, text: &str) {
            std::fs::write(self.dir.path().join(repo).join(name), text).unwrap();
        }

        fn git(&self, repo: &str, args: &[&str]) {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(self.dir.path().join(repo))
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(["-c", "protocol.file.allow=always"])
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "git {args:?}: {out:?}");
        }

        fn commit(&self, repo: &str) {
            self.git(repo, &["add", "-A"]);
            self.git(repo, &["commit", "-qm", "commit"]);
        }

        /// Both ways, from a directory inside `app`: they must agree.
        async fn check(&self, trusted: &TrustedRepos) -> Submodules {
            let dir = format!("{}/app/tools", self.root());
            let target = GitTarget::Local { dir: dir.clone() };
            let local = list_local(&dir).await.unwrap();
            let remote = run_read_only(&target, &list_script()).await.unwrap();
            assert_eq!(local, parse_list(&remote));

            let allowed: Vec<_> = local
                .1
                .into_iter()
                .filter(|sub| trusted.covers(&sub.root, &sub.commands))
                .collect();
            let remote = run_read_only(&target, &states_script(&allowed)).await;
            assert_eq!(local_states(&allowed).await, remote.unwrap());
            Submodules::find(&target, trusted).await
        }
    }

    #[tokio::test]
    async fn submodules_with_changes_are_named() {
        let tree = Tree::new();
        let trusted = TrustedRepos::default();
        assert_eq!(tree.check(&trusted).await, Submodules::default());
        assert_eq!(Submodules::default().warning(), "");

        tree.write("app/lib", "a.txt", "two\n");
        tree.write("app/tools/fmt/deep", "new file", "new\n");
        // A change of the repository itself is in the checkpoint.
        tree.write("app", "a.txt", "two\n");
        let found = tree.check(&trusted).await;
        assert_eq!(found.unsaved, ["lib", "tools/fmt/deep"]);
        assert!(found.unchecked.is_empty(), "{found:?}");
        let warning = found.warning();
        assert_eq!(
            warning,
            " — ⚠ submodule lib and 1 more: changes inside are not saved"
        );

        // A submodule that was moved to another commit, everything in it committed, is saved.
        tree.commit("app/lib");
        tree.commit("app/tools/fmt/deep");
        assert_eq!(tree.check(&trusted).await.unsaved, ["tools/fmt"]);
    }

    #[tokio::test]
    async fn a_submodule_runs_nothing_that_was_not_accepted() {
        let tree = Tree::new();
        let proof = tree.dir.path().join("executed");
        let filter = format!("touch {}; cat", proof.display());
        tree.write("app/lib", ".gitattributes", "*.txt filter=x\n");
        tree.commit("app/lib");
        tree.git("app/lib", &["config", "filter.x.clean", &filter]);
        tree.write("app/lib", "a.txt", "two\n");

        let mut trusted = TrustedRepos::default();
        let found = tree.check(&trusted).await;
        assert!(!proof.exists());
        assert_eq!(
            (found.unchecked.as_slice(), found.unsaved.len()),
            (&["lib".to_string()][..], 0)
        );
        let warning = found.warning();
        assert!(
            warning.starts_with(" — ⚠ submodule lib: not checked"),
            "{warning}"
        );

        let root = format!("{}/app/lib", tree.root());
        trusted.trust(root, vec![format!("filter.x.clean = {filter}")]);
        assert_eq!(tree.check(&trusted).await.unsaved, ["lib"]);
        assert!(proof.exists());
    }

    #[tokio::test]
    async fn not_being_able_to_look_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let target = GitTarget::Local {
            dir: dir.path().to_string_lossy().into_owned(),
        };
        let found = Submodules::find(&target, &TrustedRepos::default()).await;
        let warning = found.warning();
        assert!(
            warning.starts_with(" — ⚠ submodules not checked: "),
            "{warning}"
        );

        // One that is damaged does not hide the others.
        let tree = Tree::new();
        tree.write("app/lib", "a.txt", "two\n");
        tree.write("app/tools/fmt", ".git", "gitdir: nowhere\n");
        let found = tree.check(&TrustedRepos::default()).await;
        assert_eq!(found.unsaved, ["lib"]);
        assert_eq!(found.error.as_deref(), Some("cannot read tools/fmt"));
    }
}
