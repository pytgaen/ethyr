/// Maximum raw byte length sent via OSC 52 (~100 KB base64 ceiling of xterm/tmux/kitty).
#[cfg(not(test))]
pub const MAX_OSC52_BYTES: usize = 74_994;

/// Best-effort write to the terminal/OS clipboard via OSC 52 (works over SSH & tmux!)
/// plus non-blocking native clipboard command fallback with timeout when available locally.
#[cfg(not(test))]
pub fn write_system_clipboard(text: &str) {
    use std::io::{IsTerminal, Write};
    if text.len() <= MAX_OSC52_BYTES && std::io::stdout().is_terminal() {
        let encoded = base64_encode(text.as_bytes());
        let mut stdout = std::io::stdout();
        let _ = write!(stdout, "\x1b]52;c;{encoded}\x07");
        let _ = stdout.flush();
    }
    if std::env::var_os("SSH_CONNECTION").is_none() {
        let payload = text.as_bytes().to_vec();
        let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
        // Spawn on a detached thread with a strict timeout so a stalled xclip/wl-copy never freezes the UI.
        let _ = std::thread::Builder::new()
            .name("ethyr-clipboard".to_string())
            .spawn(move || {
                use std::process::{Command, Stdio};
                use std::time::{Duration, Instant};

                #[cfg(windows)]
                let candidates: &[(&str, &[&str])] = {
                    let _ = is_wayland;
                    &[("clip.exe", &[])]
                };
                #[cfg(not(windows))]
                let candidates: &[(&str, &[&str])] = if is_wayland {
                    &[("wl-copy", &[])]
                } else {
                    &[
                        ("pbcopy", &[]),
                        ("xclip", &["-in", "-selection", "clipboard"]),
                        ("xsel", &["--clipboard", "--input"]),
                    ]
                };
                for (bin, args) in candidates {
                    if let Ok(mut child) = Command::new(bin)
                        .args(*args)
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                    {
                        if let Some(mut stdin) = child.stdin.take() {
                            let _ = stdin.write_all(&payload);
                        }
                        let deadline = Instant::now() + Duration::from_millis(1500);
                        loop {
                            match child.try_wait() {
                                Ok(Some(_)) | Err(_) => break,
                                Ok(None) => {
                                    if Instant::now() >= deadline {
                                        let _ = child.kill();
                                        let _ = child.wait();
                                        break;
                                    }
                                    std::thread::sleep(Duration::from_millis(15));
                                }
                            }
                        }
                        break;
                    }
                }
            });
    }
}

#[cfg(test)]
pub fn write_system_clipboard(_text: &str) {}

/// Best-effort read from OS clipboard (`wl-paste`, `xclip`, `xsel`, `pbpaste`) with a bounded timeout.
#[cfg(not(test))]
pub(super) fn read_system_clipboard() -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    const MAX_CLIPBOARD_READ_BYTES: usize = 2 * 1024 * 1024;

    #[cfg(windows)]
    let candidates: &[(&str, &[&str])] = &[(
        "powershell",
        &[
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "Get-Clipboard -Raw",
        ],
    )];
    #[cfg(not(windows))]
    let candidates: &[(&str, &[&str])] = &[
        ("wl-paste", &["--no-newline"][..]),
        ("xclip", &["-o", "-selection", "clipboard"][..]),
        ("xsel", &["--clipboard", "--output"][..]),
        ("pbpaste", &[][..]),
    ];

    for (bin, args) in candidates {
        let Ok(mut child) = Command::new(bin)
            .args(*args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            continue;
        };
        let stdout_handle = child.stdout.take().map(|stdout| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = stdout
                    .take(MAX_CLIPBOARD_READ_BYTES as u64)
                    .read_to_end(&mut buf);
                buf
            })
        });
        let deadline = Instant::now() + Duration::from_millis(1000);
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Err(_) => break None,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
            }
        };
        if let Some(st) = status
            && st.success()
            && let Some(h) = stdout_handle
            && let Ok(bytes) = h.join()
        {
            let s = String::from_utf8_lossy(&bytes).to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
    }
    None
}

#[cfg(test)]
pub(super) fn read_system_clipboard() -> Option<String> {
    None
}

#[cfg(not(test))]
pub(super) fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}
