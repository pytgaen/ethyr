pub mod bookmarks;
pub mod history;
pub mod parser;
pub mod settings;
pub mod state;
pub mod store;
pub mod writer;

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ForwardKind {
    Local,
    Remote,
    Dynamic,
}

impl ForwardKind {
    pub fn ssh_directive(self) -> &'static str {
        match self {
            Self::Local => "LocalForward",
            Self::Remote => "RemoteForward",
            Self::Dynamic => "DynamicForward",
        }
    }

    pub fn ssh_flag(self) -> &'static str {
        match self {
            Self::Local => "-L",
            Self::Remote => "-R",
            Self::Dynamic => "-D",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Local => "Local (-L)",
            Self::Remote => "Remote (-R)",
            Self::Dynamic => "SOCKS (-D)",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Local => "L",
            Self::Remote => "R",
            Self::Dynamic => "D",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ForwardRule {
    pub kind: ForwardKind,
    /// OpenSSH directive value, e.g. `"8080 127.0.0.1:80"` or `"1080"`.
    pub spec: String,
}

impl ForwardRule {
    pub fn new(kind: ForwardKind, spec: impl Into<String>) -> Self {
        Self {
            kind,
            spec: spec.into().trim().to_string(),
        }
    }

    /// Convert an OpenSSH config directive value like `"127.0.0.1:8080 10.0.0.5:80"`
    /// into the CLI argument format expected by `ssh -L/-R/-D` (`"127.0.0.1:8080:10.0.0.5:80"`).
    pub fn to_ssh_cli_arg(&self) -> String {
        let parts: Vec<&str> = self.spec.split_whitespace().collect();
        match self.kind {
            ForwardKind::Dynamic => parts.first().copied().unwrap_or("").to_string(),
            ForwardKind::Local | ForwardKind::Remote => {
                if parts.len() >= 2 {
                    format!("{}:{}", parts[0], parts[1])
                } else {
                    self.spec.clone()
                }
            }
        }
    }

    /// Normalize user input (either `"8080:localhost:80"` or `"8080 localhost:80"`)
    /// into OpenSSH config directive format (`"8080 localhost:80"`).
    pub fn from_user_input(kind: ForwardKind, raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Forward specification cannot be empty".to_string());
        }
        match kind {
            ForwardKind::Dynamic => Ok(Self::new(kind, trimmed)),
            ForwardKind::Local | ForwardKind::Remote => {
                if trimmed.contains(char::is_whitespace) {
                    let parts: Vec<&str> = trimmed.split_whitespace().collect();
                    if parts.len() != 2 {
                        return Err(
                            "Expected '<bind_port> <dest_host:dest_port>' or '<bind>:<dest_host>:<dest_port>'"
                                .to_string(),
                        );
                    }
                    return Ok(Self::new(kind, format!("{} {}", parts[0], parts[1])));
                }
                // Parse colon-separated CLI format:
                // 8080:localhost:80 -> "8080 localhost:80"
                // 127.0.0.1:8080:localhost:80 -> "127.0.0.1:8080 localhost:80"
                let parts: Vec<&str> = trimmed.split(':').collect();
                match parts.len() {
                    3 => Ok(Self::new(
                        kind,
                        format!("{} {}:{}", parts[0], parts[1], parts[2]),
                    )),
                    4 => Ok(Self::new(
                        kind,
                        format!("{}:{} {}:{}", parts[0], parts[1], parts[2], parts[3]),
                    )),
                    _ => Err(
                        "Expected 'local_port:remote_host:remote_port' or 'bind:port:remote_host:remote_port'"
                            .to_string(),
                    ),
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleInfo {
    pub online: bool,
    pub os: String,
    pub tailscale_ip: Option<String>,
    pub dns_name: String,
    pub tailscale_ssh: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostSource {
    SshConfig,
    SshConfigInclude,
    Tailscale,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum HostGroupBy {
    #[default]
    Logical,
    Hostname,
    Auto,
    None,
}

impl HostGroupBy {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "logical" => Ok(Self::Logical),
            "hostname" => Ok(Self::Hostname),
            "auto" => Ok(Self::Auto),
            "none" => Ok(Self::None),
            _ => Err(format!(
                "invalid value '{raw}' (expected one of: logical, hostname, auto, none)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Logical => "logical",
            Self::Hostname => "hostname",
            Self::Auto => "auto",
            Self::None => "none",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::Logical => "Logical",
            Self::Hostname => "Host",
            Self::Auto => "Auto",
            Self::None => "Flat",
        }
    }

    pub fn status_label(self) -> &'static str {
        match self {
            Self::Logical => "grouped by logical name",
            Self::Hostname => "grouped by HostName",
            Self::Auto => "grouped by logical name & HostName",
            Self::None => "flat list",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Logical => Self::Hostname,
            Self::Hostname => Self::Auto,
            Self::Auto => Self::None,
            Self::None => Self::Logical,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostGroupKind {
    Logical,
    Hostname,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostGroup {
    pub kind: HostGroupKind,
    pub key: String,
    pub label: String,
}

/// Collect lowercased logical names that appear with an explicit `<name>--<suffix>` alias.
///
/// Used in `HostGroupBy::Auto` so a bare alias like `truc-bidule` unifies with
/// `truc-bidule--root` instead of falling back to `HostName`.
pub fn active_logical_groups<'a>(hosts: impl IntoIterator<Item = &'a SshHost>) -> HashSet<String> {
    hosts
        .into_iter()
        .filter_map(|h| h.alias_group().map(str::to_ascii_lowercase))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshHost {
    pub alias: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    /// Temporary session-only user override (set via TUI `u` or CLI `user@query` / `-l`).
    pub session_user: Option<String>,
    pub port: Option<u16>,
    pub identity_file: Option<String>,
    pub proxy_jump: Option<String>,
    pub forwards: Vec<ForwardRule>,
    pub tags: Vec<String>,
    pub landing_dir: Option<String>,
    pub note: Option<String>,
    pub pinned: bool,
    pub extra_options: Vec<(String, String)>,
    pub source: HostSource,
    pub tailscale: Option<TailscaleInfo>,
    pub source_file: PathBuf,
    pub is_included: bool,
    pub line_start: usize,
    pub line_end: usize,
}

impl SshHost {
    pub fn effective_user(&self) -> Option<&str> {
        self.session_user.as_deref().or(self.user.as_deref())
    }

    /// True for Git forge SSH entries (e.g. `User git` for github.com / gitlab.com).
    pub fn is_git_host(&self) -> bool {
        self.effective_user()
            .is_some_and(|u| u.eq_ignore_ascii_case("git"))
    }

    /// True if this host block defines an OpenSSH `RemoteCommand` directive.
    pub fn has_remote_command(&self) -> bool {
        self.extra_options
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("remotecommand"))
    }

    /// Destination argument passed to `ssh` / `ssh -s sftp` / `ssh-copy-id` / `rsync`.
    ///
    /// - Config-backed hosts use their `Host` alias so OpenSSH applies all config directives.
    /// - Discovered Tailscale peers use their MagicDNS name (or Tailscale IPv4) directly.
    /// - When a session user override is active (or a Tailscale peer has a user), prefixes `user@`.
    pub fn ssh_target(&self) -> String {
        let base = match self.source {
            HostSource::SshConfig | HostSource::SshConfigInclude => self.alias.as_str(),
            HostSource::Tailscale => self.hostname.as_deref().unwrap_or(self.alias.as_str()),
        };
        if let Some(u) = self.session_user.as_deref().filter(|s| !s.is_empty()) {
            format!("{u}@{base}")
        } else if self.source == HostSource::Tailscale
            && let Some(u) = self.user.as_deref().filter(|s| !s.is_empty())
        {
            format!("{u}@{base}")
        } else {
            base.to_string()
        }
    }

    pub fn is_tailscale_discovered(&self) -> bool {
        self.source == HostSource::Tailscale
    }

    pub fn display_address(&self) -> String {
        let host = self.hostname.as_deref().unwrap_or(&self.alias);
        let user_prefix = self
            .effective_user()
            .map(|u| format!("{u}@"))
            .unwrap_or_default();
        let port_suffix = self
            .port
            .filter(|&p| p != 22)
            .map(|p| format!(":{p}"))
            .unwrap_or_default();
        format!("{user_prefix}{host}{port_suffix}")
    }

    pub fn effective_host(&self) -> &str {
        self.hostname.as_deref().unwrap_or(&self.alias)
    }

    /// If the alias follows the `<logical>--<suffix>` convention (e.g. `git--devops`,
    /// `truc-bidule--root`), returns the logical name prefix before `--`.
    pub fn alias_group(&self) -> Option<&str> {
        let (group, profile) = self.alias.split_once("--")?;
        if !group.is_empty() && !profile.is_empty() {
            Some(group)
        } else {
            None
        }
    }

    /// If the alias follows the `<logical>--<suffix>` convention, returns the profile suffix after `--`.
    pub fn alias_profile(&self) -> Option<&str> {
        let (group, profile) = self.alias.split_once("--")?;
        if !group.is_empty() && !profile.is_empty() {
            Some(profile)
        } else {
            None
        }
    }

    /// Logical host name: the prefix before `--` when using `<logical>--<suffix>`,
    /// or the full alias otherwise.
    ///
    /// Thus `truc-bidule` and `truc-bidule--suffix` share the logical name `truc-bidule`.
    pub fn logical_name(&self) -> &str {
        self.alias_group().unwrap_or(self.alias.as_str())
    }

    /// Canonical key based on Tailscale node identity or normalized `HostName`.
    pub fn hostname_group_key(&self) -> String {
        if let Some(ts) = &self.tailscale {
            if let Some(ip) = &ts.tailscale_ip {
                return format!("ts:{ip}");
            }
            if !ts.dns_name.is_empty() {
                return format!("ts:{}", ts.dns_name.to_ascii_lowercase());
            }
        }
        format!(
            "host:{}",
            self.effective_host()
                .trim_end_matches('.')
                .to_ascii_lowercase()
        )
    }

    /// Human-readable label for a Tailscale / `HostName` group header.
    pub fn hostname_group_label(&self) -> String {
        if let Some(ts) = &self.tailscale {
            match (ts.dns_name.is_empty(), &ts.tailscale_ip) {
                (false, Some(ip)) => format!("{} ({ip})", ts.dns_name),
                (false, None) => ts.dns_name.clone(),
                (true, Some(ip)) => ip.clone(),
                (true, None) => self.effective_host().trim_end_matches('.').to_string(),
            }
        } else {
            self.effective_host().trim_end_matches('.').to_string()
        }
    }

    /// Resolve the grouping key and label for this host under `mode`.
    ///
    /// `active_logical` should be built via [`active_logical_groups`] when `mode == HostGroupBy::Auto`.
    pub fn resolve_group(
        &self,
        mode: HostGroupBy,
        active_logical: &HashSet<String>,
    ) -> Option<HostGroup> {
        match mode {
            HostGroupBy::None => None,
            HostGroupBy::Logical => {
                let logical = self.logical_name();
                Some(HostGroup {
                    kind: HostGroupKind::Logical,
                    key: format!("logical:{}", logical.to_ascii_lowercase()),
                    label: logical.to_string(),
                })
            }
            HostGroupBy::Hostname => Some(HostGroup {
                kind: HostGroupKind::Hostname,
                key: self.hostname_group_key(),
                label: self.hostname_group_label(),
            }),
            HostGroupBy::Auto => {
                let logical = self.logical_name();
                let logical_lower = logical.to_ascii_lowercase();
                if self.alias_group().is_some() || active_logical.contains(&logical_lower) {
                    Some(HostGroup {
                        kind: HostGroupKind::Logical,
                        key: format!("logical:{logical_lower}"),
                        label: logical.to_string(),
                    })
                } else {
                    Some(HostGroup {
                        kind: HostGroupKind::Hostname,
                        key: self.hostname_group_key(),
                        label: self.hostname_group_label(),
                    })
                }
            }
        }
    }

    pub fn effective_port(&self) -> u16 {
        self.port.unwrap_or(22)
    }

    pub fn to_draft(&self) -> HostDraft {
        HostDraft {
            alias: self.alias.clone(),
            hostname: self.hostname.clone().unwrap_or_default(),
            user: self.effective_user().unwrap_or("").to_string(),
            port: self.port.map(|p| p.to_string()).unwrap_or_default(),
            identity_file: self.identity_file.clone().unwrap_or_default(),
            proxy_jump: self.proxy_jump.clone().unwrap_or_default(),
            tags: self.tags.join(", "),
            landing_dir: self.landing_dir.clone().unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostDraft {
    pub alias: String,
    pub hostname: String,
    pub user: String,
    pub port: String,
    pub identity_file: String,
    pub proxy_jump: String,
    pub tags: String,
    pub landing_dir: String,
}

impl HostDraft {
    pub fn parsed_landing_dir(&self) -> Result<Option<String>, String> {
        let trimmed = self.landing_dir.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        validate_landing_dir(trimmed).map(|s| Some(s.to_string()))
    }
    pub fn parsed_tags(&self) -> Vec<String> {
        self.tags
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(ToString::to_string)
            .collect()
    }

    pub fn parsed_port(&self) -> Result<Option<u16>, String> {
        let trimmed = self.port.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let port = trimmed
            .parse::<u16>()
            .map_err(|_| format!("Invalid port: '{trimmed}'"))?;
        if port == 0 {
            return Err("Invalid port: '0' (must be between 1 and 65535)".to_string());
        }
        Ok(Some(port))
    }

    pub fn validate(&self) -> Result<(), String> {
        let alias = self.alias.trim();
        if alias.is_empty() {
            return Err("Alias is required".to_string());
        }
        if alias.starts_with('-') {
            return Err("Alias cannot start with '-'".to_string());
        }
        if alias.contains(char::is_whitespace) {
            return Err("Alias cannot contain whitespace".to_string());
        }
        if alias.contains('*') || alias.contains('?') {
            return Err(
                "Wildcard patterns are not supported for individual host entries".to_string(),
            );
        }
        for (label, value) in [
            ("Alias", self.alias.as_str()),
            ("HostName", self.hostname.as_str()),
            ("User", self.user.as_str()),
            ("IdentityFile", self.identity_file.as_str()),
            ("ProxyJump", self.proxy_jump.as_str()),
            ("Tags", self.tags.as_str()),
            ("Landing Dir", self.landing_dir.as_str()),
        ] {
            if value.contains(['\n', '\r', '\0']) {
                return Err(format!("{label} cannot contain control characters"));
            }
        }
        if self.hostname.trim().starts_with('-') {
            return Err("HostName cannot start with '-'".to_string());
        }
        if self.user.trim().starts_with('-') {
            return Err("User cannot start with '-'".to_string());
        }
        self.parsed_port()?;
        self.parsed_landing_dir()?;
        Ok(())
    }
}

/// Validate a `# dir:` landing directory (absolute path, `~`, or `~/...`).
pub fn validate_landing_dir(raw: &str) -> Result<&str, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Landing directory cannot be empty".to_string());
    }
    if trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with('/') {
        if trimmed.contains('\n') || trimmed.contains('\r') || trimmed.contains('\0') {
            return Err("Landing directory cannot contain control characters".to_string());
        }
        Ok(trimmed)
    } else {
        Err(format!(
            "Invalid landing directory '{trimmed}' (expected absolute path `/...`, `~`, or `~/...`)"
        ))
    }
}

pub fn default_ssh_config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".ssh")
        .join("config")
}

pub fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/") {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    } else if path == "~"
        && let Some(home) = dirs::home_dir()
    {
        return home;
    }
    PathBuf::from(path)
}

pub fn load_hosts(config_path: &Path) -> anyhow::Result<Vec<SshHost>> {
    parser::parse_config_file(config_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_rule_parses_cli_and_config_formats() {
        let r1 = ForwardRule::from_user_input(ForwardKind::Local, "8080:127.0.0.1:80").unwrap();
        assert_eq!(r1.spec, "8080 127.0.0.1:80");
        assert_eq!(r1.to_ssh_cli_arg(), "8080:127.0.0.1:80");

        let r2 = ForwardRule::from_user_input(ForwardKind::Local, "127.0.0.1:8080:10.0.0.5:5432")
            .unwrap();
        assert_eq!(r2.spec, "127.0.0.1:8080 10.0.0.5:5432");
        assert_eq!(r2.to_ssh_cli_arg(), "127.0.0.1:8080:10.0.0.5:5432");

        let r3 = ForwardRule::from_user_input(ForwardKind::Dynamic, "1080").unwrap();
        assert_eq!(r3.to_ssh_cli_arg(), "1080");
    }

    #[test]
    fn host_draft_validates_alias_and_port() {
        let mut draft = HostDraft::default();
        assert!(draft.validate().is_err());

        draft.alias = "bad alias".into();
        assert!(draft.validate().is_err());

        draft.alias = "prod-1".into();
        draft.port = "not-a-port".into();
        assert!(draft.validate().is_err());

        draft.port = "0".into();
        assert!(draft.validate().is_err());

        draft.port = "2222".into();
        assert!(draft.validate().is_ok());

        // Reject option-like leading '-' and directive-injecting newlines.
        let mut evil = draft.clone();
        evil.alias = "-oProxyCommand=id".into();
        assert!(evil.validate().is_err());

        let mut nl_host = draft.clone();
        nl_host.hostname = "10.0.0.1\nProxyCommand id".into();
        assert!(nl_host.validate().is_err());

        let mut nl_user = draft.clone();
        nl_user.user = "deploy\r\nLocalCommand id".into();
        assert!(nl_user.validate().is_err());

        let mut dash_user = draft.clone();
        dash_user.user = "-oProxyCommand=id".into();
        assert!(dash_user.validate().is_err());

        let mut nl_tags = draft.clone();
        nl_tags.tags = "prod\nHost *".into();
        assert!(nl_tags.validate().is_err());
    }

    #[test]
    fn host_grouping_modes_resolve_logical_hostname_auto_and_none() {
        let mk = |alias: &str, hostname: &str| SshHost {
            alias: alias.into(),
            hostname: Some(hostname.into()),
            user: Some("git".into()),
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
        };

        let bare = mk("truc-bidule", "192.168.1.3");
        let suffixed = mk("truc-bidule--root", "10.0.0.9");
        let git_a = mk("git--devops", "gitlab.com");
        let git_b = mk("git--work", "github.com");
        let same_ip = mk("other-box", "192.168.1.3");
        let empty = HashSet::new();
        let active = active_logical_groups([&bare, &suffixed, &git_a, &git_b, &same_ip]);

        // Logical name extraction: prefix before `--` or full alias.
        assert_eq!(bare.alias_group(), None);
        assert_eq!(bare.logical_name(), "truc-bidule");
        assert_eq!(suffixed.alias_group(), Some("truc-bidule"));
        assert_eq!(suffixed.logical_name(), "truc-bidule");

        // Logical mode: bare + suffixed unify, same-IP different-name stays separate.
        let g_bare = bare.resolve_group(HostGroupBy::Logical, &empty).unwrap();
        let g_suf = suffixed
            .resolve_group(HostGroupBy::Logical, &empty)
            .unwrap();
        let g_other = same_ip.resolve_group(HostGroupBy::Logical, &empty).unwrap();
        assert_eq!(g_bare.kind, HostGroupKind::Logical);
        assert_eq!(g_bare.key, g_suf.key);
        assert_eq!(g_bare.label, "truc-bidule");
        assert_ne!(g_bare.key, g_other.key);

        // Hostname mode: ignores `--`, groups strictly by HostName / Tailscale.
        let h_bare = bare.resolve_group(HostGroupBy::Hostname, &empty).unwrap();
        let h_suf = suffixed
            .resolve_group(HostGroupBy::Hostname, &empty)
            .unwrap();
        let h_other = same_ip
            .resolve_group(HostGroupBy::Hostname, &empty)
            .unwrap();
        let h_git_a = git_a.resolve_group(HostGroupBy::Hostname, &empty).unwrap();
        let h_git_b = git_b.resolve_group(HostGroupBy::Hostname, &empty).unwrap();
        assert_eq!(h_bare.kind, HostGroupKind::Hostname);
        assert_eq!(h_bare.key, h_other.key);
        assert_ne!(h_bare.key, h_suf.key);
        assert_ne!(h_git_a.key, h_git_b.key);

        // Auto mode: active `--` logical groups unify with bare alias; others fall back to HostName.
        let a_bare = bare.resolve_group(HostGroupBy::Auto, &active).unwrap();
        let a_suf = suffixed.resolve_group(HostGroupBy::Auto, &active).unwrap();
        let a_other = same_ip.resolve_group(HostGroupBy::Auto, &active).unwrap();
        assert_eq!(a_bare.kind, HostGroupKind::Logical);
        assert_eq!(a_bare.key, a_suf.key);
        assert_eq!(a_other.kind, HostGroupKind::Hostname);
        assert_eq!(a_other.label, "192.168.1.3");

        // None mode: no grouping.
        assert!(bare.resolve_group(HostGroupBy::None, &active).is_none());
    }
}
