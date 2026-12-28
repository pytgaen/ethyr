# Keybindings

Most TUI shortcuts are remappable interactively via **`,`** -> **Keybindings**
or in `~/.config/ethyr/config.toml` under `[keybindings.<scope>]`. Collision
checks prevent conflicting bindings within the same scope (including reserved
navigation keys).

All footer hints and Help overlays (`?`) display your active custom bindings
automatically.

## Global

| Default key | Action |
| --- | --- |
| `1` / `2` / `3` / `4` | Switch tabs (`Hosts`, `Files`, `Tunnels`, `Snippets`) |
| `Ctrl+P` / `F7` | Open Command Palette: search any action, or type the name of a host to connect to it |
| `Ctrl+R` | Open Connection History |
| `F5` | Refresh current view (or reconnect lost SFTP pane) |
| `,` / `F9` | Open Settings & Keybindings |
| `F8` | Cycle color themes |
| `?` / `F1` | Toggle Help: the keys of the current tab first (`/` searches by word or by key) |
| `Esc` | Close a window, or clear a filter or marks; never changes tab, never quits |
| `q` | Quit (confirms if tunnels/transfers are active or `confirm_quit = true`) |

## `[1] Hosts`

| Default key | Action |
| --- | --- |
| `Enter` / `s` | Connect via SSH, then come back to ethyr |
| `f` | Open dual-pane SFTP on selected host |
| `A` / `S` | Attach or pick remote `tmux` session |
| `/` | Filter (`tag:`, `user:`, `host:`, `ts:on\|off`) |
| `g` | Filter by tag |
| `*` | Pin / unpin host |
| `Space` | Mark host for batch snippet runs |
| `p` / `P` | Ping selected / ping all hosts |
| `i` | Fetch live host telemetry |
| `a` / `e` (`F4`) / `d` | Add / edit / delete host in `~/.ssh/config` |
| `E` | Edit raw `~/.ssh/config` |
| `c` | Copy SSH public key (`ssh-copy-id`) |
| `L` / `R` | Cycle global / per-host route policy |
| `o` / `O` / `I` (`F6`) | Sort / group / fold Inspector |

## `[2] Files`

| Default key | Action |
| --- | --- |
| `Enter` | Open directory, or preview file |
| `Tab` | Switch active pane |
| `p` / `F6` | Toggle dual-pane (Local↔Local / Remote↔Remote) |
| `/` | Fuzzy filter (`d:`, `f:`, `g:`, `>10M`, `<500K`, `!excl`) |
| `f` | Find files recursively, results shown in the pane (`Esc` exits) |
| `g` | Jump to path (`Tab` local completion) |
| `v` | Preview file (`/` search, `h` hex, `f` follow) |
| `e` (`F4`) / `E` (`Shift+F4`) | Edit in built-in mini-editor / external `$EDITOR` |
| `F` | Diff file (against opposite pane or Git `HEAD`) |
| `D` | Diff directories between panes |
| `c` (or `u`) / `C` / `m` | Copy / Copy with options / Move across panes |
| `y` | Rsync sync & watch modal |
| `a` (or `n`) / `N` / `r` (`F2`) / `d` / `M` | New file / New dir / Rename / Delete / `chmod` |
| `Space` / `+` / `-` | Mark / Glob mark / Glob unmark |
| `*` | Mark all, or invert the marks if there are any (`Esc` clears them) |
| `w` | Disk usage of the directory: size of each folder (`du`), largest first |
| `b` / `Ctrl+B` | Bookmarks |
| `t` / `Ctrl+T` | Add file to the basket / Open the basket (`@`, `A`, `g`) |
| `G` | Open Git Control Tower (first in the footer inside a repository) |
| `!` | Run file snippet or ad-hoc `!cmd` |
| `=` / `Ctrl+U` / `Y` | Equalize panes / Swap local panes / Copy path |
| `F5` / `x` / `Ctrl+X` | Refresh (or reconnect) / Disconnect / Cancel background op |
| `Alt+Enter` | Quit and `cd` into active local dir (when started with `ety`) |

## Windows

A window (Git Control Tower, preview, basket, settings…) shows its main keys at
the bottom, as many as fit. `?` lists all of them, or `F1` where you type text.

## Actions without a default key

Some actions are only in the Command Palette (`Ctrl+P`), and you can give them a
key. In Hosts: hide or show Git forges, run snippets, host key policy, Tailscale
re-authentication. In Files: select or clear all, size of the selected directory,
stop trusting a Git repository.

## Keys changed since v0.2

| Tab | Action | v0.2 | Now |
| --- | --- | --- | --- |
| All | Cycle color theme | `T` | `F8` |
| Hosts | Mark a host | `m` | `Space` |
| Hosts | Pin a host | `*` or `Space` | `*` |
| Hosts | Edit raw `~/.ssh/config` | `C` | `E` |
| Hosts | Group hosts | `G` | `O` |
| Hosts | Reload | `r` | `F5` |
| Hosts | Hide or show Git forges | `H` | Command Palette |
| Hosts | Run snippets | `x` | Command Palette |
| Hosts | Host key policy | `K` | Command Palette |
| Files | Copy to the other pane | `u`, `c` or `Space` | `c` or `u` |
| Files | Mark an entry | `m` | `Space` |
| Files | Mark all | `a` | `*` |
| Files | New file | `n` | `a` or `n` |
| Files | Rename | `R` | `r` or `F2` |
| Files | Rsync | `S` | `y` |
| Files | Refresh | `r` | `F5` |

If one of your own bindings already uses `E` or `O` in Hosts, or `a` in Files, it
wins: the action that has this key by default is left without one, and stays in
the Command Palette.

## Built-in Mini-Editor

| Default key | Action |
| --- | --- |
| `Ctrl+S` | Save atomically |
| `F1` | List all the keys of the editor |
| `Ctrl+F` / `Ctrl+H` | Find / Find & Replace |
| `F3` / `Shift+F3` | Next / Previous search match |
| `Alt+C` / `Alt+W` / `Alt+P` / `Ctrl+A` | Case / Whole word / Prev match / Replace all |
| `Alt+E` / `F8` (`Shift+F8`) | Jump to next (or previous) syntax diagnostic |
| `Alt+F` (`F4`) / `Alt+M` (`Shift+F4`) | Format JSON (pretty / minify) |
| `Ctrl+/` / `Alt+Z` | Toggle comment / Word wrap |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo |
| `Esc` | Close editor |
