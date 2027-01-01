# Changelog

Notable published changes to ethyr are recorded here.

## [0.2.2] — 2027-01-01

### Changed

- **files:** disk usage (`w`) is faster on local folders: they are read several
  at a time, and a large one by all the threads that are free. The folders
  inside are often known at once when entering them.
- **files:** when hidden files are not shown, disk usage has a `[hidden]` line
  with what they take. `Enter` shows them.
- **files:** copying many small files on this computer is faster, and so is
  sending a folder: ethyr no longer waits for the disk after each file, except
  when moving.

### Fixed

- **files:** disk usage shows the space taken on the disk, like `du`, instead of
  the length of the files. A file with several hard links counts once. A `≥`
  marks a total where some folders are not counted.
- **files:** sizes stay right when changing folder or pane, and after a copy, a
  move, a deletion or an edit. The selected line no longer changes while sizes
  come in.
- **files:** on a server, sizes come in one by one, and a folder that takes too
  long no longer hides the others.
- **files:** quitting no longer waits for the end of a count.
- **files:** copying a sparse file of 1 MB or more on this computer, such as a
  disk image, keeps its holes (Linux and macOS). The copy used to take its full
  length on the disk.
- **files:** a local copy or move stops before writing anything if a part of the
  source cannot be read, and copies names that are not valid text as they are.
- **files:** a local copy that fails halfway no longer leaves private folders
  open to others.
- **shell:** in Windows PowerShell 5.1, `ety` follows `Alt+Enter` to a directory
  with accents in its name. In PowerShell, `ety run HOST -- COMMAND` can go on
  over several lines.
- **files:** on Windows, going to a directory no longer puts `\\?\` before its
  path.
- **install:** say how to allow the PowerShell profile on Windows.

### Dependencies

- `rustix` 1, already used by `crossterm`, is now a direct dependency.
- Updated `anyhow` to 1.0.106 and `serde_json` to 1.0.158.

## [0.2.1] — 2026-12-30

### Changed

- **hosts:** `a` attaches the remote `tmux` session, without Shift; `A` still
  works.
- **hosts:** `h` opens a small window with what changes `~/.ssh/config`: add,
  edit or delete a host, or open the file. `e` still edits the selected host.
  Adding (`a`), deleting (`d`) and opening the file (`E`) no longer have a key
  of their own; they can be given one in the settings (`,`).
- **hosts:** the keys at the bottom of the screen and in the help start with
  what is used every day. Keys set in `config.toml` stay as they are.

### Fixed

- **sessions:** what is typed, or done with the mouse, while ethyr is still
  connecting no longer ends up on the server's command line as
  `^[[113:81:97;2u`. The same goes for the editor and for the shell after
  quitting.
- **sessions:** ethyr says that it is connecting while it looks for the route
  and asks Tailscale.
- **sessions:** when a session is cut, the message that explains it waits for
  Enter, even if keys were typed before. Mouse and keyboard modes left on by the
  remote program no longer reach ethyr, nor the shell after quitting.
- **ssh:** `ssh` and Git no longer write a question over the interface, where it
  took half of the keys: password of a jump host (`ProxyJump`), passphrase, new
  host key. They stop, and ethyr shows what was asked. Files then offers to log
  in, also through a jump host. Not on Windows, nor before OpenSSH 8.4.
- **hosts:** a host behind a jump host that refuses the login is no longer shown
  as online.
- **tunnels:** a tunnel that stops is shown as stopped, with the reason, instead
  of `ON`.
- **files:** a file that is followed (`f` in its preview) shows new lines as they
  come, without a key press.

### Dependencies

- Deferred: `serde_json` 1.0.158, a small fix release published on the day of
  this one. ethyr stays on 1.0.157, which has no known vulnerability.

## [0.2.0] — 2026-12-29

First public release of **ethyr**: your SSH hosts, their files and their Git in
one terminal app, with nothing to install on the servers.

### Features

- **hosts:** reads `~/.ssh/config` and edits it in place, keeping comments,
  unknown directives, `Host *`, `Include`, and the original encoding. Lists
  Tailscale machines too, with LAN or Tailscale routing, and shows the page to
  open when Tailscale asks to sign in again. Groups, tags, `# dir:` startup
  directories, ping, telemetry, and an explanation when a host key changed.
- **ssh:** connects with your own OpenSSH and follows its `StrictHostKeyChecking`.
  ethyr comes back when the session ends; `ethyr ssh` replaces itself with it.
- **files:** local and remote panes side by side over SFTP, or two local ones.
  Copy, move, compare, `rsync` with a watch mode, recursive search, preview with
  hex and `tail -f`, disk usage, and a basket of files from any directory, to
  copy or to give to an AI.
- **editor:** edits local and remote files, with colours for more than 16
  formats, live JSON, TOML, YAML and SSH checks, search and replace, and undo.
  Saves are atomic and keep permissions and symlinks.
- **git:** badges on files, and a window for the graph, branches, worktrees, tags
  and changes, on your machine or on the server. Shows where each branch comes
  from and what it adds, goes to any commit however old it is, reads a file as it
  was, and compares any two versions. Checkpoints save the work in progress,
  new files included, without touching the index.
- **tunnels and snippets:** port forwards, tmux on several hosts at once, and
  commands to run on hosts or files.
- **keys and help:** each screen shows the keys that work now, `?` lists and
  searches all of them, and `Ctrl+P` finds any action or host. Keys, themes and
  options are changed in the program (`,`). Seven themes, one of them light, one
  with the 16 colours of the terminal; `NO_COLOR` and the mouse are supported.
- **cli:** `ethyr ssh`, `run`, `host ls|tags|validate`, `file open|edit`,
  `session attach|ls|cluster`, `setup config|shell|completion`, and
  `ethyr doctor`, with `--json` for scripts.
- **shell:** one line in your profile adds completion of commands, hosts and tags,
  and `ety`, a shorter `ethyr`. Started with it, `Alt+Enter` in Files leaves the
  shell in the directory shown. For bash, zsh, fish and PowerShell.
- **distribution:** archives for Linux (`x86_64`, `arm64`), macOS (Apple
  silicon) and Windows (`x86_64`), with SHA-256 sums and build provenance.
  `install.sh` and `install.ps1` check them before installing.

### Security

- **git:** entering a directory never runs a program of its repository: hooks,
  `fsmonitor`, external diffs and signature programs are off while ethyr reads.
  A repository that defines its own filters asks for your trust first, and shows
  the commands.
- **protected hosts:** on a host tagged `prod`, `production` or `critical`,
  deleting or overwriting asks for its name, and snippets and `ethyr run` ask
  before they run. `Enter` never confirms a deletion.
- **ssh:** names that could pass for an option are refused, and a changed host
  key is only removed after confirmation, with a backup.
- **sftp:** names that would leave the destination directory are refused, and
  deleting never follows a symlink.
- **snippets:** file names are quoted, and never expanded twice.

### Performance

- **sftp:** several requests are in flight at once. With 50 ms of latency, an
  8 MB download takes 0.6 s and 60 small files take 1.1 s.
- **ssh:** Files, Git and snippets share one connection per host.
- **tui:** the screen is only drawn when something changes.

### Known limitations

- On Windows, OpenSSH cannot share connections: load your key in the Windows
  `ssh-agent` (`ssh-add`) for SFTP. `rsync` and local `tmux` clusters need Unix
  tools.
- macOS binaries are not notarized. `install.sh` and `curl` downloads run as they
  are; one from a browser needs `xattr -d com.apple.quarantine`.
- Intel Macs have no archive: build from source with
  `cargo install --path . --locked`.
