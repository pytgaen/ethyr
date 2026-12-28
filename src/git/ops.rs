use super::*;

/// Returns `Ok(String::new())` if the file did not exist at that ref (newly added / untracked).
pub async fn read_file_at_ref(
    target: &GitTarget,
    git_ref: &str,
    rel_path: &str,
) -> Result<String, String> {
    validate_git_ref(git_ref)?;
    let spec = format!("{git_ref}:{rel_path}");
    match run_git_args_capped(
        target,
        &["show", &spec, "--"],
        GIT_TIMEOUT_SECS,
        crate::sftp::diff::MAX_DIFF_BYTES,
    )
    .await
    {
        Ok(content) => {
            if content.as_bytes()[..content.len().min(8192)].contains(&0) {
                return Err(format!("'{rel_path}' at {git_ref} is binary"));
            }
            Ok(content)
        }
        Err(err)
            if err.contains("does not exist")
                || err.contains("exists on disk, but not in")
                || err.contains("invalid object name")
                || err.contains("Path '") =>
        {
            Ok(String::new())
        }
        Err(err) => Err(err),
    }
}

/// Read the working-tree content of `abs_path` (local or remote SSH).
pub async fn read_working_file(target: &GitTarget, abs_path: &str) -> Result<String, String> {
    match target {
        GitTarget::Local { .. } => {
            let p = Path::new(abs_path);
            if !p.exists() {
                return Ok(String::new());
            }
            let bytes = crate::sftp::local::read_file_limited(p, crate::sftp::diff::MAX_DIFF_BYTES)
                .map_err(|e| e.to_string())?;
            if bytes[..bytes.len().min(8192)].contains(&0) {
                return Err(format!("'{abs_path}' is a binary file — cannot text-diff"));
            }
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        }
        GitTarget::Remote { .. } => {
            let script = format!(
                "if [ -f {p} ]; then head -c {} -- {p}; fi",
                crate::sftp::diff::MAX_DIFF_BYTES,
                p = sh_quote(abs_path)
            );
            let out = run_shell_in_target(target, &script, GIT_TIMEOUT_SECS).await?;
            if out.as_bytes()[..out.len().min(8192)].contains(&0) {
                return Err(format!("'{abs_path}' is a binary file — cannot text-diff"));
            }
            Ok(out)
        }
    }
}

pub async fn stage_file(target: &GitTarget, rel_path: &str) -> Result<(), String> {
    run_git_args(target, &["add", "--", rel_path], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn unstage_file(target: &GitTarget, rel_path: &str) -> Result<(), String> {
    match run_git_args(target, &["reset", "HEAD", "--", rel_path], GIT_TIMEOUT_SECS).await {
        Ok(_) => Ok(()),
        Err(_) => run_git_args(
            target,
            &["rm", "--cached", "--", rel_path],
            GIT_TIMEOUT_SECS,
        )
        .await
        .map(|_| ()),
    }
}

pub async fn revert_file(
    target: &GitTarget,
    rel_path: &str,
    abs_path: &str,
    is_untracked: bool,
) -> Result<(), String> {
    if is_untracked {
        match target {
            GitTarget::Local { .. } => {
                let p = Path::new(abs_path);
                let Ok(meta) = std::fs::symlink_metadata(p) else {
                    return Ok(());
                };
                if meta.file_type().is_dir() && !meta.file_type().is_symlink() {
                    std::fs::remove_dir_all(p).map_err(|e| e.to_string())
                } else {
                    std::fs::remove_file(p).map_err(|e| e.to_string())
                }
            }
            GitTarget::Remote { .. } => {
                let script = format!("rm -rf -- {}", sh_quote(abs_path));
                run_shell_in_target(target, &script, GIT_TIMEOUT_SECS)
                    .await
                    .map(|_| ())
            }
        }
    } else {
        // Restore both index and working tree to HEAD.
        let _ = run_git_args(target, &["reset", "HEAD", "--", rel_path], GIT_TIMEOUT_SECS).await;
        run_git_args(
            target,
            &["checkout", "HEAD", "--", rel_path],
            GIT_TIMEOUT_SECS,
        )
        .await
        .map(|_| ())
    }
}

pub async fn create_branch(
    target: &GitTarget,
    name: &str,
    start_point: Option<&str>,
) -> Result<(), String> {
    validate_git_ref(name)?;
    let mut args = vec!["checkout", "-b", name];
    if let Some(sp) = start_point
        && !sp.is_empty()
    {
        validate_git_ref(sp)?;
        args.push(sp);
    }
    run_git_args(target, &args, GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

const GIT_NETWORK_TIMEOUT_SECS: u64 = 30;

pub async fn fetch_all(target: &GitTarget) -> Result<String, String> {
    let out = run_git_args(
        target,
        &["fetch", "--all", "--prune"],
        GIT_NETWORK_TIMEOUT_SECS,
    )
    .await?;
    let trimmed = out.trim();
    if trimmed.is_empty() {
        Ok("Fetched all remotes (--prune)".to_string())
    } else {
        Ok(format!(
            "Fetched all remotes: {}",
            trimmed.lines().next().unwrap_or("done")
        ))
    }
}

pub async fn pull_ff_only(target: &GitTarget) -> Result<String, String> {
    let out = run_git_args(target, &["pull", "--ff-only"], GIT_NETWORK_TIMEOUT_SECS).await?;
    let first = out.lines().next().unwrap_or("Already up to date.").trim();
    Ok(format!("Pull (ff-only): {first}"))
}

pub async fn checkout_branch(target: &GitTarget, branch: &str) -> Result<(), String> {
    validate_git_ref(branch)?;
    run_git_args(target, &["checkout", branch, "--"], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

/// Switch to a remote-tracking branch (e.g. `origin/feature`): creates a local tracking branch
/// via `git checkout --track <remote_branch>`, or switches to the existing local branch if it
/// already exists.
pub async fn checkout_remote_branch(
    target: &GitTarget,
    remote_branch: &str,
) -> Result<String, String> {
    validate_git_ref(remote_branch)?;
    let local_name = remote_branch
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or(remote_branch);
    validate_git_ref(local_name)?;
    match run_git_args(
        target,
        &["checkout", "--track", remote_branch],
        GIT_TIMEOUT_SECS,
    )
    .await
    {
        Ok(_) => Ok(local_name.to_string()),
        Err(err) if err.contains("already exists") => {
            run_git_args(target, &["checkout", local_name, "--"], GIT_TIMEOUT_SECS).await?;
            Ok(local_name.to_string())
        }
        Err(err) => Err(err),
    }
}

pub async fn delete_branch(target: &GitTarget, branch: &str, force: bool) -> Result<(), String> {
    validate_git_ref(branch)?;
    let flag = if force { "-D" } else { "-d" };
    run_git_args(target, &["branch", flag, "--", branch], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn remove_worktree(target: &GitTarget, wt_path: &str, force: bool) -> Result<(), String> {
    let args: Vec<&str> = if force {
        vec!["worktree", "remove", "--force", "--", wt_path]
    } else {
        vec!["worktree", "remove", "--", wt_path]
    };
    run_git_args(target, &args, GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

/// Create a non-destructive checkpoint snapshot stored under `refs/ethyr/checkpoints/<id>`.
/// Uses `git stash create` (falls back to `HEAD` if working tree is clean) so neither the
/// working tree nor `git stash list` is modified.
pub async fn create_checkpoint(target: &GitTarget, label: &str) -> Result<String, String> {
    let ts = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let slug: String = label
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .take(32)
        .collect();
    let slug = slug.trim_matches('-');
    let cp_name = if slug.is_empty() {
        format!("cp-{ts}")
    } else {
        format!("{ts}-{slug}")
    };
    let full_ref = format!("refs/ethyr/checkpoints/{cp_name}");
    let msg = format!("ethyr checkpoint: {cp_name}");
    match target {
        GitTarget::Local { .. } => {
            let stash_sha = run_git_args(target, &["stash", "create", &msg], GIT_TIMEOUT_SECS)
                .await
                .unwrap_or_default();
            let sha = if !stash_sha.trim().is_empty() {
                stash_sha.trim().to_string()
            } else {
                run_git_args(target, &["rev-parse", "HEAD"], GIT_TIMEOUT_SECS)
                    .await?
                    .trim()
                    .to_string()
            };
            if sha.is_empty() {
                return Err("Cannot create checkpoint: repository has no commits yet".to_string());
            }
            run_git_args(target, &["update-ref", &full_ref, &sha], GIT_TIMEOUT_SECS).await?;
        }
        GitTarget::Remote { .. } => {
            let script = format!(
                r#"
sha=$(git stash create {msg} 2>/dev/null)
if [ -z "$sha" ]; then
  sha=$(git rev-parse HEAD 2>/dev/null) || exit 1
fi
git update-ref {full_ref} "$sha"
printf '%s\n' "$sha"
"#,
                msg = sh_quote(&msg),
                full_ref = sh_quote(&full_ref),
            );
            let _ = run_shell_in_target(target, &script, GIT_TIMEOUT_SECS).await?;
        }
    }
    Ok(cp_name)
}

pub async fn delete_checkpoint(target: &GitTarget, full_ref: &str) -> Result<(), String> {
    validate_git_ref(full_ref)?;
    if !full_ref.starts_with("refs/ethyr/checkpoints/") {
        return Err(format!(
            "Refusing to delete non-checkpoint ref '{full_ref}'"
        ));
    }
    run_git_args(target, &["update-ref", "-d", full_ref], GIT_TIMEOUT_SECS)
        .await
        .map(|_| ())
}

pub async fn restore_file_from_ref(
    target: &GitTarget,
    git_ref: &str,
    rel_path: &str,
) -> Result<(), String> {
    validate_git_ref(git_ref)?;
    run_git_args(
        target,
        &["checkout", git_ref, "--", rel_path],
        GIT_TIMEOUT_SECS,
    )
    .await
    .map(|_| ())
}
