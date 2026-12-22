mod app;
mod completions;
mod config;
mod fsutil;
mod sftp;
mod ssh;
mod ui;

use std::io::{self, IsTerminal, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use crossterm::cursor::{MoveTo, Show};
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
};
use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;
use serde::Serialize;

use crate::app::{App, PendingSuspend};
use crate::config::{SshHost, writer};
use crate::sftp::{editor, sync};
use crate::ssh::{keys, options, route, session, snippets, tailscale, tmux};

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
    /// Open dual-pane SFTP directly on a host (supports `user@query` or `-l <user>`)
    Sftp {
        /// Host alias, hostname, IP or tag query (optionally `user@query`)
        query: String,
        /// Override SSH username for this SFTP session
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
    },
    /// Attach to a remote tmux session, or launch a multi-host local tmux cluster
    Attach {
        /// One or more host queries (alias, hostname, IP or tag; optionally `user@query`)
        queries: Vec<String>,
        /// Target all hosts matching this tag (e.g. --tag prod)
        #[arg(long)]
        tag: Option<String>,
        /// Override SSH username (applies to matched host(s))
        #[arg(short = 'l', long = "user")]
        user: Option<String>,
        /// Remote tmux session name (defaults to `main` for single-host attach)
        #[arg(short = 's', long = "session")]
        session: Option<String>,
        /// List active remote tmux sessions on the matched host
        #[arg(long = "ls")]
        list: bool,
        /// Open in a new local tmux window (when already inside tmux)
        #[arg(short = 'w', long = "window")]
        window: bool,
        /// Open in a local tmux vertical split pane (when already inside tmux)
        #[arg(long = "split")]
        split: bool,
        /// Disable synchronize-panes when launching a multi-host cluster
        #[arg(long = "no-sync")]
        no_sync: bool,
    },
    /// Execute a command in parallel across one or more hosts (e.g. `ethyr run s1 s2 -- df -h`)
    Run {
        /// Target host queries (fuzzy alias, hostname, or user@host)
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
    /// Audit connectivity, host keys (`known_hosts`), and SSH auth across hosts
    #[command(name = "host-validate")]
    HostValidate {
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
    /// List SSH config & Tailscale hosts (supports `--tag`, `--names`, `--tags`, `--json`)
    Ls {
        /// Optional fuzzy query to filter hosts
        query: Option<String>,
        /// Filter by tag (e.g. --tag prod)
        #[arg(long)]
        tag: Option<String>,
        /// Print only host aliases, one per line (useful for scripts & shell completion)
        #[arg(long, conflicts_with = "tags")]
        names: bool,
        /// Print all unique tags, one per line (useful for shell completion)
        #[arg(long, conflicts_with = "names")]
        tags: bool,
        /// Skip Tailscale peer discovery (instant, ~/.ssh/config only)
        #[arg(long = "no-tailscale")]
        no_tailscale: bool,
        /// Emit structured JSON inventory
        #[arg(long)]
        json: bool,
    },
    /// Generate dynamic shell completion script (`bash`, `zsh`, or `fish`)
    Completions {
        /// Target shell
        #[arg(value_enum)]
        shell: completions::ShellKind,
    },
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
    let mut app = App::new(cli.config.clone())?;
    app.cli_route_override = cli.route;
    app.cli_host_key_override = cli.host_key;
    app.cli_theme_override = cli.theme;

    match cli.command {
        None => {
            app.trigger_tailscale_refresh();
        }
        Some(CliCommand::Ssh { query, user }) => {
            let (inline_user, host_query) = split_user_query(&query);
            let effective_user = user.as_deref().or(inline_user).map(ToString::to_string);
            let discovery = tailscale::discover_peers().await;
            app.apply_tailscale_discovery(discovery);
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
                    let status = session::run_interactive_ssh(
                        app.custom_config_arg.as_deref(),
                        &resolved.target,
                        app.host_key_policy(),
                    )?;
                    if !status.success() {
                        std::process::exit(status.code().unwrap_or(1));
                    }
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
        Some(CliCommand::Sftp { query, user }) => {
            let (inline_user, host_query) = split_user_query(&query);
            let effective_user = user.as_deref().or(inline_user).map(ToString::to_string);
            let discovery = tailscale::discover_peers().await;
            app.apply_tailscale_discovery(discovery);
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
                    app.connect_sftp(&host);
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
                        "{n} hosts matched '{host_query}'{user_note} — select one and press 'f' for SFTP"
                    ));
                }
            }
        }
        Some(CliCommand::Attach {
            queries,
            tag,
            user,
            session,
            list,
            window,
            split,
            no_sync,
        }) => {
            if queries.is_empty() && tag.is_none() {
                eprintln!(
                    "ethyr attach: provide at least one <query> or --tag <tag> (see `ethyr attach --help`)"
                );
                std::process::exit(1);
            }
            let discovery = tailscale::discover_peers().await;
            app.apply_tailscale_discovery(discovery);

            let resolved =
                resolve_attach_targets(&app.hosts, &queries, tag.as_deref(), user.as_deref());
            match resolved {
                AttachTargets::None(msg) => {
                    eprintln!("ethyr attach: {msg}");
                    std::process::exit(1);
                }
                AttachTargets::AmbiguousSingle {
                    query,
                    aliases,
                    user: eff_user,
                } => {
                    let count = aliases.len();
                    apply_cli_user_override(&mut app, &aliases, eff_user.as_deref());
                    app.search_query = query.clone();
                    let user_note = eff_user
                        .as_deref()
                        .map(|u| format!(" as '{u}'"))
                        .unwrap_or_default();
                    app.set_info(format!(
                        "{count} hosts matched '{query}'{user_note} — press 'A' to attach or 'S' for remote sessions"
                    ));
                }
                AttachTargets::Single(host) => {
                    let policy = app.route_policy_for(&host.alias);
                    let resolved = route::resolve_route_with_policy(&host, policy).await;
                    let target = resolved.target;
                    if list {
                        match tmux::list_remote_sessions(
                            app.custom_config_arg.as_deref(),
                            &target,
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
                                eprintln!("ethyr attach --ls ({}): {err}", host.alias);
                                std::process::exit(1);
                            }
                        }
                        return Ok(());
                    }

                    let sess_name = session.as_deref().unwrap_or("main");
                    app.local_state.record_connection(&host.alias);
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
                            Some(sess_name),
                            app.host_key_policy(),
                        )?;
                        return Ok(());
                    }
                    if split {
                        tmux::open_in_local_tmux_split(
                            app.custom_config_arg.as_deref(),
                            &target,
                            Some(sess_name),
                            app.host_key_policy(),
                        )?;
                        return Ok(());
                    }

                    let status = tmux::run_interactive_remote_attach(
                        app.custom_config_arg.as_deref(),
                        &target,
                        sess_name,
                        app.host_key_policy(),
                    )?;
                    if !status.success() {
                        std::process::exit(status.code().unwrap_or(1));
                    }
                    return Ok(());
                }
                AttachTargets::Cluster { label, hosts } => {
                    let mut targets: Vec<(String, String)> = Vec::with_capacity(hosts.len());
                    for h in &hosts {
                        let policy = app.route_policy_for(&h.alias);
                        let resolved = route::resolve_route_with_policy(h, policy).await;
                        app.local_state.record_connection(&h.alias);
                        targets.push((h.alias.clone(), resolved.target));
                    }
                    tmux::open_local_tmux_cluster(
                        app.custom_config_arg.as_deref(),
                        &label,
                        &targets,
                        session.as_deref(),
                        !no_sync,
                        app.host_key_policy(),
                    )?;
                    return Ok(());
                }
            }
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

            let discovery = tailscale::discover_peers().await;
            app.apply_tailscale_discovery(discovery);

            let resolved_targets =
                resolve_run_targets(&app.hosts, &targets, tag.as_deref(), user.as_deref());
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
        Some(CliCommand::HostValidate {
            targets,
            tag,
            interactive,
            accept_new,
            only_issues,
            include_git,
            timeout,
            user,
            json,
        }) => {
            let discovery = tailscale::discover_peers().await;
            app.apply_tailscale_discovery(discovery);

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
                match resolve_run_targets(&app.hosts, &targets, tag.as_deref(), user.as_deref()) {
                    Ok(h) => (h, 0),
                    Err(msg) => {
                        eprintln!("ethyr host-validate: {msg}");
                        std::process::exit(1);
                    }
                }
            };

            if hosts.is_empty() {
                eprintln!("ethyr host-validate: no hosts to validate");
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
        Some(CliCommand::Ls {
            query,
            tag,
            names,
            tags,
            no_tailscale,
            json,
        }) => {
            if !no_tailscale {
                let discovery = tailscale::discover_peers().await;
                app.apply_tailscale_discovery(discovery);
            }
            execute_cli_ls(&app, query.as_deref(), tag.as_deref(), names, tags, json);
            return Ok(());
        }
        Some(CliCommand::Completions { shell }) => {
            print!("{}", completions::generate_completion(shell));
            return Ok(());
        }
    }

    let mut terminal = setup_terminal()?;
    let run_result = run_event_loop(&mut terminal, &mut app).await;
    restore_terminal(&mut terminal)?;

    app.tunnels.stop_all();
    if let Some(client) = app.sftp.remote_client.take() {
        client.close().await;
    }

    run_result
}

fn setup_terminal() -> anyhow::Result<Terminal<CrosstermBackend<io::Stdout>>> {
    enable_raw_mode()?;
    let mut stdout = io::stdout();
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        Clear(ClearType::All),
        MoveTo(0, 0)
    )?;
    stdout.flush()?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok(terminal)
}

fn restore_terminal(terminal: &mut Terminal<CrosstermBackend<io::Stdout>>) -> anyhow::Result<()> {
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
) -> anyhow::Result<()> {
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
            break;
        }

        if let Some(suspend) = app.pending_suspend.take() {
            handle_suspend(terminal, app, suspend).await?;
            last_tick = Instant::now();
            continue;
        }

        // Poll stdin synchronously with a short timeout (no background EventStream reader thread,
        // so child processes like `ssh`, `$EDITOR`, `tmux`, `rsync` get clean exclusive tty access).
        if event::poll(Duration::from_millis(25))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    app.handle_key(key);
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

    Ok(())
}

async fn handle_suspend(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
    suspend: PendingSuspend,
) -> anyhow::Result<()> {
    // If an interactive SSH/Attach targets a dual-route host whose background probe
    // hasn't completed yet, resolve the best route before leaving the TUI.
    let suspend = match suspend {
        PendingSuspend::Ssh { alias, target } => {
            let final_target = ensure_resolved_target(app, &alias, target).await;
            PendingSuspend::Ssh {
                alias,
                target: final_target,
            }
        }
        PendingSuspend::RemoteTmuxAttach {
            alias,
            target,
            session,
        } => {
            let final_target = ensure_resolved_target(app, &alias, target).await;
            PendingSuspend::RemoteTmuxAttach {
                alias,
                target: final_target,
                session,
            }
        }
        other => other,
    };

    restore_terminal(terminal)?;

    match suspend {
        PendingSuspend::Ssh { alias, target } => {
            let res = session::run_interactive_ssh(
                app.custom_config_arg.as_deref(),
                &target,
                app.host_key_policy(),
            );
            reenter_tui(terminal)?;
            match res {
                Ok(status) if status.success() => {
                    app.set_info(format!("Closed SSH session '{alias}'"));
                }
                Ok(status) => {
                    app.set_info(format!("SSH session '{alias}' exited with {status}"));
                }
                Err(err) => {
                    app.set_error(err.to_string());
                }
            }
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
            let res = editor::open_in_editor(&path);
            reenter_tui(terminal)?;
            let _ = app.sftp.refresh_local();
            match res {
                Ok(()) => app.set_success(format!("Finished editing {}", path.display())),
                Err(err) => app.set_error(err.to_string()),
            }
        }
        PendingSuspend::EditRemote { temp } => {
            let res = editor::open_in_editor(&temp.local_path);
            reenter_tui(terminal)?;
            match res {
                Ok(()) => app.finish_remote_edit(temp),
                Err(err) => app.set_error(err.to_string()),
            }
        }
        PendingSuspend::Rsync { job } => {
            let res = sync::run_interactive_rsync(
                app.custom_config_arg.as_deref(),
                &job,
                app.host_key_policy(),
            );
            reenter_tui(terminal)?;
            app.refresh_after_rsync();
            match res {
                Ok(status) if status.success() => {
                    let note = if job.dry_run { " (dry-run)" } else { "" };
                    app.set_success(format!("Rsync {} completed{note}", job.direction.label()));
                }
                Ok(status) => {
                    app.set_error(format!("Rsync exited with {status}"));
                }
                Err(err) => {
                    app.set_error(err.to_string());
                }
            }
        }
        PendingSuspend::RemoteTmuxAttach {
            alias,
            target,
            session,
        } => {
            let res = tmux::run_interactive_remote_attach(
                app.custom_config_arg.as_deref(),
                &target,
                &session,
                app.host_key_policy(),
            );
            reenter_tui(terminal)?;
            match res {
                Ok(status) if status.success() => {
                    app.set_info(format!("Detached from tmux '{session}' on '{alias}'"));
                }
                Ok(status) => {
                    app.set_info(format!(
                        "Remote tmux '{session}' on '{alias}' exited with {status}"
                    ));
                }
                Err(err) => app.set_error(err.to_string()),
            }
        }
        PendingSuspend::TmuxCluster {
            window_name,
            targets,
            remote_session,
            sync,
        } => {
            let res = tmux::open_local_tmux_cluster(
                app.custom_config_arg.as_deref(),
                &window_name,
                &targets,
                remote_session.as_deref(),
                sync,
                app.host_key_policy(),
            );
            reenter_tui(terminal)?;
            match res {
                Ok(()) => app.set_info(format!("Closed tmux cluster '{window_name}'")),
                Err(err) => app.set_error(err.to_string()),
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

enum AttachTargets {
    None(String),
    AmbiguousSingle {
        query: String,
        aliases: Vec<String>,
        user: Option<String>,
    },
    Single(Box<SshHost>),
    Cluster {
        label: String,
        hosts: Vec<SshHost>,
    },
}

fn resolve_attach_targets(
    hosts: &[SshHost],
    queries: &[String],
    tag: Option<&str>,
    global_user: Option<&str>,
) -> AttachTargets {
    if let Some(t) = tag {
        let matched: Vec<SshHost> = hosts
            .iter()
            .filter(|h| h.tags.iter().any(|ht| ht.eq_ignore_ascii_case(t)))
            .cloned()
            .map(|mut h| {
                if let Some(u) = global_user {
                    h.session_user = Some(u.to_string());
                }
                h
            })
            .collect();
        return match matched.len() {
            0 => AttachTargets::None(format!("no host found with tag '{t}'")),
            1 => AttachTargets::Single(Box::new(matched.into_iter().next().unwrap())),
            _ => AttachTargets::Cluster {
                label: format!("tag:{t}"),
                hosts: matched,
            },
        };
    }

    if queries.len() == 1 {
        let (inline_user, q) = split_user_query(&queries[0]);
        let eff_user = global_user.or(inline_user);
        let matched = match_hosts_for_cli(hosts, q);
        return match matched.len() {
            0 => AttachTargets::None(format!("no host matching '{q}' in SSH config or Tailscale")),
            1 => {
                let mut h = matched[0].clone();
                if let Some(u) = eff_user {
                    h.session_user = Some(u.to_string());
                }
                AttachTargets::Single(Box::new(h))
            }
            _ => AttachTargets::AmbiguousSingle {
                query: q.to_string(),
                aliases: matched.iter().map(|h| h.alias.clone()).collect(),
                user: eff_user.map(ToString::to_string),
            },
        };
    }

    let mut chosen: Vec<SshHost> = Vec::new();
    for raw_q in queries {
        let (inline_user, q) = split_user_query(raw_q);
        let eff_user = global_user.or(inline_user);
        let matched = match_hosts_for_cli(hosts, q);
        match matched.len() {
            0 => return AttachTargets::None(format!("no host matching '{q}'")),
            1 => {
                let mut h = matched[0].clone();
                if let Some(u) = eff_user {
                    h.session_user = Some(u.to_string());
                }
                if !chosen.iter().any(|existing| {
                    existing.alias == h.alias && existing.session_user == h.session_user
                }) {
                    chosen.push(h);
                }
            }
            _ => {
                let candidates: Vec<&str> = matched.iter().map(|h| h.alias.as_str()).collect();
                return AttachTargets::None(format!(
                    "ambiguous host query '{q}' matches {} hosts: {} — use exact aliases or --tag",
                    candidates.len(),
                    candidates.join(", ")
                ));
            }
        }
    }

    match chosen.len() {
        0 => AttachTargets::None("no matching hosts".to_string()),
        1 => AttachTargets::Single(Box::new(chosen.into_iter().next().unwrap())),
        n => AttachTargets::Cluster {
            label: format!("cluster:{n}"),
            hosts: chosen,
        },
    }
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

fn resolve_run_targets(
    hosts: &[SshHost],
    queries: &[String],
    tag: Option<&str>,
    global_user: Option<&str>,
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
        let chosen_host = match matched.len() {
            0 => return Err(format!("no host matching '{q}' in SSH config or Tailscale")),
            1 => matched[0],
            _ => {
                let candidates: Vec<&str> = matched.iter().map(|h| h.alias.as_str()).collect();
                return Err(format!(
                    "ambiguous host query '{q}' matches {} hosts: {} — specify an exact alias or use --tag",
                    candidates.len(),
                    candidates.join(", ")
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
                    println!(
                        "{color}{icon} {alias}\x1b[0m \x1b[90m[exit {exit_code} • {duration_ms}ms{route_tag}]\x1b[0m"
                    );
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
                    println!(
                        "\x1b[31m✗ {alias}\x1b[0m \x1b[90m[{duration_ms}ms]\x1b[0m \x1b[31m{message}\x1b[0m\n"
                    );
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
            eprintln!("ethyr host-validate: --interactive requires a TTY");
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
            println!(
                "{color}{icon} {:<alias_width$}  {:<11}\x1b[0m \x1b[90m[{:>4}ms{route_tag}]\x1b[0m  {}",
                alias,
                outcome.status.label(),
                outcome.duration_ms,
                outcome.detail
            );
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
                "Tip: run `ethyr host-validate -i` to verify fingerprints interactively, or `--accept-new` (TOFU)."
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

    println!(
        "\x1b[1m{:<alias_w$}  {:<addr_w$}  {:<11}  TAGS\x1b[0m",
        "ALIAS", "ADDRESS", "SOURCE"
    );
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
        println!(
            "{:<alias_w$}  {:<addr_w$}  {src_color}{:<11}\x1b[0m  \x1b[90m{}\x1b[0m",
            h.alias,
            h.display_address(),
            src_label,
            tags_str
        );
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
    fn resolve_attach_targets_handles_tag_and_multi_queries() {
        let mut h1 = mk_host("prod-1", "10.0.0.1");
        h1.tags = vec!["prod".into()];
        let mut h2 = mk_host("prod-2", "10.0.0.2");
        h2.tags = vec!["prod".into()];
        let h3 = mk_host("dev-1", "10.0.0.3");
        let hosts = vec![h1, h2, h3];

        match resolve_attach_targets(&hosts, &[], Some("prod"), Some("root")) {
            AttachTargets::Cluster { label, hosts } => {
                assert_eq!(label, "tag:prod");
                assert_eq!(hosts.len(), 2);
                assert_eq!(hosts[0].ssh_target(), "root@prod-1");
            }
            _ => panic!("Expected Cluster for --tag prod"),
        }

        match resolve_attach_targets(&hosts, &["prod-1".into(), "dev-1".into()], None, None) {
            AttachTargets::Cluster { hosts, .. } => assert_eq!(hosts.len(), 2),
            _ => panic!("Expected Cluster for 2 queries"),
        }

        match resolve_attach_targets(&hosts, &["admin@dev-1".into()], None, None) {
            AttachTargets::Single(h) => {
                assert_eq!(h.alias, "dev-1");
                assert_eq!(h.ssh_target(), "admin@dev-1");
            }
            _ => panic!("Expected Single for admin@dev-1"),
        }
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

        // `ethyr host-validate` parses flags cleanly and rejects conflicting `-i` + `--accept-new`
        let cli_val = Cli::try_parse_from([
            "ethyr",
            "host-validate",
            "--tag",
            "prod",
            "-i",
            "--only-issues",
            "--timeout",
            "3",
        ])
        .unwrap();
        match cli_val.command {
            Some(CliCommand::HostValidate {
                targets,
                tag,
                interactive,
                accept_new,
                only_issues,
                timeout,
                ..
            }) => {
                assert!(targets.is_empty());
                assert_eq!(tag.as_deref(), Some("prod"));
                assert!(interactive);
                assert!(!accept_new);
                assert!(only_issues);
                assert_eq!(timeout, 3);
            }
            _ => panic!("Expected HostValidate subcommand"),
        }

        assert!(Cli::try_parse_from(["ethyr", "host-validate", "-i", "--accept-new"]).is_err());

        // `ethyr ls` & `ethyr completions`
        let cli_ls = Cli::try_parse_from(["ethyr", "ls", "--tag", "prod", "--names"]).unwrap();
        match cli_ls.command {
            Some(CliCommand::Ls {
                tag,
                names,
                tags,
                json,
                ..
            }) => {
                assert_eq!(tag.as_deref(), Some("prod"));
                assert!(names);
                assert!(!tags);
                assert!(!json);
            }
            _ => panic!("Expected Ls subcommand"),
        }
        assert!(Cli::try_parse_from(["ethyr", "ls", "--names", "--tags"]).is_err());

        let cli_comp =
            Cli::try_parse_from(["ethyr", "--theme", "nord", "completions", "zsh"]).unwrap();
        assert_eq!(cli_comp.theme, Some(ui::theme::ThemeName::Nord));
        match cli_comp.command {
            Some(CliCommand::Completions { shell }) => {
                assert_eq!(shell, completions::ShellKind::Zsh);
            }
            _ => panic!("Expected Completions subcommand"),
        }
    }

    #[test]
    fn run_rejects_ambiguous_targets_and_preserves_arg_boundaries() {
        let hosts = vec![
            mk_host("api-dev", "10.0.0.1"),
            mk_host("api-prod", "10.0.0.2"),
            mk_host("db", "10.0.0.3"),
        ];

        // Ambiguous query `api` MUST fail with candidate list rather than picking `api-dev` silently.
        let err = resolve_run_targets(&hosts, &["api".into()], None, None).unwrap_err();
        assert!(err.contains("ambiguous"), "got: {err}");
        assert!(err.contains("api-dev"));
        assert!(err.contains("api-prod"));

        // Exact aliases resolve cleanly.
        let ok = resolve_run_targets(&hosts, &["api-dev".into(), "db".into()], None, None).unwrap();
        assert_eq!(ok.len(), 2);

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
}
