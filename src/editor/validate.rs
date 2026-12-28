use super::*;

/// Lightweight live syntax validator for JSON, TOML, YAML (basic), and SSH config.
pub fn validate_buffer(syntax: SyntaxKind, lines: &[String]) -> Vec<EditorDiagnostic> {
    match syntax {
        SyntaxKind::Json => {
            let text = lines.join("\n");
            if text.trim().is_empty() {
                return Vec::new();
            }
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(_) => Vec::new(),
                Err(err) => {
                    let line = err.line().saturating_sub(1);
                    let col = Some(err.column().saturating_sub(1));
                    let raw = err.to_string();
                    let msg = raw
                        .split(" at line ")
                        .next()
                        .unwrap_or(&raw)
                        .trim()
                        .to_string();
                    vec![EditorDiagnostic {
                        line,
                        col,
                        message: msg,
                    }]
                }
            }
        }
        SyntaxKind::Toml => {
            let text = lines.join("\n");
            if text.trim().is_empty() {
                return Vec::new();
            }
            match toml::from_str::<toml::Value>(&text) {
                Ok(_) => Vec::new(),
                Err(err) => {
                    let (line, col) = err
                        .span()
                        .map(|r| byte_offset_to_line_col(&text, r.start))
                        .unwrap_or((0, 0));
                    vec![EditorDiagnostic {
                        line,
                        col: Some(col),
                        message: err.message().to_string(),
                    }]
                }
            }
        }
        SyntaxKind::Yaml => validate_yaml_basic(lines),
        SyntaxKind::SshConfig => validate_ssh_config_basic(lines),
        _ => Vec::new(),
    }
}

pub(super) fn byte_offset_to_line_col(text: &str, offset: usize) -> (usize, usize) {
    let clamped = offset.min(text.len());
    let mut line = 0usize;
    let mut last_nl = 0usize;
    for (idx, b) in text.as_bytes()[..clamped].iter().enumerate() {
        if *b == b'\n' {
            line += 1;
            last_nl = idx + 1;
        }
    }
    let col = text[last_nl..clamped].chars().count();
    (line, col)
}

pub(super) fn validate_yaml_basic(lines: &[String]) -> Vec<EditorDiagnostic> {
    let mut diags = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(tab_col) = line
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .position(|c| c == '\t')
        {
            diags.push(EditorDiagnostic {
                line: row,
                col: Some(tab_col),
                message: "YAML forbids tab characters for indentation".to_string(),
            });
            continue;
        }
        if let Some(q) = unclosed_quote_on_line(line, '#') {
            diags.push(EditorDiagnostic {
                line: row,
                col: None,
                message: format!("unclosed string literal ({q})"),
            });
        }
    }
    diags
}

pub(super) fn validate_ssh_config_basic(lines: &[String]) -> Vec<EditorDiagnostic> {
    let mut diags = Vec::new();
    for (row, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(q) = unclosed_quote_on_line(trimmed, '#') {
            diags.push(EditorDiagnostic {
                line: row,
                col: None,
                message: format!("unclosed quote ({q})"),
            });
            continue;
        }
        let mut parts = trimmed.splitn(2, |c: char| c.is_whitespace() || c == '=');
        let key = parts.next().unwrap_or("").trim();
        let val = parts
            .next()
            .unwrap_or("")
            .trim_start_matches([' ', '\t', '='])
            .trim();
        if key.eq_ignore_ascii_case("host") && val.is_empty() {
            diags.push(EditorDiagnostic {
                line: row,
                col: Some(0),
                message: "Host directive requires at least one pattern".to_string(),
            });
        } else if key.eq_ignore_ascii_case("port") {
            let port_tok = val.split_whitespace().next().unwrap_or("");
            if port_tok.parse::<u16>().ok().filter(|&p| p > 0).is_none() {
                diags.push(EditorDiagnostic {
                    line: row,
                    col: Some(0),
                    message: format!("invalid SSH Port '{port_tok}' (expected 1..65535)"),
                });
            }
        }
    }
    diags
}

pub(super) fn unclosed_quote_on_line(line: &str, comment_char: char) -> Option<char> {
    let mut in_quote: Option<char> = None;
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = in_quote {
            if c == '\\' && q == '"' && i + 1 < chars.len() {
                i += 2;
                continue;
            }
            if c == q {
                in_quote = None;
            }
        } else {
            if c == comment_char && (i == 0 || chars[i - 1].is_whitespace()) {
                break;
            }
            if c == '"' || c == '\'' {
                // In YAML/SSH, an apostrophe inside a word (e.g., it's) isn't a quote open.
                let prev_ws = i == 0
                    || chars[i - 1].is_whitespace()
                    || chars[i - 1] == ':'
                    || chars[i - 1] == '=';
                if c == '"' || prev_ws {
                    in_quote = Some(c);
                }
            }
        }
        i += 1;
    }
    in_quote
}
