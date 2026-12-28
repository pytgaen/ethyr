use std::fmt;
use std::time::Duration;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;

use crate::config::{HostSource, SshHost};

const LAN_PROBE_TIMEOUT_MS: u64 = 550;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ValueEnum)]
pub enum RoutePolicy {
    /// Try ~/.ssh/config (LAN) first, automatically fall back to Tailscale if unreachable.
    #[default]
    #[value(name = "lan-first", alias = "auto")]
    AutoLanFirst,
    /// Prefer Tailscale when the peer is online, fall back to ~/.ssh/config otherwise.
    #[value(name = "ts-first")]
    AutoTsFirst,
    /// Always use the ~/.ssh/config route.
    #[value(name = "config", alias = "lan")]
    ForceConfig,
    /// Always use the Tailscale route (when available on this host).
    #[value(name = "tailscale", alias = "ts")]
    ForceTailscale,
}

impl RoutePolicy {
    pub fn next(self) -> Self {
        match self {
            Self::AutoLanFirst => Self::AutoTsFirst,
            Self::AutoTsFirst => Self::ForceConfig,
            Self::ForceConfig => Self::ForceTailscale,
            Self::ForceTailscale => Self::AutoLanFirst,
        }
    }

    pub fn next_optional(current: Option<Self>) -> Option<Self> {
        match current {
            None => Some(Self::AutoLanFirst),
            Some(Self::AutoLanFirst) => Some(Self::AutoTsFirst),
            Some(Self::AutoTsFirst) => Some(Self::ForceConfig),
            Some(Self::ForceConfig) => Some(Self::ForceTailscale),
            Some(Self::ForceTailscale) => None,
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::AutoLanFirst => "LAN→TS",
            Self::AutoTsFirst => "TS→LAN",
            Self::ForceConfig => "Config",
            Self::ForceTailscale => "Tailscale",
        }
    }

    pub fn long_label(self) -> &'static str {
        match self {
            Self::AutoLanFirst => "Auto (LAN → Tailscale)",
            Self::AutoTsFirst => "Auto (Tailscale → LAN)",
            Self::ForceConfig => "Forced: Config / LAN",
            Self::ForceTailscale => "Forced: Tailscale",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteKind {
    Config,
    TailscaleFallback,
}

impl RouteKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Config => "Config / LAN",
            Self::TailscaleFallback => "Tailscale",
        }
    }
}

/// Resolved OpenSSH destination plus optional `-o HostName=<override>` / `-o Port=<override>`
/// used when routing a `~/.ssh/config` host over Tailscale so `User`, `IdentityFile`,
/// `IdentitiesOnly`, etc. from the `Host <alias>` block remain in effect.
///
/// When the target node advertises Tailscale SSH (`tailscale_ssh == true`), `port_override`
/// is set to `Some(22)` because `tailscaled` intercepts Tailscale SSH exclusively on port 22,
/// even if the LAN `Host` block specifies a custom `Port` (e.g. `Port 1022`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SshTarget {
    /// OpenSSH destination argument (`alias`, `user@alias`, or Tailscale DNS/IP for Tailscale-only peers).
    pub dest: String,
    /// Optional `-o HostName=<dest>` override when routing a config-backed host via Tailscale.
    pub hostname_override: Option<String>,
    /// Optional `-o Port=<port>` override (e.g. `Some(22)` for Tailscale SSH when LAN uses another port).
    pub port_override: Option<u16>,
}

impl SshTarget {
    pub fn new(dest: impl Into<String>) -> Self {
        Self {
            dest: dest.into(),
            hostname_override: None,
            port_override: None,
        }
    }

    pub fn with_hostname_and_port(
        dest: impl Into<String>,
        hostname: impl Into<String>,
        port_override: Option<u16>,
    ) -> Self {
        let host = hostname.into();
        let valid = !host.is_empty()
            && !host.starts_with('-')
            && !host.chars().any(|c| c.is_whitespace() || c.is_control());
        Self {
            dest: dest.into(),
            hostname_override: valid.then_some(host),
            port_override: port_override.filter(|&p| p > 0),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.dest.is_empty()
    }

    /// Returns `Some("HostName=<override>")` suitable for `ssh -o <arg>` when routing via Tailscale.
    pub fn hostname_option_arg(&self) -> Option<String> {
        let h = self.hostname_override.as_deref()?;
        if h.is_empty()
            || h.starts_with('-')
            || h.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        Some(format!("HostName={h}"))
    }

    /// Returns all `-o <arg>` option strings (`HostName=...`, `Port=...`) for OpenSSH.
    pub fn ssh_option_args(&self) -> Vec<String> {
        let mut opts = Vec::new();
        if let Some(host_opt) = self.hostname_option_arg() {
            opts.push(host_opt);
        }
        if let Some(port) = self.port_override.filter(|&p| p > 0) {
            opts.push(format!("Port={port}"));
        }
        opts
    }

    /// Apply `-o HostName=<override>` / `-o Port=<override>` to a blocking `std::process::Command`.
    pub fn apply_std_option(&self, cmd: &mut std::process::Command) {
        for opt in self.ssh_option_args() {
            cmd.arg("-o").arg(opt);
        }
    }

    /// Apply `-o HostName=<override>` / `-o Port=<override>` to an async `tokio::process::Command`.
    pub fn apply_tokio_option(&self, cmd: &mut tokio::process::Command) {
        for opt in self.ssh_option_args() {
            cmd.arg("-o").arg(opt);
        }
    }

    /// Unique key for ControlMaster socket reuse (distinct between LAN and Tailscale routes).
    pub fn cache_key(&self) -> String {
        match (&self.hostname_override, self.port_override) {
            (Some(h), Some(p)) => format!("{}|hostname={h}|port={p}", self.dest),
            (Some(h), None) => format!("{}|hostname={h}", self.dest),
            (None, Some(p)) => format!("{}|port={p}", self.dest),
            (None, None) => self.dest.clone(),
        }
    }

    /// Human-readable target label for status lines and JSON reports.
    pub fn display_target(&self) -> String {
        match (&self.hostname_override, self.port_override) {
            (Some(h), Some(p)) if p != 22 => format!("{} ({h}:{p})", self.dest),
            (Some(h), _) => format!("{} ({h})", self.dest),
            (None, _) => self.dest.clone(),
        }
    }

    /// Effective hostname/endpoint for host-key diagnostics (the override when present).
    pub fn effective_host_for_error(&self) -> &str {
        self.hostname_override
            .as_deref()
            .unwrap_or_else(|| crate::ssh::options::strip_user_prefix(&self.dest))
    }
}

impl fmt::Display for SshTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.display_target())
    }
}

impl From<String> for SshTarget {
    fn from(dest: String) -> Self {
        Self::new(dest)
    }
}

impl From<&str> for SshTarget {
    fn from(dest: &str) -> Self {
        Self::new(dest)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRoute {
    pub target: SshTarget,
    pub kind: RouteKind,
}

/// Returns `true` when `host` comes from `~/.ssh/config` with a non-Tailscale address
/// (e.g. `192.168.1.3:1022`) AND has a distinct Tailscale address attached.
pub fn has_distinct_tailscale_route(host: &SshHost) -> bool {
    if host.source == HostSource::Tailscale {
        return false;
    }
    let Some(ts) = &host.tailscale else {
        return false;
    };
    if ts.dns_name.is_empty() && ts.tailscale_ip.is_none() {
        return false;
    }
    let cfg_host = host.effective_host().trim_end_matches('.');
    if !ts.dns_name.is_empty() && cfg_host.eq_ignore_ascii_case(&ts.dns_name) {
        return false;
    }
    if ts.tailscale_ip.as_deref().is_some_and(|ip| ip == cfg_host) {
        return false;
    }
    true
}

/// Returns `true` when automatic fallback to Tailscale is currently possible
/// (distinct Tailscale route, no explicit `ProxyJump`, and Tailscale node is online).
pub fn has_tailscale_fallback(host: &SshHost) -> bool {
    if host.proxy_jump.is_some() || !has_distinct_tailscale_route(host) {
        return false;
    }
    host.tailscale.as_ref().is_some_and(|ts| ts.online)
}

/// Build the Tailscale SSH target for a config-backed host, preserving its OpenSSH alias
/// (and therefore `User`, `IdentityFile`, `IdentitiesOnly`, etc.) while overriding `HostName`.
///
/// When the peer has Tailscale SSH enabled (`ts.tailscale_ssh`), also overrides `Port=22`
/// because `tailscaled` intercepts Tailscale SSH exclusively on port 22 (otherwise a LAN
/// `Port 1022` directive in `~/.ssh/config` would bypass Tailscale SSH and hit regular `sshd`).
pub fn tailscale_fallback_target(host: &SshHost) -> Option<SshTarget> {
    let ts = host.tailscale.as_ref()?;
    let ts_dest = if !ts.dns_name.is_empty() {
        ts.dns_name.as_str()
    } else {
        ts.tailscale_ip.as_deref()?
    };
    let port_override = ts.tailscale_ssh.then_some(22);

    Some(SshTarget::with_hostname_and_port(
        host.ssh_target(),
        ts_dest,
        port_override,
    ))
}

/// Resolve the SSH route for `host` according to `policy`.
pub async fn resolve_route_with_policy(host: &SshHost, policy: RoutePolicy) -> ResolvedRoute {
    if !has_distinct_tailscale_route(host) {
        return ResolvedRoute {
            target: SshTarget::new(host.ssh_target()),
            kind: RouteKind::Config,
        };
    }

    match policy {
        RoutePolicy::ForceConfig => ResolvedRoute {
            target: SshTarget::new(host.ssh_target()),
            kind: RouteKind::Config,
        },
        RoutePolicy::ForceTailscale => {
            if let Some(ts_target) = tailscale_fallback_target(host) {
                ResolvedRoute {
                    target: ts_target,
                    kind: RouteKind::TailscaleFallback,
                }
            } else {
                ResolvedRoute {
                    target: SshTarget::new(host.ssh_target()),
                    kind: RouteKind::Config,
                }
            }
        }
        RoutePolicy::AutoTsFirst => {
            let ts_online = host.tailscale.as_ref().is_some_and(|ts| ts.online);
            if ts_online && let Some(ts_target) = tailscale_fallback_target(host) {
                ResolvedRoute {
                    target: ts_target,
                    kind: RouteKind::TailscaleFallback,
                }
            } else {
                ResolvedRoute {
                    target: SshTarget::new(host.ssh_target()),
                    kind: RouteKind::Config,
                }
            }
        }
        RoutePolicy::AutoLanFirst => {
            if !has_tailscale_fallback(host) {
                return ResolvedRoute {
                    target: SshTarget::new(host.ssh_target()),
                    kind: RouteKind::Config,
                };
            }

            let lan_reachable = matches!(
                timeout(
                    Duration::from_millis(LAN_PROBE_TIMEOUT_MS),
                    crate::ssh::connect_host_port(host.effective_host(), host.effective_port()),
                )
                .await,
                Ok(Ok(_))
            );

            if lan_reachable {
                ResolvedRoute {
                    target: SshTarget::new(host.ssh_target()),
                    kind: RouteKind::Config,
                }
            } else if let Some(ts_target) = tailscale_fallback_target(host) {
                ResolvedRoute {
                    target: ts_target,
                    kind: RouteKind::TailscaleFallback,
                }
            } else {
                ResolvedRoute {
                    target: SshTarget::new(host.ssh_target()),
                    kind: RouteKind::Config,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::config::TailscaleInfo;

    use super::*;

    fn mk_dual_route_host(online: bool, cfg_hostname: &str) -> SshHost {
        SshHost {
            alias: "lab1-server01".into(),
            hostname: Some(cfg_hostname.into()),
            user: Some("devops".into()),
            session_user: None,
            port: Some(1022),
            identity_file: None,
            proxy_jump: None,
            forwards: Vec::new(),
            tags: vec!["tailscale".into(), "ts-ssh".into()],
            landing_dir: None,
            note: None,
            pinned: false,
            extra_options: Vec::new(),
            source: HostSource::SshConfig,
            tailscale: Some(TailscaleInfo {
                online,
                os: "linux".into(),
                tailscale_ip: Some("100.64.0.5".into()),
                dns_name: "lab1-server01.my-tailnet.ts.net".into(),
                tailscale_ssh: true,
            }),
            source_file: PathBuf::from("/home/devops/.ssh/config"),
            is_included: false,
            line_start: 0,
            line_end: 4,
        }
    }

    #[test]
    fn detects_dual_route_and_builds_tailscale_target_with_user() {
        let host = mk_dual_route_host(true, "192.168.1.3");
        assert!(has_tailscale_fallback(&host));
        // Tailscale SSH enabled -> forces port 22 so LAN `Port 1022` does not bypass Tailscale SSH.
        assert_eq!(
            tailscale_fallback_target(&host),
            Some(SshTarget::with_hostname_and_port(
                "lab1-server01",
                "lab1-server01.my-tailnet.ts.net",
                Some(22),
            ))
        );

        // Plain Tailscale VPN without Tailscale SSH -> keeps configured port (no port override).
        let mut vpn_only = host.clone();
        vpn_only.tailscale.as_mut().unwrap().tailscale_ssh = false;
        assert_eq!(
            tailscale_fallback_target(&vpn_only),
            Some(SshTarget::with_hostname_and_port(
                "lab1-server01",
                "lab1-server01.my-tailnet.ts.net",
                None,
            ))
        );

        let mut with_override = host.clone();
        with_override.session_user = Some("root".into());
        assert_eq!(
            tailscale_fallback_target(&with_override),
            Some(SshTarget::with_hostname_and_port(
                "root@lab1-server01",
                "lab1-server01.my-tailnet.ts.net",
                Some(22),
            ))
        );

        let already_ts = mk_dual_route_host(true, "lab1-server01.my-tailnet.ts.net");
        assert!(!has_distinct_tailscale_route(&already_ts));

        let offline = mk_dual_route_host(false, "192.168.1.3");
        assert!(has_distinct_tailscale_route(&offline));
        assert!(!has_tailscale_fallback(&offline));
    }

    #[tokio::test]
    async fn resolves_policies_lan_first_ts_first_and_forced() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open_port = listener.local_addr().unwrap().port();

        let mut host = mk_dual_route_host(true, "127.0.0.1");
        host.port = Some(open_port);

        // LAN open + AutoLanFirst -> Config
        let r1 = resolve_route_with_policy(&host, RoutePolicy::AutoLanFirst).await;
        assert_eq!(r1.kind, RouteKind::Config);
        assert_eq!(r1.target, SshTarget::new("lab1-server01"));

        // LAN open + AutoTsFirst -> Tailscale immediately (preserving config alias + HostName/Port=22 override)
        let r2 = resolve_route_with_policy(&host, RoutePolicy::AutoTsFirst).await;
        assert_eq!(r2.kind, RouteKind::TailscaleFallback);
        assert_eq!(
            r2.target,
            SshTarget::with_hostname_and_port(
                "lab1-server01",
                "lab1-server01.my-tailnet.ts.net",
                Some(22),
            )
        );

        // LAN open + ForceTailscale -> Tailscale
        let r3 = resolve_route_with_policy(&host, RoutePolicy::ForceTailscale).await;
        assert_eq!(r3.kind, RouteKind::TailscaleFallback);

        // Tailscale offline + AutoTsFirst -> falls back to Config
        let offline = mk_dual_route_host(false, "127.0.0.1");
        let r4 = resolve_route_with_policy(&offline, RoutePolicy::AutoTsFirst).await;
        assert_eq!(r4.kind, RouteKind::Config);

        // Tailscale offline + ForceTailscale -> still forces Tailscale
        let r5 = resolve_route_with_policy(&offline, RoutePolicy::ForceTailscale).await;
        assert_eq!(r5.kind, RouteKind::TailscaleFallback);

        // Closed LAN + ForceConfig -> stays Config
        // (not the port of `listener`: once free, another test may take it.)
        host.port = Some(1);
        let r6 = resolve_route_with_policy(&host, RoutePolicy::ForceConfig).await;
        assert_eq!(r6.kind, RouteKind::Config);

        // Closed LAN + AutoLanFirst -> falls back to Tailscale
        let r7 = resolve_route_with_policy(&host, RoutePolicy::AutoLanFirst).await;
        assert_eq!(r7.kind, RouteKind::TailscaleFallback);
    }

    #[test]
    fn tailscale_fallback_preserves_port_identity_file_and_identities_only_via_ssh_g() {
        // Verify with real OpenSSH `ssh -G` when available on the host.
        if std::process::Command::new("ssh")
            .arg("-V")
            .output()
            .is_err()
        {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("ssh_config");
        std::fs::write(
            &cfg,
            "\
Host prod-box
    HostName 192.0.2.50
    User deploy
    Port 2207
    IdentityFile \"/tmp/special key/id_ed25519\"
    IdentitiesOnly yes
",
        )
        .unwrap();

        let target =
            SshTarget::with_hostname_and_port("prod-box", "prod-box.my-tailnet.ts.net", None);
        let mut cmd = std::process::Command::new("ssh");
        cmd.arg("-F").arg(&cfg);
        target.apply_std_option(&mut cmd);
        cmd.arg("-G").arg("--").arg(&target.dest);
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "ssh -G failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.lines()
                .any(|l| l == "hostname prod-box.my-tailnet.ts.net"),
            "{text}"
        );
        assert!(text.lines().any(|l| l == "user deploy"), "{text}");
        assert!(text.lines().any(|l| l == "port 2207"), "{text}");
        assert!(text.lines().any(|l| l == "identitiesonly yes"), "{text}");
        assert!(
            text.lines()
                .any(|l| l == "identityfile /tmp/special key/id_ed25519"),
            "{text}"
        );

        // When Tailscale SSH is enabled, Port=22 overrides the custom LAN Port (2207) while preserving User.
        let ts_ssh_target =
            SshTarget::with_hostname_and_port("prod-box", "prod-box.my-tailnet.ts.net", Some(22));
        let mut cmd2 = std::process::Command::new("ssh");
        cmd2.arg("-F").arg(&cfg);
        ts_ssh_target.apply_std_option(&mut cmd2);
        cmd2.arg("-G").arg("--").arg(&ts_ssh_target.dest);
        let out2 = cmd2.output().unwrap();
        assert!(
            out2.status.success(),
            "ssh -G failed: {}",
            String::from_utf8_lossy(&out2.stderr)
        );
        let text2 = String::from_utf8_lossy(&out2.stdout);
        assert!(
            text2
                .lines()
                .any(|l| l == "hostname prod-box.my-tailnet.ts.net"),
            "{text2}"
        );
        assert!(text2.lines().any(|l| l == "user deploy"), "{text2}");
        assert!(text2.lines().any(|l| l == "port 22"), "{text2}");
    }
}
