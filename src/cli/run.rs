use std::io::{self, BufRead, IsTerminal, Write};
use std::sync::Arc;

use serde::Serialize;
use tokio::sync::Semaphore;

const MAX_PARALLEL_RUN_HOSTS: usize = 16;

use crate::app::App;
use crate::cli_color;
use crate::config::SshHost;
use crate::ssh::{options, route, snippets, tmux};

#[derive(Debug, Serialize)]
struct RunJsonRecord {
    alias: String,
    target: String,
    route: String,
    exit_code: Option<i32>,
    duration_ms: u128,
    output: String,
    error: Option<String>,
}

pub fn resolve_run_command(
    targets: &[String],
    tag: Option<&str>,
    cmd: Option<&str>,
    trailing: &[String],
) -> Result<String, String> {
    if tag.is_none() && targets.is_empty() {
        return Err(
            "provide at least one host or --tag <tag> (e.g. `ethyr run s1 s2 -- df -h`)"
                .to_string(),
        );
    }

    if cmd.is_some() && !trailing.is_empty() {
        return Err("pass either `-- <command...>` or `-c <command>`, not both".to_string());
    }

    if let Some(c) = cmd {
        let trimmed = c.trim();
        if trimmed.is_empty() {
            return Err("command cannot be empty".to_string());
        }
        return Ok(trimmed.to_string());
    }

    if !trailing.is_empty() {
        if trailing.iter().all(|a| a.trim().is_empty()) {
            return Err("command cannot be empty".to_string());
        }
        // Preserve exact argument boundaries across the remote login shell.
        // Users who want an explicit raw shell pipeline (e.g. `df -h | head`) use `-c "..."`.
        let quoted: Vec<String> = trailing.iter().map(|a| tmux::shell_quote(a)).collect();
        return Ok(quoted.join(" "));
    }

    Err(
        "missing command — pass it after `--` (e.g. `ethyr run s1 s2 -- df -h`) or with `-c \"...\"`"
            .to_string(),
    )
}

/// Ask before a command reaches a protected host, as the Snippets tab does. Without a terminal
/// there is no `answer` to read, so it is refused.
pub fn confirm_protected_run(
    app: &App,
    hosts: &[SshHost],
    command: &str,
    answer: Option<&mut dyn BufRead>,
) -> Result<(), String> {
    let protected: Vec<&str> = hosts
        .iter()
        .filter(|h| app.is_protected_host(h))
        .map(|h| h.alias.as_str())
        .collect();
    if protected.is_empty() {
        return Ok(());
    }
    let names = protected.join(", ");
    let Some(answer) = answer else {
        return Err(format!(
            "protected host(s): {names} — pass --yes to run there without confirmation"
        ));
    };
    eprintln!("Run on {} host(s)?\n  $ {command}", hosts.len());
    let warning = format!("\x1b[33m⚠ Protected: {names}\x1b[0m");
    eprintln!("{}", cli_color::stderr(&warning));
    eprint!("Continue? [y/N] ");
    let _ = io::stderr().flush();
    let mut line = String::new();
    let _ = answer.read_line(&mut line);
    if matches!(line.trim(), "y" | "Y" | "yes") {
        Ok(())
    } else {
        Err("cancelled".to_string())
    }
}

pub async fn execute_cli_run(app: &App, hosts: Vec<SshHost>, command: &str, json_out: bool) -> i32 {
    let hk = app.host_key_policy();
    let sem = Arc::new(Semaphore::new(MAX_PARALLEL_RUN_HOSTS));
    let mut handles = Vec::with_capacity(hosts.len());
    for host in hosts {
        let alias = host.alias.clone();
        let policy = app.route_policy_for(&alias);
        let cfg = app.custom_config_arg.clone();
        let cmd = command.to_string();
        let sem = Arc::clone(&sem);
        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire_owned().await;
            let resolved = route::resolve_route_with_policy(&host, policy).await;
            let outcome =
                snippets::run_command_on_host(cfg.as_deref(), &resolved.target, &cmd, hk).await;
            (alias, resolved, outcome)
        }));
    }

    let mut results = Vec::with_capacity(handles.len());
    let mut any_failed = false;

    for handle in handles {
        match handle.await {
            Ok(item) => results.push(item),
            Err(_) => any_failed = true,
        }
    }

    // On an interactive terminal, genuinely prompt via OpenSSH for any unknown host keys
    // (never for changed keys!) and retry the command on them.
    if hk != options::HostKeyPolicy::AcceptNew && !json_out && io::stdin().is_terminal() {
        let unknown_indices: Vec<usize> = results
            .iter()
            .enumerate()
            .filter_map(|(i, (_, _, outcome))| {
                (outcome.host_key_issue == Some(options::HostKeyIssue::Unknown)).then_some(i)
            })
            .collect();

        if !unknown_indices.is_empty() {
            for &idx in &unknown_indices {
                let (alias, resolved, _) = &results[idx];
                let line = format!(
                    "\x1b[33m? {alias}\x1b[0m ({}) — unknown host key, verify fingerprint:",
                    resolved.target
                );
                eprintln!("{}", cli_color::stderr(&line));
                let _ = options::prompt_accept_host_key(
                    app.custom_config_arg.as_deref(),
                    &resolved.target,
                    hk,
                );
            }

            let mut retry_handles = Vec::with_capacity(unknown_indices.len());
            for &idx in &unknown_indices {
                let target = results[idx].1.target.clone();
                let cfg = app.custom_config_arg.clone();
                let cmd = command.to_string();
                let sem = Arc::clone(&sem);
                retry_handles.push(tokio::spawn(async move {
                    let _permit = sem.acquire_owned().await;
                    let outcome =
                        snippets::run_command_on_host(cfg.as_deref(), &target, &cmd, hk).await;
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

    let mut records = Vec::with_capacity(results.len());

    for (alias, resolved, outcome) in results {
        match outcome.status {
            snippets::SnippetExecStatus::Done {
                exit_code,
                duration_ms,
                output,
            } => {
                if exit_code != 0 {
                    any_failed = true;
                }
                if json_out {
                    records.push(RunJsonRecord {
                        alias,
                        target: resolved.target.display_target(),
                        route: resolved.kind.label().to_string(),
                        exit_code: Some(exit_code),
                        duration_ms,
                        output,
                        error: None,
                    });
                } else {
                    let (icon, color) = if exit_code == 0 {
                        ("✓", "\x1b[32m")
                    } else {
                        ("✗", "\x1b[31m")
                    };
                    let route_tag = if resolved.kind == route::RouteKind::TailscaleFallback {
                        " • Tailscale"
                    } else {
                        ""
                    };
                    let line = format!(
                        "{color}{icon} {alias}\x1b[0m \x1b[90m[exit {exit_code} • {duration_ms}ms{route_tag}]\x1b[0m"
                    );
                    println!("{}", cli_color::stdout(&line));
                    for line in output.lines() {
                        println!("  {line}");
                    }
                    println!();
                }
            }
            snippets::SnippetExecStatus::Error {
                duration_ms,
                message,
            } => {
                any_failed = true;
                if json_out {
                    records.push(RunJsonRecord {
                        alias,
                        target: resolved.target.display_target(),
                        route: resolved.kind.label().to_string(),
                        exit_code: None,
                        duration_ms,
                        output: String::new(),
                        error: Some(message),
                    });
                } else {
                    let line = format!(
                        "\x1b[31m✗ {alias}\x1b[0m \x1b[90m[{duration_ms}ms]\x1b[0m \x1b[31m{message}\x1b[0m\n"
                    );
                    println!("{}", cli_color::stdout(&line));
                }
            }
            snippets::SnippetExecStatus::Running => {}
        }
    }

    if json_out && let Ok(serialized) = serde_json::to_string_pretty(&records) {
        println!("{serialized}");
    }

    if any_failed { 1 } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_hosts_are_never_reached_without_an_answer() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        std::fs::write(
            &cfg,
            "# tags: prod\nHost api-prod\n    HostName 10.0.0.1\n\nHost staging\n    HostName 10.0.0.2\n",
        )
        .unwrap();
        let app = App::new(Some(cfg)).unwrap();
        let hosts = |aliases: &[&str]| -> Vec<SshHost> {
            app.hosts
                .iter()
                .filter(|h| aliases.contains(&h.alias.as_str()))
                .cloned()
                .collect()
        };
        let both = hosts(&["api-prod", "staging"]);
        assert_eq!(both.len(), 2);

        // A script, a pipe, a cron job.
        let err = confirm_protected_run(&app, &both, "id", None).unwrap_err();
        assert!(err.contains("api-prod") && err.contains("--yes"), "{err}");
        assert!(!err.contains("staging"), "{err}");
        assert!(confirm_protected_run(&app, &hosts(&["staging"]), "id", None).is_ok());

        // Enter alone, or the end of the input, is not a yes.
        for (typed, accepted) in [("y\n", true), ("yes\n", true), ("\n", false), ("", false)] {
            let mut input = typed.as_bytes();
            let result = confirm_protected_run(&app, &both, "id", Some(&mut input));
            assert_eq!(result.is_ok(), accepted, "{typed:?}");
        }
    }
}
