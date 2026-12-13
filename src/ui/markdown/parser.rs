use super::latex::{
    MathSegment, parse_single_line_display_math, render_latex_to_unicode, split_math_segments,
};

const MAX_QUOTE_DEPTH: usize = 4;

/// Column alignment for GFM Markdown tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableAlign {
    Left,
    Center,
    Right,
}

/// Styled inline run inside paragraphs, headings, list items, and table cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub math: bool,
    pub link_url: Option<String>,
}

impl InlineSpan {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            bold: false,
            italic: false,
            strikethrough: false,
            code: false,
            math: false,
            link_url: None,
        }
    }

    pub fn code(text: impl Into<String>) -> Self {
        Self {
            code: true,
            ..Self::plain(text)
        }
    }

    pub fn math(text: impl Into<String>) -> Self {
        Self {
            math: true,
            ..Self::plain(text)
        }
    }
}

/// Marker kind for a list item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ListMarker {
    Bullet,
    Ordered(u32),
    Task { checked: bool },
}

/// Single parsed list entry with nesting depth (`0` = top level).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListItem {
    pub marker: ListMarker,
    pub indent: u8,
    pub spans: Vec<InlineSpan>,
}

/// Top-level block AST emitted by `parse_markdown`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MdBlock {
    Heading {
        level: u8,
        spans: Vec<InlineSpan>,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        copy_id: usize,
        language: String,
        code: String,
        is_closed: bool,
    },
    MathBlock {
        rendered: String,
    },
    BlockQuote {
        blocks: Vec<MdBlock>,
    },
    List {
        items: Vec<ListItem>,
    },
    Table {
        alignments: Vec<TableAlign>,
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
    },
    HorizontalRule,
}

/// Flattens a slice of `InlineSpan`s into plain text (used for DirectWrite layout & copy).
pub fn spans_plain_text(spans: &[InlineSpan]) -> String {
    let mut out = String::new();
    for s in spans {
        out.push_str(&s.text);
    }
    out
}

/// Parses a complete or mid-stream Markdown + LaTeX document into renderable `MdBlock`s.
pub fn parse_markdown(input: &str) -> Vec<MdBlock> {
    let normalized = input.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut next_copy_id = 0usize;
    parse_blocks(&lines, 0, &mut next_copy_id)
}

fn parse_blocks(lines: &[&str], quote_depth: usize, next_copy_id: &mut usize) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut i = 0usize;
    let n = lines.len();

    while i < n {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // 1. Fenced code block (``` or ~~~) — streaming-safe if still unclosed.
        if let Some((fence_ch, fence_len, lang)) = parse_fence_open(trimmed) {
            i += 1;
            let mut code_lines = Vec::new();
            let mut closed = false;
            while i < n {
                if is_fence_close(lines[i].trim(), fence_ch, fence_len) {
                    closed = true;
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            let copy_id = *next_copy_id;
            *next_copy_id += 1;
            blocks.push(MdBlock::CodeBlock {
                copy_id,
                language: lang,
                code: code_lines.join("\n"),
                is_closed: closed,
            });
            continue;
        }

        // 2. Single-line display math (`$$ ... $$` or `\[ ... \]`).
        if let Some(rendered) = parse_single_line_display_math(trimmed) {
            blocks.push(MdBlock::MathBlock { rendered });
            i += 1;
            continue;
        }

        // 3. Multi-line display math (`$$` ... `$$` or `\[` ... `\]`).
        if let Some((close_tok, first_tail)) = parse_multiline_math_open(trimmed) {
            i += 1;
            let mut math_lines = Vec::new();
            if !first_tail.is_empty() {
                math_lines.push(first_tail);
            }
            while i < n {
                let cur = lines[i].trim();
                if cur == close_tok {
                    i += 1;
                    break;
                }
                if let Some(before) = cur.strip_suffix(close_tok) {
                    if !before.trim().is_empty() {
                        math_lines.push(before.trim());
                    }
                    i += 1;
                    break;
                }
                math_lines.push(lines[i]);
                i += 1;
            }
            let rendered = render_latex_to_unicode(&math_lines.join(" "));
            if !rendered.is_empty() {
                blocks.push(MdBlock::MathBlock { rendered });
            }
            continue;
        }

        // 4. ATX Heading (`#` .. `####`, clamped to 4).
        if let Some((level, content)) = parse_heading(trimmed) {
            blocks.push(MdBlock::Heading {
                level,
                spans: parse_inline(content),
            });
            i += 1;
            continue;
        }

        // 5. Horizontal rule (`---`, `***`, `___`).
        if is_horizontal_rule(trimmed) {
            blocks.push(MdBlock::HorizontalRule);
            i += 1;
            continue;
        }

        // 6. Blockquote (`> ...`).
        if trimmed.starts_with('>') {
            let mut quoted = Vec::new();
            while i < n {
                let t = lines[i].trim_start();
                if let Some(rest) = t.strip_prefix('>') {
                    quoted.push(rest.strip_prefix(' ').unwrap_or(rest));
                    i += 1;
                } else {
                    break;
                }
            }
            if quote_depth < MAX_QUOTE_DEPTH {
                let inner = parse_blocks(&quoted, quote_depth + 1, next_copy_id);
                blocks.push(MdBlock::BlockQuote { blocks: inner });
            } else {
                blocks.push(MdBlock::Paragraph {
                    spans: parse_inline(&quoted.join(" ")),
                });
            }
            continue;
        }

        // 7. GFM Pipe Table (header row + separator row + 0..N body rows).
        if i + 1 < n
            && line.contains('|')
            && let Some(alignments) = parse_table_separator(lines[i + 1])
        {
            let header_cells = split_table_row(line);
            let col_count = alignments.len().max(header_cells.len());
            let mut norm_align = alignments;
            norm_align.resize(col_count, TableAlign::Left);

            let mut headers: Vec<Vec<InlineSpan>> = header_cells
                .into_iter()
                .map(|c| parse_inline(c.trim()))
                .collect();
            headers.resize_with(col_count, Vec::new);

            i += 2;
            let mut rows = Vec::new();
            while i < n {
                let row_line = lines[i].trim();
                if row_line.is_empty() || !row_line.contains('|') || is_block_starter(lines[i]) {
                    break;
                }
                let mut cells: Vec<Vec<InlineSpan>> = split_table_row(lines[i])
                    .into_iter()
                    .map(|c| parse_inline(c.trim()))
                    .collect();
                cells.resize_with(col_count, Vec::new);
                rows.push(cells);
                i += 1;
            }
            blocks.push(MdBlock::Table {
                alignments: norm_align,
                headers,
                rows,
            });
            continue;
        }

        // 8. Unordered, Ordered, or Task List.
        if parse_list_line(line).is_some() {
            let mut items = Vec::new();
            while i < n {
                if let Some((indent, marker, text)) = parse_list_line(lines[i]) {
                    let mut combined = text.to_string();
                    i += 1;
                    // Gather indented soft continuation lines belonging to this list item.
                    while i < n {
                        let next_l = lines[i];
                        let next_t = next_l.trim();
                        if next_t.is_empty()
                            || parse_list_line(next_l).is_some()
                            || is_block_starter(next_l)
                        {
                            break;
                        }
                        if next_l.starts_with("  ") || next_l.starts_with('\t') {
                            combined.push(' ');
                            combined.push_str(next_t);
                            i += 1;
                        } else {
                            break;
                        }
                    }
                    items.push(ListItem {
                        marker,
                        indent,
                        spans: parse_inline(&combined),
                    });
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::List { items });
            continue;
        }

        // 9. Paragraph — accumulate consecutive plain lines until next block boundary.
        let mut para_lines = vec![trimmed];
        i += 1;
        while i < n {
            let next_l = lines[i];
            let next_t = next_l.trim();
            if next_t.is_empty()
                || is_block_starter(next_l)
                || (i + 1 < n
                    && next_l.contains('|')
                    && parse_table_separator(lines[i + 1]).is_some())
            {
                break;
            }
            para_lines.push(next_t);
            i += 1;
        }

        let joined = para_lines.join(" ");
        push_paragraph_or_math(&mut blocks, &joined);
    }

    blocks
}

fn push_paragraph_or_math(blocks: &mut Vec<MdBlock>, text: &str) {
    let segs = split_math_segments(text);
    let mut current_spans: Vec<InlineSpan> = Vec::new();

    for seg in segs {
        match seg {
            MathSegment::DisplayMath(rendered) => {
                if !current_spans.is_empty() {
                    blocks.push(MdBlock::Paragraph {
                        spans: std::mem::take(&mut current_spans),
                    });
                }
                if !rendered.is_empty() {
                    blocks.push(MdBlock::MathBlock { rendered });
                }
            }
            MathSegment::InlineMath(rendered) => {
                if !rendered.is_empty() {
                    current_spans.push(InlineSpan::math(rendered));
                }
            }
            MathSegment::Text(t) => {
                parse_inline_into(&t, InlineStyle::default(), &mut current_spans);
            }
        }
    }

    if !current_spans.is_empty() {
        blocks.push(MdBlock::Paragraph {
            spans: current_spans,
        });
    }
}

fn is_block_starter(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    parse_fence_open(t).is_some()
        || parse_single_line_display_math(t).is_some()
        || parse_multiline_math_open(t).is_some()
        || parse_heading(t).is_some()
        || is_horizontal_rule(t)
        || t.starts_with('>')
        || parse_list_line(line).is_some()
}

fn parse_fence_open(trimmed: &str) -> Option<(u8, usize, String)> {
    let bytes = trimmed.as_bytes();
    let first = *bytes.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let count = bytes.iter().take_while(|&&b| b == first).count();
    if count < 3 {
        return None;
    }
    let info = trimmed[count..].trim();
    // Backtick info strings cannot contain another backtick (those are inline code spans).
    if first == b'`' && info.contains('`') {
        return None;
    }
    let lang = info
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    Some((first, count, lang))
}

fn is_fence_close(trimmed: &str, fence_ch: u8, min_len: usize) -> bool {
    let bytes = trimmed.as_bytes();
    let count = bytes.iter().take_while(|&&b| b == fence_ch).count();
    count >= min_len && trimmed[count..].trim().is_empty()
}

fn parse_multiline_math_open(trimmed: &str) -> Option<(&'static str, &str)> {
    if let Some(rest) = trimmed.strip_prefix("$$") {
        return Some(("$$", rest.trim()));
    }
    if let Some(rest) = trimmed.strip_prefix("\\[") {
        return Some(("\\]", rest.trim()));
    }
    None
}

fn parse_heading(trimmed: &str) -> Option<(u8, &str)> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    if !rest.starts_with(' ') && !rest.starts_with('\t') {
        return None;
    }
    let clean = rest.trim().trim_end_matches('#').trim();
    Some(((hashes as u8).min(4), clean))
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.len() < 3 {
        return false;
    }
    let first = compact.as_bytes()[0];
    matches!(first, b'-' | b'*' | b'_') && compact.bytes().all(|b| b == first)
}

fn parse_table_separator(line: &str) -> Option<Vec<TableAlign>> {
    if !line.contains('|') && !line.contains('-') {
        return None;
    }
    let cells = split_table_row(line);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for raw in cells {
        let c = raw.trim();
        if c.len() < 3 {
            return None;
        }
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let mid = c.trim_start_matches(':').trim_end_matches(':');
        if mid.len() < 2 || !mid.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => TableAlign::Center,
            (false, true) => TableAlign::Right,
            _ => TableAlign::Left,
        });
    }
    Some(aligns)
}

fn split_table_row(line: &str) -> Vec<&str> {
    let mut t = line.trim();
    if let Some(stripped) = t.strip_prefix('|') {
        t = stripped;
    }
    if let Some(stripped) = t.strip_suffix('|') {
        t = stripped;
    }
    t.split('|').collect()
}

fn parse_list_line(line: &str) -> Option<(u8, ListMarker, &str)> {
    let mut spaces = 0usize;
    let mut byte_idx = 0usize;
    for ch in line.chars() {
        match ch {
            ' ' => {
                spaces += 1;
                byte_idx += 1;
            }
            '\t' => {
                spaces += 2;
                byte_idx += 1;
            }
            _ => break,
        }
    }
    let rest = &line[byte_idx..];
    let indent = ((spaces / 2).min(4)) as u8;

    // Unordered or task item (`- `, `* `, `+ `).
    if let Some(after) = rest
        .strip_prefix("- ")
        .or_else(|| rest.strip_prefix("* "))
        .or_else(|| rest.strip_prefix("+ "))
    {
        if let Some(task_body) = after.strip_prefix("[ ] ") {
            return Some((indent, ListMarker::Task { checked: false }, task_body.trim()));
        }
        if let Some(task_body) = after
            .strip_prefix("[x] ")
            .or_else(|| after.strip_prefix("[X] "))
        {
            return Some((indent, ListMarker::Task { checked: true }, task_body.trim()));
        }
        return Some((indent, ListMarker::Bullet, after.trim()));
    }

    // Ordered item (`1. ` or `1) `).
    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (1..=4).contains(&digits) {
        let after_num = &rest[digits..];
        if let Some(body) = after_num
            .strip_prefix(". ")
            .or_else(|| after_num.strip_prefix(") "))
            && let Ok(num) = rest[..digits].parse::<u32>()
        {
            return Some((indent, ListMarker::Ordered(num), body.trim()));
        }
    }

    None
}

// --- Inline Markdown + Math Parser ---

#[derive(Debug, Clone, Copy, Default)]
struct InlineStyle {
    bold: bool,
    italic: bool,
    strikethrough: bool,
}

/// Parses inline Markdown formatting and inline LaTeX math into styled `InlineSpan`s.
pub fn parse_inline(text: &str) -> Vec<InlineSpan> {
    let mut out = Vec::new();
    for seg in split_math_segments(text) {
        match seg {
            MathSegment::InlineMath(m) | MathSegment::DisplayMath(m) => {
                if !m.is_empty() {
                    out.push(InlineSpan::math(m));
                }
            }
            MathSegment::Text(t) => parse_inline_into(&t, InlineStyle::default(), &mut out),
        }
    }
    out
}

fn parse_inline_into(input: &str, style: InlineStyle, out: &mut Vec<InlineSpan>) {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut plain = String::new();

    let flush = |buf: &mut String, dst: &mut Vec<InlineSpan>, st: InlineStyle| {
        if !buf.is_empty() {
            dst.push(InlineSpan {
                text: std::mem::take(buf),
                bold: st.bold,
                italic: st.italic,
                strikethrough: st.strikethrough,
                code: false,
                math: false,
                link_url: None,
            });
        }
    };

    while i < len {
        // 1. Backslash escape for Markdown punctuation.
        if bytes[i] == b'\\'
            && i + 1 < len
            && matches!(
                bytes[i + 1],
                b'\\' | b'`' | b'*' | b'_' | b'~' | b'[' | b']' | b'(' | b')' | b'#'
            )
        {
            plain.push(bytes[i + 1] as char);
            i += 2;
            continue;
        }

        // 2. Inline code span (`...` or ``...``).
        if bytes[i] == b'`' {
            let start = i;
            while i < len && bytes[i] == b'`' {
                i += 1;
            }
            let ticks = i - start;
            if let Some(close_rel) = find_exact_ticks(&input[i..], ticks) {
                flush(&mut plain, out, style);
                let code_body = input[i..i + close_rel].trim();
                out.push(InlineSpan::code(code_body));
                i = i + close_rel + ticks;
            } else {
                plain.push_str(&input[start..i]);
            }
            continue;
        }

        // 3. Markdown link `[label](url)`.
        if bytes[i] == b'['
            && let Some((label, url, consumed)) = parse_link(&input[i..])
        {
            flush(&mut plain, out, style);
            out.push(InlineSpan {
                text: label.to_string(),
                bold: style.bold,
                italic: style.italic,
                strikethrough: style.strikethrough,
                code: false,
                math: false,
                link_url: Some(url.to_string()),
            });
            i += consumed;
            continue;
        }

        // 4. Bold + Italic `***...***`.
        if input[i..].starts_with("***")
            && let Some(end_rel) = input[i + 3..].find("***")
            && end_rel > 0
        {
            flush(&mut plain, out, style);
            let next_st = InlineStyle { bold: true, italic: true, ..style };
            parse_inline_into(&input[i + 3..i + 3 + end_rel], next_st, out);
            i = i + 3 + end_rel + 3;
            continue;
        }

        // 5. Bold `**...**` or `__...__`.
        if (input[i..].starts_with("**") || input[i..].starts_with("__"))
            && let delim = &input[i..i + 2]
            && let Some(end_rel) = input[i + 2..].find(delim)
            && end_rel > 0
        {
            flush(&mut plain, out, style);
            let next_st = InlineStyle { bold: true, ..style };
            parse_inline_into(&input[i + 2..i + 2 + end_rel], next_st, out);
            i = i + 2 + end_rel + 2;
            continue;
        }

        // 6. Strikethrough `~~...~~`.
        if input[i..].starts_with("~~")
            && let Some(end_rel) = input[i + 2..].find("~~")
            && end_rel > 0
        {
            flush(&mut plain, out, style);
            let next_st = InlineStyle { strikethrough: true, ..style };
            parse_inline_into(&input[i + 2..i + 2 + end_rel], next_st, out);
            i = i + 2 + end_rel + 2;
            continue;
        }

        // 7. Italic `*...*` or word-boundary `_..._` (avoids `snake_case_ids`).
        if (bytes[i] == b'*' || (bytes[i] == b'_' && is_word_boundary_before(bytes, i)))
            && i + 1 < len
            && !bytes[i + 1].is_ascii_whitespace()
            && let Some(end_rel) = find_closing_single(input, i + 1, bytes[i])
        {
            flush(&mut plain, out, style);
            let next_st = InlineStyle { italic: true, ..style };
            parse_inline_into(&input[i + 1..i + 1 + end_rel], next_st, out);
            i = i + 1 + end_rel + 1;
            continue;
        }

        let ch = input[i..].chars().next().unwrap_or('\0');
        plain.push(ch);
        i += ch.len_utf8();
    }

    flush(&mut plain, out, style);
}

fn find_exact_ticks(s: &str, count: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'`' {
            let start = i;
            while i < b.len() && b[i] == b'`' {
                i += 1;
            }
            if i - start == count {
                return Some(start);
            }
        } else {
            i += 1;
        }
    }
    None
}

fn parse_link(slice: &str) -> Option<(&str, &str, usize)> {
    let close_bracket = slice[1..].find(']')?;
    let label = &slice[1..1 + close_bracket];
    let after = &slice[1 + close_bracket + 1..];
    if !after.starts_with('(') {
        return None;
    }
    let close_paren = after[1..].find(')')?;
    let url = after[1..1 + close_paren].trim();
    if url.is_empty() || label.is_empty() {
        return None;
    }
    let consumed = 1 + close_bracket + 1 + 1 + close_paren + 1;
    Some((label, url, consumed))
}

fn is_word_boundary_before(bytes: &[u8], idx: usize) -> bool {
    idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric()
}

fn find_closing_single(input: &str, start: usize, marker: u8) -> Option<usize> {
    let bytes = input.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == marker
            && i > start
            && !bytes[i - 1].is_ascii_whitespace()
            && (marker != b'_' || i + 1 >= bytes.len() || !bytes[i + 1].is_ascii_alphanumeric())
        {
            return Some(i - start);
        }
        i += 1;
    }
    None
}
