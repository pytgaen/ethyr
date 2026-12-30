//! The keys of the windows: a line that is never cut, and the whole list behind `?`.

use ratatui::text::{Line, Span};

use crate::app::{App, FilePreviewState, GitTowerState, GitTowerTab, Modal};
use crate::editor::{EditorBarMode, MiniEditor, SyntaxKind};
use crate::ui::{text, theme};

pub struct WindowKey {
    pub key: &'static str,
    /// In the key line; empty for a key that only the list shows.
    label: &'static str,
    /// In the list.
    pub what: &'static str,
}

const fn key(key: &'static str, label: &'static str, what: &'static str) -> WindowKey {
    WindowKey { key, label, what }
}

const fn listed(key: &'static str, what: &'static str) -> WindowKey {
    WindowKey {
        key,
        label: "",
        what,
    }
}

/// From the most to the least useful: a narrow window shows the first ones.
pub struct WindowKeys {
    pub title: &'static str,
    pub keys: Vec<WindowKey>,
    /// Always shown.
    close: WindowKey,
    /// Letters are text here, so that only `F1` can open the list.
    pub typing: bool,
}

impl WindowKeys {
    fn new(title: &'static str, close: WindowKey, keys: Vec<WindowKey>) -> Self {
        Self {
            title,
            keys,
            close,
            typing: false,
        }
    }

    fn typing(mut self) -> Self {
        self.typing = true;
        self
    }

    pub fn all(self) -> Vec<WindowKey> {
        let mut keys = self.keys;
        keys.push(self.close);
        keys
    }

    /// As many keys as fit in `width`, after `lead`. What is left out is announced by `…`, next to
    /// the key that lists everything.
    pub fn line(&self, lead: Option<Span<'static>>, width: u16) -> Line<'static> {
        let size = |key: &WindowKey| text::width(key.key) + 1 + text::width(key.label) + GAP;
        let more = key(if self.typing { "F1" } else { "?" }, "all keys", "");
        let ends = size(&self.close) + size(&more);

        // One column on the left, and nothing after the last key.
        let mut room = (width as usize + GAP).saturating_sub(1);
        let mut spans = vec![Span::raw(" ")];
        if let Some(lead) = lead.filter(|lead| lead.width() + ends <= room) {
            room -= lead.width();
            spans.push(lead);
        }

        let labelled = self.keys.iter().filter(|key| !key.label.is_empty());
        let labelled: Vec<&WindowKey> = labelled.collect();
        let whole = labelled.iter().map(|key| size(key)).sum::<usize>();
        let nothing_listed_only = labelled.len() == self.keys.len();
        if nothing_listed_only && whole + size(&self.close) <= room {
            labelled.iter().for_each(|key| show(&mut spans, key));
        } else if ends <= room {
            let cut = whole + ends > room && ends + 1 + GAP <= room;
            let dots = if cut { 1 + GAP } else { 0 };
            let mut left = room.saturating_sub(ends + dots);
            for key in labelled {
                if size(key) > left {
                    break;
                }
                left -= size(key);
                show(&mut spans, key);
            }
            if dots > 0 {
                spans.push(Span::styled("…  ", theme::muted_style()));
            }
            show(&mut spans, &more);
        }
        show(&mut spans, &self.close);
        Line::from(spans)
    }
}

const GAP: usize = 2;

fn show(spans: &mut Vec<Span<'static>>, key: &WindowKey) {
    spans.push(Span::styled(key.key, theme::key_badge_style()));
    let label = format!(" {}{}", key.label, " ".repeat(GAP));
    spans.push(Span::styled(label, theme::muted_style()));
}

/// The keys of the window that is open, if it lists them.
pub fn of(modal: &Modal, app: &App) -> Option<WindowKeys> {
    Some(match modal {
        Modal::GitTower(tower) => git(tower),
        Modal::Staging(_) => basket(app.sftp.has_remote()),
        Modal::Settings(state) => settings(state.editing_buffer.is_some(), state.filter_active),
        Modal::FilePreview(state) => preview(state),
        Modal::FileDiff(_) => diff(),
        Modal::MiniEditor(editor) => self::editor(editor),
        Modal::Bookmarks(state) => bookmarks(!state.query.is_empty()),
        Modal::History(state) if !state.confirm_clear && state.confirm_delete.is_none() => {
            history(!state.query.is_empty())
        }
        Modal::FileActionPicker(_) => file_actions(),
        Modal::ActionOutput(_) => action_output(),
        Modal::HostManage(_) => host_manage(),
        Modal::RemoteTmux(_) => tmux(),
        Modal::CopyKey(_) => copy_key(),
        Modal::PaneHostPicker(_) => host_picker(),
        Modal::Find(_) => find(),
        Modal::HostForm(_) => host_form(),
        Modal::TunnelForm(_) => tunnel_form(),
        Modal::SnippetForm(_) => snippet_form(),
        Modal::BookmarkForm(_) => bookmark_form(),
        _ => return None,
    })
}

const MOVE: WindowKey = listed("↑↓ or j/k", "Move");
const ENDS: WindowKey = listed("Home / End", "First / Last");
const PAGES: WindowKey = listed("PgUp / PgDn", "Previous / Next page");

pub fn git(tower: &GitTowerState) -> WindowKeys {
    if tower.filter_active {
        return WindowKeys::new(
            "Git: filter",
            key("Esc", "leave the filter", "Clear and leave the filter"),
            vec![
                key(
                    "Enter",
                    "keep it",
                    "Keep the filter and go back to the list",
                ),
                key("Ctrl+U", "clear", "Clear the text"),
            ],
        )
        .typing();
    }

    const TABS: WindowKey = key("1-5", "tabs", "Go to a tab");
    const FILTER: WindowKey = key("/", "filter", "Filter the list");
    const DIFF: WindowKey = key("F", "diff", "Compare the selected file");
    const VIEW: WindowKey = key("v", "view", "Read the file as it is in this version");
    const IN_GRAPH: WindowKey = key("1", "in graph", "Go to its commit in the graph");
    const FETCH: WindowKey = key("f", "fetch", "Fetch all, forget deleted branches");
    const PULL: WindowKey = key("P", "pull", "Pull, by fast-forward only");
    const SAVE: WindowKey = key(
        "K",
        "checkpoint",
        "Save the work in progress in a checkpoint",
    );
    const BASE: WindowKey = key("b", "base", "Compare from here, or stop doing so");

    let (title, mut keys) = match tower.tab {
        GitTowerTab::Graph => (
            "Git: graph",
            vec![
                TABS,
                FILTER,
                listed("Enter", "Go to the changed files, then compare one"),
                DIFF,
                VIEW,
                BASE,
                SAVE,
                FETCH,
                PULL,
                listed("a", "All branches / Current branch only"),
            ],
        ),
        GitTowerTab::Branches => (
            "Git: branches",
            vec![
                TABS,
                key("c", "switch", "Switch to the branch"),
                key("n", "new", "Create a branch from the selected one"),
                key("d", "delete", "Delete the branch"),
                FETCH,
                PULL,
                DIFF,
                VIEW,
                IN_GRAPH,
                FILTER,
                BASE,
                SAVE,
                listed("Enter", "Go to the changed files, then compare one"),
            ],
        ),
        GitTowerTab::Worktrees => (
            "Git: worktrees",
            vec![
                TABS,
                key("Enter", "open", "Open the worktree in Files"),
                key("=", "dual-pane", "Open the worktree in the other pane"),
                key("d", "remove", "Remove the worktree"),
                FILTER,
                IN_GRAPH,
                FETCH,
                PULL,
                DIFF,
                VIEW,
                BASE,
                SAVE,
            ],
        ),
        GitTowerTab::Tags => (
            "Git: tags and checkpoints",
            vec![
                TABS,
                SAVE,
                key("R", "restore", "Restore the file from the checkpoint"),
                key("d", "delete", "Delete the checkpoint"),
                DIFF,
                VIEW,
                IN_GRAPH,
                FILTER,
                BASE,
                FETCH,
                PULL,
                listed("Enter", "Go to the changed files, then compare one"),
            ],
        ),
        GitTowerTab::Dirty => (
            "Git: changes",
            vec![
                TABS,
                key("Enter", "diff", "Compare the file with the last commit"),
                key("Space", "stage", "Stage / Unstage the file (same as s)"),
                key("e", "edit", "Edit the file"),
                key("u", "revert", "Revert the changes of the file"),
                FILTER,
                SAVE,
                FETCH,
                PULL,
            ],
        ),
    };
    if tower.tab != GitTowerTab::Dirty {
        keys.push(listed("B", "Forget the base of comparisons"));
        keys.push(listed("Tab or ←→", "Go from the list to the changed files"));
    }
    keys.extend([
        listed("p", "Show the changed files in the Files tab"),
        key("F5", "refresh", "Read the repository again"),
        listed("[ / ]", "Previous / Next tab"),
        MOVE,
        ENDS,
        PAGES,
    ]);
    WindowKeys::new(
        title,
        key("Esc", "close", "Clear the filter, then close"),
        keys,
    )
}

pub fn basket(has_remote: bool) -> WindowKeys {
    let mut keys = vec![
        key("c", "copy", "Copy the files to the other pane"),
        key("m", "move", "Move the files to the other pane"),
        key("d", "take out", "Take out of the basket (the file stays)"),
        key("!", "action", "Run a file action or snippet on the files"),
        key("@", "@paths", "Copy the paths as @references"),
        key(
            "A",
            "AI context",
            "Copy the contents as Markdown, for an AI",
        ),
        key("g", "git diff", "Copy the changes since the last commit"),
        key("Y", "paths", "Copy the paths"),
        key("X", "empty", "Empty the basket, the files stay"),
        key("D", "delete files", "Delete the files themselves"),
    ];
    if has_remote {
        let other = "Go to the basket of the other side (local or remote)";
        keys.insert(2, key("Tab", "local/remote", other));
    }
    keys.extend([MOVE, ENDS, PAGES]);
    WindowKeys::new("Basket", key("Esc", "close", "Close"), keys)
}

pub fn settings(editing: bool, filtering: bool) -> WindowKeys {
    if editing {
        return WindowKeys::new(
            "Settings: value",
            key("Esc", "cancel", "Leave the value as it was"),
            vec![
                key("Enter", "save", "Save the value"),
                key("Ctrl+U", "clear", "Clear the text"),
            ],
        )
        .typing();
    }
    let keys = WindowKeys::new(
        "Settings",
        key("Esc", "close", "Clear the filter, then close"),
        vec![
            key("←→", "change", "Previous / Next value (Space too)"),
            key("Enter", "edit", "Edit the value, or change it"),
            key("r", "default", "Back to the default value"),
            key("/", "filter", "Filter the settings"),
            key("E", "config.toml", "Edit the file itself"),
            MOVE,
            listed("g / G", "First / Last"),
            PAGES,
        ],
    );
    if filtering { keys.typing() } else { keys }
}

pub fn preview(state: &FilePreviewState) -> WindowKeys {
    if state.search_active {
        return WindowKeys::new(
            "Preview: find",
            key("Esc", "clear", "Clear the search"),
            vec![
                key("Enter", "go there", "Keep the search and go to the match"),
                key("F3", "next", "Next match"),
                key("Shift+F3", "previous", "Previous match"),
                key("Ctrl+U", "erase", "Erase the text"),
            ],
        )
        .typing();
    }
    let mut keys = vec![key("/", "find", "Find in the file")];
    if state.version.is_none() {
        keys.push(key("e", "edit", "Edit in ethyr (same as F4)"));
    }
    keys.push(if state.hex_mode {
        key("h", "text", "Show as text")
    } else {
        key("h", "hex", "Show as hexadecimal")
    });
    if state.version.is_none() {
        keys.push(if state.follow {
            key("f", "stop following", "Stop following the end of the file")
        } else {
            key("f", "follow", "Follow the end of the file, like tail -f")
        });
        keys.push(key("E", "$EDITOR", "Edit in $EDITOR (same as Shift+F4)"));
    }
    keys.extend([
        key("g/G", "top/end", "Top / End of the file"),
        MOVE,
        listed("PgUp / PgDn", "Previous / Next page (Ctrl+U, Ctrl+D too)"),
    ]);
    let mut close = key("Esc", "close", "Close (same as q)");
    if !state.search_query.is_empty() {
        keys.insert(0, key("n/N", "next/prev", "Next / Previous match (F3 too)"));
        close = key("Esc", "clear", "Clear the search, then close");
    }
    WindowKeys::new("Preview", close, keys)
}

pub fn diff() -> WindowKeys {
    WindowKeys::new(
        "Compare files",
        key("Esc", "close", "Close (same as q)"),
        vec![
            key("n/N", "next/prev", "Next / Previous change"),
            key("s", "side by side", "Side by side / One below the other"),
            key("c", "context", "Changes only / Whole file"),
            MOVE,
            listed("g / G", "Top / End"),
            PAGES,
        ],
    )
}

pub fn editor(editor: &MiniEditor) -> WindowKeys {
    match editor.mode {
        EditorBarMode::Search { .. } => {
            return WindowKeys::new(
                "Editor: find",
                key("Esc", "close", "Back to the text"),
                vec![
                    key("Enter", "next", "Next match (F3 too)"),
                    key("Shift+Enter", "previous", "Previous match (Alt+P too)"),
                    key("Alt+C", "case", "Match case"),
                    key("Alt+W", "word", "Whole words"),
                ],
            )
            .typing();
        }
        EditorBarMode::Replace { .. } => {
            return WindowKeys::new(
                "Editor: replace",
                key("Esc", "close", "Back to the text"),
                vec![
                    key("Tab", "field", "Go to the other field"),
                    key("Enter", "replace", "Next match, or replace this one"),
                    key("Ctrl+A", "all", "Replace all"),
                    key("Alt+C", "case", "Match case"),
                    key("Alt+W", "word", "Whole words"),
                ],
            )
            .typing();
        }
        EditorBarMode::GoToLine { .. } => {
            let enter = key("Enter", "go", "Go to the line");
            let close = key("Esc", "cancel", "Back to the text");
            return WindowKeys::new("Editor: go to line", close, vec![enter]).typing();
        }
        _ => {}
    }
    let mut keys = vec![
        key("Ctrl+S", "save", "Save"),
        key("Ctrl+F", "find", "Find"),
        key("Ctrl+H", "replace", "Find and replace"),
        key("Ctrl+Z/Y", "undo/redo", "Undo / Redo"),
        key(
            "Ctrl+C/X/V",
            "clipboard",
            "Copy / Cut / Paste (or the line)",
        ),
        key("Ctrl+G", "line", "Go to a line"),
        key("Ctrl+/", "comment", "Comment / Uncomment"),
        key("Alt+Z", "wrap", "Wrap long lines"),
        listed("F3 / Shift+F3", "Next / Previous match"),
        listed("Ctrl+D", "Duplicate the line"),
        listed("Ctrl+K", "Delete the line"),
        listed("Alt+↑ / Alt+↓", "Move the line up / down"),
        listed("Tab / Shift+Tab", "Indent / Unindent"),
        listed("Shift+arrows", "Select"),
        listed("Ctrl+A", "Select all"),
        listed("Alt+E", "Go to the next syntax error (F8 too)"),
    ];
    if editor.syntax == SyntaxKind::Json {
        let what = "Format JSON / Put it on one line";
        keys.insert(3, key("Alt+F/M", "format/minify", what));
        keys.push(listed("F4 / Shift+F4", "Same as Alt+F / Alt+M"));
    }
    if !editor.diagnostics.is_empty() {
        keys.retain(|key| key.key != "Alt+E");
        let what = "Go to the next syntax error (F8 too)";
        keys.insert(0, key("Alt+E", "go to error", what));
    }
    let close = key("Esc", "close", "Clear the selection, then close");
    WindowKeys::new("Editor", close, keys).typing()
}

/// `Esc` empties the search before it closes the window.
fn close_or_clear(searching: bool) -> WindowKey {
    let label = if searching { "clear" } else { "close" };
    key("Esc", label, "Clear the search, then close")
}

const CLEAR: WindowKey = listed("Ctrl+U", "Clear the search");

pub fn bookmarks(searching: bool) -> WindowKeys {
    WindowKeys::new(
        "Bookmarks",
        close_or_clear(searching),
        vec![
            key("Enter", "open", "Open the bookmark"),
            key("Ctrl+A", "add", "Bookmark the current directory"),
            key("Ctrl+E", "edit", "Edit the bookmark"),
            key("Ctrl+D", "delete", "Delete the bookmark"),
            CLEAR,
            listed("↑↓", "Move"),
            ENDS,
            PAGES,
        ],
    )
    .typing()
}

pub fn history(searching: bool) -> WindowKeys {
    WindowKeys::new(
        "Connection history",
        close_or_clear(searching),
        vec![
            key("Enter", "connect", "Connect again"),
            key("Ctrl+F", "files", "Open the files of the host"),
            key("Ctrl+D", "delete", "Delete the entry"),
            key("Ctrl+X", "empty", "Empty the history"),
            CLEAR,
            listed("↑↓", "Move"),
            ENDS,
            PAGES,
        ],
    )
    .typing()
}

pub fn file_actions() -> WindowKeys {
    WindowKeys::new(
        "File actions",
        key("Esc", "cancel", "Close"),
        vec![
            key("Enter", "run", "Run the action, or the typed !command"),
            key("Ctrl+R", "run as typed", "Run what is typed as a command"),
            key("Tab", "all types", "Show the actions of every file type"),
            key("Ctrl+N", "new", "Create an action"),
            CLEAR,
            listed("↑↓", "Move"),
            ENDS,
            PAGES,
        ],
    )
    .typing()
}

pub fn action_output() -> WindowKeys {
    WindowKeys::new(
        "Output",
        key("Esc", "close", "Close (same as q)"),
        vec![
            key("j/k", "scroll", "Scroll (↑↓ too)"),
            key("Y", "copy", "Copy the output"),
            listed("g / G", "Top / End"),
            PAGES,
        ],
    )
}

pub fn tmux() -> WindowKeys {
    WindowKeys::new(
        "Remote tmux sessions",
        key("Esc", "close", "Close (same as q)"),
        vec![
            key("Enter", "attach", "Attach the session"),
            key("a", "default", "Attach 'main', created if needed"),
            key("n", "new", "Create a session"),
            key("r", "rename", "Rename the session (F2 too)"),
            key("d", "kill", "Kill the session"),
            key("F5", "refresh", "Read the sessions again"),
            MOVE,
            ENDS,
            PAGES,
        ],
    )
}

/// The letters are on the lines of the window.
pub fn host_manage() -> WindowKeys {
    WindowKeys::new(
        "Manage hosts",
        key("Esc", "close", "Close (same as q)"),
        vec![
            key("Enter", "choose", "Do what the selected line says"),
            listed("n", "Add a host to ~/.ssh/config"),
            listed("e", "Edit the host, or save it there"),
            listed("d", "Delete the host, after a question"),
            listed("o", "Edit ~/.ssh/config itself"),
            MOVE,
        ],
    )
}

pub fn copy_key() -> WindowKeys {
    WindowKeys::new(
        "Copy an SSH key",
        key("Esc", "cancel", "Close (same as q)"),
        vec![
            key("Enter", "copy", "Copy the key to the host (ssh-copy-id)"),
            key("g", "new key", "Create an ed25519 key"),
            key(
                "Space",
                "IdentityFile",
                "Also set IdentityFile in ~/.ssh/config",
            ),
            MOVE,
            ENDS,
            PAGES,
        ],
    )
}

pub fn host_picker() -> WindowKeys {
    WindowKeys::new(
        "Host of the pane",
        key("Esc", "cancel", "Close"),
        vec![
            key("Enter", "connect", "Open the host in the pane"),
            key("↑↓", "select", "Move"),
            CLEAR,
            ENDS,
        ],
    )
    .typing()
}

const FIELD: WindowKey = key("Tab", "field", "Next field (↑↓ too)");

pub fn find() -> WindowKeys {
    let keys = vec![
        FIELD,
        key("Space", "toggle", "Change the option"),
        key("Enter", "search", "Start the search"),
    ];
    WindowKeys::new("Find files", key("Esc", "cancel", "Close"), keys).typing()
}

/// A form where `change` is the key of its choices.
fn form(title: &'static str, change: Option<WindowKey>, save: WindowKey) -> WindowKeys {
    let keys = std::iter::once(FIELD).chain(change).chain([save]).collect();
    let close = key("Esc", "cancel", "Close without saving");
    WindowKeys::new(title, close, keys).typing()
}

pub fn host_form() -> WindowKeys {
    let what = "Save in ~/.ssh/config, after a backup";
    form("Host", None, key("Enter", "save (auto-backup)", what))
}

pub fn tunnel_form() -> WindowKeys {
    let change = key("←→", "change", "Change the host or the type");
    form(
        "Tunnel",
        Some(change),
        key("Enter", "start", "Start the tunnel"),
    )
}

pub fn snippet_form() -> WindowKeys {
    let change = key("←→/Space", "change", "Change the option");
    form(
        "Snippet",
        Some(change),
        key("Enter", "save", "Save the snippet"),
    )
}

pub fn bookmark_form() -> WindowKeys {
    let change = key("←→", "scope", "Change where the bookmark is offered");
    form(
        "Bookmark",
        Some(change),
        key("Enter", "save", "Save the bookmark"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::*;
    use crate::editor::EditorTarget;
    use crate::sftp::diff::FileDiffState;
    use crate::ssh::route::SshTarget;
    use crate::ssh::snippets::{SnippetExecStatus, SnippetKind};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn press(app: &mut App, code: KeyCode) {
        app.handle_key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    fn screen(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal
            .draw(|frame| crate::ui::render(frame, app))
            .unwrap();
        let buffer = terminal.backend().buffer().clone();
        let cells = buffer.content().chunks(width as usize);
        let rows = cells.map(|row| row.iter().map(|cell| cell.symbol()).collect::<String>());
        rows.collect::<Vec<_>>().join("\n")
    }

    /// Every window that lists its keys, in each of its states.
    fn windows(app: &mut App, dir: &std::path::Path) -> Vec<Modal> {
        let mut windows = Vec::new();
        let mut open = |app: &mut App, tab: ActiveTab, action: ActionId| {
            app.modal = Modal::None;
            app.active_tab = tab;
            app.execute_action(action);
            let window = std::mem::replace(&mut app.modal, Modal::None);
            assert!(
                of(&window, app).is_some(),
                "{action:?}: {}",
                app.status.text
            );
            windows.push(window);
        };
        use crate::actions::ActionId;
        for action in [
            ActionId::EditEthyrConfig,
            ActionId::OpenBookmarks,
            ActionId::FilesPreview,
            ActionId::FilesMiniEdit,
            ActionId::FilesFind,
            ActionId::FilesConnectPane,
            ActionId::FilesRunAction,
        ] {
            open(app, ActiveTab::Sftp, action);
        }
        open(app, ActiveTab::Hosts, ActionId::History);
        open(app, ActiveTab::Hosts, ActionId::HostManage);
        open(app, ActiveTab::Hosts, ActionId::HostAdd);
        open(app, ActiveTab::Tunnels, ActionId::TunnelNew);
        open(app, ActiveTab::Snippets, ActionId::SnippetAdd);
        app.active_tab = ActiveTab::Sftp;

        let git = |tab, filter_active| {
            let target = crate::git::GitTarget::Local {
                dir: dir.display().to_string(),
            };
            let mut tower = GitTowerState::new(SftpPane::Local, target, Default::default());
            tower.tab = tab;
            tower.filter_active = filter_active;
            Modal::GitTower(Box::new(tower))
        };
        windows.push(git(GitTowerTab::Graph, true));
        for tab in [
            GitTowerTab::Graph,
            GitTowerTab::Branches,
            GitTowerTab::Worktrees,
            GitTowerTab::Tags,
            GitTowerTab::Dirty,
        ] {
            windows.push(git(tab, false));
        }
        let (left, right) = ("a".to_string(), "b".to_string());
        windows.push(Modal::FileDiff(FileDiffState::from_texts(
            left, right, "1", "2",
        )));
        windows.push(Modal::Staging(StagingModalState {
            is_remote: false,
            selected: 0,
        }));
        windows.push(Modal::CopyKey(CopyKeyModalState {
            host_alias: "web".into(),
            ssh_target: SshTarget::new("web"),
            host_read_only: false,
            keys: Vec::new(),
            selected: 0,
            update_identity_file: false,
        }));
        windows.push(Modal::RemoteTmux(RemoteTmuxModalState {
            host_alias: "web".into(),
            ssh_target: SshTarget::new("web"),
            loading: false,
            sessions: Vec::new(),
            selected: 0,
            error: None,
        }));
        windows.push(Modal::ActionOutput(ActionOutputState {
            run_id: 0,
            name: "Checksum".into(),
            scope_label: "a.txt".into(),
            command: "sha256sum a.txt".into(),
            status: SnippetExecStatus::Running,
            scroll: 0,
        }));
        windows.push(Modal::BookmarkForm(BookmarkFormState {
            edit_index: None,
            name: String::new(),
            path: String::new(),
            scope: crate::config::bookmarks::BookmarkScope::Local,
            remote_alias: None,
            field_idx: 0,
            error: None,
        }));
        windows.push(Modal::SnippetForm(SnippetFormState::new_with_kind(
            SnippetKind::File,
        )));
        windows.push(Modal::MiniEditor(Box::new(
            MiniEditor::from_bytes(
                "a.json".into(),
                EditorTarget::LocalFile(dir.join("a.json")),
                b"{ \"broken\": ",
            )
            .unwrap(),
        )));
        windows
    }

    #[test]
    fn no_window_cuts_its_keys_and_each_one_lists_them_all() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config");
        std::fs::write(&config, "Host web\n    HostName 10.0.0.1\n").unwrap();
        let mut app = App::new(Some(config)).unwrap();
        app.open_local_files(dir.path().to_path_buf(), None);
        app.sftp.local_selected = 1;

        let windows = windows(&mut app, dir.path());
        assert!(windows.len() >= 22, "{}", windows.len());
        for window in windows {
            app.modal = window;
            let keys = of(&app.modal, &app).unwrap();
            let (title, typing) = (keys.title, keys.typing);
            let close = format!("{} {}", keys.close.key, keys.close.label);
            let list_key = if typing { "F1 all keys" } else { "? all keys" };
            let all_labelled = keys.keys.iter().all(|key| !key.label.is_empty());
            let all = keys.all();

            for (width, height) in [(60, 20), (80, 24), (160, 40)] {
                let shown = screen(&mut app, width, height);
                assert!(shown.contains(&close), "{title} at {width}:\n{shown}");
                let listed = shown.contains(list_key);
                assert!(listed || all_labelled, "{title} at {width}:\n{shown}");
            }

            // The list says it all, then gives the window back.
            press(&mut app, KeyCode::F(1));
            assert!(app.window_help.is_some(), "{title}");
            let list = screen(&mut app, 60, 40);
            for key in all {
                assert!(list.contains(key.what), "{title}, {}:\n{list}", key.key);
            }
            press(&mut app, KeyCode::Esc);
            assert!(app.window_help.is_none(), "{title}");
            assert_eq!(of(&app.modal, &app).unwrap().title, title);

            // `?` too, unless it is text.
            press(&mut app, KeyCode::Char('?'));
            assert_eq!(app.window_help.is_some(), !typing, "{title}");
            app.window_help = None;
        }
    }

    #[test]
    fn the_line_fits_any_width_and_drops_the_last_keys_first() {
        for width in 12..200 {
            for keys in [basket(true), diff(), tmux(), find()] {
                let lead = Some(Span::raw("Row 1/2000  "));
                let line = keys.line(lead, width).to_string();
                let line = line.trim_end();
                assert!(text::width(line) <= width as usize, "{width}: {line}");
                assert!(line.contains("Esc c"), "{width}: {line}");
            }
        }
        let narrow = basket(false).line(None, 60).to_string();
        assert_eq!(
            narrow.trim_end(),
            " c copy  m move  d take out  …  ? all keys  Esc close"
        );
    }
}
