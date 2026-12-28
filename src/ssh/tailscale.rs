use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;
use tokio::process::Command;

use crate::config::{HostSource, SshHost, TailscaleInfo};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TailscaleDiscovery {
    Available {
        tailnet: Option<String>,
        peers: Vec<SshHost>,
    },
    NotRunning(String),
    NotInstalled,
}

#[derive(Debug, Deserialize)]
struct TsStatusJson {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "CurrentTailnet", default)]
    current_tailnet: Option<TsTailnet>,
    #[serde(rename = "Peer", default)]
    peer: HashMap<String, TsPeer>,
}

#[derive(Debug, Deserialize)]
struct TsTailnet {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "MagicDNSEnabled", default)]
    magic_dns_enabled: bool,
}

#[derive(Debug, Deserialize)]
struct TsPeer {
    #[serde(rename = "HostName", default)]
    host_name: String,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "OS", default)]
    os: String,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "Tags", default)]
    tags: Option<Vec<String>>,
    #[serde(rename = "sshHostKeys", alias = "SSH_HostKeys", default)]
    ssh_host_keys: Option<Vec<String>>,
}

/// macOS App Store / standalone Tailscale CLI bundle location (often not on `$PATH`).
pub const MACOS_TAILSCALE_APP_BIN: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";

/// Query `tailscale status --json` asynchronously (non-blocking, 3s timeout, kill-on-drop).
/// Falls back to `/Applications/Tailscale.app/Contents/MacOS/Tailscale` on macOS when `tailscale`
/// is not on `PATH`.
pub async fn discover_peers() -> TailscaleDiscovery {
    let mut cmd = Command::new("tailscale");
    cmd.args(["status", "--json"]);
    let output = match crate::ssh::run_capped_output(
        &mut cmd,
        Duration::from_secs(3),
        8 * 1024 * 1024,
        64 * 1024,
    )
    .await
    {
        Ok(out) => out,
        Err(crate::ssh::CappedCmdError::Spawn(err))
            if err.kind() == std::io::ErrorKind::NotFound
                && std::path::Path::new(MACOS_TAILSCALE_APP_BIN).is_file() =>
        {
            let mut app_cmd = Command::new(MACOS_TAILSCALE_APP_BIN);
            app_cmd.args(["status", "--json"]);
            match crate::ssh::run_capped_output(
                &mut app_cmd,
                Duration::from_secs(3),
                8 * 1024 * 1024,
                64 * 1024,
            )
            .await
            {
                Ok(out) => out,
                Err(crate::ssh::CappedCmdError::Timeout) => {
                    return TailscaleDiscovery::NotRunning(
                        "tailscale status timed out".to_string(),
                    );
                }
                Err(err) => return TailscaleDiscovery::NotRunning(err.to_string()),
            }
        }
        Err(crate::ssh::CappedCmdError::Spawn(err))
            if err.kind() == std::io::ErrorKind::NotFound =>
        {
            return TailscaleDiscovery::NotInstalled;
        }
        Err(crate::ssh::CappedCmdError::Timeout) => {
            return TailscaleDiscovery::NotRunning("tailscale status timed out".to_string());
        }
        Err(err) => return TailscaleDiscovery::NotRunning(err.to_string()),
    };

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr)
            .lines()
            .next()
            .unwrap_or("tailscale daemon not running")
            .trim()
            .to_string();
        return TailscaleDiscovery::NotRunning(stderr);
    }

    let json = String::from_utf8_lossy(&output.stdout);
    match parse_tailscale_status_json(&json) {
        Ok(discovery) => discovery,
        Err(err) => TailscaleDiscovery::NotRunning(format!("parse error: {err}")),
    }
}

pub fn parse_tailscale_status_json(json: &str) -> anyhow::Result<TailscaleDiscovery> {
    let status: TsStatusJson = serde_json::from_str(json)?;
    if !status.backend_state.is_empty() && status.backend_state != "Running" {
        return Ok(TailscaleDiscovery::NotRunning(format!(
            "Tailscale state: {}",
            status.backend_state
        )));
    }

    let magic_dns_enabled = status
        .current_tailnet
        .as_ref()
        .map(|t| t.magic_dns_enabled)
        .unwrap_or(true);
    let tailnet = status
        .current_tailnet
        .map(|t| t.name)
        .filter(|n| !n.is_empty());

    let mut peers: Vec<SshHost> = Vec::new();
    for peer in status.peer.into_values() {
        let ssh_enabled = peer
            .ssh_host_keys
            .as_ref()
            .is_some_and(|keys| !keys.is_empty());
        let os_lower = peer.os.to_ascii_lowercase();

        // Skip mobile devices unless Tailscale SSH is explicitly advertised on them.
        if matches!(os_lower.as_str(), "ios" | "android") && !ssh_enabled {
            continue;
        }

        let dns_clean = peer.dns_name.trim_end_matches('.').to_string();
        let ipv4 = peer
            .tailscale_ips
            .iter()
            .find(|ip| !ip.contains(':'))
            .or_else(|| peer.tailscale_ips.first())
            .cloned();

        let alias = derive_peer_alias(&dns_clean, &peer.host_name, ipv4.as_deref());
        if alias.is_empty() {
            continue;
        }

        let hostname = if magic_dns_enabled && !dns_clean.is_empty() {
            Some(dns_clean.clone())
        } else {
            ipv4.clone().or_else(|| {
                if dns_clean.is_empty() {
                    None
                } else {
                    Some(dns_clean.clone())
                }
            })
        };

        let mut tags = vec!["tailscale".to_string()];
        if ssh_enabled {
            tags.push("ts-ssh".to_string());
        }
        if let Some(ts_tags) = peer.tags {
            for t in ts_tags {
                let clean = t.strip_prefix("tag:").unwrap_or(&t).trim().to_string();
                if !clean.is_empty() && !tags.iter().any(|x| x.eq_ignore_ascii_case(&clean)) {
                    tags.push(clean);
                }
            }
        }

        peers.push(SshHost {
            alias,
            hostname,
            user: None,
            session_user: None,
            port: None,
            identity_file: None,
            proxy_jump: None,
            forwards: Vec::new(),
            tags,
            landing_dir: None,
            note: None,
            pinned: false,
            extra_options: Vec::new(),
            source: HostSource::Tailscale,
            tailscale: Some(TailscaleInfo {
                online: peer.online,
                os: if peer.os.is_empty() {
                    "unknown".to_string()
                } else {
                    peer.os
                },
                tailscale_ip: ipv4,
                dns_name: dns_clean,
                tailscale_ssh: ssh_enabled,
            }),
            source_file: PathBuf::from("tailscale"),
            is_included: false,
            line_start: 0,
            line_end: 0,
        });
    }

    peers.sort_by_key(|a| a.alias.to_lowercase());

    Ok(TailscaleDiscovery::Available { tailnet, peers })
}

fn sanitize_peer_alias(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .collect();
    cleaned.trim_start_matches('-').to_string()
}

fn derive_peer_alias(dns_clean: &str, host_name: &str, ipv4: Option<&str>) -> String {
    if let Some(first_label) = dns_clean.split('.').next() {
        let safe = sanitize_peer_alias(first_label);
        if !safe.is_empty() {
            return safe;
        }
    }
    let clean_host = sanitize_peer_alias(host_name);
    if !clean_host.is_empty() {
        return clean_host;
    }
    ipv4.map(sanitize_peer_alias).unwrap_or_default()
}

/// Merge discovered Tailscale peers into `~/.ssh/config` hosts without duplicates:
/// - If a config host already matches a peer (by alias, Tailscale IP, or DNS name),
///   attach its `TailscaleInfo` + `"tailscale"` tag instead of duplicating it.
/// - Otherwise append the peer only if Tailscale SSH is enabled on it (`sshHostKeys` present),
///   unless `include_non_ssh_peers` is `true`.
pub fn merge_tailscale_peers(
    config_hosts: Vec<SshHost>,
    ts_peers: Vec<SshHost>,
    include_non_ssh_peers: bool,
) -> Vec<SshHost> {
    let mut merged = config_hosts;

    for peer in ts_peers {
        let Some(ts_info) = peer.tailscale.clone() else {
            continue;
        };

        let mut matched_any = false;
        for host in &mut merged {
            let matches = host.alias.eq_ignore_ascii_case(&peer.alias)
                || host
                    .alias_group()
                    .is_some_and(|g| g.eq_ignore_ascii_case(&peer.alias))
                || host.hostname.as_deref().is_some_and(|hn| {
                    let hn_clean = hn.trim_end_matches('.');
                    (!ts_info.dns_name.is_empty()
                        && hn_clean.eq_ignore_ascii_case(&ts_info.dns_name))
                        || hn_clean.eq_ignore_ascii_case(&peer.alias)
                        || ts_info
                            .tailscale_ip
                            .as_deref()
                            .is_some_and(|ip| ip == hn_clean)
                });

            if matches {
                matched_any = true;
                if host.tailscale.is_none() {
                    host.tailscale = Some(ts_info.clone());
                }
                for tag in &peer.tags {
                    if !host.tags.iter().any(|t| t.eq_ignore_ascii_case(tag)) {
                        host.tags.push(tag.clone());
                    }
                }
            }
        }

        if !matched_any && (ts_info.tailscale_ssh || include_non_ssh_peers) {
            merged.push(peer);
        }
    }

    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_STATUS: &str = r#"{
        "BackendState": "Running",
        "CurrentTailnet": {
            "Name": "example.ts.net",
            "MagicDNSEnabled": true
        },
        "Peer": {
            "nodekey:1": {
                "HostName": "prod-api",
                "DNSName": "prod-api.tail1234.ts.net.",
                "OS": "linux",
                "TailscaleIPs": ["100.64.0.10", "fd7a:115c::10"],
                "Online": true,
                "Tags": ["tag:prod", "tag:web"],
                "sshHostKeys": ["ssh-ed25519 AAAAC3Nza..."]
            },
            "nodekey:2": {
                "HostName": "iphone",
                "DNSName": "iphone.tail1234.ts.net.",
                "OS": "iOS",
                "TailscaleIPs": ["100.64.0.99"],
                "Online": true
            },
            "nodekey:3": {
                "HostName": "homelab",
                "DNSName": "homelab.tail1234.ts.net.",
                "OS": "linux",
                "TailscaleIPs": ["100.64.0.20"],
                "Online": false
            }
        }
    }"#;

    #[test]
    fn parses_tailscale_peers_filters_mobile_and_extracts_tags() {
        let res = parse_tailscale_status_json(SAMPLE_STATUS).unwrap();
        let TailscaleDiscovery::Available { tailnet, peers } = res else {
            panic!("Expected Available");
        };
        assert_eq!(tailnet.as_deref(), Some("example.ts.net"));
        assert_eq!(peers.len(), 2);

        let homelab = peers.iter().find(|p| p.alias == "homelab").unwrap();
        assert!(!homelab.tailscale.as_ref().unwrap().online);
        assert!(!homelab.tailscale.as_ref().unwrap().tailscale_ssh);
        assert_eq!(homelab.hostname.as_deref(), Some("homelab.tail1234.ts.net"));

        let prod = peers.iter().find(|p| p.alias == "prod-api").unwrap();
        let ts = prod.tailscale.as_ref().unwrap();
        assert!(ts.online);
        assert!(ts.tailscale_ssh);
        assert_eq!(ts.tailscale_ip.as_deref(), Some("100.64.0.10"));
        assert!(prod.tags.contains(&"tailscale".to_string()));
        assert!(prod.tags.contains(&"ts-ssh".to_string()));
        assert!(prod.tags.contains(&"prod".to_string()));
        assert!(prod.tags.contains(&"web".to_string()));
    }

    #[test]
    fn merges_without_duplicating_matching_config_hosts() {
        let TailscaleDiscovery::Available { peers, .. } =
            parse_tailscale_status_json(SAMPLE_STATUS).unwrap()
        else {
            panic!("Expected Available");
        };

        let config_host = SshHost {
            alias: "my-prod".into(),
            hostname: Some("100.64.0.10".into()),
            user: Some("deploy".into()),
            session_user: None,
            port: Some(2222),
            identity_file: Some("~/.ssh/id_ed25519".into()),
            proxy_jump: None,
            forwards: Vec::new(),
            tags: vec!["core".into()],
            landing_dir: None,
            note: None,
            pinned: false,
            extra_options: Vec::new(),
            source: HostSource::SshConfig,
            tailscale: None,
            source_file: PathBuf::from("/home/user/.ssh/config"),
            is_included: false,
            line_start: 0,
            line_end: 4,
        };

        // Default mode (Tailscale SSH only): prod-api matched 100.64.0.10 -> enriched my-prod;
        // homelab has no sshHostKeys -> NOT appended!
        let merged_ssh_only =
            merge_tailscale_peers(vec![config_host.clone()], peers.clone(), false);
        assert_eq!(merged_ssh_only.len(), 1);
        let my_prod = &merged_ssh_only[0];
        assert_eq!(my_prod.alias, "my-prod");
        assert_eq!(my_prod.source, HostSource::SshConfig);
        assert!(my_prod.tailscale.as_ref().unwrap().tailscale_ssh);
        assert!(my_prod.tags.contains(&"tailscale".to_string()));
        assert!(my_prod.tags.contains(&"core".to_string()));
        assert_eq!(my_prod.ssh_target(), "my-prod");

        // All-peers mode: homelab is also included
        let merged_all = merge_tailscale_peers(vec![config_host.clone()], peers.clone(), true);
        assert_eq!(merged_all.len(), 2);
        let homelab = merged_all.iter().find(|h| h.alias == "homelab").unwrap();
        assert_eq!(homelab.source, HostSource::Tailscale);
        assert_eq!(homelab.ssh_target(), "homelab.tail1234.ts.net");

        // Multiple config aliases pointing to the same Tailscale host with different users:
        // BOTH get enriched with TailscaleInfo and no duplicate raw peer is added!
        let mut second_user_host = config_host.clone();
        second_user_host.alias = "my-prod-root".into();
        second_user_host.user = Some("root".into());
        let merged_multi = merge_tailscale_peers(vec![config_host, second_user_host], peers, false);
        assert_eq!(merged_multi.len(), 2);
        assert!(merged_multi.iter().all(|h| h.tailscale.is_some()));
        assert_eq!(
            merged_multi
                .iter()
                .find(|h| h.alias == "my-prod-root")
                .unwrap()
                .display_address(),
            "root@100.64.0.10:2222"
        );
    }

    #[test]
    fn derive_peer_alias_strips_leading_dashes_and_control_chars() {
        assert_eq!(
            derive_peer_alias("-oProxyCommand=id.ts.net", "box", Some("100.64.0.9")),
            "oProxyCommand=id"
        );
        assert_eq!(
            derive_peer_alias("", "---", Some("100.64.0.9")),
            "100.64.0.9"
        );
        assert_eq!(derive_peer_alias("web\n1.ts.net", "", None), "web1");
    }
}
