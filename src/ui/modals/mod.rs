mod actions;
mod files;
mod forms;
mod security;

use actions::*;
use files::*;
use forms::*;
use security::*;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph, Wrap};

use crate::actions::ActionId;
use crate::app::{
    ActionOutputState, App, Button, ConfirmGuard, CopyKeyModalState, CopyOptionsState,
    FileActionPickerState, FilePreviewState, FindModalState, HostFormState, HostKeyDiagModalState,
    HostManageState, InputAction, InputModalState, InteractiveAuthModalState, Modal, ModalListRect,
    OverwriteGuardState, PaneHostPickerState, RemoteTmuxModalState, SftpPane, SnippetFormState,
    StagingModalState, TailscaleAuthModalState, TailscaleAuthStatus, TunnelFormState,
};
use crate::config::SshHost;
use crate::sftp::diff::{DiffRow, FileDiffState, SideKind};
use crate::sftp::format_size;
use crate::sftp::sync::{RsyncJob, SyncDirection};
use crate::ssh::snippets::{SnippetExecStatus, SnippetKind, expand_file_command};
use crate::ui::editor_view::highlight_line_spans;
use crate::ui::text::{from_home, truncate_end, truncate_middle, width, wrapped_rows};
use crate::ui::{bookmarks, help, history, palette, settings, sync, theme, window_keys};

pub fn centered_rect(percent_x: u16, height: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Fill(1),
            Constraint::Length(height.min(area.height)),
            Constraint::Fill(1),
        ])
        .split(area);

    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

/// Fixed-size box in the middle of `area`, shrunk to fit.
fn centered_box(width: u16, height: u16, area: Rect) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    Rect {
        x: area.x + (area.width - width) / 2,
        y: area.y + (area.height - height) / 2,
        width,
        height,
    }
}

pub fn plain_key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

/// Draw the keys of a dialog. Clicking on one is the same as pressing it.
pub fn render_key_bar(
    frame: &mut Frame,
    area: Rect,
    keys: &[(&str, &str, Option<KeyEvent>)],
) -> Vec<Button> {
    let mut spans = Vec::new();
    let mut buttons = Vec::new();
    let mut x = area.x;
    for (label, what, key) in keys {
        let (label, what) = (format!(" {label}"), format!(" {what} "));
        let button = Rect {
            x,
            width: (width(&label) + width(&what)) as u16,
            ..area
        };
        x += button.width;
        buttons.extend(key.map(|key| (button.intersection(area), key)));
        spans.push(Span::styled(label, theme::key_badge_style()));
        spans.push(Span::styled(what, theme::muted_style()));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), area);
    buttons
}

/// Returns clickable dialog buttons and any visible selectable list geometry.
///
/// `above_footer` is for the large windows, which leave the messages and the keys visible.
pub fn render_modal(
    frame: &mut Frame,
    above_footer: Rect,
    app: &App,
    modal: &Modal,
) -> (Vec<Button>, ModalListRect) {
    let mut list = ModalListRect::default();
    let buttons = match modal {
        Modal::None => Vec::new(),
        Modal::Help(state) => {
            help::render_help_modal(frame, state, app);
            Vec::new()
        }
        Modal::Palette(state) => {
            list = palette::render_palette(frame, app, state);
            Vec::new()
        }
        Modal::Settings(state) => {
            list = settings::render_settings_modal(frame, app, state);
            Vec::new()
        }
        Modal::Bookmarks(state) => {
            list = bookmarks::render_bookmarks_modal(frame, app, state);
            Vec::new()
        }
        Modal::BookmarkForm(form) => {
            bookmarks::render_bookmark_form(frame, form);
            Vec::new()
        }
        Modal::History(state) => {
            list = history::render_history_modal(frame, app, state);
            Vec::new()
        }
        Modal::InteractiveAuthRetry(state) => {
            let jumps = app
                .hosts
                .iter()
                .any(|host| host.alias == state.alias && host.proxy_jump.is_some());
            render_interactive_auth_modal(frame, state, jumps);
            Vec::new()
        }
        Modal::TailscaleAuth(state) => {
            render_tailscale_auth_modal(frame, state);
            Vec::new()
        }
        Modal::HostKeyDiag(state) => {
            render_host_key_diag_modal(frame, state);
            Vec::new()
        }
        Modal::HostForm(form) => {
            render_host_form(frame, form);
            Vec::new()
        }
        Modal::TunnelForm(form) => {
            render_tunnel_form(frame, form);
            Vec::new()
        }
        Modal::CopyKey(state) => {
            render_copy_key_modal(frame, state);
            Vec::new()
        }
        Modal::FilePreview(preview) => {
            render_file_preview_modal(frame, above_footer, preview);
            Vec::new()
        }
        Modal::FileDiff(diff) => {
            render_file_diff_modal(frame, above_footer, diff);
            Vec::new()
        }
        Modal::Find(state) => {
            render_find_modal(frame, state);
            Vec::new()
        }
        Modal::Staging(state) => {
            list = render_staging_modal(frame, state, app);
            Vec::new()
        }
        Modal::PaneHostPicker(state) => {
            list = render_pane_host_picker_modal(frame, state, app);
            Vec::new()
        }
        Modal::GitTower(_) => Vec::new(),
        Modal::FileActionPicker(state) => {
            render_file_action_picker_modal(frame, state, app);
            Vec::new()
        }
        Modal::ActionOutput(state) => {
            render_action_output_modal(frame, state);
            Vec::new()
        }
        Modal::SnippetForm(form) => {
            render_snippet_form(frame, form);
            Vec::new()
        }
        Modal::SyncConfirm(job) => {
            render_sync_confirm_modal(frame, job, app.is_protected_alias(&job.host_alias))
        }
        Modal::SyncRun => sync::render_sync_run(frame, app),
        Modal::CopyOptions(state) => render_copy_options_modal(frame, state),
        Modal::OverwriteGuard(state) => {
            render_overwrite_guard_modal(frame, state);
            Vec::new()
        }
        Modal::MiniEditor(_) => Vec::new(),
        Modal::HostManage(state) => render_host_manage_modal(frame, app, state),
        Modal::RemoteTmux(state) => {
            render_remote_tmux_modal(frame, state);
            Vec::new()
        }
        Modal::Confirm {
            title,
            message,
            guard,
            ..
        } => render_confirm_modal(frame, title, message, guard),
        Modal::Input(state) => {
            render_input_modal(frame, state);
            Vec::new()
        }
    };
    (buttons, list)
}
