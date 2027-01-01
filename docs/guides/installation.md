# Installation

ethyr ships as a single native executable for **Linux**, **macOS**, and
**Windows**.

## One-line installer (recommended)

Linux (`x86_64`, `arm64`) and macOS (Apple silicon):

```sh
curl -fsSL https://github.com/pytgaen/ethyr/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/pytgaen/ethyr/releases/latest/download/install.ps1 | iex
```

The installer:

1. Detects your OS and CPU architecture (including Apple silicon under Rosetta
   and Windows 11 ARM64 running x64 emulation).
2. Downloads `ethyr-vX.Y.Z-sha256sums.txt` and the matching release archive.
3. Verifies the archive's SHA-256 checksum before extracting anything.
4. Installs `ethyr` in `~/.local/bin/ethyr`, or on Windows in
   `%LOCALAPPDATA%\Programs\ethyr\ethyr.exe` (and adds it to your user `PATH`).
   On Linux and macOS, nothing else is changed: if the directory is not on your
   `PATH`, the installer prints the line to add for your shell.

Run it again to update. It needs `curl` or `wget`, and `tar`.

### Installer options

Linux / macOS (pass flags after `sh -s --`):

```sh
# Pin a specific release and custom directory
curl -fsSL https://github.com/pytgaen/ethyr/releases/latest/download/install.sh \
  | sh -s -- --version v0.2.0 --bin-dir /usr/local/bin
```

Windows PowerShell:

```powershell
& ([scriptblock]::Create((irm https://github.com/pytgaen/ethyr/releases/latest/download/install.ps1))) `
  -Version v0.2.0 -NoModifyPath
```

To inspect the script before running it:

```sh
curl -fsSL https://github.com/pytgaen/ethyr/releases/latest/download/install.sh -o install.sh
less install.sh
sh install.sh
```

## Release archives

Download the archive for your platform and the `ethyr-vX.Y.Z-sha256sums.txt`
manifest from [GitHub Releases](https://github.com/pytgaen/ethyr/releases).

| Platform | Release archive |
| --- | --- |
| Linux `x86_64` (static musl) | `ethyr-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz` |
| Linux `arm64` (static musl) | `ethyr-vX.Y.Z-aarch64-unknown-linux-musl.tar.gz` |
| macOS `arm64` (Apple silicon, macOS 11+) | `ethyr-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| Windows `x86_64` | `ethyr-vX.Y.Z-x86_64-pc-windows-msvc.zip` |

Each archive includes `ethyr`, `LICENSE.txt`, an offline `QUICKSTART.txt`, and
`BUILD.json` with commit, target, and binary SHA-256 provenance.

Verify checksums manually before extracting:

```sh
# Linux
sha256sum --ignore-missing -c ethyr-vX.Y.Z-sha256sums.txt

# macOS
shasum -a 256 -c ethyr-vX.Y.Z-sha256sums.txt
```

Verify GitHub build provenance attestation (optional, requires `gh`):

```sh
gh attestation verify ethyr-vX.Y.Z-x86_64-unknown-linux-musl.tar.gz --repo pytgaen/ethyr
```

!!! note "macOS Gatekeeper"
    The macOS binary is ad-hoc signed, not notarized. `install.sh` and `curl`
    downloads run directly. If downloaded through a browser, clear the
    quarantine attribute first: `xattr -d com.apple.quarantine ./ethyr`.

## Build from source

Requires Rust 1.89 or newer ([rustup](https://rustup.rs/)):

```sh
git clone https://github.com/pytgaen/ethyr
cd ethyr
cargo install --path . --locked
```

This is also the recommended installation method for Intel Macs and other Unix
architectures without a prebuilt archive.

## Shell setup: completion and `ety`

Add one line at the end of your shell profile, then open a new terminal:

```sh
# Bash (~/.bashrc)
eval "$(ethyr setup shell bash)"

# Zsh (~/.zshrc)
eval "$(ethyr setup shell zsh)"

# Fish (~/.config/fish/config.fish)
ethyr setup shell fish | source
```

```powershell
# PowerShell ($PROFILE)
ethyr setup shell powershell | Out-String | Invoke-Expression
```

Windows PowerShell 5.1 does not read your profile until scripts are allowed. If it
says that running scripts is disabled, run this once:
`Set-ExecutionPolicy -Scope CurrentUser RemoteSigned`.

It adds:

- **Completion:** `Tab` completes commands, options, and your hosts and tags.
- **`ety`:** a shorter `ethyr`, with the same commands: `ety`, `ety ssh prod`. If
  you quit with `Alt+Enter` in `[2] Files`, your shell moves to the directory
  shown. An `ety` that you already have is left alone.

For completion only, without `ety`, use `ethyr setup completion` instead.

## Platform notes (Windows)

Windows 10 and 11 include OpenSSH (`ssh.exe`), so SSH connections, dual-pane
SFTP, the built-in mini-editor, Git Control Tower (with Git for Windows),
tunnels, snippets, and remote `tmux` attach work natively.

A few Unix-specific features degrade gracefully on Windows:

- **Interactive SFTP ControlMaster:** Windows OpenSSH does not support Unix
  ControlMaster sockets — load your SSH key in Windows `ssh-agent` (`ssh-add`)
  for passwordless SFTP.
- **Rsync & local tmux clusters:** require `rsync` / `tmux` (available via WSL
  or MSYS2 if needed).
- **`exec(2)` handoff:** on Windows, ethyr waits for the child `ssh.exe`
  process to exit instead of replacing itself in-place.

## Runtime dependencies

- **Required for SSH/SFTP:** OpenSSH client (`ssh`, `ssh-keygen`, `ssh-copy-id`).
- **Optional:** `tailscale` (peer discovery), `rsync` (folder sync & watch),
  `git` (Git Radar & Control Tower), `tmux` (remote sessions & clusters).

Check everything offline with:

```sh
ethyr doctor
```

## Uninstall

Uninstalling ethyr removes only the binary and its own configuration/state
files. **Your `~/.ssh/config`, SSH keys, and `known_hosts` are never modified
or deleted.**

Linux / macOS:

```sh
# 1. Remove the binary (adjust path if installed via --bin-dir or cargo)
rm -f ~/.local/bin/ethyr

# 2. Optional: remove ethyr config, history, bookmarks, and ControlMaster sockets
rm -rf ~/.config/ethyr ~/.cache/ethyr
# macOS config/cache paths (if used instead of XDG):
rm -rf "$HOME/Library/Application Support/ethyr" "$HOME/Library/Caches/ethyr"
```

Windows (PowerShell):

```powershell
# 1. Remove the binary
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\Programs\ethyr"

# 2. Optional: remove ethyr config, history, and bookmarks
Remove-Item -Recurse -Force "$env:APPDATA\ethyr" -ErrorAction SilentlyContinue
```

If you set up your shell, remove the `ethyr setup` line from your `~/.bashrc`, `~/.zshrc`, `~/.config/fish/config.fish`, or
PowerShell `$PROFILE`.
