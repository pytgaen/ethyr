//! Where Ethyr keeps its own files.

use std::path::PathBuf;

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
