use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

pub const MAX_DIFF_BYTES: usize = 2 * 1024 * 1024;
const CONTEXT_LINES: usize = 3;
const MAX_DP_CELLS: usize = 2_500_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffRow {
    Equal {
        left_no: usize,
        right_no: usize,
        text: String,
    },
    Delete {
        left_no: usize,
        text: String,
    },
    Insert {
        right_no: usize,
        text: String,
    },
    /// Visual separator inserted in compact context mode between distant hunks.
    HunkGap {
        skipped: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideKind {
    Equal,
    Delete,
    Insert,
    Empty,
}

#[derive(Debug, Clone)]
pub struct SideBySideRow {
    pub left_no: Option<usize>,
    pub left_text: String,
    pub left_kind: SideKind,
    pub right_no: Option<usize>,
    pub right_text: String,
    pub right_kind: SideKind,
    pub gap_skipped: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct FileDiffState {
    pub left_label: String,
    pub right_label: String,
    pub rows: Vec<DiffRow>,
    pub added: usize,
    pub removed: usize,
    pub side_by_side: bool,
    pub compact_context: bool,
    pub scroll: usize,
    compact_unified: Vec<DiffRow>,
    full_sbs: Vec<SideBySideRow>,
    compact_sbs: Vec<SideBySideRow>,
}

impl FileDiffState {
    pub fn from_texts(left_label: String, right_label: String, left: &str, right: &str) -> Self {
        let left_lines: Vec<String> = left.lines().map(|l| l.replace('\t', "    ")).collect();
        let right_lines: Vec<String> = right.lines().map(|l| l.replace('\t', "    ")).collect();
        let rows = compute_line_diff(&left_lines, &right_lines);
        let added = rows
            .iter()
            .filter(|r| matches!(r, DiffRow::Insert { .. }))
            .count();
        let removed = rows
            .iter()
            .filter(|r| matches!(r, DiffRow::Delete { .. }))
            .count();
        let identical = added == 0 && removed == 0;
        let compact_unified = if identical {
            Vec::new()
        } else {
            build_compact_unified(&rows)
        };
        let full_sbs = if identical {
            Vec::new()
        } else {
            build_side_by_side(&rows)
        };
        let compact_sbs = if identical {
            Vec::new()
        } else {
            build_side_by_side(&compact_unified)
        };
        Self {
            left_label,
            right_label,
            rows,
            added,
            removed,
            side_by_side: false,
            compact_context: true,
            scroll: 0,
            compact_unified,
            full_sbs,
            compact_sbs,
        }
    }

    pub fn is_identical(&self) -> bool {
        self.added == 0 && self.removed == 0
    }

    /// Rows currently displayed in unified mode (respects `compact_context`, zero-copy).
    pub fn visible_unified_rows(&self) -> &[DiffRow] {
        if !self.compact_context || self.is_identical() {
            &self.rows
        } else {
            &self.compact_unified
        }
    }

    /// Rows currently displayed in side-by-side mode (pairs contiguous Delete + Insert blocks, zero-copy).
    pub fn visible_side_by_side_rows(&self) -> &[SideBySideRow] {
        if self.is_identical() {
            &[]
        } else if self.compact_context {
            &self.compact_sbs
        } else {
            &self.full_sbs
        }
    }

    pub fn display_len(&self) -> usize {
        if self.side_by_side {
            self.visible_side_by_side_rows().len()
        } else {
            self.visible_unified_rows().len()
        }
    }

    /// Indices in the active view where each contiguous change hunk begins.
    pub fn hunk_starts(&self) -> Vec<usize> {
        let mut starts = Vec::new();
        let mut in_change = false;
        if self.side_by_side {
            for (idx, row) in self.visible_side_by_side_rows().iter().enumerate() {
                let changed = row.gap_skipped.is_none()
                    && (row.left_kind == SideKind::Delete || row.right_kind == SideKind::Insert);
                if changed && !in_change {
                    starts.push(idx);
                }
                in_change = changed;
            }
        } else {
            for (idx, row) in self.visible_unified_rows().iter().enumerate() {
                let changed = matches!(row, DiffRow::Delete { .. } | DiffRow::Insert { .. });
                if changed && !in_change {
                    starts.push(idx);
                }
                in_change = changed;
            }
        }
        starts
    }

    pub fn jump_next_hunk(&mut self) {
        let hunks = self.hunk_starts();
        if hunks.is_empty() {
            return;
        }
        if let Some(&next) = hunks.iter().find(|&&idx| idx > self.scroll) {
            self.scroll = next;
        } else {
            self.scroll = hunks[0];
        }
    }

    pub fn jump_prev_hunk(&mut self) {
        let hunks = self.hunk_starts();
        if hunks.is_empty() {
            return;
        }
        if let Some(&prev) = hunks.iter().rev().find(|&&idx| idx < self.scroll) {
            self.scroll = prev;
        } else if let Some(&last) = hunks.last() {
            self.scroll = last;
        }
    }
}

fn build_compact_unified(rows: &[DiffRow]) -> Vec<DiffRow> {
    let n = rows.len();
    let mut keep = vec![false; n];
    for (i, row) in rows.iter().enumerate() {
        if matches!(row, DiffRow::Delete { .. } | DiffRow::Insert { .. }) {
            let start = i.saturating_sub(CONTEXT_LINES);
            let end = (i + CONTEXT_LINES + 1).min(n);
            for slot in &mut keep[start..end] {
                *slot = true;
            }
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < n {
        if keep[i] {
            out.push(rows[i].clone());
            i += 1;
        } else {
            let start = i;
            while i < n && !keep[i] {
                i += 1;
            }
            out.push(DiffRow::HunkGap { skipped: i - start });
        }
    }
    out
}

fn build_side_by_side(unified: &[DiffRow]) -> Vec<SideBySideRow> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < unified.len() {
        match &unified[i] {
            DiffRow::HunkGap { skipped } => {
                out.push(SideBySideRow {
                    left_no: None,
                    left_text: String::new(),
                    left_kind: SideKind::Empty,
                    right_no: None,
                    right_text: String::new(),
                    right_kind: SideKind::Empty,
                    gap_skipped: Some(*skipped),
                });
                i += 1;
            }
            DiffRow::Equal {
                left_no,
                right_no,
                text,
            } => {
                out.push(SideBySideRow {
                    left_no: Some(*left_no),
                    left_text: text.clone(),
                    left_kind: SideKind::Equal,
                    right_no: Some(*right_no),
                    right_text: text.clone(),
                    right_kind: SideKind::Equal,
                    gap_skipped: None,
                });
                i += 1;
            }
            DiffRow::Delete { .. } | DiffRow::Insert { .. } => {
                let mut dels: Vec<(usize, String)> = Vec::new();
                let mut ins: Vec<(usize, String)> = Vec::new();
                while i < unified.len() {
                    match &unified[i] {
                        DiffRow::Delete { left_no, text } => {
                            dels.push((*left_no, text.clone()));
                            i += 1;
                        }
                        DiffRow::Insert { right_no, text } => {
                            ins.push((*right_no, text.clone()));
                            i += 1;
                        }
                        _ => break,
                    }
                }
                let count = dels.len().max(ins.len());
                for k in 0..count {
                    let (lno, ltxt, lkind) = match dels.get(k) {
                        Some((n, t)) => (Some(*n), t.clone(), SideKind::Delete),
                        None => (None, String::new(), SideKind::Empty),
                    };
                    let (rno, rtxt, rkind) = match ins.get(k) {
                        Some((n, t)) => (Some(*n), t.clone(), SideKind::Insert),
                        None => (None, String::new(), SideKind::Empty),
                    };
                    out.push(SideBySideRow {
                        left_no: lno,
                        left_text: ltxt,
                        left_kind: lkind,
                        right_no: rno,
                        right_text: rtxt,
                        right_kind: rkind,
                        gap_skipped: None,
                    });
                }
            }
        }
    }
    out
}

fn line_hash(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Computes a line-by-line diff with common prefix/suffix trimming and LCS DP.
/// Falls back to a linear paired diff if the trimmed middle exceeds `MAX_DP_CELLS`.
pub fn compute_line_diff(left: &[String], right: &[String]) -> Vec<DiffRow> {
    let mut prefix = 0;
    let min_len = left.len().min(right.len());
    while prefix < min_len && left[prefix] == right[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < (min_len - prefix)
        && left[left.len() - 1 - suffix] == right[right.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut out = Vec::with_capacity(left.len().max(right.len()));
    for (i, line) in left.iter().take(prefix).enumerate() {
        out.push(DiffRow::Equal {
            left_no: i + 1,
            right_no: i + 1,
            text: line.clone(),
        });
    }

    let l_mid = &left[prefix..left.len() - suffix];
    let r_mid = &right[prefix..right.len() - suffix];
    let m = l_mid.len();
    let n = r_mid.len();

    if m == 0 {
        for (j, line) in r_mid.iter().enumerate() {
            out.push(DiffRow::Insert {
                right_no: prefix + j + 1,
                text: line.clone(),
            });
        }
    } else if n == 0 {
        for (i, line) in l_mid.iter().enumerate() {
            out.push(DiffRow::Delete {
                left_no: prefix + i + 1,
                text: line.clone(),
            });
        }
    } else if m.saturating_mul(n) <= MAX_DP_CELLS {
        let lh: Vec<u64> = l_mid.iter().map(|s| line_hash(s)).collect();
        let rh: Vec<u64> = r_mid.iter().map(|s| line_hash(s)).collect();
        let cols = n + 1;
        let mut dp = vec![0u32; (m + 1) * cols];
        for i in (0..m).rev() {
            for j in (0..n).rev() {
                dp[i * cols + j] = if lh[i] == rh[j] && l_mid[i] == r_mid[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let (mut i, mut j) = (0usize, 0usize);
        while i < m && j < n {
            if lh[i] == rh[j] && l_mid[i] == r_mid[j] {
                out.push(DiffRow::Equal {
                    left_no: prefix + i + 1,
                    right_no: prefix + j + 1,
                    text: l_mid[i].clone(),
                });
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                out.push(DiffRow::Delete {
                    left_no: prefix + i + 1,
                    text: l_mid[i].clone(),
                });
                i += 1;
            } else {
                out.push(DiffRow::Insert {
                    right_no: prefix + j + 1,
                    text: r_mid[j].clone(),
                });
                j += 1;
            }
        }
        while i < m {
            out.push(DiffRow::Delete {
                left_no: prefix + i + 1,
                text: l_mid[i].clone(),
            });
            i += 1;
        }
        while j < n {
            out.push(DiffRow::Insert {
                right_no: prefix + j + 1,
                text: r_mid[j].clone(),
            });
            j += 1;
        }
    } else {
        // Large-file fallback: emit deleted block then inserted block for the changed middle.
        for (i, line) in l_mid.iter().enumerate() {
            out.push(DiffRow::Delete {
                left_no: prefix + i + 1,
                text: line.clone(),
            });
        }
        for (j, line) in r_mid.iter().enumerate() {
            out.push(DiffRow::Insert {
                right_no: prefix + j + 1,
                text: line.clone(),
            });
        }
    }

    let l_tail = left.len() - suffix;
    let r_tail = right.len() - suffix;
    for k in 0..suffix {
        out.push(DiffRow::Equal {
            left_no: l_tail + k + 1,
            right_no: r_tail + k + 1,
            text: left[l_tail + k].clone(),
        });
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_files_report_zero_changes() {
        let diff = FileDiffState::from_texts(
            "a.conf".into(),
            "b.conf".into(),
            "line1\nline2\n",
            "line1\nline2\n",
        );
        assert!(diff.is_identical());
        assert_eq!(diff.added, 0);
        assert_eq!(diff.removed, 0);
        assert!(diff.hunk_starts().is_empty());
    }

    #[test]
    fn computes_unified_compact_and_side_by_side_hunks() {
        let left = "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nold_tail\n";
        let right = "l1\nl2_mod\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nnew_tail\nextra\n";
        let mut diff = FileDiffState::from_texts("left".into(), "right".into(), left, right);
        assert_eq!(diff.removed, 2);
        assert_eq!(diff.added, 3);

        // Two distinct hunks in compact mode.
        let hunks = diff.hunk_starts();
        assert_eq!(hunks.len(), 2);
        diff.jump_next_hunk();
        assert_eq!(diff.scroll, hunks[0]);
        diff.jump_next_hunk();
        assert_eq!(diff.scroll, hunks[1]);
        diff.jump_prev_hunk();
        assert_eq!(diff.scroll, hunks[0]);

        // Side-by-side pairs delete and insert on the same visual row.
        diff.side_by_side = true;
        let sbs = diff.visible_side_by_side_rows();
        assert!(sbs.iter().any(|r| {
            r.left_kind == SideKind::Delete
                && r.left_text == "l2"
                && r.right_kind == SideKind::Insert
                && r.right_text == "l2_mod"
        }));
    }
}
