# Configuration

Press **`,`** inside the TUI (or `Ctrl+P` -> `Open Settings & Keybindings`) to
browse, search (`/`), and edit every option and keybinding interactively.

ethyr writes **only non-default overrides** to `~/.config/ethyr/config.toml`.

## Precedence

Highest priority first:

1. CLI flags (`--theme`, `--route`, `--host-key`, `-F`)
2. Per-host overrides (in `~/.ssh/config` or `state.json`)
3. `~/.config/ethyr/config.toml`
4. `~/.config/ethyr/state.json`
5. Built-in defaults

Inspect every active value and its provenance (`default`, `custom`, `cli`,
`state`) from the CLI:

```sh
ethyr setup config init
ethyr setup config show
ethyr setup config validate
ethyr setup config edit
```

## Example `~/.config/ethyr/config.toml`

A complete, copy-ready template is also available in the repository at
`examples/config.toml` (alongside an annotated `examples/ssh-config`).

```toml
[general]
# catppuccin | tokyo-night | gruvbox | nord | dracula | catppuccin-latte | ansi
theme = "catppuccin"
editor = "nvim"                 # external editor for 'E' (fallback: $VISUAL -> $EDITOR -> vi)
confirm_quit = false

[hosts]
sort = "recent"                 # alias | recent | latency
group_by = "logical"            # logical | hostname | auto | none
hide_git = false
show_inspector = true           # toggle live with 'I'

[ssh]
host_key_policy = "inherit"     # inherit (~/.ssh/config decides) | accept-new | ask
route = "lan-first"             # lan-first | ts-first | config | tailscale
default_session = "main"
return_to_tui = true            # false: leave ethyr when SSH/tmux starts (exec(2) on Unix)

[sftp]
confirm_overwrite = true
local_dual_pane = false         # true: open [2] Files in local dual-pane by default
preserve_permissions = true     # preserve chmod permissions on Copy & Rsync
preserve_timestamps = true      # preserve mtime timestamps on Copy & Rsync
interactive_auth = true         # allow interactive ControlMaster auth fallback
control_persist_seconds = 300

[security]
prod_guard = true
protected_tags = ["prod", "production", "critical"]

[history]
enabled = true
max_entries = 500

[keybindings.global]
command_palette = "ctrl+p"
history = "ctrl+r"
config = ","
```

## Color & terminal environment

- **`NO_COLOR`:** setting `NO_COLOR=1` (any non-empty value) disables color
  output cleanly across the entire TUI.
- **Light & 16-color terminals:** choose `catppuccin-latte` (alias `light`) for
  light backgrounds or `ansi` (alias `terminal`) to inherit your terminal's own
  16-color palette and background transparency.

## State files & atomic persistence

ethyr stores its own data under `~/.config/ethyr/`:

- `config.toml` — user overrides & custom keybindings
- `state.json` — UI state, pins, per-host routes
- `snippets.json` — unified Host & File snippets
- `bookmarks.json` — local, per-host remote, and global remote bookmarks
- `history.json` — SSH/SFTP/tmux connection history (no secrets or commands)

Every state file is written atomically. If a file is corrupted at startup,
ethyr notifies you and preserves a copy as `*.invalid-<timestamp>` before
replacing it.
