# Security model

ethyr is a client-side terminal tool that delegates cryptographic SSH transport
and authentication to your local OpenSSH binaries and SSH agent. It installs no
remote agent or daemon.

## Trust boundaries & mitigations

### 1. SSH option injection & host validation

- Every host alias, hostname, username, and jump specification edited or parsed
  from `~/.ssh/config` or Tailscale is validated (`HostDraft::validate()`) to
  reject leading `-`, control characters, and whitespace where disallowed.
- `ssh`, `sftp`, `scp`, and `rsync` invocations pass explicit `--` option
  terminators before user- or peer-derived host/path arguments.

### 2. Single-pass file-snippet substitution

- File action placeholders (`{path}`, `{name}`, `{stem}`, `{dir}`,
  `{other_dir}`, `{files}`) are expanded in a **single pass** with POSIX
  single-quote escaping. A filename literally containing `{dir}` or shell
  metacharacters cannot trigger second-pass substitution or command injection.

### 3. SFTP transfers & local filesystem guards

- Remote directory listings and downloads validate every path component,
  rejecting `.`, `..`, `/`, `\`, and NUL bytes to prevent path traversal out of
  the destination directory.
- Local deletions inspect `symlink_metadata()` so symlinks pointing to
  directories are unlinked rather than recursively traversed.
- Private directories (ControlMaster sockets, `~/.ssh/.ethyr-backups/`,
  temporary tunnel configs) enforce mode `0700` / `0600` and refuse symlinks.

### 4. `known_hosts` mismatch protection

- On a host-key mismatch, ethyr halts the connection and surfaces target, port,
  `known_hosts` path, line number, and `SHA256` fingerprint.
- Removal validates that the target file sits inside an allowlisted
  `known_hosts` location, matches a valid key line, requires explicit
  out-of-band verification confirmation, and writes a backup first.

### 5. Protected-host & destructive-action safeguards

- `Enter` never confirms a deletion (`y` is required).
- Deleting, overwriting, running Rsync, or running Snippets against hosts
  matching `security.protected_tags` (`prod`, `production`, `critical`)
  requires typing the host alias explicitly.
- Rsync Watch mode refuses to auto-delete more than 50 items without
  confirmation and aborts if the source directory becomes empty.

### 6. Subprocess & clipboard bounds

- Async subprocesses (`ssh`, `git`, `tailscale`, `du`, `find`, `ping`) run with
  `.kill_on_drop(true)`, explicit timeouts, capped stdout/stderr buffers, and
  semaphore-bounded multi-host fan-out.
- OSC 52 clipboard writes are capped at 74,994 bytes and OS clipboard commands
  run off the UI thread with strict timeouts.

## What ethyr does not protect against

- A compromised remote host can send arbitrary file contents when you preview
  or open files (though ethyr strips/escapes control sequences in TUI rendering
  and uses bracketed paste).
- Credentials, SSH keys, and `ssh-agent` security remain governed by your OS
  and OpenSSH configuration.
- See [SECURITY.md](https://github.com/pytgaen/ethyr/blob/main/SECURITY.md)
  to report vulnerabilities privately.
