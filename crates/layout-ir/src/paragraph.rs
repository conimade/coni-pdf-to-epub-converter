//! Geometric paragraph merging, code-block capture and cross-page stitching.

use crate::english_dict::is_english_word;
use crate::ir::{ParagraphKind, PhysicalLine};
use crate::typography::TypographyProfiler;

/// Ordered physical lines for one page, together with page geometry needed to
/// interpret normalized coordinates.
#[derive(Debug, Clone, Default)]
pub struct PageLayoutInput {
    pub page_index: usize,
    pub page_width_pt: f32,
    pub page_height_pt: f32,
    pub lines: Vec<PhysicalLine>,
}

/// A logical block produced by [`ParagraphMerger`] before semantic mapping.
#[derive(Debug, Clone, PartialEq)]
pub enum MergedKind {
    Heading(u8),
    Paragraph(ParagraphKind),
    Code,
    MarginNote,
    TocEntry {
        title: String,
        page_label: String,
        target_chapter: Option<String>,
    },
    List {
        ordered: bool,
        items: Vec<String>,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Callout {
        text: String,
    },
    FootnoteSection {
        /// `(marker, text)` pairs; ids are assigned in chapter order during
        /// semantic mapping.
        notes: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct MergedBlock {
    pub kind: MergedKind,
    pub text: String,
    pub page_idx: usize,
    /// Whether the first line is indented relative to the column left edge.
    pub indent: bool,
    pub font_size: f32,
    pub is_bold: bool,
    pub is_monospace: bool,
    pub column_id: usize,
    pub column_left: f32,
    pub column_right: f32,
    /// Normalized top Y of the first source line (used to interleave images).
    pub top_y: f32,
}

/// Characters that strongly terminate a paragraph when they end a line.
pub fn ends_with_strong_terminator(text: &str) -> bool {
    text.trim_end()
        .chars()
        .last()
        .map(|c| matches!(c, '。' | '！' | '？' | '.' | '!' | '?' | '”' | '」'))
        .unwrap_or(false)
}

/// Join two wrapped line fragments according to the Chinese/English rules.
///
/// * `inter-` + `national` (ASCII letter before `-`, lowercase ASCII start)
///   becomes `international`;
/// * ASCII alphanumeric boundaries get a single space;
/// * otherwise fragments are concatenated directly (CJK text).
pub fn join_paragraph_text(prev: &str, next: &str) -> String {
    let had_soft_hyphen = prev.trim_end().ends_with('\u{00AD}');
    let prev_clean = prev.trim_end().replace('\u{00AD}', "");
    let next_clean = next.trim_start().replace('\u{00AD}', "");
    let prev = prev_clean.as_str();
    let next = next_clean.as_str();
    if prev.is_empty() {
        return next.to_string();
    }
    if next.is_empty() {
        return prev.to_string();
    }
    let mut prev_chars = prev.chars().rev();
    let last = prev_chars.next().unwrap();
    let before_last = prev_chars.next();
    let first = next.chars().next().unwrap();
    if had_soft_hyphen && last.is_ascii_alphabetic() && first.is_ascii_lowercase() {
        return format!("{prev}{next}");
    }
    if last == '-'
        && before_last
            .map(|c| c.is_ascii_alphabetic())
            .unwrap_or(false)
        && first.is_ascii_lowercase()
    {
        let mut out = prev.to_string();
        out.pop(); // remove trailing '-'
        out.push_str(next);
        return out;
    }
    // Hyphenless narrow-column break: `Sacr` + `amento` -> `Sacramento`.
    if last.is_ascii_alphabetic() && first.is_ascii_lowercase() {
        if let (Some(w1), Some(w2)) = (
            trailing_ascii_word(prev),
            leading_ascii_word(next),
        ) {
            let w1_lower = w1.to_ascii_lowercase();
            let combined = format!("{w1}{w2}").to_ascii_lowercase();
            if !is_english_word(&w1_lower) && is_english_word(&combined) {
                return format!("{prev}{next}");
            }
        }
    }
    if needs_space_between(last, first) {
        format!("{prev} {next}")
    } else {
        format!("{prev}{next}")
    }
}

fn trailing_ascii_word(text: &str) -> Option<&str> {
    let chars: Vec<char> = text.chars().collect();
    let mut start = chars.len();
    while start > 0 && chars[start - 1].is_ascii_alphabetic() {
        start -= 1;
    }
    if start == chars.len() {
        return None;
    }
    let byte_start: usize = chars[..start].iter().map(|c| c.len_utf8()).sum();
    Some(&text[byte_start..])
}

fn leading_ascii_word(text: &str) -> Option<&str> {
    let end = text
        .char_indices()
        .find(|(_, c)| !c.is_ascii_alphabetic())
        .map(|(i, _)| i)
        .unwrap_or(text.len());
    if end == 0 {
        None
    } else {
        Some(&text[..end])
    }
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3000..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF00..=0xFFEF
            | 0x20000..=0x2FA1F
    )
}

/// Decide whether a wrapped-line boundary between two non-CJK tokens needs a
/// space. Punctuation stays attached to its token.
fn needs_space_between(last: char, first: char) -> bool {
    if is_cjk(last) || is_cjk(first) {
        return false;
    }
    if matches!(first, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '%') {
        return false;
    }
    if matches!(last, '(' | '[' | '{' | '-' | '/') {
        return false;
    }
    true
}

/// Normalize common PDF typesetting artifacts in prose:
/// * `co - authoring` / `brother - in - law` → `co-authoring` / `brother-in-law`
///   when the hyphen sits between ASCII letters.
pub fn normalize_prose_text(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == ' '
            && i + 3 < chars.len()
            && chars[i + 1] == '-'
            && chars[i + 2] == ' '
            && i > 0
            && chars[i - 1].is_ascii_alphabetic()
            && chars[i + 3].is_ascii_alphabetic()
        {
            out.push('-');
            i += 3;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn contains_code_symbols(text: &str) -> bool {
    text.contains('{')
        || text.contains('}')
        || text.contains(';')
        || text.contains("=>")
        || text.contains("::")
        || text.contains("fn ")
        || text.contains("def ")
        || text.contains("let ")
        || text.contains("print(")
        || text.contains("import ")
        || text.contains("return ")
}

fn indent_delta(line: &PhysicalLine) -> f32 {
    line.bbox.x0 - line.column_left
}

/// Whether a physical line looks like a code line: monospace font, or deeply
/// indented with a high density of code symbols.
pub fn is_code_line(line: &PhysicalLine) -> bool {
    if line.is_monospace {
        return true;
    }
    let delta = indent_delta(line);
    delta > 0.06 && contains_code_symbols(&line.text)
}

/// Reconstruct a code line with leading spaces derived from its horizontal
/// offset from the column left edge (monospace glyph width ≈ 0.6 × height).
fn code_line_with_indent(line: &PhysicalLine, page_width_pt: f32) -> String {
    let delta = indent_delta(line).max(0.0);
    let spaces = if line.is_monospace && page_width_pt > 0.0 && line.font_size > 0.0 {
        // Normalized x is scaled by the page width, so a monospace cell of
        // `0.6 × font_size` points occupies `0.6 * font_size / page_width`.
        let advance = 0.6 * line.font_size / page_width_pt;
        (delta / advance).round().clamp(0.0, 80.0) as usize
    } else if line.is_monospace || contains_code_symbols(&line.text) {
        let height = line.bbox.height().max(1e-4);
        (delta / (height * 0.6)).round().clamp(0.0, 80.0) as usize
    } else {
        0
    };
    format!("{}{}", " ".repeat(spaces), line.text.trim())
}

/// Parse a leading line number followed by one space/tab.
fn parse_code_line_number(line: &str) -> Option<(usize, u64)> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
    }
    let start = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i == start {
        return None;
    }
    let n: u64 = line[start..i].parse().ok()?;
    // Require a whitespace delimiter after the number.
    if i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
        i += 1;
        Some((i, n))
    } else {
        None
    }
}

/// Strip a leading incrementing line-number column from a code block when at
/// least 3 consecutive lines match `start + i` followed by a space/tab.
pub fn strip_code_line_numbers(lines: &mut [String]) {
    if lines.len() < 3 {
        return;
    }
    let parsed: Vec<Option<(usize, u64)>> =
        lines.iter().map(|l| parse_code_line_number(l)).collect();
    let mut strip_mask = vec![false; lines.len()];
    let mut i = 0usize;
    while i < lines.len() {
        let Some((_, start_num)) = parsed[i] else {
            i += 1;
            continue;
        };
        let mut j = i + 1;
        let mut expected = start_num + 1;
        while j < lines.len() {
            match parsed[j] {
                Some((_, n)) if n == expected => {
                    expected += 1;
                    j += 1;
                }
                _ => break,
            }
        }
        if j - i >= 3 {
            for mask in strip_mask.iter_mut().take(j).skip(i) {
                *mask = true;
            }
        }
        i = j;
    }
    for (idx, line) in lines.iter_mut().enumerate() {
        if strip_mask[idx] {
            if let Some((cut, _)) = parsed[idx] {
                *line = line[cut..].to_string();
            }
        }
    }
}

/// Parse a table-of-contents line containing >= 3 leader dots/dashes and a
/// trailing page number: `Chapter 1 ....... 12`.
pub fn parse_toc_line(text: &str) -> Option<(String, String)> {
    let chars: Vec<char> = text.trim().chars().collect();
    let mut i = 0usize;
    let mut best: Option<(usize, usize)> = None;
    while i < chars.len() {
        if matches!(chars[i], '.' | '·' | '-') {
            let start = i;
            let leader = chars[i];
            while i < chars.len() && chars[i] == leader {
                i += 1;
            }
            if i - start >= 3 {
                best = Some((start, i));
            }
        } else {
            i += 1;
        }
    }
    let (start, end) = best?;
    let title: String = chars[..start].iter().collect();
    let title = title.trim().to_string();
    if title.is_empty() {
        return None;
    }
    let suffix: String = chars[end..].iter().collect();
    let suffix = suffix.trim();
    if suffix.is_empty() {
        return None;
    }
    let label: String = if suffix.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        suffix
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect()
    } else {
        suffix
            .chars()
            .take_while(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C' | 'i' | 'v' | 'x' | 'l' | 'c'))
            .collect()
    };
    if label.is_empty() {
        return None;
    }
    Some((title, label))
}

/// Whether a page is a TOC page: > 35% of non-empty lines have leader dots
/// and a trailing page number.
pub fn is_toc_page(lines: &[PhysicalLine]) -> bool {
    let non_empty = lines.iter().filter(|l| !l.text.trim().is_empty()).count();
    if non_empty == 0 {
        return false;
    }
    let toc_lines = lines
        .iter()
        .filter(|l| parse_toc_line(&l.text).is_some())
        .count();
    (toc_lines as f32) / (non_empty as f32) > 0.35
}

/// Parse a list marker (bullet or numbering) and return `(ordered, content)`.
pub fn parse_list_line(text: &str) -> Option<(bool, String)> {
    let trimmed = text.trim_start();
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if matches!(first, '•' | '●' | '▪' | '◆' | '➢' | '-' | '*') {
        let rest: String = chars.collect();
        if rest.chars().next().map(|c| c.is_whitespace()).unwrap_or(false) {
            let content = rest.trim_start();
            if !content.is_empty() {
                return Some((false, content.to_string()));
            }
        }
        return None;
    }
    if first.is_ascii_digit() {
        let mut idx = first.len_utf8();
        while let Some(c) = trimmed[idx..].chars().next() {
            if c.is_ascii_digit() {
                idx += c.len_utf8();
            } else {
                break;
            }
        }
        if let Some(c) = trimmed[idx..].chars().next() {
            if matches!(c, '.' | ')' | '、') {
                idx += c.len_utf8();
                let rest = &trimmed[idx..];
                if rest.chars().next().map(|c| c.is_whitespace()).unwrap_or(false) {
                    let content = rest.trim_start();
                    if !content.is_empty() {
                        return Some((true, content.to_string()));
                    }
                }
            }
        }
        return None;
    }
    if first.is_ascii_alphabetic() {
        let rest = &trimmed[first.len_utf8()..];
        if let Some(c) = rest.chars().next() {
            if matches!(c, '.' | ')') {
                let after = &rest[c.len_utf8()..];
                if after
                    .chars()
                    .next()
                    .map(|ch| ch.is_whitespace())
                    .unwrap_or(false)
                {
                    let content = after.trim_start();
                    // Avoid mistaking initials/signatures ("M. A. V.") for
                    // alphabetic list markers.
                    let looks_like_initials = content
                        .split_whitespace()
                        .all(|tok| {
                            let t = tok.trim_end_matches('.');
                            t.len() == 1 && t.chars().all(|c| c.is_ascii_uppercase())
                        })
                        && !content.is_empty();
                    if !content.is_empty() && !looks_like_initials {
                        return Some((true, content.to_string()));
                    }
                }
            }
        }
    }
    None
}

struct OpenParagraph {
    block_idx: usize,
    prev_line: PhysicalLine,
    page_idx: usize,
    fill_sum: f32,
    line_count: usize,
    last_terminated: bool,
}

fn line_fill_ratio(line: &PhysicalLine) -> f32 {
    let col_w = (line.column_right - line.column_left).max(line.bbox.width());
    if col_w <= 1e-6 {
        1.0
    } else {
        (line.bbox.width() / col_w).clamp(0.0, 1.0)
    }
}

fn ends_with_terminal_punct(text: &str) -> bool {
    ends_with_strong_terminator(text)
        || text
            .trim_end()
            .chars()
            .last()
            .map(|c| matches!(c, ':' | '：' | ';' | '；' | ',' | '，' | '、'))
            .unwrap_or(false)
}

fn close_open_block(blocks: &mut [MergedBlock], open: &mut Option<OpenParagraph>) {
    if let Some(op) = open.take() {
        let avg_fill = if op.line_count > 0 {
            op.fill_sum / op.line_count as f32
        } else {
            1.0
        };
        let kind = if avg_fill < 0.72 || (op.line_count == 1 && !op.last_terminated) {
            ParagraphKind::Plain
        } else {
            ParagraphKind::Prose
        };
        blocks[op.block_idx].kind = MergedKind::Paragraph(kind);
    }
}

/// Geometric paragraph merger with cross-page state.
pub struct ParagraphMerger<'a> {
    profiler: &'a TypographyProfiler,
    /// Whether font-size/bold heading heuristics are allowed. Disabled when
    /// native PDF bookmarks are the authoritative heading source.
    heading_inference: bool,
}

/// Caption prefixes that must never be promoted to fallback headings.
const FALLBACK_HEADING_CAPTION_PREFIXES: &[&str] = &[
    "figure", "fig.", "fig ", "table", "图", "圖", "表", "插图", "圖表", "chart",
];

/// Stricter fallback heading predicate (used only when the PDF has no
/// authoritative bookmarks): single-line standalone block, 2..=60 chars, not
/// ending in comma/period, and not a Figure/Table/图/表 caption.
fn is_valid_fallback_heading_text(text: &str) -> bool {
    let t = text.trim();
    let n = t.chars().count();
    if !(2..=60).contains(&n) {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    if FALLBACK_HEADING_CAPTION_PREFIXES
        .iter()
        .any(|p| lower.starts_with(p))
    {
        return false;
    }
    let last = t.chars().last();
    !matches!(last, Some(',' | '.' | '，' | '。'))
}

fn is_standalone_heading_line(lines: &[PhysicalLine], idx: usize) -> bool {
    let line = &lines[idx];
    let same_style = |other: &PhysicalLine| {
        other.column_id == line.column_id
            && (other.font_size - line.font_size).abs() <= 0.75
            && other.is_bold == line.is_bold
    };
    let adjacent = |other: &PhysicalLine| {
        let gap = if other.bbox.y0 >= line.bbox.y1 {
            other.bbox.y0 - line.bbox.y1
        } else if line.bbox.y0 >= other.bbox.y1 {
            line.bbox.y0 - other.bbox.y1
        } else {
            0.0
        };
        gap <= line.bbox.height().max(other.bbox.height()).max(1e-4) * 0.8
    };
    if idx > 0 && same_style(&lines[idx - 1]) && adjacent(&lines[idx - 1]) {
        return false;
    }
    if idx + 1 < lines.len() && same_style(&lines[idx + 1]) && adjacent(&lines[idx + 1]) {
        return false;
    }
    true
}

impl<'a> ParagraphMerger<'a> {
    pub fn new(profiler: &'a TypographyProfiler) -> Self {
        Self {
            profiler,
            heading_inference: true,
        }
    }

    /// Create a merger with heading inference explicitly enabled/disabled.
    pub fn with_heading_inference(profiler: &'a TypographyProfiler, enabled: bool) -> Self {
        Self {
            profiler,
            heading_inference: enabled,
        }
    }

    fn detected_heading_level(&self, lines: &[PhysicalLine], idx: usize) -> Option<u8> {
        if !self.heading_inference {
            return None;
        }
        let line = &lines[idx];
        if !is_valid_fallback_heading_text(&line.text) {
            return None;
        }
        if !is_standalone_heading_line(lines, idx) {
            return None;
        }
        self.profiler.heading_level(line)
    }

    /// Merge all pages in reading order.
    pub fn merge(&self, pages: &[PageLayoutInput]) -> Vec<MergedBlock> {
        let mut blocks: Vec<MergedBlock> = Vec::new();
        let mut open: Option<OpenParagraph> = None;
        // Track the previous heading block so up to 2 wrapped heading lines can
        // be joined.
        let mut open_heading: Option<(usize, usize, PhysicalLine)> = None; // (idx, line_count, prev)
        for page in pages {
            // ---- Table of contents page ----------------------------------
            if is_toc_page(&page.lines) {
                close_open_block(&mut blocks, &mut open);
                open_heading = None;
                for line in &page.lines {
                    let Some((title, page_label)) = parse_toc_line(&line.text) else {
                        continue;
                    };
                    blocks.push(MergedBlock {
                        text: format!("{title} {page_label}"),
                        kind: MergedKind::TocEntry {
                            title,
                            page_label,
                            target_chapter: None,
                        },
                        page_idx: page.page_index,
                        indent: false,
                        font_size: line.font_size,
                        is_bold: line.is_bold,
                        is_monospace: line.is_monospace,
                        column_id: line.column_id,
                        column_left: line.column_left,
                        column_right: line.column_right,
                        top_y: line.bbox.y0,
                    });
                }
                continue;
            }
            let mut i = 0usize;
            while i < page.lines.len() {
                let line = &page.lines[i];
                if line.text.trim().is_empty() {
                    i += 1;
                    continue;
                }
                // Footnote lines are extracted separately and must not interrupt
                // or merge into body prose.
                if line.is_footnote {
                    i += 1;
                    continue;
                }
                // ---- Printed TOC lines anywhere on a page ---------------------
                // A leader line must never be merged into a prose paragraph,
                // even when the page as a whole is not a TOC page.
                if let Some((title, page_label)) = parse_toc_line(&line.text) {
                    close_open_block(&mut blocks, &mut open);
                    open_heading = None;
                    blocks.push(MergedBlock {
                        text: format!("{title} {page_label}"),
                        kind: MergedKind::TocEntry {
                            title,
                            page_label,
                            target_chapter: None,
                        },
                        page_idx: page.page_index,
                        indent: false,
                        font_size: line.font_size,
                        is_bold: line.is_bold,
                        is_monospace: line.is_monospace,
                        column_id: line.column_id,
                        column_left: line.column_left,
                        column_right: line.column_right,
                        top_y: line.bbox.y0,
                    });
                    i += 1;
                    continue;
                }

                // ---- Margin notes (side columns) ------------------------------
                if line.is_margin_note {
                    blocks.push(MergedBlock {
                        kind: MergedKind::MarginNote,
                        text: line.text.trim().to_string(),
                        page_idx: page.page_index,
                        indent: false,
                        font_size: line.font_size,
                        is_bold: line.is_bold,
                        is_monospace: line.is_monospace,
                        column_id: line.column_id,
                        column_left: line.column_left,
                        column_right: line.column_right,
                        top_y: line.bbox.y0,
                    });
                    i += 1;
                    continue;
                }
                // ---- Lists (bullet / numbered with hanging indent) -----------
                if let Some((ordered, first_content)) = parse_list_line(&line.text) {
                    close_open_block(&mut blocks, &mut open);
                    open_heading = None;
                    let col = line.column_id;
                    let bullet_x0 = line.bbox.x0;
                    let hanging = if page.page_width_pt > 0.0 {
                        0.5 * line.font_size / page.page_width_pt
                    } else {
                        0.01
                    };
                    let mut items = vec![first_content];
                    let mut item_count = 1usize;
                    let mut has_hanging_continuation = false;
                    let mut j = i + 1;
                    while j < page.lines.len() {
                        let l = &page.lines[j];
                        if l.is_footnote
                            || l.is_margin_note
                            || l.text.trim().is_empty()
                            || l.column_id != col
                        {
                            break;
                        }
                        if let Some((ord2, content)) = parse_list_line(&l.text) {
                            if ord2 != ordered {
                                break;
                            }
                            items.push(content);
                            item_count += 1;
                            j += 1;
                            continue;
                        }
                        if l.bbox.x0 > bullet_x0 + hanging {
                            has_hanging_continuation = true;
                            if let Some(last) = items.last_mut() {
                                *last = join_paragraph_text(last, l.text.trim());
                            }
                            j += 1;
                            continue;
                        }
                        break;
                    }
                    // Require a genuine list shape: hanging-indented wrap or a
                    // sequence of >=2 list items. A lone numbered sentence is
                    // left to the prose/heading path instead of becoming <ul>.
                    if has_hanging_continuation || item_count >= 2 {
                        blocks.push(MergedBlock {
                            kind: MergedKind::List { ordered, items },
                            text: line.text.trim().to_string(),
                            page_idx: page.page_index,
                            indent: false,
                            font_size: line.font_size,
                            is_bold: line.is_bold,
                            is_monospace: line.is_monospace,
                            column_id: line.column_id,
                            column_left: line.column_left,
                            column_right: line.column_right,
                            top_y: line.bbox.y0,
                        });
                        i = j;
                        continue;
                    }
                }

                // ---- Headings -------------------------------------------------
                if let Some(level) = self.detected_heading_level(&page.lines, i) {
                    close_open_block(&mut blocks, &mut open);
                    let can_extend_heading = open_heading
                        .as_ref()
                        .map(|(idx, count, prev)| {
                            *count < 2
                                && *idx == blocks.len().saturating_sub(1)
                                && matches!(blocks[*idx].kind, MergedKind::Heading(l) if l == level)
                                && prev.column_id == line.column_id
                                && line.bbox.y0 - prev.bbox.y1
                                    <= prev.bbox.height().max(1e-4) * 0.65
                        })
                        .unwrap_or(false);
                    if can_extend_heading {
                        let (idx, count, _) = open_heading.take().unwrap();
                        blocks[idx].text =
                            join_paragraph_text(&blocks[idx].text, line.text.as_str());
                        open_heading = Some((idx, count + 1, line.clone()));
                    } else {
                        blocks.push(MergedBlock {
                            kind: MergedKind::Heading(level),
                            text: line.text.trim().to_string(),
                            page_idx: page.page_index,
                            indent: false,
                            font_size: line.font_size,
                            is_bold: line.is_bold,
                            is_monospace: line.is_monospace,
                            column_id: line.column_id,
                            column_left: line.column_left,
                            column_right: line.column_right,
                            top_y: line.bbox.y0,
                        });
                        open_heading =
                            Some((blocks.len() - 1, 1, line.clone()));
                    }
                    i += 1;
                    continue;
                }
                open_heading = None;

                // ---- Code blocks ---------------------------------------------
                if is_code_line(line) {
                    close_open_block(&mut blocks, &mut open);
                    let col = line.column_id;
                    let mut code_lines: Vec<String> = Vec::new();
                    // Consume the whole consecutive code run in this column.
                    let mut j = i;
                    while j < page.lines.len() {
                        let l = &page.lines[j];
                        if l.column_id != col
                            || self.profiler.heading_level(l).is_some() && self.heading_inference
                            || !is_code_line(l)
                        {
                            break;
                        }
                        code_lines.push(code_line_with_indent(l, page.page_width_pt));
                        j += 1;
                    }
                    strip_code_line_numbers(&mut code_lines);
                    blocks.push(MergedBlock {
                        kind: MergedKind::Code,
                        text: code_lines.join("\n"),
                        page_idx: page.page_index,
                        indent: false,
                        font_size: line.font_size,
                        is_bold: false,
                        is_monospace: true,
                        column_id: col,
                        column_left: line.column_left,
                        column_right: line.column_right,
                        top_y: line.bbox.y0,
                    });
                    i = j;
                    continue;
                }

                // ---- Body paragraph ------------------------------------------
                let body_norm = self.profiler.body_font_size / page.page_height_pt.max(1.0);
                let delta = (line.bbox.x0 - line.column_left).max(0.0);
                let first_line_indent = delta > body_norm * 1.2;

                let mut merged_into_open = false;
                if let Some(op) = open.as_mut() {
                    let prev = &op.prev_line;
                    let same_column = prev.column_id == line.column_id
                        && op.page_idx == page.page_index;
                    let cross_page = op.page_idx != page.page_index;
                    if same_column {
                        let vertical_ok = line.bbox.y0 - prev.bbox.y1
                            <= prev.bbox.height().max(1e-4) * 0.65;
                        let right_margin = prev.column_right - prev.bbox.x1
                            <= body_norm * 2.5;
                        let prev_not_ended = !ends_with_strong_terminator(&prev.text);
                        if vertical_ok
                            && !first_line_indent
                            && (right_margin || prev_not_ended)
                        {
                            let block = &mut blocks[op.block_idx];
                            block.text =
                                join_paragraph_text(&block.text, line.text.as_str());
                            op.prev_line = line.clone();
                            op.fill_sum += line_fill_ratio(line);
                            op.line_count += 1;
                            op.last_terminated = ends_with_terminal_punct(&line.text);
                            merged_into_open = true;
                        }
                    } else if cross_page {
                        let prev_not_ended =
                            !ends_with_strong_terminator(&blocks[op.block_idx].text);
                        if prev_not_ended && !first_line_indent {
                            let block = &mut blocks[op.block_idx];
                            block.text =
                                join_paragraph_text(&block.text, line.text.as_str());
                            op.prev_line = line.clone();
                            op.page_idx = page.page_index;
                            op.fill_sum += line_fill_ratio(line);
                            op.line_count += 1;
                            op.last_terminated = ends_with_terminal_punct(&line.text);
                            merged_into_open = true;
                        }
                    }
                }

                if !merged_into_open {
                    blocks.push(MergedBlock {
                        kind: MergedKind::Paragraph(ParagraphKind::Prose),
                        text: line.text.trim().to_string(),
                        page_idx: page.page_index,
                        indent: first_line_indent,
                        font_size: line.font_size,
                        is_bold: line.is_bold,
                        is_monospace: line.is_monospace,
                        column_id: line.column_id,
                        column_left: line.column_left,
                        column_right: line.column_right,
                        top_y: line.bbox.y0,
                    });
                    open = Some(OpenParagraph {
                        block_idx: blocks.len() - 1,
                        prev_line: line.clone(),
                        page_idx: page.page_index,
                        fill_sum: line_fill_ratio(line),
                        line_count: 1,
                        last_terminated: ends_with_terminal_punct(&line.text),
                    });
                }
                i += 1;
            }
        }
        close_open_block(&mut blocks, &mut open);
        place_margin_notes(&mut blocks);
        blocks
    }
}

/// Attach margin-note blocks after the main-column paragraph nearest by y0.
fn place_margin_notes(blocks: &mut Vec<MergedBlock>) {
    if !blocks.iter().any(|b| b.kind == MergedKind::MarginNote) {
        return;
    }
    let mut main: Vec<MergedBlock> = Vec::with_capacity(blocks.len());
    let mut notes: Vec<MergedBlock> = Vec::new();
    for b in blocks.drain(..) {
        if b.kind == MergedKind::MarginNote {
            notes.push(b);
        } else {
            main.push(b);
        }
    }
    for note in notes {
        // Find last main block on this page starting at or above note.y.
        let mut insert_after: Option<usize> = None;
        for (i, b) in main.iter().enumerate() {
            if b.page_idx == note.page_idx && b.top_y <= note.top_y + 1e-4 {
                insert_after = Some(i);
            }
        }
        let pos = match insert_after {
            Some(i) => i + 1,
            None => main
                .iter()
                .position(|b| b.page_idx == note.page_idx)
                .or_else(|| main.iter().position(|b| b.page_idx > note.page_idx))
                .unwrap_or(main.len()),
        };
        main.insert(pos, note);
    }
    *blocks = main;
}

/// Convenience wrapper around [`ParagraphMerger`].
pub fn merge_paragraphs(
    pages: &[PageLayoutInput],
    profiler: &TypographyProfiler,
) -> Vec<MergedBlock> {
    ParagraphMerger::new(profiler).merge(pages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::NormRect;
    use crate::ir::ExtractSource;

    const PAGE_H: f32 = 800.0;
    // Test fixtures use square pages so `font_size / PAGE_W` equals the
    // normalized cell height used by the existing monospace helpers.
    const PAGE_W: f32 = 800.0;

    fn line(
        text: &str,
        x0: f32,
        y0: f32,
        x1: f32,
        font_size: f32,
        column_id: usize,
        column_left: f32,
    ) -> PhysicalLine {
        let h = font_size / PAGE_H;
        PhysicalLine {
            text: text.to_string(),
            bbox: NormRect::new(x0, y0, x1, y0 + h),
            font_size,
            is_bold: false,
            is_monospace: false,
            font_name: String::new(),
            source: ExtractSource::Vector,
            char_count: text.chars().count(),
            column_id,
            column_left,
            column_right: 0.92,
            has_wide_gap: false,
            is_footnote: false,
            is_margin_note: false,
        }
    }

    fn mono_line(
        text: &str,
        x0: f32,
        y0: f32,
        x1: f32,
        column_id: usize,
        column_left: f32,
    ) -> PhysicalLine {
        let mut l = line(text, x0, y0, x1, 12.0, column_id, column_left);
        l.is_monospace = true;
        l
    }

    fn profiler() -> TypographyProfiler {
        TypographyProfiler::from_body_size(12.0)
    }

    #[test]
    fn prose_normalization_repairs_spaced_hyphens() {
        assert_eq!(
            normalize_prose_text("Writing or co - authoring, my brother - in - law."),
            "Writing or co-authoring, my brother-in-law."
        );
        // Non-letter neighbours (math / dashes) are left untouched.
        assert_eq!(normalize_prose_text("x - 1 = 0"), "x - 1 = 0");
    }

    #[test]
    fn english_hyphen_and_space_joining_rules() {
        assert_eq!(join_paragraph_text("inter-", "national"), "international");
        assert_eq!(
            join_paragraph_text("This is a long", "sentence."),
            "This is a long sentence."
        );
        // Uppercase after hyphen is not the lowercase dehyphenation case.
        assert_eq!(join_paragraph_text("well-", "Known"), "well-Known");
        assert_eq!(join_paragraph_text("中文续行", "无缝拼接。"), "中文续行无缝拼接。");
        assert_eq!(join_paragraph_text("数字", "123"), "数字123");
        assert_eq!(join_paragraph_text("word", "中文"), "word中文");
        assert_eq!(
            join_paragraph_text("receive a 15%", "discount on these titles"),
            "receive a 15% discount on these titles"
        );
        assert_eq!(join_paragraph_text("hello,", "world"), "hello, world");
        assert_eq!(join_paragraph_text("plugin", "."), "plugin.");
    }

    #[test]
    fn english_dehyphenation_and_wrapped_paragraph_merge() {
        let f = profiler();
        let body_norm = 12.0 / PAGE_H;
        let mut l1 = line("inter-", 0.1, 0.20, 0.5, 12.0, 0, 0.1);
        l1.bbox.x1 = 0.85;
        let l2 = line("national cooperation", 0.1, 0.20 + body_norm * 1.2, 0.87, 12.0, 0, 0.1);
        let _ = &mut l1;
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![l1, l2],
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert_eq!(blocks[0].text, "international cooperation");
    }

    #[test]
    fn chinese_two_space_indent_starts_new_paragraph() {
        let f = profiler();
        let body_norm = 12.0 / PAGE_H;
        // First paragraph ending at line right edge.
        let p1_l1 = line(
            "这是第一段的结尾行，已经接近右边界。",
            0.1,
            0.20,
            0.90,
            12.0,
            0,
            0.1,
        );
        // Next line indented by 2 Chinese chars = 2 * body_norm (~0.03).
        let p2 = line(
            "这是缩进的新段落开头。",
            0.1 + 2.0 * body_norm,
            0.20 + body_norm * 1.2,
            0.6,
            12.0,
            0,
            0.1,
        );
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![p1_l1, p2],
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert_eq!(blocks.len(), 2, "{blocks:?}");
        assert_eq!(blocks[0].text, "这是第一段的结尾行，已经接近右边界。");
        assert_eq!(blocks[1].text, "这是缩进的新段落开头。");
        assert!(blocks[1].indent);
    }

    #[test]
    fn large_vertical_gap_splits_and_early_terminator_splits() {
        let f = profiler();
        let body_norm = 12.0 / PAGE_H;
        let l1 = line("第一段内容在这里结束。", 0.1, 0.20, 0.50, 12.0, 0, 0.1);
        // Large vertical gap (> 0.65 * height).
        let l2 = line(
            "间距更大的第二段。",
            0.1,
            0.20 + body_norm + body_norm * 1.5,
            0.6,
            12.0,
            0,
            0.1,
        );
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![l1, l2],
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert_eq!(blocks.len(), 2, "{blocks:?}");
    }

    #[test]
    fn cross_page_paragraph_is_stitched_when_unterminated() {
        let f = profiler();
        let body_norm = 12.0 / PAGE_H;
        let page0 = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![line(
                "This paragraph continues onto the",
                0.1,
                0.86,
                0.90,
                12.0,
                0,
                0.1,
            )],
        };
        let page1 = PageLayoutInput {
            page_index: 1,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![line(
                "next page without interruption.",
                0.1,
                0.10,
                0.90,
                12.0,
                0,
                0.1,
            )],
        };
        let blocks = merge_paragraphs(&[page0.clone(), page1], &f);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert_eq!(
            blocks[0].text,
            "This paragraph continues onto the next page without interruption."
        );

        // Terminated paragraph is not merged across pages.
        let page0b = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![line("End of chapter.", 0.1, 0.86, 0.90, 12.0, 0, 0.1)],
        };
        let page1b = PageLayoutInput {
            page_index: 1,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![line("New page text.", 0.1, 0.10, 0.90, 12.0, 0, 0.1)],
        };
        let blocks = merge_paragraphs(&[page0b, page1b], &f);
        assert_eq!(blocks.len(), 2, "{blocks:?}");

        // Indented first line on next page is not merged across pages.
        let page1c = PageLayoutInput {
            page_index: 1,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![line(
                "Indented new paragraph.",
                0.1 + 2.0 * body_norm,
                0.10,
                0.8,
                12.0,
                0,
                0.1,
            )],
        };
        let page0c = page0;
        let blocks = merge_paragraphs(&[page0c, page1c], &f);
        assert_eq!(blocks.len(), 2, "{blocks:?}");
    }

    #[test]
    fn columns_do_not_merge_and_headings_are_separate() {
        let f = profiler();
        let body_norm = 12.0 / PAGE_H;
        let left = line("Left column line", 0.1, 0.2, 0.45, 12.0, 0, 0.1);
        let right = line("Right column line", 0.55, 0.2, 0.90, 12.0, 1, 0.55);
        let heading = line("Chapter Heading", 0.1, 0.05, 0.6, 24.0, 0, 0.1);
        let body = line(
            "Body text after heading.",
            0.1,
            0.05 + body_norm * 4.0,
            0.9,
            12.0,
            0,
            0.1,
        );
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: vec![heading, body, left, right],
        };
        let blocks = merge_paragraphs(&[input], &f);
        let kinds: Vec<&MergedKind> = blocks.iter().map(|b| &b.kind).collect();
        assert!(matches!(kinds[0], MergedKind::Heading(1)), "{blocks:?}");
        assert_eq!(blocks.len(), 4, "{blocks:?}");
        // left and right lines are separate paragraphs (different columns).
        assert_eq!(blocks[2].text, "Left column line");
        assert_eq!(blocks[3].text, "Right column line");
        // columns never merge even when vertically adjacent.
        assert!(blocks[2].column_id != blocks[3].column_id);
    }

    #[test]
    fn monospace_code_block_preserves_indentation_and_newlines() {
        let f = profiler();
        let h = 12.0 / PAGE_H;
        let cw = h * 0.6;
        let y = 0.30;
        let lines = vec![
            mono_line("fn main() {", 0.1, y, 0.5, 0, 0.1),
            mono_line("let x = 1;", 0.1 + 4.0 * cw, y + h * 1.2, 0.5, 0, 0.1),
            mono_line("if x > 0 {", 0.1 + 4.0 * cw, y + 2.0 * h * 1.2, 0.5, 0, 0.1),
            mono_line("println!(\"{}\", x);", 0.1 + 8.0 * cw, y + 3.0 * h * 1.2, 0.7, 0, 0.1),
            mono_line("}", 0.1 + 4.0 * cw, y + 4.0 * h * 1.2, 0.5, 0, 0.1),
            mono_line("}", 0.1, y + 5.0 * h * 1.2, 0.5, 0, 0.1),
        ];
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines,
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert_eq!(blocks[0].kind, MergedKind::Code);
        let expected = "fn main() {\n    let x = 1;\n    if x > 0 {\n        println!(\"{}\", x);\n    }\n}";
        assert_eq!(blocks[0].text, expected);
    }

    #[test]
    fn toc_page_lines_become_toc_entries_without_prose_merge() {
        let f = profiler();
        let h = 12.0 / PAGE_H;
        let lines = vec![
            line("Preface .................. 3", 0.1, 0.15, 0.9, 12.0, 0, 0.1),
            line("Chapter 1 ............... 12", 0.1, 0.15 + h * 1.5, 0.9, 12.0, 0, 0.1),
            line("Chapter 2 ............... 34", 0.1, 0.15 + h * 3.0, 0.9, 12.0, 0, 0.1),
        ];
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines,
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert_eq!(blocks.len(), 3, "{blocks:?}");
        match &blocks[0].kind {
            MergedKind::TocEntry { title, page_label, .. } => {
                assert_eq!(title, "Preface");
                assert_eq!(page_label, "3");
            }
            other => panic!("expected TocEntry, got {other:?}"),
        }
        assert_eq!(parse_toc_line("no leaders 12"), None);
        // Different leader glyphs are stripped while title/label stay aligned.
        assert_eq!(
            parse_toc_line("Chapter 3 ········ 45"),
            Some(("Chapter 3".to_string(), "45".to_string()))
        );
        assert_eq!(
            parse_toc_line("Appendix A -------- 99"),
            Some(("Appendix A".to_string(), "99".to_string()))
        );
        // A leader line on a mixed prose page must not merge into a paragraph.
        let h = 12.0 / PAGE_H;
        let mixed = vec![
            line("Ordinary prose that starts before the printed toc line", 0.1, 0.10, 0.9, 12.0, 0, 0.1),
            line("Chapter 4 ........ 56", 0.1, 0.10 + h * 1.5, 0.9, 12.0, 0, 0.1),
            line("and continues as prose afterwards.", 0.1, 0.10 + h * 3.0, 0.9, 12.0, 0, 0.1),
        ];
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: mixed,
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert!(blocks.iter().any(|b| matches!(
            &b.kind,
            MergedKind::TocEntry { title, page_label, .. }
                if title == "Chapter 4" && page_label == "56"
        )), "{blocks:?}");
        assert!(blocks.iter().all(|b| !b
            .text
            .contains("........")), "{blocks:?}");
    }

    #[test]
    fn bullet_and_numbered_lists_merge_hanging_indent_continuations() {
        let f = profiler();
        let h = 12.0 / PAGE_H;
        let lines = vec![
            line("First item that wraps", 0.1, 0.20, 0.88, 12.0, 0, 0.1),
            line("onto the next line with hanging indent", 0.12, 0.20 + h * 1.2, 0.88, 12.0, 0, 0.1),
            line("Second item", 0.1, 0.20 + h * 2.4, 0.6, 12.0, 0, 0.1),
        ];
        // Prefix bullet glyphs without breaking measured x geometry.
        let mut lines = lines;
        lines[0].text = format!("• {}", lines[0].text);
        lines[1].text = lines[1].text.clone();
        lines[2].text = format!("• {}", lines[2].text);
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines,
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        match &blocks[0].kind {
            MergedKind::List { ordered, items } => {
                assert!(!ordered);
                assert_eq!(items.len(), 2, "{items:?}");
                assert!(items[0].contains("hanging indent"), "{items:?}");
            }
            other => panic!("expected List, got {other:?}"),
        }
        assert_eq!(
            parse_list_line("1. ordered item"),
            Some((true, "ordered item".to_string()))
        );
        // A single numbered prose sentence without hanging indent is not a list.
        let lone = vec![
            line("1. This is a normal prose sentence rather than a list.", 0.1, 0.20, 0.9, 12.0, 0, 0.1),
            line("Its continuation starts at the ordinary column margin.", 0.1, 0.20 + h * 1.2, 0.9, 12.0, 0, 0.1),
        ];
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: lone,
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert!(
            !blocks.iter().any(|b| matches!(b.kind, MergedKind::List { .. })),
            "{blocks:?}"
        );
    }

    #[test]
    fn short_lines_classified_plain_and_full_prose_as_prose() {
        let f = profiler();
        let h = 12.0 / PAGE_H;
        // Roster / copyright style: narrow lines, low fill rate, no terminal punct.
        let roster = vec![
            line("John Smith", 0.10, 0.20, 0.32, 12.0, 0, 0.10),
            line("Jane Doe", 0.10, 0.20 + h * 1.2, 0.30, 12.0, 0, 0.10),
        ];
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: roster,
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert_eq!(blocks[0].kind, MergedKind::Paragraph(ParagraphKind::Plain));

        // Full-width justified prose ending in punctuation.
        let prose = vec![
            line(
                "This is a long justified prose line that fills the column width",
                0.1,
                0.20,
                0.88,
                12.0,
                0,
                0.1,
            ),
            line(
                "and continues to the right margin with a proper ending.",
                0.1,
                0.20 + h * 1.2,
                0.88,
                12.0,
                0,
                0.1,
            ),
        ];
        let input = PageLayoutInput {
            page_index: 0,
            page_width_pt: PAGE_W,
            page_height_pt: PAGE_H,
            lines: prose,
        };
        let blocks = merge_paragraphs(&[input], &f);
        assert_eq!(blocks.len(), 1, "{blocks:?}");
        assert_eq!(blocks[0].kind, MergedKind::Paragraph(ParagraphKind::Prose));
    }

    #[test]
    fn dictionary_rejoins_hyphenless_narrow_column_splits() {
        let cases = [
            ("Sacr", "amento"),
            ("algo", "rithm"),
            ("univer", "sity"),
            ("publi", "cation"),
            ("acknow", "ledgments"),
            ("represen", "tation"),
            ("transfor", "mation"),
            ("bibli", "ography"),
        ];
        let mut ok = 0usize;
        let mut failures = Vec::new();
        for (w1, w2) in cases {
            let joined = join_paragraph_text(w1, w2);
            if joined == format!("{w1}{w2}") {
                ok += 1;
            } else {
                failures.push((w1, w2, joined));
            }
        }
        let accuracy = ok as f32 / cases.len() as f32;
        assert!(accuracy >= 0.90, "accuracy={accuracy}, failures={failures:?}");
        // Ordinary word boundaries must keep their space.
        assert_eq!(join_paragraph_text("city of", "Sacramento"), "city of Sacramento");
        assert_eq!(
            join_paragraph_text("This is a long", "sentence."),
            "This is a long sentence."
        );
        // Soft hyphen line breaks join directly and are removed.
        assert_eq!(
            join_paragraph_text("Sacr\u{00AD}", "amento"),
            "Sacramento"
        );
        assert_eq!(join_paragraph_text("inter\u{00AD}", "national"), "international");
    }

    #[test]
    fn incrementing_code_line_numbers_are_stripped() {
        let mut lines: Vec<String> = vec![
            "1 fn main() {".into(),
            "2     let x = 1;".into(),
            "3     println!(\"{}\", x);".into(),
            "4 }".into(),
        ];
        strip_code_line_numbers(&mut lines);
        assert_eq!(
            lines,
            vec![
                "fn main() {".to_string(),
                "    let x = 1;".to_string(),
                "    println!(\"{}\", x);".to_string(),
                "}".to_string(),
            ]
        );
        // Non-incrementing numbering is kept intact.
        let mut other = vec!["1 alpha".to_string(), "3 beta".to_string(), "7 gamma".to_string()];
        strip_code_line_numbers(&mut other);
        assert_eq!(other[0], "1 alpha");
    }
}
