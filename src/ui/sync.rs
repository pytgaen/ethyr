//! Window of a directory sync: how far it is, and what it changed.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Gauge, Paragraph, Wrap};

use crate::app::{App, Button};
use crate::sftp::format_size;
use crate::sftp::sync::SyncDirection;
use crate::sftp::sync_run::{
    ChangeKind, SyncChange, SyncCounts, SyncEnd, SyncLine, SyncPhase, SyncState,
};
use crate::ui::modals::{centered_rect, plain_key, render_key_bar};
use crate::ui::sftp_view::transfer_labels;
use crate::ui::text::{truncate_end, truncate_middle, width};
use crate::ui::theme;

/// Rows of the window around the list: borders, paths, status (2), two separators, keys.
const FRAME_ROWS: u16 = 8;

fn window(screen: Rect) -> Rect {
    centered_rect(92, screen.height.saturating_sub(4).clamp(12, 34), screen)
}

fn list_rows(screen: Rect) -> usize {
    window(screen).height.saturating_sub(FRAME_ROWS) as usize
}

pub fn max_scroll(screen: Rect, app: &App) -> usize {
    app.sync
        .as_ref()
        .map_or(0, |s| s.lines.len().saturating_sub(list_rows(screen)))
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// "3 files copied (1.2 MB), 1 deleted"
fn summary(counts: &SyncCounts, conditional: bool) -> String {
    let (copy, delete) = if conditional {
        ("to copy", "to delete")
    } else {
        ("copied", "deleted")
    };
    let mut parts = Vec::new();
    let files = counts.copied.files;
    if files > 0 {
        parts.push(format!(
            "{} {copy} ({})",
            plural(files, "file", "files"),
            format_size(counts.copied.bytes)
        ));
    }
    if counts.deleted > 0 {
        parts.push(format!("{} {delete}", counts.deleted));
    }
    if counts.others > 0 {
        // Directories, links, permissions.
        parts.push(plural(counts.others, "other change", "other changes"));
    }
    parts.join(", ")
}

/// ", 2 newer files kept", when `--update` left some alone.
fn kept_note(sync: &SyncState) -> String {
    match sync.kept {
        0 => String::new(),
        n => format!(", {} kept", plural(n, "newer file", "newer files")),
    }
}

/// Icon, text and color of the line that says where the sync is.
fn status(sync: &SyncState) -> (&'static str, String, ratatui::style::Color) {
    let nothing = sync.total.is_empty();
    match &sync.phase {
        SyncPhase::Comparing => ("⟳", "Comparing both sides…".into(), theme::accent_blue()),
        SyncPhase::Copying => ("⟳", "Applying the changes…".into(), theme::accent_teal()),
        SyncPhase::Watching => {
            let since = sync
                .last_run
                .map(|at| at.format("%H:%M:%S").to_string())
                .unwrap_or_default();
            let done = if nothing {
                "nothing copied yet".to_string()
            } else {
                summary(&sync.total, false)
            };
            match &sync.problem {
                Some(problem) => ("⚠", format!("{problem} ({since})"), theme::accent_yellow()),
                None => (
                    "✓",
                    format!("In sync at {since}, watching — {done}{}", kept_note(sync)),
                    theme::accent_green(),
                ),
            }
        }
        SyncPhase::Retrying { reason, delay } => (
            "⚠",
            format!("Next try in {}s — {reason}", delay.as_secs()),
            theme::accent_yellow(),
        ),
        SyncPhase::Ended(SyncEnd::Failed(reason)) => ("✗", reason.clone(), theme::accent_red()),
        SyncPhase::Ended(SyncEnd::Stopped) => {
            let done = if nothing {
                String::new()
            } else {
                format!(" — {}", summary(&sync.total, false))
            };
            ("■", format!("Stopped{done}"), theme::accent_yellow())
        }
        SyncPhase::Ended(SyncEnd::Done) => {
            let text = match (nothing, sync.job.dry_run) {
                (true, _) if sync.kept > 0 => "Nothing to copy".to_string(),
                (true, _) => "Already in sync, nothing to copy".to_string(),
                (false, true) => format!("Nothing changed yet — {}", summary(&sync.total, true)),
                (false, false) => format!("Done — {}", summary(&sync.total, false)),
            };
            let text = text + &kept_note(sync);
            ("✓", text, theme::accent_green())
        }
    }
}

fn change_line(change: &SyncChange, room: usize) -> Line<'static> {
    let (mark, color) = match change.kind {
        ChangeKind::New => ("+", theme::accent_green()),
        ChangeKind::Updated => ("~", theme::accent_yellow()),
        ChangeKind::Deleted => ("-", theme::accent_red()),
        ChangeKind::Attributes => ("·", theme::text_muted()),
    };
    let size = change.copied.map(format_size).unwrap_or_default();
    let path_room = room.saturating_sub(4 + 11);
    let path = truncate_middle(&change.path, path_room);
    let gap = path_room.saturating_sub(width(&path));
    Line::from(vec![
        Span::styled(
            format!(" {mark} "),
            Style::default().fg(color).add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            path.into_owned(),
            Style::default().fg(theme::text_primary()),
        ),
        Span::styled(
            format!("{}{size:>11}", " ".repeat(gap)),
            theme::muted_style(),
        ),
    ])
}

pub fn render_sync_run(frame: &mut Frame, app: &App) -> Vec<Button> {
    let Some(sync) = &app.sync else {
        return Vec::new();
    };
    let screen = frame.area();
    let area = window(screen);
    frame.render_widget(Clear, area);

    let mode = match (sync.job.dry_run, sync.job.watch) {
        (true, _) => " — dry run",
        (_, true) => " — watching",
        _ => "",
    };
    let title = if sync.job.is_local() {
        format!(" Local Sync{mode} ")
    } else {
        format!(" Sync with {}{mode} ", sync.job.host_alias)
    };
    let block = Block::default()
        .title(title)
        .title_style(theme::title_style())
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme::accent_teal()))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let room = inner.width as usize;
    let row = |y: u16, height: u16| Rect {
        y: inner.y + y.min(inner.height),
        height: height.min(inner.height.saturating_sub(y)),
        ..inner
    };

    let right = if sync.job.is_local() {
        sync.job.remote_dir.clone()
    } else {
        format!("{}:{}", sync.job.host_alias, sync.job.remote_dir)
    };
    let (from, to) = match sync.job.direction {
        SyncDirection::LocalToRemote => (sync.job.local_dir.clone(), right),
        SyncDirection::RemoteToLocal => (right, sync.job.local_dir.clone()),
    };
    let half = room.saturating_sub(6) / 2;
    let paths = Line::from(vec![
        Span::styled(
            format!(" {}", truncate_middle(&from, half)),
            Style::default().fg(theme::accent_teal()),
        ),
        Span::styled(" → ", theme::muted_style()),
        Span::styled(
            truncate_middle(&to, half).into_owned(),
            Style::default().fg(theme::accent_green()),
        ),
    ]);
    frame.render_widget(Paragraph::new(paths), row(0, 1));

    // Deletions and attributes alone are done in no time, and have no size to measure.
    match sync.transfer().filter(|_| sync.planned_files() > 0) {
        Some(progress) => {
            let (label, several) = transfer_labels(&progress);
            let gauge = Gauge::default()
                .gauge_style(
                    Style::default()
                        .fg(theme::accent_teal())
                        .bg(theme::bg_highlight()),
                )
                .ratio(progress.ratio())
                .label(label);
            frame.render_widget(gauge, row(1, 1));
            if several.is_some() {
                let current = truncate_middle(&progress.file_name, room.saturating_sub(4));
                let current = format!(" {} {current}", progress.direction.arrow());
                let line = Span::styled(current, theme::muted_style());
                frame.render_widget(Paragraph::new(line), row(2, 1));
            }
        }
        None => {
            let (icon, text, color) = status(sync);
            let text = truncate_end(&text, room.saturating_sub(8) * 2);
            let line = Span::styled(
                format!("{icon} {text}"),
                Style::default().fg(color).add_modifier(Modifier::BOLD),
            );
            let area = Rect {
                x: inner.x + 1,
                width: inner.width.saturating_sub(2),
                ..row(1, 2)
            };
            frame.render_widget(Paragraph::new(line).wrap(Wrap { trim: true }), area);
        }
    }

    let separator = || Paragraph::new(Span::styled("─".repeat(room), theme::border_style(false)));
    frame.render_widget(separator(), row(3, 1));

    let visible = list_rows(screen);
    let last = sync.lines.len().saturating_sub(visible);
    let first = sync.scroll.unwrap_or(last).min(last);
    let lines: Vec<Line> = sync
        .lines
        .iter()
        .skip(first)
        .take(visible)
        .map(|line| match line {
            SyncLine::Change(change) => change_line(change, room),
            SyncLine::Warning(text) => Line::from(Span::styled(
                format!(" ! {}", truncate_middle(text, room.saturating_sub(4))),
                Style::default().fg(theme::accent_red()),
            )),
            SyncLine::Kept(path) => {
                let note = "newer there, kept";
                let path = truncate_middle(path, room.saturating_sub(note.len() + 5));
                Line::from(vec![
                    Span::styled(" ▲ ", Style::default().fg(theme::accent_blue())),
                    Span::styled(
                        path.into_owned(),
                        Style::default().fg(theme::text_primary()),
                    ),
                    Span::styled(format!("  {note}"), theme::muted_style()),
                ])
            }
            SyncLine::Run(at) => Line::from(Span::styled(
                format!(" {}", at.format("%H:%M:%S")),
                theme::muted_style(),
            )),
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), row(4, visible as u16));
    frame.render_widget(separator(), row(4 + visible as u16, 1));

    let esc = Some(plain_key(KeyCode::Esc));
    let scroll = ("↑/↓", "scroll", None);
    let bar = row(5 + visible as u16, 1);
    if sync.is_active() {
        let stop = KeyEvent::new(KeyCode::Char('x'), KeyModifiers::CONTROL);
        let stop = ("Ctrl+x", "stop", Some(stop));
        render_key_bar(frame, bar, &[("Esc", "hide, goes on", esc), stop, scroll])
    } else if sync.offers_the_real_run() {
        let enter = Some(plain_key(KeyCode::Enter));
        let real = ("Enter", "do it for real", enter);
        render_key_bar(frame, bar, &[real, ("Esc", "close", esc), scroll])
    } else {
        render_key_bar(frame, bar, &[("Esc", "close", esc), scroll])
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;
    use crate::app::{ActiveTab, ConfirmGuard, DeleteAction, Modal};
    use crate::sftp::FileTotal;
    use crate::sftp::sync::RsyncJob;
    use crate::sftp::sync_run::SyncEvent;

    #[test]
    fn the_window_tells_the_whole_story_on_a_small_terminal() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(&config, "Host web\n").unwrap();
        let mut app = App::new(Some(config)).unwrap();
        let job = RsyncJob {
            direction: SyncDirection::LocalToRemote,
            host_alias: "web".into(),
            ssh_target: "web".into(),
            local_dir: "/home/me/a/rather/long/way/to/get/to/the/source".into(),
            remote_dir: "/srv/app".into(),
            dry_run: false,
            delete_extra: true,
            keep_newer: true,
            preserve_permissions: true,
            preserve_timestamps: true,
            watch: true,
        };
        let (stop, _stopped) = tokio::sync::watch::channel(false);
        app.sync = Some(SyncState::new(1, job, stop));
        app.modal = Modal::SyncRun;
        let screen = |app: &mut App, event, (width, height)| {
            app.sync.as_mut().unwrap().apply(event);
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| crate::ui::render(f, app)).unwrap();
            let buffer = terminal.backend().buffer();
            let rows = buffer.content().chunks(width as usize);
            rows.map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>() + "\n")
                .collect::<String>()
        };
        let small = (80, 24);

        let planned = SyncCounts {
            copied: FileTotal {
                files: 40,
                bytes: 4000,
            },
            deleted: 1,
            others: 0,
        };
        screen(&mut app, SyncEvent::Copying(planned), small);
        for i in 0..40 {
            let change = SyncChange {
                kind: ChangeKind::New,
                path: format!("file{i}"),
                copied: Some(100),
            };
            screen(&mut app, SyncEvent::Change(change), small);
        }
        let progress = FileTotal {
            files: 30,
            bytes: 3000,
        };
        let text = screen(&mut app, SyncEvent::Progress(progress), small);
        for expected in [
            "Sync with web — watching",
            "web:/srv/app",
            "30/40 files",
            "(75%)",
            "↑ Upload file39",
            "+ file39",
            "Ctrl+x stop",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert!(
            !text.contains("+ file2 "),
            "the end is what matters\n{text}"
        );

        let retry = SyncEvent::Retrying {
            reason: "Connection to 'web': ssh: connect to host web port 22: Connection refused"
                .into(),
            delay: Duration::from_secs(5),
        };
        let text = screen(&mut app, retry, small);
        assert!(
            text.contains("Next try in 5s") && text.contains("refused"),
            "{text}"
        );
        let text = screen(&mut app, SyncEvent::Ended(SyncEnd::Stopped), small);
        assert!(text.contains("Stopped — 30 files copied"), "{text}");

        for size in [(1, 1), (20, 5), (40, 12), (300, 90)] {
            screen(&mut app, SyncEvent::Warning("w".repeat(500)), size);
        }
    }
    /// Draw the app, then click on the first place where it shows `text`.
    fn click(app: &mut App, text: &str) {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| crate::ui::render(f, app)).unwrap();
        let cells: Vec<&str> = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        let wanted: Vec<String> = text.chars().map(String::from).collect();
        let at = cells
            .windows(wanted.len())
            .position(|cells| cells == wanted)
            .unwrap_or_else(|| panic!("no {text:?} in\n{}", cells.concat()));
        app.handle_mouse(MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: (at % 80) as u16,
            row: (at / 80) as u16,
            modifiers: KeyModifiers::NONE,
        });
    }

    // The syncs started here never run: this test does not give way to other tasks.
    #[tokio::test]
    async fn everything_can_be_done_with_the_mouse() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(&config, "Host web\n").unwrap();
        let mut app = App::new(Some(config)).unwrap();
        app.modal = Modal::SyncConfirm(RsyncJob {
            direction: SyncDirection::LocalToRemote,
            host_alias: "web".into(),
            ssh_target: "web".into(),
            local_dir: "/src".into(),
            remote_dir: "/dst".into(),
            dry_run: false,
            delete_extra: false,
            keep_newer: true,
            preserve_permissions: true,
            preserve_timestamps: true,
            watch: false,
        });
        let options = |app: &App| match &app.modal {
            Modal::SyncConfirm(job) => (
                job.direction,
                job.dry_run,
                job.keep_newer,
                job.delete_extra,
                job.watch,
            ),
            _ => panic!("the dialog is gone"),
        };
        let (push, pull) = (SyncDirection::LocalToRemote, SyncDirection::RemoteToLocal);
        for (text, expected) in [
            ("Dry run", (push, true, true, false, false)),
            ("Watch", (push, false, true, false, true)),
            ("Keep the files", (push, false, false, false, true)),
            ("Delete every", (push, false, false, true, true)),
            ("Local → Remote", (pull, false, false, true, true)),
            ("flip", (push, false, false, true, true)),
            ("Source:", (push, false, false, true, true)),
        ] {
            click(&mut app, text);
            assert_eq!(options(&app), expected, "{text}");
        }

        click(&mut app, "start");
        assert!(matches!(app.modal, Modal::Confirm { .. }));
        click(&mut app, "cancel");
        assert_eq!(options(&app), (push, false, false, true, true));

        click(&mut app, "start");
        click(&mut app, "y confirm");
        assert!(matches!(app.modal, Modal::SyncRun) && app.sync_is_active());

        click(&mut app, "stop");
        assert!(app.status.text.contains("Stopping"), "{}", app.status.text);
        click(&mut app, "hide");
        assert!(matches!(app.modal, Modal::None));

        // The mark of a running sync moves the tabs that follow.
        for (text, tab) in [
            ("[3]", ActiveTab::Tunnels),
            ("[4]", ActiveTab::Snippets),
            ("[2]", ActiveTab::Sftp),
            ("⟳", ActiveTab::Sftp),
        ] {
            click(&mut app, text);
            assert_eq!(app.active_tab, tab, "{text}");
        }
    }

    #[tokio::test]
    async fn a_double_click_does_not_confirm_what_it_has_just_opened() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(&config, "Host web\n").unwrap();
        let mut app = App::new(Some(config)).unwrap();
        app.modal = Modal::Confirm {
            title: "Quit".into(),
            message: "Sure?".into(),
            guard: ConfirmGuard::YOnly,
            action: DeleteAction::QuitApp,
        };
        let area = Rect::new(5, 5, 10, 1);
        let mut click_again = |key| {
            app.ui_rects.buttons = vec![(area, plain_key(key))];
            app.handle_mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 6,
                row: 5,
                modifiers: KeyModifiers::NONE,
            });
            app.should_quit
        };
        assert!(!click_again(KeyCode::Null));
        assert!(!click_again(KeyCode::Char('y')), "too soon after the first");
    }
}
