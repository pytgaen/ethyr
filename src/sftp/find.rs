use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::bail;
use chrono::DateTime;

use crate::ssh::options::{HostKeyPolicy, NO_FORWARDS};

use super::transport::SharedConnection;
use super::{FileEntry, format_unix_mode, glob_match_with_case};

pub const DEFAULT_MAX_FIND_RESULTS: usize = 2000;
const MAX_GREP_FILE_BYTES: u64 = 4 * 1024 * 1024;
const IGNORED_DIRS: &[&str] = &[".git", "target", "node_modules", ".venv", "__pycache__"];

#[derive(Debug, Clone)]
pub struct FindQuery {
    pub name_glob: String,
    pub content_query: String,
    pub include_hidden: bool,
    pub case_sensitive: bool,
    pub skip_ignored: bool,
    pub max_results: usize,
}

impl Default for FindQuery {
    fn default() -> Self {
        Self {
            name_glob: String::new(),
            content_query: String::new(),
            include_hidden: false,
            case_sensitive: false,
            skip_ignored: true,
            max_results: DEFAULT_MAX_FIND_RESULTS,
        }
    }
}

impl FindQuery {
    pub fn summary_label(&self) -> String {
        let name = self.name_glob.trim();
        let content = self.content_query.trim();
        match (name.is_empty(), content.is_empty()) {
            (false, false) => format!("{name} / \"{content}\""),
            (false, true) => name.to_string(),
            (true, false) => format!("\"{content}\""),
            (true, true) => "*".to_string(),
        }
    }

    pub fn effective_name_pattern(&self) -> Option<String> {
        let trimmed = self.name_glob.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.contains('*')
            || trimmed.contains('?')
            || trimmed.contains('[')
            || trimmed.contains('{')
        {
            Some(trimmed.to_string())
        } else {
            Some(format!("*{trimmed}*"))
        }
    }

    pub fn matches_name(&self, name: &str) -> bool {
        let Some(pat) = self.effective_name_pattern() else {
            return true;
        };
        glob_match_with_case(&pat, name, self.case_sensitive)
    }
}

#[derive(Debug, Clone)]
pub struct PanelizedView {
    pub label: String,
    pub entries: Vec<FileEntry>,
    pub truncated: bool,
}

/// Recursively search `root` locally according to `query`, returning `FileEntry` items whose
/// `name` is the relative path from `root` and whose `path` is the full path on disk.
pub fn local_find(
    root: &Path,
    query: &FindQuery,
    cancel: &AtomicBool,
) -> anyhow::Result<(Vec<FileEntry>, bool)> {
    let want_content = !query.content_query.trim().is_empty();
    let content_needle = if query.case_sensitive {
        query.content_query.trim().to_string()
    } else {
        query.content_query.trim().to_lowercase()
    };
    let limit = query.max_results.max(1);

    let mut results = Vec::new();
    let mut truncated = false;
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            bail!("Search cancelled");
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let mut children: Vec<_> = rd.flatten().collect();
        children.sort_by_key(|e| e.file_name());

        for item in children {
            if cancel.load(Ordering::Relaxed) {
                bail!("Search cancelled");
            }
            let file_name = item.file_name().to_string_lossy().to_string();
            if !query.include_hidden && file_name.starts_with('.') {
                continue;
            }
            let path = item.path();
            let Ok(sym_meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            let is_symlink = sym_meta.file_type().is_symlink();
            let meta = fs::metadata(&path).ok();
            let is_dir = meta.as_ref().is_some_and(|m| m.is_dir());

            if is_dir && !is_symlink {
                if query.skip_ignored && IGNORED_DIRS.contains(&file_name.as_str()) {
                    continue;
                }
                stack.push(path.clone());
            }

            // Content grep only matches regular files.
            if want_content && (is_dir || is_symlink) {
                continue;
            }

            let mut rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_string();
            if cfg!(windows) {
                // As on a server, and as patterns are written.
                rel = rel.replace('\\', "/");
            }
            if !query.matches_name(&file_name) && !query.matches_name(&rel) {
                continue;
            }

            let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
            if want_content
                && !file_contains_text(&path, size, &content_needle, query.case_sensitive)
            {
                continue;
            }

            if results.len() >= limit {
                truncated = true;
                return Ok((results, truncated));
            }

            let modified = meta
                .as_ref()
                .and_then(|m| m.modified().ok())
                .map(DateTime::from);
            #[cfg(unix)]
            let mode = {
                use std::os::unix::fs::PermissionsExt;
                meta.as_ref().map(|m| m.permissions().mode()).unwrap_or(0)
            };
            #[cfg(not(unix))]
            let mode = if is_dir { 0o755 } else { 0o644 };

            results.push(FileEntry {
                name: rel,
                path: path.to_string_lossy().to_string(),
                is_dir,
                is_symlink,
                is_parent: false,
                is_hidden_summary: false,
                size,
                disk_usage: Some(crate::sftp::local::allocated_bytes(&sym_meta)),
                modified,
                mode,
                permissions: format_unix_mode(mode, is_dir, is_symlink),
            });
        }
    }

    results.sort_by_key(|a| a.name.to_lowercase());
    Ok((results, truncated))
}

fn file_contains_text(path: &Path, size: u64, needle: &str, case_sensitive: bool) -> bool {
    if size == 0 || size > MAX_GREP_FILE_BYTES {
        return false;
    }
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut buf = Vec::with_capacity(size.min(64 * 1024) as usize);
    if file.read_to_end(&mut buf).is_err() {
        return false;
    }
    if buf[..buf.len().min(8192)].contains(&0) {
        return false;
    }
    let text = String::from_utf8_lossy(&buf);
    if case_sensitive {
        text.contains(needle)
    } else {
        text.to_lowercase().contains(needle)
    }
}

use crate::ssh::sh_quote;

/// Recursively search a remote directory via SSH (`find`, plus `grep -I -l` if content is set).
pub async fn remote_find(
    config_path: Option<&Path>,
    ssh_target: &crate::ssh::route::SshTarget,
    host_key_policy: HostKeyPolicy,
    shared: Option<&SharedConnection>,
    root_dir: &str,
    query: &FindQuery,
) -> Result<(Vec<FileEntry>, bool), String> {
    let limit = query.max_results.max(1);
    let safe_root = if root_dir.starts_with(['-', '!', '(', ')']) {
        format!("./{root_dir}")
    } else {
        root_dir.to_string()
    };
    let root_q = sh_quote(&safe_root);
    let mut parts = vec![format!("find {root_q}")];

    // Prune ignored or hidden directories cleanly before descending.
    let mut prunes = Vec::new();
    if query.skip_ignored {
        for dir in IGNORED_DIRS {
            prunes.push(format!("-name {}", sh_quote(dir)));
        }
    }
    if !query.include_hidden {
        prunes.push("-name '.*'".to_string());
    }
    if !prunes.is_empty() {
        parts.push(format!(
            "\\( -mindepth 1 -type d \\( {} \\) -prune \\) -o",
            prunes.join(" -o ")
        ));
    }

    parts.push("\\( -mindepth 1".to_string());
    if !query.include_hidden {
        parts.push("! -name '.*'".to_string());
    }
    let want_content = !query.content_query.trim().is_empty();
    if want_content {
        parts.push("-type f".to_string());
    }
    if let Some(pat) = query.effective_name_pattern() {
        // Basic brace expansion for POSIX find: split `{a,b}` into `-o` clauses.
        let alts = expand_simple_braces(&pat);
        let flag = if query.case_sensitive {
            "-name"
        } else {
            "-iname"
        };
        if alts.len() == 1 {
            parts.push(format!("{flag} {}", sh_quote(&alts[0])));
        } else {
            let group: Vec<String> = alts
                .iter()
                .map(|a| format!("{flag} {}", sh_quote(a)))
                .collect();
            parts.push(format!("\\( {} \\)", group.join(" -o ")));
        }
    }

    if want_content {
        let gflag = if query.case_sensitive {
            "-IlF"
        } else {
            "-IliF"
        };
        let needle_q = sh_quote(query.content_query.trim());
        parts.push(format!(
            "-exec grep {gflag} -- {needle_q} {{}} + \\) 2>/dev/null | head -n {}",
            limit + 1
        ));
    } else {
        parts.push(format!("-print \\) 2>/dev/null | head -n {}", limit + 1));
    }

    let script = parts.join(" ");

    let mut cmd = tokio::process::Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    ssh_target.apply_tokio_option(&mut cmd);
    cmd.args(NO_FORWARDS);
    cmd.args(host_key_policy.ssh_args());
    cmd.args(["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=8"]);
    if let Some(shared) = shared {
        cmd.arg("-o")
            .arg("ControlMaster=auto")
            .arg("-o")
            .arg(format!("ControlPath={}", shared.socket().display()));
    }
    cmd.arg("--").arg(&ssh_target.dest).arg(script);

    let output = match crate::ssh::run_capped_output(
        &mut cmd,
        Duration::from_secs(30),
        8 * 1024 * 1024,
        128 * 1024,
    )
    .await
    {
        Ok(out) => out,
        Err(crate::ssh::CappedCmdError::Timeout) => {
            return Err("Remote search timed out".to_string());
        }
        Err(err) => return Err(format!("ssh error: {err}")),
    };

    let stdout = String::from_utf8_lossy(&output.stdout);
    if !output.status.success() && stdout.trim().is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr.lines().next().unwrap_or("").trim();
        if !first.is_empty() || output.status.code() == Some(255) {
            return Err(if first.is_empty() {
                format!(
                    "Remote search failed (exit {})",
                    output.status.code().unwrap_or(-1)
                )
            } else {
                first.to_string()
            });
        }
    }
    Ok(parse_remote_find_output(root_dir, &stdout, limit))
}

fn expand_simple_braces(pat: &str) -> Vec<String> {
    let Some(open) = pat.find('{') else {
        return vec![pat.to_string()];
    };
    let rest = &pat[open + 1..];
    let Some(close_rel) = rest.find('}') else {
        return vec![pat.to_string()];
    };
    let prefix = &pat[..open];
    let body = &rest[..close_rel];
    let suffix = &rest[close_rel + 1..];
    body.split(',')
        .map(|part| format!("{prefix}{part}{suffix}"))
        .collect()
}

pub fn parse_remote_find_output(
    root_dir: &str,
    stdout: &str,
    limit: usize,
) -> (Vec<FileEntry>, bool) {
    let root_trim = root_dir.trim_end_matches('/');
    let mut entries = Vec::new();
    let mut truncated = false;

    for line in stdout.lines() {
        let path = line.trim();
        if path.is_empty() || path == root_dir || path == root_trim {
            continue;
        }
        if entries.len() >= limit {
            truncated = true;
            break;
        }
        let rel = if root_trim.is_empty() {
            path.trim_start_matches('/').to_string()
        } else if let Some(stripped) = path.strip_prefix(root_trim) {
            stripped.trim_start_matches('/').to_string()
        } else {
            path.to_string()
        };
        entries.push(FileEntry {
            name: rel,
            path: path.to_string(),
            is_dir: false,
            is_symlink: false,
            is_parent: false,
            is_hidden_summary: false,
            size: 0,
            disk_usage: None,
            modified: None,
            mode: 0o644,
            permissions: "-rw-r--r--".to_string(),
        });
    }
    entries.sort_by_key(|a| a.name.to_lowercase());
    (entries, truncated)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_find_filters_by_glob_content_hidden_and_ignored() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("etc/nginx")).unwrap();
        fs::create_dir_all(root.path().join("target/debug")).unwrap();
        fs::create_dir_all(root.path().join(".hidden")).unwrap();
        fs::write(
            root.path().join("etc/nginx/app.conf"),
            "server {\n  proxy_pass http://127.0.0.1:8080;\n}\n",
        )
        .unwrap();
        fs::write(
            root.path().join("etc/nginx/other.conf"),
            "worker_processes 1;\n",
        )
        .unwrap();
        fs::write(root.path().join("target/debug/skip.conf"), "proxy_pass\n").unwrap();
        fs::write(root.path().join(".hidden/secret.conf"), "proxy_pass\n").unwrap();

        let cancel = AtomicBool::new(false);

        // Name glob skips target/ and .hidden/ by default.
        let q = FindQuery {
            name_glob: "*.conf".into(),
            ..FindQuery::default()
        };
        let (res, trunc) = local_find(root.path(), &q, &cancel).unwrap();
        assert!(!trunc);
        let names: Vec<&str> = res.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["etc/nginx/app.conf", "etc/nginx/other.conf"]);

        // Content grep narrows to files containing proxy_pass.
        let q2 = FindQuery {
            name_glob: "*.conf".into(),
            content_query: "PROXY_PASS".into(),
            case_sensitive: false,
            ..FindQuery::default()
        };
        let (res2, _) = local_find(root.path(), &q2, &cancel).unwrap();
        assert_eq!(res2.len(), 1);
        assert_eq!(res2[0].name, "etc/nginx/app.conf");

        // Including hidden + not skipping ignored finds all 4.
        let q3 = FindQuery {
            name_glob: "*.conf".into(),
            include_hidden: true,
            skip_ignored: false,
            ..FindQuery::default()
        };
        let (res3, _) = local_find(root.path(), &q3, &cancel).unwrap();
        assert_eq!(res3.len(), 4);
    }

    #[test]
    fn parses_remote_find_output_into_relative_entries() {
        let raw = "/srv/app/nginx.conf\n/srv/app/sub/api.conf\n/srv/app/sub/extra.conf\n";
        let (entries, truncated) = parse_remote_find_output("/srv/app", raw, 2);
        assert!(truncated);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "nginx.conf");
        assert_eq!(entries[0].path, "/srv/app/nginx.conf");
        assert_eq!(entries[1].name, "sub/api.conf");
    }
}
