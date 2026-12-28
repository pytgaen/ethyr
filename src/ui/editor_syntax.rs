use ratatui::style::{Modifier, Style};
use ratatui::text::Span;

use crate::editor::{SyntaxKind, find_matches_in_line};
use crate::ui::theme;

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
pub(crate) fn style_line_chars(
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

pub(crate) fn apply_search_highlight(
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
