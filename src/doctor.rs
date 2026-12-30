use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::config::{self, parser, settings};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Ok,
    Warning,
    Error,
    Skipped,
}

impl CheckStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Skipped => "skipped",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorCheck {
    pub id: &'static str,
    pub status: CheckStatus,
    pub feature: &'static str,
    pub message: String,
    pub hint: Option<String>,
    /// Local diagnostic detail (e.g. resolved filesystem paths) shown in human
    /// output only and omitted from shareable JSON.
    #[serde(skip_serializing)]
    pub local_detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub schema_version: u32,
    pub version: String,
    pub status: CheckStatus,
    pub checks: Vec<DoctorCheck>,
}

impl DoctorReport {
    pub fn exit_code(&self) -> i32 {
        match self.status {
            CheckStatus::Error => 1,
            CheckStatus::Ok | CheckStatus::Warning | CheckStatus::Skipped => 0,
        }
    }

    pub fn format_human(&self) -> String {
        let mut out = String::new();
        out.push_str(&format!(
            "ethyr doctor (v{}) — status: {}\n\n",
            self.version,
            self.status.label()
        ));

        let id_w = self
            .checks
            .iter()
            .map(|c| c.id.len())
            .max()
            .unwrap_or(16)
            .clamp(16, 24);

        for check in &self.checks {
            let (icon, color) = match check.status {
                CheckStatus::Ok => ("✓", "\x1b[32m"),
                CheckStatus::Warning => ("!", "\x1b[33m"),
                CheckStatus::Error => ("✗", "\x1b[31m"),
                CheckStatus::Skipped => ("-", "\x1b[90m"),
            };
            out.push_str(&format!(
                "{color}{icon} {:<id_w$}  {:<7}\x1b[0m  {}\n",
                check.id,
                check.status.label(),
                check.message
            ));
            if let Some(detail) = &check.local_detail {
                out.push_str(&format!("    \x1b[90m{detail}\x1b[0m\n"));
            }
            if let Some(hint) = &check.hint {
                out.push_str(&format!("    \x1b[36mhint:\x1b[0m {hint}\n"));
            }
        }

        let ok_n = self
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Ok)
            .count();
        let warn_n = self
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Warning)
            .count();
        let err_n = self
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Error)
            .count();
        let skip_n = self
            .checks
            .iter()
            .filter(|c| c.status == CheckStatus::Skipped)
            .count();

        let mut parts = vec![format!("{ok_n} ok")];
        if warn_n > 0 {
            parts.push(format!("{warn_n} warning"));
        }
        if err_n > 0 {
            parts.push(format!("{err_n} error"));
        }
        if skip_n > 0 {
            parts.push(format!("{skip_n} skipped"));
        }
        out.push_str(&format!("\nSummary: {}\n", parts.join(" • ")));
        out
    }
}

#[derive(Debug, Clone)]
pub struct DoctorEnv {
    pub current_exe: Option<PathBuf>,
    pub path_dirs: Vec<PathBuf>,
    pub config_toml_path: PathBuf,
    pub custom_ssh_config: Option<PathBuf>,
    pub default_ssh_config: PathBuf,
    pub version: String,
    pub os: String,
    pub arch: String,
}

impl DoctorEnv {
    pub fn from_system(custom_ssh_config: Option<PathBuf>) -> Self {
        let path_dirs = std::env::var_os("PATH")
            .map(|p| std::env::split_paths(&p).collect())
            .unwrap_or_default();
        Self {
            current_exe: std::env::current_exe().ok(),
            path_dirs,
            config_toml_path: settings::default_config_path(),
            custom_ssh_config,
            default_ssh_config: config::default_ssh_config_path(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
        }
    }
}

/// Run offline, read-only local diagnostics. Never contacts any network host,
/// never spawns external binaries, and never creates or modifies files.
pub fn run_doctor(env: &DoctorEnv) -> DoctorReport {
    let mut checks = Vec::with_capacity(7);

    // 1. binary
    checks.push(check_binary(env));

    // 2. settings
    let (settings_check, tailscale_enabled) = check_settings(&env.config_toml_path);
    checks.push(settings_check);

    // 3. ssh.client
    checks.push(check_ssh_client(&env.path_dirs));

    // 4. ssh.inventory
    checks.push(check_ssh_inventory(
        env.custom_ssh_config.as_deref(),
        &env.default_ssh_config,
    ));

    // 5. optional.tmux
    checks.push(check_optional_tmux(&env.path_dirs));

    // 6. optional.rsync
    checks.push(check_optional_rsync(&env.path_dirs));

    // 7. optional.tailscale
    checks.push(check_optional_tailscale(&env.path_dirs, tailscale_enabled));

    let overall = if checks.iter().any(|c| c.status == CheckStatus::Error) {
        CheckStatus::Error
    } else if checks.iter().any(|c| c.status == CheckStatus::Warning) {
        CheckStatus::Warning
    } else {
        CheckStatus::Ok
    };

    DoctorReport {
        schema_version: 1,
        version: env.version.clone(),
        status: overall,
        checks,
    }
}

fn check_binary(env: &DoctorEnv) -> DoctorCheck {
    let path_ethyr = find_executable_in_dirs(&env.path_dirs, "ethyr");
    let header = format!("ethyr {} ({}/{})", env.version, env.os, env.arch);

    match (&env.current_exe, &path_ethyr) {
        (Some(cur), Some(in_path)) => {
            let cur_canon = fs::canonicalize(cur).unwrap_or_else(|_| cur.clone());
            let path_canon = fs::canonicalize(in_path).unwrap_or_else(|_| in_path.clone());
            if cur_canon != path_canon {
                DoctorCheck {
                    id: "binary",
                    status: CheckStatus::Warning,
                    feature: "install",
                    message: format!(
                        "{header}; PATH resolves `ethyr` to a different installation"
                    ),
                    hint: Some(
                        "Check your PATH directory order so the intended ethyr binary is resolved first."
                            .to_string(),
                    ),
                    local_detail: Some(format!(
                        "invoked: {} | PATH: {}",
                        cur.display(),
                        in_path.display()
                    )),
                }
            } else {
                DoctorCheck {
                    id: "binary",
                    status: CheckStatus::Ok,
                    feature: "install",
                    message: format!("{header} (matches PATH installation)"),
                    hint: None,
                    local_detail: Some(format!("path: {}", cur.display())),
                }
            }
        }
        (Some(cur), None) => DoctorCheck {
            id: "binary",
            status: CheckStatus::Ok,
            feature: "install",
            message: format!("{header} (invoked directly, not in PATH)"),
            hint: None,
            local_detail: Some(format!("invoked: {}", cur.display())),
        },
        (None, Some(in_path)) => DoctorCheck {
            id: "binary",
            status: CheckStatus::Ok,
            feature: "install",
            message: header,
            hint: None,
            local_detail: Some(format!("PATH: {}", in_path.display())),
        },
        (None, None) => DoctorCheck {
            id: "binary",
            status: CheckStatus::Ok,
            feature: "install",
            message: header,
            hint: None,
            local_detail: None,
        },
    }
}

fn check_settings(config_path: &Path) -> (DoctorCheck, bool) {
    match settings::load_and_validate(config_path) {
        Ok(cfg) => {
            let tailscale_enabled = cfg.raw.tailscale.enabled.unwrap_or(true);
            let message = if cfg.exists {
                "config.toml is valid".to_string()
            } else {
                "config.toml not present (using built-in defaults)".to_string()
            };
            (
                DoctorCheck {
                    id: "settings",
                    status: CheckStatus::Ok,
                    feature: "config",
                    message,
                    hint: None,
                    local_detail: Some(format!("path: {}", config_path.display())),
                },
                tailscale_enabled,
            )
        }
        Err(errors) => {
            // Only expose key names and line/column positions — never raw config values or paths.
            let mut locations: Vec<String> = Vec::new();
            for err in errors.iter().take(5) {
                match (&err.key, err.line, err.col) {
                    (Some(k), Some(l), Some(c)) => locations.push(format!("[{k}] at {l}:{c}")),
                    (Some(k), Some(l), None) => locations.push(format!("[{k}] at line {l}")),
                    (Some(k), None, _) => locations.push(format!("[{k}]")),
                    (None, Some(l), Some(c)) => locations.push(format!("line {l}:{c}")),
                    (None, Some(l), None) => locations.push(format!("line {l}")),
                    (None, None, _) => {}
                }
            }
            let summary = if locations.is_empty() {
                format!(
                    "config.toml has {} validation/read error{}",
                    errors.len(),
                    if errors.len() == 1 { "" } else { "s" }
                )
            } else {
                let extra = if errors.len() > 5 { ", ..." } else { "" };
                format!(
                    "config.toml has {} error{} ({}{extra})",
                    errors.len(),
                    if errors.len() == 1 { "" } else { "s" },
                    locations.join(", ")
                )
            };
            (
                DoctorCheck {
                    id: "settings",
                    status: CheckStatus::Error,
                    feature: "config",
                    message: summary,
                    hint: Some(
                        "Run `ethyr setup config validate` or `ethyr setup config edit` to inspect and repair."
                            .to_string(),
                    ),
                    local_detail: Some(format!("path: {}", config_path.display())),
                },
                true,
            )
        }
    }
}

fn check_ssh_client(path_dirs: &[PathBuf]) -> DoctorCheck {
    match find_executable_in_dirs(path_dirs, "ssh") {
        Some(path) => DoctorCheck {
            id: "ssh.client",
            status: CheckStatus::Ok,
            feature: "ssh",
            message: "OpenSSH client (ssh) is available".to_string(),
            hint: None,
            local_detail: Some(format!("path: {}", path.display())),
        },
        None => DoctorCheck {
            id: "ssh.client",
            status: CheckStatus::Error,
            feature: "ssh",
            message: "OpenSSH client (ssh) is missing from PATH".to_string(),
            hint: Some(
                "Install OpenSSH for remote SSH, SFTP, sessions, and run; `ethyr file open .` remains usable locally."
                    .to_string(),
            ),
            local_detail: None,
        },
    }
}

fn check_ssh_inventory(custom_config: Option<&Path>, default_config: &Path) -> DoctorCheck {
    if let Some(custom) = custom_config {
        if !custom.exists() {
            return DoctorCheck {
                id: "ssh.inventory",
                status: CheckStatus::Error,
                feature: "hosts",
                message: "Explicit SSH config file (-F) was not found".to_string(),
                hint: Some("Check the path passed to `-F/--config`.".to_string()),
                local_detail: Some(format!("path: {}", custom.display())),
            };
        }
        if fs::read(custom).is_err() {
            return DoctorCheck {
                id: "ssh.inventory",
                status: CheckStatus::Error,
                feature: "hosts",
                message: "Explicit SSH config file (-F) is unreadable".to_string(),
                hint: Some(
                    "Check file permissions for the path passed to `-F/--config`.".to_string(),
                ),
                local_detail: Some(format!("path: {}", custom.display())),
            };
        }
        return match parser::parse_config_file(custom) {
            Ok(hosts) if hosts.is_empty() => DoctorCheck {
                id: "ssh.inventory",
                status: CheckStatus::Warning,
                feature: "hosts",
                message: "Explicit SSH config (-F) contains 0 host aliases".to_string(),
                hint: Some(
                    "Add a Host entry to this config or open a local folder with `ethyr file open .`."
                        .to_string(),
                ),
                local_detail: Some(format!("path: {}", custom.display())),
            },
            Ok(hosts) => DoctorCheck {
                id: "ssh.inventory",
                status: CheckStatus::Ok,
                feature: "hosts",
                message: format!(
                    "Explicit SSH config (-F) loaded ({} host alias{})",
                    hosts.len(),
                    if hosts.len() == 1 { "" } else { "es" }
                ),
                hint: None,
                local_detail: Some(format!("path: {}", custom.display())),
            },
            Err(_) => DoctorCheck {
                id: "ssh.inventory",
                status: CheckStatus::Error,
                feature: "hosts",
                message: "Explicit SSH config (-F) could not be read".to_string(),
                hint: Some("Check permissions and syntax of the file passed to `-F/--config`.".to_string()),
                local_detail: Some(format!("path: {}", custom.display())),
            },
        };
    }

    if !default_config.exists() {
        return DoctorCheck {
            id: "ssh.inventory",
            status: CheckStatus::Warning,
            feature: "hosts",
            message: "Default SSH config (~/.ssh/config) not found".to_string(),
            hint: Some(
                "Add a host in the Hosts tab (press 'h', then 'n') or open a local folder with `ethyr file open .`."
                    .to_string(),
            ),
            local_detail: Some(format!("path: {}", default_config.display())),
        };
    }

    if fs::read(default_config).is_err() {
        return DoctorCheck {
            id: "ssh.inventory",
            status: CheckStatus::Error,
            feature: "hosts",
            message: "Default SSH config (~/.ssh/config) is unreadable".to_string(),
            hint: Some("Check permissions on ~/.ssh/config (typically 0600).".to_string()),
            local_detail: Some(format!("path: {}", default_config.display())),
        };
    }

    match parser::parse_config_file(default_config) {
        Ok(hosts) if hosts.is_empty() => DoctorCheck {
            id: "ssh.inventory",
            status: CheckStatus::Warning,
            feature: "hosts",
            message: "Default SSH config (~/.ssh/config) contains 0 host aliases".to_string(),
            hint: Some(
                "Add a host in the Hosts tab (press 'h', then 'n') or open a local folder with `ethyr file open .`."
                    .to_string(),
            ),
            local_detail: Some(format!("path: {}", default_config.display())),
        },
        Ok(hosts) => DoctorCheck {
            id: "ssh.inventory",
            status: CheckStatus::Ok,
            feature: "hosts",
            message: format!(
                "Default SSH config loaded ({} host alias{})",
                hosts.len(),
                if hosts.len() == 1 { "" } else { "es" }
            ),
            hint: None,
            local_detail: Some(format!("path: {}", default_config.display())),
        },
        Err(_) => DoctorCheck {
            id: "ssh.inventory",
            status: CheckStatus::Error,
            feature: "hosts",
            message: "Default SSH config (~/.ssh/config) could not be read".to_string(),
            hint: Some("Check permissions on ~/.ssh/config.".to_string()),
            local_detail: Some(format!("path: {}", default_config.display())),
        },
    }
}

fn check_optional_tmux(path_dirs: &[PathBuf]) -> DoctorCheck {
    match find_executable_in_dirs(path_dirs, "tmux") {
        Some(path) => DoctorCheck {
            id: "optional.tmux",
            status: CheckStatus::Ok,
            feature: "session",
            message: "tmux is available locally".to_string(),
            hint: None,
            local_detail: Some(format!("path: {}", path.display())),
        },
        None => DoctorCheck {
            id: "optional.tmux",
            status: CheckStatus::Warning,
            feature: "session",
            message: "tmux is not installed locally".to_string(),
            hint: Some(
                "Install tmux for local windows, splits, and `ethyr session cluster`. Remote tmux availability is checked per host."
                    .to_string(),
            ),
            local_detail: None,
        },
    }
}

fn check_optional_rsync(path_dirs: &[PathBuf]) -> DoctorCheck {
    match find_executable_in_dirs(path_dirs, "rsync") {
        Some(path) => DoctorCheck {
            id: "optional.rsync",
            status: CheckStatus::Ok,
            feature: "sync",
            message: "rsync is available locally".to_string(),
            hint: None,
            local_detail: Some(format!("path: {}", path.display())),
        },
        None => DoctorCheck {
            id: "optional.rsync",
            status: CheckStatus::Warning,
            feature: "sync",
            message: "rsync is missing".to_string(),
            hint: Some(
                "Install rsync to use directory sync. SFTP transfers remain available with SSH."
                    .to_string(),
            ),
            local_detail: None,
        },
    }
}

fn check_optional_tailscale(path_dirs: &[PathBuf], enabled: bool) -> DoctorCheck {
    if !enabled {
        return DoctorCheck {
            id: "optional.tailscale",
            status: CheckStatus::Skipped,
            feature: "tailscale",
            message: "Tailscale discovery is disabled in settings".to_string(),
            hint: None,
            local_detail: None,
        };
    }

    let found_tailscale = find_executable_in_dirs(path_dirs, "tailscale").or_else(|| {
        let mac_bin = Path::new(crate::ssh::tailscale::MACOS_TAILSCALE_APP_BIN);
        if cfg!(target_os = "macos") && is_executable_file(mac_bin) {
            Some(mac_bin.to_path_buf())
        } else {
            None
        }
    });
    match found_tailscale {
        Some(path) => DoctorCheck {
            id: "optional.tailscale",
            status: CheckStatus::Ok,
            feature: "tailscale",
            message: "tailscale CLI is available (offline check only)".to_string(),
            hint: None,
            local_detail: Some(format!("path: {}", path.display())),
        },
        None => DoctorCheck {
            id: "optional.tailscale",
            status: CheckStatus::Warning,
            feature: "tailscale",
            message: "tailscale CLI is missing from PATH".to_string(),
            hint: Some(
                "Install Tailscale for peer discovery or set `[tailscale] enabled = false` in config.toml."
                    .to_string(),
            ),
            local_detail: None,
        },
    }
}

fn find_executable_in_dirs(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    let exts: Vec<String> = {
        let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        raw.split(';')
            .map(str::trim)
            .filter(|e| !e.is_empty())
            .map(ToString::to_string)
            .collect()
    };
    #[cfg(not(windows))]
    let exts: Vec<String> = Vec::new();
    find_executable_with_exts(dirs, name, &exts)
}

fn find_executable_with_exts(dirs: &[PathBuf], name: &str, exts: &[String]) -> Option<PathBuf> {
    let has_ext = Path::new(name).extension().is_some();
    for dir in dirs {
        if dir.as_os_str().is_empty() {
            continue;
        }
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
        if !has_ext {
            for ext in exts {
                let with_ext = dir.join(format!("{name}{ext}"));
                if is_executable_file(&with_ext) {
                    return Some(with_ext);
                }
                let lower = ext.to_ascii_lowercase();
                if lower != *ext {
                    let with_lower = dir.join(format!("{name}{lower}"));
                    if is_executable_file(&with_lower) {
                        return Some(with_lower);
                    }
                }
            }
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_fake_bin(dir: &Path, name: &str, script: &str) -> PathBuf {
        let p = dir.join(name);
        fs::write(&p, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).unwrap();
        }
        p
    }

    fn base_env(root: &Path, bin_dir: &Path) -> DoctorEnv {
        DoctorEnv {
            current_exe: Some(bin_dir.join("ethyr")),
            path_dirs: vec![bin_dir.to_path_buf()],
            config_toml_path: root.join("config.toml"),
            custom_ssh_config: None,
            default_ssh_config: root.join("ssh_config"),
            version: "0.2.0".to_string(),
            os: "linux".to_string(),
            arch: "x86_64".to_string(),
        }
    }

    fn find_check<'a>(report: &'a DoctorReport, id: &str) -> &'a DoctorCheck {
        report
            .checks
            .iter()
            .find(|c| c.id == id)
            .unwrap_or_else(|| panic!("missing check {id}"))
    }

    #[test]
    fn pathext_lookup_finds_exe_extension_case_insensitively() {
        let dir = tempfile::tempdir().unwrap();
        let fake = mk_fake_bin(dir.path(), "ssh.exe", "binary");
        let exts = vec![".COM".to_string(), ".EXE".to_string(), ".CMD".to_string()];
        let found = find_executable_with_exts(&[dir.path().to_path_buf()], "ssh", &exts).unwrap();
        // Where the case of names does not matter, `ssh.EXE` is this file too.
        assert!(found.as_os_str().eq_ignore_ascii_case(&fake), "{found:?}");
    }

    #[test]
    fn d1_empty_user_dir_with_ssh_present_warns_inventory_and_creates_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        mk_fake_bin(&bin, "ssh", "#!/bin/sh\nexit 0\n");

        let env = base_env(dir.path(), &bin);
        let report = run_doctor(&env);

        assert_eq!(report.exit_code(), 0);
        assert_eq!(report.status, CheckStatus::Warning);
        assert_eq!(find_check(&report, "settings").status, CheckStatus::Ok);
        assert_eq!(find_check(&report, "ssh.client").status, CheckStatus::Ok);
        assert_eq!(
            find_check(&report, "ssh.inventory").status,
            CheckStatus::Warning
        );
        assert!(!env.config_toml_path.exists());
        assert!(!env.default_ssh_config.exists());
    }

    #[test]
    fn d2_invalid_toml_and_missing_ssh_reports_both_errors() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();

        let env = base_env(dir.path(), &bin);
        fs::write(
            &env.config_toml_path,
            "[general]\ntheme = \"invalid-theme\"\n",
        )
        .unwrap();

        let report = run_doctor(&env);

        assert_eq!(report.exit_code(), 1);
        assert_eq!(report.status, CheckStatus::Error);
        assert_eq!(find_check(&report, "settings").status, CheckStatus::Error);
        assert_eq!(find_check(&report, "ssh.client").status, CheckStatus::Error);
    }

    #[test]
    fn d3_missing_explicit_f_config_errors_without_default_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        mk_fake_bin(&bin, "ssh", "#!/bin/sh\nexit 0\n");

        let mut env = base_env(dir.path(), &bin);
        // Valid default config exists, but explicit -F does NOT exist
        fs::write(&env.default_ssh_config, "Host demo\n  HostName 10.0.0.1\n").unwrap();
        env.custom_ssh_config = Some(dir.path().join("does-not-exist"));

        let report = run_doctor(&env);

        assert_eq!(report.exit_code(), 1);
        assert_eq!(
            find_check(&report, "ssh.inventory").status,
            CheckStatus::Error
        );
        assert!(find_check(&report, "ssh.inventory").message.contains("-F"));
    }

    #[test]
    fn d4_tailscale_disabled_is_skipped_and_missing_rsync_warns() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir_all(&bin).unwrap();
        mk_fake_bin(&bin, "ssh", "#!/bin/sh\nexit 0\n");
        mk_fake_bin(&bin, "tmux", "#!/bin/sh\nexit 0\n");

        let env = base_env(dir.path(), &bin);
        fs::write(&env.config_toml_path, "[tailscale]\nenabled = false\n").unwrap();
        fs::write(&env.default_ssh_config, "Host demo\n  HostName 10.0.0.1\n").unwrap();

        let report = run_doctor(&env);

        assert_eq!(report.exit_code(), 0);
        assert_eq!(report.status, CheckStatus::Warning);
        assert_eq!(
            find_check(&report, "optional.tailscale").status,
            CheckStatus::Skipped
        );
        assert_eq!(
            find_check(&report, "optional.rsync").status,
            CheckStatus::Warning
        );
    }

    #[test]
    fn d5_json_omits_private_aliases_paths_and_sentinel_values() {
        let dir = tempfile::tempdir().unwrap();
        let sentinel_home = dir.path().join("SECRET_USER_DIR_98765");
        let bin = sentinel_home.join("bin");
        fs::create_dir_all(&bin).unwrap();
        mk_fake_bin(&bin, "ssh", "#!/bin/sh\nexit 0\n");

        let mut env = base_env(&sentinel_home, &bin);
        env.current_exe = Some(bin.join("ethyr"));
        fs::write(
            &env.config_toml_path,
            "[general]\ntheme = \"SENTINEL_BAD_THEME_4321\"\n",
        )
        .unwrap();
        fs::write(
            &env.default_ssh_config,
            "Host SECRET_PROD_HOST_5555\n  HostName 10.99.88.77\n  User SECRET_ADMIN_USER\n",
        )
        .unwrap();

        let report = run_doctor(&env);
        let json = serde_json::to_string_pretty(&report).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["schema_version"], 1);

        assert!(!json.contains("SECRET_USER_DIR_98765"));
        assert!(!json.contains("SENTINEL_BAD_THEME_4321"));
        assert!(!json.contains("SECRET_PROD_HOST_5555"));
        assert!(!json.contains("10.99.88.77"));
        assert!(!json.contains("SECRET_ADMIN_USER"));

        // Human output must also never leak config values or host aliases
        let human = report.format_human();
        assert!(!human.contains("SENTINEL_BAD_THEME_4321"));
        assert!(!human.contains("SECRET_PROD_HOST_5555"));
        assert!(!human.contains("SECRET_ADMIN_USER"));
    }

    #[test]
    fn d6_never_invokes_external_binaries_offline() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        let marker = dir.path().join("invoked.log");
        fs::create_dir_all(&bin).unwrap();

        let spy = format!(
            "#!/bin/sh\necho called >> \"{}\"\nexit 0\n",
            marker.display()
        );
        for tool in ["ssh", "tmux", "rsync", "tailscale", "ethyr"] {
            mk_fake_bin(&bin, tool, &spy);
        }

        let env = base_env(dir.path(), &bin);
        fs::write(&env.default_ssh_config, "Host demo\n  HostName 10.0.0.1\n").unwrap();

        let report = run_doctor(&env);
        assert_eq!(report.exit_code(), 0);
        assert_eq!(report.status, CheckStatus::Ok);
        assert!(
            !marker.exists(),
            "doctor must never execute any external binary"
        );
    }

    #[test]
    fn d7_detects_shadowed_binary_in_path() {
        let dir = tempfile::tempdir().unwrap();
        let path_bin = dir.path().join("usr_bin");
        let new_bin = dir.path().join("local_bin");
        fs::create_dir_all(&path_bin).unwrap();
        fs::create_dir_all(&new_bin).unwrap();
        let old_ethyr = mk_fake_bin(&path_bin, "ethyr", "#!/bin/sh\nexit 0\n");
        let new_ethyr = mk_fake_bin(&new_bin, "ethyr", "#!/bin/sh\nexit 0\n");
        mk_fake_bin(&path_bin, "ssh", "#!/bin/sh\nexit 0\n");

        let mut env = base_env(dir.path(), &path_bin);
        env.current_exe = Some(new_ethyr.clone());

        let report = run_doctor(&env);
        let bin_check = find_check(&report, "binary");
        assert_eq!(bin_check.status, CheckStatus::Warning);
        assert!(bin_check.hint.as_deref().unwrap_or("").contains("PATH"));

        let human = report.format_human();
        assert!(human.contains(&new_ethyr.display().to_string()));
        assert!(human.contains(&old_ethyr.display().to_string()));
    }
}
