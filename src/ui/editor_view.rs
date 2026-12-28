use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};

use crate::editor::{EditorBarMode, MiniEditor, SyntaxKind};
use crate::text_encoding::TextEncoding;
use crate::ui::editor_syntax::style_line_chars;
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
        EditorBarMode::Search { query } => query.clone(),
        EditorBarMode::Replace { find, .. } => find.clone(),
        _ => editor.last_search.clone(),
    };
    let search_case = editor.search_case_sensitive;
    let search_word = editor.search_whole_word;
    let sel_range = editor.selection_range();
    let bracket_pair = editor.matching_bracket_cached();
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

        let syntax = editor.syntax;
        let char_styles = editor.cached_line_styles(
            logical_row,
            is_cur_line,
            &search_query,
            search_case,
            search_word,
            |line_text| {
                style_line_chars(
                    line_text,
                    syntax,
                    &search_query,
                    search_case,
                    search_word,
                    line_bg,
                )
            },
        );
        let chars: Vec<char> = editor.lines[logical_row].chars().collect();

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

fn render_bottom_bar(frame: &mut Frame, area: Rect, editor: &mut MiniEditor) {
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
            Span::styled("Ctrl+S", theme::key_badge_style()),
            Span::styled(" save  •  ", theme::muted_style()),
            Span::styled("y", theme::key_badge_style()),
            Span::styled(" discard & close  •  ", theme::muted_style()),
            Span::styled("Esc", theme::key_badge_style()),
            Span::styled(" keep editing", theme::muted_style()),
        ])
    } else {
        match editor.mode.clone() {
            EditorBarMode::Search { query } => {
                let (cur, tot) = editor.search_match_stats_cached(&query);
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
                let (cur, tot) = editor.search_match_stats_cached(&find);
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
                let repl_span = if focus_replace {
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
                        "  Tab:field • Enter:next • Ctrl+A:all • Alt+C/W • Esc",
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
                        Span::styled("Ctrl+S", theme::key_badge_style()),
                        Span::styled(" Save  ", theme::muted_style()),
                        Span::styled("Ctrl+F/H", theme::key_badge_style()),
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
                        Span::styled("Alt+E", theme::key_badge_style()),
                        Span::styled(" jump  ", theme::muted_style()),
                    ];
                    if editor.syntax == SyntaxKind::Json {
                        spans.push(Span::styled("Alt+F/M", theme::key_badge_style()));
                        spans.push(Span::styled(" Fmt/Min  ", theme::muted_style()));
                    }
                    spans.push(Span::styled("Ctrl+S", theme::key_badge_style()));
                    spans.push(Span::styled(" Save", theme::muted_style()));
                    Line::from(spans)
                } else if area.width < 115 {
                    Line::from(vec![
                        Span::styled(" Ctrl+S", theme::key_badge_style()),
                        Span::styled(" Save ", theme::muted_style()),
                        Span::styled("Ctrl+F/H", theme::key_badge_style()),
                        Span::styled(" Find ", theme::muted_style()),
                        Span::styled("Ctrl+C/X/V", theme::key_badge_style()),
                        Span::styled(" Clip ", theme::muted_style()),
                        Span::styled("Ctrl+/", theme::key_badge_style()),
                        Span::styled(" Cmt ", theme::muted_style()),
                        Span::styled("Alt+Z", theme::key_badge_style()),
                        Span::styled(" Wrap ", theme::muted_style()),
                        Span::styled("Esc", theme::key_badge_style()),
                        Span::styled(" Close", theme::muted_style()),
                    ])
                } else {
                    let mut spans = vec![
                        Span::styled(" Ctrl+S", theme::key_badge_style()),
                        Span::styled(" Save  ", theme::muted_style()),
                        Span::styled("Ctrl+F/H", theme::key_badge_style()),
                        Span::styled(" Find/Repl  ", theme::muted_style()),
                        Span::styled("Ctrl+C/X/V", theme::key_badge_style()),
                        Span::styled(" Clip  ", theme::muted_style()),
                        Span::styled("Ctrl+Z/Y", theme::key_badge_style()),
                        Span::styled(" Undo/Redo  ", theme::muted_style()),
                        Span::styled("Ctrl+/", theme::key_badge_style()),
                        Span::styled(" Cmt  ", theme::muted_style()),
                        Span::styled("Alt+↑↓", theme::key_badge_style()),
                        Span::styled(" Move  ", theme::muted_style()),
                        Span::styled("Alt+Z", theme::key_badge_style()),
                        Span::styled(" Wrap  ", theme::muted_style()),
                    ];
                    if editor.syntax == SyntaxKind::Json {
                        spans.push(Span::styled("Alt+F/M", theme::key_badge_style()));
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

pub use crate::ui::editor_syntax::highlight_line_spans;
