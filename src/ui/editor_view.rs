use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::editor::{EditorBarMode, MiniEditor, SyntaxKind};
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
    let before = format!(" {prod_badge}Edit: ");
    let after = format!(
        "{dirty_badge}  [{}]{encoding_badge}{wrap_badge}  Ln {}, Col {} ",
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

    let search_lower = editor.last_search.to_lowercase();
    let sel_range = editor.selection_range();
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
        let line_bg = if is_cur_line {
            theme::bg_highlight()
        } else {
            theme::bg_surface()
        };

        let line_text = &editor.lines[logical_row];
        let char_styles = style_line_chars(line_text, editor.syntax, &search_lower, line_bg);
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
                    format!("{:>width$} ", logical_row + 1, width = num_digits)
                } else {
                    format!("{:>width$} ", "↪", width = num_digits)
                };
                rendered_lines.push(render_code_row(
                    &gutter_text,
                    logical_row,
                    is_cur_line,
                    line_bg,
                    &chars,
                    &char_styles,
                    seg_start,
                    seg_end,
                    editor.cursor_col,
                    sel_range,
                ));
                visual_row_map.push((logical_row, seg_start));
            }
        } else {
            let gutter_text = format!("{:>width$} ", logical_row + 1, width = num_digits);
            let vis_start = editor.scroll_col;
            let vis_end = vis_start + text_width;
            rendered_lines.push(render_code_row(
                &gutter_text,
                logical_row,
                is_cur_line,
                line_bg,
                &chars,
                &char_styles,
                vis_start,
                vis_end,
                editor.cursor_col,
                sel_range,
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
    line_bg: ratatui::style::Color,
    chars: &[char],
    char_styles: &[Style],
    vis_start: usize,
    vis_end: usize,
    cursor_col: usize,
    sel_range: Option<((usize, usize), (usize, usize))>,
) -> Line<'static> {
    let gutter_style = if is_cur_line {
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
            .fg(theme::border_inactive())
            .bg(theme::bg_surface()),
    ));

    let sel_style = Style::default()
        .fg(theme::bg_surface())
        .bg(theme::accent_mauve());
    let cursor_style = Style::default()
        .fg(theme::bg_surface())
        .bg(theme::accent_blue())
        .add_modifier(Modifier::BOLD);

    let mut run_text = String::new();
    let mut run_style: Option<Style> = None;

    for col in vis_start..vis_end {
        let is_cursor = is_cur_line && col == cursor_col;
        let is_selected = sel_range.is_some_and(|(s, e)| {
            let pos = (logical_row, col);
            pos >= s && pos < e
        });

        let (ch, st) = if col < chars.len() {
            let st = if is_cursor {
                cursor_style
            } else if is_selected {
                sel_style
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
            EditorBarMode::Search { query } => Line::from(vec![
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
                Span::styled("   (Enter: next • Esc: done)", theme::muted_style()),
            ]),
            EditorBarMode::Replace {
                find,
                replace,
                focus_replace,
            } => {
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
                    Span::styled("  Replace: ", theme::key_badge_style()),
                    repl_span,
                    Span::styled(
                        "   (Tab:field • Enter:next • Ctrl+a:all • Esc)",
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
                    Line::from(vec![
                        Span::styled(" ^s", theme::key_badge_style()),
                        Span::styled(" Save  ", theme::muted_style()),
                        Span::styled("^f/h", theme::key_badge_style()),
                        Span::styled(" Find/Repl  ", theme::muted_style()),
                        Span::styled("^c/x/v", theme::key_badge_style()),
                        Span::styled(" Copy/Cut/Paste  ", theme::muted_style()),
                        Span::styled("^z/y", theme::key_badge_style()),
                        Span::styled(" Undo/Redo  ", theme::muted_style()),
                        Span::styled("^/", theme::key_badge_style()),
                        Span::styled(" Cmt  ", theme::muted_style()),
                        Span::styled("Alt+↑↓", theme::key_badge_style()),
                        Span::styled(" Move  ", theme::muted_style()),
                        Span::styled("Alt+z", theme::key_badge_style()),
                        Span::styled(" Wrap  ", theme::muted_style()),
                        Span::styled("Esc", theme::key_badge_style()),
                        Span::styled(" Close", theme::muted_style()),
                    ])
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
    let styles = style_line_chars(line, syntax, search_lower, bg);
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
    search_lower: &str,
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
            );
        let is_semi_comment = first == ';' && syntax == SyntaxKind::Ini;
        let is_slash_comment = first == '/'
            && trimmed_start + 1 < len
            && chars[trimmed_start + 1] == '/'
            && syntax == SyntaxKind::Json;
        if is_hash_comment || is_semi_comment || is_slash_comment {
            styles.fill(comment_style);
            apply_search_highlight(line, search_lower, &mut styles);
            return styles;
        }
        if first == '[' && matches!(syntax, SyntaxKind::Toml | SyntaxKind::Ini) {
            styles[trimmed_start..].fill(section_style);
            apply_search_highlight(line, search_lower, &mut styles);
            return styles;
        }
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
        SyntaxKind::Json | SyntaxKind::Plain => {}
    }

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

        if (c == '"' || c == '\'') && syntax != SyntaxKind::Plain {
            in_quote = Some(c);
            quote_start = i;
            styles[i] = string_style;
            i += 1;
            continue;
        }

        if c == '#'
            && matches!(
                syntax,
                SyntaxKind::SshConfig
                    | SyntaxKind::Yaml
                    | SyntaxKind::Toml
                    | SyntaxKind::Ini
                    | SyntaxKind::Shell
                    | SyntaxKind::Nginx
            )
            && (i == 0 || chars[i - 1].is_whitespace())
        {
            styles[i..].fill(comment_style);
            break;
        }

        if syntax != SyntaxKind::Plain
            && (c.is_ascii_alphanumeric() || c == '.')
            && (i == 0 || !chars[i - 1].is_alphanumeric() && chars[i - 1] != '_')
        {
            let tok_end = i + chars[i..]
                .iter()
                .take_while(|ch| ch.is_ascii_alphanumeric() || **ch == '.' || **ch == '_')
                .count();
            if styles[i] == base {
                let tok: String = chars[i..tok_end].iter().collect();
                let is_bool = matches!(
                    tok.to_ascii_lowercase().as_str(),
                    "true" | "false" | "null" | "yes" | "no" | "on" | "off"
                );
                let is_num = tok.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
                    && tok.chars().any(|ch| ch.is_ascii_digit());
                if is_bool || is_num {
                    styles[i..tok_end].fill(value_accent);
                }
            }
            i = tok_end;
            continue;
        }

        i += 1;
    }

    apply_search_highlight(line, search_lower, &mut styles);
    styles
}

fn apply_search_highlight(line: &str, search_lower: &str, styles: &mut [Style]) {
    if search_lower.is_empty() {
        return;
    }
    let line_lower = line.to_lowercase();
    let needle_chars = search_lower.chars().count();
    let mut start_byte = 0usize;
    let match_style = Style::default()
        .fg(theme::bg_surface())
        .bg(theme::accent_yellow())
        .add_modifier(Modifier::BOLD);

    while let Some(rel) = line_lower[start_byte..].find(search_lower) {
        let abs = start_byte + rel;
        let char_pos = line_lower[..abs].chars().count();
        let end_pos = (char_pos + needle_chars).min(styles.len());
        styles[char_pos..end_pos].fill(match_style);
        start_byte = abs + search_lower.len().max(1);
        if start_byte >= line_lower.len() {
            break;
        }
    }
}
