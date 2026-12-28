# CLI reference

Generated from the native CLI's `--help` output. Global options are shown
first; place them before the subcommand in portable examples. See
[configuration](configuration.md) for `config.toml` precedence and options.

Use `ethyr --version` for the build commit, target platform, project
license, and locked versions of directly used core components (`ratatui`,
`crossterm`, `russh-sftp`, `tokio`).
`ethyr -V` prints only the application name and version.

## ethyr

```text
Keyboard- & mouse-driven SSH, dual-pane SFTP, mini-editor, Git tower, tunnels & snippets TUI/CLI

Usage: ethyr [OPTIONS] [COMMAND]

Commands:
  ssh      Quick-connect via SSH (supports `user@query` or `-l <user>`)
  run      Execute a command in parallel across one or more hosts (e.g. `ethyr run s1 s2 -- df -h`)
  host     List, inspect, and audit SSH config & Tailscale hosts
  file     Explore and edit local or remote files over SFTP
  session  Manage remote tmux sessions and multi-host tmux clusters
  setup    Configure local Ethyr preferences and shell integration
  doctor   Diagnose local environment, config.toml, OpenSSH, and optional tools (offline)
  help     Print this message or the help of the given subcommand(s)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')

  -V, --version
          Print version
```

## ssh

```text
Quick-connect via SSH (supports `user@query` or `-l <user>`)

Usage: ethyr ssh [OPTIONS] <QUERY>

Arguments:
  <QUERY>
          Host alias, hostname, IP or tag query (optionally `user@query`)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

  -l, --user <USER>
          Override SSH username for this connection

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## run

```text
Execute a command in parallel across one or more hosts (e.g. `ethyr run s1 s2 -- df -h`)

Usage: ethyr run [OPTIONS] [TARGETS]... [-- <COMMAND>...]

Arguments:
  [TARGETS]...
          Exact host aliases or addresses (optionally user@host); no fuzzy match

  [COMMAND]...
          Command to execute on the target host(s) (pass after `--`)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --tag <TAG>
          Target all hosts matching this tag (e.g. --tag prod)

  -c, --cmd <CMD>
          Explicit command string to execute (alternative to `-- <command...>`)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

  -l, --user <USER>
          Override SSH username for target host(s)

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

  -y, --yes
          Do not ask before running on protected hosts (required in scripts)

      --json
          Emit structured JSON output

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## host

```text
List, inspect, and audit SSH config & Tailscale hosts

Usage: ethyr host [OPTIONS] <COMMAND>

Commands:
  ls        List SSH config & Tailscale hosts
  tags      List unique tags across hosts (useful for scripts & shell completion)
  validate  Audit connectivity, host keys (`known_hosts`), and SSH auth across hosts
  help      Print this message or the help of the given subcommand(s)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## host ls

```text
List SSH config & Tailscale hosts

Usage: ethyr host ls [OPTIONS] [QUERY]

Arguments:
  [QUERY]
          Optional fuzzy query to filter hosts

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --tag <TAG>
          Filter by tag (e.g. --tag prod)

      --names
          Print only host aliases, one per line (useful for scripts & shell completion)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --no-tailscale
          Skip Tailscale peer discovery (instant, ~/.ssh/config only)

      --json
          Emit structured JSON inventory

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## host tags

```text
List unique tags across hosts (useful for scripts & shell completion)

Usage: ethyr host tags [OPTIONS]

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --no-tailscale
          Skip Tailscale peer discovery (instant, ~/.ssh/config only)

      --json
          Emit structured JSON tag list

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## host validate

```text
Audit connectivity, host keys (`known_hosts`), and SSH auth across hosts

Usage: ethyr host validate [OPTIONS] [TARGETS]...

Arguments:
  [TARGETS]...
          Optional target host queries (defaults to all hosts)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --tag <TAG>
          Validate only hosts matching this tag (e.g. --tag prod)

  -i, --interactive
          Interactively prompt OpenSSH to accept unknown host fingerprints

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --accept-new
          Automatically accept and save unknown host fingerprints (TOFU)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --only-issues
          Only display hosts that failed or need attention

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --include-git
          Include Git forge hosts (`User git`) when validating all hosts

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

      --timeout <TIMEOUT>
          SSH connect timeout per host in seconds

          [default: 5]

  -l, --user <USER>
          Override SSH username for target host(s)

      --json
          Emit structured JSON output

  -h, --help
          Print help (see a summary with '-h')
```

## file

```text
Explore and edit local or remote files over SFTP

Usage: ethyr file [OPTIONS] <COMMAND>

Commands:
  open  Open adaptive local or dual-pane remote file explorer (`[path | [user@]host[:/path]]`)
  edit  Edit a local or remote file directly in the built-in mini-editor (`<path | [user@]host:/path>`)
  help  Print this message or the help of the given subcommand(s)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## file open

```text
Open adaptive local or dual-pane remote file explorer (`[path | [user@]host[:/path]]`)

Usage: ethyr file open [OPTIONS] [TARGET]

Arguments:
  [TARGET]
          Local directory/file (e.g. `.`, `/etc`) or remote host (`host`, `user@host`, `host:/var/log`)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

  -l, --user <USER>
          Override SSH username when connecting to a remote host

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## file edit

```text
Edit a local or remote file directly in the built-in mini-editor (`<path | [user@]host:/path>`)

Usage: ethyr file edit [OPTIONS] <TARGET>

Arguments:
  <TARGET>
          Local file path (e.g. `./compose.yml`) or remote target (`host:/etc/nginx/nginx.conf`)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

  -l, --user <USER>
          Override SSH username when editing a remote file

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## session

```text
Manage remote tmux sessions and multi-host tmux clusters

Usage: ethyr session [OPTIONS] <COMMAND>

Commands:
  attach   Attach to (or create) a remote tmux session on a host
  ls       List active remote tmux sessions on a host
  cluster  Launch a multi-host local tmux cluster (one pane per host)
  help     Print this message or the help of the given subcommand(s)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## session attach

```text
Attach to (or create) a remote tmux session on a host

Usage: ethyr session attach [OPTIONS] <QUERY>

Arguments:
  <QUERY>
          Host alias, hostname, IP or tag query (optionally `user@query`)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

  -l, --user <USER>
          Override SSH username for this session

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

  -s, --session <SESSION>
          Remote tmux session name (defaults to configured default_session, usually `main`)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

  -w, --window
          Open in a new local tmux window (when already inside tmux)

      --split
          Open in a local tmux vertical split pane (when already inside tmux)

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## session ls

```text
List active remote tmux sessions on a host

Usage: ethyr session ls [OPTIONS] <QUERY>

Arguments:
  <QUERY>
          Host alias, hostname, IP or tag query (optionally `user@query`)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

  -l, --user <USER>
          Override SSH username for this host

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## session cluster

```text
Launch a multi-host local tmux cluster (one pane per host)

Usage: ethyr session cluster [OPTIONS] [QUERIES]...

Arguments:
  [QUERIES]...
          Exact host aliases or addresses (optionally `user@host`); no fuzzy match

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --tag <TAG>
          Target all hosts matching this tag (e.g. --tag prod)

  -l, --user <USER>
          Override SSH username for target host(s)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

  -s, --session <SESSION>
          Remote tmux session name to attach inside each cluster pane

      --no-sync
          Disable synchronize-panes for this cluster window

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## setup

```text
Configure local Ethyr preferences and shell integration

Usage: ethyr setup [OPTIONS] <COMMAND>

Commands:
  config      Manage user preferences & keybindings (`~/.config/ethyr/config.toml`)
  shell       Print the setup of your shell: completion, and `ety`, a short `ethyr` that your shell follows (Alt+Enter)
  completion  Generate only the dynamic completion script (`bash`, `zsh`, `fish`, or `powershell`)
  help        Print this message or the help of the given subcommand(s)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## setup config

```text
Manage user preferences & keybindings (`~/.config/ethyr/config.toml`)

Usage: ethyr setup config [OPTIONS] <COMMAND>

Commands:
  init      Create a minimal config.toml without overwriting an existing file
  edit      Open config.toml in the configured editor ($VISUAL/$EDITOR) and validate it on exit
  show      Display all effective settings & keybindings with their provenance
  validate  Validate config.toml syntax, values, and keybinding collisions offline
  help      Print this message or the help of the given subcommand(s)

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## setup config init

```text
Create a minimal config.toml without overwriting an existing file

Usage: ethyr setup config init [OPTIONS]

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## setup config edit

```text
Open config.toml in the configured editor ($VISUAL/$EDITOR) and validate it on exit

Usage: ethyr setup config edit [OPTIONS]

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## setup config show

```text
Display all effective settings & keybindings with their provenance

Usage: ethyr setup config show [OPTIONS]

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## setup config validate

```text
Validate config.toml syntax, values, and keybinding collisions offline

Usage: ethyr setup config validate [OPTIONS]

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## setup shell

```text
Print the setup of your shell: completion, and `ety`, a short `ethyr` that your shell follows (Alt+Enter)

Usage: ethyr setup shell [OPTIONS] <SHELL>

Arguments:
  <SHELL>
          Target shell (`bash`, `zsh`, `fish`, or `powershell`)

          [possible values: bash, zsh, fish, powershell]

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## setup completion

```text
Generate only the dynamic completion script (`bash`, `zsh`, `fish`, or `powershell`)

Usage: ethyr setup completion [OPTIONS] <SHELL>

Arguments:
  <SHELL>
          Target shell

          [possible values: bash, zsh, fish, powershell]

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```

## doctor

```text
Diagnose local environment, config.toml, OpenSSH, and optional tools (offline)

Usage: ethyr doctor [OPTIONS]

Options:
  -F, --config <CONFIG>
          Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)

      --json
          Emit structured JSON diagnostic report

      --route <ROUTE>
          Routing policy for hosts with both ~/.ssh/config & Tailscale routes

          Possible values:
          - lan-first: Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable
          - ts-first:  Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise
          - config:    Always use the ~/.ssh/config route
          - tailscale: Always use the Tailscale route (when available on this host)

      --host-key <HOST_KEY>
          Host key policy (`inherit` by default: follow ~/.ssh/config)

          Possible values:
          - inherit:    Follow `StrictHostKeyChecking` from ~/.ssh/config, or OpenSSH's own default (`ask`)
          - accept-new: Auto-accept and save unknown host keys (TOFU); still rejects changed keys
          - ask:        OpenSSH `ask`: prompt interactively, reject unknown hosts in batch commands

      --theme <THEME>
          TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)

          Possible values:
          - catppuccin:       Catppuccin Mocha (default)
          - tokyo-night:      Tokyo Night Storm
          - gruvbox:          Gruvbox Dark
          - nord:             Nord Polar Night
          - dracula:          Dracula
          - catppuccin-latte: Catppuccin Latte (light theme)
          - ansi:             Native 16-color terminal ANSI palette

      --print-dir <PRINT_DIR>
          Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)

  -h, --help
          Print help (see a summary with '-h')
```
