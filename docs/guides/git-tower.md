# Git Control Tower & Staging

ethyr brings lightweight Git awareness directly into `[2] Files` — both on local
repositories and on remote repositories over SSH without installing anything on
the server.

## Git Radar

Whenever the active pane sits inside a Git repository, the pane header displays
branch, ahead/behind counts, dirty status, worktrees, and current tag. File rows
display status markers (`M`, `A`, `?`, `D`, `•`), and pressing `F` opens a
direct diff against `HEAD`.

## Git Control Tower (`G`)

Press `G` in `[2] Files` to open the 5-tab Control Tower:

1. **`[1] Graph`:** compact commit graph with branch, tag, and worktree
   (`[wt:…]`) badges.
2. **`[2] Branches`:** switch local or remote-tracking branches (`c`), fetch
   all remotes with prune (`f`), fast-forward pull (`P`, `git pull --ff-only`,
   guarded on protected hosts), create (`n`), delete (`d`), or refresh (`F5`).
3. **`[3] Worktrees`:** jump into a worktree (`Enter`), open it side-by-side in
   dual-pane (`=`), or remove it (`d`).
4. **`[4] Tags / CP`:** create non-destructive **Checkpoints** (`K`) and restore
   them (`R`), plus inspect tags.
5. **`[5] Dirty` (AI Review):** review modified/untracked files with
   `⚠ SENSITIVE` alerts for secrets/env/key patterns, stage or revert changes,
   and panelize dirty files (`p`) into the active file pane.

!!! note "100% local — no LLM or network telemetry"
    ethyr's **AI Review** and Staging context-export shortcuts (`@`, `A`, `g`)
    are completely local: they only inspect files you select and copy formatted
    Markdown/diff context to your clipboard. ethyr never calls an AI API or
    sends code over the network.

### Free `Base..Target` comparison (`b`)

Press `b` inside the Control Tower to compare arbitrary refs (`tag..tag`,
`main..branch`, `checkpoint..HEAD`) and open changed files in the built-in diff
viewer (`F`).

## Multi-folder Staging Area (`t` / `Ctrl+T`)

Stage files across multiple directories (`t` adds/toggles the current file,
`Ctrl+T` opens the Staging modal) to export context cleanly:

- `@`: copy `@path` references to clipboard.
- `A`: copy a Markdown code bundle with estimated token count (computed off the
  UI thread with strict per-file size limits).
- `g`: copy `git diff HEAD` for staged paths.
