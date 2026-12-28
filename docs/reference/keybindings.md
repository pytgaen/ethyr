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
| `Ctrl+P` / `F7` | Open Command Palette |
| `Ctrl+R` | Open Connection History |
| `F5` | Refresh current view (or reconnect lost SFTP pane) |
| `,` / `F9` | Open Settings & Keybindings |
| `F8` | Cycle color themes |
| `?` / `F1` | Toggle context-sensitive Help |
| `q` | Quit (confirms if tunnels/transfers are active or `confirm_quit = true`) |

## `[1] Hosts`

| Default key | Action |
| --- | --- |
| `Enter` / `s` | Connect via SSH (`exec(2)` handoff) |
| `f` | Open dual-pane SFTP on selected host |
| `A` / `S` | Attach or pick remote `tmux` session |
| `/` | Filter (`tag:`, `user:`, `host:`, `ts:on\|off`) |
| `g` | Filter by tag |
| `*` | Pin / unpin host |
| `Space` | Mark host for batch snippet runs |
| `p` / `P` | Ping selected / ping all hosts |
| `i` | Fetch live host telemetry |
| `a` / `e` (`F4`) / `d` | Add / edit / delete host in `~/.ssh/config` |
| `C` | Edit raw `~/.ssh/config` |
| `c` | Copy SSH public key (`ssh-copy-id`) |
| `L` / `R` | Cycle global / per-host route policy |
| `o` / `G` / `H` / `I` (`F6`) | Sort / group / hide Git forges / fold Inspector |

## `[2] Files`

| Default key | Action |
| --- | --- |
| `Tab` | Switch active pane |
| `p` / `F6` | Toggle dual-pane (Local↔Local / Remote↔Remote) |
| `/` | Fuzzy filter (`d:`, `f:`, `g:`, `>10M`, `<500K`, `!excl`) |
| `f` | Recursive find / panelization (`Esc` exits) |
| `g` | Jump to path (`Tab` local completion) |
| `v` | Preview file (`/` search, `h` hex, `f` follow) |
| `e` (`F4`) / `E` (`Shift+F4`) | Edit in built-in mini-editor / external `$EDITOR` |
| `F` | Diff file (against opposite pane or Git `HEAD`) |
| `D` | Diff directories between panes |
| `c` / `u` / `C` / `m` | Copy / Copy with options / Move across panes |
| `y` | Rsync sync & watch modal |
| `n` / `N` / `r` (`F2`) / `d` / `M` | New file / New dir / Rename / Delete / `chmod` |
| `Space` / `+` / `-` / `*` / `Ctrl+A` | Mark / Glob mark / Unmark / Invert / Select all |
| `S` / `w` | Folder size (`du`) / Whale Spotting |
| `b` / `Ctrl+B` | Bookmarks |
| `t` / `Ctrl+T` | Stage file / Open Staging Area (`@`, `A`, `g`) |
| `G` | Open Git Control Tower |
| `!` | Run file snippet or ad-hoc `!cmd` |
| `=` / `Ctrl+U` / `Y` | Equalize panes / Swap local panes / Copy path |
| `F5` / `x` / `Ctrl+X` | Refresh (or reconnect) / Disconnect / Cancel background op |
| `Alt+Enter` | Quit and `cd` into active local dir (when started with `ety`) |

## Built-in Mini-Editor

| Default key | Action |
| --- | --- |
| `Ctrl+S` | Save atomically |
| `F1` | Show shortcut summary in status bar |
| `Ctrl+F` / `Ctrl+H` | Find / Find & Replace |
| `F3` / `Shift+F3` | Next / Previous search match |
| `Alt+C` / `Alt+W` / `Alt+P` / `Ctrl+A` | Case / Whole word / Prev match / Replace all |
| `Alt+E` / `F8` (`Shift+F8`) | Jump to next (or previous) syntax diagnostic |
| `Alt+F` (`F4`) / `Alt+M` (`Shift+F4`) | Format JSON (pretty / minify) |
| `Ctrl+/` / `Alt+Z` | Toggle comment / Word wrap |
| `Ctrl+Z` / `Ctrl+Y` | Undo / Redo |
| `Esc` | Close editor |
