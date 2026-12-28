//! Fitting names into narrow columns without making them ambiguous.

use std::borrow::Cow;
use std::path::Path;

use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::text::Span;

const ELLIPSIS: char = '…';

/// `path` as people write it: from `~` when it is in the home directory.
pub fn from_home(path: &Path) -> String {
    let home = dirs::home_dir().filter(|home| home.parent().is_some());
    match home.and_then(|home| path.strip_prefix(home).ok().map(Path::to_path_buf)) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

pub fn width(text: &str) -> usize {
    Span::raw(text).width()
}

/// Longest prefix of `chars` at most `max` columns wide.
fn take_width(chars: impl Iterator<Item = char>, max: usize) -> Vec<char> {
    let mut used = 0;
    chars
        .take_while(|c| {
            used += width(c.encode_utf8(&mut [0; 4]));
            used <= max
        })
        .collect()
}

/// Shorten `text` to `max` columns, dropping the middle: `shop-frontend-prod-01` and
/// `shop-frontend-prod-02` stay distinct, and file names keep their extension.
pub fn truncate_middle(text: &str, max: usize) -> Cow<'_, str> {
    if width(text) <= max {
        return Cow::Borrowed(text);
    }
    let Some(room) = max.checked_sub(1) else {
        return Cow::Borrowed("");
    };
    // The end tells names apart more often than the beginning.
    let head = take_width(text.chars(), room * 2 / 5);
    let head_width = width(&head.iter().collect::<String>());
    let tail = take_width(text.chars().rev(), room - head_width);
    let mut out: String = head.into_iter().collect();
    out.push(ELLIPSIS);
    out.extend(tail.into_iter().rev());
    Cow::Owned(out)
}

/// Shorten `text` to `max` columns, dropping the end.
pub fn truncate_end(text: &str, max: usize) -> Cow<'_, str> {
    if width(text) <= max {
        return Cow::Borrowed(text);
    }
    let Some(room) = max.checked_sub(1) else {
        return Cow::Borrowed("");
    };
    let mut out: String = take_width(text.chars(), room).into_iter().collect();
    out.push(ELLIPSIS);
    Cow::Owned(out)
}

/// Rows taken by one line of text once wrapped at `max` columns, words being kept whole when
/// they fit on a row.
pub fn wrapped_rows(text: &str, max: usize) -> usize {
    let max = max.max(1);
    let (mut rows, mut used) = (1, 0);
    for word in text.split(' ') {
        let word_width = width(word);
        if used > 0 && used + 1 + word_width <= max {
            used += 1 + word_width;
            continue;
        }
        if used > 0 {
            rows += 1;
        }
        rows += word_width.saturating_sub(1) / max;
        used = match word_width % max {
            0 if word_width > 0 => max,
            rest => rest,
        };
    }
    rows
}

/// Column widths a `Table` gives to `constraints` inside `inner_width` (its area minus borders),
/// so that cells can be shortened to fit instead of being cut.
pub fn column_widths(
    constraints: &[Constraint],
    inner_width: u16,
    highlight_symbol: &str,
) -> Vec<u16> {
    let area = Rect::new(
        0,
        0,
        inner_width.saturating_sub(width(highlight_symbol) as u16),
        1,
    );
    Layout::horizontal(constraints)
        .spacing(1)
        .split(area)
        .iter()
        .map(|column| column.width)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_of_the_home_directory_starts_with_a_tilde() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(from_home(&home), "~");
        assert_eq!(from_home(&home.join(".ssh/config")), "~/.ssh/config");
        assert_eq!(from_home(Path::new("/etc/hosts")), "/etc/hosts");
        // Another user, whose name starts the same way.
        let mut other = home.into_os_string();
        other.push("2/notes");
        assert_eq!(from_home(Path::new(&other)), other.to_string_lossy());
    }

    #[test]
    fn similar_names_stay_distinct() {
        let names = [
            "shop-frontend-prod-01",
            "shop-frontend-prod-02",
            "shop-frontend-staging",
        ];
        let short: Vec<_> = names.iter().map(|n| truncate_middle(n, 12)).collect();
        assert_eq!(short, ["shop…prod-01", "shop…prod-02", "shop…staging"]);
        assert_eq!(
            truncate_middle("docker-compose.override.yml", 14),
            "docke…ride.yml"
        );
    }

    #[test]
    fn counts_wrapped_rows() {
        assert_eq!(wrapped_rows("", 10), 1);
        assert_eq!(wrapped_rows("one two", 7), 1);
        assert_eq!(wrapped_rows("one two", 6), 2);
        assert_eq!(wrapped_rows("in /a/path/of/25/characters/", 10), 4);
    }

    #[test]
    fn never_exceeds_the_width() {
        for text in [
            "short",
            "a-rather-long-name",
            "日本語のファイル名.txt",
            "é",
            "",
        ] {
            for max in 0..25 {
                assert!(width(&truncate_middle(text, max)) <= max, "{text} at {max}");
                assert!(width(&truncate_end(text, max)) <= max, "{text} at {max}");
            }
            assert_eq!(truncate_middle(text, 40), text);
            assert_eq!(truncate_end(text, 40), text);
        }
        assert_eq!(truncate_end("prod, web, front", 9), "prod, we…");
    }
}
