use std::path::Path;
use std::time::Duration;

use tokio::process::Command;
use tokio::time::timeout;

#[derive(Debug, Clone, PartialEq)]
pub struct HostTelemetry {
    pub kernel: String,
    pub uptime_pretty: String,
    pub load_avg: String,
    pub cpu_cores: Option<u32>,
    pub mem_used_mb: Option<u64>,
    pub mem_total_mb: Option<u64>,
    pub disk_used_kb: Option<u64>,
    pub disk_total_kb: Option<u64>,
    pub disk_pct: Option<u8>,
    pub tmux_sessions: Vec<String>,
}

impl HostTelemetry {
    pub fn mem_pct(&self) -> Option<u8> {
        let used = self.mem_used_mb?;
        let total = self.mem_total_mb.filter(|&t| t > 0)?;
        Some(
            ((used as f64 / total as f64) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8,
        )
    }

    pub fn mem_summary(&self) -> String {
        match (self.mem_used_mb, self.mem_total_mb, self.mem_pct()) {
            (Some(u), Some(t), Some(pct)) => {
                if t >= 1024 {
                    format!(
                        "{:.1}/{:.1} GiB ({pct}%)",
                        u as f64 / 1024.0,
                        t as f64 / 1024.0
                    )
                } else {
                    format!("{u}/{t} MiB ({pct}%)")
                }
            }
            _ => "n/a".to_string(),
        }
    }

    pub fn disk_summary(&self) -> String {
        match (self.disk_used_kb, self.disk_total_kb, self.disk_pct) {
            (Some(u), Some(t), Some(pct)) => {
                let u_gb = u as f64 / (1024.0 * 1024.0);
                let t_gb = t as f64 / (1024.0 * 1024.0);
                format!("{u_gb:.1}/{t_gb:.1} GiB ({pct}%)")
            }
            _ => "n/a".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub enum TelemetryState {
    Loading,
    Ready(HostTelemetry),
    Error(String),
}

/// Compact POSIX shell probe that outputs structured key=value lines on Linux/macOS/BSD.
const TELEMETRY_SCRIPT: &str = r#"
printf 'KERNEL=%s\n' "$(uname -sr 2>/dev/null || echo unknown)"
if [ -r /proc/uptime ]; then
  printf 'UPTIME_SECS=%s\n' "$(cut -d. -f1 /proc/uptime)"
fi
if [ -r /proc/loadavg ]; then
  printf 'LOAD=%s\n' "$(awk '{print $1" "$2" "$3}' /proc/loadavg)"
else
  printf 'LOAD=%s\n' "$(uptime 2>/dev/null | sed 's/.*load averages*: *//')"
fi
printf 'CORES=%s\n' "$(nproc 2>/dev/null || sysctl -n hw.ncpu 2>/dev/null || echo '')"
if [ -r /proc/meminfo ]; then
  awk '/^MemTotal:/{t=$2} /^MemAvailable:/{a=$2} END{if(t>0) printf "MEM_KB=%d %d\n", t-a, t}' /proc/meminfo
fi
df -kP / 2>/dev/null | awk 'NR==2 {gsub(/%/,"",$5); printf "DISK_KB=%s %s %s\n", $3, $2, $5}'
if command -v tmux >/dev/null 2>&1; then
  printf 'TMUX=%s\n' "$(tmux list-sessions -F '#{session_name}' 2>/dev/null | paste -sd, -)"
fi
"#;

use crate::ssh::options::{HostKeyPolicy, NO_FORWARDS, enrich_host_key_error};

pub async fn fetch_telemetry(
    config_path: Option<&Path>,
    ssh_target: &str,
    host_key_policy: HostKeyPolicy,
) -> Result<HostTelemetry, String> {
    let mut cmd = Command::new("ssh");
    if let Some(cfg) = config_path {
        cmd.arg("-F").arg(cfg);
    }
    cmd.args(NO_FORWARDS);
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        host_key_policy.ssh_option_arg(),
        "-o",
        "ConnectTimeout=6",
        "-o",
        "ConnectionAttempts=1",
        ssh_target,
        TELEMETRY_SCRIPT,
    ]);

    let output = match timeout(Duration::from_secs(8), cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => return Err(format!("ssh error: {err}")),
        Err(_) => return Err("telemetry timed out".to_string()),
    };

    if !output.status.success() {
        let raw_stderr = String::from_utf8_lossy(&output.stderr);
        let enriched = enrich_host_key_error(&raw_stderr, ssh_target, host_key_policy);
        let first = enriched
            .lines()
            .next()
            .unwrap_or("telemetry failed")
            .trim()
            .to_string();
        return Err(first);
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    Ok(parse_telemetry_output(&stdout))
}

pub fn parse_telemetry_output(raw: &str) -> HostTelemetry {
    let mut kernel = "unknown".to_string();
    let mut uptime_pretty = "n/a".to_string();
    let mut load_avg = "n/a".to_string();
    let mut cpu_cores = None;
    let mut mem_used_mb = None;
    let mut mem_total_mb = None;
    let mut disk_used_kb = None;
    let mut disk_total_kb = None;
    let mut disk_pct = None;
    let mut tmux_sessions = Vec::new();

    for line in raw.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k {
            "KERNEL" if !v.is_empty() => kernel = v.to_string(),
            "UPTIME_SECS" => {
                if let Ok(secs) = v.parse::<u64>() {
                    uptime_pretty = format_uptime(secs);
                }
            }
            "LOAD" if !v.is_empty() => load_avg = v.to_string(),
            "CORES" => {
                if let Ok(n) = v.parse::<u32>() {
                    cpu_cores = Some(n);
                }
            }
            "MEM_KB" => {
                let parts: Vec<&str> = v.split_whitespace().collect();
                if parts.len() == 2
                    && let (Ok(used_kb), Ok(total_kb)) =
                        (parts[0].parse::<u64>(), parts[1].parse::<u64>())
                {
                    mem_used_mb = Some(used_kb / 1024);
                    mem_total_mb = Some(total_kb / 1024);
                }
            }
            "DISK_KB" => {
                let parts: Vec<&str> = v.split_whitespace().collect();
                if parts.len() == 3 {
                    disk_used_kb = parts[0].parse::<u64>().ok();
                    disk_total_kb = parts[1].parse::<u64>().ok();
                    disk_pct = parts[2].parse::<u8>().ok();
                }
            }
            "TMUX" if !v.is_empty() => {
                tmux_sessions = v
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
                    .collect();
            }
            _ => {}
        }
    }

    HostTelemetry {
        kernel,
        uptime_pretty,
        load_avg,
        cpu_cores,
        mem_used_mb,
        mem_total_mb,
        disk_used_kb,
        disk_total_kb,
        disk_pct,
        tmux_sessions,
    }
}

pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h {mins}m")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else {
        format!("{mins}m")
    }
}

pub fn render_bar(pct: u8, width: usize) -> String {
    let filled = ((pct as usize * width) + 50) / 100;
    let filled = filled.min(width);
    format!("{}{}", "█".repeat(filled), "░".repeat(width - filled))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_structured_telemetry_output() {
        let sample = "\
KERNEL=Linux 6.8.0-45-generic
UPTIME_SECS=93780
LOAD=0.42 0.35 0.28
CORES=8
MEM_KB=4194304 16777216
DISK_KB=20971520 104857600 20
TMUX=main,deploy
";
        let t = parse_telemetry_output(sample);
        assert_eq!(t.kernel, "Linux 6.8.0-45-generic");
        assert_eq!(t.uptime_pretty, "1d 2h 3m");
        assert_eq!(t.load_avg, "0.42 0.35 0.28");
        assert_eq!(t.cpu_cores, Some(8));
        assert_eq!(t.mem_used_mb, Some(4096));
        assert_eq!(t.mem_total_mb, Some(16384));
        assert_eq!(t.mem_pct(), Some(25));
        assert_eq!(t.disk_pct, Some(20));
        assert_eq!(t.tmux_sessions, vec!["main", "deploy"]);
        assert_eq!(render_bar(50, 8), "████░░░░");
    }
}
