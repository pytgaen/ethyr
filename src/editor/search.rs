use super::*;

impl MiniEditor {
    /// Count total matches for `query` and the 1-based index of the match at/before cursor.
    pub fn search_match_stats(&self, query: &str) -> (usize, usize) {
        if query.is_empty() {
            return (0, 0);
        }
        let mut total = 0usize;
        let mut current = 0usize;
        for (row, line) in self.lines.iter().enumerate() {
            for (start_col, _) in find_matches_in_line(
                line,
                query,
                self.search_case_sensitive,
                self.search_whole_word,
            ) {
                total += 1;
                if row < self.cursor_row || (row == self.cursor_row && start_col <= self.cursor_col)
                {
                    current = total;
                }
            }
        }
        if total > 0 && current == 0 {
            current = 1;
        }
        (current, total)
    }

    /// Forward search wrapping around the buffer (honors `search_case_sensitive` & `search_whole_word`).
    pub fn find_next(&mut self, query: &str, advance_past_cursor: bool) -> bool {
        if query.is_empty() || self.lines.is_empty() {
            return false;
        }
        let n = self.lines.len();
        let start_row = self.cursor_row;
        let start_col = if advance_past_cursor {
            self.cursor_col + 1
        } else {
            self.cursor_col
        };

        for offset in 0..=n {
            let row = (start_row + offset) % n;
            let min_char = if offset == 0 { start_col } else { 0 };
            let matches = find_matches_in_line(
                &self.lines[row],
                query,
                self.search_case_sensitive,
                self.search_whole_word,
            );
            if let Some(&(char_col, _)) = matches.iter().find(|&&(s, _)| s >= min_char) {
                self.selection_anchor = None;
                self.cursor_row = row;
                self.cursor_col = char_col;
                let (cur, tot) = self.search_match_stats(query);
                self.status_hint = Some(format!(
                    "Match [{cur}/{tot}] at Ln {}, Col {}",
                    row + 1,
                    char_col + 1
                ));
                return true;
            }
        }
        self.status_hint = Some(format!("Not found: '{query}'"));
        false
    }

    /// Reverse search wrapping around the buffer (honors `search_case_sensitive` & `search_whole_word`).
    pub fn find_prev(&mut self, query: &str) -> bool {
        if query.is_empty() || self.lines.is_empty() {
            return false;
        }
        let n = self.lines.len();
        let start_row = self.cursor_row;

        for offset in 0..=n {
            let row = (start_row + n - (offset % n)) % n;
            let matches = find_matches_in_line(
                &self.lines[row],
                query,
                self.search_case_sensitive,
                self.search_whole_word,
            );
            let found = if offset == 0 {
                matches
                    .iter()
                    .rev()
                    .find(|&&(s, _)| s < self.cursor_col)
                    .copied()
            } else {
                matches.last().copied()
            };
            if let Some((char_col, _)) = found {
                self.selection_anchor = None;
                self.cursor_row = row;
                self.cursor_col = char_col;
                let (cur, tot) = self.search_match_stats(query);
                self.status_hint = Some(format!(
                    "Match [{cur}/{tot}] at Ln {}, Col {}",
                    row + 1,
                    char_col + 1
                ));
                return true;
            }
        }
        self.status_hint = Some(format!("Not found: '{query}'"));
        false
    }

    /// Cached version of [`Self::search_match_stats`] for hot TUI render frames.
    pub fn search_match_stats_cached(&mut self, query: &str) -> (usize, usize) {
        if query.is_empty() {
            return (0, 0);
        }
        if let Some(((seq, ref q, cs, ww, r, c), stats)) = self.render_cache.search_stats
            && seq == self.edit_seq
            && q == query
            && cs == self.search_case_sensitive
            && ww == self.search_whole_word
            && r == self.cursor_row
            && c == self.cursor_col
        {
            return stats;
        }
        let stats = self.search_match_stats(query);
        self.render_cache.search_stats = Some((
            (
                self.edit_seq,
                query.to_string(),
                self.search_case_sensitive,
                self.search_whole_word,
                self.cursor_row,
                self.cursor_col,
            ),
            stats,
        ));
        stats
    }

    /// Cached version of [`Self::matching_bracket`] for hot TUI render frames.
    pub fn matching_bracket_cached(&mut self) -> Option<((usize, usize), (usize, usize))> {
        if let Some(((seq, r, c), pair)) = self.render_cache.bracket
            && seq == self.edit_seq
            && r == self.cursor_row
            && c == self.cursor_col
        {
            return pair;
        }
        let pair = self.matching_bracket();
        self.render_cache.bracket = Some(((self.edit_seq, self.cursor_row, self.cursor_col), pair));
        pair
    }

    /// Replace the match at cursor (or jump to first match) and advance to the next occurrence.
    pub fn replace_current_and_next(&mut self, find: &str, replace: &str) -> bool {
        if find.is_empty() {
            return false;
        }
        let mut matched_span = find_matches_in_line(
            &self.lines[self.cursor_row],
            find,
            self.search_case_sensitive,
            self.search_whole_word,
        )
        .into_iter()
        .find(|&(s, _)| s == self.cursor_col);

        if matched_span.is_none() {
            if !self.find_next(find, false) {
                return false;
            }
            matched_span = find_matches_in_line(
                &self.lines[self.cursor_row],
                find,
                self.search_case_sensitive,
                self.search_whole_word,
            )
            .into_iter()
            .find(|&(s, _)| s == self.cursor_col);
        }

        let Some((s_char, e_char)) = matched_span else {
            return false;
        };

        let row = self.cursor_row;
        self.with_undo_range(row, row + 1, |ed| {
            let line = &mut ed.lines[row];
            let s_b = char_to_byte_idx(line, s_char);
            let e_b = char_to_byte_idx(line, e_char);
            line.replace_range(s_b..e_b, replace);
            ed.cursor_col = s_char + replace.chars().count();
            ed.selection_anchor = None;
            ed.dirty = true;
        });

        if !self.find_next(find, false) {
            self.status_hint = Some("Replaced (no more matches)".to_string());
        }
        true
    }

    /// Replace every occurrence of `find` with `replace` in a single Undo step
    /// (honors `search_case_sensitive` & `search_whole_word`).
    pub fn replace_all(&mut self, find: &str, replace: &str) -> usize {
        if find.is_empty() {
            return 0;
        }
        let mut total = 0usize;
        let mut first_changed: Option<usize> = None;
        let mut last_changed: usize = 0;
        let mut updated: Vec<(usize, String)> = Vec::new();

        for (row, line) in self.lines.iter().enumerate() {
            let matches = find_matches_in_line(
                line,
                find,
                self.search_case_sensitive,
                self.search_whole_word,
            );
            if matches.is_empty() {
                continue;
            }
            let mut out = String::with_capacity(line.len());
            let mut last_b = 0usize;
            for (s_char, e_char) in matches {
                let s_b = char_to_byte_idx(line, s_char);
                let e_b = char_to_byte_idx(line, e_char);
                out.push_str(&line[last_b..s_b]);
                out.push_str(replace);
                last_b = e_b;
                total += 1;
            }
            out.push_str(&line[last_b..]);
            if first_changed.is_none() {
                first_changed = Some(row);
            }
            last_changed = row;
            updated.push((row, out));
        }

        if let Some(start) = first_changed
            && total > 0
        {
            self.with_undo_range(start, last_changed + 1, |ed| {
                for (row, new_line) in updated {
                    ed.lines[row] = new_line;
                }
                ed.selection_anchor = None;
                ed.clamp_cursor();
                ed.dirty = true;
            });
        }
        total
    }

    /// Find the matching `()[]{}` bracket pair if the cursor sits on or right after a bracket.
    pub fn matching_bracket(&self) -> Option<((usize, usize), (usize, usize))> {
        let row = self.cursor_row;
        let line = self.lines.get(row)?;
        let chars: Vec<char> = line.chars().collect();
        let (b_col, ch) = if self.cursor_col < chars.len() && is_bracket(chars[self.cursor_col]) {
            (self.cursor_col, chars[self.cursor_col])
        } else if self.cursor_col > 0
            && self.cursor_col - 1 < chars.len()
            && is_bracket(chars[self.cursor_col - 1])
        {
            (self.cursor_col - 1, chars[self.cursor_col - 1])
        } else {
            return None;
        };

        let (target, forward) = match ch {
            '(' => (')', true),
            '[' => (']', true),
            '{' => ('}', true),
            ')' => ('(', false),
            ']' => ('[', false),
            '}' => ('{', false),
            _ => return None,
        };

        const MAX_SCAN_LINES: usize = 500;
        let mut depth = 0usize;
        if forward {
            let end_row = (row + MAX_SCAN_LINES).min(self.lines.len());
            for (r, l) in self.lines.iter().enumerate().take(end_row).skip(row) {
                let cs: Vec<char> = l.chars().collect();
                let mut in_quote: Option<char> = None;
                let mut c = 0usize;
                while c < cs.len() {
                    let cur = cs[c];
                    if let Some(q) = in_quote {
                        if cur == '\\' && c + 1 < cs.len() {
                            c += 2;
                            continue;
                        }
                        if cur == q {
                            in_quote = None;
                        }
                        c += 1;
                        continue;
                    }
                    if cur == '"' || cur == '\'' {
                        in_quote = Some(cur);
                        c += 1;
                        continue;
                    }
                    if r == row && c < b_col {
                        c += 1;
                        continue;
                    }
                    if cur == ch {
                        depth += 1;
                    } else if cur == target {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return Some(((row, b_col), (r, c)));
                        }
                    }
                    c += 1;
                }
            }
        } else {
            let start_row = row.saturating_sub(MAX_SCAN_LINES);
            for r in (start_row..=row).rev() {
                let cs: Vec<char> = self.lines[r].chars().collect();
                // Pre-mark chars outside quotes on this line cleanly left-to-right.
                let mut outside = vec![true; cs.len()];
                let mut in_quote: Option<char> = None;
                let mut idx = 0usize;
                while idx < cs.len() {
                    let cur = cs[idx];
                    if let Some(q) = in_quote {
                        outside[idx] = false;
                        if cur == '\\' && idx + 1 < cs.len() {
                            outside[idx + 1] = false;
                            idx += 2;
                            continue;
                        }
                        if cur == q {
                            in_quote = None;
                        }
                        idx += 1;
                        continue;
                    }
                    if cur == '"' || cur == '\'' {
                        outside[idx] = false;
                        in_quote = Some(cur);
                    }
                    idx += 1;
                }
                let max_c = if r == row { b_col + 1 } else { cs.len() };
                for c in (0..max_c).rev() {
                    if !outside[c] {
                        continue;
                    }
                    let cur = cs[c];
                    if cur == ch {
                        depth += 1;
                    } else if cur == target {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            return Some(((row, b_col), (r, c)));
                        }
                    }
                }
            }
        }
        None
    }
}

pub(super) fn is_bracket(c: char) -> bool {
    matches!(c, '(' | ')' | '[' | ']' | '{' | '}')
}

pub(super) fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Find non-overlapping `(start_char, end_char)` match ranges in `line` (char indices into the
/// original `line`, even when Unicode case-folding expands a single char such as `'İ'` to multiple chars).
pub fn find_matches_in_line(
    line: &str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
) -> Vec<(usize, usize)> {
    if query.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        let line_chars: Vec<char> = line.chars().collect();
        let q_chars: Vec<char> = query.chars().collect();
        let qlen = q_chars.len();
        if qlen == 0 || qlen > line_chars.len() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut i = 0usize;
        while i + qlen <= line_chars.len() {
            if line_chars[i..i + qlen] == q_chars[..] {
                let left_ok = !whole_word || i == 0 || !is_ident_char(line_chars[i - 1]);
                let right_ok = !whole_word
                    || i + qlen == line_chars.len()
                    || !is_ident_char(line_chars[i + qlen]);
                if left_ok && right_ok {
                    out.push((i, i + qlen));
                    i += qlen;
                    continue;
                }
            }
            i += 1;
        }
        return out;
    }

    // Case-insensitive search with an exact mapping from folded-char index back to original char index.
    let orig_chars: Vec<char> = line.chars().collect();
    let mut folded: Vec<char> = Vec::with_capacity(orig_chars.len());
    let mut folded_to_orig: Vec<usize> = Vec::with_capacity(orig_chars.len());
    let mut is_orig_start: Vec<bool> = Vec::with_capacity(orig_chars.len());
    for (orig_idx, &ch) in orig_chars.iter().enumerate() {
        for (k, lc) in ch.to_lowercase().enumerate() {
            folded.push(lc);
            folded_to_orig.push(orig_idx);
            is_orig_start.push(k == 0);
        }
    }
    let q_chars: Vec<char> = query.to_lowercase().chars().collect();
    let qlen = q_chars.len();
    if qlen == 0 || qlen > folded.len() {
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut i = 0usize;
    while i + qlen <= folded.len() {
        let starts_clean = is_orig_start[i];
        let ends_clean = i + qlen == folded.len() || is_orig_start[i + qlen];
        if starts_clean && ends_clean && folded[i..i + qlen] == q_chars[..] {
            let orig_start = folded_to_orig[i];
            let orig_end = folded_to_orig[i + qlen - 1] + 1;
            let left_ok =
                !whole_word || orig_start == 0 || !is_ident_char(orig_chars[orig_start - 1]);
            let right_ok =
                !whole_word || orig_end == orig_chars.len() || !is_ident_char(orig_chars[orig_end]);
            if left_ok && right_ok {
                out.push((orig_start, orig_end));
                i += qlen;
                continue;
            }
        }
        i += 1;
    }
    out
}
