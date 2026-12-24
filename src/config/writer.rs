use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use chrono::Local;

use super::parser::{
    is_wildcard_or_negation, parse_dir_comment, parse_tags_comment, split_directive,
    split_inline_comment,
};
use super::{ForwardRule, HostDraft};

const MAX_BACKUPS: usize = 20;

/// Create a timestamped backup of `config_path` in `<dir>/.ethyr-backups/`.
pub fn backup_config(config_path: &Path) -> anyhow::Result<Option<PathBuf>> {
    if !config_path.exists() {
        return Ok(None);
    }

    let parent = config_path.parent().unwrap_or_else(|| Path::new("."));
    let backup_dir = parent.join(".ethyr-backups");
    fs::create_dir_all(&backup_dir).with_context(|| {
        format!(
            "Failed to create backup directory: {}",
            backup_dir.display()
        )
    })?;

    let stem = config_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config");
    let ts = Local::now().format("%Y%m%d-%H%M%S-%3f");
    let backup_path = backup_dir.join(format!("{stem}.{ts}.bak"));
    fs::copy(config_path, &backup_path).with_context(|| {
        format!(
            "Failed to backup {} to {}",
            config_path.display(),
            backup_path.display()
        )
    })?;

    prune_old_backups(&backup_dir, stem);
    Ok(Some(backup_path))
}

fn prune_old_backups(backup_dir: &Path, stem: &str) {
    let Ok(entries) = fs::read_dir(backup_dir) else {
        return;
    };
    let prefix = format!("{stem}.");
    let mut backups: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(&prefix) && n.ends_with(".bak"))
        })
        .collect();
    backups.sort();
    if backups.len() > MAX_BACKUPS {
        for old in &backups[..backups.len() - MAX_BACKUPS] {
            let _ = fs::remove_file(old);
        }
    }
}

/// Add a new host or non-destructively update an existing host block in `config_path`.
/// Returns the backup path (if a backup was created).
pub fn upsert_host(
    config_path: &Path,
    original_alias: Option<&str>,
    draft: &HostDraft,
) -> anyhow::Result<Option<PathBuf>> {
    draft.validate().map_err(|e| anyhow::anyhow!(e))?;

    let existing = if config_path.exists() {
        fs::read_to_string(config_path)
            .with_context(|| format!("Failed to read {}", config_path.display()))?
    } else {
        String::new()
    };

    let updated = if let Some(orig) = original_alias {
        update_host_in_str(&existing, orig, draft)?
    } else {
        insert_host_in_str(&existing, draft)?
    };

    let backup = backup_config(config_path)?;
    write_config_atomic(config_path, &updated)?;
    Ok(backup)
}

/// Delete a host block from `config_path` while preserving surrounding comments and hosts.
pub fn delete_host(config_path: &Path, alias: &str) -> anyhow::Result<Option<PathBuf>> {
    let existing = fs::read_to_string(config_path)
        .with_context(|| format!("Failed to read {}", config_path.display()))?;
    let updated = delete_host_in_str(&existing, alias)?;
    let backup = backup_config(config_path)?;
    write_config_atomic(config_path, &updated)?;
    Ok(backup)
}

/// Add a `LocalForward` / `RemoteForward` / `DynamicForward` directive to a host block.
pub fn add_forward(
    config_path: &Path,
    alias: &str,
    rule: &ForwardRule,
) -> anyhow::Result<Option<PathBuf>> {
    let existing = fs::read_to_string(config_path)
        .with_context(|| format!("Failed to read {}", config_path.display()))?;
    let updated = add_forward_in_str(&existing, alias, rule)?;
    let backup = backup_config(config_path)?;
    write_config_atomic(config_path, &updated)?;
    Ok(backup)
}

/// Remove a matching forward directive from a host block.
pub fn remove_forward(
    config_path: &Path,
    alias: &str,
    rule: &ForwardRule,
) -> anyhow::Result<Option<PathBuf>> {
    let existing = fs::read_to_string(config_path)
        .with_context(|| format!("Failed to read {}", config_path.display()))?;
    let updated = remove_forward_in_str(&existing, alias, rule)?;
    let backup = backup_config(config_path)?;
    write_config_atomic(config_path, &updated)?;
    Ok(backup)
}

/// Non-destructively set or update `IdentityFile` on an existing host block.
pub fn set_identity_file(
    config_path: &Path,
    alias: &str,
    identity_file: &str,
) -> anyhow::Result<Option<PathBuf>> {
    let existing = fs::read_to_string(config_path)
        .with_context(|| format!("Failed to read {}", config_path.display()))?;
    let updated = set_identity_file_in_str(&existing, alias, identity_file)?;
    let backup = backup_config(config_path)?;
    write_config_atomic(config_path, &updated)?;
    Ok(backup)
}

pub fn set_identity_file_in_str(
    content: &str,
    alias: &str,
    identity_file: &str,
) -> anyhow::Result<String> {
    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let Some((start, end)) = find_host_block(&lines, alias) else {
        bail!("Host '{alias}' not found");
    };
    let indent = detect_indent(&lines[start..end]);
    let mut content_end = end;
    while content_end > start + 1 && lines[content_end - 1].trim().is_empty() {
        content_end -= 1;
    }

    let mut block = lines[start..content_end].to_vec();
    apply_directive(
        &mut block,
        &indent,
        "IdentityFile",
        Some(identity_file.trim()),
    );
    lines.splice(start..content_end, block);
    Ok(join_lines(&lines))
}

/// Backup `config_path` and atomically write raw content edited by the user.
pub fn write_raw_config_with_backup(
    config_path: &Path,
    content: &str,
) -> anyhow::Result<Option<PathBuf>> {
    let backup = backup_config(config_path)?;
    write_config_atomic(config_path, content)?;
    Ok(backup)
}

fn write_config_atomic(config_path: &Path, content: &str) -> anyhow::Result<()> {
    let parent = config_path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".ethyr-config-")
        .suffix(".tmp")
        .tempfile_in(parent)
        .with_context(|| format!("Failed to create temp file in {}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = tmp
            .as_file()
            .set_permissions(fs::Permissions::from_mode(0o600));
    }
    tmp.write_all(content.as_bytes())
        .with_context(|| format!("Failed to write temp config for {}", config_path.display()))?;
    tmp.as_file()
        .sync_all()
        .with_context(|| format!("Failed to sync temp config for {}", config_path.display()))?;
    tmp.persist(config_path).map_err(|e| {
        anyhow::anyhow!(
            "Failed to atomically replace {}: {}",
            config_path.display(),
            e.error
        )
    })?;
    Ok(())
}

/// Find `(start_line, end_line_exclusive)` of a single-alias `Host <alias>` block,
/// matching `config::parser`'s block boundary rules:
/// an unindented `# ...` comment or any `# ...` comment after a blank line belongs
/// to the *next* block and terminates the current block immediately before it.
fn find_host_block(lines: &[String], alias: &str) -> Option<(usize, usize)> {
    let mut start = None;
    let mut saw_blank = false;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();

        if let Some(s) = start {
            if trimmed.is_empty() {
                saw_blank = true;
                continue;
            }
            if trimmed.starts_with('#') {
                let is_indented = line.starts_with(char::is_whitespace);
                if saw_blank || !is_indented {
                    return Some((s, idx));
                }
                continue;
            }
            saw_blank = false;
            if let Some((key, _)) = split_directive(line) {
                let key_l = key.to_ascii_lowercase();
                if key_l == "host" || key_l == "match" {
                    return Some((s, idx));
                }
            }
            continue;
        }

        if let Some((key, value)) = split_directive(line)
            && key.eq_ignore_ascii_case("host")
        {
            let (hosts_part, _) = split_inline_comment(value);
            let aliases: Vec<&str> = hosts_part.split_whitespace().collect();
            if aliases.len() == 1 && aliases[0] == alias {
                start = Some(idx);
                saw_blank = false;
            }
        }
    }

    start.map(|s| (s, lines.len()))
}

fn find_first_wildcard_host(lines: &[String]) -> Option<usize> {
    for (idx, line) in lines.iter().enumerate() {
        if let Some((key, value)) = split_directive(line)
            && key.eq_ignore_ascii_case("host")
            && split_inline_comment(value)
                .0
                .split_whitespace()
                .any(is_wildcard_or_negation)
        {
            return Some(idx);
        }
    }
    None
}

fn detect_indent(block_lines: &[String]) -> String {
    for line in block_lines.iter().skip(1) {
        let trimmed = line.trim();
        if !trimmed.is_empty() && !trimmed.starts_with('#') {
            let indent: String = line.chars().take_while(|c| c.is_whitespace()).collect();
            if !indent.is_empty() {
                return indent;
            }
        }
    }
    "    ".to_string()
}

pub fn insert_host_in_str(content: &str, draft: &HostDraft) -> anyhow::Result<String> {
    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    if find_host_block(&lines, draft.alias.trim()).is_some() {
        bail!("Host '{}' already exists in config", draft.alias.trim());
    }

    let block = render_new_host_block(draft);

    if let Some(wild_idx) = find_first_wildcard_host(&lines) {
        let mut insert_at = wild_idx;
        // Keep comments attached to Host * above it.
        while insert_at > 0 && lines[insert_at - 1].trim().starts_with('#') {
            insert_at -= 1;
        }
        let mut snippet = Vec::new();
        if insert_at > 0 && !lines[insert_at - 1].trim().is_empty() {
            snippet.push(String::new());
        }
        snippet.extend(block);
        snippet.push(String::new());
        lines.splice(insert_at..insert_at, snippet);
    } else {
        if !lines.is_empty() && !lines.last().is_some_and(|l| l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.extend(block);
    }

    Ok(join_lines(&lines))
}

pub fn update_host_in_str(
    content: &str,
    original_alias: &str,
    draft: &HostDraft,
) -> anyhow::Result<String> {
    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let Some((start, end)) = find_host_block(&lines, original_alias) else {
        bail!("Host '{original_alias}' not found (multi-alias blocks cannot be edited directly)");
    };

    if draft.alias.trim() != original_alias && find_host_block(&lines, draft.alias.trim()).is_some()
    {
        bail!("Host '{}' already exists in config", draft.alias.trim());
    }

    let indent = detect_indent(&lines[start..end]);

    // Trim trailing blank lines from the editable slice so newly inserted directives stay inside the block.
    let mut content_end = end;
    while content_end > start + 1 && lines[content_end - 1].trim().is_empty() {
        content_end -= 1;
    }

    let mut block: Vec<String> = lines[start..content_end].to_vec();
    let host_comment_suffix = split_directive(&block[0])
        .and_then(|(_, v)| split_inline_comment(v).1)
        .unwrap_or("")
        .to_string();
    block[0] = format!("Host {}{host_comment_suffix}", draft.alias.trim());

    let port_val = draft
        .parsed_port()
        .map_err(|e| anyhow::anyhow!(e))?
        .map(|p| p.to_string());

    let desired: [(&str, Option<String>); 5] = [
        ("HostName", non_empty(&draft.hostname)),
        ("User", non_empty(&draft.user)),
        ("Port", port_val),
        ("IdentityFile", non_empty(&draft.identity_file)),
        ("ProxyJump", non_empty(&draft.proxy_jump)),
    ];

    for (directive, maybe_val) in desired {
        apply_directive(&mut block, &indent, directive, maybe_val.as_deref());
    }

    // Update `# tags:` comment either immediately above the Host block or inside it.
    let tags = draft.parsed_tags();
    let mut updated_inline_tags = false;
    let mut tag_line_indices = Vec::new();
    for (i, line) in block.iter().enumerate().skip(1) {
        if let Some(comment) = line.trim().strip_prefix('#')
            && parse_tags_comment(comment.trim()).is_some()
        {
            tag_line_indices.push(i);
        }
    }

    if !tag_line_indices.is_empty() {
        if tags.is_empty() {
            for &i in tag_line_indices.iter().rev() {
                block.remove(i);
            }
        } else {
            block[tag_line_indices[0]] = format!("{indent}# tags: {}", tags.join(", "));
            for &i in tag_line_indices.iter().skip(1).rev() {
                block.remove(i);
            }
        }
        updated_inline_tags = true;
    }

    // Check leading comment lines immediately above `start` (without crossing a blank line)
    let mut above_tag_idx = None;
    let mut scan = start;
    while scan > 0 {
        let trimmed = lines[scan - 1].trim();
        let Some(comment) = trimmed.strip_prefix('#') else {
            break;
        };
        if parse_tags_comment(comment.trim()).is_some() {
            above_tag_idx = Some(scan - 1);
            break;
        }
        scan -= 1;
    }

    if let Some(idx) = above_tag_idx {
        if tags.is_empty() {
            lines.splice(start..content_end, block);
            lines.remove(idx);
            let updated_str = join_lines(&lines);
            return update_landing_dir_in_str(&updated_str, draft.alias.trim(), draft);
        } else {
            lines[idx] = format!("# tags: {}", tags.join(", "));
            lines.splice(start..content_end, block);
            let updated_str = join_lines(&lines);
            return update_landing_dir_in_str(&updated_str, draft.alias.trim(), draft);
        }
    }

    if !updated_inline_tags && !tags.is_empty() {
        block.insert(1, format!("{indent}# tags: {}", tags.join(", ")));
    }

    lines.splice(start..content_end, block);
    let updated_str = join_lines(&lines);
    update_landing_dir_in_str(&updated_str, draft.alias.trim(), draft)
}

fn update_landing_dir_in_str(
    content: &str,
    alias: &str,
    draft: &HostDraft,
) -> anyhow::Result<String> {
    let landing_dir = draft.parsed_landing_dir().map_err(|e| anyhow::anyhow!(e))?;
    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let Some((start, end)) = find_host_block(&lines, alias) else {
        return Ok(content.to_string());
    };
    let indent = detect_indent(&lines[start..end]);
    let mut content_end = end;
    while content_end > start + 1 && lines[content_end - 1].trim().is_empty() {
        content_end -= 1;
    }

    // Check inline `# dir:` inside block
    let mut inline_idx = None;
    for (i, line) in lines.iter().enumerate().take(content_end).skip(start + 1) {
        if let Some(c) = line.trim().strip_prefix('#')
            && parse_dir_comment(c.trim()).is_some()
        {
            inline_idx = Some(i);
            break;
        }
    }

    // Check leading `# dir:` immediately above block (without crossing a blank line)
    let mut above_idx = None;
    let mut scan = start;
    while scan > 0 {
        let trimmed = lines[scan - 1].trim();
        let Some(c) = trimmed.strip_prefix('#') else {
            break;
        };
        if parse_dir_comment(c.trim()).is_some() {
            above_idx = Some(scan - 1);
            break;
        }
        scan -= 1;
    }

    match landing_dir {
        Some(dir) => {
            if let Some(idx) = inline_idx {
                lines[idx] = format!("{indent}# dir: {dir}");
            } else if let Some(idx) = above_idx {
                lines[idx] = format!("# dir: {dir}");
            } else {
                lines.insert(start, format!("# dir: {dir}"));
            }
        }
        None => {
            if let Some(idx) = inline_idx {
                lines.remove(idx);
            } else if let Some(idx) = above_idx {
                lines.remove(idx);
            }
        }
    }
    Ok(join_lines(&lines))
}

pub fn delete_host_in_str(content: &str, alias: &str) -> anyhow::Result<String> {
    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let Some((mut start, end)) = find_host_block(&lines, alias) else {
        bail!("Host '{alias}' not found");
    };

    // Also remove an immediately preceding `# tags:`, `# dir:`, or `# pinned:` comment belonging to this host.
    while start > 0 {
        let trimmed = lines[start - 1].trim();
        if let Some(c) = trimmed.strip_prefix('#') {
            let c = c.trim();
            if parse_tags_comment(c).is_some()
                || parse_dir_comment(c).is_some()
                || c.to_ascii_lowercase().starts_with("pinned:")
            {
                start -= 1;
                continue;
            }
        }
        break;
    }

    lines.drain(start..end);

    // Collapse accidental leading blank lines or triple blank lines.
    while lines.first().is_some_and(|l| l.trim().is_empty()) {
        lines.remove(0);
    }

    Ok(join_lines(&lines))
}

pub fn add_forward_in_str(
    content: &str,
    alias: &str,
    rule: &ForwardRule,
) -> anyhow::Result<String> {
    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let Some((start, end)) = find_host_block(&lines, alias) else {
        bail!("Host '{alias}' not found");
    };

    let indent = detect_indent(&lines[start..end]);
    let mut content_end = end;
    while content_end > start + 1 && lines[content_end - 1].trim().is_empty() {
        content_end -= 1;
    }

    // Avoid exact duplicate
    let directive = rule.kind.ssh_directive();
    for line in &lines[start + 1..content_end] {
        if let Some((k, v)) = split_directive(line)
            && k.eq_ignore_ascii_case(directive)
            && split_inline_comment(v).0.trim() == rule.spec.trim()
        {
            bail!("Forward rule already exists on '{alias}'");
        }
    }

    lines.insert(content_end, format!("{indent}{directive} {}", rule.spec));
    Ok(join_lines(&lines))
}

pub fn remove_forward_in_str(
    content: &str,
    alias: &str,
    rule: &ForwardRule,
) -> anyhow::Result<String> {
    let mut lines: Vec<String> = content.lines().map(ToString::to_string).collect();
    let Some((start, end)) = find_host_block(&lines, alias) else {
        bail!("Host '{alias}' not found");
    };

    let directive = rule.kind.ssh_directive();
    let mut target_idx = None;
    for (offset, line) in lines[start + 1..end].iter().enumerate() {
        if let Some((k, v)) = split_directive(line)
            && k.eq_ignore_ascii_case(directive)
            && split_inline_comment(v).0.trim() == rule.spec.trim()
        {
            target_idx = Some(start + 1 + offset);
            break;
        }
    }

    let Some(idx) = target_idx else {
        bail!("Forward rule not found on '{alias}'");
    };

    lines.remove(idx);
    Ok(join_lines(&lines))
}

fn apply_directive(block: &mut Vec<String>, indent: &str, directive: &str, value: Option<&str>) {
    let mut found_idx = None;
    for (i, line) in block.iter().enumerate().skip(1) {
        if let Some((k, _)) = split_directive(line)
            && k.eq_ignore_ascii_case(directive)
        {
            found_idx = Some(i);
            break;
        }
    }

    match (found_idx, value) {
        (Some(i), Some(val)) => {
            let comment_suffix = split_directive(&block[i])
                .and_then(|(_, v)| split_inline_comment(v).1)
                .unwrap_or("")
                .to_string();
            block[i] = format!("{indent}{directive} {val}{comment_suffix}");
        }
        (Some(i), None) => {
            block.remove(i);
        }
        (None, Some(val)) => {
            block.push(format!("{indent}{directive} {val}"));
        }
        (None, None) => {}
    }
}

fn render_new_host_block(draft: &HostDraft) -> Vec<String> {
    let mut out = Vec::new();
    let tags = draft.parsed_tags();
    if !tags.is_empty() {
        out.push(format!("# tags: {}", tags.join(", ")));
    }
    if let Ok(Some(dir)) = draft.parsed_landing_dir() {
        out.push(format!("# dir: {dir}"));
    }
    out.push(format!("Host {}", draft.alias.trim()));
    if let Some(v) = non_empty(&draft.hostname) {
        out.push(format!("    HostName {v}"));
    }
    if let Some(v) = non_empty(&draft.user) {
        out.push(format!("    User {v}"));
    }
    if let Ok(Some(port)) = draft.parsed_port() {
        out.push(format!("    Port {port}"));
    }
    if let Some(v) = non_empty(&draft.identity_file) {
        out.push(format!("    IdentityFile {v}"));
    }
    if let Some(v) = non_empty(&draft.proxy_jump) {
        out.push(format!("    ProxyJump {v}"));
    }
    out
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn join_lines(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut s = lines.join("\n");
    if !s.ends_with('\n') {
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ForwardKind;

    #[test]
    fn lossless_update_preserves_unknown_directives_and_comments() {
        let original = r#"# My header comment
# tags: prod
Host web-1
    # Important server
    HostName 192.168.1.10
    User ubuntu
    ServerAliveInterval 30
    ForwardAgent yes

Host *
    IdentitiesOnly yes
"#;
        let draft = HostDraft {
            alias: "web-1".into(),
            hostname: "192.168.1.20".into(),
            user: "deploy".into(),
            port: "2222".into(),
            identity_file: "~/.ssh/prod_key".into(),
            proxy_jump: "bastion".into(),
            tags: "prod, edge".into(),
            landing_dir: String::new(),
        };

        let updated = update_host_in_str(original, "web-1", &draft).unwrap();
        assert!(updated.contains("# My header comment"));
        assert!(updated.contains("# Important server"));
        assert!(updated.contains("ServerAliveInterval 30"));
        assert!(updated.contains("ForwardAgent yes"));
        assert!(updated.contains("HostName 192.168.1.20"));
        assert!(updated.contains("User deploy"));
        assert!(updated.contains("Port 2222"));
        assert!(updated.contains("ProxyJump bastion"));
        assert!(updated.contains("# tags: prod, edge"));
        assert!(updated.contains("Host *\n    IdentitiesOnly yes"));
    }

    #[test]
    fn inserts_new_host_before_wildcard_block() {
        let original = "Host *\n    ServerAliveInterval 60\n";
        let draft = HostDraft {
            alias: "api".into(),
            hostname: "api.example.com".into(),
            user: "root".into(),
            ..Default::default()
        };
        let updated = insert_host_in_str(original, &draft).unwrap();
        let api_pos = updated.find("Host api").unwrap();
        let wild_pos = updated.find("Host *").unwrap();
        assert!(api_pos < wild_pos);
    }

    #[test]
    fn adds_and_removes_forward_rule() {
        let original = "Host db\n    HostName 10.0.0.5\n    User postgres\n";
        let rule = ForwardRule::new(ForwardKind::Local, "5432 127.0.0.1:5432");
        let with_fwd = add_forward_in_str(original, "db", &rule).unwrap();
        assert!(with_fwd.contains("LocalForward 5432 127.0.0.1:5432"));

        let without_fwd = remove_forward_in_str(&with_fwd, "db", &rule).unwrap();
        assert!(!without_fwd.contains("LocalForward"));
        assert!(without_fwd.contains("HostName 10.0.0.5"));
    }

    #[test]
    fn backup_creates_file_in_backup_dir() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        fs::write(&cfg, "Host test\n    HostName 127.0.0.1\n").unwrap();

        let bak = backup_config(&cfg).unwrap().unwrap();
        assert!(bak.exists());
        assert_eq!(
            fs::read_to_string(&bak).unwrap(),
            "Host test\n    HostName 127.0.0.1\n"
        );
    }

    #[test]
    fn sets_identity_file_losslessly() {
        let original = "# comment\nHost box\n    HostName 10.0.0.2\n    ServerAliveInterval 30\n";
        let updated = set_identity_file_in_str(original, "box", "~/.ssh/id_ed25519_box").unwrap();
        assert!(updated.contains("# comment"));
        assert!(updated.contains("ServerAliveInterval 30"));
        assert!(updated.contains("    IdentityFile ~/.ssh/id_ed25519_box"));

        let replaced = set_identity_file_in_str(&updated, "box", "~/.ssh/id_ed25519").unwrap();
        assert!(replaced.contains("    IdentityFile ~/.ssh/id_ed25519"));
        assert!(!replaced.contains("id_ed25519_box"));
    }

    #[test]
    fn preserves_inline_comments_on_host_and_directives_when_editing() {
        let original = "Host infra01    #Added by lazyssh\n    HostName 192.168.1.28 # LAN\n    User devops\n    Port 22\n";
        let draft = HostDraft {
            alias: "infra01".into(),
            hostname: "192.168.1.29".into(),
            user: "devops".into(),
            port: "22".into(),
            ..Default::default()
        };
        let updated = update_host_in_str(original, "infra01", &draft).unwrap();
        assert!(updated.contains("Host infra01    #Added by lazyssh"));
        assert!(updated.contains("    HostName 192.168.1.29 # LAN"));

        let deleted = delete_host_in_str(original, "infra01").unwrap();
        assert!(deleted.trim().is_empty());
    }

    #[test]
    fn editing_or_deleting_host_preserves_neighbor_leading_tags_and_comments() {
        let original = "\
# tags: dev
Host api-dev
    HostName dev.example.test
    User alice

# tags: prod
# Production API
Host api-prod
    HostName prod.example.test
    User deploy
";
        let hosts =
            crate::config::parser::parse_config_str(original, Path::new("/tmp/config"), false).0;
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].tags, vec!["dev"]);
        assert_eq!(hosts[1].tags, vec!["prod"]);

        // Saving api-dev without changing any field must leave api-prod's tags untouched.
        let draft = hosts[0].to_draft();
        let updated = update_host_in_str(original, "api-dev", &draft).unwrap();
        let reparsed =
            crate::config::parser::parse_config_str(&updated, Path::new("/tmp/config"), false).0;
        assert_eq!(reparsed.len(), 2);
        assert_eq!(reparsed[0].alias, "api-dev");
        assert_eq!(reparsed[0].tags, vec!["dev"]);
        assert_eq!(reparsed[1].alias, "api-prod");
        assert_eq!(reparsed[1].tags, vec!["prod"]);
        assert_eq!(reparsed[1].note.as_deref(), Some("Production API"));

        // Deleting api-dev must also preserve api-prod's leading `# tags: prod` and note.
        let after_delete = delete_host_in_str(original, "api-dev").unwrap();
        let remaining =
            crate::config::parser::parse_config_str(&after_delete, Path::new("/tmp/config"), false)
                .0;
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].alias, "api-prod");
        assert_eq!(remaining[0].tags, vec!["prod"]);
        assert_eq!(remaining[0].note.as_deref(), Some("Production API"));
    }

    #[test]
    fn write_config_atomic_replaces_file_with_0600_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config");
        fs::write(&cfg, "Host old\n    HostName 1.1.1.1\n").unwrap();

        write_config_atomic(&cfg, "Host new\n    HostName 2.2.2.2\n").unwrap();
        assert_eq!(
            fs::read_to_string(&cfg).unwrap(),
            "Host new\n    HostName 2.2.2.2\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&cfg).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        // No leftover `.tmp` files in the directory.
        let leftovers: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn updates_and_preserves_landing_dir_without_clobbering_adjacent_host() {
        let original = "\
# tags: dev
# dir: /srv/dev app
Host api-dev
    HostName 10.0.0.1
    User dev

# tags: prod
# dir: /srv/prod's app
Host api-prod
    HostName 10.0.0.2
    User deploy
";
        let hosts =
            crate::config::parser::parse_config_str(original, Path::new("/tmp/config"), false).0;
        let mut draft = hosts[0].to_draft();
        draft.landing_dir = "~/projects/dev app".into();

        let updated = update_host_in_str(original, "api-dev", &draft).unwrap();
        let reparsed =
            crate::config::parser::parse_config_str(&updated, Path::new("/tmp/config"), false).0;
        assert_eq!(reparsed.len(), 2);
        assert_eq!(
            reparsed[0].landing_dir.as_deref(),
            Some("~/projects/dev app")
        );
        assert_eq!(reparsed[1].landing_dir.as_deref(), Some("/srv/prod's app"));
        assert_eq!(reparsed[1].tags, vec!["prod"]);

        // Deleting api-dev preserves api-prod's `# tags:` and `# dir:`
        let after_del = delete_host_in_str(&updated, "api-dev").unwrap();
        let rem =
            crate::config::parser::parse_config_str(&after_del, Path::new("/tmp/config"), false).0;
        assert_eq!(rem.len(), 1);
        assert_eq!(rem[0].alias, "api-prod");
        assert_eq!(rem[0].landing_dir.as_deref(), Some("/srv/prod's app"));
        assert_eq!(rem[0].tags, vec!["prod"]);
    }
}
