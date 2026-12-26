use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::editor::{EditorBarMode, MiniEditor, SyntaxKind, find_matches_in_line};
use crate::text_encoding::TextEncoding;
use crate::ui::text::{truncate_middle, width};
use crate::ui::theme;

#[derive(Debug, Default, Clone)]
pub struct EditorLayoutRect {
    pub text_area: Rect,
    /// Maps each visual screen row (0-indexed from `text_area.y`) to `(logical_row, start_char_col)`.
    pub visual_row_map: Vec<(usize, usize)>,
}

/// Render the built-in mini-editor modal and return its hit-test layout for mouse clicks/drags.
pub fn render_mini_editor(frame: &mut Frame, editor: &mut MiniEditor) -> EditorLayoutRect {
    render_mini_editor_mode(frame, editor, false)
}

/// Render the built-in mini-editor edge-to-edge (standalone `ethyr file edit` mode).
pub fn render_mini_editor_fullscreen(
    frame: &mut Frame,
    editor: &mut MiniEditor,
) -> EditorLayoutRect {
    render_mini_editor_mode(frame, editor, true)
}

fn render_mini_editor_mode(
    frame: &mut Frame,
    editor: &mut MiniEditor,
    fullscreen: bool,
) -> EditorLayoutRect {
    let full = frame.area();
    let area = if !fullscreen && full.width >= 90 && full.height >= 26 {
        Rect {
            x: full.x + 2,
            y: full.y + 1,
            width: full.width.saturating_sub(4),
            height: full.height.saturating_sub(2),
        }
    } else {
        full
    };

    frame.render_widget(Clear, area);

    let is_prod = editor.target.is_prod();
    let border_color = if is_prod {
        theme::accent_red()
    } else if editor.dirty {
        theme::accent_yellow()
    } else {
        theme::border_active()
    };

    let dirty_badge = if editor.saving {
        " [saving…]"
    } else if editor.dirty {
        " [● modified]"
    } else {
        ""
    };
    let prod_badge = if is_prod { " ⚠ PROTECTED " } else { "" };
    let wrap_badge = if editor.word_wrap { " [WRAP]" } else { "" };
    let encoding_badge = match editor.encoding {
        TextEncoding::Utf8 => String::new(),
        other => format!(" [{}]", other.label()),
    };
    let diag_badge = if editor.diagnostics.is_empty() {
        String::new()
    } else {
        format!(" [✗ {} err]", editor.diagnostics.len())
    };
    let before = format!(" {prod_badge}Edit: ");
    let after = format!(
        "{dirty_badge}  [{}]{encoding_badge}{wrap_badge}{diag_badge}  Ln {}, Col {} ",
        editor.syntax.label(),
        editor.cursor_row + 1,
        editor.cursor_col + 1
    );
    // A long path is shortened rather than hiding what follows it.
    let room = (area.width as usize).saturating_sub(2 + width(&before) + width(&after));
    let location = editor.target.location_label();
    let title = format!("{before}{}{after}", truncate_middle(&location, room));

    let block = Block::default()
        .title(title)
        .title_style(
            Style::default()
                .fg(if is_prod {
                    theme::accent_red()
                } else {
                    theme::accent_blue()
                })
                .add_modifier(Modifier::BOLD),
        )
        .borders(Borders::ALL)
        .border_style(Style::default().fg(border_color))
        .style(Style::default().bg(theme::bg_surface()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    if inner.height < 2 || inner.width < 10 {
        return EditorLayoutRect::default();
    }

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(1)])
        .split(inner);

    let code_area = chunks[0];
    let bar_area = chunks[1];

    let total_lines = editor.lines.len().max(1);
    let num_digits = total_lines.to_string().len().max(3);
    let gutter_width = (num_digits + 2) as u16; // " 123 │"
    let text_width = (code_area.width.saturating_sub(gutter_width) as usize).max(1);
    let view_height = code_area.height as usize;

    editor.ensure_cursor_visible(view_height, text_width);

    let search_query = match &editor.mode {
        EditorBarMode::Search { query } => query.as_str(),
        EditorBarMode::Replace { find, .. } => find.as_str(),
        _ => editor.last_search.as_str(),
    };
    let search_case = editor.search_case_sensitive;
    let search_word = editor.search_whole_word;
    let sel_range = editor.selection_range();
    let bracket_pair = editor.matching_bracket();
    let mut rendered_lines: Vec<Line> = Vec::with_capacity(view_height);
    let mut visual_row_map: Vec<(usize, usize)> = Vec::with_capacity(view_height);

    let mut logical_row = editor.scroll_row;
    while rendered_lines.len() < view_height {
        if logical_row >= editor.lines.len() {
            rendered_lines.push(Line::from(Span::styled(
                format!("{:>width$} ", "~", width = num_digits),
                Style::default().fg(theme::border_inactive()),
            )));
            continue;
        }

        let is_cur_line = logical_row == editor.cursor_row;
        let has_err = editor.diagnostic_on_line(logical_row).is_some();
        let line_bg = if is_cur_line {
            theme::bg_highlight()
        } else {
            theme::bg_surface()
        };

        let line_text = &editor.lines[logical_row];
        let char_styles = style_line_chars(
            line_text,
            editor.syntax,
            search_query,
            search_case,
            search_word,
            line_bg,
        );
        let chars: Vec<char> = line_text.chars().collect();

        if editor.word_wrap {
            let chunk_count = chars.len().div_ceil(text_width).max(1);
            // Also ensure an extra visual row if cursor sits right at a multiple of text_width
            let total_chunks = if is_cur_line && editor.cursor_col == chunk_count * text_width {
                chunk_count + 1
            } else {
                chunk_count
            };
            for seg in 0..total_chunks {
                if rendered_lines.len() >= view_height {
                    break;
                }
                let seg_start = seg * text_width;
                let seg_end = seg_start + text_width;
                let gutter_text = if seg == 0 {
                    if has_err {
                        format!(
                            "✗{:>width$} ",
                            logical_row + 1,
                            width = num_digits.saturating_sub(1)
                        )
                    } else {
                        format!("{:>width$} ", logical_row + 1, width = num_digits)
                    }
                } else {
                    format!("{:>width$} ", "↪", width = num_digits)
                };
                rendered_lines.push(render_code_row(
                    &gutter_text,
                    logical_row,
                    is_cur_line,
                    has_err && seg == 0,
                    line_bg,
                    &chars,
                    &char_styles,
                    seg_start,
                    seg_end,
                    editor.cursor_col,
                    sel_range,
                    bracket_pair,
                ));
                visual_row_map.push((logical_row, seg_start));
            }
        } else {
            let gutter_text = if has_err {
                format!(
                    "✗{:>width$} ",
                    logical_row + 1,
                    width = num_digits.saturating_sub(1)
                )
            } else {
                format!("{:>width$} ", logical_row + 1, width = num_digits)
            };
            let vis_start = editor.scroll_col;
            let vis_end = vis_start + text_width;
            rendered_lines.push(render_code_row(
                &gutter_text,
                logical_row,
                is_cur_line,
                has_err,
                line_bg,
                &chars,
                &char_styles,
                vis_start,
                vis_end,
                editor.cursor_col,
                sel_range,
                bracket_pair,
            ));
            visual_row_map.push((logical_row, vis_start));
        }

        logical_row += 1;
    }

    frame.render_widget(Paragraph::new(rendered_lines), code_area);
    render_bottom_bar(frame, bar_area, editor);

    EditorLayoutRect {
        text_area: Rect {
            x: code_area.x.saturating_add(gutter_width),
            y: code_area.y,
            width: code_area.width.saturating_sub(gutter_width),
            height: code_area.height,
        },
        visual_row_map,
    }
}

#[allow(clippy::too_many_arguments)]
fn render_code_row(
    gutter_text: &str,
    logical_row: usize,
    is_cur_line: bool,
    has_err: bool,
    line_bg: ratatui::style::Color,
    chars: &[char],
    char_styles: &[Style],
    vis_start: usize,
    vis_end: usize,
    cursor_col: usize,
    sel_range: Option<((usize, usize), (usize, usize))>,
    bracket_pair: Option<((usize, usize), (usize, usize))>,
) -> Line<'static> {
    let gutter_style = if has_err {
        Style::default()
            .fg(theme::accent_red())
            .bg(if is_cur_line {
                line_bg
            } else {
                theme::bg_surface()
            })
            .add_modifier(Modifier::BOLD)
    } else if is_cur_line {
        Style::default()
            .fg(theme::accent_yellow())
            .bg(line_bg)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default()
            .fg(theme::text_muted())
            .bg(theme::bg_surface())
    };

    let mut spans: Vec<Span<'static>> = Vec::new();
    spans.push(Span::styled(gutter_text.to_string(), gutter_style));
    spans.push(Span::styled(
        "│",
        Style::default()
            .fg(if has_err {
                theme::accent_red()
            } else {
                theme::border_inactive()
            })
            .bg(theme::bg_surface()),
    ));

    let sel_style = Style::default()
        .fg(theme::bg_surface())
        .bg(theme::accent_mauve());
    let cursor_style = Style::default()
        .fg(theme::bg_surface())
        .bg(theme::accent_blue())
        .add_modifier(Modifier::BOLD);
    let bracket_style = Style::default()
        .fg(theme::accent_yellow())
        .bg(theme::bg_highlight())
        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED);

    let mut run_text = String::new();
    let mut run_style: Option<Style> = None;

    for col in vis_start..vis_end {
        let is_cursor = is_cur_line && col == cursor_col;
        let pos = (logical_row, col);
        let is_selected = sel_range.is_some_and(|(s, e)| pos >= s && pos < e);
        let is_bracket = bracket_pair.is_some_and(|(a, b)| pos == a || pos == b);

        let (ch, st) = if col < chars.len() {
            let st = if is_cursor {
                cursor_style
            } else if is_selected {
                sel_style
            } else if is_bracket {
                bracket_style
            } else {
                char_styles[col]
            };
            (chars[col], st)
        } else if is_cursor {
            (' ', cursor_style)
        } else if is_selected && col == chars.len() {
            (' ', sel_style)
        } else if is_cur_line {
            (' ', Style::default().bg(line_bg))
        } else {
            break;
        };

        if run_style == Some(st) {
            run_text.push(ch);
        } else {
            if let Some(prev) = run_style.take() {
                spans.push(Span::styled(std::mem::take(&mut run_text), prev));
            }
            run_text.push(ch);
            run_style = Some(st);
        }
    }
    if let Some(last_style) = run_style {
        spans.push(Span::styled(run_text, last_style));
    }

    Line::from(spans)
}

fn render_bottom_bar(frame: &mut Frame, area: Rect, editor: &MiniEditor) {
    let line = if let Some(conflict) = &editor.conflict {
        let mut spans = vec![Span::styled(
            if conflict.found.is_some() {
                " ⚠ File changed meanwhile!  "
            } else {
                " ⚠ File deleted meanwhile!  "
            },
            Style::default()
                .fg(theme::accent_red())
                .add_modifier(Modifier::BOLD),
        )];
        spans.push(Span::styled("o", theme::key_badge_style()));
        spans.push(Span::styled(" overwrite  ", theme::muted_style()));
        if conflict.found.is_some() {
            spans.push(Span::styled("r", theme::key_badge_style()));
            spans.push(Span::styled(" load theirs  ", theme::muted_style()));
        }
        spans.push(Span::styled("Esc", theme::key_badge_style()));
        spans.push(Span::styled(" keep editing", theme::muted_style()));
        Line::from(spans)
    } else if editor.confirm_close {
        Line::from(vec![
            Span::styled(
                " ⚠ Unsaved changes!  ",
                Style::default()
                    .fg(theme::accent_red())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled("Ctrl+s", theme::key_badge_style()),
            Span::styled(" save  •  ", theme::muted_style()),
            Span::styled("y", theme::key_badge_style()),
            Span::styled(" discard & close  •  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" keep editing", theme::muted_style()),
        ])
    } else {
        match &editor.mode {
            EditorBarMode::Search { query } => {
                let (cur, tot) = editor.search_match_stats(query);
                let count_span = if query.is_empty() {
                    Span::raw("")
                } else if tot == 0 {
                    Span::styled("  [0/0]", Style::default().fg(theme::accent_red()))
                } else {
                    Span::styled(
                        format!("  [{cur}/{tot}]"),
                        Style::default().fg(theme::accent_teal()),
                    )
                };
                let case_st = if editor.search_case_sensitive {
                    Style::default()
                        .fg(theme::bg_surface())
                        .bg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD)
                } else {
                    theme::muted_style()
                };
                let word_st = if editor.search_whole_word {
                    Style::default()
                        .fg(theme::bg_surface())
                        .bg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD)
                } else {
                    theme::muted_style()
                };
                Line::from(vec![
                    Span::styled(
                        " Find: ",
                        Style::default()
                            .fg(theme::accent_yellow())
                            .add_modifier(Modifier::BOLD),
                    ),
                    Span::styled(
                        format!("{query}▌"),
                        Style::default()
                            .fg(theme::text_primary())
                            .bg(theme::bg_highlight()),
                    ),
                    count_span,
                    Span::raw("  "),
                    Span::styled("[Aa]", case_st),
                    Span::raw(" "),
                    Span::styled("[W]", word_st),
                    Span::styled(
                        "   Enter:next • Shift+Enter/Alt+p:prev • Alt+c:case • Alt+w:word • Esc",
                        theme::muted_style(),
                    ),
                ])
            }
            EditorBarMode::Replace {
                find,
                replace,
                focus_replace,
            } => {
                let (cur, tot) = editor.search_match_stats(find);
                let count_span = if find.is_empty() {
                    Span::raw("")
                } else if tot == 0 {
                    Span::styled(" [0/0]", Style::default().fg(theme::accent_red()))
                } else {
                    Span::styled(
                        format!(" [{cur}/{tot}]"),
                        Style::default().fg(theme::accent_teal()),
                    )
                };
                let case_st = if editor.search_case_sensitive {
                    Style::default()
                        .fg(theme::bg_surface())
                        .bg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD)
                } else {
                    theme::muted_style()
                };
                let word_st = if editor.search_whole_word {
                    Style::default()
                        .fg(theme::bg_surface())
                        .bg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD)
                } else {
                    theme::muted_style()
                };
                let find_span = if !focus_replace {
                    Span::styled(
                        format!("{find}▌"),
                        Style::default()
                            .fg(theme::text_primary())
                            .bg(theme::bg_highlight()),
                    )
                } else {
                    Span::styled(find.clone(), Style::default().fg(theme::text_primary()))
                };
                let repl_span = if *focus_replace {
                    Span::styled(
                        format!("{replace}▌"),
                        Style::default()
                            .fg(theme::text_primary())
                            .bg(theme::bg_highlight()),
                    )
                } else {
                    Span::styled(replace.clone(), Style::default().fg(theme::text_primary()))
                };
                Line::from(vec![
                    Span::styled(" Find: ", theme::key_badge_style()),
                    find_span,
                    count_span,
                    Span::styled("  Repl: ", theme::key_badge_style()),
                    repl_span,
                    Span::raw(" "),
                    Span::styled("[Aa]", case_st),
                    Span::raw(" "),
                    Span::styled("[W]", word_st),
                    Span::styled(
                        "  Tab:field • Enter:next • ^a:all • Alt+c/w • Esc",
                        theme::muted_style(),
                    ),
                ])
            }
            EditorBarMode::GoToLine { value } => Line::from(vec![
                Span::styled(
                    " Go to line: ",
                    Style::default()
                        .fg(theme::accent_yellow())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{value}▌"),
                    Style::default()
                        .fg(theme::text_primary())
                        .bg(theme::bg_highlight()),
                ),
                Span::styled("   (Enter: jump • Esc: cancel)", theme::muted_style()),
            ]),
            EditorBarMode::Normal => {
                let active_diag = editor
                    .diagnostic_on_line(editor.cursor_row)
                    .or_else(|| editor.diagnostics.first());
                if let Some(hint) = &editor.status_hint {
                    Line::from(vec![
                        Span::styled(
                            format!(" {hint}  •  "),
                            Style::default().fg(theme::accent_teal()),
                        ),
                        Span::styled("Ctrl+s", theme::key_badge_style()),
                        Span::styled(" Save  ", theme::muted_style()),
                        Span::styled("Ctrl+f/h", theme::key_badge_style()),
                        Span::styled(" Find/Repl  ", theme::muted_style()),
                        Span::styled("Esc", theme::key_badge_style()),
                        Span::styled(" Close", theme::muted_style()),
                    ])
                } else if let Some(diag) = active_diag {
                    let mut spans = vec![
                        Span::styled(
                            format!(" ✗ L{}: {}  ", diag.line + 1, diag.message),
                            Style::default()
                                .fg(theme::accent_red())
                                .add_modifier(Modifier::BOLD),
                        ),
                        Span::styled("Alt+e", theme::key_badge_style()),
                        Span::styled(" jump  ", theme::muted_style()),
                    ];
                    if editor.syntax == SyntaxKind::Json {
                        spans.push(Span::styled("Alt+f/m", theme::key_badge_style()));
                        spans.push(Span::styled(" Fmt/Min  ", theme::muted_style()));
                    }
                    spans.push(Span::styled("^s", theme::key_badge_style()));
                    spans.push(Span::styled(" Save", theme::muted_style()));
                    Line::from(spans)
                } else if area.width < 105 {
                    Line::from(vec![
                        Span::styled(" ^s", theme::key_badge_style()),
                        Span::styled(" Save ", theme::muted_style()),
                        Span::styled("^f/h", theme::key_badge_style()),
                        Span::styled(" Find/Repl ", theme::muted_style()),
                        Span::styled("^c/x/v", theme::key_badge_style()),
                        Span::styled(" Clip ", theme::muted_style()),
                        Span::styled("^/", theme::key_badge_style()),
                        Span::styled(" Cmt ", theme::muted_style()),
                        Span::styled("Alt+z", theme::key_badge_style()),
                        Span::styled(" Wrap ", theme::muted_style()),
                        Span::styled("Esc", theme::key_badge_style()),
                        Span::styled(" Close", theme::muted_style()),
                    ])
                } else {
                    let mut spans = vec![
                        Span::styled(" ^s", theme::key_badge_style()),
                        Span::styled(" Save  ", theme::muted_style()),
                        Span::styled("^f/h", theme::key_badge_style()),
                        Span::styled(" Find/Repl  ", theme::muted_style()),
                        Span::styled("^c/x/v", theme::key_badge_style()),
                        Span::styled(" Clip  ", theme::muted_style()),
                        Span::styled("^z/y", theme::key_badge_style()),
                        Span::styled(" Undo/Redo  ", theme::muted_style()),
                        Span::styled("^/", theme::key_badge_style()),
                        Span::styled(" Cmt  ", theme::muted_style()),
                        Span::styled("Alt+↑↓", theme::key_badge_style()),
                        Span::styled(" Move  ", theme::muted_style()),
                        Span::styled("Alt+z", theme::key_badge_style()),
                        Span::styled(" Wrap  ", theme::muted_style()),
                    ];
                    if editor.syntax == SyntaxKind::Json {
                        spans.push(Span::styled("Alt+f/m", theme::key_badge_style()));
                        spans.push(Span::styled(" Fmt/Min  ", theme::muted_style()));
                    }
                    spans.push(Span::styled("Esc", theme::key_badge_style()));
                    spans.push(Span::styled(" Close", theme::muted_style()));
                    Line::from(spans)
                }
            }
        }
    };

    frame.render_widget(
        Paragraph::new(line).style(Style::default().bg(theme::bg_surface())),
        area,
    );
}

/// Highlight a single text line into styled `Span`s using `ethyr`'s syntax highlighter and
/// optional case-insensitive search highlight.
pub fn highlight_line_spans(
    line: &str,
    syntax: SyntaxKind,
    search_lower: &str,
    bg: ratatui::style::Color,
) -> Vec<Span<'static>> {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return Vec::new();
    }
    let styles = style_line_chars(line, syntax, search_lower, false, false, bg);
    let mut spans = Vec::new();
    let mut run_text = String::new();
    let mut run_style: Option<Style> = None;
    for (ch, st) in chars.into_iter().zip(styles) {
        if run_style == Some(st) {
            run_text.push(ch);
        } else {
            if let Some(prev) = run_style.take() {
                spans.push(Span::styled(std::mem::take(&mut run_text), prev));
            }
            run_text.push(ch);
            run_style = Some(st);
        }
    }
    if let Some(last) = run_style {
        spans.push(Span::styled(run_text, last));
    }
    spans
}

/// Lightweight, allocation-minimal per-character syntax highlighter aligned with `ethyr`'s active theme.
fn style_line_chars(
    line: &str,
    syntax: SyntaxKind,
    search_query: &str,
    search_case: bool,
    search_word: bool,
    bg: ratatui::style::Color,
) -> Vec<Style> {
    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let base = Style::default().fg(theme::text_primary()).bg(bg);
    let mut styles = vec![base; len];

    if len == 0 {
        return styles;
    }

    let comment_style = Style::default()
        .fg(theme::text_muted())
        .bg(bg)
        .add_modifier(Modifier::ITALIC);
    let string_style = Style::default().fg(theme::accent_green()).bg(bg);
    let key_style = Style::default()
        .fg(theme::accent_blue())
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let section_style = Style::default()
        .fg(theme::accent_mauve())
        .bg(bg)
        .add_modifier(Modifier::BOLD);
    let value_accent = Style::default().fg(theme::accent_yellow()).bg(bg);
    let teal_style = Style::default().fg(theme::accent_teal()).bg(bg);

    let trimmed_start = chars.iter().take_while(|c| c.is_whitespace()).count();

    if trimmed_start < len {
        let first = chars[trimmed_start];
        let is_hash_comment = first == '#'
            && matches!(
                syntax,
                SyntaxKind::SshConfig
                    | SyntaxKind::Yaml
                    | SyntaxKind::Toml
                    | SyntaxKind::Ini
                    | SyntaxKind::Shell
                    | SyntaxKind::Nginx
                    | SyntaxKind::Python
                    | SyntaxKind::Dockerfile
            );
        let is_semi_comment = first == ';' && syntax == SyntaxKind::Ini;
        let is_slash_comment = first == '/'
            && trimmed_start + 1 < len
            && chars[trimmed_start + 1] == '/'
            && matches!(
                syntax,
                SyntaxKind::Json
                    | SyntaxKind::Rust
                    | SyntaxKind::JavaScript
                    | SyntaxKind::Go
                    | SyntaxKind::CLike
            );
        let is_dash_comment = first == '-'
            && trimmed_start + 1 < len
            && chars[trimmed_start + 1] == '-'
            && syntax == SyntaxKind::Sql;
        if is_hash_comment || is_semi_comment || is_slash_comment || is_dash_comment {
            styles.fill(comment_style);
            apply_search_highlight(line, search_query, search_case, search_word, &mut styles);
            return styles;
        }
        if first == '[' && matches!(syntax, SyntaxKind::Toml | SyntaxKind::Ini) {
            styles[trimmed_start..].fill(section_style);
            apply_search_highlight(line, search_query, search_case, search_word, &mut styles);
            return styles;
        }
        if first == '#' && syntax == SyntaxKind::CLike {
            styles[trimmed_start..].fill(section_style);
            apply_search_highlight(line, search_query, search_case, search_word, &mut styles);
            return styles;
        }
        if first == '@' && syntax == SyntaxKind::Python {
            styles[trimmed_start..].fill(teal_style);
            apply_search_highlight(line, search_query, search_case, search_word, &mut styles);
            return styles;
        }
    }

    // Specialized line highlighters for Markdown and XML/HTML.
    if syntax == SyntaxKind::Markdown {
        highlight_markdown_line(
            &chars,
            trimmed_start,
            &mut styles,
            section_style,
            key_style,
            string_style,
            teal_style,
            value_accent,
            comment_style,
        );
        apply_search_highlight(line, search_query, search_case, search_word, &mut styles);
        return styles;
    }
    if syntax == SyntaxKind::XmlHtml {
        highlight_xml_line(
            &chars,
            &mut styles,
            section_style,
            key_style,
            string_style,
            comment_style,
        );
        apply_search_highlight(line, search_query, search_case, search_word, &mut styles);
        return styles;
    }

    match syntax {
        SyntaxKind::SshConfig | SyntaxKind::Nginx => {
            let key_end = trimmed_start
                + chars[trimmed_start..]
                    .iter()
                    .take_while(|c| !c.is_whitespace() && **c != '=' && **c != '{' && **c != ';')
                    .count();
            if key_end > trimmed_start {
                let word: String = chars[trimmed_start..key_end].iter().collect();
                let st = if word.eq_ignore_ascii_case("host")
                    || word.eq_ignore_ascii_case("match")
                    || word.eq_ignore_ascii_case("include")
                    || word.eq_ignore_ascii_case("server")
                    || word.eq_ignore_ascii_case("location")
                {
                    section_style
                } else {
                    key_style
                };
                styles[trimmed_start..key_end].fill(st);
            }
        }
        SyntaxKind::Dockerfile => {
            let word_end = trimmed_start
                + chars[trimmed_start..]
                    .iter()
                    .take_while(|c| c.is_ascii_alphabetic())
                    .count();
            if word_end > trimmed_start {
                let word: String = chars[trimmed_start..word_end].iter().collect();
                if matches!(
                    word.to_ascii_uppercase().as_str(),
                    "FROM"
                        | "RUN"
                        | "CMD"
                        | "LABEL"
                        | "EXPOSE"
                        | "ENV"
                        | "ADD"
                        | "COPY"
                        | "ENTRYPOINT"
                        | "VOLUME"
                        | "USER"
                        | "WORKDIR"
                        | "ARG"
                        | "ONBUILD"
                        | "STOPSIGNAL"
                        | "HEALTHCHECK"
                        | "SHELL"
                ) {
                    styles[trimmed_start..word_end].fill(section_style);
                }
            }
        }
        SyntaxKind::Yaml => {
            if let Some(colon) = chars[trimmed_start..].iter().position(|&c| c == ':') {
                let key_end = trimmed_start + colon;
                let prefix_start = if chars[trimmed_start] == '-'
                    && trimmed_start + 1 < key_end
                    && chars[trimmed_start + 1].is_whitespace()
                {
                    styles[trimmed_start] = section_style;
                    trimmed_start + 2
                } else {
                    trimmed_start
                };
                if prefix_start < key_end {
                    styles[prefix_start..key_end].fill(key_style);
                }
                styles[key_end] = teal_style;
            }
        }
        SyntaxKind::Toml | SyntaxKind::Ini => {
            if let Some(eq) = chars[trimmed_start..].iter().position(|&c| c == '=') {
                let key_end = trimmed_start + eq;
                styles[trimmed_start..key_end].fill(key_style);
                styles[key_end] = teal_style;
            }
        }
        SyntaxKind::Shell => {
            let word_end = trimmed_start
                + chars[trimmed_start..]
                    .iter()
                    .take_while(|c| c.is_alphanumeric() || **c == '_' || **c == '-')
                    .count();
            if word_end > trimmed_start {
                let word: String = chars[trimmed_start..word_end].iter().collect();
                if matches!(
                    word.as_str(),
                    "if" | "then"
                        | "else"
                        | "elif"
                        | "fi"
                        | "for"
                        | "in"
                        | "do"
                        | "done"
                        | "while"
                        | "case"
                        | "esac"
                        | "function"
                        | "export"
                        | "local"
                        | "return"
                        | "exit"
                ) {
                    styles[trimmed_start..word_end].fill(section_style);
                } else if word_end < len && chars[word_end] == '=' {
                    styles[trimmed_start..word_end].fill(key_style);
                }
            }
        }
        _ => {}
    }

    let supports_slash_inline = matches!(
        syntax,
        SyntaxKind::Json
            | SyntaxKind::Rust
            | SyntaxKind::JavaScript
            | SyntaxKind::Go
            | SyntaxKind::CLike
    );
    let supports_hash_inline = matches!(
        syntax,
        SyntaxKind::SshConfig
            | SyntaxKind::Yaml
            | SyntaxKind::Toml
            | SyntaxKind::Ini
            | SyntaxKind::Shell
            | SyntaxKind::Nginx
            | SyntaxKind::Python
            | SyntaxKind::Dockerfile
    );

    let mut i = trimmed_start;
    let mut in_quote: Option<char> = None;
    let mut quote_start = 0usize;
    while i < len {
        let c = chars[i];
        if let Some(q) = in_quote {
            styles[i] = string_style;
            if c == '\\' && i + 1 < len {
                i += 1;
                styles[i] = string_style;
            } else if c == q {
                if syntax == SyntaxKind::Json && q == '"' {
                    let after = i
                        + 1
                        + chars[i + 1..]
                            .iter()
                            .take_while(|ch| ch.is_whitespace())
                            .count();
                    if after < len && chars[after] == ':' {
                        styles[quote_start..=i].fill(key_style);
                    }
                }
                in_quote = None;
            }
            i += 1;
            continue;
        }

        if (c == '"'
            || c == '\''
            || (c == '`' && matches!(syntax, SyntaxKind::JavaScript | SyntaxKind::Go)))
            && syntax != SyntaxKind::Plain
        {
            // In Rust, skip lifetime ticks like `'a` or `'static`.
            if syntax == SyntaxKind::Rust
                && c == '\''
                && i + 1 < len
                && chars[i + 1].is_alphabetic()
                && (i + 2 >= len || chars[i + 2] != '\'')
            {
                let end = i
                    + 1
                    + chars[i + 1..]
                        .iter()
                        .take_while(|ch| ch.is_alphanumeric() || **ch == '_')
                        .count();
                styles[i..end].fill(teal_style);
                i = end;
                continue;
            }
            in_quote = Some(c);
            quote_start = i;
            styles[i] = string_style;
            i += 1;
            continue;
        }

        if supports_slash_inline && c == '/' && i + 1 < len && chars[i + 1] == '/' {
            styles[i..].fill(comment_style);
            break;
        }
        if syntax == SyntaxKind::Sql && c == '-' && i + 1 < len && chars[i + 1] == '-' {
            styles[i..].fill(comment_style);
            break;
        }
        if supports_hash_inline && c == '#' && (i == 0 || chars[i - 1].is_whitespace()) {
            styles[i..].fill(comment_style);
            break;
        }

        if syntax != SyntaxKind::Plain
            && (c.is_ascii_alphanumeric() || c == '_' || c == '.')
            && (i == 0 || !chars[i - 1].is_alphanumeric() && chars[i - 1] != '_')
        {
            let tok_end = i + chars[i..]
                .iter()
                .take_while(|ch| ch.is_ascii_alphanumeric() || **ch == '_' || **ch == '.')
                .count();
            if styles[i] == base {
                let tok: String = chars[i..tok_end].iter().collect();
                if let Some(kw_style) = keyword_style(
                    syntax,
                    &tok,
                    tok_end < len && chars[tok_end] == '!',
                    section_style,
                    key_style,
                    teal_style,
                    value_accent,
                ) {
                    let end =
                        if syntax == SyntaxKind::Rust && tok_end < len && chars[tok_end] == '!' {
                            tok_end + 1
                        } else {
                            tok_end
                        };
                    styles[i..end].fill(kw_style);
                } else {
                    let is_bool = matches!(
                        tok.to_ascii_lowercase().as_str(),
                        "true" | "false" | "null" | "none" | "nil" | "yes" | "no" | "on" | "off"
                    );
                    let is_num = tok.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
                        && tok.chars().any(|ch| ch.is_ascii_digit());
                    if is_bool || is_num {
                        styles[i..tok_end].fill(value_accent);
                    }
                }
            }
            i = tok_end;
            continue;
        }

        i += 1;
    }

    apply_search_highlight(line, search_query, search_case, search_word, &mut styles);
    styles
}

#[allow(clippy::too_many_arguments)]
fn keyword_style(
    syntax: SyntaxKind,
    tok: &str,
    followed_by_bang: bool,
    section: Style,
    key: Style,
    teal: Style,
    value: Style,
) -> Option<Style> {
    match syntax {
        SyntaxKind::Rust => {
            if followed_by_bang {
                return Some(teal);
            }
            if matches!(
                tok,
                "fn" | "let"
                    | "mut"
                    | "pub"
                    | "struct"
                    | "enum"
                    | "impl"
                    | "trait"
                    | "use"
                    | "mod"
                    | "if"
                    | "else"
                    | "match"
                    | "for"
                    | "in"
                    | "while"
                    | "loop"
                    | "return"
                    | "break"
                    | "continue"
                    | "async"
                    | "await"
                    | "where"
                    | "type"
                    | "const"
                    | "static"
                    | "ref"
                    | "move"
                    | "unsafe"
                    | "extern"
                    | "crate"
                    | "as"
            ) {
                Some(section)
            } else if matches!(
                tok,
                "Self"
                    | "self"
                    | "Option"
                    | "Result"
                    | "Some"
                    | "None"
                    | "Ok"
                    | "Err"
                    | "String"
                    | "Vec"
                    | "bool"
                    | "usize"
                    | "isize"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "i32"
                    | "i64"
                    | "f32"
                    | "f64"
                    | "str"
            ) {
                Some(key)
            } else {
                None
            }
        }
        SyntaxKind::Python => {
            if matches!(
                tok,
                "def"
                    | "class"
                    | "import"
                    | "from"
                    | "as"
                    | "if"
                    | "elif"
                    | "else"
                    | "for"
                    | "in"
                    | "while"
                    | "return"
                    | "yield"
                    | "try"
                    | "except"
                    | "finally"
                    | "with"
                    | "raise"
                    | "pass"
                    | "break"
                    | "continue"
                    | "lambda"
                    | "async"
                    | "await"
                    | "and"
                    | "or"
                    | "not"
                    | "is"
            ) {
                Some(section)
            } else if matches!(tok, "self" | "cls" | "True" | "False" | "None") {
                Some(value)
            } else {
                None
            }
        }
        SyntaxKind::JavaScript => {
            if matches!(
                tok,
                "function"
                    | "const"
                    | "let"
                    | "var"
                    | "return"
                    | "if"
                    | "else"
                    | "for"
                    | "of"
                    | "in"
                    | "while"
                    | "switch"
                    | "case"
                    | "default"
                    | "break"
                    | "continue"
                    | "import"
                    | "export"
                    | "from"
                    | "class"
                    | "extends"
                    | "new"
                    | "async"
                    | "await"
                    | "try"
                    | "catch"
                    | "finally"
                    | "throw"
                    | "type"
                    | "interface"
                    | "enum"
                    | "implements"
                    | "typeof"
                    | "instanceof"
            ) {
                Some(section)
            } else if matches!(
                tok,
                "this" | "super" | "undefined" | "null" | "true" | "false"
            ) {
                Some(value)
            } else {
                None
            }
        }
        SyntaxKind::Go => {
            if matches!(
                tok,
                "package"
                    | "import"
                    | "func"
                    | "type"
                    | "struct"
                    | "interface"
                    | "var"
                    | "const"
                    | "if"
                    | "else"
                    | "for"
                    | "range"
                    | "switch"
                    | "case"
                    | "default"
                    | "return"
                    | "go"
                    | "defer"
                    | "chan"
                    | "select"
                    | "map"
                    | "break"
                    | "continue"
            ) {
                Some(section)
            } else if matches!(
                tok,
                "string" | "int" | "int64" | "uint" | "byte" | "rune" | "bool" | "error" | "any"
            ) {
                Some(key)
            } else {
                None
            }
        }
        SyntaxKind::CLike => {
            if matches!(
                tok,
                "if" | "else"
                    | "for"
                    | "while"
                    | "do"
                    | "switch"
                    | "case"
                    | "default"
                    | "break"
                    | "continue"
                    | "return"
                    | "struct"
                    | "enum"
                    | "class"
                    | "public"
                    | "private"
                    | "protected"
                    | "static"
                    | "const"
                    | "typedef"
                    | "namespace"
                    | "using"
                    | "new"
                    | "delete"
                    | "sizeof"
                    | "auto"
                    | "template"
                    | "virtual"
                    | "override"
            ) {
                Some(section)
            } else if matches!(
                tok,
                "void"
                    | "int"
                    | "long"
                    | "short"
                    | "char"
                    | "float"
                    | "double"
                    | "bool"
                    | "unsigned"
                    | "signed"
                    | "size_t"
                    | "uint8_t"
                    | "uint32_t"
                    | "uint64_t"
            ) {
                Some(key)
            } else {
                None
            }
        }
        SyntaxKind::Sql => {
            let up = tok.to_ascii_uppercase();
            if matches!(
                up.as_str(),
                "SELECT"
                    | "FROM"
                    | "WHERE"
                    | "JOIN"
                    | "LEFT"
                    | "RIGHT"
                    | "INNER"
                    | "OUTER"
                    | "ON"
                    | "AS"
                    | "AND"
                    | "OR"
                    | "NOT"
                    | "IN"
                    | "IS"
                    | "NULL"
                    | "ORDER"
                    | "BY"
                    | "GROUP"
                    | "HAVING"
                    | "LIMIT"
                    | "OFFSET"
                    | "INSERT"
                    | "INTO"
                    | "VALUES"
                    | "UPDATE"
                    | "SET"
                    | "DELETE"
                    | "CREATE"
                    | "ALTER"
                    | "DROP"
                    | "TABLE"
                    | "INDEX"
                    | "VIEW"
                    | "DISTINCT"
                    | "UNION"
                    | "ALL"
                    | "CASE"
                    | "WHEN"
                    | "THEN"
                    | "ELSE"
                    | "END"
                    | "BEGIN"
                    | "COMMIT"
                    | "ROLLBACK"
                    | "PRIMARY"
                    | "KEY"
            ) {
                Some(section)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn highlight_markdown_line(
    chars: &[char],
    trimmed_start: usize,
    styles: &mut [Style],
    section: Style,
    key: Style,
    string: Style,
    teal: Style,
    value: Style,
    comment: Style,
) {
    let len = chars.len();
    if trimmed_start >= len {
        return;
    }
    let first = chars[trimmed_start];
    if first == '#' {
        styles[trimmed_start..].fill(section);
        return;
    }
    if first == '>' {
        styles[trimmed_start..].fill(comment);
        return;
    }
    if chars[trimmed_start..].starts_with(&['`', '`', '`']) {
        styles[trimmed_start..].fill(teal);
        return;
    }
    if (first == '-' || first == '*' || first == '+')
        && trimmed_start + 1 < len
        && chars[trimmed_start + 1] == ' '
    {
        styles[trimmed_start] = value;
    }
    let mut i = trimmed_start;
    while i < len {
        if chars[i] == '`' {
            if let Some(rel) = chars[i + 1..].iter().position(|&c| c == '`') {
                styles[i..=i + 1 + rel].fill(string);
                i = i + 2 + rel;
                continue;
            }
        } else if chars[i] == '*' && i + 1 < len && chars[i + 1] == '*' {
            if let Some(rel) = chars[i + 2..].windows(2).position(|w| w == ['*', '*']) {
                styles[i..=i + 3 + rel].fill(key);
                i = i + 4 + rel;
                continue;
            }
        } else if chars[i] == '['
            && let Some(close_b) = chars[i + 1..].iter().position(|&c| c == ']')
        {
            let b_end = i + 1 + close_b;
            styles[i..=b_end].fill(teal);
            if b_end + 1 < len
                && chars[b_end + 1] == '('
                && let Some(close_p) = chars[b_end + 2..].iter().position(|&c| c == ')')
            {
                let p_end = b_end + 2 + close_p;
                styles[b_end + 1..=p_end].fill(comment);
                i = p_end + 1;
                continue;
            }
        }
        i += 1;
    }
}

fn highlight_xml_line(
    chars: &[char],
    styles: &mut [Style],
    section: Style,
    key: Style,
    string: Style,
    comment: Style,
) {
    let len = chars.len();
    let mut i = 0;
    while i < len {
        if i + 3 < len && chars[i..i + 4] == ['<', '!', '-', '-'] {
            if let Some(rel) = chars[i + 4..].windows(3).position(|w| w == ['-', '-', '>']) {
                styles[i..i + 4 + rel + 3].fill(comment);
                i += 4 + rel + 3;
                continue;
            } else {
                styles[i..].fill(comment);
                return;
            }
        }
        if chars[i] == '<' {
            let mut j = i + 1;
            if j < len && (chars[j] == '/' || chars[j] == '?' || chars[j] == '!') {
                j += 1;
            }
            let tag_end = j + chars[j..]
                .iter()
                .take_while(|c| c.is_alphanumeric() || **c == '_' || **c == '-' || **c == ':')
                .count();
            styles[i..tag_end].fill(section);
            i = tag_end;
            let mut in_q: Option<char> = None;
            while i < len {
                let c = chars[i];
                if let Some(q) = in_q {
                    styles[i] = string;
                    if c == q {
                        in_q = None;
                    }
                    i += 1;
                    continue;
                }
                if c == '"' || c == '\'' {
                    in_q = Some(c);
                    styles[i] = string;
                    i += 1;
                    continue;
                }
                if c == '>' {
                    styles[i] = section;
                    i += 1;
                    break;
                }
                if c.is_alphabetic() {
                    let attr_end = i + chars[i..]
                        .iter()
                        .take_while(|ch| {
                            ch.is_alphanumeric() || **ch == '-' || **ch == '_' || **ch == ':'
                        })
                        .count();
                    styles[i..attr_end].fill(key);
                    i = attr_end;
                    continue;
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
}

fn apply_search_highlight(
    line: &str,
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
    styles: &mut [Style],
) {
    if query.is_empty() {
        return;
    }
    let match_style = Style::default()
        .fg(theme::bg_surface())
        .bg(theme::accent_yellow())
        .add_modifier(Modifier::BOLD);
    for (s, e) in find_matches_in_line(line, query, case_sensitive, whole_word) {
        let end = e.min(styles.len());
        if s < end {
            styles[s..end].fill(match_style);
        }
    }
}
