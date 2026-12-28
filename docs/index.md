# ethyr

![ethyr — Control your hosts. Shape your files.](assets/hero.svg){ .hero }

**A keyboard- and mouse-driven SSH, dual-pane file/SFTP, mini-editor, Git
Control Tower, tunnels, and snippets TUI/CLI — built natively on `~/.ssh/config`
and Tailscale.**

One native Rust executable for developers and system administrators. No daemon,
no database, and no remote agent to install on your servers.

![ethyr lists the hosts of ~/.ssh/config, opens the files of a server next to the local ones, edits a YAML file there, shows its Git diff, then the commit graph and the branches of the server, and finally runs one command on two servers](assets/ethyr-demo.gif)

## What ethyr does

<div class="grid cards" markdown>

-   **Hosts, SSH & Tailscale**

    ---

    Non-destructive `~/.ssh/config` editing (`Include`, comments, and original
    encoding preserved), Tailscale discovery with LAN/Tailscale routing,
    async ping, live telemetry, any host in reach from `Ctrl+P`, and safe
    `known_hosts` diagnostics.

    [:octicons-arrow-right-24: Hosts guide](guides/hosts.md)

-   **Adaptive Files, SFTP & Rsync**

    ---

    Full-width local explorer, on-demand local dual-pane (`p`), automatic
    local ↔ remote SFTP dual-pane (`f`), rsync sync & watch (`y`), recursive
    search (`f`), preview/hex/follow (`Enter`), and disk usage (`w`).

    [:octicons-arrow-right-24: Files & SFTP guide](guides/files-sftp.md)

-   **Built-in Mini-Editor**

    ---

    Pure-Rust editor (`e` / `ethyr file edit`) with syntax highlighting for 16+
    formats, live JSON/TOML/YAML/SSH diagnostics, JSON formatting, Unicode-safe
    search/replace, delta undo/redo, and atomic permission-preserving saves.

    [:octicons-arrow-right-24: Mini-Editor guide](guides/editor.md)

-   **Git Control Tower & Basket**

    ---

    Works locally and over SSH: Git Radar badges, 5-tab Control Tower (`Graph`,
    `Branches`, `Worktrees`, `Tags/Checkpoints`, `Dirty` AI Review), free
    `Base..Target` diff comparison, and a basket of files to export as AI context.

    [:octicons-arrow-right-24: Git Tower guide](guides/git-tower.md)

</div>

## Install

Linux (`x86_64`, `arm64`) and macOS (Apple silicon):

```sh
curl -fsSL https://github.com/pytgaen/ethyr/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/pytgaen/ethyr/releases/latest/download/install.ps1 | iex
```

See [Installation](guides/installation.md) for manual archive verification,
shell completion, the short name `ety`, and building from source.

## Start here

| Goal | Page |
| --- | --- |
| Install and verify your setup | [Installation](guides/installation.md) · [Quick start](guides/quick-start.md) |
| Manage SSH hosts, Tailscale & tmux | [Hosts, SSH & Tailscale](guides/hosts.md) · [Tunnels, tmux & Snippets](guides/tunnels-snippets.md) |
| Browse, transfer, edit & diff files | [Files, SFTP & Rsync](guides/files-sftp.md) · [Built-in Mini-Editor](guides/editor.md) |
| Inspect Git repos locally or remotely | [Git Control Tower & Staging](guides/git-tower.md) |
| Configure options, shortcuts & CLI | [CLI reference](reference/cli.md) · [Configuration](reference/configuration.md) · [Keybindings](reference/keybindings.md) |
| Understand trust boundaries | [Security model](reference/security.md) · [Troubleshooting](reference/troubleshooting.md) |
