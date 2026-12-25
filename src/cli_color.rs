//! ANSI colors of the CLI output: only for a terminal, never with `NO_COLOR` set
//! (<https://no-color.org>).

use std::borrow::Cow;
use std::io::IsTerminal;

/// `text` as it should be printed on stdout.
pub fn stdout(text: &str) -> Cow<'_, str> {
    adapt(text, std::io::stdout().is_terminal())
}

/// `text` as it should be printed on stderr.
pub fn stderr(text: &str) -> Cow<'_, str> {
    adapt(text, std::io::stderr().is_terminal())
}

fn adapt(text: &str, is_terminal: bool) -> Cow<'_, str> {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    if is_terminal && !no_color {
        Cow::Borrowed(text)
    } else {
        Cow::Owned(strip_sgr(text))
    }
}

/// Remove `ESC [ … m` sequences.
fn strip_sgr(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("\x1b[") {
        let params = &rest[start + 2..];
        let len = params
            .find(|c: char| !c.is_ascii_digit() && c != ';')
            .unwrap_or(params.len());
        if params[len..].starts_with('m') {
            out.push_str(&rest[..start]);
            rest = &params[len + 1..];
        } else {
            out.push_str(&rest[..start + 2]);
            rest = params;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_colors_and_nothing_else() {
        assert_eq!(
            strip_sgr("\x1b[32m✓ web\x1b[0m \x1b[1;90m[exit 0]\x1b[m"),
            "✓ web [exit 0]"
        );
        assert_eq!(strip_sgr("plain [0m"), "plain [0m");
        assert_eq!(strip_sgr("\x1b[2J\x1b[31mx"), "\x1b[2Jx");
        assert_eq!(strip_sgr("cut \x1b[3"), "cut \x1b[3");
    }

    #[test]
    fn pipes_never_get_colors() {
        assert_eq!(adapt("\x1b[31mx\x1b[0m", false), "x");
    }
}
