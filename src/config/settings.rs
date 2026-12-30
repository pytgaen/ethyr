use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::actions::{ActionId, ActionScope, KeyBindingMap, all_actions};
use crate::config::state::{LocalState, StatePresence};
use crate::config::{HostGroupBy, SshHost};
use crate::fsutil::{WriteMode, atomic_write, parent_dir};
use crate::ssh::options::HostKeyPolicy;
use crate::ssh::route::RoutePolicy;
use crate::ui::theme::ThemeName;

pub const MINIMAL_CONFIG_HEADER: &str = "\
# Ethyr user configuration (~/.config/ethyr/config.toml)
# Press ',' inside ethyr to edit settings interactively, or run `ethyr setup config show`.
";

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ConfigFile {
    pub general: GeneralConfig,
    pub hosts: HostsConfig,
    pub ssh: SshConfigSection,
    pub tailscale: TailscaleConfig,
    pub sftp: SftpConfig,
    pub security: SecurityConfig,
    pub history: HistoryConfig,
    pub keybindings: KeybindingsConfig,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GeneralConfig {
    pub theme: Option<String>,
    pub editor: Option<String>,
    pub language: Option<String>,
    pub confirm_quit: Option<bool>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HostsConfig {
    pub sort: Option<String>,
    pub group_by: Option<String>,
    pub hide_git: Option<bool>,
    pub show_inspector: Option<bool>,
    pub auto_ping: Option<bool>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SshConfigSection {
    pub host_key_policy: Option<String>,
    pub route: Option<String>,
    pub default_session: Option<String>,
    pub return_to_tui: Option<bool>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TailscaleConfig {
    pub enabled: Option<bool>,
    pub show_offline: Option<bool>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SftpConfig {
    pub show_hidden: Option<bool>,
    pub local_dual_pane: Option<bool>,
    pub preserve_permissions: Option<bool>,
    pub preserve_timestamps: Option<bool>,
    pub confirm_overwrite: Option<bool>,
    pub default_local_dir: Option<String>,
    pub interactive_auth: Option<bool>,
    pub control_persist_seconds: Option<u64>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SecurityConfig {
    pub prod_guard: Option<bool>,
    pub protected_tags: Option<Vec<String>>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HistoryConfig {
    pub enabled: Option<bool>,
    pub max_entries: Option<usize>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeybindingsConfig {
    pub global: HashMap<String, String>,
    pub hosts: HashMap<String, String>,
    pub sftp: HashMap<String, String>,
    pub tunnels: HashMap<String, String>,
    pub snippets: HashMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrderConfig {
    Alias,
    Recent,
    Latency,
}

impl SortOrderConfig {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "alias" => Ok(Self::Alias),
            "recent" => Ok(Self::Recent),
            "latency" => Ok(Self::Latency),
            _ => Err(format!(
                "invalid value '{raw}' (expected one of: alias, recent, latency)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Alias => "alias",
            Self::Recent => "recent",
            Self::Latency => "latency",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingSource {
    Cli,
    ConfigToml,
    StateJson,
    Default,
}

impl SettingSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cli => "cli",
            Self::ConfigToml => "config.toml",
            Self::StateJson => "state.json",
            Self::Default => "default",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sourced<T> {
    pub value: T,
    pub source: SettingSource,
}

impl<T> Sourced<T> {
    pub fn new(value: T, source: SettingSource) -> Self {
        Self { value, source }
    }

    pub fn is_pinned_by_toml(&self) -> bool {
        self.source == SettingSource::ConfigToml
    }
}

#[derive(Debug, Clone)]
pub struct ConfigError {
    pub path: PathBuf,
    pub key: Option<String>,
    pub line: Option<usize>,
    pub col: Option<usize>,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.path.display())?;
        if let Some(line) = self.line {
            write!(f, ":{line}")?;
            if let Some(col) = self.col {
                write!(f, ":{col}")?;
            }
        }
        if let Some(key) = &self.key {
            write!(f, " [{key}]")?;
        }
        write!(f, ": {}", self.message)
    }
}

#[derive(Debug, Clone)]
pub struct ValidatedConfig {
    pub path: PathBuf,
    pub exists: bool,
    pub raw: ConfigFile,
    pub keybindings: KeyBindingMap,
    pub theme: Option<ThemeName>,
    pub sort: Option<SortOrderConfig>,
    pub group_by: Option<HostGroupBy>,
    pub host_key_policy: Option<HostKeyPolicy>,
    pub route: Option<RoutePolicy>,
}

impl Default for ValidatedConfig {
    fn default() -> Self {
        Self {
            path: default_config_path(),
            exists: false,
            raw: ConfigFile::default(),
            keybindings: KeyBindingMap::default(),
            theme: None,
            sort: None,
            group_by: None,
            host_key_policy: None,
            route: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct CliOverrides {
    pub theme: Option<ThemeName>,
    pub route: Option<RoutePolicy>,
    pub host_key: Option<HostKeyPolicy>,
}

#[derive(Debug, Clone)]
pub struct EffectiveSettings {
    pub config_path: PathBuf,
    pub config_exists: bool,

    // [general]
    pub theme: Sourced<ThemeName>,
    pub editor: Sourced<Option<String>>,
    pub confirm_quit: Sourced<bool>,

    // [hosts]
    pub sort: Sourced<SortOrderConfig>,
    pub group_by: Sourced<HostGroupBy>,
    pub hide_git: Sourced<bool>,
    pub show_inspector: Sourced<bool>,
    pub auto_ping: Sourced<bool>,

    // [ssh]
    pub host_key_policy: Sourced<HostKeyPolicy>,
    pub route: Sourced<RoutePolicy>,
    pub default_session: Sourced<String>,
    pub return_to_tui: Sourced<bool>,

    // [tailscale]
    pub tailscale_enabled: Sourced<bool>,
    pub tailscale_show_offline: Sourced<bool>,

    // [sftp]
    pub sftp_show_hidden: Sourced<bool>,
    pub sftp_local_dual_pane: Sourced<bool>,
    pub sftp_preserve_permissions: Sourced<bool>,
    pub sftp_preserve_timestamps: Sourced<bool>,
    pub sftp_confirm_overwrite: Sourced<bool>,
    pub sftp_default_local_dir: Sourced<Option<PathBuf>>,
    pub sftp_interactive_auth: Sourced<bool>,
    pub sftp_control_persist_seconds: Sourced<u64>,

    // [security]
    pub prod_guard: Sourced<bool>,
    pub protected_tags: Sourced<Vec<String>>,

    // [history]
    pub history_enabled: Sourced<bool>,
    pub history_max_entries: Sourced<usize>,

    pub keybindings: KeyBindingMap,
    pub raw_config: ConfigFile,
}

impl EffectiveSettings {
    pub fn is_protected_host(&self, host: &SshHost) -> bool {
        if !self.prod_guard.value {
            return false;
        }
        host.tags.iter().any(|t| {
            self.protected_tags
                .value
                .iter()
                .any(|p| t.eq_ignore_ascii_case(p))
        })
    }

    /// Whether an overwrite confirmation is required for `host_is_protected`.
    /// Spec §3: protected-tag guard always overrides `sftp.confirm_overwrite = false`.
    pub fn must_confirm_overwrite(&self, host_is_protected: bool) -> bool {
        if host_is_protected && self.prod_guard.value {
            return true;
        }
        self.sftp_confirm_overwrite.value
    }

    pub fn default_preserve_attrs(&self) -> crate::sftp::PreserveAttrs {
        crate::sftp::PreserveAttrs {
            permissions: self.sftp_preserve_permissions.value,
            timestamps: self.sftp_preserve_timestamps.value,
        }
    }

    pub fn format_show_table(&self) -> String {
        let mut lines = Vec::new();
        let status = if self.config_exists {
            "loaded"
        } else {
            "not created (using defaults / state.json)"
        };
        lines.push(format!(
            "Config file: {} ({status})\n",
            self.config_path.display()
        ));

        let rows: Vec<(&str, String, SettingSource)> = vec![
            (
                "general.theme",
                theme_config_name(self.theme.value).to_string(),
                self.theme.source,
            ),
            (
                "general.editor",
                self.editor
                    .value
                    .clone()
                    .unwrap_or_else(|| "(auto: $VISUAL / $EDITOR)".to_string()),
                self.editor.source,
            ),
            (
                "general.confirm_quit",
                self.confirm_quit.value.to_string(),
                self.confirm_quit.source,
            ),
            (
                "hosts.sort",
                self.sort.value.as_str().to_string(),
                self.sort.source,
            ),
            (
                "hosts.group_by",
                self.group_by.value.as_str().to_string(),
                self.group_by.source,
            ),
            (
                "hosts.hide_git",
                self.hide_git.value.to_string(),
                self.hide_git.source,
            ),
            (
                "hosts.show_inspector",
                self.show_inspector.value.to_string(),
                self.show_inspector.source,
            ),
            (
                "hosts.auto_ping",
                self.auto_ping.value.to_string(),
                self.auto_ping.source,
            ),
            (
                "ssh.host_key_policy",
                self.host_key_policy.value.short_label().to_string(),
                self.host_key_policy.source,
            ),
            (
                "ssh.route",
                route_config_name(self.route.value).to_string(),
                self.route.source,
            ),
            (
                "ssh.default_session",
                self.default_session.value.clone(),
                self.default_session.source,
            ),
            (
                "ssh.return_to_tui",
                self.return_to_tui.value.to_string(),
                self.return_to_tui.source,
            ),
            (
                "tailscale.enabled",
                self.tailscale_enabled.value.to_string(),
                self.tailscale_enabled.source,
            ),
            (
                "tailscale.show_offline",
                self.tailscale_show_offline.value.to_string(),
                self.tailscale_show_offline.source,
            ),
            (
                "sftp.show_hidden",
                self.sftp_show_hidden.value.to_string(),
                self.sftp_show_hidden.source,
            ),
            (
                "sftp.local_dual_pane",
                self.sftp_local_dual_pane.value.to_string(),
                self.sftp_local_dual_pane.source,
            ),
            (
                "sftp.preserve_permissions",
                self.sftp_preserve_permissions.value.to_string(),
                self.sftp_preserve_permissions.source,
            ),
            (
                "sftp.preserve_timestamps",
                self.sftp_preserve_timestamps.value.to_string(),
                self.sftp_preserve_timestamps.source,
            ),
            (
                "sftp.confirm_overwrite",
                self.sftp_confirm_overwrite.value.to_string(),
                self.sftp_confirm_overwrite.source,
            ),
            (
                "sftp.default_local_dir",
                self.sftp_default_local_dir
                    .value
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "(current working directory)".to_string()),
                self.sftp_default_local_dir.source,
            ),
            (
                "sftp.interactive_auth",
                self.sftp_interactive_auth.value.to_string(),
                self.sftp_interactive_auth.source,
            ),
            (
                "sftp.control_persist_seconds",
                self.sftp_control_persist_seconds.value.to_string(),
                self.sftp_control_persist_seconds.source,
            ),
            (
                "security.prod_guard",
                self.prod_guard.value.to_string(),
                self.prod_guard.source,
            ),
            (
                "security.protected_tags",
                format!("[{}]", self.protected_tags.value.join(", ")),
                self.protected_tags.source,
            ),
            (
                "history.enabled",
                self.history_enabled.value.to_string(),
                self.history_enabled.source,
            ),
            (
                "history.max_entries",
                self.history_max_entries.value.to_string(),
                self.history_max_entries.source,
            ),
        ];

        lines.push(format!("{:<32} {:<30} SOURCE", "KEY", "VALUE"));
        lines.push("-".repeat(76));
        for (k, v, src) in rows {
            lines.push(format!("{:<32} {:<30} {}", k, v, src.label()));
        }

        lines.push(String::new());
        lines.push(format!("{:<32} {:<30} SOURCE", "KEYBINDING", "KEY"));
        lines.push("-".repeat(76));
        for spec in crate::actions::all_actions() {
            let label = self.keybindings.label_for(spec.id);
            if label.is_empty() {
                continue;
            }
            let full_key = format!(
                "keybindings.{}.{}",
                spec.scope.config_section(),
                spec.id.config_key()
            );
            let src = if self.keybindings.is_overridden(spec.id) {
                SettingSource::ConfigToml
            } else {
                SettingSource::Default
            };
            lines.push(format!("{:<32} {:<30} {}", full_key, label, src.label()));
        }
        lines.join("\n")
    }
}

impl ConfigFile {
    /// Serialize ONLY explicitly overridden values into a clean, minimal TOML file.
    pub fn to_minimal_toml(&self) -> String {
        let mut out = String::from(MINIMAL_CONFIG_HEADER);

        let push_section = |out: &mut String, name: &str, entries: &[String]| {
            if !entries.is_empty() {
                out.push('\n');
                out.push_str(&format!("[{name}]\n"));
                for line in entries {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        };

        let q = |s: &str| toml::Value::String(s.to_string()).to_string();

        let mut general = Vec::new();
        if let Some(v) = &self.general.theme {
            general.push(format!("theme = {}", q(v)));
        }
        if let Some(v) = &self.general.editor {
            general.push(format!("editor = {}", q(v)));
        }
        if let Some(v) = &self.general.language {
            general.push(format!("language = {}", q(v)));
        }
        if let Some(v) = self.general.confirm_quit {
            general.push(format!("confirm_quit = {v}"));
        }
        push_section(&mut out, "general", &general);

        let mut hosts = Vec::new();
        if let Some(v) = &self.hosts.sort {
            hosts.push(format!("sort = {}", q(v)));
        }
        if let Some(v) = &self.hosts.group_by {
            hosts.push(format!("group_by = {}", q(v)));
        }
        if let Some(v) = self.hosts.hide_git {
            hosts.push(format!("hide_git = {v}"));
        }
        if let Some(v) = self.hosts.show_inspector {
            hosts.push(format!("show_inspector = {v}"));
        }
        if let Some(v) = self.hosts.auto_ping {
            hosts.push(format!("auto_ping = {v}"));
        }
        push_section(&mut out, "hosts", &hosts);

        let mut ssh = Vec::new();
        if let Some(v) = &self.ssh.host_key_policy {
            ssh.push(format!("host_key_policy = {}", q(v)));
        }
        if let Some(v) = &self.ssh.route {
            ssh.push(format!("route = {}", q(v)));
        }
        if let Some(v) = &self.ssh.default_session {
            ssh.push(format!("default_session = {}", q(v)));
        }
        if let Some(v) = self.ssh.return_to_tui {
            ssh.push(format!("return_to_tui = {v}"));
        }
        push_section(&mut out, "ssh", &ssh);

        let mut tailscale = Vec::new();
        if let Some(v) = self.tailscale.enabled {
            tailscale.push(format!("enabled = {v}"));
        }
        if let Some(v) = self.tailscale.show_offline {
            tailscale.push(format!("show_offline = {v}"));
        }
        push_section(&mut out, "tailscale", &tailscale);

        let mut sftp = Vec::new();
        if let Some(v) = self.sftp.show_hidden {
            sftp.push(format!("show_hidden = {v}"));
        }
        if let Some(v) = self.sftp.local_dual_pane {
            sftp.push(format!("local_dual_pane = {v}"));
        }
        if let Some(v) = self.sftp.preserve_permissions {
            sftp.push(format!("preserve_permissions = {v}"));
        }
        if let Some(v) = self.sftp.preserve_timestamps {
            sftp.push(format!("preserve_timestamps = {v}"));
        }
        if let Some(v) = self.sftp.confirm_overwrite {
            sftp.push(format!("confirm_overwrite = {v}"));
        }
        if let Some(v) = &self.sftp.default_local_dir {
            sftp.push(format!("default_local_dir = {}", q(v)));
        }
        if let Some(v) = self.sftp.interactive_auth {
            sftp.push(format!("interactive_auth = {v}"));
        }
        if let Some(v) = self.sftp.control_persist_seconds {
            sftp.push(format!("control_persist_seconds = {v}"));
        }
        push_section(&mut out, "sftp", &sftp);

        let mut security = Vec::new();
        if let Some(v) = self.security.prod_guard {
            security.push(format!("prod_guard = {v}"));
        }
        if let Some(tags) = &self.security.protected_tags {
            let arr: Vec<String> = tags.iter().map(|t| q(t)).collect();
            security.push(format!("protected_tags = [{}]", arr.join(", ")));
        }
        push_section(&mut out, "security", &security);

        let mut history = Vec::new();
        if let Some(v) = self.history.enabled {
            history.push(format!("enabled = {v}"));
        }
        if let Some(v) = self.history.max_entries {
            history.push(format!("max_entries = {v}"));
        }
        push_section(&mut out, "history", &history);

        let kb_sections: [(&str, &HashMap<String, String>); 5] = [
            ("keybindings.global", &self.keybindings.global),
            ("keybindings.hosts", &self.keybindings.hosts),
            ("keybindings.sftp", &self.keybindings.sftp),
            ("keybindings.tunnels", &self.keybindings.tunnels),
            ("keybindings.snippets", &self.keybindings.snippets),
        ];
        for (name, map) in kb_sections {
            if !map.is_empty() {
                let sorted: BTreeMap<&String, &String> = map.iter().collect();
                let entries: Vec<String> = sorted
                    .into_iter()
                    .map(|(k, v)| format!("{k} = {}", q(v)))
                    .collect();
                push_section(&mut out, name, &entries);
            }
        }

        out
    }

    pub fn kb_map_mut(&mut self, scope: ActionScope) -> &mut HashMap<String, String> {
        match scope {
            ActionScope::Global => &mut self.keybindings.global,
            ActionScope::Hosts => &mut self.keybindings.hosts,
            ActionScope::Files => &mut self.keybindings.sftp,
            ActionScope::Tunnels => &mut self.keybindings.tunnels,
            ActionScope::Snippets => &mut self.keybindings.snippets,
        }
    }
}

/// Atomically save a minimal `config.toml` after validating it.
pub fn save_config_atomic(path: &Path, cfg: &ConfigFile) -> Result<ValidatedConfig, String> {
    let toml_text = cfg.to_minimal_toml();
    let validated = parse_and_validate_str(path, &toml_text).map_err(|errs| {
        errs.into_iter()
            .map(|e| e.message)
            .collect::<Vec<_>>()
            .join("; ")
    })?;

    let parent = parent_dir(path);
    fs::create_dir_all(parent)
        .map_err(|e| format!("Failed to create {}: {e}", parent.display()))?;
    atomic_write(path, toml_text.as_bytes(), WriteMode::Keep { new: 0o600 })
        .map_err(|e| format!("{e:#}"))?;
    Ok(validated)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingKind {
    Bool,
    Choice(&'static [&'static str]),
    Text,
    Number { min: u64, max: u64 },
    Tags,
    Keybinding(ActionScope, ActionId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SettingId {
    Theme,
    Editor,
    ConfirmQuit,
    HostSort,
    HostGroupBy,
    HideGit,
    ShowInspector,
    AutoPing,
    HostKeyPolicy,
    RoutePolicy,
    DefaultSession,
    ReturnToTui,
    TailscaleEnabled,
    TailscaleShowOffline,
    SftpShowHidden,
    SftpLocalDualPane,
    SftpPreservePermissions,
    SftpPreserveTimestamps,
    SftpConfirmOverwrite,
    SftpDefaultLocalDir,
    SftpInteractiveAuth,
    SftpControlPersist,
    ProdGuard,
    ProtectedTags,
    HistoryEnabled,
    HistoryMaxEntries,
    Keybinding(ActionScope, ActionId),
}

#[derive(Debug, Clone)]
pub struct SettingDescriptor {
    pub id: SettingId,
    pub category: &'static str,
    pub key: String,
    pub label: String,
    pub description: &'static str,
    pub default_display: String,
    pub possible_values: &'static str,
    pub kind: SettingKind,
}

const THEME_CHOICES: &[&str] = &[
    "catppuccin",
    "tokyo-night",
    "gruvbox",
    "nord",
    "dracula",
    "catppuccin-latte",
    "ansi",
];
const SORT_CHOICES: &[&str] = &["alias", "recent", "latency"];
const GROUP_BY_CHOICES: &[&str] = &["logical", "hostname", "auto", "none"];
const HOST_KEY_CHOICES: &[&str] = &["inherit", "accept-new", "ask"];
const ROUTE_CHOICES: &[&str] = &["lan-first", "ts-first", "config", "tailscale"];

/// Full self-describing catalog of all interactive settings & keybindings.
pub fn all_setting_descriptors() -> Vec<SettingDescriptor> {
    let mut list = vec![
        SettingDescriptor {
            id: SettingId::Theme,
            category: "General",
            key: "general.theme".into(),
            label: "Color Theme".into(),
            description: "TUI color palette (updates live).",
            default_display: "catppuccin".into(),
            possible_values: "catppuccin | tokyo-night | gruvbox | nord | dracula | catppuccin-latte | ansi",
            kind: SettingKind::Choice(THEME_CHOICES),
        },
        SettingDescriptor {
            id: SettingId::Editor,
            category: "General",
            key: "general.editor".into(),
            label: "External Editor".into(),
            description: "Command used by 'E' and `ethyr setup config edit` (supports args like `code --wait`).",
            default_display: "auto ($VISUAL -> $EDITOR -> vi)".into(),
            possible_values: "command string (leave empty for auto)",
            kind: SettingKind::Text,
        },
        SettingDescriptor {
            id: SettingId::ConfirmQuit,
            category: "General",
            key: "general.confirm_quit".into(),
            label: "Confirm Before Quit".into(),
            description: "Ask confirmation before exiting ethyr when pressing 'q'.",
            default_display: "false".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::HostSort,
            category: "Hosts",
            key: "hosts.sort".into(),
            label: "Default Host Sort".into(),
            description: "Initial ordering of the SSH/Tailscale host list.",
            default_display: "alias".into(),
            possible_values: "alias | recent | latency",
            kind: SettingKind::Choice(SORT_CHOICES),
        },
        SettingDescriptor {
            id: SettingId::HostGroupBy,
            category: "Hosts",
            key: "hosts.group_by".into(),
            label: "Group Hosts By".into(),
            description: "Group hosts by logical name (`<name>--<suffix>`), HostName/Tailscale, both (`auto`), or flat list (`none`).",
            default_display: "logical".into(),
            possible_values: "logical | hostname | auto | none",
            kind: SettingKind::Choice(GROUP_BY_CHOICES),
        },
        SettingDescriptor {
            id: SettingId::HideGit,
            category: "Hosts",
            key: "hosts.hide_git".into(),
            label: "Hide Git Forge Hosts".into(),
            description: "Hide `User git` entries (github.com, gitlab.com) unless searching `user:git`.",
            default_display: "false".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::ShowInspector,
            category: "Hosts",
            key: "hosts.show_inspector".into(),
            label: "Show Inspector Panel".into(),
            description: "Show right-hand host details panel on terminals >= 80 cols (toggle live with 'I').",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::AutoPing,
            category: "Hosts",
            key: "hosts.auto_ping".into(),
            label: "Auto-Ping on Startup".into(),
            description: "Automatically probe latency of visible hosts when ethyr opens.",
            default_display: "false".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::HostKeyPolicy,
            category: "SSH",
            key: "ssh.host_key_policy".into(),
            label: "Host Key Policy".into(),
            description: "Unknown host keys: follow ~/.ssh/config (inherit), trust on first use, or ask.",
            default_display: "inherit".into(),
            possible_values: "inherit | accept-new (TOFU) | ask",
            kind: SettingKind::Choice(HOST_KEY_CHOICES),
        },
        SettingDescriptor {
            id: SettingId::RoutePolicy,
            category: "SSH",
            key: "ssh.route".into(),
            label: "LAN / Tailscale Route".into(),
            description: "Default route selection for hosts present in both ~/.ssh/config and Tailscale.",
            default_display: "lan-first".into(),
            possible_values: "lan-first | ts-first | config | tailscale",
            kind: SettingKind::Choice(ROUTE_CHOICES),
        },
        SettingDescriptor {
            id: SettingId::DefaultSession,
            category: "SSH",
            key: "ssh.default_session".into(),
            label: "Default tmux Session".into(),
            description: "Remote tmux session name created/attached by Attach ('a').",
            default_display: "main".into(),
            possible_values: "non-empty session name",
            kind: SettingKind::Text,
        },
        SettingDescriptor {
            id: SettingId::ReturnToTui,
            category: "SSH",
            key: "ssh.return_to_tui".into(),
            label: "Return After SSH".into(),
            description: "Come back to ethyr when an SSH or tmux session ends. When off, ethyr quits to make room for the session, unless tunnels run.",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::TailscaleEnabled,
            category: "Tailscale",
            key: "tailscale.enabled".into(),
            label: "Enable Tailscale Discovery".into(),
            description: "Query `tailscale status --json` in the background to merge tailnet peers.",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::TailscaleShowOffline,
            category: "Tailscale",
            key: "tailscale.show_offline".into(),
            label: "Show Offline Peers".into(),
            description: "Display offline Tailscale-only peers in the Hosts list.",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::SftpShowHidden,
            category: "Files / SFTP",
            key: "sftp.show_hidden".into(),
            label: "Show Dotfiles".into(),
            description: "Show hidden files starting with '.' by default in Files/SFTP panes.",
            default_display: "false".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::SftpLocalDualPane,
            category: "Files / SFTP",
            key: "sftp.local_dual_pane".into(),
            label: "Local Dual-Pane".into(),
            description: "Open [2] Files with two side-by-side local panes by default (toggle anytime with 'p').",
            default_display: "false".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::SftpPreservePermissions,
            category: "Files / SFTP",
            key: "sftp.preserve_permissions".into(),
            label: "Preserve Permissions (chmod)".into(),
            description: "Preserve file & directory permissions on Copy & Rsync (local & remote) by default.",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::SftpPreserveTimestamps,
            category: "Files / SFTP",
            key: "sftp.preserve_timestamps".into(),
            label: "Preserve Timestamps".into(),
            description: "Preserve modified timestamps on Copy & Rsync (local & remote) by default.",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::SftpConfirmOverwrite,
            category: "Files / SFTP",
            key: "sftp.confirm_overwrite".into(),
            label: "Confirm Overwrites".into(),
            description: "Prompt before overwriting files (protected hosts ALWAYS prompt regardless).",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::SftpDefaultLocalDir,
            category: "Files / SFTP",
            key: "sftp.default_local_dir".into(),
            label: "Default Local Directory".into(),
            description: "Initial local folder in [2] Files (supports ~; empty = current directory).",
            default_display: "(current working directory)".into(),
            possible_values: "local directory path (leave empty for cwd)",
            kind: SettingKind::Text,
        },
        SettingDescriptor {
            id: SettingId::SftpInteractiveAuth,
            category: "Files / SFTP",
            key: "sftp.interactive_auth".into(),
            label: "Interactive SFTP Auth".into(),
            description: "Offer OpenSSH interactive auth (password / passphrase / 2FA) via ControlMaster.",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::SftpControlPersist,
            category: "Files / SFTP",
            key: "sftp.control_persist_seconds".into(),
            label: "ControlPersist (seconds)".into(),
            description: "Lifetime of Ethyr-managed ControlMaster sockets created for interactive SFTP auth.",
            default_display: "300".into(),
            possible_values: "integer 0..=86400",
            kind: SettingKind::Number {
                min: 0,
                max: 86_400,
            },
        },
        SettingDescriptor {
            id: SettingId::ProdGuard,
            category: "Security",
            key: "security.prod_guard".into(),
            label: "Production Guard".into(),
            description: "Show ⚠ PROTECTED warnings and enforce confirmation on protected hosts.",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::ProtectedTags,
            category: "Security",
            key: "security.protected_tags".into(),
            label: "Protected Tags".into(),
            description: "Comma-separated host tags protected by Production Guard.",
            default_display: "prod, production, critical".into(),
            possible_values: "comma-separated tag names",
            kind: SettingKind::Tags,
        },
        SettingDescriptor {
            id: SettingId::HistoryEnabled,
            category: "History",
            key: "history.enabled".into(),
            label: "Record Connection History".into(),
            description: "Record SSH, SFTP and tmux connections in history.json (Ctrl+R).",
            default_display: "true".into(),
            possible_values: "true | false",
            kind: SettingKind::Bool,
        },
        SettingDescriptor {
            id: SettingId::HistoryMaxEntries,
            category: "History",
            key: "history.max_entries".into(),
            label: "Max History Entries".into(),
            description: "Maximum connection events kept in history.json (oldest pruned first).",
            default_display: "500".into(),
            possible_values: "integer 1..=10000",
            kind: SettingKind::Number {
                min: 1,
                max: 10_000,
            },
        },
    ];

    for spec in all_actions() {
        let cat = match spec.scope {
            ActionScope::Global => "Keybindings · Global",
            ActionScope::Hosts => "Keybindings · Hosts",
            ActionScope::Files => "Keybindings · Files",
            ActionScope::Tunnels => "Keybindings · Tunnels",
            ActionScope::Snippets => "Keybindings · Snippets",
        };
        list.push(SettingDescriptor {
            id: SettingId::Keybinding(spec.scope, spec.id),
            category: cat,
            key: format!(
                "keybindings.{}.{}",
                spec.scope.config_section(),
                spec.id.config_key()
            ),
            label: spec.label.to_string(),
            description: "Custom keybinding (case-sensitive; collisions across active scopes are blocked).",
            default_display: if spec.default_key.is_empty() {
                "(none)".to_string()
            } else {
                spec.default_key.to_string()
            },
            possible_values: "key combo e.g. ctrl+p, alt+z, enter, tab, I, f",
            kind: SettingKind::Keybinding(spec.scope, spec.id),
        });
    }

    list
}

impl EffectiveSettings {
    pub fn display_value_and_source(&self, id: &SettingId) -> (String, SettingSource) {
        match id {
            SettingId::Theme => (
                theme_config_name(self.theme.value).to_string(),
                self.theme.source,
            ),
            SettingId::Editor => (
                self.editor
                    .value
                    .clone()
                    .unwrap_or_else(|| "(auto)".to_string()),
                self.editor.source,
            ),
            SettingId::ConfirmQuit => (
                self.confirm_quit.value.to_string(),
                self.confirm_quit.source,
            ),
            SettingId::HostSort => (self.sort.value.as_str().to_string(), self.sort.source),
            SettingId::HostGroupBy => (
                self.group_by.value.as_str().to_string(),
                self.group_by.source,
            ),
            SettingId::HideGit => (self.hide_git.value.to_string(), self.hide_git.source),
            SettingId::ShowInspector => (
                self.show_inspector.value.to_string(),
                self.show_inspector.source,
            ),
            SettingId::AutoPing => (self.auto_ping.value.to_string(), self.auto_ping.source),
            SettingId::HostKeyPolicy => (
                self.host_key_policy.value.short_label().to_string(),
                self.host_key_policy.source,
            ),
            SettingId::RoutePolicy => (
                route_config_name(self.route.value).to_string(),
                self.route.source,
            ),
            SettingId::DefaultSession => (
                self.default_session.value.clone(),
                self.default_session.source,
            ),
            SettingId::ReturnToTui => (
                self.return_to_tui.value.to_string(),
                self.return_to_tui.source,
            ),
            SettingId::TailscaleEnabled => (
                self.tailscale_enabled.value.to_string(),
                self.tailscale_enabled.source,
            ),
            SettingId::TailscaleShowOffline => (
                self.tailscale_show_offline.value.to_string(),
                self.tailscale_show_offline.source,
            ),
            SettingId::SftpShowHidden => (
                self.sftp_show_hidden.value.to_string(),
                self.sftp_show_hidden.source,
            ),
            SettingId::SftpLocalDualPane => (
                self.sftp_local_dual_pane.value.to_string(),
                self.sftp_local_dual_pane.source,
            ),
            SettingId::SftpPreservePermissions => (
                self.sftp_preserve_permissions.value.to_string(),
                self.sftp_preserve_permissions.source,
            ),
            SettingId::SftpPreserveTimestamps => (
                self.sftp_preserve_timestamps.value.to_string(),
                self.sftp_preserve_timestamps.source,
            ),
            SettingId::SftpConfirmOverwrite => (
                self.sftp_confirm_overwrite.value.to_string(),
                self.sftp_confirm_overwrite.source,
            ),
            SettingId::SftpDefaultLocalDir => (
                self.raw_config
                    .sftp
                    .default_local_dir
                    .clone()
                    .unwrap_or_else(|| "(cwd)".to_string()),
                self.sftp_default_local_dir.source,
            ),
            SettingId::SftpInteractiveAuth => (
                self.sftp_interactive_auth.value.to_string(),
                self.sftp_interactive_auth.source,
            ),
            SettingId::SftpControlPersist => (
                self.sftp_control_persist_seconds.value.to_string(),
                self.sftp_control_persist_seconds.source,
            ),
            SettingId::ProdGuard => (self.prod_guard.value.to_string(), self.prod_guard.source),
            SettingId::ProtectedTags => (
                self.protected_tags.value.join(", "),
                self.protected_tags.source,
            ),
            SettingId::HistoryEnabled => (
                self.history_enabled.value.to_string(),
                self.history_enabled.source,
            ),
            SettingId::HistoryMaxEntries => (
                self.history_max_entries.value.to_string(),
                self.history_max_entries.source,
            ),
            SettingId::Keybinding(_, action_id) => {
                let src = if self.keybindings.is_overridden(*action_id) {
                    SettingSource::ConfigToml
                } else {
                    SettingSource::Default
                };
                (self.keybindings.label_for(*action_id), src)
            }
        }
    }

    pub fn raw_edit_seed(&self, id: &SettingId) -> String {
        match id {
            SettingId::Editor => self.editor.value.clone().unwrap_or_default(),
            SettingId::DefaultSession => self.default_session.value.clone(),
            SettingId::SftpDefaultLocalDir => self
                .raw_config
                .sftp
                .default_local_dir
                .clone()
                .unwrap_or_default(),
            SettingId::SftpControlPersist => self.sftp_control_persist_seconds.value.to_string(),
            SettingId::ProtectedTags => self.protected_tags.value.join(", "),
            SettingId::HistoryMaxEntries => self.history_max_entries.value.to_string(),
            SettingId::Keybinding(scope, action_id) => self
                .raw_config
                .keybindings
                .get_override(*scope, action_id.config_key())
                .map(ToString::to_string)
                .unwrap_or_else(|| {
                    all_actions()
                        .iter()
                        .find(|a| a.id == *action_id)
                        .map(|a| a.default_key.to_string())
                        .unwrap_or_default()
                }),
            _ => self.display_value_and_source(id).0,
        }
    }
}

impl KeybindingsConfig {
    pub fn get_override(&self, scope: ActionScope, key: &str) -> Option<&str> {
        let map = match scope {
            ActionScope::Global => &self.global,
            ActionScope::Hosts => &self.hosts,
            ActionScope::Files => &self.sftp,
            ActionScope::Tunnels => &self.tunnels,
            ActionScope::Snippets => &self.snippets,
        };
        map.get(key).map(String::as_str)
    }
}

pub fn default_config_path() -> PathBuf {
    crate::fsutil::ethyr_config_dir().join("config.toml")
}

/// Create a minimal `config.toml` without overwriting an existing file.
pub fn init_config_file(path: &Path) -> Result<(), String> {
    if path.exists() {
        return Err(format!(
            "Configuration file already exists at {} (refusing to overwrite; press ',' in ethyr or run `ethyr setup config edit`)",
            path.display()
        ));
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create directory {}: {e}", parent.display()))?;
    }
    fs::write(path, MINIMAL_CONFIG_HEADER)
        .map_err(|e| format!("Failed to write {}: {e}", path.display()))?;
    Ok(())
}

pub fn load_and_validate(path: &Path) -> Result<ValidatedConfig, Vec<ConfigError>> {
    if !path.exists() {
        return Ok(ValidatedConfig {
            path: path.to_path_buf(),
            exists: false,
            ..ValidatedConfig::default()
        });
    }

    let raw_str = fs::read_to_string(path).map_err(|e| {
        vec![ConfigError {
            path: path.to_path_buf(),
            key: None,
            line: None,
            col: None,
            message: format!("failed to read config file: {e}"),
        }]
    })?;

    parse_and_validate_str(path, &raw_str)
}

pub fn parse_and_validate_str(
    path: &Path,
    raw_str: &str,
) -> Result<ValidatedConfig, Vec<ConfigError>> {
    let raw: ConfigFile = match toml::from_str(raw_str) {
        Ok(cfg) => cfg,
        Err(err) => {
            let (line, col) = err
                .span()
                .map(|span| offset_to_line_col(raw_str, span.start))
                .map(|(l, c)| (Some(l), Some(c)))
                .unwrap_or((None, None));
            return Err(vec![ConfigError {
                path: path.to_path_buf(),
                key: None,
                line,
                col,
                message: err.message().to_string(),
            }]);
        }
    };

    let mut errors = Vec::new();

    let theme = match raw.general.theme.as_deref() {
        None => None,
        Some(v) => match parse_theme(v) {
            Ok(t) => Some(t),
            Err(msg) => {
                errors.push(value_error(path, raw_str, "general.theme", msg));
                None
            }
        },
    };

    if let Some(lang) = raw.general.language.as_deref()
        && !lang.eq_ignore_ascii_case("en")
    {
        errors.push(value_error(
            path,
            raw_str,
            "general.language",
            format!("unsupported language '{lang}' (only 'en' is supported in v0.2)"),
        ));
    }

    let sort = match raw.hosts.sort.as_deref() {
        None => None,
        Some(v) => match SortOrderConfig::parse(v) {
            Ok(s) => Some(s),
            Err(msg) => {
                errors.push(value_error(path, raw_str, "hosts.sort", msg));
                None
            }
        },
    };

    let group_by = match raw.hosts.group_by.as_deref() {
        None => None,
        Some(v) => match HostGroupBy::parse(v) {
            Ok(g) => Some(g),
            Err(msg) => {
                errors.push(value_error(path, raw_str, "hosts.group_by", msg));
                None
            }
        },
    };

    let host_key_policy = match raw.ssh.host_key_policy.as_deref() {
        None => None,
        Some(v) => match parse_host_key_policy(v) {
            Ok(p) => Some(p),
            Err(msg) => {
                errors.push(value_error(path, raw_str, "ssh.host_key_policy", msg));
                None
            }
        },
    };

    let route = match raw.ssh.route.as_deref() {
        None => None,
        Some(v) => match parse_route_policy(v) {
            Ok(r) => Some(r),
            Err(msg) => {
                errors.push(value_error(path, raw_str, "ssh.route", msg));
                None
            }
        },
    };

    if let Some(sess) = raw.ssh.default_session.as_deref()
        && sess.trim().is_empty()
    {
        errors.push(value_error(
            path,
            raw_str,
            "ssh.default_session",
            "default_session cannot be empty".to_string(),
        ));
    }

    if let Some(max) = raw.history.max_entries
        && max == 0
    {
        errors.push(value_error(
            path,
            raw_str,
            "history.max_entries",
            "max_entries must be >= 1 (set history.enabled = false to disable history)".to_string(),
        ));
    }

    if let Some(secs) = raw.sftp.control_persist_seconds
        && secs > 86_400
    {
        errors.push(value_error(
            path,
            raw_str,
            "sftp.control_persist_seconds",
            "control_persist_seconds must be <= 86400 (24h)".to_string(),
        ));
    }

    // Collect keybinding overrides
    let mut kb_overrides: HashMap<(ActionScope, String), String> = HashMap::new();
    for (k, v) in &raw.keybindings.global {
        kb_overrides.insert((ActionScope::Global, k.clone()), v.clone());
    }
    for (k, v) in &raw.keybindings.hosts {
        kb_overrides.insert((ActionScope::Hosts, k.clone()), v.clone());
    }
    for (k, v) in &raw.keybindings.sftp {
        kb_overrides.insert((ActionScope::Files, k.clone()), v.clone());
    }
    for (k, v) in &raw.keybindings.tunnels {
        kb_overrides.insert((ActionScope::Tunnels, k.clone()), v.clone());
    }
    for (k, v) in &raw.keybindings.snippets {
        kb_overrides.insert((ActionScope::Snippets, k.clone()), v.clone());
    }

    let keybindings = match KeyBindingMap::with_overrides(&kb_overrides) {
        Ok(map) => map,
        Err(kb_errs) => {
            for msg in kb_errs {
                errors.push(ConfigError {
                    path: path.to_path_buf(),
                    key: Some("keybindings".to_string()),
                    line: None,
                    col: None,
                    message: msg,
                });
            }
            KeyBindingMap::default()
        }
    };

    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(ValidatedConfig {
        path: path.to_path_buf(),
        exists: true,
        raw,
        keybindings,
        theme,
        sort,
        group_by,
        host_key_policy,
        route,
    })
}

pub fn resolve_effective(
    cfg: &ValidatedConfig,
    state: &LocalState,
    state_presence: &StatePresence,
    cli: &CliOverrides,
) -> EffectiveSettings {
    let theme = if let Some(t) = cli.theme {
        Sourced::new(t, SettingSource::Cli)
    } else if let Some(t) = cfg.theme {
        Sourced::new(t, SettingSource::ConfigToml)
    } else if state_presence.theme {
        Sourced::new(state.theme, SettingSource::StateJson)
    } else {
        Sourced::new(ThemeName::default(), SettingSource::Default)
    };

    let editor = match cfg
        .raw
        .general
        .editor
        .clone()
        .filter(|s| !s.trim().is_empty())
    {
        Some(e) => Sourced::new(Some(e), SettingSource::ConfigToml),
        None => Sourced::new(None, SettingSource::Default),
    };

    let confirm_quit = match cfg.raw.general.confirm_quit {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(false, SettingSource::Default),
    };

    let sort = match cfg.sort {
        Some(s) => Sourced::new(s, SettingSource::ConfigToml),
        None => Sourced::new(SortOrderConfig::Alias, SettingSource::Default),
    };

    let group_by = match cfg.group_by {
        Some(g) => Sourced::new(g, SettingSource::ConfigToml),
        None => Sourced::new(HostGroupBy::default(), SettingSource::Default),
    };

    let hide_git = if let Some(b) = cfg.raw.hosts.hide_git {
        Sourced::new(b, SettingSource::ConfigToml)
    } else if state_presence.hide_git_hosts {
        Sourced::new(state.hide_git_hosts, SettingSource::StateJson)
    } else {
        Sourced::new(false, SettingSource::Default)
    };

    let show_inspector = match cfg.raw.hosts.show_inspector {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let auto_ping = match cfg.raw.hosts.auto_ping {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(false, SettingSource::Default),
    };

    let host_key_policy = if let Some(p) = cli.host_key {
        Sourced::new(p, SettingSource::Cli)
    } else if let Some(p) = cfg.host_key_policy {
        Sourced::new(p, SettingSource::ConfigToml)
    } else if let Some(p) = state.host_key_policy {
        Sourced::new(p, SettingSource::StateJson)
    } else {
        Sourced::new(HostKeyPolicy::default(), SettingSource::Default)
    };

    let route = if let Some(r) = cli.route {
        Sourced::new(r, SettingSource::Cli)
    } else if let Some(r) = cfg.route {
        Sourced::new(r, SettingSource::ConfigToml)
    } else if state_presence.route_policy {
        Sourced::new(state.route_policy, SettingSource::StateJson)
    } else {
        Sourced::new(RoutePolicy::default(), SettingSource::Default)
    };

    let return_to_tui = match cfg.raw.ssh.return_to_tui {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let default_session = match cfg.raw.ssh.default_session.clone() {
        Some(s) => Sourced::new(s.trim().to_string(), SettingSource::ConfigToml),
        None => Sourced::new("main".to_string(), SettingSource::Default),
    };

    let tailscale_enabled = match cfg.raw.tailscale.enabled {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let tailscale_show_offline = match cfg.raw.tailscale.show_offline {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let sftp_show_hidden = match cfg.raw.sftp.show_hidden {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(false, SettingSource::Default),
    };

    let sftp_local_dual_pane = match cfg.raw.sftp.local_dual_pane {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(false, SettingSource::Default),
    };

    let sftp_preserve_permissions = match cfg.raw.sftp.preserve_permissions {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let sftp_preserve_timestamps = match cfg.raw.sftp.preserve_timestamps {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let sftp_confirm_overwrite = match cfg.raw.sftp.confirm_overwrite {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let sftp_default_local_dir = match cfg
        .raw
        .sftp
        .default_local_dir
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        Some(p) => Sourced::new(
            Some(crate::config::expand_tilde(p.trim())),
            SettingSource::ConfigToml,
        ),
        None => Sourced::new(None, SettingSource::Default),
    };

    let sftp_interactive_auth = match cfg.raw.sftp.interactive_auth {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let sftp_control_persist_seconds = match cfg.raw.sftp.control_persist_seconds {
        Some(n) => Sourced::new(n, SettingSource::ConfigToml),
        None => Sourced::new(300, SettingSource::Default),
    };

    let prod_guard = match cfg.raw.security.prod_guard {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let protected_tags = match cfg.raw.security.protected_tags.clone() {
        Some(tags) => Sourced::new(tags, SettingSource::ConfigToml),
        None => Sourced::new(
            vec![
                "prod".to_string(),
                "production".to_string(),
                "critical".to_string(),
            ],
            SettingSource::Default,
        ),
    };

    let history_enabled = match cfg.raw.history.enabled {
        Some(b) => Sourced::new(b, SettingSource::ConfigToml),
        None => Sourced::new(true, SettingSource::Default),
    };

    let history_max_entries = match cfg.raw.history.max_entries {
        Some(n) => Sourced::new(n, SettingSource::ConfigToml),
        None => Sourced::new(500, SettingSource::Default),
    };

    EffectiveSettings {
        config_path: cfg.path.clone(),
        config_exists: cfg.exists,
        theme,
        editor,
        confirm_quit,
        sort,
        group_by,
        hide_git,
        show_inspector,
        auto_ping,
        host_key_policy,
        route,
        default_session,
        return_to_tui,
        tailscale_enabled,
        tailscale_show_offline,
        sftp_show_hidden,
        sftp_local_dual_pane,
        sftp_preserve_permissions,
        sftp_preserve_timestamps,
        sftp_confirm_overwrite,
        sftp_default_local_dir,
        sftp_interactive_auth,
        sftp_control_persist_seconds,
        prod_guard,
        protected_tags,
        history_enabled,
        history_max_entries,
        keybindings: cfg.keybindings.clone(),
        raw_config: cfg.raw.clone(),
    }
}

fn value_error(path: &Path, raw: &str, key: &str, message: String) -> ConfigError {
    let leaf = key.rsplit('.').next().unwrap_or(key);
    let line = raw.lines().enumerate().find_map(|(idx, l)| {
        let trimmed = l.trim_start();
        if !trimmed.starts_with('#')
            && trimmed
                .strip_prefix(leaf)
                .is_some_and(|rest| rest.trim_start().starts_with('='))
        {
            Some(idx + 1)
        } else {
            None
        }
    });
    ConfigError {
        path: path.to_path_buf(),
        key: Some(key.to_string()),
        line,
        col: None,
        message,
    }
}

fn offset_to_line_col(text: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(text.len());
    let prefix = &text[..clamped];
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let col = prefix
        .rfind('\n')
        .map(|pos| clamped - pos)
        .unwrap_or(clamped + 1);
    (line, col)
}

fn parse_theme(raw: &str) -> Result<ThemeName, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "catppuccin" => Ok(ThemeName::Catppuccin),
        "tokyo-night" => Ok(ThemeName::TokyoNight),
        "gruvbox" => Ok(ThemeName::Gruvbox),
        "nord" => Ok(ThemeName::Nord),
        "dracula" => Ok(ThemeName::Dracula),
        "catppuccin-latte" | "light" => Ok(ThemeName::CatppuccinLatte),
        "ansi" | "terminal" => Ok(ThemeName::Ansi),
        _ => Err(format!(
            "invalid theme '{raw}' (expected: catppuccin, tokyo-night, gruvbox, nord, dracula, catppuccin-latte, ansi)"
        )),
    }
}

fn theme_config_name(theme: ThemeName) -> &'static str {
    match theme {
        ThemeName::Catppuccin => "catppuccin",
        ThemeName::TokyoNight => "tokyo-night",
        ThemeName::Gruvbox => "gruvbox",
        ThemeName::Nord => "nord",
        ThemeName::Dracula => "dracula",
        ThemeName::CatppuccinLatte => "catppuccin-latte",
        ThemeName::Ansi => "ansi",
    }
}

fn parse_host_key_policy(raw: &str) -> Result<HostKeyPolicy, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "inherit" => Ok(HostKeyPolicy::Inherit),
        "accept-new" => Ok(HostKeyPolicy::AcceptNew),
        "ask" => Ok(HostKeyPolicy::Ask),
        _ => Err(format!(
            "invalid host_key_policy '{raw}' (expected: inherit, accept-new, ask)"
        )),
    }
}

fn parse_route_policy(raw: &str) -> Result<RoutePolicy, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "lan-first" => Ok(RoutePolicy::AutoLanFirst),
        "ts-first" => Ok(RoutePolicy::AutoTsFirst),
        "config" => Ok(RoutePolicy::ForceConfig),
        "tailscale" => Ok(RoutePolicy::ForceTailscale),
        _ => Err(format!(
            "invalid route '{raw}' (expected: lan-first, ts-first, config, tailscale)"
        )),
    }
}

fn route_config_name(route: RoutePolicy) -> &'static str {
    match route {
        RoutePolicy::AutoLanFirst => "lan-first",
        RoutePolicy::AutoTsFirst => "ts-first",
        RoutePolicy::ForceConfig => "config",
        RoutePolicy::ForceTailscale => "tailscale",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spec_example_and_resolves_precedence() {
        let sample = r#"
[general]
theme = "tokyo-night"
editor = "nvim"
language = "en"
confirm_quit = false

[hosts]
sort = "recent"
group_by = "hostname"
hide_git = true
show_inspector = true
auto_ping = false

[ssh]
host_key_policy = "ask"
route = "lan-first"
default_session = "main"
return_to_tui = true

[tailscale]
enabled = true
show_offline = false

[sftp]
show_hidden = false
confirm_overwrite = false
default_local_dir = "~/Downloads"
interactive_auth = true
control_persist_seconds = 300

[security]
prod_guard = true
protected_tags = ["prod", "production", "critical"]

[history]
enabled = true
max_entries = 500

[keybindings.global]
command_palette = "ctrl+p"
history = "ctrl+r"
help = "?"
quit = "q"

[keybindings.hosts]
connect = "enter"
sftp = "f"
inspector = "I"
attach = "A"

[keybindings.sftp]
bookmarks = "b"
add_bookmark = "ctrl+b"
preview = "v"
"#;
        let path = Path::new("/tmp/test-config.toml");
        let validated = parse_and_validate_str(path, sample).unwrap();

        let state = LocalState {
            theme: ThemeName::Gruvbox,
            route_policy: RoutePolicy::AutoTsFirst,
            ..Default::default()
        };
        let presence = StatePresence {
            theme: true,
            route_policy: true,
            ..Default::default()
        };

        // Without CLI override: TOML beats state.json
        let eff = resolve_effective(
            &validated,
            &state,
            &presence,
            &CliOverrides {
                theme: None,
                route: None,
                host_key: None,
            },
        );
        assert_eq!(eff.theme.value, ThemeName::TokyoNight);
        assert_eq!(eff.theme.source, SettingSource::ConfigToml);
        assert_eq!(eff.host_key_policy.value, HostKeyPolicy::Ask);
        assert_eq!(eff.sort.value, SortOrderConfig::Recent);
        assert_eq!(eff.group_by.value, HostGroupBy::Hostname);
        assert_eq!(eff.group_by.source, SettingSource::ConfigToml);
        // Protected host MUST still require overwrite confirmation even when confirm_overwrite = false
        assert!(!eff.must_confirm_overwrite(false));
        assert!(eff.must_confirm_overwrite(true));

        // With CLI override: CLI beats TOML
        let eff_cli = resolve_effective(
            &validated,
            &state,
            &presence,
            &CliOverrides {
                theme: Some(ThemeName::Nord),
                route: Some(RoutePolicy::ForceTailscale),
                host_key: Some(HostKeyPolicy::AcceptNew),
            },
        );
        assert_eq!(eff_cli.theme.value, ThemeName::Nord);
        assert_eq!(eff_cli.theme.source, SettingSource::Cli);
        assert_eq!(eff_cli.route.value, RoutePolicy::ForceTailscale);
        assert_eq!(eff_cli.host_key_policy.value, HostKeyPolicy::AcceptNew);
    }

    #[test]
    fn reports_path_line_and_key_for_invalid_toml_or_values_or_key_collisions() {
        let path = Path::new("/etc/ethyr/config.toml");

        // Syntax error includes line/col
        let syn_err = parse_and_validate_str(path, "[general]\ntheme = \n").unwrap_err();
        assert_eq!(syn_err[0].path, path);
        assert!(syn_err[0].line.is_some());

        // Unknown value includes key & line
        let val_err = parse_and_validate_str(
            path,
            "[general]\ntheme = \"neon\"\nlanguage = \"fr\"\n[hosts]\ngroup_by = \"bogus\"\n",
        )
        .unwrap_err();
        assert_eq!(val_err.len(), 3);
        assert_eq!(val_err[0].key.as_deref(), Some("general.theme"));
        assert_eq!(val_err[0].line, Some(2));
        assert_eq!(val_err[1].key.as_deref(), Some("general.language"));
        assert_eq!(val_err[1].line, Some(3));
        assert_eq!(val_err[2].key.as_deref(), Some("hosts.group_by"));
        assert_eq!(val_err[2].line, Some(5));

        // Keybinding collision caught offline
        let col_err =
            parse_and_validate_str(path, "[keybindings.hosts]\nconnect = \"f\"\nsftp = \"f\"\n")
                .unwrap_err();
        assert!(col_err[0].message.contains("collision"));
    }

    #[test]
    fn init_config_creates_template_without_overwriting() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.toml");
        init_config_file(&cfg).unwrap();
        assert!(cfg.exists());
        // Valid template parses cleanly
        let validated = load_and_validate(&cfg).unwrap();
        assert!(validated.exists);
        // Second call refuses to overwrite
        assert!(init_config_file(&cfg).is_err());
    }
}
