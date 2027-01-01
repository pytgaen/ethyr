# Files, SFTP & Rsync

The `[2] Files` tab adapts automatically to your terminal width and connection
state.

## Adaptive layouts

- **Disconnected:** full-width local file explorer. Press `p` (or set
  `sftp.local_dual_pane = true`) for a **local ↔ local** dual-pane commander
  with copy, move, folder diff (`D`), file diff (`F`), and local rsync (`y`).
- **Connected (`f` from Hosts or `ethyr file open host[:/path]`):** automatic
  **local ↔ remote SFTP** dual-pane.
  - Press **`p`** while connected to open a **remote ↔ remote** dual-pane on
    the same server (`Remote A:dir1 ↔ Remote A:dir2`), with fast server-side
    move, streaming copy, and remote-to-remote file diff (`F`).
  - Press **`H`** to open the **Pane Host Picker** and connect a different host
    on either pane (**Remote A ↔ Remote B** server-to-server copy/move/diff) or
    switch a pane back to `[Local filesystem]`.
  - Press `x` to disconnect the active remote pane or `F5` to reconnect to the
    same remote directory.
  - When a host cannot be reached, its pane says why: `Enter` tries again, `Esc`
    closes the pane.
- **Basket (`t` / `Ctrl+T`):** collects files across directories; it follows you
  when you switch panes and displays its exact
  destination (`→ Dest`) in `Ctrl+T` across single-pane local, local ↔ local,
  local ↔ remote, and remote ↔ remote modes.
- **Narrow terminals (`< 80` cols):** displays one pane at a time (`Tab`
  switches active pane).

## Interactive SFTP authentication (ControlMaster)

If non-interactive SFTP fails due to a password, key passphrase, or 2FA prompt,
ethyr offers interactive OpenSSH authentication inside a private `0700`
ControlMaster socket directory (`sftp.interactive_auth = true`,
`sftp.control_persist_seconds = 300`).

## One connection per host

On Linux and macOS, everything Files does on a host goes through the connection
it opened: Git status and commands, recursive search, directory sizes and file
actions. You log in once, and touch a security key once. The connection closes
when you leave the host, after the transfers and commands still using it.

If `~/.ssh/config` already sets a `ControlPath` for the host, ethyr leaves
connection sharing to your configuration. On Windows, OpenSSH cannot share
connections, so each of these commands opens its own.

## Navigation, filtering & commander actions

- **Fast filter (`/`):** fuzzy-matched and score-sorted, supporting prefixes:
  `d:` directories, `f:` files, `g:` Git-dirty, `>10M` / `<500K` size filters,
  and `!pattern` exclusions.
- **Path jump (`g`):** pre-selected path for fast erase, `Right` to extend,
  `Tab` for local completion.
- **Marks & selection:** `Space` toggle mark, `+` glob select, `-` unmark,
  `*` mark all or invert marks, `Esc` clear them.
- **Commander utilities:** equalize panes (`=`), swap local panes (`Ctrl+U`),
  copy full path (`Y`), bookmarks (`b` / `Ctrl+B`), shell `cd` on quit
  (`Alt+Enter`, when started with `ety`).
- **File actions (`!`):** run file snippets from `~/.config/ethyr/snippets.json`
  or ad-hoc `!cmd` with single-pass shell-quoted placeholders (`{path}`,
  `{name}`, `{stem}`, `{dir}`, `{other_dir}`, `{files}`).

## Preview, diff, find & disk usage

- **Preview (`Enter` or `v` on a file):** syntax-highlighted text viewer with inline search (`/` +
  `n`/`N`), text/hex toggle (`h`), and live `tail -f` follow (`f`) on both local
  and remote SFTP files.
- **Content diff (`F`):** unified or side-by-side (`s`), compact/full context
  (`c`), and hunk navigation (`n`/`N`). Works between dual-pane files or against
  Git `HEAD`.
- **Recursive find (`f`):** search by filename glob and/or
  content grep locally or over SSH; results populate the active pane (`Enter`
  jumps to parent directory, `Esc` goes back to the directory).
- **Disk usage (`w`):** measures the space that folders take on the disk, like
  `du`, in the background (`Ctrl+X` stops it), adds proportional bars and puts
  the largest first. Hidden files that are not shown are added up in a
  `[hidden]` line; `≥` marks a total where some folders are not counted.

## Transfers & Rsync sync / watch

- **Copy / Move:** `c`/`u` quick copy, `C` copy with permission/timestamp
  options, `m` move, `a` new file, `N` new directory, `r` rename, `d` delete,
  `M` `chmod`. Overwrite confirmation is always enforced on protected hosts.
  - Small files are copied up to 8 at a time over the same connection, fewer on
    a slow link, so that you can keep browsing. Big files go one by one.
  - A move between two servers removes the originals once everything is copied:
    if it fails or you cancel it, they are all still there.
- **Rsync (`y`):** works for local ↔ remote and local ↔ local dual-pane.
  Supports dry-run (`n`, immediately runnable with `Enter`), `--delete` (`x`),
  update/newer-kept (`u`, flagged `▲`), separate permissions (`p`) and
  timestamps (`t`), and **Watch mode (`w`)**.
  - Press `Esc` to hide the sync window while it continues running; `y` reopens
    it; `Ctrl+X` stops it.
  - Watch mode never deletes more than 50 entries automatically without
    confirmation and aborts if the source directory becomes empty.
