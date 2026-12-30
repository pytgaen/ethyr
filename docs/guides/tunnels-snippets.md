# Tunnels, tmux & Snippets

## SSH Tunnels (`[3] Tunnels`)

Manage `LocalForward`, `RemoteForward`, and `DynamicForward` (SOCKS5) tunnels
from `[3] Tunnels`:

- `Enter` / `Space`: start or stop a tunnel.
- `a`: create a new tunnel.
- `d`: delete a tunnel definition.
- `X`: stop all active tunnels.

Each tunnel runs with a sanitized temporary OpenSSH config file (`0600`) that
inlines `Include` directives while preserving `Host`/`Match` scoping. Quitting
ethyr asks for confirmation before stopping active tunnels.

## Remote tmux & Multi-host Clusters

From `[1] Hosts` (`a` / `S`) or the CLI:

```sh
# Attach or create a remote tmux session (applies `# dir:` on creation)
ethyr session attach prod
ethyr session attach prod -s deploy --window

# List active remote tmux sessions
ethyr session ls prod

# Launch a synchronized local tmux cluster (one pane per host)
ethyr session cluster prod-1 prod-2
ethyr session cluster --tag web --no-sync
```

## Unified Snippets (`[4] Snippets` & `!` in Files)

Host snippets and file actions share one catalog at
`~/.config/ethyr/snippets.json`:

- **Host snippets:** run in parallel (`Enter`) against the selected host, marked
  hosts (`Space`), or visible hosts (bounded to 16 concurrent SSH executions).
  Protected hosts and visible-wide runs always require confirmation.
- **File snippets (`!` in `[2] Files`):** scoped to `File` or `Any`, with
  optional extension filters, built-in archive/SHA-256/TLS presets, ad-hoc
  `!cmd` execution, and single-pass shell-quoted placeholders (`{path}`,
  `{name}`, `{stem}`, `{dir}`, `{other_dir}`, `{files}`). An action cannot ask
  for a password: one that does, such as `sudo`, is ended after 60 seconds.

### Parallel CLI execution

```sh
ethyr run --tag prod -- uptime        # asks first on protected hosts (--yes in scripts)
ethyr run web-1 web-2 --json -- df -h /
```

`ethyr run` requires exact host aliases or addresses (never fuzzy matches) and
bounds concurrency automatically.
