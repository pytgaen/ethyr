# Hosts, SSH & Tailscale

The `[1] Hosts` tab is built directly on top of your existing `~/.ssh/config`
and optional Tailscale daemon — no proprietary inventory database to maintain.

## Non-destructive `~/.ssh/config` editing

- Comments, unknown OpenSSH directives, `Host *` blocks, and original file
  encoding (UTF-8 or Latin-1) are preserved.
- Read-only `Include` directives are parsed transparently.
- Edits (`a` add, `e` edit, `d` delete) are written atomically with mode `0600`
  and create a timestamped backup under `~/.ssh/.ethyr-backups/` (`0700`).
- Use `C` to open raw `~/.ssh/config` in your editor.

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
  Protected hosts show a red `⚠` in the list.
- `# dir:` sets the default remote startup directory for `Enter`/`ethyr ssh`,
  `f`/`ethyr file open`, and new `tmux` sessions (`A`/`ethyr session attach`)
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
  grouping (`G`: `logical` via `<name>--<suffix>`, `hostname`, `auto`, or flat
  `none`), hide Git forges (`H`), fold the Inspector (`I`).
- **Diagnostics:** async ping (`p` single, `P` all bounded to 24 concurrent
  probes), live host telemetry (`i`), SSH key copy (`c`), and CLI audit
  (`ethyr host validate`).
- **Zero-resident handoff:** `Enter`/`s` and `A`/`S` hand off the terminal via
  `exec(2)` so ethyr exits cleanly unless tunnels or background transfers are
  active (or `ssh.return_to_tui = true`).

## Safe `known_hosts` mismatch diagnostics

When OpenSSH reports a changed host key, ethyr aborts the connection and opens a
diagnostic view showing the host, port, `known_hosts` path, line number, and
`SHA256` fingerprint. Targeted key removal requires explicitly confirming
out-of-band verification and creates a backup before editing `known_hosts`.
