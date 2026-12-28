use std::io::{self, IsTerminal};
use std::sync::Arc;

use serde::Serialize;
use tokio::sync::Semaphore;

const MAX_PARALLEL_VALIDATE_HOSTS: usize = 16;

use crate::app::App;
use crate::cli::targets::match_hosts_for_cli;
use crate::cli_color;
use crate::config::SshHost;
use crate::ssh::{options, route};

#[derive(Debug, Serialize)]
struct HostValidateJsonRecord {
    alias: String,
    target: String,
    route: String,
    status: options::HostValidationStatus,
    duration_ms: u128,
    detail: String,
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_cli_host_validate(
    app: &App,
    hosts: Vec<SshHost>,
    skipped_git: usize,
    interactive: bool,
    accept_new: bool,
    only_issues: bool,
    timeout_secs: u64,
    json_out: bool,
) -> i32 {
    let probe_policy =
        if accept_new || app.cli_host_key_override == Some(options::HostKeyPolicy::AcceptNew) {
            options::HostKeyPolicy::AcceptNew
        } else {
            options::HostKeyPolicy::Ask
        };

    let sem = Arc::new(Semaphore::new(MAX_PARALLEL_VALIDATE_HOSTS));
    let mut handles = Vec::with_capacity(hosts.len());
    for host in hosts {
        let alias = host.alias.clone();
        let route_policy = app.route_policy_for(&alias);
        let cfg = app.custom_config_arg.clone();
        let sem = Arc::clone(&sem);
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await;
            let resolved = route::resolve_route_with_policy(&host, route_policy).await;
            let outcome = options::probe_host_validation(
                cfg.as_deref(),
                &resolved.target,
                probe_policy,
                timeout_secs,
            )
            .await;
            (alias, resolved, outcome)
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    for handle in handles {
        if let Ok(item) = handle.await {
            results.push(item);
        }
    }

    if interactive && !json_out {
        if !io::stdin().is_terminal() {
            eprintln!("ethyr host validate: --interactive requires a TTY");
        } else {
            let unknown_indices: Vec<usize> = results
                .iter()
                .enumerate()
                .filter_map(|(i, (_, _, out))| {
                    (out.status == options::HostValidationStatus::UnknownKey).then_some(i)
                })
                .collect();

            if !unknown_indices.is_empty() {
                for &idx in &unknown_indices {
                    let (alias, resolved, _) = &results[idx];
                    eprintln!(
                        "\x1b[33m? {alias}\x1b[0m ({}) — unknown host key, verify fingerprint:",
                        resolved.target
                    );
                    let _ = options::prompt_accept_host_key(
                        app.custom_config_arg.as_deref(),
                        &resolved.target,
                        app.host_key_policy(),
                    );
                }

                let mut retry_handles = Vec::with_capacity(unknown_indices.len());
                for &idx in &unknown_indices {
                    let target = results[idx].1.target.clone();
                    let cfg = app.custom_config_arg.clone();
                    let sem = Arc::clone(&sem);
                    retry_handles.push(tokio::spawn(async move {
                        let _permit = sem.acquire_owned().await;
                        let outcome = options::probe_host_validation(
                            cfg.as_deref(),
                            &target,
                            options::HostKeyPolicy::Ask,
                            timeout_secs,
                        )
                        .await;
                        (idx, outcome)
                    }));
                }
                for handle in retry_handles {
                    if let Ok((idx, outcome)) = handle.await {
                        results[idx].2 = outcome;
                    }
                }
            }
        }
    }

    let mut ok_count = 0usize;
    let mut auth_count = 0usize;
    let mut unknown_count = 0usize;
    let mut changed_count = 0usize;
    let mut unreachable_count = 0usize;
    let mut records = Vec::with_capacity(results.len());

    let alias_width = results
        .iter()
        .map(|(a, _, _)| a.len())
        .max()
        .unwrap_or(10)
        .clamp(10, 28);

    for (alias, resolved, outcome) in results {
        match outcome.status {
            options::HostValidationStatus::Ok => ok_count += 1,
            options::HostValidationStatus::AuthFailed => auth_count += 1,
            options::HostValidationStatus::UnknownKey => unknown_count += 1,
            options::HostValidationStatus::KeyChanged => changed_count += 1,
            options::HostValidationStatus::Unreachable => unreachable_count += 1,
        }

        if only_issues && outcome.status.is_ok() {
            continue;
        }

        if json_out {
            records.push(HostValidateJsonRecord {
                alias,
                target: resolved.target.display_target(),
                route: resolved.kind.label().to_string(),
                status: outcome.status,
                duration_ms: outcome.duration_ms,
                detail: outcome.detail,
            });
        } else {
            let (icon, color) = match outcome.status {
                options::HostValidationStatus::Ok => ("✓", "\x1b[32m"),
                options::HostValidationStatus::AuthFailed => ("~", "\x1b[36m"),
                options::HostValidationStatus::UnknownKey => ("?", "\x1b[33m"),
                options::HostValidationStatus::KeyChanged => ("!", "\x1b[31m"),
                options::HostValidationStatus::Unreachable => ("✗", "\x1b[90m"),
            };
            let route_tag = if resolved.kind == route::RouteKind::TailscaleFallback {
                " • Tailscale"
            } else {
                ""
            };
            let line = format!(
                "{color}{icon} {:<alias_width$}  {:<11}\x1b[0m \x1b[90m[{:>4}ms{route_tag}]\x1b[0m  {}",
                alias,
                outcome.status.label(),
                outcome.duration_ms,
                outcome.detail
            );
            println!("{}", cli_color::stdout(&line));
        }
    }

    if json_out {
        if let Ok(serialized) = serde_json::to_string_pretty(&records) {
            println!("{serialized}");
        }
    } else {
        println!();
        let mut summary_parts = vec![format!("{ok_count} ok")];
        if auth_count > 0 {
            summary_parts.push(format!("{auth_count} auth"));
        }
        if unknown_count > 0 {
            summary_parts.push(format!("{unknown_count} unknown-key"));
        }
        if changed_count > 0 {
            summary_parts.push(format!("{changed_count} key-changed"));
        }
        if unreachable_count > 0 {
            summary_parts.push(format!("{unreachable_count} unreachable"));
        }
        if skipped_git > 0 {
            summary_parts.push(format!(
                "{skipped_git} git skipped (--include-git to check)"
            ));
        }
        println!("Summary: {}", summary_parts.join(" • "));
        if unknown_count > 0 && !interactive && !accept_new {
            println!(
                "Tip: run `ethyr host validate -i` to verify fingerprints interactively, or `--accept-new` (TOFU)."
            );
        }
    }

    if auth_count > 0 || unknown_count > 0 || changed_count > 0 || unreachable_count > 0 {
        1
    } else {
        0
    }
}

#[derive(Debug, Serialize)]
struct LsJsonRecord {
    alias: String,
    hostname: String,
    user: Option<String>,
    port: u16,
    source: String,
    tailscale_ip: Option<String>,
    tailscale_online: Option<bool>,
    tags: Vec<String>,
    route_policy: String,
}

pub fn execute_cli_ls(
    app: &App,
    query: Option<&str>,
    tag: Option<&str>,
    names_only: bool,
    tags_only: bool,
    json_out: bool,
) {
    if tags_only {
        let mut unique_tags: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for h in &app.hosts {
            for t in &h.tags {
                unique_tags.insert(t.clone());
            }
        }
        if json_out {
            let list: Vec<String> = unique_tags.into_iter().collect();
            if let Ok(serialized) = serde_json::to_string_pretty(&list) {
                println!("{serialized}");
            }
        } else {
            for t in unique_tags {
                println!("{t}");
            }
        }
        return;
    }

    let mut hosts: Vec<&SshHost> = match query {
        Some(q) if !q.trim().is_empty() => match_hosts_for_cli(&app.hosts, q),
        _ => app.hosts.iter().collect(),
    };

    if let Some(t) = tag {
        hosts.retain(|h| h.tags.iter().any(|ht| ht.eq_ignore_ascii_case(t)));
    }

    if query.is_none() {
        hosts.sort_by_key(|a| a.alias.to_lowercase());
    }

    if names_only {
        for h in hosts {
            println!("{}", h.alias);
        }
        return;
    }

    if json_out {
        let records: Vec<LsJsonRecord> = hosts
            .into_iter()
            .map(|h| {
                let source = if h.is_tailscale_discovered() {
                    "tailscale"
                } else if h.tailscale.is_some() {
                    "config+tailscale"
                } else {
                    "config"
                };
                LsJsonRecord {
                    alias: h.alias.clone(),
                    hostname: h.effective_host().to_string(),
                    user: h.effective_user().map(ToString::to_string),
                    port: h.effective_port(),
                    source: source.to_string(),
                    tailscale_ip: h.tailscale.as_ref().and_then(|ts| ts.tailscale_ip.clone()),
                    tailscale_online: h.tailscale.as_ref().map(|ts| ts.online),
                    tags: h.tags.clone(),
                    route_policy: app.route_policy_for(&h.alias).short_label().to_string(),
                }
            })
            .collect();
        if let Ok(serialized) = serde_json::to_string_pretty(&records) {
            println!("{serialized}");
        }
        return;
    }

    if hosts.is_empty() {
        println!("No matching hosts.");
        return;
    }

    let alias_w = hosts
        .iter()
        .map(|h| h.alias.len())
        .max()
        .unwrap_or(5)
        .clamp(5, 28);
    let addr_w = hosts
        .iter()
        .map(|h| h.display_address().len())
        .max()
        .unwrap_or(7)
        .clamp(7, 38);

    let header = format!(
        "\x1b[1m{:<alias_w$}  {:<addr_w$}  {:<11}  TAGS\x1b[0m",
        "ALIAS", "ADDRESS", "SOURCE"
    );
    println!("{}", cli_color::stdout(&header));
    for h in hosts {
        let (src_label, src_color) = if h.is_tailscale_discovered() {
            match h.tailscale.as_ref().map(|t| t.online) {
                Some(true) => ("tailscale", "\x1b[36m"),
                _ => ("ts:offline", "\x1b[90m"),
            }
        } else if h.tailscale.is_some() {
            ("config+ts", "\x1b[32m")
        } else {
            ("config", "\x1b[0m")
        };
        let tags_str = if h.tags.is_empty() {
            "—".to_string()
        } else {
            h.tags.join(", ")
        };
        let line = format!(
            "{:<alias_w$}  {:<addr_w$}  {src_color}{:<11}\x1b[0m  \x1b[90m{}\x1b[0m",
            h.alias,
            h.display_address(),
            src_label,
            tags_str
        );
        println!("{}", cli_color::stdout(&line));
    }
}
