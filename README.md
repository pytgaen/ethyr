<p align="center">
  <img src="docs/assets/hero.svg" alt="ethyr — Control your hosts. Shape your files." width="100%">
</p>

<p align="center">
  <a href="https://github.com/pytgaen/ethyr/actions/workflows/ci.yml"><img src="https://github.com/pytgaen/ethyr/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://pytgaen.github.io/ethyr/"><img src="https://img.shields.io/badge/docs-Zensical-3f51b5" alt="Zensical documentation"></a>
  <a href="LICENSE.txt"><img src="https://img.shields.io/badge/license-Apache--2.0-3f51b5" alt="Apache-2.0 license"></a>
  <a href="docs/guides/installation.md"><img src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-334155" alt="Linux, macOS and Windows"></a>
</p>

<p align="center">
  <strong>Control your hosts. Shape your files. Stay in your terminal.</strong>
</p>

<p align="center">
  <a href="https://pytgaen.github.io/ethyr/">Documentation</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="https://github.com/pytgaen/ethyr/releases">Releases</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

**A keyboard- and mouse-driven SSH, dual-pane file/SFTP, mini-editor, Git
Control Tower, tunnels, and snippets TUI/CLI — built natively on `~/.ssh/config`
and Tailscale.** One Rust executable, zero remote agent, zero background daemon.

- **Native `~/.ssh/config` & Tailscale.** Reads and edits `~/.ssh/config`
  non-destructively (comments, unknown directives, `Include`, `Host *`, and
  original encoding preserved), merges Tailscale peers with configurable
  LAN/Tailscale routing, and gives the terminal to your own OpenSSH and tmux
  (`ethyr ssh` hands off via `exec(2)`, with zero resident memory).
- **Adaptive dual-pane files & SFTP.** Full-width local explorer when
  disconnected, on-demand local ↔ local dual-pane (`p`), automatic local ↔
  remote SFTP dual-pane (`f`), rsync sync & watch (`y`), interactive
  ControlMaster authentication, recursive search, preview/hex/follow, and disk
  usage.
- **Built-in pure-Rust mini-editor.** Syntax highlighting for 16+ formats, live
  JSON/TOML/YAML/SSH diagnostics (`Alt+E`), JSON pretty/minify formatting,
  bracket matching, Unicode-safe search/replace, delta undo/redo, and atomic
  permission- and symlink-preserving saves.
- **Git Control Tower (local & over SSH).** Git Radar badges on files, 5-tab
  Control Tower (`Graph`, `Branches`, `Worktrees`, `Tags/Checkpoints`, `Dirty`
  AI Review with `⚠ SENSITIVE` alerts), free `Base..Target` diff comparison,
  and a basket of files from any directory for AI context export.
- **Tunnels, tmux clusters & unified snippets.** Isolated OpenSSH port
  forwards, synchronized multi-host `tmux` clusters, and one `~/.config/ethyr/snippets.json`
  catalog for parallel host commands and single-pass shell-quoted file actions.

## Install

Linux (`x86_64`, `arm64`) and macOS (Apple silicon):

```sh
curl -fsSL https://github.com/pytgaen/ethyr/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/pytgaen/ethyr/releases/latest/download/install.ps1 | iex
```

The script downloads the archive for your platform from the latest release,
verifies it against the release's SHA-256 manifest before extracting, and
installs `ethyr` in `~/.local/bin`, or on Windows in
`%LOCALAPPDATA%\Programs\ethyr` (added to your user `PATH`). No Rust
installation is needed. See [installation](docs/guides/installation.md) for
options, shell setup, and manual verification.

### Release archives

To install by hand, download the archive for your platform and the
`ethyr-vX.Y.Z-sha256sums.txt` manifest from
[Releases](https://github.com/pytgaen/ethyr/releases). CI builds and verifies
each archive for every tagged release.

| Platform | Release archive |
| --- | --- |
| Linux `x86_64` (static musl) | `ethyr-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz` |
| Linux `arm64` (static musl) | `ethyr-vX.Y.Z-aarch64-unknown-linux-musl.tar.gz` |
| macOS `arm64` (Apple silicon, macOS 11+) | `ethyr-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| Windows `x86_64` | `ethyr-vX.Y.Z-x86_64-pc-windows-msvc.zip` |

Each archive contains the `ethyr` executable, `LICENSE.txt`, an offline
`QUICKSTART.txt`, and `BUILD.json` with commit, target, and binary SHA-256
provenance.

### Build from source

With Rust 1.89 or newer ([rustup](https://rustup.rs/)):

```sh
git clone https://github.com/pytgaen/ethyr
cd ethyr
cargo install --path . --locked
```

This is also the way to install ethyr on Intel Macs and other platforms without
a prebuilt archive.

## Quick start

Works immediately even on a fresh machine with no `~/.ssh/config`.

### 1. Check your environment (offline)

```sh
ethyr doctor
```

Validates `~/.config/ethyr/config.toml`, locates `~/.ssh/config`, and checks
available local tools (`ssh`, `rsync`, `git`, `tmux`, `tailscale`).

### 2. Explore, edit & inspect Git locally

```sh
ethyr file open .
```

Press `p` for local dual-pane, `Enter` to preview a file (`/` search, `h` hex, `f` follow),
`e` to edit in the built-in mini-editor, `G` to open the Git Control Tower,
`F8` to cycle themes (dark, `Catppuccin Latte` light, 16-color `ANSI`), or `,`
to open Settings & Keybindings.

### 3. Manage SSH/Tailscale hosts & remote files

```sh
ethyr                              # Open full TUI (Hosts, Files, Tunnels, Snippets)
ethyr ssh prod                     # Direct SSH exec(2) handoff (applies `# dir:`)
ethyr file open prod:/etc/nginx    # Dual-pane local <-> remote SFTP
ethyr file edit prod:/etc/nginx/nginx.conf
ethyr run --tag web -- df -h       # Parallel remote execution (`--json`)
ethyr host validate --only-issues  # Audit connectivity, known_hosts, and auth
ethyr session cluster prod-1 prod-2
```

Add completion and `ety`, a shorter `ethyr`, to your shell. Started with `ety`,
`Alt+Enter` in Files quits and moves your shell to the directory shown:

```sh
# Bash (~/.bashrc) — replace `bash` with `zsh`; for fish: ethyr setup shell fish | source
eval "$(ethyr setup shell bash)"
```

```powershell
# PowerShell ($PROFILE)
ethyr setup shell powershell | Out-String | Invoke-Expression
```

## What you can do

| Goal | TUI / CLI | What you get |
| --- | --- | --- |
| Connect & manage hosts | `[1] Hosts`, `ethyr ssh`, `ethyr host ls` | Non-destructive `~/.ssh/config` + Tailscale routing, `# tags:` / `# dir:`, ping, telemetry, every host in `Ctrl+P` |
| Audit SSH fleet | `ethyr host validate`, `ethyr doctor` | Connectivity, `known_hosts` fingerprint diagnostics, auth & local toolchain checks (`--json`) |
| Browse & transfer files | `[2] Files`, `ethyr file open` | Adaptive single/dual-pane local & SFTP, rsync sync & watch, bookmarks, recursive find, disk usage |
| Edit & diff files | `e` / `F`, `ethyr file edit` | Built-in pure-Rust editor with 16+ syntax highlighters, live JSON/TOML/YAML/SSH lint, unified/side-by-side diff |
| Control Git repos | `G` / `t` in `[2] Files` | Local & remote-SSH Git Radar, 5-tab Control Tower (`Graph`, `Branches`, `Worktrees`, `Tags/CP`, `Dirty`), basket for AI context |
| Forward ports & tmux | `[3] Tunnels`, `ethyr session` | Isolated OpenSSH `Local`/`Remote`/`Dynamic` forwards, remote `tmux` attach & synchronized clusters |
| Run parallel commands | `[4] Snippets`, `!`, `ethyr run` | Unified Host/File snippets, bounded parallel execution, protected-host guards |
| Customize everything | `,` / `Ctrl+P`, `ethyr setup config` | Interactive Settings & Keybindings (only non-default overrides written), 7 themes, `NO_COLOR` |

## Why ethyr?

ethyr brings files, an editor, and Git to machines you reach over SSH, without
asking you to abandon `~/.ssh/config` or install agents on servers. Good tools
already cover each part:

| | [purple] | [lazyssh] | [termscp] | [yazi] / [mc] | [lazygit] | **ethyr** |
| --- | --- | --- | --- | --- | --- | --- |
| Edits `~/.ssh/config` in place | Yes | Yes | No | No | No | **Yes** |
| Browse & copy remote files | Yes | Planned | Yes | Yes | No | **Yes** |
| Syntax-highlighting editor built in | No | No | No | mc | No | **Yes** |
| Git status, diff & branches on a server, over SSH | No | No | No | No | No | **Yes** |
| Cloud provider sync, containers | **Yes** | No | Kube, S3, GCS | No | No | No |
| Protocols other than SSH (FTP, S3, SMB…) | No | No | **Yes** | mc: FTP | No | No |
| Depth in its own field | SSH fleets | SSH hosts | Transfers | Local files | Git | Remote work |

Checked in December 2026; corrections are welcome. If you only need one row,
the specialist is probably the better choice: lazygit knows far more Git, and
yazi is a richer local file manager.

[purple]: https://github.com/erickochen/purple
[lazyssh]: https://github.com/Adembc/lazyssh
[termscp]: https://github.com/veeso/termscp
[yazi]: https://github.com/sxyazi/yazi
[mc]: https://midnight-commander.org/
[lazygit]: https://github.com/jesseduffield/lazygit

## Documentation

| Start here | Go deeper |
| --- | --- |
| [Installation](docs/guides/installation.md) · [Quick start](docs/guides/quick-start.md) | [CLI reference](docs/reference/cli.md) · [Configuration](docs/reference/configuration.md) |
| [Hosts, SSH & Tailscale](docs/guides/hosts.md) · [Files, SFTP & Rsync](docs/guides/files-sftp.md) | [Keybindings](docs/reference/keybindings.md) · [Security model](docs/reference/security.md) |
| [Built-in Mini-Editor](docs/guides/editor.md) · [Git Control Tower](docs/guides/git-tower.md) · [Tunnels & Snippets](docs/guides/tunnels-snippets.md) | [Troubleshooting](docs/reference/troubleshooting.md) · [Development](docs/maintainers/development.md) |

Browse the documentation at <https://pytgaen.github.io/ethyr/>, with search,
light/dark themes, and copyable examples.

## Security and project status

**Pre-1.0:** command options and defaults may still evolve. ethyr is designed
around conservative client-side safeguards:

- **Zero remote agent:** delegates SSH transport and authentication to your
  local OpenSSH client and agent.
- **Hardened boundaries:** strict `--` option-injection guards and host
  validation, single-pass shell-quoted file-snippet expansion, SFTP download
  path-traversal validation, `0700` anti-symlink private directories, and
  out-of-band confirmation before targeted `known_hosts` key removal.
- **Your SSH policy stays yours:** ethyr follows `StrictHostKeyChecking` from
  `~/.ssh/config` unless you choose otherwise, and never disables it.
- **Repositories run nothing by themselves:** Git information is read with
  hooks, `fsmonitor`, and external programs disabled; a repository that defines
  its own filters asks for your trust first, showing the exact commands.
- **Protected-host & sync guards:** `Enter` never confirms a deletion;
  destructive actions on `prod`/`production`/`critical` hosts require typing the
  alias; snippets and `ethyr run` ask before running there; rsync watch refuses
  to auto-delete more than 50 entries without confirmation.

See the [security model](docs/reference/security.md) and
[SECURITY.md](SECURITY.md) for responsible disclosure.

CI tests every change on Linux, macOS, and Windows, and verifies formatting,
Clippy, minimum Rust version (`1.89`), dependency advisories and licenses
(`cargo deny`), shellcheck on `install.sh`, release-script unit tests, Zensical
documentation, and extracted release archive smoke checks.

## Contributing

Bug reports, focused fixes, and documentation improvements are welcome. Include
your OS, terminal emulator, `ethyr --version`, and sanitized
`ethyr doctor --json` output when reporting a problem; mask private hostnames,
IPs, and keys.

Development tasks use [mise](https://mise.jdx.dev/):

```sh
mise run test
mise run lint
mise run docs:serve   # preview the documentation
```

Read [CONTRIBUTING.md](CONTRIBUTING.md) for development, verification, and
releases.

## License

[Apache-2.0](LICENSE.txt), for the sources and every build. Copyright 2026
pytgaen. See the [license reference](docs/reference/license.md).
