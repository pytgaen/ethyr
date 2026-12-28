use fuzzy_matcher::FuzzyMatcher;
use fuzzy_matcher::skim::SkimMatcherV2;

use crate::app::App;
use crate::cli::args::split_user_query;
use crate::config::SshHost;
use crate::ssh::tailscale;

/// Add the Tailscale peers to the inventory, unless the user turned Tailscale off.
pub async fn discover_tailscale(app: &mut App) {
    if app.settings.tailscale_enabled.value {
        let discovery = tailscale::discover_peers().await;
        app.apply_tailscale_discovery(discovery);
    }
}

pub fn match_hosts_for_cli<'a>(hosts: &'a [SshHost], query: &str) -> Vec<&'a SshHost> {
    let q = query.trim();
    if q.is_empty() {
        return hosts.iter().collect();
    }

    // Exact alias match always wins cleanly.
    if let Some(exact) = hosts.iter().find(|h| h.alias.eq_ignore_ascii_case(q)) {
        return vec![exact];
    }

    let matcher = SkimMatcherV2::default();
    let mut scored: Vec<(&SshHost, i64)> = hosts
        .iter()
        .filter_map(|h| {
            let haystack = format!(
                "{} {} {} {}",
                h.alias,
                h.hostname.as_deref().unwrap_or(""),
                h.user.as_deref().unwrap_or(""),
                h.tags.join(" ")
            );
            matcher.fuzzy_match(&haystack, q).map(|score| (h, score))
        })
        .collect();

    scored.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| a.0.alias.to_lowercase().cmp(&b.0.alias.to_lowercase()))
    });

    scored.into_iter().map(|(h, _)| h).collect()
}

pub fn apply_cli_user_override(app: &mut App, aliases: &[String], user: Option<&str>) {
    let Some(u) = user.filter(|s| !s.is_empty()) else {
        return;
    };
    for alias in aliases {
        app.user_overrides.insert(alias.clone(), u.to_string());
    }
    app.rebuild_merged_hosts();
}

pub fn resolve_cluster_targets(
    hosts: &[SshHost],
    queries: &[String],
    tag: Option<&str>,
    global_user: Option<&str>,
) -> Result<(String, Vec<SshHost>), String> {
    let chosen = resolve_run_targets(hosts, queries, tag, global_user, TargetMatch::Exact)?;
    let label = match (tag, queries.is_empty()) {
        (Some(t), true) => format!("tag:{t}"),
        _ => format!("cluster:{}", chosen.len()),
    };
    Ok((label, chosen))
}

/// The host `query` designates without any guess: its alias, or the address of a single host.
fn find_exact_host<'a>(hosts: &'a [SshHost], query: &str) -> Option<&'a SshHost> {
    fn only<'a>(mut found: impl Iterator<Item = &'a SshHost>) -> Option<&'a SshHost> {
        let first = found.next();
        first.filter(|_| found.next().is_none())
    }
    hosts
        .iter()
        .find(|h| h.alias == query)
        .or_else(|| only(hosts.iter().filter(|h| h.alias.eq_ignore_ascii_case(query))))
        .or_else(|| {
            only(hosts.iter().filter(|h| {
                let tailscale = h.tailscale.as_ref();
                h.hostname.as_deref() == Some(query)
                    || tailscale.is_some_and(|t| t.dns_name == query)
                    || tailscale.and_then(|t| t.tailscale_ip.as_deref()) == Some(query)
            }))
        })
}

/// How the host arguments of a multi-host command are matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetMatch {
    /// For commands acting on the hosts: a typo must never land on another machine.
    Exact,
    /// A fuzzy query matching a single host is accepted.
    Fuzzy,
}

pub fn resolve_run_targets(
    hosts: &[SshHost],
    queries: &[String],
    tag: Option<&str>,
    global_user: Option<&str>,
    matching: TargetMatch,
) -> Result<Vec<SshHost>, String> {
    let mut chosen: Vec<SshHost> = Vec::new();

    if let Some(t) = tag {
        for h in hosts
            .iter()
            .filter(|h| h.tags.iter().any(|ht| ht.eq_ignore_ascii_case(t)))
        {
            let mut h = h.clone();
            if let Some(u) = global_user {
                h.session_user = Some(u.to_string());
            }
            if !chosen
                .iter()
                .any(|e| e.alias == h.alias && e.session_user == h.session_user)
            {
                chosen.push(h);
            }
        }
        if chosen.is_empty() {
            return Err(format!("no host found with tag '{t}'"));
        }
    }

    for raw_q in queries {
        let (inline_user, q) = split_user_query(raw_q);
        let eff_user = global_user.or(inline_user);
        let matched = match_hosts_for_cli(hosts, q);
        let candidates = || {
            let names: Vec<&str> = matched.iter().map(|h| h.alias.as_str()).collect();
            names.join(", ")
        };
        let chosen_host = match (find_exact_host(hosts, q), matched.as_slice(), matching) {
            (Some(host), _, _) => host,
            (None, [], _) => {
                return Err(format!("no host matching '{q}' in SSH config or Tailscale"));
            }
            (None, [host], TargetMatch::Fuzzy) => host,
            (None, _, TargetMatch::Exact) => {
                return Err(format!(
                    "'{q}' is not the exact alias of a host — did you mean: {}? (or use --tag)",
                    candidates()
                ));
            }
            (None, _, TargetMatch::Fuzzy) => {
                return Err(format!(
                    "ambiguous host query '{q}' matches {} hosts: {} — specify an exact alias or use --tag",
                    matched.len(),
                    candidates()
                ));
            }
        };
        let mut h = chosen_host.clone();
        if let Some(u) = eff_user {
            h.session_user = Some(u.to_string());
        }
        if !chosen
            .iter()
            .any(|e| e.alias == h.alias && e.session_user == h.session_user)
        {
            chosen.push(h);
        }
    }

    if chosen.is_empty() {
        return Err("no target hosts resolved".to_string());
    }

    Ok(chosen)
}
