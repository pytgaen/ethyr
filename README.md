<p align="center">
  <img src="docs/assets/mark.svg" alt="" width="88">
</p>

<h1 align="center">ethyr</h1>

<p align="center">
  <strong>Control your hosts. Shape your files. Stay in your terminal.</strong><br>
  Your SSH hosts, their files and their Git in one terminal app, with nothing to install on the servers.
</p>

<p align="center">
  <a href="https://github.com/pytgaen/ethyr/releases"><img src="https://img.shields.io/github/v/release/pytgaen/ethyr?color=3f51b5" alt="Latest release"></a>
  <a href="https://github.com/pytgaen/ethyr/actions/workflows/ci.yml"><img src="https://github.com/pytgaen/ethyr/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="docs/guides/installation.md"><img src="https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20Windows-334155" alt="Linux, macOS and Windows"></a>
  <a href="LICENSE.txt"><img src="https://img.shields.io/badge/license-Apache--2.0-3f51b5" alt="Apache-2.0 license"></a>
</p>

<p align="center">
  <img src="docs/assets/ethyr-demo.gif" width="100%" alt="ethyr lists the hosts of ~/.ssh/config, opens the files of a server next to the local ones, edits a YAML file there, shows its Git diff, then the commit graph and the branches of the server, and finally runs one command on two servers">
</p>

## Install

Linux and macOS (Apple silicon):

```sh
curl -fsSL https://github.com/pytgaen/ethyr/releases/latest/download/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://github.com/pytgaen/ethyr/releases/latest/download/install.ps1 | iex
```

The script installs one file, in your home directory, after checking its SHA-256;
on Windows it also adds its folder to your `PATH`. It then shows the line that adds
completion and `ety`, a shorter name, to your shell.
[Installation](docs/guides/installation.md) has the rest: options, archives,
building from source, uninstalling.

Then:

```sh
ethyr doctor        # checks ssh, git, rsync and the other tools it can use
ethyr               # your hosts, from ~/.ssh/config and Tailscale
ethyr file open .   # no SSH host yet? start with the files around you
```

`?` lists the keys of the screen you are on, and `Ctrl+P` finds any action or host.

## What it does

- **[Hosts](docs/guides/hosts.md).** Reads your `~/.ssh/config` and edits it
  without touching your comments, `Include` or `Host *`. Lists your
  Tailscale machines too, filters by tag, and connects with your own OpenSSH.
- **[Files](docs/guides/files-sftp.md).** Local and remote side by side over
  SFTP: copy, search, preview, compare, `rsync` and watch.
- **[Editor](docs/guides/editor.md).** Edits a file on the server in place, with
  syntax highlighting and live JSON, TOML, YAML and SSH checks.
- **[Git](docs/guides/git-tower.md).** Graph, branches, worktrees, tags and
  changes of a repository, on your machine or on the server.
- **[Tunnels and snippets](docs/guides/tunnels-snippets.md).** Port forwards,
  tmux on several hosts at once, and commands you run often.

Most of it also works [from a script](docs/reference/cli.md):

```sh
ethyr ssh prod                              # connect, in the directory you chose
ethyr file edit prod:/etc/nginx/nginx.conf  # edit one remote file
ethyr run --tag web -- df -h                # one command on many hosts
ethyr host validate --only-issues           # which hosts have a problem, and why
```

## Why ethyr?

Good tools already cover each part. ethyr brings them to the machines you reach
over SSH:

| | [purple] | [lazyssh] | [termscp] | [yazi] / [mc] | [lazygit] | **ethyr** |
| --- | --- | --- | --- | --- | --- | --- |
| Edits `~/.ssh/config` in place | Yes | Yes | No | No | No | **Yes** |
| Browse & copy remote files | Yes | Planned | Yes | Yes | No | **Yes** |
| Syntax-highlighting editor built in | No | No | No | mc | No | **Yes** |
| Git status, diff & branches on a server, over SSH | No | No | No | No | No | **Yes** |
| Cloud provider sync, containers | **Yes** | No | Kube, S3, GCS | No | No | No |
| Protocols other than SSH (FTP, S3, SMB…) | No | No | **Yes** | mc: FTP | No | No |

Checked in December 2026; corrections are welcome. If you only need one row, the
specialist is probably the better choice: lazygit knows far more Git, and yazi is
a richer local file manager.

## Safe by default

- **Your SSH stays yours.** Your OpenSSH, your agent, your
  `StrictHostKeyChecking`. ethyr never turns it off.
- **`Enter` never deletes.** On a host tagged `prod`, you type its name to delete
  or overwrite.
- **A repository runs nothing by itself.** Its hooks and programs are off while
  ethyr reads it.

The [security model](docs/reference/security.md) has the details. To report a
vulnerability, see [SECURITY.md](SECURITY.md).

## Status

ethyr is young: before 1.0, options and defaults may still change. The
[changelog](CHANGELOG.md) lists what did. Bug reports, fixes and documentation
are welcome, starting with [CONTRIBUTING.md](CONTRIBUTING.md).

All the documentation is at <https://pytgaen.github.io/ethyr/>.

[Apache-2.0](LICENSE.txt), copyright 2026 pytgaen.

[purple]: https://github.com/erickochen/purple
[lazyssh]: https://github.com/Adembc/lazyssh
[termscp]: https://github.com/veeso/termscp
[yazi]: https://github.com/sxyazi/yazi
[mc]: https://midnight-commander.org/
[lazygit]: https://github.com/jesseduffield/lazygit
