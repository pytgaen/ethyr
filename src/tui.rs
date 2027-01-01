use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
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
use tokio::sync::Notify;
use tokio::time::MissedTickBehavior;

use crate::app::{App, PendingSuspend};
use crate::config::writer;
use crate::sftp::editor as sftp_editor;
use crate::ssh::{control_master, keys, questions, route, session, tmux};
use crate::ui;

/// Run the interactive TUI lifecycle, tear down background work cleanly on exit,
/// and hand off to any requested foreground SSH/tmux session via `exec(2)`.
pub async fn run_tui(mut app: App, print_dir: Option<PathBuf>) -> anyhow::Result<()> {
    questions::refuse_from_now_on();
    restore_terminal_on_panic();
    stop_on_signals()?;
    let (mut terminal, keyboard_enhanced) =
        setup_terminal().inspect_err(|_| leave_tui(&mut io::stdout()))?;
    app.keyboard_enhanced = keyboard_enhanced;
    let run_result = run_event_loop(&mut terminal, &mut app).await;
    // The end of the program waits for the threads that count.
    app.sftp.cancel_all_dir_sizes();
    if run_result.is_ok() && STOP_SIGNAL.load(Ordering::Relaxed) == 0 {
        hand_over_terminal(terminal.backend_mut());
    } else {
        // Perhaps a closed terminal, which must not be read.
        leave_tui(terminal.backend_mut());
    }
    // Dropped, it would show the cursor again and, on a closed terminal, panic on the way to say
    // that it cannot: nothing below would run.
    std::mem::forget(terminal);

    if app.interrupted_by_quitting().is_some() {
        // Not `eprintln!`: it panics when the terminal is gone.
        let mut err = io::stderr();
        let _ = writeln!(
            err,
            "ethyr: waiting for the running transfer or save to end…"
        );
        for note in app.finish_background_work().await {
            let _ = writeln!(err, "ethyr: {note}");
        }
    }
    app.tunnels.stop_all();
    app.sftp.remote_client = None;
    app.sftp.left_remote = None;
    app.control_masters.close_all_owned();

    let signal = STOP_SIGNAL.load(Ordering::Relaxed);
    if signal != 0 {
        std::process::exit(128 + signal);
    }
    let opened = run_result.unwrap_or_else(|err| {
        // Mostly a closed terminal, noticed before its signal. Returning would wait for the
        // keyboard to be read, which then never ends.
        let _ = writeln!(io::stderr(), "Error: {err:?}");
        std::process::exit(1);
    });
    match opened {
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
/// Whether the terminal sends keys in the enhanced form now.
static KEYBOARD_PUSHED: AtomicBool = AtomicBool::new(false);
/// Whether the terminal answers questions about itself.
static TERMINAL_ANSWERS: AtomicBool = AtomicBool::new(false);
/// Whether the terminal shows the TUI, not the shell or a program started from ethyr.
static IN_TUI: AtomicBool = AtomicBool::new(false);
/// The signal that asked ethyr to stop, 0 before that.
static STOP_SIGNAL: AtomicI32 = AtomicI32::new(0);
static STOP: Notify = Notify::const_new();

fn keyboard_enhancement_flags() -> KeyboardEnhancementFlags {
    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
        | KeyboardEnhancementFlags::REPORT_EVENT_TYPES
        | KeyboardEnhancementFlags::REPORT_ALTERNATE_KEYS
        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
}

fn setup_terminal() -> anyhow::Result<(Terminal<CrosstermBackend<io::Stdout>>, bool)> {
    IN_TUI.store(true, Ordering::Relaxed);
    enable_raw_mode()?;
    let answer = supports_keyboard_enhancement();
    TERMINAL_ANSWERS.store(answer.is_ok(), Ordering::Relaxed);
    let enhanced = answer.unwrap_or(false);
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
    push_keyboard(&mut stdout);
    stdout.flush()?;
    let backend = CrosstermBackend::new(stdout);
    let terminal = Terminal::new(backend)?;
    Ok((terminal, enhanced))
}

fn push_keyboard(out: &mut impl Write) {
    if KEYBOARD_ENHANCED.load(Ordering::Relaxed) {
        KEYBOARD_PUSHED.store(true, Ordering::Relaxed);
        let _ = execute!(
            out,
            PushKeyboardEnhancementFlags(keyboard_enhancement_flags()),
            EnableFocusChange
        );
    }
}

/// Make the terminal send plain text only: no enhanced keys, mouse, focus or paste marks.
fn restore_input(out: &mut impl Write) {
    // Once: the terminal keeps a stack, and what is under belongs to the shell.
    if KEYBOARD_PUSHED.swap(false, Ordering::Relaxed) {
        let _ = execute!(out, PopKeyboardEnhancementFlags, DisableFocusChange);
    }
    // One by one: `execute!` stops at the first command that fails.
    let _ = execute!(out, DisableMouseCapture);
    let _ = execute!(out, DisableBracketedPaste);
}

/// [`leave_tui`] for a program, or the shell, that reads the keyboard next. What was typed until
/// now was meant for ethyr: `ssh` would send it to the server.
fn hand_over_terminal(out: &mut impl Write) {
    restore_input(out);
    forget_typed();
    leave_tui(out);
}

/// Drop what was typed until now. Needs raw mode.
fn forget_typed() {
    if TERMINAL_ANSWERS.load(Ordering::Relaxed) {
        // The answer comes after all that was sent before, such as the release of the key that
        // opens a session, still in the previous mode of the terminal.
        let _ = supports_keyboard_enhancement();
    }
    while event::poll(Duration::ZERO).unwrap_or(false) {
        let _ = event::read();
    }
}

/// Plain colours, a visible cursor, plain arrow keys, and no mouse, focus or paste marks.
#[cfg(unix)]
const PLAIN_TERMINAL: &str = "\x1b[0m\x1b[?25h\x1b[?1l\x1b>\x1b[?1006l\x1b[?1015l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?1004l\x1b[?2004l";

/// Only for terminals that know the enhanced keyboard. Sets the mode instead of popping it: how many
/// were pushed is unknown.
const PLAIN_KEYBOARD: &str = "\x1b[=0u";

/// Undo what a program left on, such as the remote editor of a session that was cut, and drop what
/// was typed for it. Otherwise even Enter and Ctrl+C may come as escape codes, in ethyr and in the
/// shell after it. Leaves the terminal in raw mode.
fn take_back_terminal(out: &mut impl Write) -> io::Result<()> {
    // On Windows, the console has the modes, and ethyr sets them again.
    #[cfg(unix)]
    out.write_all(PLAIN_TERMINAL.as_bytes())?;
    if KEYBOARD_ENHANCED.load(Ordering::Relaxed) {
        out.write_all(PLAIN_KEYBOARD.as_bytes())?;
    }
    out.flush()?;
    enable_raw_mode()?;
    forget_typed();
    Ok(())
}

/// Give the terminal back as it was found. Does nothing when the TUI is not on it.
fn leave_tui(out: &mut impl Write) {
    if !IN_TUI.swap(false, Ordering::Relaxed) {
        return;
    }
    // Before raw mode: on Windows, this puts back the input mode it found, which was raw.
    restore_input(out);
    let _ = disable_raw_mode();
    let _ = execute!(out, LeaveAlternateScreen);
    let _ = execute!(out, Show);
    let _ = out.flush();
}

/// Without this a crash leaves the shell in the alternate screen, without echo, and hides the
/// message that explains it.
fn restore_terminal_on_panic() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        // Development builds unwind: there, a background task that panics does not end the TUI.
        if cfg!(panic = "abort") || std::thread::current().name() == Some("main") {
            leave_tui(&mut io::stdout());
        }
        report(info);
    }));
}

/// Leave properly on `kill` and when the terminal is closed: give the terminal back, cancel the
/// running transfer, stop the tunnels.
fn stop_on_signals() -> io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        /// Longer than [`App::finish_background_work`] ever takes.
        const PATIENCE: Duration = Duration::from_secs(15);

        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        tokio::spawn(async move {
            let mut next = async || {
                tokio::select! {
                    _ = terminate.recv() => SignalKind::terminate().as_raw_value(),
                    _ = hangup.recv() => SignalKind::hangup().as_raw_value(),
                }
            };
            let received = next().await;
            if IN_TUI.load(Ordering::Relaxed) {
                STOP_SIGNAL.store(received, Ordering::Relaxed);
                STOP.notify_one();
                // Asked twice, or the interface does not react: stop at once.
                let _ = tokio::time::timeout(PATIENCE, next()).await;
            }
            leave_tui(&mut io::stdout());
            std::process::exit(128 + received);
        });
    }
    Ok(())
}

/// What is typed in the next 100 ms. Not for the event loop itself: once the terminal is closed,
/// crossterm tries to read it forever.
fn read_terminal() -> io::Result<Vec<Event>> {
    let mut events = Vec::new();
    let mut wait = Duration::from_millis(100);
    while event::poll(wait)? {
        events.push(event::read()?);
        wait = Duration::ZERO;
    }
    Ok(events)
}

async fn run_event_loop(
    terminal: &mut Terminal<CrosstermBackend<io::Stdout>>,
    app: &mut App,
) -> anyhow::Result<Option<ForegroundSession>> {
    survive_keyboard_signals()?;
    // Not a `sleep` in the loop: each reading of the keyboard, every 100 ms, would start it again.
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut dirty = true;
    // Reuse at most one blocking stdin reader task at a time and always join it before
    // suspending or exiting so child processes (`ssh`, `$EDITOR`, `tmux`) get exclusive tty access.
    let mut reading: Option<tokio::task::JoinHandle<io::Result<Vec<Event>>>> = None;
    let mut typed = VecDeque::new();

    loop {
        // Handle every queued terminal event before drawing once.
        while !app.should_quit
            && app.pending_suspend.is_none()
            && let Some(event) = typed.pop_front()
        {
            match event {
                Event::Key(key) => app.handle_key_event(key),
                Event::FocusLost => app.clear_modifier_state(),
                Event::Mouse(mouse) => app.handle_mouse(mouse),
                Event::Paste(text) => app.handle_paste(&text),
                Event::Resize(_, _) => {}
                Event::FocusGained => continue,
            }
            dirty = true;
        }

        // Drain all ready async events (pings, SFTP progress, telemetry, snippets, Tailscale)
        while let Ok(app_evt) = app.event_rx.try_recv() {
            app.handle_async_event(app_evt);
            dirty = true;
        }

        if dirty {
            if app.active_tab == crate::app::ActiveTab::Sftp {
                app.ensure_git_radar_current();
                app.ensure_whale_sizes_current();
            }
            terminal.draw(|frame| ui::render(frame, app))?;
            dirty = false;
        }

        if app.should_quit {
            // Once the terminal is closed, crossterm tries to read it forever.
            if STOP_SIGNAL.load(Ordering::Relaxed) == 0
                && let Some(handle) = reading.take()
            {
                let _ = handle.await;
            }
            return Ok(None);
        }

        if let Some(suspend) = app.pending_suspend.take() {
            if let Some(handle) = reading.take() {
                let _ = handle.await;
            }
            typed.clear();
            let destination = match &suspend {
                PendingSuspend::Ssh { alias, .. }
                | PendingSuspend::RemoteTmuxAttach { alias, .. } => Some(format!("'{alias}'")),
                PendingSuspend::TmuxCluster { targets, .. } => {
                    Some(format!("{} hosts", targets.len()))
                }
                _ => None,
            };
            if let Some(destination) = destination {
                // Finding the route and asking Tailscale can take a few seconds.
                app.set_info(format!("Connecting to {destination}…"));
                terminal.draw(|frame| ui::render(frame, app))?;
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
                        // Meant for the session, not for the window that opens instead.
                        forget_typed();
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
                        // Meant for the session, not for the window that opens instead.
                        forget_typed();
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
        let keyboard = reading.get_or_insert_with(|| tokio::task::spawn_blocking(read_terminal));
        let needs_tick = app.needs_periodic_tick();

        tokio::select! {
            read = keyboard => {
                reading = None;
                typed.extend(read.map_err(io::Error::other)??);
            }
            maybe_evt = app.event_rx.recv() => {
                if let Some(app_evt) = maybe_evt {
                    app.handle_async_event(app_evt);
                    dirty = true;
                }
            }
            _ = tick.tick(), if needs_tick => {
                if app.on_tick() {
                    dirty = true;
                }
            }
            _ = STOP.notified() => app.should_quit = true,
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
    hand_over_terminal(terminal.backend_mut());
    let outcome = opened.command(app).and_then(|command| {
        command
            .map(|mut cmd| cmd.status().context("Failed to launch the session"))
            .transpose()
    });
    if let Ok(Some(status)) = &outcome
        && opened.failed(*status)
    {
        take_back_terminal(terminal.backend_mut())?;
        disable_raw_mode()?;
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
    hand_over_terminal(terminal.backend_mut());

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
    IN_TUI.store(true, Ordering::Relaxed);
    let mut stdout = io::stdout();
    take_back_terminal(&mut stdout)?;
    execute!(
        stdout,
        EnterAlternateScreen,
        EnableMouseCapture,
        EnableBracketedPaste,
        Clear(ClearType::All),
        MoveTo(0, 0)
    )?;
    push_keyboard(&mut stdout);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_terminal_is_given_back_once_and_only_when_it_was_taken() {
        let mut out = Vec::new();
        leave_tui(&mut out);
        assert!(out.is_empty(), "a program started from ethyr has it");

        IN_TUI.store(true, Ordering::Relaxed);
        KEYBOARD_PUSHED.store(true, Ordering::Relaxed);
        restore_input(&mut out);
        leave_tui(&mut out);
        let sent = String::from_utf8(std::mem::take(&mut out)).unwrap();
        // Alternate screen and bracketed paste off, cursor back, mouse off.
        let sequences = ["\x1b[?1049l", "\x1b[?2004l", "\x1b[?25h", "\x1b[?1000l"];
        // On Windows the mouse goes through the console.
        for sequence in &sequences[..if cfg!(windows) { 3 } else { 4 }] {
            assert!(sent.contains(sequence), "{sequence:?} in {sent:?}");
        }
        #[cfg(unix)]
        {
            // A second one would undo what the shell asked for. In the alternate screen, which has
            // its own keyboard mode.
            let keyboard: Vec<_> = sent.match_indices("\x1b[<1u").collect();
            assert_eq!(keyboard.len(), 1, "{sent:?}");
            assert!(
                keyboard[0].0 < sent.find("\x1b[?1049l").unwrap(),
                "{sent:?}"
            );
        }
        leave_tui(&mut out);
        assert!(out.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_session_that_was_cut_leaves_no_mode_behind() {
        // What a remote editor turns on, and ethyr itself.
        let left_on = ["1", "1000", "1002", "1003", "1004", "1006", "1015", "2004"];
        for mode in left_on {
            assert!(PLAIN_TERMINAL.contains(&format!("\x1b[?{mode}l")), "{mode}");
        }
        // Popping would need to know how often the keyboard mode was pushed.
        assert_eq!(PLAIN_KEYBOARD, "\x1b[=0u");
    }
}
