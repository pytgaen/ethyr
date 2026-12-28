use std::path::{Path, PathBuf};

use clap::{Parser, Subcommand};

use crate::completions;
use crate::ssh::{options, route};
use crate::ui;

#[derive(Parser, Debug)]
#[command(
    name = "ethyr",
    // The same help on Windows, where the file is `ethyr.exe`.
    bin_name = "ethyr",
    version = concat!("v", env!("CARGO_PKG_VERSION")),
    long_version = include_str!(concat!(env!("OUT_DIR"), "/version.txt")),
    about = "Keyboard- & mouse-driven SSH, dual-pane SFTP, mini-editor, Git tower, tunnels & snippets TUI/CLI"
)]
pub struct Cli {
    /// Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)
    #[arg(short = 'F', long = "config", global = true)]
    pub config: Option<PathBuf>,

    /// Routing policy for hosts with both ~/.ssh/config & Tailscale routes
    #[arg(long = "route", value_enum, global = true)]
    pub route: Option<route::RoutePolicy>,

    /// Host key policy (`inherit` by default: follow ~/.ssh/config)
    #[arg(long = "host-key", value_enum, global = true)]
    pub host_key: Option<options::HostKeyPolicy>,

    /// TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`, `catppuccin-latte`, `ansi`)
    #[arg(long = "theme", value_enum, global = true)]
    pub theme: Option<ui::theme::ThemeName>,

    /// Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)
    #[arg(long = "print-dir", global = true)]
    pub print_dir: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Option<CliCommand>,
}

#[derive(Subcommand, Debug)]
pub enum CliCommand {
    /// Quick-connect via SSH (supports `user@query` or `-l <user>`)
    Ssh {
        /// Host alias, hostname, IP or tag query (optionally `user@query`)
        query: String,
        /// Override SSH username for this connection
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
    },
    /// Execute a command in parallel across one or more hosts (e.g. `ethyr run s1 s2 -- df -h`)
    Run {
        /// Exact host aliases or addresses (optionally user@host); no fuzzy match
        targets: Vec<String>,
        /// Target all hosts matching this tag (e.g. --tag prod)
        #[arg(long)]
        tag: Option<String>,
        /// Explicit command string to execute (alternative to `-- <command...>`)
        #[arg(short = 'c', long = "cmd")]
        cmd: Option<String>,
        /// Override SSH username for target host(s)
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
        /// Do not ask before running on protected hosts (required in scripts)
        #[arg(short = 'y', long = "yes")]
        yes: bool,
        /// Emit structured JSON output
        #[arg(long)]
        json: bool,
        /// Command to execute on the target host(s) (pass after `--`)
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// List, inspect, and audit SSH config & Tailscale hosts
    Host {
        #[command(subcommand)]
        action: HostAction,
    },
    /// Explore and edit local or remote files over SFTP
    File {
        #[command(subcommand)]
        action: FileAction,
    },
    /// Manage remote tmux sessions and multi-host tmux clusters
    Session {
        #[command(subcommand)]
        action: SessionAction,
    },
    /// Configure local Ethyr preferences and shell integration
    Setup {
        #[command(subcommand)]
        action: SetupAction,
    },
    /// Diagnose local environment, config.toml, OpenSSH, and optional tools (offline)
    Doctor {
        /// Emit structured JSON diagnostic report
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum HostAction {
    /// List SSH config & Tailscale hosts
    Ls {
        /// Optional fuzzy query to filter hosts
        query: Option<String>,
        /// Filter by tag (e.g. --tag prod)
        #[arg(long)]
        tag: Option<String>,
        /// Print only host aliases, one per line (useful for scripts & shell completion)
        #[arg(long)]
        names: bool,
        /// Skip Tailscale peer discovery (instant, ~/.ssh/config only)
        #[arg(long = "no-tailscale")]
        no_tailscale: bool,
        /// Emit structured JSON inventory
        #[arg(long)]
        json: bool,
    },
    /// List unique tags across hosts (useful for scripts & shell completion)
    Tags {
        /// Skip Tailscale peer discovery (instant, ~/.ssh/config only)
        #[arg(long = "no-tailscale")]
        no_tailscale: bool,
        /// Emit structured JSON tag list
        #[arg(long)]
        json: bool,
    },
    /// Audit connectivity, host keys (`known_hosts`), and SSH auth across hosts
    Validate {
        /// Optional target host queries (defaults to all hosts)
        targets: Vec<String>,
        /// Validate only hosts matching this tag (e.g. --tag prod)
        #[arg(long)]
        tag: Option<String>,
        /// Interactively prompt OpenSSH to accept unknown host fingerprints
        #[arg(short = 'i', long = "interactive", conflicts_with = "accept_new")]
        interactive: bool,
        /// Automatically accept and save unknown host fingerprints (TOFU)
        #[arg(long = "accept-new", conflicts_with = "interactive")]
        accept_new: bool,
        /// Only display hosts that failed or need attention
        #[arg(long = "only-issues")]
        only_issues: bool,
        /// Include Git forge hosts (`User git`) when validating all hosts
        #[arg(long = "include-git")]
        include_git: bool,
        /// SSH connect timeout per host in seconds
        #[arg(long, default_value_t = 5)]
        timeout: u64,
        /// Override SSH username for target host(s)
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
        /// Emit structured JSON output
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum FileAction {
    /// Open adaptive local or dual-pane remote file explorer (`[path | [user@]host[:/path]]`)
    Open {
        /// Local directory/file (e.g. `.`, `/etc`) or remote host (`host`, `user@host`, `host:/var/log`)
        target: Option<String>,
        /// Override SSH username when connecting to a remote host
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
    },
    /// Edit a local or remote file directly in the built-in mini-editor (`<path | [user@]host:/path>`)
    Edit {
        /// Local file path (e.g. `./compose.yml`) or remote target (`host:/etc/nginx/nginx.conf`)
        target: String,
        /// Override SSH username when editing a remote file
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
    },
}

#[derive(Subcommand, Debug)]
pub enum SessionAction {
    /// Attach to (or create) a remote tmux session on a host
    Attach {
        /// Host alias, hostname, IP or tag query (optionally `user@query`)
        query: String,
        /// Override SSH username for this session
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
        /// Remote tmux session name (defaults to configured default_session, usually `main`)
        #[arg(short = 's', long = "session")]
        session: Option<String>,
        /// Open in a new local tmux window (when already inside tmux)
        #[arg(short = 'w', long = "window", conflicts_with = "split")]
        window: bool,
        /// Open in a local tmux vertical split pane (when already inside tmux)
        #[arg(long = "split", conflicts_with = "window")]
        split: bool,
    },
    /// List active remote tmux sessions on a host
    Ls {
        /// Host alias, hostname, IP or tag query (optionally `user@query`)
        query: String,
        /// Override SSH username for this host
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
    },
    /// Launch a multi-host local tmux cluster (one pane per host)
    Cluster {
        /// Exact host aliases or addresses (optionally `user@host`); no fuzzy match
        queries: Vec<String>,
        /// Target all hosts matching this tag (e.g. --tag prod)
        #[arg(long)]
        tag: Option<String>,
        /// Override SSH username for target host(s)
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
        /// Remote tmux session name to attach inside each cluster pane
        #[arg(short = 's', long = "session")]
        session: Option<String>,
        /// Disable synchronize-panes for this cluster window
        #[arg(long = "no-sync")]
        no_sync: bool,
    },
}

#[derive(Subcommand, Debug)]
pub enum SetupAction {
    /// Manage user preferences & keybindings (`~/.config/ethyr/config.toml`)
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Print the setup of your shell: completion, and `ety`, a short `ethyr` that your shell follows (Alt+Enter)
    Shell {
        /// Target shell (`bash`, `zsh`, `fish`, or `powershell`)
        #[arg(value_enum)]
        shell: completions::ShellKind,
    },
    /// Generate only the dynamic completion script (`bash`, `zsh`, `fish`, or `powershell`)
    Completion {
        /// Target shell
        #[arg(value_enum)]
        shell: completions::ShellKind,
    },
}

#[derive(Subcommand, Debug)]
pub enum ConfigAction {
    /// Create a minimal config.toml without overwriting an existing file
    Init,
    /// Open config.toml in the configured editor ($VISUAL/$EDITOR) and validate it on exit
    Edit,
    /// Display all effective settings & keybindings with their provenance
    Show,
    /// Validate config.toml syntax, values, and keybinding collisions offline
    Validate,
}

pub fn split_user_query(raw: &str) -> (Option<&str>, &str) {
    if let Some((user, rest)) = raw.split_once('@')
        && !user.is_empty()
        && !rest.is_empty()
        && !user.contains(char::is_whitespace)
    {
        return (Some(user), rest);
    }
    (None, raw)
}

fn expand_local_path(raw: &str) -> PathBuf {
    if raw == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(raw));
    }
    if let Some(rest) = raw.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

fn looks_like_windows_drive_path(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn looks_like_explicit_local_path(raw: &str) -> bool {
    raw == "."
        || raw == ".."
        || raw == "~"
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.starts_with("~/")
        || raw.starts_with(".\\")
        || raw.starts_with("..\\")
        || raw.starts_with("~\\")
        || raw.starts_with('/')
        || raw.starts_with("\\\\")
        || looks_like_windows_drive_path(raw)
}

fn split_host_and_path(raw: &str) -> (&str, Option<String>) {
    if let Some((host, path)) = raw.split_once(':')
        && !host.is_empty()
    {
        let remote_path = if path.is_empty() {
            None
        } else {
            Some(path.to_string())
        };
        return (host, remote_path);
    }
    (raw, None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilesTarget {
    Local(PathBuf),
    Remote {
        host_query: String,
        user: Option<String>,
        remote_path: Option<String>,
    },
}

pub fn parse_files_target(
    raw: Option<&str>,
    user_flag: Option<&str>,
) -> Result<FilesTarget, String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        if user_flag.is_some() {
            return Err("`-l/--user` requires a remote host target".to_string());
        }
        return Ok(FilesTarget::Local(
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        ));
    };

    if let Some(u_flag) = user_flag {
        if looks_like_explicit_local_path(s) {
            return Err(format!(
                "`-l/--user` cannot be combined with local path '{s}'"
            ));
        }
        let (host_part, remote_path) = split_host_and_path(s);
        let (_inline_user, host_query) = split_user_query(host_part);
        return Ok(FilesTarget::Remote {
            host_query: host_query.to_string(),
            user: Some(u_flag.to_string()),
            remote_path,
        });
    }

    if looks_like_explicit_local_path(s) {
        return Ok(FilesTarget::Local(expand_local_path(s)));
    }

    if !s.contains(':') && !s.contains('@') && Path::new(s).exists() {
        return Ok(FilesTarget::Local(PathBuf::from(s)));
    }

    let (host_part, remote_path) = split_host_and_path(s);
    let (inline_user, host_query) = split_user_query(host_part);
    Ok(FilesTarget::Remote {
        host_query: host_query.to_string(),
        user: inline_user.map(ToString::to_string),
        remote_path,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditTarget {
    Local(PathBuf),
    Remote {
        host_query: String,
        user: Option<String>,
        remote_path: String,
    },
}

pub fn parse_edit_target(raw: &str, user_flag: Option<&str>) -> Result<EditTarget, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("provide a local file path or <host>:/path/to/file".to_string());
    }

    if let Some(u_flag) = user_flag {
        if looks_like_explicit_local_path(s) {
            return Err(format!(
                "`-l/--user` cannot be combined with local path '{s}'"
            ));
        }
        let Some((host_part, remote_path)) = s.split_once(':') else {
            return Err(format!(
                "remote edit requires <host>:/path/to/file (got '{s}')"
            ));
        };
        if host_part.is_empty() || remote_path.is_empty() {
            return Err(format!(
                "remote edit requires <host>:/path/to/file (got '{s}')"
            ));
        }
        let (_inline_user, host_query) = split_user_query(host_part);
        return Ok(EditTarget::Remote {
            host_query: host_query.to_string(),
            user: Some(u_flag.to_string()),
            remote_path: remote_path.to_string(),
        });
    }

    if looks_like_explicit_local_path(s) {
        return Ok(EditTarget::Local(expand_local_path(s)));
    }

    if Path::new(s).exists() {
        return Ok(EditTarget::Local(PathBuf::from(s)));
    }

    if let Some((host_part, remote_path)) = s.split_once(':')
        && !host_part.is_empty()
        && !remote_path.is_empty()
    {
        let (inline_user, host_query) = split_user_query(host_part);
        return Ok(EditTarget::Remote {
            host_query: host_query.to_string(),
            user: inline_user.map(ToString::to_string),
            remote_path: remote_path.to_string(),
        });
    }

    Ok(EditTarget::Local(PathBuf::from(s)))
}

#[cfg(test)]
mod windows_path_tests {
    use super::*;

    #[test]
    fn windows_drive_and_unc_paths_are_parsed_as_local_targets() {
        assert_eq!(
            parse_files_target(Some(r"C:\Users\dev\work"), None).unwrap(),
            FilesTarget::Local(PathBuf::from(r"C:\Users\dev\work"))
        );
        assert_eq!(
            parse_files_target(Some("D:/repos/ethyr"), None).unwrap(),
            FilesTarget::Local(PathBuf::from("D:/repos/ethyr"))
        );
        assert_eq!(
            parse_files_target(Some(r"\\fileserver\share\dir"), None).unwrap(),
            FilesTarget::Local(PathBuf::from(r"\\fileserver\share\dir"))
        );
        assert_eq!(
            parse_edit_target(r"C:\etc\app.toml", None).unwrap(),
            EditTarget::Local(PathBuf::from(r"C:\etc\app.toml"))
        );
        // Remote host targets with colon still resolve as Remote.
        assert_eq!(
            parse_edit_target("prod:/etc/nginx/nginx.conf", None).unwrap(),
            EditTarget::Remote {
                host_query: "prod".to_string(),
                user: None,
                remote_path: "/etc/nginx/nginx.conf".to_string(),
            }
        );
    }
}
