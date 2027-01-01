//! Replacing local files safely: shared by the mini-editor, downloads and persisted config files.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

const MAX_LINK_DEPTH: usize = 40;

/// Where Ethyr keeps `config.toml` and its own data.
#[cfg(not(test))]
pub fn ethyr_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("ethyr")
}

/// Tests pin hosts and change themes: each gets an empty directory instead of the settings of
/// whoever runs them.
#[cfg(test)]
pub fn ethyr_config_dir() -> PathBuf {
    thread_local! {
        static DIR: tempfile::TempDir = tempfile::tempdir().unwrap();
    }
    DIR.with(|dir| dir.path().join("ethyr"))
}

/// The real path of `path`, as [`fs::canonicalize`] gives it, without the `\\\\?\\` that Windows
/// puts before it: shells and other programs do not accept it.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    let real = fs::canonicalize(path)?;
    #[cfg(windows)]
    if let Some(short) = real.to_str().and_then(without_verbatim_prefix)
        // Some paths, such as the longest ones, only work with it.
        && fs::canonicalize(&short).is_ok_and(|again| again == real)
    {
        return Ok(short);
    }
    Ok(real)
}

#[cfg(any(windows, test))]
fn without_verbatim_prefix(path: &str) -> Option<PathBuf> {
    let path = path.strip_prefix(r"\\?\")?;
    if let Some(share) = path.strip_prefix(r"UNC\") {
        return Some(format!(r"\\{share}").into());
    }
    (path.as_bytes().get(1) == Some(&b':')).then(|| path.into())
}

/// Permissions of a file written by [`atomic_write`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// An existing file keeps its mode; a new one gets this mode, minus the umask.
    Keep { new: u32 },
    /// The file always ends up with this mode.
    Force(u32),
}

/// Follow `path` through symlinks (dangling ones included) to the file a plain write would reach.
///
/// Renaming a staging file onto a symlink replaces the link itself, which silently detaches
/// setups where `~/.ssh/config` points into a dotfiles repository.
pub fn resolve_write_target(path: &Path) -> io::Result<PathBuf> {
    let mut current = path.to_path_buf();
    for _ in 0..MAX_LINK_DEPTH {
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let link = fs::read_link(&current)?;
                current = match current.parent() {
                    Some(parent) if link.is_relative() => parent.join(link),
                    _ => link,
                };
            }
            _ => return Ok(current),
        }
    }
    Err(io::Error::other("too many levels of symbolic links"))
}

/// Create `dir` if missing and enforce private `0o700` permissions on Unix.
/// Refuses symlinks so pre-created links in shared directories cannot redirect writes.
pub fn ensure_private_dir(dir: &Path) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if let Ok(meta) = fs::symlink_metadata(dir) {
            if meta.file_type().is_symlink() {
                bail!("Refusing symlink for private directory {}", dir.display());
            }
            if !meta.is_dir() {
                bail!("{} exists and is not a directory", dir.display());
            }
        } else {
            fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .with_context(|| format!("Failed to create private directory {}", dir.display()))?;
        }
        let meta = fs::symlink_metadata(dir)
            .with_context(|| format!("Failed to inspect directory {}", dir.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            bail!("Refusing invalid private directory {}", dir.display());
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("Failed to set 0700 permissions on {}", dir.display()))?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir)
            .with_context(|| format!("Failed to create private directory {}", dir.display()))?;
        Ok(())
    }
}

/// Directory holding `path` (`.` for a bare file name).
pub fn parent_dir(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

/// Give `file` the owner, group and mode recorded in `from`.
///
/// Only root may restore a foreign owner, so ownership is best effort; the mode is not.
#[cfg(unix)]
pub fn copy_owner_and_mode(file: &fs::File, from: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt, fchown};

    let now = file.metadata()?;
    let mut mode = from.mode() & 0o7777;
    if (now.uid(), now.gid()) != (from.uid(), from.gid())
        && fchown(file, Some(from.uid()), Some(from.gid())).is_err()
    {
        let _ = fchown(file, None, Some(from.gid()));
        // Never carry setuid/setgid over to a different owner.
        mode &= 0o1777;
    }
    file.set_permissions(fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
pub fn copy_owner_and_mode(file: &fs::File, from: &fs::Metadata) -> io::Result<()> {
    file.set_permissions(from.permissions())
}

/// Replace `path` with `data` in one step: readers see the old or the new content, never a mix.
/// Symlinks are followed and stay in place.
pub fn atomic_write(path: &Path, data: &[u8], mode: WriteMode) -> anyhow::Result<()> {
    let target = resolve_write_target(path)
        .with_context(|| format!("Failed to resolve {}", path.display()))?;
    let existing = fs::metadata(&target).ok();
    if existing.as_ref().is_some_and(|m| m.is_dir()) {
        bail!("{} is a directory", target.display());
    }
    let parent = parent_dir(&target);

    let mut builder = tempfile::Builder::new();
    builder.prefix(".ethyr-").suffix(".tmp");
    #[cfg(unix)]
    if let (None, WriteMode::Keep { new }) = (&existing, mode) {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(new));
    }
    let mut tmp = builder
        .tempfile_in(parent)
        .with_context(|| format!("Failed to create temp file in {}", parent.display()))?;
    tmp.write_all(data)
        .with_context(|| format!("Failed to write {}", target.display()))?;

    if let Some(meta) = &existing {
        copy_owner_and_mode(tmp.as_file(), meta)
            .with_context(|| format!("Failed to keep the permissions of {}", target.display()))?;
    }
    #[cfg(unix)]
    if let WriteMode::Force(forced) = mode {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(forced))
            .with_context(|| format!("Failed to set the permissions of {}", target.display()))?;
    }

    tmp.as_file()
        .sync_all()
        .with_context(|| format!("Failed to sync {}", target.display()))?;
    tmp.persist(&target)
        .map_err(|e| anyhow::Error::new(e.error))
        .with_context(|| format!("Failed to atomically replace {}", target.display()))?;
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn mode_of(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    #[test]
    fn existing_file_keeps_its_mode_and_leaves_no_staging_file() {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("deploy.sh");
        fs::write(&script, "old").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        atomic_write(&script, b"new", WriteMode::Keep { new: 0o666 }).unwrap();

        assert_eq!(fs::read(&script).unwrap(), b"new");
        assert_eq!(mode_of(&script), 0o755);
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn new_file_gets_the_same_mode_as_a_plain_create() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain");
        fs::write(&plain, "x").unwrap();
        let ours = dir.path().join("ours");
        atomic_write(&ours, b"x", WriteMode::Keep { new: 0o666 }).unwrap();
        assert_eq!(mode_of(&ours), mode_of(&plain));

        let private = dir.path().join("private");
        atomic_write(&private, b"x", WriteMode::Keep { new: 0o600 }).unwrap();
        assert_eq!(mode_of(&private), 0o600);
    }

    #[test]
    fn symlinks_are_followed_and_kept() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("dotfiles")).unwrap();
        let real = dir.path().join("dotfiles/config");
        fs::write(&real, "old").unwrap();
        // Two hops, one relative and one absolute.
        let middle = dir.path().join("middle");
        symlink("dotfiles/config", &middle).unwrap();
        let link = dir.path().join("config");
        symlink(&middle, &link).unwrap();

        atomic_write(&link, b"new", WriteMode::Force(0o600)).unwrap();

        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert!(fs::symlink_metadata(&middle).unwrap().is_symlink());
        assert_eq!(fs::read(&real).unwrap(), b"new");
        assert_eq!(mode_of(&real), 0o600);
    }

    #[test]
    fn windows_paths_lose_the_prefix_that_shells_refuse() {
        let short = |path| without_verbatim_prefix(path).map(|p| p.display().to_string());
        assert_eq!(short(r"\\?\C:\Users").as_deref(), Some(r"C:\Users"));
        assert_eq!(short(r"\\?\UNC\nas\x").as_deref(), Some(r"\\nas\x"));
        for path in [r"C:\Users", r"\\nas\x", r"\\?\Volume{1}\x"] {
            assert_eq!(short(path), None, "{path}");
        }
    }

    #[test]
    fn dangling_symlink_creates_its_target_and_loops_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("config");
        symlink("not-yet", &link).unwrap();
        atomic_write(&link, b"new", WriteMode::Keep { new: 0o600 }).unwrap();
        assert_eq!(fs::read(dir.path().join("not-yet")).unwrap(), b"new");
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());

        let looped = dir.path().join("loop");
        symlink("loop", &looped).unwrap();
        assert!(atomic_write(&looped, b"x", WriteMode::Force(0o600)).is_err());
        assert!(atomic_write(dir.path(), b"x", WriteMode::Force(0o600)).is_err());
    }

    #[test]
    fn ensure_private_dir_sets_0700_and_rejects_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let priv_dir = dir.path().join("private");
        ensure_private_dir(&priv_dir).unwrap();
        assert_eq!(mode_of(&priv_dir), 0o700);

        let target = dir.path().join("real");
        fs::create_dir(&target).unwrap();
        let link = dir.path().join("link_dir");
        symlink(&target, &link).unwrap();
        assert!(ensure_private_dir(&link).is_err());
    }
}
