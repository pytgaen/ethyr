use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Context;

use super::{ForwardKind, ForwardRule, HostSource, SshHost, expand_tilde};
use crate::text_encoding::TextEncoding;

/// Parse an OpenSSH config file (and any `Include` directives recursively).
pub fn parse_config_file(path: &Path) -> anyhow::Result<Vec<SshHost>> {
    let mut visited = HashSet::new();
    let mut hosts = Vec::new();
    parse_recursive(path, false, &mut visited, &mut hosts)?;
    Ok(hosts)
}

/// Text of an OpenSSH config file. OpenSSH does not care about encodings, so an accent in an old
/// comment must not hide every host.
pub(crate) fn read_config(path: &Path) -> std::io::Result<(TextEncoding, String)> {
    fs::read(path).map(|bytes| TextEncoding::decode(&bytes))
}

fn parse_recursive(
    path: &Path,
    is_included: bool,
    visited: &mut HashSet<PathBuf>,
    out: &mut Vec<SshHost>,
) -> anyhow::Result<()> {
    if !path.exists() {
        return Ok(());
    }
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canonical) {
        return Ok(());
    }

    let (_, content) = read_config(path)
        .with_context(|| format!("Failed to read SSH config: {}", path.display()))?;
    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));

    let (file_hosts, includes) = parse_config_str(&content, path, is_included);
    out.extend(file_hosts);

    for pattern in includes {
        for inc_path in resolve_include_pattern(base_dir, &pattern) {
            let _ = parse_recursive(&inc_path, true, visited, out);
        }
    }

    Ok(())
}

/// Pure parser for OpenSSH config text. Returns `(hosts, include_patterns)`.
pub fn parse_config_str(
    content: &str,
    source_file: &Path,
    is_included: bool,
) -> (Vec<SshHost>, Vec<String>) {
    let lines: Vec<&str> = content.lines().collect();
    let mut hosts = Vec::new();
    let mut includes = Vec::new();

    let mut current_blocks: Vec<SshHost> = Vec::new();
    let mut pending_tags: Vec<String> = Vec::new();
    let mut pending_dir: Option<String> = None;
    let mut pending_notes: Vec<String> = Vec::new();
    let mut pending_pinned = false;
    let mut in_match_block = false;
    let mut saw_blank = false;

    for (idx, raw_line) in lines.iter().enumerate() {
        let trimmed = raw_line.trim();

        if trimmed.is_empty() {
            saw_blank = true;
            // Blank line breaks association of leading metadata/note comments outside a host block
            if current_blocks.is_empty() {
                pending_tags.clear();
                pending_dir = None;
                pending_notes.clear();
                pending_pinned = false;
            }
            continue;
        }

        if let Some(comment) = trimmed.strip_prefix('#') {
            // An unindented comment (or any comment after a blank line) starts metadata/notes
            // for the upcoming Host block rather than belonging to the previous Host block,
            // unless directives of the previous block follow.
            let is_indented = raw_line.starts_with(char::is_whitespace);
            if !current_blocks.is_empty()
                && (saw_blank || !is_indented)
                && !block_goes_on(&lines, idx)
            {
                finalize_blocks(&mut current_blocks, idx, &mut hosts);
                pending_tags.clear();
                pending_dir = None;
                pending_notes.clear();
                pending_pinned = false;
            }
            saw_blank = false;

            let comment = comment.trim();
            if comment.is_empty() {
                continue;
            }
            if let Some(tags) = parse_tags_comment(comment) {
                if current_blocks.is_empty() {
                    pending_tags.extend(tags);
                } else {
                    for host in &mut current_blocks {
                        for tag in &tags {
                            if !host.tags.contains(tag) {
                                host.tags.push(tag.clone());
                            }
                        }
                    }
                }
            } else if let Some(dir) = parse_dir_comment(comment) {
                if current_blocks.is_empty() {
                    pending_dir = Some(dir);
                } else {
                    for host in &mut current_blocks {
                        if host.landing_dir.is_none() {
                            host.landing_dir = Some(dir.clone());
                        }
                    }
                }
            } else if let Some(pin) = parse_pinned_comment(comment) {
                if current_blocks.is_empty() {
                    pending_pinned = pin;
                } else {
                    for host in &mut current_blocks {
                        host.pinned = pin;
                    }
                }
            } else if current_blocks.is_empty() {
                pending_notes.push(comment.to_string());
            }
            continue;
        }

        saw_blank = false;
        let Some((key, value)) = split_directive(trimmed) else {
            continue;
        };

        let key_lower = key.to_ascii_lowercase();

        if key_lower == "include" {
            let (inc_part, _) = split_inline_comment(value);
            for token in inc_part.split_whitespace() {
                includes.push(token.trim_matches('"').to_string());
            }
            pending_tags.clear();
            pending_dir = None;
            pending_notes.clear();
            pending_pinned = false;
            continue;
        }

        if key_lower == "match" {
            finalize_blocks(&mut current_blocks, idx, &mut hosts);
            in_match_block = true;
            pending_tags.clear();
            pending_dir = None;
            pending_notes.clear();
            pending_pinned = false;
            continue;
        }

        if key_lower == "host" {
            finalize_blocks(&mut current_blocks, idx, &mut hosts);
            in_match_block = false;

            let (hosts_part, inline_comment) = split_inline_comment(value);
            if let Some(raw_comment) = inline_comment {
                let c = raw_comment.trim_start().trim_start_matches('#').trim();
                if let Some(inline_tags) = parse_tags_comment(c) {
                    for t in inline_tags {
                        if !pending_tags.contains(&t) {
                            pending_tags.push(t);
                        }
                    }
                } else if let Some(dir) = parse_dir_comment(c) {
                    if pending_dir.is_none() {
                        pending_dir = Some(dir);
                    }
                } else if !c.is_empty() && pending_notes.is_empty() {
                    pending_notes.push(c.to_string());
                }
            }

            let note = if pending_notes.is_empty() {
                None
            } else {
                Some(pending_notes.join(" · "))
            };

            let aliases: Vec<&str> = hosts_part
                .split_whitespace()
                .filter(|pat| !is_wildcard_or_negation(pat))
                .collect();

            for alias in aliases {
                current_blocks.push(SshHost {
                    alias: alias.to_string(),
                    hostname: None,
                    user: None,
                    session_user: None,
                    port: None,
                    identity_file: None,
                    proxy_jump: None,
                    forwards: Vec::new(),
                    tags: pending_tags.clone(),
                    landing_dir: pending_dir.clone(),
                    note: note.clone(),
                    pinned: pending_pinned,
                    extra_options: Vec::new(),
                    source: if is_included {
                        HostSource::SshConfigInclude
                    } else {
                        HostSource::SshConfig
                    },
                    tailscale: None,
                    source_file: source_file.to_path_buf(),
                    is_included,
                    line_start: idx,
                    line_end: idx + 1,
                });
            }

            pending_tags.clear();
            pending_dir = None;
            pending_notes.clear();
            pending_pinned = false;
            continue;
        }

        if in_match_block || current_blocks.is_empty() {
            // The comments above described this directive, not a later host.
            pending_tags.clear();
            pending_dir = None;
            pending_notes.clear();
            pending_pinned = false;
            continue;
        }

        let (clean_val, _) = split_inline_comment(value);
        let clean_val = clean_val.trim().to_string();
        for host in &mut current_blocks {
            host.line_end = idx + 1;
            match key_lower.as_str() {
                "hostname" => {
                    if host.hostname.is_none() {
                        host.hostname = Some(clean_val.clone());
                    }
                }
                "user" => {
                    if host.user.is_none() {
                        host.user = Some(clean_val.clone());
                    }
                }
                "port" => {
                    if host.port.is_none()
                        && let Ok(p) = clean_val.parse::<u16>()
                    {
                        host.port = Some(p);
                    }
                }
                "identityfile" => {
                    if host.identity_file.is_none() {
                        host.identity_file = Some(clean_val.trim_matches('"').to_string());
                    }
                }
                "proxyjump" => {
                    if host.proxy_jump.is_none() {
                        host.proxy_jump = Some(clean_val.clone());
                    }
                }
                "localforward" => {
                    host.forwards
                        .push(ForwardRule::new(ForwardKind::Local, clean_val.clone()));
                }
                "remoteforward" => {
                    host.forwards
                        .push(ForwardRule::new(ForwardKind::Remote, clean_val.clone()));
                }
                "dynamicforward" => {
                    host.forwards
                        .push(ForwardRule::new(ForwardKind::Dynamic, clean_val.clone()));
                }
                _ => {
                    host.extra_options
                        .push((key.to_string(), clean_val.clone()));
                }
            }
        }
    }

    finalize_blocks(&mut current_blocks, lines.len(), &mut hosts);

    (hosts, includes)
}

fn finalize_blocks(blocks: &mut Vec<SshHost>, end_line: usize, out: &mut Vec<SshHost>) {
    for mut host in blocks.drain(..) {
        host.line_end = host.line_end.max(end_line.min(host.line_end));
        out.push(host);
    }
}

pub(crate) fn is_wildcard_or_negation(pattern: &str) -> bool {
    pattern.contains('*') || pattern.contains('?') || pattern.starts_with('!')
}

/// Whether the block open before line `idx` goes on after it: `Host`, `Match` or the end of the
/// file is not the next thing that is neither blank nor a comment.
///
/// For OpenSSH a comment never ends a block, wherever it starts on the line.
pub(crate) fn block_goes_on<S: AsRef<str>>(lines: &[S], idx: usize) -> bool {
    lines[idx..]
        .iter()
        .find_map(|line| split_directive(line.as_ref()))
        .is_some_and(|(key, _)| {
            !key.eq_ignore_ascii_case("host") && !key.eq_ignore_ascii_case("match")
        })
}

pub(crate) fn split_directive(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }

    // OpenSSH supports `Key Value`, `Key=Value`, `Key = Value`.
    let mut split_idx = None;
    for (i, ch) in trimmed.char_indices() {
        if ch.is_whitespace() || ch == '=' {
            split_idx = Some(i);
            break;
        }
    }

    let idx = split_idx?;
    let key = &trimmed[..idx];
    let rest = trimmed[idx..].trim_start();
    let value = rest
        .strip_prefix('=')
        .map(str::trim_start)
        .unwrap_or(rest)
        .trim();

    if value.is_empty() {
        return None;
    }
    Some((key, value))
}

/// Split a directive value into `(value_without_comment, Some(trailing_whitespace_and_comment))`.
///
/// Only treats `#` as an inline comment when outside double quotes and preceded by whitespace,
/// preserving exact spacing before `#` so writers can keep inline comments verbatim.
pub(crate) fn split_inline_comment(value: &str) -> (&str, Option<&str>) {
    let mut in_quotes = false;
    let mut ws_start: Option<usize> = None;

    for (i, ch) in value.char_indices() {
        match ch {
            '"' => {
                in_quotes = !in_quotes;
                ws_start = None;
            }
            '#' if !in_quotes => {
                if let Some(cut) = ws_start {
                    return (&value[..cut], Some(&value[cut..]));
                }
                if i == 0 {
                    return ("", Some(value));
                }
            }
            c if c.is_whitespace() && !in_quotes => {
                if ws_start.is_none() {
                    ws_start = Some(i);
                }
            }
            _ => {
                ws_start = None;
            }
        }
    }
    (value, None)
}

pub(crate) fn parse_tags_comment(comment: &str) -> Option<Vec<String>> {
    let lower = comment.to_ascii_lowercase();
    let rest = if lower.starts_with("tags:") {
        &comment[5..]
    } else if lower.starts_with("ethyr-tags:") {
        &comment[11..]
    } else {
        return None;
    };

    let tags: Vec<String> = rest
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(ToString::to_string)
        .collect();
    if tags.is_empty() { None } else { Some(tags) }
}

pub(crate) fn parse_dir_comment(comment: &str) -> Option<String> {
    let lower = comment.to_ascii_lowercase();
    let rest = if lower.starts_with("dir:") {
        &comment[4..]
    } else if lower.starts_with("ethyr-dir:") {
        &comment[10..]
    } else {
        return None;
    };
    super::validate_landing_dir(rest)
        .ok()
        .map(ToString::to_string)
}

pub(crate) fn parse_pinned_comment(comment: &str) -> Option<bool> {
    let lower = comment.to_ascii_lowercase();
    let rest = lower.strip_prefix("pinned:")?.trim();
    match rest {
        "true" | "yes" | "1" => Some(true),
        "false" | "no" | "0" => Some(false),
        _ => None,
    }
}

pub(crate) fn resolve_include_pattern(base_dir: &Path, pattern: &str) -> Vec<PathBuf> {
    let expanded = if pattern.starts_with("~/") || pattern == "~" {
        expand_tilde(pattern)
    } else if Path::new(pattern).is_absolute() {
        PathBuf::from(pattern)
    } else {
        base_dir.join(pattern)
    };

    let pattern_str = expanded.to_string_lossy();
    if !pattern_str.contains('*') && !pattern_str.contains('?') {
        return if expanded.is_file() {
            vec![expanded]
        } else {
            Vec::new()
        };
    }

    // Simple single-level wildcard glob (e.g. ~/.ssh/config.d/* or ~/.ssh/config.d/*.conf)
    let Some(parent) = expanded.parent() else {
        return Vec::new();
    };
    let Some(file_pat) = expanded.file_name().and_then(|s| s.to_str()) else {
        return Vec::new();
    };

    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };

    let mut matched: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|name| simple_glob_match(file_pat, name))
        })
        .collect();
    matched.sort();
    matched
}

fn simple_glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let (mut star_idx, mut match_idx) = (None, 0);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hosts_tags_forwards_and_ignores_wildcards() {
        let cfg = r#"
# Global comment
# tags: prod, web
Host app-prod
    HostName 10.0.1.10
    User deploy
    Port 2222
    IdentityFile ~/.ssh/id_ed25519
    ProxyJump bastion
    LocalForward 8080 127.0.0.1:80
    DynamicForward 1080
    ServerAliveInterval 60

Host *
    ForwardAgent no
"#;
        let (hosts, _) = parse_config_str(cfg, Path::new("/tmp/config"), false);
        assert_eq!(hosts.len(), 1);
        let h = &hosts[0];
        assert_eq!(h.alias, "app-prod");
        assert_eq!(h.hostname.as_deref(), Some("10.0.1.10"));
        assert_eq!(h.user.as_deref(), Some("deploy"));
        assert_eq!(h.port, Some(2222));
        assert_eq!(h.identity_file.as_deref(), Some("~/.ssh/id_ed25519"));
        assert_eq!(h.proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(h.tags, vec!["prod", "web"]);
        assert_eq!(h.forwards.len(), 2);
        assert_eq!(h.forwards[0].kind, ForwardKind::Local);
        assert_eq!(h.forwards[0].spec, "8080 127.0.0.1:80");
        assert_eq!(h.forwards[1].kind, ForwardKind::Dynamic);
        assert_eq!(h.forwards[1].spec, "1080");
        assert_eq!(
            h.extra_options,
            vec![("ServerAliveInterval".to_string(), "60".to_string())]
        );
    }

    #[test]
    fn parses_equals_syntax_and_inline_tags() {
        let cfg = r#"
Host db-staging
    # tags: staging, postgres
    HostName=db.internal
    User = postgres
    Port=5432
"#;
        let (hosts, _) = parse_config_str(cfg, Path::new("/tmp/config"), false);
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].hostname.as_deref(), Some("db.internal"));
        assert_eq!(hosts[0].user.as_deref(), Some("postgres"));
        assert_eq!(hosts[0].port, Some(5432));
        assert_eq!(hosts[0].tags, vec!["staging", "postgres"]);
    }

    #[test]
    fn parses_lazyssh_inline_comment_on_host_line_without_bogus_aliases() {
        let cfg = r#"
Host infra01    #Added by lazyssh
    HostName 192.168.1.28   # LAN IP
    User devops
    Port 22 # default ssh
"#;
        let (hosts, _) = parse_config_str(cfg, Path::new("/tmp/config"), false);
        assert_eq!(hosts.len(), 1);
        let h = &hosts[0];
        assert_eq!(h.alias, "infra01");
        assert_eq!(h.hostname.as_deref(), Some("192.168.1.28"));
        assert_eq!(h.user.as_deref(), Some("devops"));
        assert_eq!(h.port, Some(22));
        assert_eq!(h.note.as_deref(), Some("Added by lazyssh"));
    }

    #[test]
    fn attaches_leading_comment_and_tags_after_blank_line_to_next_host() {
        let cfg = r#"
Host first
    HostName 10.0.0.1

# Gitlab
# tags: git, work
Host gitlab.com
    HostName gitlab.com
    User git
    IdentityFile ~/.ssh/id_ed25519_gitlab
"#;
        let (hosts, _) = parse_config_str(cfg, Path::new("/tmp/config"), false);
        assert_eq!(hosts.len(), 2);

        assert_eq!(hosts[0].alias, "first");
        assert!(hosts[0].tags.is_empty());
        assert!(hosts[0].note.is_none());

        assert_eq!(hosts[1].alias, "gitlab.com");
        assert_eq!(hosts[1].hostname.as_deref(), Some("gitlab.com"));
        assert_eq!(hosts[1].user.as_deref(), Some("git"));
        assert_eq!(
            hosts[1].identity_file.as_deref(),
            Some("~/.ssh/id_ed25519_gitlab")
        );
        assert_eq!(hosts[1].note.as_deref(), Some("Gitlab"));
        assert_eq!(hosts[1].tags, vec!["git", "work"]);
    }

    #[test]
    fn parses_landing_dir_with_spaces_apostrophes_and_tilde_preserving_neighbors() {
        let cfg = r#"
# tags: prod, web
# dir: /srv/my app's dir
Host api-prod
    HostName 192.0.2.10
    User deploy

# dir: ~/work/project
Host dev-box
    HostName 192.0.2.20
    RemoteCommand tmux attach
"#;
        let (hosts, _) = parse_config_str(cfg, Path::new("/tmp/config"), false);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].alias, "api-prod");
        assert_eq!(hosts[0].tags, vec!["prod", "web"]);
        assert_eq!(hosts[0].landing_dir.as_deref(), Some("/srv/my app's dir"));
        assert!(!hosts[0].has_remote_command());

        assert_eq!(hosts[1].alias, "dev-box");
        assert_eq!(hosts[1].landing_dir.as_deref(), Some("~/work/project"));
        assert!(hosts[1].has_remote_command());
    }

    #[test]
    fn a_comment_never_cuts_a_host_block_in_two() {
        let text = "\
Host web
    HostName 10.0.0.1
# the deploy account, not root
    User deploy

# tags: prod
    Port 2222

# tags: dev
Host db
    HostName 10.0.0.2
";
        let hosts = parse_config_str(text, Path::new("/tmp/config"), false).0;
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].user.as_deref(), Some("deploy"));
        assert_eq!(hosts[0].port, Some(2222));
        assert_eq!(hosts[0].tags, ["prod"]);
        assert_eq!(hosts[1].tags, ["dev"]);
        assert_eq!(hosts[1].note, None);
    }

    #[test]
    fn comments_of_global_directives_do_not_describe_the_next_host() {
        let text = "# tags: x\n# my defaults\nForwardAgent no\nHost web\nHost *\n    # keep\n    User me\nHost db\n";
        let hosts = parse_config_str(text, Path::new("/tmp/config"), false).0;
        assert_eq!(hosts.len(), 2);
        for host in hosts {
            assert!(host.tags.is_empty() && host.note.is_none(), "{host:?}");
        }
    }
}
