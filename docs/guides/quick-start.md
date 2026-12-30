# Quick start

Get productive with ethyr in 30 seconds — even on a fresh machine with no
`~/.ssh/config`.

## 1. Check your local environment

```sh
ethyr doctor
```

`ethyr doctor` runs completely offline: it validates `~/.config/ethyr/config.toml`,
locates `~/.ssh/config`, and reports available tools (`ssh`, `rsync`, `git`,
`tmux`, `tailscale`). Add `--json` for scripts or bug reports.

## 2. Try it locally (no SSH setup needed)

```sh
ethyr file open .
```

Inside `[2] Files`:

- Navigate with arrows / `j`/`k` / `Enter` / `Backspace` (or mouse clicks).
- Press `p` to toggle a **local ↔ local dual-pane** view (`Tab` switches pane).
- Press `Enter` or `v` to preview a file (`/` inline search, `h` hex view, `f` follow).
- Press `e` to edit any file in the built-in **mini-editor** (`Ctrl+S` save,
  `Ctrl+F` search, `Alt+E` jump to syntax error, `Esc` exit).
- Press `G` inside a Git repository to open the **Git Control Tower**.
- Press `F8` to cycle themes (including `Catppuccin Latte` light theme and
  16-color `ANSI`), or `,` to open **Settings & Keybindings**.

## 3. Connect to SSH & Tailscale hosts

Launch the full TUI:

```sh
ethyr
```

ethyr reads `~/.ssh/config` (including `Include` files) and merges live
Tailscale peers without duplicates. See `examples/ssh-config` and
`examples/config.toml` in the repository for copy-ready templates with `# tags:`,
`# dir:`, and `# pinned:` comments.

- Press `/` to filter (`tag:prod`, `user:deploy`, `host:10.`, `ts:on`).
- Press `Enter` to connect with your own OpenSSH; ethyr comes back when the
  session ends (`ssh.return_to_tui = false` to leave it instead).
- Press `f` to open a **dual-pane local ↔ remote SFTP** session on that host.
- Press `h`, then `n`, to add a host to `~/.ssh/config` without disturbing comments or
  existing directives.
- Press `Ctrl+P` at any time to open the **Command Palette** and type an action
  or the name of a host, or `?` for the keys of the current tab.

## 4. Scriptable CLI shortcuts

```sh
# Direct SSH connect (respects `# dir:` startup directory comments)
ethyr ssh prod

# Run a command across tagged hosts in parallel
ethyr run --tag web -- df -h

# Edit a remote file directly over SFTP
ethyr file edit prod:/etc/nginx/nginx.conf

# Audit connectivity, host keys, and auth
ethyr host validate --only-issues
```
