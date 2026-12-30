//! Geometric paragraph merging, code-block capture and cross-page stitching.

use crate::ir::PhysicalLine;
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
    Paragraph,
    Code,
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
    let prev = prev.trim_end();
    let next = next.trim_start();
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
    if needs_space_between(last, first) {
        format!("{prev} {next}")
    } else {
        format!("{prev}{next}")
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

struct OpenParagraph {
    block_idx: usize,
    prev_line: PhysicalLine,
    page_idx: usize,
}

/// Geometric paragraph merger with cross-page state.
pub struct ParagraphMerger<'a> {
    profiler: &'a TypographyProfiler,
}

impl<'a> ParagraphMerger<'a> {
    pub fn new(profiler: &'a TypographyProfiler) -> Self {
        Self { profiler }
    }

    /// Merge all pages in reading order.
    pub fn merge(&self, pages: &[PageLayoutInput]) -> Vec<MergedBlock> {
        let mut blocks: Vec<MergedBlock> = Vec::new();
        let mut open: Option<OpenParagraph> = None;
        // Track the previous heading block so up to 2 wrapped heading lines can
        // be joined.
        let mut open_heading: Option<(usize, usize, PhysicalLine)> = None; // (idx, line_count, prev)
        for page in pages {
            let mut i = 0usize;
            while i < page.lines.len() {
                let line = &page.lines[i];
                if line.text.trim().is_empty() {
                    i += 1;
                    continue;
                }
                // ---- Headings -------------------------------------------------
                if let Some(level) = self.profiler.heading_level(line) {
                    open = None;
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
                    open = None;
                    let col = line.column_id;
                    let mut code_lines: Vec<String> = Vec::new();
                    // Consume the whole consecutive code run in this column.
                    let mut j = i;
                    while j < page.lines.len() {
                        let l = &page.lines[j];
                        if l.column_id != col
                            || self.profiler.heading_level(l).is_some()
                            || !is_code_line(l)
                        {
                            break;
                        }
                        code_lines.push(code_line_with_indent(l, page.page_width_pt));
                        j += 1;
                    }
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
                            merged_into_open = true;
                        }
                    }
                }

                if !merged_into_open {
                    blocks.push(MergedBlock {
                        kind: MergedKind::Paragraph,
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
                    });
                }
                i += 1;
            }
        }
        blocks
    }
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
}
