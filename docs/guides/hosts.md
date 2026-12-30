# Hosts, SSH & Tailscale

The `[1] Hosts` tab is built directly on top of your existing `~/.ssh/config`
and optional Tailscale daemon — no proprietary inventory database to maintain.

## Non-destructive `~/.ssh/config` editing

- Comments, unknown OpenSSH directives, `Host *` blocks, and original file
  encoding (UTF-8 or Latin-1) are preserved.
- Read-only `Include` directives are parsed transparently.
- `e` edits the selected host. `h` opens a small window to add (`n`), edit (`e`)
  or delete (`d`) a host, or to open `~/.ssh/config` itself (`o`).
- Edits are written atomically with mode `0600` and create a timestamped backup
  under `~/.ssh/.ethyr-backups/` (`0700`).

### Special host comment annotations

```sshconfig
# tags: prod, web
# dir: /srv/application
Host web-1
    HostName 192.0.2.10
    User deploy
```

- `# tags:` enables instant tag filtering (`g` or `/tag:prod`), protected-host
  guards (`prod`, `production`, `critical`), and `ethyr run --tag prod`.
  Protected hosts show a yellow `⚠` in the list.
- `# dir:` sets the default remote startup directory for `Enter`/`ethyr ssh`,
  `f`/`ethyr file open`, and new `tmux` sessions (`a`/`ethyr session attach`)
  while preserving existing sessions and `RemoteCommand`.

## Tailscale discovery & smart routing

When `tailscale` is available, ethyr merges Tailscale peers with `~/.ssh/config`
without duplicates. Control route selection globally (`L` or `--route`) or per
host (`R`):

| Policy | Behavior |
| --- | --- |
| `lan-first` | Prefer configured LAN address when reachable, fallback to Tailscale |
| `ts-first` | Prefer Tailscale route when online, fallback to configured address |
| `config` | Always use `~/.ssh/config` `HostName` |
| `tailscale` | Always use Tailscale address |

## Navigation, telemetry & handoff

- **Filter (`/`):** supports `tag:`, `user:`, `host:`, `ts:on|off|yes|no`.
- **Organize:** pin favorites (`*`), sort by alias/recent/latency (`o`), cycle
  grouping (`O`: `logical` via `<name>--<suffix>`, `hostname`, `auto`, or flat
  `none`), hide Git forges (`Ctrl+P`, then "git hosts"), fold the Inspector (`I`).
- **Diagnostics:** async ping (`p` single, `P` all bounded to 24 concurrent
  probes), live host telemetry (`i`), SSH key copy (`c`), and CLI audit
  (`ethyr host validate`).
- **SSH and tmux sessions:** `Enter`/`s` and `a`/`S` give the terminal to
  OpenSSH, then ethyr comes back where you left it, also when the connection
  failed. With `ssh.return_to_tui = false`, ethyr hands off via `exec(2)`
  instead and leaves memory, unless tunnels or background transfers are active.
  `ethyr ssh` always hands off.

## Safe `known_hosts` mismatch diagnostics

When OpenSSH reports a changed host key, ethyr aborts the connection and opens a
diagnostic view showing the host, port, `known_hosts` path, line number, and
`SHA256` fingerprint. Targeted key removal requires explicitly confirming
out-of-band verification and creates a backup before editing `known_hosts`.
