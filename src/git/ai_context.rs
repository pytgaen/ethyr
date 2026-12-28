use super::*;

/// Format relative `@path` references for AI prompts (Claude Code / Antigravity / Cursor style).
pub fn build_ai_at_paths(paths: &[String], base_dir: &str) -> String {
    paths
        .iter()
        .map(|p| {
            let rel = path_under(p, base_dir).unwrap_or_else(|| p.clone());
            format!("@{rel}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn format_token_estimate(bytes: usize) -> String {
    let tokens = (bytes / 4).max(1);
    if tokens >= 1000 {
        format!("~{:.1}k tokens", tokens as f64 / 1000.0)
    } else {
        format!("~{tokens} tokens")
    }
}

/// Build a Markdown AI context bundle for local staged files (skips directories and binary files,
/// caps total output to `max_total_bytes`). Returns `(markdown, included_files, skipped_count)`.
pub fn build_local_ai_context_bundle(
    paths: &[String],
    base_dir: &str,
    max_total_bytes: usize,
) -> (String, usize, usize) {
    let mut out = String::new();
    let mut included = 0usize;
    let mut skipped = 0usize;

    for raw in paths {
        let p = Path::new(raw);
        let Ok(meta) = std::fs::metadata(p) else {
            skipped += 1;
            continue;
        };
        if !meta.is_file() {
            skipped += 1;
            continue;
        }
        let remaining = max_total_bytes.saturating_sub(out.len());
        if included > 0 && meta.len() as usize > remaining {
            skipped += 1;
            continue;
        }
        let read_limit = if included == 0 {
            max_total_bytes.max(8192)
        } else {
            remaining.max(8192)
        };
        let Ok(bytes) = crate::sftp::local::read_file_limited(p, read_limit) else {
            skipped += 1;
            continue;
        };
        if bytes[..bytes.len().min(8192)].contains(&0) {
            skipped += 1;
            continue;
        }
        let rel = path_under(raw, base_dir).unwrap_or_else(|| raw.clone());
        let lang = p.extension().and_then(|e| e.to_str()).unwrap_or("");
        let text = String::from_utf8_lossy(&bytes);
        let body = if out.len() + text.len() > max_total_bytes {
            let cap = max_total_bytes.saturating_sub(out.len());
            let mut end = cap.min(text.len());
            while end > 0 && !text.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}\n... (truncated)", &text[..end])
        } else {
            text.into_owned()
        };
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!("### `{rel}`\n```{lang}\n{body}"));
        if !body.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n");
        included += 1;
    }

    (out, included, skipped)
}

/// Build a `git diff HEAD` Markdown snippet for the given local staged file paths.
pub fn build_local_git_diff_context(repo_root: &str, paths: &[String]) -> Result<String, String> {
    let root = repo_root.trim_end_matches('/');
    let rels: Vec<String> = paths.iter().filter_map(|p| path_under(p, root)).collect();
    if rels.is_empty() {
        return Err("No staged files belong to the active Git repository".to_string());
    }
    let mut cmd = git_command(Path::new(root), GitMode::ReadOnly);
    cmd.args(["diff", "--no-ext-diff", "--no-textconv"])
        .args(["--ignore-submodules=dirty", "HEAD", "--"])
        .args(&rels);
    let out = cmd.output().map_err(|e| e.to_string())?;
    let diff = String::from_utf8_lossy(&out.stdout).into_owned();
    if diff.trim().is_empty() {
        return Err("No git diff against HEAD for the staged file(s)".to_string());
    }
    Ok(format!("```diff\n{diff}```\n"))
}
