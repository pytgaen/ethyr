# Git Control Tower & Staging

ethyr brings lightweight Git awareness directly into `[2] Files` — both on local
repositories and on remote repositories over SSH without installing anything on
the server.

## Git Radar

Whenever the active pane sits inside a Git repository, the pane header displays
branch, ahead/behind counts, dirty status, worktrees, and current tag. File rows
display status markers (`M`, `A`, `?`, `D`, `•`), and pressing `F` opens a
direct diff against `HEAD`.

Submodules count as changed when they point to another commit, not when files
inside them changed.

### `⚠ untrusted` repositories

Some repositories define commands that Git runs whenever it compares files
(git-crypt, custom filters, or a trap in an archive you downloaded). ethyr does
not run them on its own: the header shows `⚠ untrusted` and the changes stay
hidden. Press `G` to see the exact commands, then `y` if you know where the
repository comes from. ethyr remembers your answer and asks again only if the
commands change. See the [security model](../reference/security.md).

## Git Control Tower (`G`)

Press `G` in `[2] Files` to open the 5-tab Control Tower:

1. **`[1] Graph`:** one row per commit, and one lane per branch. `main` (or
   `master`, `trunk`, or the default branch of the remote) stays on the left.
   `○` is a merge, `◉` is where you are, and `[main ≡]` is on the same commit
   here and on the remote. The details name the branch a commit was made on, even
   once it was merged and deleted, when the merge message tells it. `a` shows the
   current branch only. Older commits are read as you scroll. A filter (`/`)
   searches the commits that were read, then older ones when you press `↓` on the
   last match.
2. **`[2] Branches`:** each branch under the one it was started from.
   *On origin* tells what is left to push or to pull. *Own work* tells what the
   branch adds to the one above, or that it is already in it (`✓ in develop`).
   Below, the commits and files that it adds, and nothing else. Switch local or
   remote-tracking branches (`c`), fetch all remotes with prune (`f`),
   fast-forward pull (`P`, `git pull --ff-only`, guarded on protected hosts),
   create (`n`), delete (`d`), or refresh (`F5`).
3. **`[3] Worktrees`:** jump into a worktree (`Enter`), open it side-by-side in
   dual-pane (`=`), or remove it (`d`).
4. **`[4] Tags / CP`:** create non-destructive **Checkpoints** (`K`) and restore
   files from them (`R`), plus inspect tags. A checkpoint holds modified, staged
   and new files, but not ignored ones, nor the files of submodules and nested
   repositories: ethyr warns when one of them has changes. A submodule that
   defines its own Git commands is only checked once you have accepted them, by
   opening it in Files. A checkpoint stays in the repository, under
   `refs/ethyr/checkpoints/`, which an ordinary push does not send. To bring
   everything back without ethyr: `git stash apply refs/ethyr/checkpoints/<name>`.
5. **`[5] Dirty` (AI Review):** review modified/untracked files with
   `⚠ SENSITIVE` alerts for secrets/env/key patterns, stage or revert changes,
   and show the dirty files (`p`) in the active file pane.

From `[2]`, `[3]` or `[4]`, `1` opens the graph on the commit of the selected
branch, worktree, tag or checkpoint.

Below each list, the changed files: `F` compares one, `v` reads it as it is in
the selected version, or as it was before it was deleted.

!!! note "100% local — no LLM or network telemetry"
    ethyr's **AI Review** and basket context-export shortcuts (`@`, `A`, `g`)
    are completely local: they only inspect files you select and copy formatted
    Markdown/diff context to your clipboard. ethyr never calls an AI API or
    sends code over the network.

!!! note "Where a branch comes from is a deduction"
    Git does not record it. As [git-graph](https://github.com/git-bahn/git-graph)
    does, ethyr gives each commit to the most important branch that leads to it:
    `main`, then `develop`, then the others. A branch merged by *squash* has
    commits that `main` does not have, so it does not count as merged. It often
    shows as `deleted` on the remote.

### Free `Base..Target` comparison (`b`)

Press `b` inside the Control Tower to compare arbitrary refs (`tag..tag`,
`main..branch`, `checkpoint..HEAD`) and open changed files in the built-in diff
viewer (`F`).

## Basket (`t` / `Ctrl+T`)

Collect files across directories (`t` adds or removes the current file, `Ctrl+T`
opens the basket) to export context cleanly. It is not the staging area of Git:

- `@`: copy `@path` references to clipboard.
- `A`: copy a Markdown code bundle with estimated token count (computed off the
  UI thread with strict per-file size limits).
- `g`: copy `git diff HEAD` for the files of the basket.
