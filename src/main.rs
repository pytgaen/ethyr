mod actions;
mod app;
mod cli_color;
mod completions;
mod config;
mod doctor;
mod editor;
mod fsutil;
mod git;
mod sftp;
mod ssh;
mod text_encoding;
mod ui;

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::{Parser, Subcommand};
use crossterm::cursor::{MoveTo, Show};
use crossterm::event::{
    self, DisableFocusChange, DisableMouseCapture, EnableFocusChange, EnableMouseCapture, Event,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode, supports_keyboard_enhancement,
};
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use serde::Serialize;

use crate::app::{App, Modal, PendingSuspend};
use crate::config::history::ConnectionKind;
use crate::config::settings::{self, CliOverrides};
use crate::config::state::LocalState;
use crate::config::{SshHost, writer};
use crate::editor::{EditorTarget, MAX_EDITOR_BYTES, MiniEditor};
use crate::sftp::client::RemoteSftpClient;
use crate::sftp::editor as sftp_editor;
use crate::ssh::{control_master, keys, options, route, session, snippets, tailscale, tmux};

#[derive(Parser, Debug)]
#[command(
    name = "ethyr",
    version,
    about = "Keyboard-driven SSH manager, dual-pane SFTP, tunnels & snippets TUI"
)]
struct Cli {
    /// Path to an alternate OpenSSH config file (defaults to ~/.ssh/config)
    #[arg(short = 'F', long = "config", global = true)]
    config: Option<PathBuf>,

    /// Routing policy for hosts with both ~/.ssh/config & Tailscale routes
    #[arg(long = "route", value_enum, global = true)]
    route: Option<route::RoutePolicy>,

    /// OpenSSH StrictHostKeyChecking policy (`accept-new` by default, or `ask`)
    #[arg(long = "host-key", value_enum, global = true)]
    host_key: Option<options::HostKeyPolicy>,

    /// TUI color theme (`catppuccin`, `tokyo-night`, `gruvbox`, `nord`, `dracula`)
    #[arg(long = "theme", value_enum, global = true)]
    theme: Option<ui::theme::ThemeName>,

    /// Write the active local directory to this file when exiting via Alt+Enter (shell cd helper)
    #[arg(long = "print-dir", global = true)]
    print_dir: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<CliCommand>,
}

#[derive(Subcommand, Debug)]
enum CliCommand {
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
enum HostAction {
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
enum FileAction {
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
enum SessionAction {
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
enum SetupAction {
    /// Manage user preferences & keybindings (`~/.config/ethyr/config.toml`)
    Config {
        #[command(subcommand)]
        action: ConfigAction,
    },
    /// Print the setup of your shell: completion, and `ety`, a short `ethyr` that your shell follows (Alt+Enter)
    Shell {
        /// Target shell (`bash`, `zsh`, or `fish`)
        #[arg(value_enum)]
        shell: completions::ShellKind,
    },
    /// Generate only the dynamic completion script (`bash`, `zsh`, or `fish`)
    Completion {
        /// Target shell
        #[arg(value_enum)]
        shell: completions::ShellKind,
    },
}

#[derive(Subcommand, Debug)]
enum ConfigAction {
    /// Create a minimal config.toml without overwriting an existing file
    Init,
    /// Open config.toml in the configured editor ($VISUAL/$EDITOR) and validate it on exit
    Edit,
    /// Display all effective settings & keybindings with their provenance
    Show,
    /// Validate config.toml syntax, values, and keybinding collisions offline
    Validate,
}

fn split_user_query(raw: &str) -> (Option<&str>, &str) {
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

fn looks_like_explicit_local_path(raw: &str) -> bool {
    raw == "."
        || raw == ".."
        || raw == "~"
        || raw.starts_with("./")
        || raw.starts_with("../")
        || raw.starts_with("~/")
        || raw.starts_with('/')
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
enum FilesTarget {
    Local(PathBuf),
    Remote {
        host_query: String,
        user: Option<String>,
        remote_path: Option<String>,
    },
}

fn parse_files_target(raw: Option<&str>, user_flag: Option<&str>) -> Result<FilesTarget, String> {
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
enum EditTarget {
    Local(PathBuf),
    Remote {
        host_query: String,
        user: Option<String>,
        remote_path: String,
    },
}

fn parse_edit_target(raw: &str, user_flag: Option<&str>) -> Result<EditTarget, String> {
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

/// Add the Tailscale peers to the inventory, unless the user turned Tailscale off.
async fn discover_tailscale(app: &mut App) {
    if app.settings.tailscale_enabled.value {
        let discovery = tailscale::discover_peers().await;
        app.apply_tailscale_discovery(discovery);
    }
}

fn match_hosts_for_cli<'a>(hosts: &'a [SshHost], query: &str) -> Vec<&'a SshHost> {
    let q = query.trim();
    if q.is_empty() {
        return hosts.iter().collect();
    }

    // Exact alias match always wins cleanly.
    if let Some(exact) = hosts.iter().find(|h| h.alias.eq_ignore_ascii_case(q)) {
        return vec![exact];
    }

    let matcher = SkimMatcherV2::default();
    let mut scored: Vec<(&SshHost, i64)> = hosts
        .iter()
        .filter_map(|h| {
            let haystack = format!(
                "{} {} {} {}",
                h.alias,
                h.hostname.as_deref().unwrap_or(""),
                h.user.as_deref().unwrap_or(""),
                h.tags.join(" ")
            );
            matcher.fuzzy_match(&haystack, q).map(|score| (h, score))
        })
        .collect();

    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.alias.to_lowercase().cmp(&b.0.alias.to_lowercase()))
    });

    scored.into_iter().map(|(h, _)| h).collect()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    // Handle offline commands BEFORE loading SSH inventory or blocking on broken TOML
    // so diagnostics and repair commands remain accessible offline.
    match cli.command {
        Some(CliCommand::Doctor { json }) => {
            let env = doctor::DoctorEnv::from_system(cli.config.clone());
            let report = doctor::run_doctor(&env);
            if json {
                if let Ok(serialized) = serde_json::to_string_pretty(&report) {
                    println!("{serialized}");
                }
            } else {
                print!("{}", cli_color::stdout(&report.format_human()));
            }
            let code = report.exit_code();
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Some(CliCommand::Setup {
            action: SetupAction::Config { action },
        }) => {
            let code = handle_config_command(action, cli.theme, cli.route, cli.host_key);
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Some(CliCommand::Setup {
            action: SetupAction::Completion { shell },
        }) => {
            print!("{}", completions::generate_completion(shell));
            return Ok(());
        }
        Some(CliCommand::Setup {
            action: SetupAction::Shell { shell },
        }) => {
            print!("{}", completions::generate_shell_setup(shell));
            return Ok(());
        }
        _ => {}
    }

    // Load & validate optional ~/.config/ethyr/config.toml (Spec §3)
    let config_toml_path = settings::default_config_path();
    let validated_cfg = match settings::load_and_validate(&config_toml_path) {
        Ok(cfg) => cfg,
        Err(errors) => {
            eprintln!("ethyr: invalid configuration file:");
            for err in &errors {
                eprintln!("  - {err}");
            }
            eprintln!("Run `ethyr setup config edit` or `ethyr setup config validate` to repair.");
            std::process::exit(1);
        }
    };

    let mut app = App::new(cli.config.clone())?;
    app.cli_route_override = cli.route;
    app.cli_host_key_override = cli.host_key;
    app.cli_theme_override = cli.theme;
    app.apply_validated_config(&validated_cfg);

    let ignored_files = config::store::warnings();
    for warning in &ignored_files {
        eprintln!("ethyr: {warning}");
    }

    match cli.command {
        None => {
            if let Some(warning) = ignored_files.first() {
                app.set_error(warning.clone());
            }
            app.trigger_tailscale_refresh();
            app.trigger_auto_ping_if_configured();
        }
        Some(CliCommand::Ssh { query, user }) => {
            let (inline_user, host_query) = split_user_query(&query);
            let effective_user = user.as_deref().or(inline_user).map(ToString::to_string);
            discover_tailscale(&mut app).await;
            let matches = match_hosts_for_cli(&app.hosts, host_query);
            match matches.len() {
                0 => {
                    eprintln!("ethyr: no host matching '{host_query}' in SSH config or Tailscale.");
                    std::process::exit(1);
                }
                1 => {
                    let mut host = matches[0].clone();
                    if let Some(u) = effective_user {
                        host.session_user = Some(u);
                    }
                    app.local_state.record_connection(&host.alias);
                    app.record_history(
                        &host.alias,
                        host.effective_user(),
                        ConnectionKind::Ssh,
                        None,
                    );
                    let policy = app.route_policy_for(&host.alias);
                    let resolved = route::resolve_route_with_policy(&host, policy).await;
                    if resolved.kind == route::RouteKind::TailscaleFallback
                        && policy == route::RoutePolicy::AutoLanFirst
                    {
                        eprintln!(
                            "ethyr: LAN unreachable, routing '{}' via Tailscale ({})",
                            host.alias, resolved.target
                        );
                    }
                    session::replace_process(session::interactive_ssh_command(
                        app.custom_config_arg.as_deref(),
                        &resolved.target,
                        app.host_key_policy(),
                        host.landing_dir.as_deref(),
                        host.has_remote_command(),
                    ))?;
                    return Ok(());
                }
                n => {
                    let aliases: Vec<String> = matches.iter().map(|h| h.alias.clone()).collect();
                    apply_cli_user_override(&mut app, &aliases, effective_user.as_deref());
                    app.search_query = host_query.to_string();
                    let user_note = effective_user
                        .as_deref()
                        .map(|u| format!(" as '{u}'"))
                        .unwrap_or_default();
                    app.set_info(format!(
                        "{n} hosts matched '{host_query}'{user_note} — press Enter to SSH"
                    ));
                }
            }
        }
        Some(CliCommand::File {
            action: FileAction::Open { target, user },
        }) => {
            let parsed = match parse_files_target(target.as_deref(), user.as_deref()) {
                Ok(t) => t,
                Err(msg) => {
                    eprintln!("ethyr file open: {msg}");
                    std::process::exit(1);
                }
            };
            match parsed {
                FilesTarget::Local(path) => {
                    let abs = if path.is_absolute() {
                        path
                    } else {
                        std::env::current_dir()
                            .unwrap_or_else(|_| PathBuf::from("."))
                            .join(path)
                    };
                    let canonical = match std::fs::canonicalize(&abs) {
                        Ok(c) => c,
                        Err(err) => {
                            eprintln!("ethyr file open: cannot open '{}': {err}", abs.display());
                            std::process::exit(1);
                        }
                    };
                    if canonical.is_dir() {
                        app.open_local_files(canonical, None);
                    } else {
                        let parent = canonical
                            .parent()
                            .unwrap_or_else(|| Path::new("/"))
                            .to_path_buf();
                        let fname = canonical
                            .file_name()
                            .and_then(|s| s.to_str())
                            .map(ToString::to_string);
                        app.open_local_files(parent, fname.as_deref());
                    }
                    app.standalone_files = true;
                    app.trigger_tailscale_refresh();
                }
                FilesTarget::Remote {
                    host_query,
                    user: effective_user,
                    remote_path,
                } => {
                    discover_tailscale(&mut app).await;
                    let matches = match_hosts_for_cli(&app.hosts, &host_query);
                    match matches.len() {
                        0 => {
                            eprintln!(
                                "ethyr file open: no host matching '{host_query}' in SSH config or Tailscale."
                            );
                            std::process::exit(1);
                        }
                        1 => {
                            let mut host = matches[0].clone();
                            if let Some(u) = effective_user {
                                host.session_user = Some(u);
                            }
                            app.standalone_files = true;
                            app.connect_sftp_at(&host, remote_path);
                        }
                        n => {
                            let aliases: Vec<String> =
                                matches.iter().map(|h| h.alias.clone()).collect();
                            apply_cli_user_override(&mut app, &aliases, effective_user.as_deref());
                            app.search_query = host_query.clone();
                            let user_note = effective_user
                                .as_deref()
                                .map(|u| format!(" as '{u}'"))
                                .unwrap_or_default();
                            app.set_info(format!(
                                "{n} hosts matched '{host_query}'{user_note} — select one and press 'f' for Files"
                            ));
                        }
                    }
                }
            }
        }
        Some(CliCommand::File {
            action: FileAction::Edit { target, user },
        }) => {
            let parsed = match parse_edit_target(&target, user.as_deref()) {
                Ok(t) => t,
                Err(msg) => {
                    eprintln!("ethyr file edit: {msg}");
                    std::process::exit(1);
                }
            };
            match parsed {
                EditTarget::Local(path) => {
                    let abs = if path.is_absolute() {
                        path
                    } else {
                        std::env::current_dir()
                            .unwrap_or_else(|_| PathBuf::from("."))
                            .join(path)
                    };
                    let file_name = abs
                        .file_name()
                        .and_then(|s| s.to_str())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| abs.display().to_string());

                    let is_ssh_config = {
                        let cfg_canon = std::fs::canonicalize(&app.config_path)
                            .unwrap_or_else(|_| app.config_path.clone());
                        let abs_canon = std::fs::canonicalize(&abs).unwrap_or_else(|_| abs.clone());
                        abs_canon == cfg_canon
                    };

                    let (bytes, is_new) = match std::fs::metadata(&abs) {
                        Ok(meta) => {
                            if meta.is_dir() {
                                eprintln!(
                                    "ethyr file edit: '{}' is a directory (use `ethyr file open` instead)",
                                    abs.display()
                                );
                                std::process::exit(1);
                            }
                            if meta.len() as usize > MAX_EDITOR_BYTES {
                                eprintln!(
                                    "ethyr file edit: '{}' is larger than 2 MiB ({} bytes)",
                                    abs.display(),
                                    meta.len()
                                );
                                std::process::exit(1);
                            }
                            match std::fs::read(&abs) {
                                Ok(b) => (b, false),
                                Err(err) => {
                                    eprintln!(
                                        "ethyr file edit: cannot read '{}': {err}",
                                        abs.display()
                                    );
                                    std::process::exit(1);
                                }
                            }
                        }
                        Err(err) if err.kind() == io::ErrorKind::NotFound => {
                            let parent = abs
                                .parent()
                                .filter(|p| !p.as_os_str().is_empty())
                                .unwrap_or_else(|| Path::new("."));
                            if !parent.is_dir() {
                                eprintln!(
                                    "ethyr file edit: parent directory '{}' does not exist",
                                    parent.display()
                                );
                                std::process::exit(1);
                            }
                            (Vec::new(), true)
                        }
                        Err(err) => {
                            eprintln!("ethyr file edit: cannot access '{}': {err}", abs.display());
                            std::process::exit(1);
                        }
                    };

                    let editor_target = if is_ssh_config {
                        EditorTarget::SshConfig(abs)
                    } else {
                        EditorTarget::LocalFile(abs)
                    };
                    let mut ed = match MiniEditor::from_bytes(file_name, editor_target, &bytes) {
                        Ok(e) => e,
                        Err(err) => {
                            eprintln!("ethyr file edit: {err}");
                            std::process::exit(1);
                        }
                    };
                    if is_new {
                        ed.baseline = None;
                        ed.status_hint = Some("New file — Ctrl+s to save".to_string());
                    }
                    app.standalone_editor = true;
                    app.modal = Modal::MiniEditor(Box::new(ed));
                }
                EditTarget::Remote {
                    host_query,
                    user: effective_user,
                    remote_path,
                } => {
                    discover_tailscale(&mut app).await;
                    let matches = match_hosts_for_cli(&app.hosts, &host_query);
                    let mut host = match matches.len() {
                        0 => {
                            eprintln!(
                                "ethyr file edit: no host matching '{host_query}' in SSH config or Tailscale."
                            );
                            std::process::exit(1);
                        }
                        1 => matches[0].clone(),
                        _ => {
                            let names: Vec<&str> =
                                matches.iter().take(6).map(|h| h.alias.as_str()).collect();
                            eprintln!(
                                "ethyr file edit: ambiguous host '{host_query}' matches {} hosts ({}) — use a more specific alias",
                                matches.len(),
                                names.join(", ")
                            );
                            std::process::exit(1);
                        }
                    };
                    if let Some(u) = effective_user {
                        host.session_user = Some(u);
                    }
                    let is_prod = app.is_protected_host(&host);
                    let policy = app.route_policy_for(&host.alias);
                    let resolved = route::resolve_route_with_policy(&host, policy).await;
                    if resolved.kind == route::RouteKind::TailscaleFallback
                        && policy == route::RoutePolicy::AutoLanFirst
                    {
                        eprintln!(
                            "ethyr: LAN unreachable, routing '{}' via Tailscale ({})",
                            host.alias, resolved.target
                        );
                    }

                    let (client, home_dir) = match RemoteSftpClient::connect(
                        app.custom_config_arg.as_deref(),
                        &resolved.target,
                        app.host_key_policy(),
                    )
                    .await
                    {
                        Ok(pair) => pair,
                        Err(err) => {
                            eprintln!("ethyr file edit: {err}");
                            std::process::exit(1);
                        }
                    };

                    let resolved_remote = client.resolve_file_path(&home_dir, &remote_path).await;
                    let (bytes, is_new) = match client
                        .read_for_edit(&resolved_remote, MAX_EDITOR_BYTES)
                        .await
                    {
                        Ok(Some(b)) => (b, false),
                        Ok(None) => (Vec::new(), true),
                        Err(err) => {
                            drop(client);
                            eprintln!("ethyr file edit: {err}");
                            std::process::exit(1);
                        }
                    };

                    let file_name = resolved_remote
                        .rsplit('/')
                        .next()
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&resolved_remote)
                        .to_string();

                    let mut ed = match MiniEditor::from_bytes(
                        file_name,
                        EditorTarget::RemoteSftp {
                            remote_path: resolved_remote,
                            host_alias: host.alias.clone(),
                            is_prod,
                        },
                        &bytes,
                    ) {
                        Ok(e) => e,
                        Err(err) => {
                            drop(client);
                            eprintln!("ethyr file edit: {err}");
                            std::process::exit(1);
                        }
                    };
                    if is_new {
                        ed.baseline = None;
                        ed.status_hint = Some("New remote file — Ctrl+s to create".to_string());
                    }

                    app.local_state.record_connection(&host.alias);
                    app.sftp.remote_alias = Some(host.alias);
                    app.sftp.remote_target = Some(resolved.target);
                    app.sftp.remote_client = Some(client);
                    app.standalone_editor = true;
                    app.modal = Modal::MiniEditor(Box::new(ed));
                }
            }
        }
        Some(CliCommand::Session {
            action:
                SessionAction::Attach {
                    query,
                    user,
                    session,
                    window,
                    split,
                },
        }) => {
            discover_tailscale(&mut app).await;
            let (inline_user, host_query) = split_user_query(&query);
            let effective_user = user.as_deref().or(inline_user).map(ToString::to_string);
            let matches = match_hosts_for_cli(&app.hosts, host_query);
            match matches.len() {
                0 => {
                    eprintln!(
                        "ethyr session attach: no host matching '{host_query}' in SSH config or Tailscale."
                    );
                    std::process::exit(1);
                }
                1 => {
                    let mut host = matches[0].clone();
                    if let Some(u) = effective_user {
                        host.session_user = Some(u);
                    }
                    let policy = app.route_policy_for(&host.alias);
                    let resolved = route::resolve_route_with_policy(&host, policy).await;
                    let target = resolved.target;

                    let sess_name = session
                        .as_deref()
                        .unwrap_or(app.settings.default_session.value.as_str())
                        .to_string();
                    app.local_state.record_connection(&host.alias);
                    app.record_history(
                        &host.alias,
                        host.effective_user(),
                        ConnectionKind::Tmux,
                        Some(&sess_name),
                    );
                    if resolved.kind == route::RouteKind::TailscaleFallback {
                        eprintln!(
                            "ethyr: LAN unreachable, routing '{}' via Tailscale ({target})",
                            host.alias
                        );
                    }

                    if window {
                        tmux::open_in_local_tmux_window(
                            app.custom_config_arg.as_deref(),
                            &format!("ssh:{}", host.alias),
                            &target,
                            Some(&sess_name),
                            app.host_key_policy(),
                        )?;
                        return Ok(());
                    }
                    if split {
                        tmux::open_in_local_tmux_split(
                            app.custom_config_arg.as_deref(),
                            &target,
                            Some(&sess_name),
                            app.host_key_policy(),
                        )?;
                        return Ok(());
                    }

                    session::replace_process(tmux::remote_attach_command(
                        app.custom_config_arg.as_deref(),
                        &target,
                        &sess_name,
                        app.host_key_policy(),
                        host.landing_dir.as_deref(),
                        host.has_remote_command(),
                    ))?;
                    return Ok(());
                }
                n => {
                    let aliases: Vec<String> = matches.iter().map(|h| h.alias.clone()).collect();
                    apply_cli_user_override(&mut app, &aliases, effective_user.as_deref());
                    app.search_query = host_query.to_string();
                    let user_note = effective_user
                        .as_deref()
                        .map(|u| format!(" as '{u}'"))
                        .unwrap_or_default();
                    app.set_info(format!(
                        "{n} hosts matched '{host_query}'{user_note} — press 'A' to attach or 'S' for remote sessions"
                    ));
                }
            }
        }
        Some(CliCommand::Session {
            action: SessionAction::Ls { query, user },
        }) => {
            discover_tailscale(&mut app).await;
            let (inline_user, host_query) = split_user_query(&query);
            let effective_user = user.as_deref().or(inline_user).map(ToString::to_string);
            let matches = match_hosts_for_cli(&app.hosts, host_query);
            let mut host = match matches.len() {
                0 => {
                    eprintln!(
                        "ethyr session ls: no host matching '{host_query}' in SSH config or Tailscale."
                    );
                    std::process::exit(1);
                }
                1 => matches[0].clone(),
                _ => {
                    let names: Vec<&str> =
                        matches.iter().take(6).map(|h| h.alias.as_str()).collect();
                    eprintln!(
                        "ethyr session ls: ambiguous host '{host_query}' matches {} hosts ({}) — use a more specific alias",
                        matches.len(),
                        names.join(", ")
                    );
                    std::process::exit(1);
                }
            };
            if let Some(u) = effective_user {
                host.session_user = Some(u);
            }
            let policy = app.route_policy_for(&host.alias);
            let resolved = route::resolve_route_with_policy(&host, policy).await;
            match tmux::list_remote_sessions(
                app.custom_config_arg.as_deref(),
                &resolved.target,
                app.host_key_policy(),
            )
            .await
            {
                Ok(sessions) if sessions.is_empty() => {
                    println!("No active tmux sessions on '{}'.", host.alias);
                }
                Ok(sessions) => {
                    println!("Remote tmux sessions on '{}':", host.alias);
                    for s in sessions {
                        let st = if s.attached { "attached" } else { "detached" };
                        println!(
                            "  {:<20} {:>2} win   {:<8}   {}",
                            s.name,
                            s.windows,
                            st,
                            s.activity_label()
                        );
                    }
                }
                Err(err) => {
                    eprintln!("ethyr session ls ({}): {err}", host.alias);
                    std::process::exit(1);
                }
            }
            return Ok(());
        }
        Some(CliCommand::Session {
            action:
                SessionAction::Cluster {
                    queries,
                    tag,
                    user,
                    session,
                    no_sync,
                },
        }) => {
            if queries.is_empty() && tag.is_none() {
                eprintln!(
                    "ethyr session cluster: provide at least one <query> or --tag <tag> (see `ethyr session cluster --help`)"
                );
                std::process::exit(1);
            }
            discover_tailscale(&mut app).await;
            let (label, hosts) = match resolve_cluster_targets(
                &app.hosts,
                &queries,
                tag.as_deref(),
                user.as_deref(),
            ) {
                Ok(res) => res,
                Err(msg) => {
                    eprintln!("ethyr session cluster: {msg}");
                    std::process::exit(1);
                }
            };
            let mut targets: Vec<(String, String)> = Vec::with_capacity(hosts.len());
            for h in &hosts {
                let policy = app.route_policy_for(&h.alias);
                let resolved = route::resolve_route_with_policy(h, policy).await;
                app.local_state.record_connection(&h.alias);
                targets.push((h.alias.clone(), resolved.target));
            }
            let attach = tmux::open_local_tmux_cluster(
                app.custom_config_arg.as_deref(),
                &label,
                &targets,
                session.as_deref(),
                !no_sync,
                app.host_key_policy(),
            )?;
            return attach.map_or(Ok(()), session::replace_process);
        }
        Some(CliCommand::Run {
            targets,
            tag,
            cmd,
            user,
            json,
            command,
        }) => {
            let cmd_str =
                match resolve_run_command(&targets, tag.as_deref(), cmd.as_deref(), &command) {
                    Ok(c) => c,
                    Err(msg) => {
                        eprintln!("ethyr run: {msg}");
                        std::process::exit(1);
                    }
                };

            discover_tailscale(&mut app).await;

            let resolved_targets = resolve_run_targets(
                &app.hosts,
                &targets,
                tag.as_deref(),
                user.as_deref(),
                TargetMatch::Exact,
            );
            let hosts = match resolved_targets {
                Ok(h) => h,
                Err(msg) => {
                    eprintln!("ethyr run: {msg}");
                    std::process::exit(1);
                }
            };

            let code = execute_cli_run(&app, hosts, &cmd_str, json).await;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Some(CliCommand::Host {
            action:
                HostAction::Validate {
                    targets,
                    tag,
                    interactive,
                    accept_new,
                    only_issues,
                    include_git,
                    timeout,
                    user,
                    json,
                },
        }) => {
            discover_tailscale(&mut app).await;

            let (hosts, skipped_git) = if targets.is_empty() && tag.is_none() {
                let mut selected = Vec::new();
                let mut skipped = 0usize;
                for h in &app.hosts {
                    if !include_git
                        && h.user
                            .as_deref()
                            .is_some_and(|u| u.eq_ignore_ascii_case("git"))
                    {
                        skipped += 1;
                        continue;
                    }
                    let mut h = h.clone();
                    if let Some(u) = user.as_deref() {
                        h.session_user = Some(u.to_string());
                    }
                    selected.push(h);
                }
                (selected, skipped)
            } else {
                match resolve_run_targets(
                    &app.hosts,
                    &targets,
                    tag.as_deref(),
                    user.as_deref(),
                    TargetMatch::Fuzzy,
                ) {
                    Ok(h) => (h, 0),
                    Err(msg) => {
                        eprintln!("ethyr host validate: {msg}");
                        std::process::exit(1);
                    }
                }
            };

            if hosts.is_empty() {
                eprintln!("ethyr host validate: no hosts to validate");
                std::process::exit(1);
            }

            let code = execute_cli_host_validate(
                &app,
                hosts,
                skipped_git,
                interactive,
                accept_new,
                only_issues,
                timeout,
                json,
            )
            .await;
            if code != 0 {
                std::process::exit(code);
            }
            return Ok(());
        }
        Some(CliCommand::Host {
            action:
                HostAction::Ls {
                    query,
                    tag,
                    names,
                    no_tailscale,
                    json,
                },
        }) => {
            if !no_tailscale {
                discover_tailscale(&mut app).await;
            }
            execute_cli_ls(&app, query.as_deref(), tag.as_deref(), names, false, json);
            return Ok(());
        }
        Some(CliCommand::Host {
            action: HostAction::Tags { no_tailscale, json },
        }) => {
            if !no_tailscale {
                discover_tailscale(&mut app).await;
            }
            execute_cli_ls(&app, None, None, false, true, json);
            return Ok(());
        }
        Some(CliCommand::Doctor { .. }) | Some(CliCommand::Setup { .. }) => {
            unreachable!("handled before config.toml loading")
        }
    }

    let (mut terminal, keyboard_enhanced) = setup_terminal()?;
    app.keyboard_enhanced = keyboard_enhanced;
    let run_result = run_event_loop(&mut terminal, &mut app).await;
    restore_terminal(&mut terminal)?;
    drop(terminal);

    if app.interrupted_by_quitting().is_some() {
        eprintln!("ethyr: waiting for the running transfer or save to end…");
        for note in app.finish_background_work().await {
            eprintln!("ethyr: {note}");
        }
    }
    app.tunnels.stop_all();
    app.sftp.remote_client = None;
    app.control_masters.close_all_owned();

    match run_result? {
        Some(session) => session
            .command(&app)?
            .map_or(Ok(()), session::replace_process),
        None => {
            if let (Some(out_file), Some(dir)) = (cli.print_dir, app.exit_cd_dir) {
                let _ = std::fs::write(out_file, format!("{}\n", dir.display()));
            }
            Ok(())
        }
    }
}

fn handle_config_command(
    action: ConfigAction,
    cli_theme: Option<ui::theme::ThemeName>,
    cli_route: Option<route::RoutePolicy>,
    cli_host_key: Option<options::HostKeyPolicy>,
) -> i32 {
    let path = settings::default_config_path();
    match action {
        ConfigAction::Init => match settings::init_config_file(&path) {
            Ok(()) => {
                println!("Created configuration template at {}", path.display());
                0
            }
            Err(msg) => {
                eprintln!("ethyr setup config init: {msg}");
                1
            }
        },
        ConfigAction::Edit => {
            if !path.exists()
                && let Err(msg) = settings::init_config_file(&path)
            {
                eprintln!("ethyr setup config edit: {msg}");
                return 1;
            }
            let configured_editor = settings::load_and_validate(&path)
                .ok()
                .and_then(|c| c.raw.general.editor);
            if let Err(err) = sftp_editor::open_in_editor_with(&path, configured_editor.as_deref())
            {
                eprintln!("ethyr setup config edit: {err}");
                return 1;
            }
            match settings::load_and_validate(&path) {
                Ok(_) => {
                    println!("Configuration valid: {}", path.display());
                    0
                }
                Err(errors) => {
                    eprintln!("Configuration has validation error(s):");
                    for err in &errors {
                        eprintln!("  - {err}");
                    }
                    1
                }
            }
        }
        ConfigAction::Validate => match settings::load_and_validate(&path) {
            Ok(cfg) => {
                if cfg.exists {
                    println!(
                        "OK: {} is valid (no syntax, value, or keybinding errors)",
                        path.display()
                    );
                } else {
                    println!(
                        "OK: {} does not exist yet (using built-in defaults)",
                        path.display()
                    );
                }
                0
            }
            Err(errors) => {
                eprintln!("Configuration validation failed:");
                for err in &errors {
                    eprintln!("  - {err}");
                }
                1
            }
        },
        ConfigAction::Show => match settings::load_and_validate(&path) {
            Ok(cfg) => {
                let (state, presence) = LocalState::load_with_presence();
                let eff = settings::resolve_effective(
                    &cfg,
                    &state,
                    &presence,
                    &CliOverrides {
                        theme: cli_theme,
                        route: cli_route,
                        host_key: cli_host_key,
                    },
                );
                println!("{}", eff.format_show_table());
                0
            }
            Err(errors) => {
                eprintln!("Cannot show effective settings — configuration is invalid:");
                for err in &errors {
                    eprintln!("  - {err}");
                }
                1
            }
        },
    }
}

/// An interactive session opened from the TUI: it either replaces ethyr or runs as its child
/// (see [`App::returns_after_ssh`]).
enum ForegroundSession {
    Ssh {
        alias: String,
        target: String,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    RemoteTmuxAttach {
        alias: String,
        target: String,
        session: String,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    TmuxCluster {
        window_name: String,
        targets: Vec<(String, String)>,
        remote_session: Option<String>,
        sync: bool,
    },
}

impl ForegroundSession {
    /// Command to run in the terminal, `None` when a tmux window was opened instead.
    fn command(&self, app: &App) -> anyhow::Result<Option<Command>> {
        let config = app.custom_config_arg.as_deref();
        let host_key = app.host_key_policy();
        match self {
            Self::Ssh {
                target,
                landing_dir,
                has_remote_command,
                ..
            } => Ok(Some(session::interactive_ssh_command(
                config,
                target,
                host_key,
                landing_dir.as_deref(),
                *has_remote_command,
            ))),
            Self::RemoteTmuxAttach {
                target,
                session,
                landing_dir,
                has_remote_command,
                ..
            } => Ok(Some(tmux::remote_attach_command(
                config,
                target,
                session,
                host_key,
                landing_dir.as_deref(),
                *has_remote_command,
            ))),
            Self::TmuxCluster {
                window_name,
                targets,
                remote_session,
                sync,
            } => tmux::open_local_tmux_cluster(
                config,
                window_name,
                targets,
                remote_session.as_deref(),
                *sync,
                host_key,
            ),
        }
    }

    fn label(&self) -> String {
        match self {
            Self::Ssh { alias, .. } => format!("SSH session on '{alias}'"),
            Self::RemoteTmuxAttach { alias, session, .. } => {
                format!("tmux session '{session}' on '{alias}'")
            }
            Self::TmuxCluster { targets, .. } => {
                format!("tmux cluster ({} hosts)", targets.len())
            }
        }
    }

    /// Whether `status` means the session never worked, rather than the exit code of the last
    /// command typed in it. The explanation is then on the screen the TUI is about to cover.
    fn failed(&self, status: ExitStatus) -> bool {
        match self {
            Self::Ssh { .. } => status.code() == Some(255),
            Self::RemoteTmuxAttach { .. } | Self::TmuxCluster { .. } => !status.success(),
        }
    }
}

static KEYBOARD_ENHANCED: AtomicBool = AtomicBool::new(false);

fn keyboard_enhancement_flags() -> KeyboardEnhancementFlags {
    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
}

fn setup_terminal() -> anyhow::Result<(Terminal<CrosstermBackend<io::Stdout>>, bool)> {
    enable_raw_mode()?;
    let enhanced = supports_keyboard_enhancement().unwrap_or(false);
    KEYBOARD_ENHANCED.store(enhanced, Ordering::Relaxed);
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        Clear(ClearType::All),
        MoveTo(0, 0)
    )?;
    if enhanced {
        let _ = execute!(
            stdout,
            PushKeyboardEnhancementFlags(keyboard_enhancement_flags()),
            EnableFocusChange
        );
    }
    stdout.flush()?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok((terminal, enhanced))
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> anyhow::Result<()> {
    if KEYBOARD_ENHANCED.load(Ordering::Relaxed) {
        let _ = execute!(
            terminal.backend_mut(),
            PopKeyboardEnhancementFlags,
            DisableFocusChange
        );
    }
    let _ = disable_raw_mode();
    let _ = execute!(
        terminal.backend_mut(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
    let _ = terminal.backend_mut().flush();
    Ok(())
}

async fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> anyhow::Result<Option<ForegroundSession>> {
    survive_keyboard_signals()?;
    let mut last_tick = Instant::now();
    let tick_rate = Duration::from_millis(250);

    loop {
        // Drain all ready async events (pings, SFTP progress, telemetry, snippets, Tailscale)
        while let Ok(app_evt) = app.event_rx.try_recv() {
            app.handle_async_event(app_evt);
        }

        if last_tick.elapsed() >= tick_rate {
            app.on_tick();
            last_tick = Instant::now();
        }

        terminal.draw(|frame| ui::render(frame, app))?;

        if app.should_quit {
            return Ok(None);
        }

        if let Some(suspend) = app.pending_suspend.take() {
            let opened = match suspend {
                PendingSuspend::Ssh {
                    alias,
                    target,
                    landing_dir,
                    has_remote_command,
                } => {
                    let final_target = ensure_resolved_target(app, &alias, target).await;
                    ForegroundSession::Ssh {
                        alias,
                        target: final_target,
                        landing_dir,
                        has_remote_command,
                    }
                }
                PendingSuspend::RemoteTmuxAttach {
                    alias,
                    target,
                    session,
                    landing_dir,
                    has_remote_command,
                } => {
                    let final_target = ensure_resolved_target(app, &alias, target).await;
                    ForegroundSession::RemoteTmuxAttach {
                        alias,
                        target: final_target,
                        session,
                        landing_dir,
                        has_remote_command,
                    }
                }
                PendingSuspend::TmuxCluster {
                    window_name,
                    targets,
                    remote_session,
                    sync,
                } => {
                    let mut resolved_targets = Vec::with_capacity(targets.len());
                    for (alias, target) in targets {
                        let final_target = ensure_resolved_target(app, &alias, target).await;
                        resolved_targets.push((alias, final_target));
                    }
                    ForegroundSession::TmuxCluster {
                        window_name,
                        targets: resolved_targets,
                        remote_session,
                        sync,
                    }
                }
                other => {
                    handle_suspend(terminal, app, other).await?;
                    last_tick = Instant::now();
                    continue;
                }
            };
            if !app.returns_after_ssh() {
                return Ok(Some(opened));
            }
            run_session_and_return(terminal, app, opened)?;
            last_tick = Instant::now();
            continue;
        }

        // Poll stdin synchronously with a short timeout (no background EventStream reader thread,
        // so child processes like `ssh`, `$EDITOR`, `tmux`, `rsync` get clean exclusive tty access).
        if event::poll(Duration::from_millis(25))? {
            match event::read()? {
                Event::Key(key) => {
                    app.handle_key_event(key);
                }
                Event::FocusLost => {
                    app.clear_modifier_state();
                }
                Event::Mouse(mouse) => {
                    app.handle_mouse(mouse);
                }
                Event::Resize(_, _) => {}
                _ => {}
            }
        } else {
            // Yield to Tokio worker tasks between polls
            tokio::task::yield_now().await;
        }
    }
}

/// Ctrl+C typed before a child program takes over the keyboard reaches the whole foreground
/// process group: it must stop that program only, not ethyr with its tunnels and transfers.
///
/// Tokio's handler stays installed for the life of the process and is not inherited by children.
/// In the TUI itself Ctrl+C is an ordinary key.
fn survive_keyboard_signals() -> io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let _ = signal(SignalKind::interrupt())?;
        let _ = signal(SignalKind::quit())?;
    }
    Ok(())
}

fn run_session_and_return(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    opened: ForegroundSession,
) -> anyhow::Result<()> {
    let label = opened.label();
    app.clear_modifier_state();
    restore_terminal(terminal)?;
    let outcome = opened.command(app).and_then(|command| {
        command
            .map(|mut cmd| cmd.status().context("Failed to launch the session"))
            .transpose()
    });
    if let Ok(Some(status)) = &outcome
        && opened.failed(*status)
    {
        eprint!("\nethyr: {label} ended with {status} — press Enter to go back ");
        let _ = io::stdin().read_line(&mut String::new());
    }
    reenter_tui(terminal)?;

    let tunnels = match app.tunnels.active_count() {
        0 => String::new(),
        n => format!(" — {n} tunnel(s) still running"),
    };
    match outcome {
        Ok(None) => app.set_success(format!("Opened {label}{tunnels}")),
        Ok(Some(status)) if opened.failed(status) => {
            app.set_error(format!("{label} failed ({status}){tunnels}"));
        }
        Ok(Some(_)) => app.set_info(format!("Back from {label}{tunnels}")),
        Err(err) => app.set_error(format!("{err:#}")),
    }
    Ok(())
}

async fn handle_suspend(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    suspend: PendingSuspend,
) -> anyhow::Result<()> {
    app.clear_modifier_state();
    restore_terminal(terminal)?;

    match suspend {
        PendingSuspend::Ssh { .. }
        | PendingSuspend::RemoteTmuxAttach { .. }
        | PendingSuspend::TmuxCluster { .. } => {
            unreachable!("sessions are handled by the event loop")
        }
        PendingSuspend::CopyKey {
            alias,
            target,
            key,
            update_identity_file,
        } => {
            let res = keys::run_ssh_copy_id(
                app.custom_config_arg.as_deref(),
                &target,
                &key.pub_path,
                app.host_key_policy(),
            );
            reenter_tui(terminal)?;
            match res {
                Ok(status) if status.success() => {
                    if update_identity_file {
                        match writer::set_identity_file(
                            &app.config_path,
                            &alias,
                            &key.display_private_path,
                        ) {
                            Ok(_) => {
                                app.reload_config();
                                app.set_success(format!(
                                    "Copied '{}' to '{alias}' & set IdentityFile {}",
                                    key.name, key.display_private_path
                                ));
                            }
                            Err(err) => {
                                app.set_error(format!(
                                    "Copied '{}' to '{alias}', but failed to update config: {err}",
                                    key.name
                                ));
                            }
                        }
                    } else {
                        app.set_success(format!("Copied '{}' to '{alias}'", key.name));
                    }
                }
                Ok(status) => {
                    app.set_error(format!("ssh-copy-id for '{alias}' exited with {status}"));
                }
                Err(err) => {
                    app.set_error(err.to_string());
                }
            }
        }
        PendingSuspend::KeygenEd25519 {
            host_alias,
            target_private_path,
            comment,
        } => {
            let res = keys::run_ssh_keygen_ed25519(&target_private_path, &comment);
            reenter_tui(terminal)?;
            match res {
                Ok(status) if status.success() => {
                    app.set_success(format!(
                        "Generated SSH key '{}' — press Enter to copy it to '{host_alias}'",
                        keys::shorten_home(&target_private_path)
                    ));
                    app.reopen_copy_key_modal_for_alias(&host_alias, &target_private_path);
                }
                Ok(status) => {
                    app.set_error(format!("ssh-keygen exited with {status}"));
                }
                Err(err) => {
                    app.set_error(err.to_string());
                }
            }
        }
        PendingSuspend::EditLocal { path } => {
            let res = sftp_editor::open_in_editor_with(&path, app.settings.editor.value.as_deref());
            reenter_tui(terminal)?;
            let _ = app.sftp.refresh_all_local();
            match res {
                Ok(()) => app.set_success(format!("Finished editing {}", path.display())),
                Err(err) => app.set_error(err.to_string()),
            }
        }
        PendingSuspend::EditRemote { temp } => {
            let res = sftp_editor::open_in_editor_with(
                &temp.local_path,
                app.settings.editor.value.as_deref(),
            );
            reenter_tui(terminal)?;
            match res {
                Ok(()) => app.finish_remote_edit(temp),
                Err(err) => app.set_error(err.to_string()),
            }
        }
        PendingSuspend::InteractiveSftpAuth {
            alias,
            target,
            initial_path,
        } => {
            let persist_secs = app.settings.sftp_control_persist_seconds.value;
            let res = control_master::run_interactive_master_auth(
                app.custom_config_arg.as_deref(),
                &target,
                app.host_key_policy(),
                persist_secs,
            );
            reenter_tui(terminal)?;
            match res {
                Ok(sock) => {
                    app.retry_sftp_with_control_path(&alias, &target, initial_path, sock);
                }
                Err(err) => {
                    app.set_error(err.to_string());
                }
            }
        }
    }

    Ok(())
}

fn apply_cli_user_override(app: &mut App, aliases: &[String], user: Option<&str>) {
    let Some(u) = user.filter(|s| !s.is_empty()) else {
        return;
    };
    for alias in aliases {
        app.user_overrides.insert(alias.clone(), u.to_string());
    }
    app.rebuild_merged_hosts();
}

fn resolve_cluster_targets(
    hosts: &[SshHost],
    queries: &[String],
    tag: Option<&str>,
    global_user: Option<&str>,
) -> Result<(String, Vec<SshHost>), String> {
    let chosen = resolve_run_targets(hosts, queries, tag, global_user, TargetMatch::Exact)?;
    let label = match (tag, queries.is_empty()) {
        (Some(t), true) => format!("tag:{t}"),
        _ => format!("cluster:{}", chosen.len()),
    };
    Ok((label, chosen))
}

fn reenter_tui(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> anyhow::Result<()> {
    enable_raw_mode()?;
    // Drain any stray escape/key bytes left in stdin after a child process exits
    while event::poll(Duration::ZERO).unwrap_or(false) {
        let _ = event::read();
    }
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        Clear(ClearType::All),
        MoveTo(0, 0)
    )?;
    if KEYBOARD_ENHANCED.load(Ordering::Relaxed) {
        let _ = execute!(
            stdout,
            PushKeyboardEnhancementFlags(keyboard_enhancement_flags()),
            EnableFocusChange
        );
    }
    stdout.flush()?;
    // Replace the Terminal instance so Ratatui's diff buffer starts fresh without calling
    // `Terminal::clear()` (which queries cursor position via DSR `\x1b[6n`).
    *terminal = Terminal::new(CrosstermBackend::new(stdout))?;
    Ok(())
}

#[derive(Debug, Serialize)]
struct RunJsonRecord {
    alias: String,
    target: String,
    route: String,
    exit_code: Option<i32>,
    duration_ms: u128,
    output: String,
    error: Option<String>,
}

fn resolve_run_command(
    targets: &[String],
    tag: Option<&str>,
    cmd: Option<&str>,
    trailing: &[String],
) -> Result<String, String> {
    if tag.is_none() && targets.is_empty() {
        return Err(
            "provide at least one host or --tag <tag> (e.g. `ethyr run s1 s2 -- df -h`)"
                .to_string(),
        );
    }

    if cmd.is_some() && !trailing.is_empty() {
        return Err("pass either `-- <command...>` or `-c <command>`, not both".to_string());
    }

    if let Some(c) = cmd {
        let trimmed = c.trim();
        if trimmed.is_empty() {
            return Err("command cannot be empty".to_string());
        }
        return Ok(trimmed.to_string());
    }

    if !trailing.is_empty() {
        if trailing.iter().all(|a| a.trim().is_empty()) {
            return Err("command cannot be empty".to_string());
        }
        // Preserve exact argument boundaries across the remote login shell.
        // Users who want an explicit raw shell pipeline (e.g. `df -h | head`) use `-c "..."`.
        let quoted: Vec<String> = trailing.iter().map(|a| tmux::shell_quote(a)).collect();
        return Ok(quoted.join(" "));
    }

    Err(
        "missing command — pass it after `--` (e.g. `ethyr run s1 s2 -- df -h`) or with `-c \"...\"`"
            .to_string(),
    )
}

/// The host `query` designates without any guess: its alias, or the address of a single host.
fn find_exact_host<'a>(hosts: &'a [SshHost], query: &str) -> Option<&'a SshHost> {
    fn only<'a>(mut found: impl Iterator<Item = &'a SshHost>) -> Option<&'a SshHost> {
        let first = found.next();
        first.filter(|_| found.next().is_none())
    }
    hosts
        .iter()
        .find(|h| h.alias == query)
        .or_else(|| only(hosts.iter().filter(|h| h.alias.eq_ignore_ascii_case(query))))
        .or_else(|| {
            only(hosts.iter().filter(|h| {
                let tailscale = h.tailscale.as_ref();
                h.hostname.as_deref() == Some(query)
                    || tailscale.is_some_and(|t| t.dns_name == query)
                    || tailscale.and_then(|t| t.tailscale_ip.as_deref()) == Some(query)
            }))
        })
}

/// How the host arguments of a multi-host command are matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetMatch {
    /// For commands acting on the hosts: a typo must never land on another machine.
    Exact,
    /// A fuzzy query matching a single host is accepted.
    Fuzzy,
}

fn resolve_run_targets(
    hosts: &[SshHost],
    queries: &[String],
    tag: Option<&str>,
    global_user: Option<&str>,
    matching: TargetMatch,
) -> Result<Vec<SshHost>, String> {
    let mut chosen: Vec<SshHost> = Vec::new();

    if let Some(t) = tag {
        for h in hosts
            .iter()
            .filter(|h| h.tags.iter().any(|ht| ht.eq_ignore_ascii_case(t)))
        {
            let mut h = h.clone();
            if let Some(u) = global_user {
                h.session_user = Some(u.to_string());
            }
            chosen.push(h);
        }
        if chosen.is_empty() {
            return Err(format!("no host found with tag '{t}'"));
        }
    }

    for raw_q in queries {
        let (inline_user, q) = split_user_query(raw_q);
        let eff_user = global_user.or(inline_user);
        let matched = match_hosts_for_cli(hosts, q);
        let candidates = || {
            let names: Vec<&str> = matched.iter().map(|h| h.alias.as_str()).collect();
            names.join(", ")
        };
        let chosen_host = match (find_exact_host(hosts, q), matched.as_slice(), matching) {
            (Some(host), _, _) => host,
            (None, [], _) => {
                return Err(format!("no host matching '{q}' in SSH config or Tailscale"));
            }
            (None, [host], TargetMatch::Fuzzy) => host,
            (None, _, TargetMatch::Exact) => {
                return Err(format!(
                    "'{q}' is not the exact alias of a host — did you mean: {}? (or use --tag)",
                    candidates()
                ));
            }
            (None, _, TargetMatch::Fuzzy) => {
                return Err(format!(
                    "ambiguous host query '{q}' matches {} hosts: {} — specify an exact alias or use --tag",
                    matched.len(),
                    candidates()
                ));
            }
        };
        let mut h = chosen_host.clone();
        if let Some(u) = eff_user {
            h.session_user = Some(u.to_string());
        }
        if !chosen
            .iter()
            .any(|e| e.alias == h.alias && e.session_user == h.session_user)
        {
            chosen.push(h);
        }
    }

    if chosen.is_empty() {
        return Err("no target hosts resolved".to_string());
    }

    Ok(chosen)
}

async fn execute_cli_run(app: &App, hosts: Vec<SshHost>, command: &str, json_out: bool) -> i32 {
    let hk = app.host_key_policy();
    let mut handles = Vec::with_capacity(hosts.len());
    for host in hosts {
        let alias = host.alias.clone();
        let policy = app.route_policy_for(&alias);
        let cfg = app.custom_config_arg.clone();
        let cmd = command.to_string();
        handles.push(tokio::spawn(async move {
            let resolved = route::resolve_route_with_policy(&host, policy).await;
            let outcome =
                snippets::run_command_on_host(cfg.as_deref(), &resolved.target, &cmd, hk).await;
            (alias, resolved, outcome)
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    let mut any_failed = false;

    for handle in handles {
        match handle.await {
            Ok(item) => results.push(item),
            Err(_) => any_failed = true,
        }
    }

    // In `ask` mode on an interactive terminal, genuinely prompt via OpenSSH for any
    // unknown host keys (never for changed keys!) and retry the command on them.
    if hk == options::HostKeyPolicy::Ask && !json_out && io::stdin().is_terminal() {
        let unknown_indices: Vec<usize> = results
            .iter()
            .enumerate()
            .filter_map(|(i, (_, _, outcome))| {
                (outcome.host_key_issue == Some(options::HostKeyIssue::Unknown)).then_some(i)
            })
            .collect();

        if !unknown_indices.is_empty() {
            for &idx in &unknown_indices {
                let (alias, resolved, _) = &results[idx];
                let line = format!(
                    "\x1b[33m? {alias}\x1b[0m ({}) — unknown host key, verify fingerprint:",
                    resolved.target
                );
                eprintln!("{}", cli_color::stderr(&line));
                let _ = options::prompt_accept_host_key(
                    app.custom_config_arg.as_deref(),
                    &resolved.target,
                );
            }

            let mut retry_handles = Vec::with_capacity(unknown_indices.len());
            for &idx in &unknown_indices {
                let target = results[idx].1.target.clone();
                let cfg = app.custom_config_arg.clone();
                let cmd = command.to_string();
                retry_handles.push(tokio::spawn(async move {
                    let outcome =
                        snippets::run_command_on_host(cfg.as_deref(), &target, &cmd, hk).await;
                    (idx, outcome)
                }));
            }
            for handle in retry_handles {
                if let Ok((idx, outcome)) = handle.await {
                    results[idx].2 = outcome;
                }
            }
        }
    }

    let mut records = Vec::with_capacity(results.len());

    for (alias, resolved, outcome) in results {
        match outcome.status {
            snippets::SnippetExecStatus::Done {
                exit_code,
                duration_ms,
                output,
            } => {
                if exit_code != 0 {
                    any_failed = true;
                }
                if json_out {
                    records.push(RunJsonRecord {
                        alias,
                        target: resolved.target,
                        route: resolved.kind.label().to_string(),
                        exit_code: Some(exit_code),
                        duration_ms,
                        output,
                        error: None,
                    });
                } else {
                    let (icon, color) = if exit_code == 0 {
                        ("✓", "\x1b[32m")
                    } else {
                        ("✗", "\x1b[31m")
                    };
                    let route_tag = if resolved.kind == route::RouteKind::TailscaleFallback {
                        " • Tailscale"
                    } else {
                        ""
                    };
                    let line = format!(
                        "{color}{icon} {alias}\x1b[0m \x1b[90m[exit {exit_code} • {duration_ms}ms{route_tag}]\x1b[0m"
                    );
                    println!("{}", cli_color::stdout(&line));
                    for line in output.lines() {
                        println!("  {line}");
                    }
                    println!();
                }
            }
            snippets::SnippetExecStatus::Error {
                duration_ms,
                message,
            } => {
                any_failed = true;
                if json_out {
                    records.push(RunJsonRecord {
                        alias,
                        target: resolved.target,
                        route: resolved.kind.label().to_string(),
                        exit_code: None,
                        duration_ms,
                        output: String::new(),
                        error: Some(message),
                    });
                } else {
                    let line = format!(
                        "\x1b[31m✗ {alias}\x1b[0m \x1b[90m[{duration_ms}ms]\x1b[0m \x1b[31m{message}\x1b[0m\n"
                    );
                    println!("{}", cli_color::stdout(&line));
                }
            }
            snippets::SnippetExecStatus::Running => {}
        }
    }

    if json_out && let Ok(serialized) = serde_json::to_string_pretty(&records) {
        println!("{serialized}");
    }

    if any_failed { 1 } else { 0 }
}

#[derive(Debug, Serialize)]
struct HostValidateJsonRecord {
    alias: String,
    target: String,
    route: String,
    status: options::HostValidationStatus,
    duration_ms: u128,
    detail: String,
}

#[allow(clippy::too_many_arguments)]
async fn execute_cli_host_validate(
    app: &App,
    hosts: Vec<SshHost>,
    skipped_git: usize,
    interactive: bool,
    accept_new: bool,
    only_issues: bool,
    timeout_secs: u64,
    json_out: bool,
) -> i32 {
    let probe_policy =
        if accept_new || app.cli_host_key_override == Some(options::HostKeyPolicy::AcceptNew) {
            options::HostKeyPolicy::AcceptNew
        } else {
            options::HostKeyPolicy::Ask
        };

    let mut handles = Vec::with_capacity(hosts.len());
    for host in hosts {
        let alias = host.alias.clone();
        let route_policy = app.route_policy_for(&alias);
        let cfg = app.custom_config_arg.clone();
        handles.push(tokio::spawn(async move {
            let resolved = route::resolve_route_with_policy(&host, route_policy).await;
            let outcome = options::probe_host_validation(
                cfg.as_deref(),
                &resolved.target,
                probe_policy,
                timeout_secs,
            )
            .await;
            (alias, resolved, outcome)
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(item) = handle.await {
            results.push(item);
        }
    }

    if interactive && !json_out {
        if !io::stdin().is_terminal() {
            eprintln!("ethyr host validate: --interactive requires a TTY");
        } else {
            let unknown_indices: Vec<usize> = results
                .iter()
                .enumerate()
                .filter_map(|(i, (_, _, out))| {
                    (out.status == options::HostValidationStatus::UnknownKey).then_some(i)
                })
                .collect();

            if !unknown_indices.is_empty() {
                for &idx in &unknown_indices {
                    let (alias, resolved, _) = &results[idx];
                    eprintln!(
                        "\x1b[33m? {alias}\x1b[0m ({}) — unknown host key, verify fingerprint:",
                        resolved.target
                    );
                    let _ = options::prompt_accept_host_key(
                        app.custom_config_arg.as_deref(),
                        &resolved.target,
                    );
                }

                let mut retry_handles = Vec::with_capacity(unknown_indices.len());
                for &idx in &unknown_indices {
                    let target = results[idx].1.target.clone();
                    let cfg = app.custom_config_arg.clone();
                    retry_handles.push(tokio::spawn(async move {
                        let outcome = options::probe_host_validation(
                            cfg.as_deref(),
                            &target,
                            options::HostKeyPolicy::Ask,
                            timeout_secs,
                        )
                        .await;
                        (idx, outcome)
                    }));
                }
                for handle in retry_handles {
                    if let Ok((idx, outcome)) = handle.await {
                        results[idx].2 = outcome;
                    }
                }
            }
        }
    }

    let mut ok_count = 0usize;
    let mut auth_count = 0usize;
    let mut unknown_count = 0usize;
    let mut changed_count = 0usize;
    let mut unreachable_count = 0usize;
    let mut records = Vec::with_capacity(results.len());

    let alias_width = results
        .iter()
        .map(|(a, _, _)| a.len())
        .max()
        .unwrap_or(10)
        .clamp(10, 28);

    for (alias, resolved, outcome) in results {
        match outcome.status {
            options::HostValidationStatus::Ok => ok_count += 1,
            options::HostValidationStatus::AuthFailed => auth_count += 1,
            options::HostValidationStatus::UnknownKey => unknown_count += 1,
            options::HostValidationStatus::KeyChanged => changed_count += 1,
            options::HostValidationStatus::Unreachable => unreachable_count += 1,
        }

        if only_issues && outcome.status.is_ok() {
            continue;
        }

        if json_out {
            records.push(HostValidateJsonRecord {
                alias,
                target: resolved.target,
                route: resolved.kind.label().to_string(),
                status: outcome.status,
                duration_ms: outcome.duration_ms,
                detail: outcome.detail,
            });
        } else {
            let (icon, color) = match outcome.status {
                options::HostValidationStatus::Ok => ("✓", "\x1b[32m"),
                options::HostValidationStatus::AuthFailed => ("~", "\x1b[36m"),
                options::HostValidationStatus::UnknownKey => ("?", "\x1b[33m"),
                options::HostValidationStatus::KeyChanged => ("!", "\x1b[31m"),
                options::HostValidationStatus::Unreachable => ("✗", "\x1b[90m"),
            };
            let route_tag = if resolved.kind == route::RouteKind::TailscaleFallback {
                " • Tailscale"
            } else {
                ""
            };
            let line = format!(
                "{color}{icon} {:<alias_width$}  {:<11}\x1b[0m \x1b[90m[{:>4}ms{route_tag}]\x1b[0m  {}",
                alias,
                outcome.status.label(),
                outcome.duration_ms,
                outcome.detail
            );
            println!("{}", cli_color::stdout(&line));
        }
    }

    if json_out {
        if let Ok(serialized) = serde_json::to_string_pretty(&records) {
            println!("{serialized}");
        }
    } else {
        println!();
        let mut summary_parts = vec![format!("{ok_count} ok")];
        if auth_count > 0 {
            summary_parts.push(format!("{auth_count} auth"));
        }
        if unknown_count > 0 {
            summary_parts.push(format!("{unknown_count} unknown-key"));
        }
        if changed_count > 0 {
            summary_parts.push(format!("{changed_count} key-changed"));
        }
        if unreachable_count > 0 {
            summary_parts.push(format!("{unreachable_count} unreachable"));
        }
        if skipped_git > 0 {
            summary_parts.push(format!(
                "{skipped_git} git skipped (--include-git to check)"
            ));
        }
        println!("Summary: {}", summary_parts.join(" • "));
        if unknown_count > 0 && !interactive && !accept_new {
            println!(
                "Tip: run `ethyr host validate -i` to verify fingerprints interactively, or `--accept-new` (TOFU)."
            );
        }
    }

    if auth_count > 0 || unknown_count > 0 || changed_count > 0 || unreachable_count > 0 {
        1
    } else {
        0
    }
}

#[derive(Debug, Serialize)]
struct LsJsonRecord {
    alias: String,
    hostname: String,
    user: Option<String>,
    port: u16,
    source: String,
    tailscale_ip: Option<String>,
    tailscale_online: Option<bool>,
    tags: Vec<String>,
    route_policy: String,
}

fn execute_cli_ls(
    app: &App,
    query: Option<&str>,
    tag: Option<&str>,
    names_only: bool,
    tags_only: bool,
    json_out: bool,
) {
    if tags_only {
        let mut unique_tags: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for h in &app.hosts {
            for t in &h.tags {
                unique_tags.insert(t.clone());
            }
        }
        if json_out {
            let list: Vec<String> = unique_tags.into_iter().collect();
            if let Ok(serialized) = serde_json::to_string_pretty(&list) {
                println!("{serialized}");
            }
        } else {
            for t in unique_tags {
                println!("{t}");
            }
        }
        return;
    }

    let mut hosts: Vec<&SshHost> = match query {
        Some(q) if !q.trim().is_empty() => match_hosts_for_cli(&app.hosts, q),
        _ => app.hosts.iter().collect(),
    };

    if let Some(t) = tag {
        hosts.retain(|h| h.tags.iter().any(|ht| ht.eq_ignore_ascii_case(t)));
    }

    if query.is_none() {
        hosts.sort_by_key(|a| a.alias.to_lowercase());
    }

    if names_only {
        for h in hosts {
            println!("{}", h.alias);
        }
        return;
    }

    if json_out {
        let records: Vec<LsJsonRecord> = hosts
            .into_iter()
            .map(|h| {
                let source = if h.is_tailscale_discovered() {
                    "tailscale"
                } else if h.tailscale.is_some() {
                    "config+tailscale"
                } else {
                    "config"
                };
                LsJsonRecord {
                    alias: h.alias.clone(),
                    hostname: h.effective_host().to_string(),
                    user: h.effective_user().map(ToString::to_string),
                    port: h.effective_port(),
                    source: source.to_string(),
                    tailscale_ip: h.tailscale.as_ref().and_then(|ts| ts.tailscale_ip.clone()),
                    tailscale_online: h.tailscale.as_ref().map(|ts| ts.online),
                    tags: h.tags.clone(),
                    route_policy: app.route_policy_for(&h.alias).short_label().to_string(),
                }
            })
            .collect();
        if let Ok(serialized) = serde_json::to_string_pretty(&records) {
            println!("{serialized}");
        }
        return;
    }

    if hosts.is_empty() {
        println!("No matching hosts.");
        return;
    }

    let alias_w = hosts
        .iter()
        .map(|h| h.alias.len())
        .max()
        .unwrap_or(5)
        .clamp(5, 28);
    let addr_w = hosts
        .iter()
        .map(|h| h.display_address().len())
        .max()
        .unwrap_or(7)
        .clamp(7, 38);

    let header = format!(
        "\x1b[1m{:<alias_w$}  {:<addr_w$}  {:<11}  TAGS\x1b[0m",
        "ALIAS", "ADDRESS", "SOURCE"
    );
    println!("{}", cli_color::stdout(&header));
    for h in hosts {
        let (src_label, src_color) = if h.is_tailscale_discovered() {
            match h.tailscale.as_ref().map(|t| t.online) {
                Some(true) => ("tailscale", "\x1b[36m"),
                _ => ("ts:offline", "\x1b[90m"),
            }
        } else if h.tailscale.is_some() {
            ("config+ts", "\x1b[32m")
        } else {
            ("config", "\x1b[0m")
        };
        let tags_str = if h.tags.is_empty() {
            "—".to_string()
        } else {
            h.tags.join(", ")
        };
        let line = format!(
            "{:<alias_w$}  {:<addr_w$}  {src_color}{:<11}\x1b[0m  \x1b[90m{}\x1b[0m",
            h.alias,
            h.display_address(),
            src_label,
            tags_str
        );
        println!("{}", cli_color::stdout(&line));
    }
}

async fn ensure_resolved_target(app: &mut App, alias: &str, fallback: String) -> String {
    let policy = app.route_policy_for(alias);
    if policy == route::RoutePolicy::AutoLanFirst
        && !app.route_cache.contains_key(alias)
        && let Some(host) = app.hosts.iter().find(|h| h.alias == alias).cloned()
        && route::has_tailscale_fallback(&host)
    {
        let resolved = route::resolve_route_with_policy(&host, policy).await;
        app.route_cache.insert(alias.to_string(), resolved.kind);
        return resolved.target;
    }
    fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::HostSource;

    fn mk_host(alias: &str, hostname: &str) -> SshHost {
        SshHost {
            alias: alias.into(),
            hostname: Some(hostname.into()),
            user: None,
            session_user: None,
            port: None,
            identity_file: None,
            proxy_jump: None,
            forwards: Vec::new(),
            tags: Vec::new(),
            landing_dir: None,
            note: None,
            pinned: false,
            extra_options: Vec::new(),
            source: HostSource::SshConfig,
            tailscale: None,
            source_file: PathBuf::from("/tmp/config"),
            is_included: false,
            line_start: 0,
            line_end: 1,
        }
    }

    #[test]
    fn cli_matcher_prefers_exact_alias_and_fuzzy_matches() {
        let hosts = vec![
            mk_host("prod", "10.0.0.1"),
            mk_host("prod-api", "10.0.0.2"),
            mk_host("staging-db", "10.0.0.3"),
        ];

        // Exact alias beats fuzzy match against prod-api
        let exact = match_hosts_for_cli(&hosts, "prod");
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].alias, "prod");

        // Unique fuzzy match
        let db = match_hosts_for_cli(&hosts, "stgdb");
        assert_eq!(db.len(), 1);
        assert_eq!(db[0].alias, "staging-db");

        // Multiple matches
        let multi = match_hosts_for_cli(&hosts, "10.0.0");
        assert_eq!(multi.len(), 3);
    }

    #[test]
    fn resolve_cluster_targets_handles_tag_and_multi_queries() {
        let mut h1 = mk_host("prod-1", "10.0.0.1");
        h1.tags = vec!["prod".into()];
        let mut h2 = mk_host("prod-2", "10.0.0.2");
        h2.tags = vec!["prod".into()];
        let h3 = mk_host("dev-1", "10.0.0.3");
        let hosts = vec![h1, h2, h3];

        let (label, cluster) =
            resolve_cluster_targets(&hosts, &[], Some("prod"), Some("root")).unwrap();
        assert_eq!(label, "tag:prod");
        assert_eq!(cluster.len(), 2);
        assert_eq!(cluster[0].ssh_target(), "root@prod-1");

        let (label, cluster) =
            resolve_cluster_targets(&hosts, &["prod-1".into(), "dev-1".into()], None, None)
                .unwrap();
        assert_eq!(label, "cluster:2");
        assert_eq!(cluster.len(), 2);

        let (_, cluster) =
            resolve_cluster_targets(&hosts, &["admin@dev-1".into()], None, None).unwrap();
        assert_eq!(cluster.len(), 1);
        assert_eq!(cluster[0].alias, "dev-1");
        assert_eq!(cluster[0].ssh_target(), "admin@dev-1");
    }

    #[test]
    fn parses_ethyr_run_command_with_double_dash_and_flag() {
        // `ethyr run s1 s2 -- df -h`
        let cli = Cli::try_parse_from(["ethyr", "run", "s1", "s2", "--", "df", "-h"]).unwrap();
        match cli.command {
            Some(CliCommand::Run {
                targets,
                tag,
                cmd,
                command,
                ..
            }) => {
                assert_eq!(targets, vec!["s1", "s2"]);
                assert!(tag.is_none());
                let resolved =
                    resolve_run_command(&targets, tag.as_deref(), cmd.as_deref(), &command)
                        .unwrap();
                assert_eq!(resolved, "df -h");
            }
            _ => panic!("Expected Run subcommand"),
        }

        // `ethyr run --tag prod -- systemctl status nginx --no-pager` (flags after `--` stay untouched)
        let cli = Cli::try_parse_from([
            "ethyr",
            "run",
            "--tag",
            "prod",
            "--",
            "systemctl",
            "status",
            "nginx",
            "--no-pager",
        ])
        .unwrap();
        match cli.command {
            Some(CliCommand::Run {
                targets,
                tag,
                cmd,
                command,
                ..
            }) => {
                assert!(targets.is_empty());
                assert_eq!(tag.as_deref(), Some("prod"));
                let resolved =
                    resolve_run_command(&targets, tag.as_deref(), cmd.as_deref(), &command)
                        .unwrap();
                assert_eq!(resolved, "systemctl status nginx --no-pager");
            }
            _ => panic!("Expected Run subcommand"),
        }

        // `ethyr run s1 -c "uname -a"`
        let cli = Cli::try_parse_from(["ethyr", "run", "s1", "-c", "uname -a"]).unwrap();
        match cli.command {
            Some(CliCommand::Run {
                targets,
                tag,
                cmd,
                command,
                ..
            }) => {
                let resolved =
                    resolve_run_command(&targets, tag.as_deref(), cmd.as_deref(), &command)
                        .unwrap();
                assert_eq!(targets, vec!["s1"]);
                assert_eq!(resolved, "uname -a");
            }
            _ => panic!("Expected Run subcommand"),
        }

        // Reject missing command or passing both `-c` and `--`
        assert!(resolve_run_command(&["s1".into()], None, None, &[]).is_err());
        assert!(resolve_run_command(&["s1".into()], None, Some("uptime"), &["df".into()]).is_err());
        assert!(resolve_run_command(&[], None, None, &["uptime".into()]).is_err());

        // Global `--host-key` accepts `accept-new` or `ask`
        let cli_ask =
            Cli::try_parse_from(["ethyr", "--host-key", "ask", "run", "s1", "--", "id"]).unwrap();
        assert_eq!(cli_ask.host_key, Some(options::HostKeyPolicy::Ask));

        let cli_tofu =
            Cli::try_parse_from(["ethyr", "run", "--host-key", "accept-new", "s1", "--", "id"])
                .unwrap();
        assert_eq!(cli_tofu.host_key, Some(options::HostKeyPolicy::AcceptNew));

        // `ethyr host validate` parses flags cleanly and rejects conflicting `-i` + `--accept-new`
        let cli_val = Cli::try_parse_from([
            "ethyr",
            "host",
            "validate",
            "--tag",
            "prod",
            "-i",
            "--only-issues",
            "--timeout",
            "3",
        ])
        .unwrap();
        match cli_val.command {
            Some(CliCommand::Host {
                action:
                    HostAction::Validate {
                        targets,
                        tag,
                        interactive,
                        accept_new,
                        only_issues,
                        timeout,
                        ..
                    },
            }) => {
                assert!(targets.is_empty());
                assert_eq!(tag.as_deref(), Some("prod"));
                assert!(interactive);
                assert!(!accept_new);
                assert!(only_issues);
                assert_eq!(timeout, 3);
            }
            _ => panic!("Expected Host Validate subcommand"),
        }

        assert!(Cli::try_parse_from(["ethyr", "host", "validate", "-i", "--accept-new"]).is_err());

        // `ethyr host ls`, `ethyr host tags`, `ethyr setup completion`, `ethyr doctor`
        let cli_ls =
            Cli::try_parse_from(["ethyr", "host", "ls", "--tag", "prod", "--names"]).unwrap();
        match cli_ls.command {
            Some(CliCommand::Host {
                action: HostAction::Ls {
                    tag, names, json, ..
                },
            }) => {
                assert_eq!(tag.as_deref(), Some("prod"));
                assert!(names);
                assert!(!json);
            }
            _ => panic!("Expected Host Ls subcommand"),
        }

        let cli_tags =
            Cli::try_parse_from(["ethyr", "host", "tags", "--no-tailscale", "--json"]).unwrap();
        assert!(matches!(
            cli_tags.command,
            Some(CliCommand::Host {
                action: HostAction::Tags {
                    no_tailscale: true,
                    json: true
                }
            })
        ));

        let cli_comp =
            Cli::try_parse_from(["ethyr", "--theme", "nord", "setup", "completion", "zsh"])
                .unwrap();
        assert_eq!(cli_comp.theme, Some(ui::theme::ThemeName::Nord));
        match cli_comp.command {
            Some(CliCommand::Setup {
                action: SetupAction::Completion { shell },
            }) => {
                assert_eq!(shell, completions::ShellKind::Zsh);
            }
            _ => panic!("Expected Setup Completion subcommand"),
        }

        let cli_doc = Cli::try_parse_from(["ethyr", "doctor", "--json"]).unwrap();
        assert!(matches!(
            cli_doc.command,
            Some(CliCommand::Doctor { json: true })
        ));

        // `ethyr session attach | ls | cluster`
        assert!(matches!(
            Cli::try_parse_from(["ethyr", "session", "attach", "prod", "-s", "work", "-w"])
                .unwrap()
                .command,
            Some(CliCommand::Session {
                action: SessionAction::Attach {
                    ref query,
                    session: Some(ref s),
                    window: true,
                    split: false,
                    ..
                }
            }) if query == "prod" && s == "work"
        ));
        assert!(
            Cli::try_parse_from(["ethyr", "session", "attach", "prod", "-w", "--split"]).is_err()
        );
        assert!(matches!(
            Cli::try_parse_from(["ethyr", "session", "ls", "prod"])
                .unwrap()
                .command,
            Some(CliCommand::Session {
                action: SessionAction::Ls { ref query, .. }
            }) if query == "prod"
        ));
        assert!(matches!(
            Cli::try_parse_from(["ethyr", "session", "cluster", "--tag", "prod", "--no-sync"])
                .unwrap()
                .command,
            Some(CliCommand::Session {
                action: SessionAction::Cluster {
                    tag: Some(ref t),
                    no_sync: true,
                    ..
                }
            }) if t == "prod"
        ));

        // Old v0.2 top-level commands are cleanly removed
        for removed in [
            vec!["ethyr", "ls"],
            vec!["ethyr", "host-validate"],
            vec!["ethyr", "files"],
            vec!["ethyr", "edit", "foo"],
            vec!["ethyr", "attach", "prod"],
            vec!["ethyr", "config", "show"],
            vec!["ethyr", "completions", "bash"],
        ] {
            assert!(
                Cli::try_parse_from(&removed).is_err(),
                "expected removed command {:?} to fail",
                removed
            );
        }
    }

    #[test]
    fn run_only_accepts_exact_targets_and_preserves_arg_boundaries() {
        let hosts = vec![
            mk_host("api-dev", "10.0.0.1"),
            mk_host("api-prod", "10.0.0.2"),
            mk_host("db", "10.0.0.3"),
        ];

        let resolve = |query: &str, matching| {
            resolve_run_targets(&hosts, &[query.to_string()], None, None, matching)
                .map(|found| found.into_iter().map(|h| h.alias).collect::<Vec<_>>())
        };

        // Several hosts look like `api`, a single one looks like `apiprd`: neither is a target.
        let err = resolve("api", TargetMatch::Exact).unwrap_err();
        assert!(err.contains("api-dev") && err.contains("api-prod"), "{err}");
        let err = resolve("apiprd", TargetMatch::Exact).unwrap_err();
        assert!(err.contains("did you mean: api-prod?"), "{err}");
        assert!(resolve("nothing", TargetMatch::Exact).is_err());
        assert!(resolve("api", TargetMatch::Fuzzy).is_err());
        assert_eq!(resolve("apiprd", TargetMatch::Fuzzy).unwrap(), ["api-prod"]);

        // Exact aliases and addresses resolve cleanly.
        for matching in [TargetMatch::Exact, TargetMatch::Fuzzy] {
            assert_eq!(resolve("api-dev", matching).unwrap(), ["api-dev"]);
            assert_eq!(resolve("API-Prod", matching).unwrap(), ["api-prod"]);
            assert_eq!(resolve("root@10.0.0.3", matching).unwrap(), ["db"]);
        }

        // An address shared by several aliases designates none of them.
        let twins = vec![mk_host("web-root", "10.0.0.9"), mk_host("web", "10.0.0.9")];
        let err = resolve_run_targets(&twins, &["10.0.0.9".into()], None, None, TargetMatch::Exact)
            .unwrap_err();
        assert!(err.contains("web-root") && err.contains("web"), "{err}");

        // Argument boundaries after `--` are shell-quoted; `-c` stays raw shell syntax.
        let quoted = resolve_run_command(
            &["db".into()],
            None,
            None,
            &[
                "grep".into(),
                "hello world".into(),
                "/var/log/app.log".into(),
            ],
        )
        .unwrap();
        assert_eq!(quoted, "grep 'hello world' /var/log/app.log");

        let raw =
            resolve_run_command(&["db".into()], None, Some("df -h | head -n 5"), &[]).unwrap();
        assert_eq!(raw, "df -h | head -n 5");
    }

    #[test]
    fn cli_ambiguous_fallback_preserves_requested_user_override() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(
            &cfg,
            "\
Host api-dev
    HostName 10.0.0.1
    User alice

Host api-prod
    HostName 10.0.0.2
    User deploy
",
        )
        .unwrap();

        let mut app = App::new(Some(cfg)).unwrap();
        apply_cli_user_override(
            &mut app,
            &["api-dev".into(), "api-prod".into()],
            Some("auditor"),
        );

        let dev = app.hosts.iter().find(|h| h.alias == "api-dev").unwrap();
        let prod = app.hosts.iter().find(|h| h.alias == "api-prod").unwrap();
        assert_eq!(dev.effective_user(), Some("auditor"));
        assert_eq!(prod.effective_user(), Some("auditor"));
        assert_eq!(dev.ssh_target(), "auditor@api-dev");
        assert_eq!(prod.ssh_target(), "auditor@api-prod");
    }

    #[test]
    fn files_and_edit_cli_parse_local_and_remote_targets() {
        // `ethyr file open` & `ethyr file edit` replace removed top-level `sftp`/`files`/`edit`
        assert!(Cli::try_parse_from(["ethyr", "sftp", "lab1"]).is_err());

        let cli_files_cwd = Cli::try_parse_from(["ethyr", "file", "open"]).unwrap();
        assert!(matches!(
            cli_files_cwd.command,
            Some(CliCommand::File {
                action: FileAction::Open {
                    target: None,
                    user: None
                }
            })
        ));

        let cli_files_remote =
            Cli::try_parse_from(["ethyr", "file", "open", "-l", "root", "lab1:/var/log"]).unwrap();
        assert!(matches!(
            cli_files_remote.command,
            Some(CliCommand::File {
                action: FileAction::Open {
                    target: Some(ref t),
                    user: Some(ref u)
                }
            }) if t == "lab1:/var/log" && u == "root"
        ));

        let cli_edit =
            Cli::try_parse_from(["ethyr", "file", "edit", "lab1:/etc/nginx/nginx.conf"]).unwrap();
        assert!(matches!(
            cli_edit.command,
            Some(CliCommand::File {
                action: FileAction::Edit {
                    target: ref t,
                    user: None
                }
            }) if t == "lab1:/etc/nginx/nginx.conf"
        ));

        // Adaptive `parse_files_target`
        assert!(matches!(
            parse_files_target(None, None).unwrap(),
            FilesTarget::Local(_)
        ));
        assert!(parse_files_target(None, Some("root")).is_err());
        assert_eq!(
            parse_files_target(Some("/etc"), None).unwrap(),
            FilesTarget::Local(PathBuf::from("/etc"))
        );
        assert_eq!(
            parse_files_target(Some("./src"), None).unwrap(),
            FilesTarget::Local(PathBuf::from("./src"))
        );
        assert_eq!(
            parse_files_target(Some("lab1"), None).unwrap(),
            FilesTarget::Remote {
                host_query: "lab1".into(),
                user: None,
                remote_path: None
            }
        );
        assert_eq!(
            parse_files_target(Some("deploy@lab1:/var/log"), None).unwrap(),
            FilesTarget::Remote {
                host_query: "lab1".into(),
                user: Some("deploy".into()),
                remote_path: Some("/var/log".into())
            }
        );
        assert_eq!(
            parse_files_target(Some("lab1:~/app"), Some("root")).unwrap(),
            FilesTarget::Remote {
                host_query: "lab1".into(),
                user: Some("root".into()),
                remote_path: Some("~/app".into())
            }
        );

        // Adaptive `parse_edit_target`
        assert_eq!(
            parse_edit_target("./compose.yml", None).unwrap(),
            EditTarget::Local(PathBuf::from("./compose.yml"))
        );
        assert_eq!(
            parse_edit_target("brand-new-file.yaml", None).unwrap(),
            EditTarget::Local(PathBuf::from("brand-new-file.yaml"))
        );
        assert_eq!(
            parse_edit_target("lab1:/etc/nginx/nginx.conf", None).unwrap(),
            EditTarget::Remote {
                host_query: "lab1".into(),
                user: None,
                remote_path: "/etc/nginx/nginx.conf".into()
            }
        );
        assert_eq!(
            parse_edit_target("dev@lab1:~/app.env", None).unwrap(),
            EditTarget::Remote {
                host_query: "lab1".into(),
                user: Some("dev".into()),
                remote_path: "~/app.env".into()
            }
        );
        assert_eq!(
            parse_edit_target("lab1:/etc/hosts", Some("root")).unwrap(),
            EditTarget::Remote {
                host_query: "lab1".into(),
                user: Some("root".into()),
                remote_path: "/etc/hosts".into()
            }
        );
        // `-l` without `host:/path` must error cleanly
        assert!(parse_edit_target("lab1", Some("root")).is_err());
        assert!(parse_edit_target("./local.yml", Some("root")).is_err());

        // `ethyr setup config init|edit|show|validate`
        assert!(matches!(
            Cli::try_parse_from(["ethyr", "setup", "config", "init"])
                .unwrap()
                .command,
            Some(CliCommand::Setup {
                action: SetupAction::Config {
                    action: ConfigAction::Init
                }
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["ethyr", "setup", "config", "edit"])
                .unwrap()
                .command,
            Some(CliCommand::Setup {
                action: SetupAction::Config {
                    action: ConfigAction::Edit
                }
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["ethyr", "setup", "config", "show"])
                .unwrap()
                .command,
            Some(CliCommand::Setup {
                action: SetupAction::Config {
                    action: ConfigAction::Show
                }
            })
        ));
        assert!(matches!(
            Cli::try_parse_from(["ethyr", "setup", "config", "validate"])
                .unwrap()
                .command,
            Some(CliCommand::Setup {
                action: SetupAction::Config {
                    action: ConfigAction::Validate
                }
            })
        ));
    }
}
