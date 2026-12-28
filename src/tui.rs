use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Context;
use crossterm::cursor::{MoveTo, Show};
use crossterm::event::{
    self, DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste,
    EnableFocusChange, EnableMouseCapture, Event, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode, supports_keyboard_enhancement,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

use crate::app::{App, PendingSuspend};
use crate::config::writer;
use crate::sftp::editor as sftp_editor;
use crate::ssh::{control_master, keys, route, session, tmux};
use crate::ui;

/// Run the interactive TUI lifecycle, tear down background work cleanly on exit,
/// and hand off to any requested foreground SSH/tmux session via `exec(2)`.
pub async fn run_tui(mut app: App, print_dir: Option<PathBuf>) -> anyhow::Result<()> {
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
        Some(fg) => fg.command(&app)?.map_or(Ok(()), session::replace_process),
        None => {
            if let (Some(out_file), Some(dir)) = (print_dir, app.exit_cd_dir) {
                let _ = std::fs::write(out_file, format!("{}\n", dir.display()));
            }
            Ok(())
        }
    }
}

/// An interactive session opened from the TUI: it either replaces ethyr or runs as its child
/// (see [`App::returns_after_ssh`]).
enum ForegroundSession {
    Ssh {
        alias: String,
        target: route::SshTarget,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    RemoteTmuxAttach {
        alias: String,
        target: route::SshTarget,
        session: String,
        landing_dir: Option<String>,
        has_remote_command: bool,
    },
    TmuxCluster {
        window_name: String,
        targets: Vec<(String, route::SshTarget)>,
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
        EnableBracketedPaste,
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
        DisableBracketedPaste,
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
    let tick_rate = Duration::from_millis(250);
    let mut dirty = true;
    // Reuse at most one blocking stdin poller task at a time and always join it before
    // suspending or exiting so child processes (`ssh`, `$EDITOR`, `tmux`) get exclusive tty access.
    let mut stdin_poll: Option<tokio::task::JoinHandle<io::Result<bool>>> = None;

    loop {
        // Drain all ready async events (pings, SFTP progress, telemetry, snippets, Tailscale)
        while let Ok(app_evt) = app.event_rx.try_recv() {
            app.handle_async_event(app_evt);
            dirty = true;
        }

        if dirty {
            if app.active_tab == crate::app::ActiveTab::Sftp {
                app.ensure_git_radar_current();
            }
            terminal.draw(|frame| ui::render(frame, app))?;
            dirty = false;
        }

        if app.should_quit {
            if let Some(handle) = stdin_poll.take() {
                let _ = handle.await;
            }
            return Ok(None);
        }

        if let Some(suspend) = app.pending_suspend.take() {
            if let Some(handle) = stdin_poll.take() {
                let _ = handle.await;
            }
            let opened = match suspend {
                PendingSuspend::Ssh {
                    alias,
                    target,
                    landing_dir,
                    has_remote_command,
                } => {
                    let final_target = ensure_resolved_target(app, &alias, target).await;
                    let skip_probe = std::mem::take(&mut app.skip_next_ts_auth_probe);
                    let host = app.hosts.iter().find(|h| h.alias == alias);
                    if !skip_probe
                        && crate::ssh::tailscale_auth::is_tailscale_ssh_target(host, &final_target)
                        && crate::ssh::tailscale_auth::probe_needs_tailscale_check_mode(
                            app.custom_config_arg.as_deref(),
                            &final_target,
                            app.host_key_policy(),
                        )
                        .await
                    {
                        app.start_tailscale_auth(
                            alias.clone(),
                            final_target.clone(),
                            crate::app::TailscaleAuthRetry::Ssh {
                                alias,
                                target: final_target,
                                landing_dir,
                                has_remote_command,
                            },
                        );
                        dirty = true;
                        continue;
                    }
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
                    let skip_probe = std::mem::take(&mut app.skip_next_ts_auth_probe);
                    let host = app.hosts.iter().find(|h| h.alias == alias);
                    if !skip_probe
                        && crate::ssh::tailscale_auth::is_tailscale_ssh_target(host, &final_target)
                        && crate::ssh::tailscale_auth::probe_needs_tailscale_check_mode(
                            app.custom_config_arg.as_deref(),
                            &final_target,
                            app.host_key_policy(),
                        )
                        .await
                    {
                        app.start_tailscale_auth(
                            alias.clone(),
                            final_target.clone(),
                            crate::app::TailscaleAuthRetry::RemoteTmuxAttach {
                                alias,
                                target: final_target,
                                session,
                                landing_dir,
                                has_remote_command,
                            },
                        );
                        dirty = true;
                        continue;
                    }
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
                    dirty = true;
                    continue;
                }
            };
            if !app.returns_after_ssh() {
                return Ok(Some(opened));
            }
            run_session_and_return(terminal, app, opened)?;
            dirty = true;
            continue;
        }

        // Wait without busy-spinning or blocking a Tokio worker thread:
        // wake immediately on stdin input, async AppEvent arrival, or (when active) periodic tick.
        let poll_handle = stdin_poll.get_or_insert_with(|| {
            tokio::task::spawn_blocking(|| event::poll(Duration::from_millis(100)))
        });
        let needs_tick = app.needs_periodic_tick();

        tokio::select! {
            poll_res = poll_handle => {
                stdin_poll = None;
                if poll_res.map_err(io::Error::other)?? {
                    // Drain every queued terminal event before drawing once.
                    loop {
                        match event::read()? {
                            Event::Key(key) => {
                                app.handle_key_event(key);
                                dirty = true;
                            }
                            Event::FocusLost => {
                                app.clear_modifier_state();
                                dirty = true;
                            }
                            Event::Mouse(mouse) => {
                                app.handle_mouse(mouse);
                                dirty = true;
                            }
                            Event::Paste(text) => {
                                app.handle_paste(&text);
                                dirty = true;
                            }
                            Event::Resize(_, _) => {
                                dirty = true;
                            }
                            _ => {}
                        }
                        if app.should_quit || app.pending_suspend.is_some() {
                            break;
                        }
                        if !event::poll(Duration::ZERO)? {
                            break;
                        }
                    }
                }
            }
            maybe_evt = app.event_rx.recv() => {
                if let Some(app_evt) = maybe_evt {
                    app.handle_async_event(app_evt);
                    dirty = true;
                }
            }
            _ = tokio::time::sleep(tick_rate), if needs_tick => {
                if app.on_tick() {
                    dirty = true;
                }
            }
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
            pane,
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
                    app.retry_sftp_with_control_path(pane, &alias, &target, initial_path, sock);
                }
                Err(err) => {
                    app.set_error(err.to_string());
                }
            }
        }
    }

    Ok(())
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
        EnableBracketedPaste,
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

async fn ensure_resolved_target(
    app: &mut App,
    alias: &str,
    fallback: route::SshTarget,
) -> route::SshTarget {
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
