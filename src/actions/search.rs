//! Ranking of the Command Palette: words as they are typed come before scattered letters.

/// Where a word of the query was found, from the least to the most telling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    InsideAWord,
    Keyword,
    Label,
}

/// How well a line answers the query: greater is better.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextMatch {
    place: Place,
    opens_label: bool,
}

impl TextMatch {
    /// Every word typed starts a word of the label.
    pub fn is_in_label(self) -> bool {
        self.place == Place::Label
    }

    /// The same match, ranked after a label that starts with what was typed.
    pub fn not_opening(self) -> Self {
        Self {
            opens_label: false,
            ..self
        }
    }
}

/// Positions of `word` in `text`, both in lower case, with whether it starts a word there.
fn occurrences<'a>(text: &'a str, word: &'a str) -> impl Iterator<Item = (usize, bool)> + 'a {
    text.match_indices(word).map(|(at, _)| {
        let before = text[..at].chars().next_back();
        (at, before.is_none_or(|c| !c.is_alphanumeric()))
    })
}

/// Every word of `query` must be in `label` or `keywords`, whatever the case.
pub fn match_words(query: &str, label: &str, keywords: &str) -> Option<TextMatch> {
    let (label, keywords) = (label.to_lowercase(), keywords.to_lowercase());
    let mut found: Option<TextMatch> = None;
    for word in query.to_lowercase().split_whitespace() {
        let place = if occurrences(&label, word).any(|(_, starts)| starts) {
            Place::Label
        } else if occurrences(&keywords, word).any(|(_, starts)| starts) {
            Place::Keyword
        } else if label.contains(word) || keywords.contains(word) {
            Place::InsideAWord
        } else {
            return None;
        };
        let opens_label = label.starts_with(word);
        found = Some(match found {
            None => TextMatch { place, opens_label },
            Some(so_far) => TextMatch {
                place: so_far.place.min(place),
                opens_label: so_far.opens_label || opens_label,
            },
        });
    }
    found
}

/// Whether a word of `query` is one of the words of `label`, in full.
pub fn has_whole_word(query: &str, label: &str) -> bool {
    let label = label.to_lowercase();
    query.to_lowercase().split_whitespace().any(|word| {
        occurrences(&label, word).any(|(at, starts)| {
            let after = label[at + word.len()..].chars().next();
            starts && after.is_none_or(|c| !c.is_alphanumeric())
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_of_the_label_come_before_keywords_and_scattered_letters() {
        let label = match_words("ping", "Ping web-1", "").unwrap();
        let later = match_words("ping", "Send a ping", "").unwrap();
        let keyword = match_words("ping", "Check latency", "ping reachability").unwrap();
        let inside = match_words("ping", "Cycle host grouping mode", "").unwrap();
        assert!(label > later && later > keyword && keyword > inside);
        assert_eq!(
            match_words("ping", "Invert selection in active pane", ""),
            None
        );
    }

    #[test]
    fn every_word_counts_and_case_does_not() {
        assert!(match_words("SSH api-1", "SSH to prod--api-1", "").is_some());
        assert_eq!(match_words("ssh api-2", "SSH to prod--api-1", ""), None);
        assert!(match_words("", "SSH", "").is_none());
        assert!(has_whole_word("key", "Copy SSH public key to web"));
        assert!(!has_whole_word("key", "Show Keybindings & Help"));
        // Lower case may take more bytes than upper case.
        assert!(match_words("x", "İİ x", "İ").is_some());
    }
}
