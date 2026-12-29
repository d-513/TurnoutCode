//! Streaming Markdown renderer for the TUI (Turnout ink-on-paper + Claude Code aesthetic).
//!
//! Uses only portable terminal ANSI styles (`Reset`, `DarkGray`, `Yellow`, `Green`, `Red`, `Cyan`,
//! bold/italic/dim) so output reads cleanly on both dark and light terminal themes.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthChar;

#[derive(Clone, Copy, Debug)]
pub struct MdTheme {
    pub text: Style,
    pub bold: Style,
    pub italic: Style,
    pub strike: Style,
    pub heading: Style,
    pub subheading: Style,
    pub muted: Style,
    pub inline_code: Style,
    pub code_text: Style,
    pub code_keyword: Style,
    pub code_string: Style,
    pub code_comment: Style,
    pub code_number: Style,
    pub diff_add: Style,
    pub diff_del: Style,
    pub diff_hunk: Style,
    pub link: Style,
    pub rule: Style,
}

impl Default for MdTheme {
    fn default() -> Self {
        Self {
            text: Style::default(),
            bold: Style::default().add_modifier(Modifier::BOLD),
            italic: Style::default().add_modifier(Modifier::ITALIC),
            strike: Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::CROSSED_OUT),
            heading: Style::default().add_modifier(Modifier::BOLD),
            subheading: Style::default().add_modifier(Modifier::BOLD),
            muted: Style::default().fg(Color::DarkGray),
            inline_code: Style::default().fg(Color::Cyan),
            code_text: Style::default(),
            code_keyword: Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
            code_string: Style::default().fg(Color::Green),
            code_comment: Style::default()
                .fg(Color::DarkGray)
                .add_modifier(Modifier::ITALIC),
            code_number: Style::default().fg(Color::Yellow),
            diff_add: Style::default().fg(Color::Green),
            diff_del: Style::default().fg(Color::Red),
            diff_hunk: Style::default().fg(Color::Cyan),
            link: Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::UNDERLINED),
            rule: Style::default().fg(Color::DarkGray),
        }
    }
}

/// Render Markdown into wrapped `Line<'static>` ready for a viewport of `width` columns.
pub fn render_markdown(
    input: &str,
    width: usize,
    prefix: &str,
    prefix_style: Style,
) -> Vec<Line<'static>> {
    render_markdown_with_theme(input, width, prefix, prefix_style, &MdTheme::default())
}

pub fn render_markdown_with_theme(
    input: &str,
    width: usize,
    prefix: &str,
    prefix_style: Style,
    theme: &MdTheme,
) -> Vec<Line<'static>> {
    let width = width.max(12);
    let prefix_w = display_width(prefix);
    let body_w = width.saturating_sub(prefix_w).max(8);

    let mut out: Vec<Line<'static>> = Vec::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut i = 0usize;
    let mut in_code = false;
    let mut code_lang = String::new();

    while i < lines.len() {
        let raw = lines[i];
        let trimmed = raw.trim();

        // Fenced code block open / close.
        if let Some(fence_rest) = strip_code_fence(trimmed) {
            if !in_code {
                in_code = true;
                code_lang = fence_rest
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let header = if code_lang.is_empty() {
                    "┌─ code".to_owned()
                } else {
                    format!("┌─ {code_lang}")
                };
                out.push(prefixed_line(
                    prefix,
                    prefix_style,
                    vec![Span::styled(header, theme.muted)],
                ));
            } else {
                in_code = false;
                code_lang.clear();
                out.push(prefixed_line(
                    prefix,
                    prefix_style,
                    vec![Span::styled("└─", theme.muted)],
                ));
            }
            i += 1;
            continue;
        }

        if in_code {
            let gutter = Span::styled("│ ", theme.muted);
            let mut spans = vec![gutter];
            spans.extend(highlight_code_line(raw, &code_lang, theme));
            // Wrap long code lines cleanly with continuation gutter.
            let code_w = body_w.saturating_sub(2).max(6);
            let wrapped = wrap_spans(spans.drain(1..).collect(), code_w);
            for wline in wrapped {
                let mut row = vec![Span::styled("│ ", theme.muted)];
                row.extend(wline);
                out.push(prefixed_line(prefix, prefix_style, row));
            }
            i += 1;
            continue;
        }

        // Blank line (collapse consecutive blank lines).
        if trimmed.is_empty() {
            if out.last().is_some_and(|l| !is_effectively_blank(l, prefix)) {
                out.push(prefixed_line(prefix, prefix_style, vec![]));
            }
            i += 1;
            continue;
        }

        // Horizontal rule.
        if is_horizontal_rule(trimmed) {
            let bar = "─".repeat(body_w.min(60));
            out.push(prefixed_line(
                prefix,
                prefix_style,
                vec![Span::styled(bar, theme.rule)],
            ));
            i += 1;
            continue;
        }

        // Table block (header row + separator row `|---|---|`).
        if trimmed.contains('|') && i + 1 < lines.len() && is_table_separator(lines[i + 1].trim()) {
            let mut rows = vec![split_table_row(trimmed)];
            i += 2;
            while i < lines.len() && lines[i].trim().contains('|') && !lines[i].trim().is_empty() {
                rows.push(split_table_row(lines[i].trim()));
                i += 1;
            }
            for tline in render_table(&rows, body_w, theme) {
                out.push(prefixed_line(prefix, prefix_style, tline));
            }
            continue;
        }

        // Headings `#`, `##`, `###`...
        if let Some((level, heading_text)) = parse_heading(trimmed) {
            let style = if level <= 2 {
                theme.heading
            } else {
                theme.subheading
            };
            let spans = parse_inline(heading_text, style, theme);
            for wline in wrap_spans(spans, body_w) {
                out.push(prefixed_line(prefix, prefix_style, wline));
            }
            i += 1;
            continue;
        }

        // Blockquote `> ...`
        if let Some(quote) = trimmed.strip_prefix('>') {
            let quote = quote.strip_prefix(' ').unwrap_or(quote);
            let spans = parse_inline(quote, theme.muted, theme);
            for wline in wrap_spans(spans, body_w.saturating_sub(2).max(6)) {
                let mut row = vec![Span::styled("│ ", theme.muted)];
                row.extend(wline);
                out.push(prefixed_line(prefix, prefix_style, row));
            }
            i += 1;
            continue;
        }

        // Bullet or numbered list item.
        if let Some((indent, marker, rest)) = parse_list_item(raw) {
            let pad = " ".repeat(indent.min(6));
            let bullet = format!("{pad}{marker} ");
            let bw = display_width(&bullet);
            let cont_pad = " ".repeat(bw);
            let spans = parse_inline(rest, theme.text, theme);
            let wrapped = wrap_spans(spans, body_w.saturating_sub(bw).max(6));
            for (idx, wline) in wrapped.into_iter().enumerate() {
                let mut row = Vec::with_capacity(wline.len() + 1);
                if idx == 0 {
                    row.push(Span::styled(bullet.clone(), theme.muted));
                } else {
                    row.push(Span::raw(cont_pad.clone()));
                }
                row.extend(wline);
                out.push(prefixed_line(prefix, prefix_style, row));
            }
            i += 1;
            continue;
        }

        // Plain paragraph line (wrapped cleanly).
        let spans = parse_inline(raw, theme.text, theme);
        for wline in wrap_spans(spans, body_w) {
            out.push(prefixed_line(prefix, prefix_style, wline));
        }
        i += 1;
    }

    // Streaming: if a code fence is still open at EOF, leave it open cleanly (no stray closing rule).
    out
}

fn prefixed_line(prefix: &str, prefix_style: Style, mut body: Vec<Span<'static>>) -> Line<'static> {
    if prefix.is_empty() {
        Line::from(body)
    } else {
        let mut spans = Vec::with_capacity(body.len() + 1);
        spans.push(Span::styled(prefix.to_owned(), prefix_style));
        spans.append(&mut body);
        Line::from(spans)
    }
}

fn is_effectively_blank(line: &Line<'_>, prefix: &str) -> bool {
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    text.trim_start_matches(prefix).trim().is_empty()
}

fn strip_code_fence(trimmed: &str) -> Option<&str> {
    if let Some(rest) = trimmed.strip_prefix("```") {
        Some(rest.trim())
    } else if let Some(rest) = trimmed.strip_prefix("~~~") {
        Some(rest.trim())
    } else {
        None
    }
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let ch = trimmed.chars().next().unwrap();
    matches!(ch, '-' | '*' | '_') && trimmed.chars().all(|c| c == ch || c == ' ')
}

fn parse_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if let Some(text) = rest.strip_prefix(' ') {
            return Some((hashes, text.trim()));
        }
    }
    None
}

fn parse_list_item(raw: &str) -> Option<(usize, String, &str)> {
    let indent = raw.bytes().take_while(|&b| b == b' ').count();
    let trimmed = &raw[indent..];
    // Task checkboxes: `- [x] done`, `- [ ] todo`
    for prefix in ["- [x] ", "- [X] ", "* [x] ", "* [X] "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some((indent, "✓".to_owned(), rest));
        }
    }
    for prefix in ["- [ ] ", "* [ ] "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some((indent, "·".to_owned(), rest));
        }
    }
    // Bullet lists
    for prefix in ["- ", "* ", "+ "] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            return Some((indent, "•".to_owned(), rest));
        }
    }
    // Ordered lists: `1. foo` or `12) foo`
    let digits = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits > 0 && digits <= 4 {
        let after = &trimmed[digits..];
        if let Some(rest) = after
            .strip_prefix(". ")
            .or_else(|| after.strip_prefix(") "))
        {
            let num = &trimmed[..digits];
            return Some((indent, format!("{num}."), rest));
        }
    }
    None
}

fn is_table_separator(trimmed: &str) -> bool {
    let s = trimmed.trim_matches('|').trim();
    if s.is_empty() || !s.contains('-') {
        return false;
    }
    s.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

fn split_table_row(trimmed: &str) -> Vec<String> {
    trimmed
        .trim_matches('|')
        .split('|')
        .map(|cell| cell.trim().to_owned())
        .collect()
}

fn render_table(
    rows: &[Vec<String>],
    max_width: usize,
    theme: &MdTheme,
) -> Vec<Vec<Span<'static>>> {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    if cols == 0 {
        return vec![];
    }
    let mut widths = vec![1usize; cols];
    for row in rows {
        for (c, cell) in row.iter().enumerate() {
            widths[c] = widths[c].max(display_width(cell));
        }
    }
    // Fit widths inside max_width if needed.
    let sep_overhead = cols.saturating_sub(1) * 3;
    let total: usize = widths.iter().sum::<usize>() + sep_overhead;
    if total > max_width && max_width > sep_overhead + cols {
        let avail = max_width - sep_overhead;
        let max_col = (avail / cols).max(4);
        for w in &mut widths {
            *w = (*w).min(max_col);
        }
    }

    let mut out = Vec::with_capacity(rows.len() + 1);
    for (r_idx, row) in rows.iter().enumerate() {
        let style = if r_idx == 0 { theme.bold } else { theme.text };
        let mut spans = Vec::new();
        for (c, &w) in widths.iter().enumerate() {
            if c > 0 {
                spans.push(Span::styled(" │ ", theme.muted));
            }
            let raw_cell = row.get(c).map(String::as_str).unwrap_or("");
            let fitted = fit_width(raw_cell, w);
            spans.push(Span::styled(fitted, style));
        }
        out.push(spans);
        if r_idx == 0 {
            let mut sep = Vec::new();
            for (c, &w) in widths.iter().enumerate() {
                if c > 0 {
                    sep.push(Span::styled("─┼─", theme.muted));
                }
                sep.push(Span::styled("─".repeat(w), theme.muted));
            }
            out.push(sep);
        }
    }
    out
}

/// Inline formatting: `` `code` ``, `**bold**`, `*italic*`, `~~strike~~`, `[text](url)`.
pub fn parse_inline(text: &str, base: Style, theme: &MdTheme) -> Vec<Span<'static>> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    let flush = |buf: &mut String, out: &mut Vec<Span<'static>>, style: Style| {
        if !buf.is_empty() {
            out.push(Span::styled(std::mem::take(buf), style));
        }
    };

    while i < bytes.len() {
        // Inline code: `...`
        if bytes[i] == b'`'
            && let Some(end) = text[i + 1..].find('`')
        {
            flush(&mut buf, &mut out, base);
            let inner = &text[i + 1..i + 1 + end];
            out.push(Span::styled(inner.to_owned(), theme.inline_code));
            i = i + 2 + end;
            continue;
        }
        // Bold: **...** or __...__
        if i + 1 < bytes.len()
            && (bytes[i] == b'*' && bytes[i + 1] == b'*')
            && let Some(end) = text[i + 2..].find("**")
        {
            flush(&mut buf, &mut out, base);
            let inner = &text[i + 2..i + 2 + end];
            out.push(Span::styled(inner.to_owned(), base.patch(theme.bold)));
            i = i + 4 + end;
            continue;
        }
        // Strikethrough: ~~...~~
        if i + 1 < bytes.len()
            && (bytes[i] == b'~' && bytes[i + 1] == b'~')
            && let Some(end) = text[i + 2..].find("~~")
        {
            flush(&mut buf, &mut out, base);
            let inner = &text[i + 2..i + 2 + end];
            out.push(Span::styled(inner.to_owned(), theme.strike));
            i = i + 4 + end;
            continue;
        }
        // Link: [label](url)
        if bytes[i] == b'['
            && let Some(close_bracket) = text[i + 1..].find("](")
        {
            let url_start = i + 1 + close_bracket + 2;
            if let Some(close_paren) = text[url_start..].find(')') {
                flush(&mut buf, &mut out, base);
                let label = &text[i + 1..i + 1 + close_bracket];
                out.push(Span::styled(label.to_owned(), theme.link));
                i = url_start + close_paren + 1;
                continue;
            }
        }
        // Italic: *...* (not preceded/followed by space at start)
        if bytes[i] == b'*'
            && i + 1 < bytes.len()
            && bytes[i + 1] != b' '
            && bytes[i + 1] != b'*'
            && let Some(end) = text[i + 1..].find('*')
            && end > 0
        {
            flush(&mut buf, &mut out, base);
            let inner = &text[i + 1..i + 1 + end];
            out.push(Span::styled(inner.to_owned(), base.patch(theme.italic)));
            i = i + 2 + end;
            continue;
        }

        let ch = text[i..].chars().next().unwrap();
        buf.push(ch);
        i += ch.len_utf8();
    }

    flush(&mut buf, &mut out, base);
    if out.is_empty() {
        out.push(Span::styled(String::new(), base));
    }
    out
}

/// Lightweight, dependency-free syntax highlighting for fenced code blocks & diffs.
pub fn highlight_code_line(line: &str, lang: &str, theme: &MdTheme) -> Vec<Span<'static>> {
    if matches!(lang, "diff" | "patch") {
        let style = if line.starts_with('+') && !line.starts_with("+++") {
            theme.diff_add
        } else if line.starts_with('-') && !line.starts_with("---") {
            theme.diff_del
        } else if line.starts_with("@@") {
            theme.diff_hunk
        } else if line.starts_with("diff ") || line.starts_with("+++") || line.starts_with("---") {
            theme.bold
        } else {
            theme.code_text
        };
        return vec![Span::styled(line.to_owned(), style)];
    }

    let trimmed = line.trim_start();
    // Whole-line comments
    let is_hash_comment = matches!(
        lang,
        "sh" | "bash" | "zsh" | "py" | "python" | "toml" | "yaml" | "yml" | "nix" | "rb" | "ruby"
    );
    if trimmed.starts_with("//")
        || (is_hash_comment && trimmed.starts_with('#'))
        || (matches!(lang, "sql" | "lua" | "haskell") && trimmed.starts_with("--"))
    {
        return vec![Span::styled(line.to_owned(), theme.code_comment)];
    }

    let keywords = keywords_for(lang);
    let mut out = Vec::new();
    let mut buf = String::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;

    let flush_plain = |buf: &mut String, out: &mut Vec<Span<'static>>| {
        if !buf.is_empty() {
            out.push(Span::styled(std::mem::take(buf), theme.code_text));
        }
    };

    while i < chars.len() {
        // Inline `//` comment
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            flush_plain(&mut buf, &mut out);
            let rest: String = chars[i..].iter().collect();
            out.push(Span::styled(rest, theme.code_comment));
            break;
        }
        // String literal `"..."` or `'...'`
        if chars[i] == '"' || (chars[i] == '\'' && !matches!(lang, "rs" | "rust")) {
            let quote = chars[i];
            flush_plain(&mut buf, &mut out);
            let mut s = String::new();
            s.push(quote);
            i += 1;
            let mut escaped = false;
            while i < chars.len() {
                let c = chars[i];
                s.push(c);
                i += 1;
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == quote {
                    break;
                }
            }
            out.push(Span::styled(s, theme.code_string));
            continue;
        }
        // Identifier / keyword
        if chars[i].is_ascii_alphabetic() || chars[i] == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if keywords.contains(&word.as_str()) {
                flush_plain(&mut buf, &mut out);
                out.push(Span::styled(word, theme.code_keyword));
            } else {
                buf.push_str(&word);
            }
            continue;
        }
        // Number literal
        if chars[i].is_ascii_digit() {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphanumeric() || chars[i] == '.' || chars[i] == '_')
            {
                i += 1;
            }
            flush_plain(&mut buf, &mut out);
            let num: String = chars[start..i].iter().collect();
            out.push(Span::styled(num, theme.code_number));
            continue;
        }
        buf.push(chars[i]);
        i += 1;
    }

    flush_plain(&mut buf, &mut out);
    if out.is_empty() {
        out.push(Span::styled(String::new(), theme.code_text));
    }
    out
}

fn keywords_for(lang: &str) -> &'static [&'static str] {
    match lang {
        "rs" | "rust" => &[
            "fn", "let", "mut", "pub", "struct", "enum", "impl", "trait", "for", "while", "loop",
            "if", "else", "match", "return", "use", "mod", "crate", "async", "await", "move",
            "where", "type", "const", "static", "ref", "true", "false", "Self", "self", "in", "as",
        ],
        "ts" | "tsx" | "js" | "jsx" | "typescript" | "javascript" => &[
            "function",
            "const",
            "let",
            "var",
            "return",
            "if",
            "else",
            "for",
            "while",
            "switch",
            "case",
            "break",
            "continue",
            "import",
            "export",
            "from",
            "default",
            "type",
            "interface",
            "class",
            "extends",
            "implements",
            "new",
            "async",
            "await",
            "try",
            "catch",
            "throw",
            "true",
            "false",
            "null",
            "undefined",
        ],
        "py" | "python" => &[
            "def", "class", "return", "if", "elif", "else", "for", "while", "in", "import", "from",
            "as", "with", "try", "except", "finally", "raise", "async", "await", "yield", "lambda",
            "pass", "break", "continue", "True", "False", "None", "and", "or", "not",
        ],
        "go" | "golang" => &[
            "func",
            "package",
            "import",
            "type",
            "struct",
            "interface",
            "var",
            "const",
            "return",
            "if",
            "else",
            "for",
            "range",
            "switch",
            "case",
            "default",
            "go",
            "defer",
            "select",
            "chan",
            "map",
            "true",
            "false",
            "nil",
        ],
        "sh" | "bash" | "zsh" => &[
            "if", "then", "else", "elif", "fi", "for", "in", "do", "done", "while", "case", "esac",
            "function", "local", "export", "return", "exit", "set",
        ],
        "nix" => &[
            "let", "in", "with", "inherit", "if", "then", "else", "rec", "import", "true", "false",
            "null",
        ],
        _ => &[
            "fn", "func", "def", "function", "let", "const", "var", "return", "if", "else", "for",
            "while", "struct", "class", "true", "false", "null", "nil",
        ],
    }
}

/// Display width in terminal cells.
pub fn display_width(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

/// Pad or truncate `s` to fit exactly `width` display cells.
pub fn fit_width(s: &str, width: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0);
        if used + w > width {
            if width >= 1 && used == width {
                out.pop();
            }
            if width >= 1 && display_width(&out) < width {
                out.push('…');
                used = display_width(&out);
            }
            break;
        }
        out.push(ch);
        used += w;
    }
    while used < width {
        out.push(' ');
        used += 1;
    }
    out
}

/// Wrap styled spans cleanly to `max_width` display columns, breaking on whitespace where possible.
pub fn wrap_spans(spans: Vec<Span<'static>>, max_width: usize) -> Vec<Vec<Span<'static>>> {
    let max_width = max_width.max(1);
    let mut lines: Vec<Vec<Span<'static>>> = Vec::new();
    let mut cur: Vec<Span<'static>> = Vec::new();
    let mut cur_w = 0usize;

    // Flatten into (word-or-space, style) tokens so wrapping respects word boundaries.
    for span in spans {
        let style = span.style;
        let text = span.content;
        if text.is_empty() {
            continue;
        }
        for token in split_tokens(&text) {
            let tw = display_width(token);
            if cur_w > 0 && cur_w + tw > max_width {
                // Trim trailing whitespace on current line before breaking.
                trim_trailing_space(&mut cur);
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
                if token.trim().is_empty() {
                    continue;
                }
            }
            if tw <= max_width {
                push_styled(&mut cur, token, style);
                cur_w += tw;
            } else {
                // Token longer than max_width: hard-wrap by char.
                for ch in token.chars() {
                    let cw = ch.width().unwrap_or(0);
                    if cur_w > 0 && cur_w + cw > max_width {
                        lines.push(std::mem::take(&mut cur));
                        cur_w = 0;
                    }
                    let mut s = [0u8; 4];
                    push_styled(&mut cur, ch.encode_utf8(&mut s), style);
                    cur_w += cw;
                }
            }
        }
    }

    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

fn split_tokens(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut in_space = s.chars().next().is_some_and(char::is_whitespace);
    for (idx, ch) in s.char_indices() {
        let sp = ch.is_whitespace();
        if sp != in_space {
            if idx > start {
                out.push(&s[start..idx]);
            }
            start = idx;
            in_space = sp;
        }
    }
    if start < s.len() {
        out.push(&s[start..]);
    }
    out
}

fn push_styled(cur: &mut Vec<Span<'static>>, text: &str, style: Style) {
    if let Some(last) = cur.last_mut()
        && last.style == style
    {
        last.content.to_mut().push_str(text);
        return;
    }
    cur.push(Span::styled(text.to_owned(), style));
}

fn trim_trailing_space(cur: &mut Vec<Span<'static>>) {
    while let Some(last) = cur.last_mut() {
        let trimmed = last.content.trim_end();
        if trimmed.is_empty() {
            cur.pop();
        } else {
            let owned = trimmed.to_owned();
            last.content = owned.into();
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_text(l: &Line<'_>) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn renders_headings_lists_and_inline_styles() {
        let md = "# Title\n\n- **Bold** and `code` and [docs](https://x)\n- [x] Done\n- [ ] Todo\n";
        let lines = render_markdown(md, 60, "  ", Style::default());
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(texts[0], "  Title");
        assert!(texts.iter().any(|t| t.contains("• Bold and code and docs")));
        assert!(texts.iter().any(|t| t.contains("✓ Done")));
        assert!(texts.iter().any(|t| t.contains("· Todo")));
    }

    #[test]
    fn highlights_code_blocks_and_diffs() {
        let md = "```rust\n// hi\nfn main() { let x = 42; }\n```\n```diff\n+added\n-removed\n@@ -1 +1 @@\n```";
        let lines = render_markdown(md, 80, "", Style::default());
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(texts[0], "┌─ rust");
        assert!(
            texts
                .iter()
                .any(|t| t.contains("│ fn main() { let x = 42; }"))
        );
        assert!(texts.iter().any(|t| t == "└─"));
        // Verify diff coloring
        let add_line = lines
            .iter()
            .find(|l| line_text(l).contains("+added"))
            .unwrap();
        assert!(
            add_line
                .spans
                .iter()
                .any(|s| s.style.fg == Some(Color::Green))
        );
        let del_line = lines
            .iter()
            .find(|l| line_text(l).contains("-removed"))
            .unwrap();
        assert!(
            del_line
                .spans
                .iter()
                .any(|s| s.style.fg == Some(Color::Red))
        );
    }

    #[test]
    fn renders_tables_and_wraps_long_paragraphs() {
        let md = "| Key | Val |\n|---|---|\n| a | 1 |\n\nhello world foo bar baz qux";
        let lines = render_markdown(md, 16, "", Style::default());
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert!(texts.iter().any(|t| t.contains("Key │ Val")));
        assert!(texts.iter().any(|t| t.contains("────┼────")));
        for t in &texts {
            assert!(display_width(t) <= 16, "overflowed: {t:?}");
        }
    }

    #[test]
    fn handles_unclosed_streaming_fence() {
        let md = "Working on it:\n```rs\nlet a = 1;";
        let lines = render_markdown(md, 60, "", Style::default());
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        assert_eq!(texts[1], "┌─ rs");
        assert_eq!(texts[2], "│ let a = 1;");
    }
}
