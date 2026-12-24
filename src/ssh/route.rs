use std::time::Duration;

use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedRoute {
    pub target: String,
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

/// Build the Tailscale SSH target for a config-backed host, preserving its effective user.
pub fn tailscale_fallback_target(host: &SshHost) -> Option<String> {
    let ts = host.tailscale.as_ref()?;
    let ts_dest = if !ts.dns_name.is_empty() {
        ts.dns_name.as_str()
    } else {
        ts.tailscale_ip.as_deref()?
    };

    let target = match host.effective_user().filter(|u| !u.is_empty()) {
        Some(user) => format!("{user}@{ts_dest}"),
        None => ts_dest.to_string(),
    };
    Some(target)
}

/// Resolve the SSH route for `host` according to `policy`.
pub async fn resolve_route_with_policy(host: &SshHost, policy: RoutePolicy) -> ResolvedRoute {
    if !has_distinct_tailscale_route(host) {
        return ResolvedRoute {
            target: host.ssh_target(),
            kind: RouteKind::Config,
        };
    }

    match policy {
        RoutePolicy::ForceConfig => ResolvedRoute {
            target: host.ssh_target(),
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
                    target: host.ssh_target(),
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
                    target: host.ssh_target(),
                    kind: RouteKind::Config,
                }
            }
        }
        RoutePolicy::AutoLanFirst => {
            if !has_tailscale_fallback(host) {
                return ResolvedRoute {
                    target: host.ssh_target(),
                    kind: RouteKind::Config,
                };
            }

            let lan_addr = format!("{}:{}", host.effective_host(), host.effective_port());
            let lan_reachable = matches!(
                timeout(
                    Duration::from_millis(LAN_PROBE_TIMEOUT_MS),
                    TcpStream::connect(&lan_addr),
                )
                .await,
                Ok(Ok(_))
            );

            if lan_reachable {
                ResolvedRoute {
                    target: host.ssh_target(),
                    kind: RouteKind::Config,
                }
            } else if let Some(ts_target) = tailscale_fallback_target(host) {
                ResolvedRoute {
                    target: ts_target,
                    kind: RouteKind::TailscaleFallback,
                }
            } else {
                ResolvedRoute {
                    target: host.ssh_target(),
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
        assert_eq!(
            tailscale_fallback_target(&host).as_deref(),
            Some("devops@lab1-server01.my-tailnet.ts.net")
        );

        let mut with_override = host.clone();
        with_override.session_user = Some("root".into());
        assert_eq!(
            tailscale_fallback_target(&with_override).as_deref(),
            Some("root@lab1-server01.my-tailnet.ts.net")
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
        assert_eq!(r1.target, "lab1-server01");

        // LAN open + AutoTsFirst -> Tailscale immediately
        let r2 = resolve_route_with_policy(&host, RoutePolicy::AutoTsFirst).await;
        assert_eq!(r2.kind, RouteKind::TailscaleFallback);
        assert_eq!(r2.target, "devops@lab1-server01.my-tailnet.ts.net");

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
}
