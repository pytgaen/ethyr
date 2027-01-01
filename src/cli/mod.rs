pub mod args;
pub mod config_cmd;
pub mod host;
pub mod run;
pub mod targets;

use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};

use crate::app::{App, Modal};
use crate::cli::args::{
    Cli, CliCommand, EditTarget, FileAction, FilesTarget, HostAction, SessionAction, SetupAction,
    parse_edit_target, parse_files_target, split_user_query,
};
use crate::cli::config_cmd::handle_config_command;
use crate::cli::host::{execute_cli_host_validate, execute_cli_ls};
use crate::cli::run::{confirm_protected_run, execute_cli_run, resolve_run_command};
use crate::cli::targets::{
    TargetMatch, apply_cli_user_override, discover_tailscale, match_hosts_for_cli,
    resolve_cluster_targets, resolve_run_targets,
};
use crate::cli_color;
use crate::completions;
use crate::config::history::ConnectionKind;
use crate::doctor;
use crate::editor::{EditorTarget, MAX_EDITOR_BYTES, MiniEditor};
use crate::sftp::client::RemoteSftpClient;
use crate::ssh::{route, session, tmux};

/// Result of dispatching a CLI subcommand.
pub enum CliOutcome {
    /// Command completed (or exited via `exec`); do not enter the TUI.
    Done,
    /// Continue into the interactive TUI loop.
    LaunchTui,
}

/// Handle offline commands BEFORE loading SSH inventory or blocking on broken TOML
/// so diagnostics and repair commands remain accessible offline.
///
/// Returns `Some(exit_code)` when handled, or `None` if execution should proceed.
pub fn handle_offline(cli: &Cli) -> Option<i32> {
    match &cli.command {
        Some(CliCommand::Doctor { json }) => {
            let env = doctor::DoctorEnv::from_system(cli.config.clone());
            let report = doctor::run_doctor(&env);
            if *json {
                if let Ok(serialized) = serde_json::to_string_pretty(&report) {
                    println!("{serialized}");
                }
            } else {
                print!("{}", cli_color::stdout(&report.format_human()));
            }
            Some(report.exit_code())
        }
        Some(CliCommand::Setup {
            action: SetupAction::Config { action },
        }) => {
            let action = match action {
                args::ConfigAction::Init => args::ConfigAction::Init,
                args::ConfigAction::Edit => args::ConfigAction::Edit,
                args::ConfigAction::Show => args::ConfigAction::Show,
                args::ConfigAction::Validate => args::ConfigAction::Validate,
            };
            Some(handle_config_command(
                action,
                cli.theme,
                cli.route,
                cli.host_key,
            ))
        }
        Some(CliCommand::Setup {
            action: SetupAction::Completion { shell },
        }) => {
            print!("{}", completions::generate_completion(*shell));
            Some(0)
        }
        Some(CliCommand::Setup {
            action: SetupAction::Shell { shell },
        }) => {
            print!("{}", completions::generate_shell_setup(*shell));
            Some(0)
        }
        _ => None,
    }
}

/// Dispatch the parsed subcommand (or default TUI startup).
pub async fn dispatch(
    app: &mut App,
    command: Option<CliCommand>,
    ignored_files: &[String],
) -> anyhow::Result<CliOutcome> {
    match command {
        None => {
            if let Some(warning) = ignored_files.first() {
                app.set_error(warning.clone());
            }
            app.trigger_tailscale_refresh();
            app.trigger_auto_ping_if_configured();
            Ok(CliOutcome::LaunchTui)
        }
        Some(CliCommand::Ssh { query, user }) => dispatch_ssh(app, &query, user.as_deref()).await,
        Some(CliCommand::File {
            action: FileAction::Open { target, user },
        }) => dispatch_file_open(app, target.as_deref(), user.as_deref()).await,
        Some(CliCommand::File {
            action: FileAction::Edit { target, user },
        }) => dispatch_file_edit(app, &target, user.as_deref()).await,
        Some(CliCommand::Session { action }) => dispatch_session(app, action).await,
        Some(CliCommand::Run {
            targets,
            tag,
            cmd,
            user,
            yes,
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
            discover_tailscale(app).await;
            let hosts = match resolve_run_targets(
                &app.hosts,
                &targets,
                tag.as_deref(),
                user.as_deref(),
                TargetMatch::Exact,
            ) {
                Ok(h) => h,
                Err(msg) => {
                    eprintln!("ethyr run: {msg}");
                    std::process::exit(1);
                }
            };
            let can_answer = io::stdin().is_terminal() && io::stderr().is_terminal();
            let mut stdin = io::stdin().lock();
            let answer = can_answer.then_some(&mut stdin as &mut dyn io::BufRead);
            if !yes && let Err(msg) = confirm_protected_run(app, &hosts, &cmd_str, answer) {
                eprintln!("ethyr run: {msg}");
                std::process::exit(1);
            }
            let code = execute_cli_run(app, hosts, &cmd_str, json).await;
            if code != 0 {
                std::process::exit(code);
            }
            Ok(CliOutcome::Done)
        }
        Some(CliCommand::Host { action }) => dispatch_host(app, action).await,
        Some(CliCommand::Doctor { .. }) | Some(CliCommand::Setup { .. }) => {
            unreachable!("handled before config.toml loading")
        }
    }
}

async fn dispatch_ssh(
    app: &mut App,
    query: &str,
    user: Option<&str>,
) -> anyhow::Result<CliOutcome> {
    let (inline_user, host_query) = split_user_query(query);
    let effective_user = user.or(inline_user).map(ToString::to_string);
    discover_tailscale(app).await;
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
            Ok(CliOutcome::Done)
        }
        n => {
            let aliases: Vec<String> = matches.iter().map(|h| h.alias.clone()).collect();
            apply_cli_user_override(app, &aliases, effective_user.as_deref());
            app.search_query = host_query.to_string();
            let user_note = effective_user
                .as_deref()
                .map(|u| format!(" as '{u}'"))
                .unwrap_or_default();
            app.set_info(format!(
                "{n} hosts matched '{host_query}'{user_note} — press Enter to SSH"
            ));
            Ok(CliOutcome::LaunchTui)
        }
    }
}

async fn dispatch_file_open(
    app: &mut App,
    target: Option<&str>,
    user: Option<&str>,
) -> anyhow::Result<CliOutcome> {
    let parsed = match parse_files_target(target, user) {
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
            let canonical = match crate::fsutil::real_path(&abs) {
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
            discover_tailscale(app).await;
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
                    let aliases: Vec<String> = matches.iter().map(|h| h.alias.clone()).collect();
                    apply_cli_user_override(app, &aliases, effective_user.as_deref());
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
    Ok(CliOutcome::LaunchTui)
}

async fn dispatch_file_edit(
    app: &mut App,
    target: &str,
    user: Option<&str>,
) -> anyhow::Result<CliOutcome> {
    let parsed = match parse_edit_target(target, user) {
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
                            eprintln!("ethyr file edit: cannot read '{}': {err}", abs.display());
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
            discover_tailscale(app).await;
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
    Ok(CliOutcome::LaunchTui)
}

async fn dispatch_session(app: &mut App, action: SessionAction) -> anyhow::Result<CliOutcome> {
    match action {
        SessionAction::Attach {
            query,
            user,
            session,
            window,
            split,
        } => {
            discover_tailscale(app).await;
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
                        return Ok(CliOutcome::Done);
                    }
                    if split {
                        tmux::open_in_local_tmux_split(
                            app.custom_config_arg.as_deref(),
                            &target,
                            Some(&sess_name),
                            app.host_key_policy(),
                        )?;
                        return Ok(CliOutcome::Done);
                    }

                    session::replace_process(tmux::remote_attach_command(
                        app.custom_config_arg.as_deref(),
                        &target,
                        &sess_name,
                        app.host_key_policy(),
                        host.landing_dir.as_deref(),
                        host.has_remote_command(),
                    ))?;
                    Ok(CliOutcome::Done)
                }
                n => {
                    let aliases: Vec<String> = matches.iter().map(|h| h.alias.clone()).collect();
                    apply_cli_user_override(app, &aliases, effective_user.as_deref());
                    app.search_query = host_query.to_string();
                    let user_note = effective_user
                        .as_deref()
                        .map(|u| format!(" as '{u}'"))
                        .unwrap_or_default();
                    app.set_info(format!(
                        "{n} hosts matched '{host_query}'{user_note} — press 'a' to attach or 'S' for remote sessions"
                    ));
                    Ok(CliOutcome::LaunchTui)
                }
            }
        }
        SessionAction::Ls { query, user } => {
            discover_tailscale(app).await;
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
            Ok(CliOutcome::Done)
        }
        SessionAction::Cluster {
            queries,
            tag,
            user,
            session,
            no_sync,
        } => {
            if queries.is_empty() && tag.is_none() {
                eprintln!(
                    "ethyr session cluster: provide at least one <query> or --tag <tag> (see `ethyr session cluster --help`)"
                );
                std::process::exit(1);
            }
            discover_tailscale(app).await;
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
            let mut targets: Vec<(String, route::SshTarget)> = Vec::with_capacity(hosts.len());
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
            if let Some(cmd) = attach {
                session::replace_process(cmd)?;
            }
            Ok(CliOutcome::Done)
        }
    }
}

async fn dispatch_host(app: &mut App, action: HostAction) -> anyhow::Result<CliOutcome> {
    match action {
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
        } => {
            discover_tailscale(app).await;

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
                app,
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
            Ok(CliOutcome::Done)
        }
        HostAction::Ls {
            query,
            tag,
            names,
            no_tailscale,
            json,
        } => {
            if !no_tailscale {
                discover_tailscale(app).await;
            }
            execute_cli_ls(app, query.as_deref(), tag.as_deref(), names, false, json);
            Ok(CliOutcome::Done)
        }
        HostAction::Tags { no_tailscale, json } => {
            if !no_tailscale {
                discover_tailscale(app).await;
            }
            execute_cli_ls(app, None, None, false, true, json);
            Ok(CliOutcome::Done)
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::args::*;
    use super::run::resolve_run_command;
    use super::targets::*;
    use super::*;
    use crate::config::{HostSource, SshHost};
    use crate::ssh::options;
    use crate::ui;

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

    #[test]
    fn resolve_run_targets_deduplicates_duplicate_host_blocks_with_same_tag() {
        let cfg = "\
# tags: prod
Host web-1
    HostName 192.0.2.10
    User deploy

# tags: prod
Host web-1
    Port 2207
";
        let hosts = crate::config::parser::parse_config_str(cfg, Path::new("/tmp/config"), false).0;
        assert_eq!(hosts.len(), 2);
        let targets =
            resolve_run_targets(&hosts, &[], Some("prod"), None, TargetMatch::Exact).unwrap();
        assert_eq!(targets.len(), 1, "duplicate alias blocks must deduplicate");
        assert_eq!(targets[0].alias, "web-1");
    }
}
