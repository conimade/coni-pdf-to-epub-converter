//! Vector text extraction, layout reconstruction, header/footer filtering,
//! heading detection and inline illustration extraction.
//!
//! The geometry pipeline (`cluster_lines` → `merge_lines_to_paragraphs` →
//! `extract_chapters`) is deliberately independent from `pdfium-render` so it
//! can be unit-tested with synthetic character boxes.

use std::collections::{HashMap, HashSet};

use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use crate::error::{PipelineError, Result};
use crate::image_encode::compress_image_for_epub;
use crate::model::{Chapter, ContentBlock, ImageAsset};
use layout_ir::{
    BookmarkEntry, ExtractSource, FillBox, ImageRegion, LineOrientation, NormRect, PageIR,
    RawElement, RuleLine, TextSpan,
};

/// A single character with its top-down bounding box in PDF points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextChar {
    pub text: char,
    /// Left X.
    pub x0: f32,
    /// Top Y (top-down, 0 at page top).
    pub y0: f32,
    /// Right X.
    pub x1: f32,
    /// Bottom Y.
    pub y1: f32,
    pub font_size: f32,
    #[serde(default)]
    pub is_bold: bool,
    #[serde(default)]
    pub is_monospace: bool,
    #[serde(default)]
    pub font_name: String,
}

impl TextChar {
    pub fn width(&self) -> f32 {
        self.x1 - self.x0
    }
    pub fn height(&self) -> f32 {
        self.y1 - self.y0
    }
    pub fn center_y(&self) -> f32 {
        (self.y0 + self.y1) * 0.5
    }
}

/// An inline image placed on a page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageImage {
    pub asset_id: String,
    pub file_name: String,
    pub media_type: String,
    pub data: Vec<u8>,
    /// Top-down bounding box in PDF points.
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl PageImage {
    pub fn bottom(&self) -> f32 {
        self.y + self.height
    }
}

/// A physical text line: characters clustered by Y, sorted by X.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextLine {
    pub text: String,
    pub x0: f32,
    pub x1: f32,
    /// Top Y (top-down).
    pub y0: f32,
    /// Bottom Y (top-down).
    pub y1: f32,
    pub font_size: f32,
    pub char_count: usize,
    #[serde(default)]
    pub is_bold: bool,
    #[serde(default)]
    pub is_monospace: bool,
    #[serde(default)]
    pub font_name: String,
    /// Set when a horizontal gap >= 1.8 × font size was collapsed to one space.
    #[serde(default)]
    pub has_wide_gap: bool,
}

impl TextLine {
    pub fn center_y(&self) -> f32 {
        (self.y0 + self.y1) * 0.5
    }
    /// Dominant font size used for heading heuristics (max char font size).
    pub fn max_font_size(&self) -> f32 {
        self.font_size
    }
}

/// A merged logical paragraph.
#[derive(Debug, Clone, PartialEq)]
pub struct Paragraph {
    pub text: String,
    pub indent: bool,
    /// Top Y coordinate of the paragraph's first line (top-down points).
    pub y: f32,
}

/// Extracted content of a single vector page.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TextPage {
    pub page_index: usize,
    pub width: f32,
    pub height: f32,
    pub chars: Vec<TextChar>,
    pub images: Vec<PageImage>,
}

/// Remove digits and normalize whitespace so `第 12 页` and `第 13 页`
/// collapse into the same header/footer template `第 # 页`.
pub fn normalize_header_footer_text(text: &str) -> String {
    let normalized: String = text
        .chars()
        .map(|c| if c.is_ascii_digit() || ('０'..='９').contains(&c) { '#' } else { c })
        .collect();
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Header/footer templates detected from sampled pages.
#[derive(Debug, Clone, Default)]
pub struct HeaderFooterTemplates {
    templates: HashSet<String>,
    sampled_pages: usize,
}

impl HeaderFooterTemplates {
    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }

    pub fn templates(&self) -> &HashSet<String> {
        &self.templates
    }

    pub fn sampled_pages(&self) -> usize {
        self.sampled_pages
    }

    /// Check whether a line lies in the top/bottom 8% margin and matches a
    /// repeated template.
    pub fn is_header_footer(&self, line: &TextLine, page_height: f32) -> bool {
        if self.templates.is_empty() || page_height <= 0.0 {
            return false;
        }
        let in_margin = line.y0 <= page_height * 0.08 || line.y1 >= page_height * 0.92;
        if !in_margin {
            return false;
        }
        self.templates
            .contains(&normalize_header_footer_text(&line.text))
    }
}

/// Inspect the first `max_sample` (default 20) pages to find repeated header /
/// footer text. A template must appear in the margin of >= 40% of sampled pages.
pub fn detect_header_footer_templates(pages: &[&TextPage], max_sample: usize) -> HeaderFooterTemplates {
    let sample_pages = max_sample.max(1);
    let sampled: Vec<&TextPage> = pages.iter().take(sample_pages).copied().collect();
    // Repetition across pages is the signal; a single page has no repetition.
    if sampled.len() < 2 {
        return HeaderFooterTemplates::default();
    }
    // template -> set of page indices where it appears in the margin
    let mut occurrences: HashMap<String, HashSet<usize>> = HashMap::new();
    for (idx, page) in sampled.iter().enumerate() {
        let h = page.height;
        if h <= 0.0 {
            continue;
        }
        for line in cluster_lines(&page.chars) {
            let in_margin = line.y0 <= h * 0.08 || line.y1 >= h * 0.92;
            if !in_margin {
                continue;
            }
            let key = normalize_header_footer_text(&line.text);
            if key.is_empty() {
                continue;
            }
            occurrences.entry(key).or_default().insert(idx);
        }
    }
    let threshold = ((sampled.len() as f32) * 0.4).ceil() as usize;
    let templates = occurrences
        .into_iter()
        .filter(|(_, pages_with)| pages_with.len() >= threshold.max(1))
        .map(|(k, _)| k)
        .collect();
    HeaderFooterTemplates {
        templates,
        sampled_pages: sampled.len(),
    }
}

/// Normalized soft hyphen marker for line-end hyphenation glyphs.
pub const SOFT_HYPHEN: char = '\u{00AD}';

/// Whether a char is a real word-space glyph (C0 control codes such as
/// U+000B..U+000F are TeX ligature codes, not whitespace).
fn is_space_char(c: char) -> bool {
    c == ' ' || c == '\t' || c == '\u{00A0}' || (c.is_whitespace() && !c.is_control())
}

/// Cleaner for malformed PDF glyphs: line-end control hyphens, TeX/Type1
/// shifted ligature control codes, Unicode ligatures and private-use glyphs.
pub struct GlyphSanitizer;

impl GlyphSanitizer {
    /// Sanitize one non-whitespace glyph. `prev` / `next` are the immediately
    /// adjacent raw characters in the line and `at_line_end` marks the final
    /// visible glyph. Returns `None` when the glyph should be dropped.
    pub fn sanitize_char(
        c: char,
        prev: Option<char>,
        next: Option<char>,
        at_line_end: bool,
    ) -> Option<String> {
        // Line-end hyphen controls normalize to a soft hyphen so paragraph
        // stitching can rejoin the split word later.
        if matches!(c, '\u{0002}' | '\u{001F}' | '\u{00AD}') {
            return Some(SOFT_HYPHEN.to_string());
        }
        // TeX/Type1 shifted ligature control codes: only restore when sandwiched
        // between ASCII letters to avoid touching unrelated control codes.
        let ligature = match c {
            '\u{000B}' => Some("ff"),
            '\u{000C}' => Some("fi"),
            '\u{000D}' => Some("fl"),
            '\u{000E}' => Some("ffi"),
            '\u{000F}' => Some("ffl"),
            _ => None,
        };
        if let Some(rep) = ligature {
            let surrounded = prev.map(|p| p.is_ascii_alphabetic()).unwrap_or(false)
                && next.map(|n| n.is_ascii_alphabetic()).unwrap_or(false);
            return if surrounded {
                Some(rep.to_string())
            } else {
                None
            };
        }
        // Standard Unicode ligature presentation forms.
        let unicode_ligature = match c {
            '\u{FB00}' => Some("ff"),
            '\u{FB01}' => Some("fi"),
            '\u{FB02}' => Some("fl"),
            '\u{FB03}' => Some("ffi"),
            '\u{FB04}' => Some("ffl"),
            '\u{FB05}' => Some("ft"),
            '\u{FB06}' => Some("st"),
            // Common private-use ligature slots emitted by embedded TeX /
            // Type1 subset fonts.
            '\u{E000}' => Some("ff"),
            '\u{E001}' => Some("fi"),
            '\u{E002}' => Some("fl"),
            '\u{E003}' => Some("ffi"),
            '\u{E004}' => Some("ffl"),
            '\u{E005}' => Some("ft"),
            _ => None,
        };
        if let Some(rep) = unicode_ligature {
            let _ = at_line_end;
            return Some(rep.to_string());
        }
        // Drop remaining invisible controls and zero-width spaces / PUA noise.
        if c == '\u{200B}' || (c.is_control() && c != '\n' && c != '\t') || is_private_use(c) {
            return None;
        }
        Some(c.to_string())
    }

    /// Sanitize a multi-line text string (used by tests and text-only paths).
    pub fn sanitize_text(input: &str) -> String {
        let mut out = String::with_capacity(input.len());
        for (line_idx, line) in input.split('\n').enumerate() {
            if line_idx > 0 {
                out.push('\n');
            }
            let chars: Vec<char> = line.chars().collect();
            let last_visible = chars
                .iter()
                .rposition(|c| !is_space_char(*c));
            for (i, &c) in chars.iter().enumerate() {
                if c == '\t' {
                    out.push('\t');
                    continue;
                }
                if is_space_char(c) {
                    out.push(c);
                    continue;
                }
                let prev = i.checked_sub(1).and_then(|j| chars.get(j)).copied();
                let next = chars.get(i + 1).copied();
                let at_line_end = Some(i) == last_visible;
                if let Some(rep) = Self::sanitize_char(c, prev, next, at_line_end) {
                    out.push_str(&rep);
                }
            }
        }
        out
    }
}

fn is_private_use(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD)
}

/// Group characters into same-baseline rows by visual Y center with tolerance
/// `0.45 * min(char_height_a, char_height_b)` (sorted deterministically).
fn cluster_char_groups(chars: &[TextChar]) -> Vec<Vec<&TextChar>> {
    let mut filtered: Vec<&TextChar> = chars
        .iter()
        .filter(|c| !matches!(c.text, '\n' | '\r' | '\u{0000}'))
        .collect();
    // Keep spaces with valid width so explicit word spaces survive; a
    // degenerate zero-width space is recovered from character gaps later.
    filtered.retain(|c| !is_space_char(c.text) || c.width() > 0.0);

    // Sort by vertical center first for deterministic clustering.
    filtered.sort_by(|a, b| {
        a.center_y()
            .partial_cmp(&b.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal))
    });

    let mut groups: Vec<Vec<&TextChar>> = Vec::new();
    let mut group_center = 0.0f32;
    let mut last_height = 0.0f32;
    for ch in filtered {
        let ch_h = ch.height().max(1e-4);
        let cy = ch.center_y();
        if let Some(last) = groups.last_mut() {
            let tol = 0.45 * last_height.min(ch_h).max(1e-4);
            if (cy - group_center).abs() < tol {
                last.push(ch);
                let n = last.len() as f32;
                group_center += (cy - group_center) / n;
                last_height = ch_h;
                continue;
            }
        }
        groups.push(vec![ch]);
        group_center = cy;
        last_height = ch_h;
    }
    groups
}

struct GlyphEntry<'a> {
    text: String,
    ch: &'a TextChar,
    forced_space_before: bool,
}

fn make_text_line(mut group: Vec<&TextChar>) -> TextLine {
    group.sort_by(|a, b| {
        a.x0
            .partial_cmp(&b.x0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut entries: Vec<GlyphEntry> = Vec::new();
    let mut pending_space = false;
    let mut prev_x1 = f32::NEG_INFINITY;
    let mut max_fs = 0.0f32;
    let mut sum_fs = 0.0f32;
    let mut count = 0usize;
    let mut bold_count = 0usize;
    let mut mono_count = 0usize;
    let mut font_name = String::new();

    for (i, ch) in group.iter().enumerate() {
        if is_space_char(ch.text) {
            // Ligature glyphs in some PDFs produce an extra space whose bbox
            // overlaps the ligature glyph (`fi` + overlapping space). Drop
            // such phantom spaces, which would otherwise split words.
            if !entries.is_empty()
                && ch.width() > 0.0
                && ch.x0 < prev_x1
                && ch.x1 <= prev_x1 + 0.5
            {
                continue;
            }
            if !entries.is_empty() {
                pending_space = true;
            }
            continue;
        }
        let at_line_end = !group[i + 1..]
            .iter()
            .any(|n| !is_space_char(n.text) && n.text != '\u{200B}');
        let prev_char = i.checked_sub(1).and_then(|j| group.get(j)).map(|c| c.text);
        let next_char = group.get(i + 1).map(|c| c.text);
        let Some(text) = GlyphSanitizer::sanitize_char(ch.text, prev_char, next_char, at_line_end)
        else {
            continue;
        };
        entries.push(GlyphEntry {
            text,
            ch,
            forced_space_before: pending_space,
        });
        pending_space = false;
        prev_x1 = prev_x1.max(ch.x1);
        max_fs = max_fs.max(ch.font_size);
        sum_fs += ch.font_size;
        count += 1;
        if ch.is_bold {
            bold_count += 1;
        }
        if ch.is_monospace {
            mono_count += 1;
        }
        if font_name.is_empty() && !ch.font_name.is_empty() {
            font_name = ch.font_name.clone();
        }
    }

    let font_size = if count > 0 {
        sum_fs / count as f32
    } else {
        max_fs
    };
    let line_fs = if font_size > 0.0 {
        font_size
    } else {
        max_fs.max(1.0)
    };

    // Collect adjacent horizontal gaps (excluding heavily overlapping glyphs).
    let mut gaps: Vec<f32> = Vec::new();
    for pair in entries.windows(2) {
        let fs = pair[0].ch.font_size.max(pair[1].ch.font_size).max(1.0);
        let gap = pair[1].ch.x0 - pair[0].ch.x1;
        if gap >= -0.1 * fs {
            gaps.push(gap);
        }
    }
    let large_threshold = line_fs * 0.15;
    let has_large_gap = gaps.iter().any(|g| *g > large_threshold);
    let space_thresh = if has_large_gap {
        let small: Vec<f32> = gaps
            .iter()
            .copied()
            .filter(|g| *g > 0.0 && *g <= large_threshold)
            .collect();
        let med = median(small);
        (med * 1.6).clamp(0.18 * line_fs, 0.35 * line_fs)
    } else {
        0.18 * line_fs
    };

    let mut text = String::new();
    let mut last_char: Option<char> = None;
    let mut has_wide_gap = false;
    for (idx, entry) in entries.iter().enumerate() {
        let mut need_space = entry.forced_space_before;
        if idx > 0 {
            let prev = &entries[idx - 1];
            let fs = prev.ch.font_size.max(entry.ch.font_size).max(1.0);
            let gap = entry.ch.x0 - prev.ch.x1;
            if gap >= 1.8 * fs {
                has_wide_gap = true;
            }
            if !need_space && gap >= space_thresh {
                need_space = true;
            }
            // Fallback: comma/semicolon directly followed by an uppercase
            // ASCII letter (not a digit thousands separator) needs a space.
            if !need_space {
                if let Some(lc) = last_char {
                    if matches!(lc, ',' | ';') {
                        if let Some(fc) = entry.text.chars().next() {
                            if fc.is_ascii_uppercase() {
                                need_space = true;
                            }
                        }
                    }
                }
            }
        }
        if need_space && !text.is_empty() && !text.ends_with(' ') {
            text.push(' ');
        }
        text.push_str(&entry.text);
        if let Some(c) = entry.text.chars().last() {
            if c != SOFT_HYPHEN {
                last_char = Some(c);
            }
        }
    }

    let x0 = group.iter().map(|c| c.x0).fold(f32::INFINITY, f32::min);
    let x1 = group
        .iter()
        .map(|c| c.x1)
        .fold(f32::NEG_INFINITY, f32::max);
    let y0 = group.iter().map(|c| c.y0).fold(f32::INFINITY, f32::min);
    let y1 = group
        .iter()
        .map(|c| c.y1)
        .fold(f32::NEG_INFINITY, f32::max);
    let trimmed = text.trim().to_string();
    let char_count = trimmed
        .chars()
        .filter(|c| !c.is_whitespace())
        .count()
        .max(count);
    TextLine {
        text: trimmed,
        x0,
        x1,
        y0,
        y1,
        font_size: line_fs,
        char_count,
        is_bold: count > 0 && bold_count * 2 > count,
        is_monospace: count > 0 && mono_count * 2 > count,
        font_name,
        has_wide_gap,
    }
}

/// Cluster characters into physical lines by visual baseline, then synthesize
/// adaptive word spaces and sort characters within each line by X.
pub fn cluster_lines(chars: &[TextChar]) -> Vec<TextLine> {
    let groups = cluster_char_groups(chars);
    let mut lines: Vec<TextLine> = groups
        .into_iter()
        .map(make_text_line)
        .filter(|l| !l.text.is_empty())
        .collect();

    lines.sort_by(|a, b| {
        a.center_y()
            .partial_cmp(&b.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal))
    });
    lines
}

/// Cluster characters into layout fragments: same as [`cluster_lines`] but
/// splits each visual row at wide horizontal gaps (> 1.5 × font size) so
/// separate text columns become distinct `TextSpan`s instead of being glued
/// into one line across the gutter.
pub fn cluster_layout_fragments(chars: &[TextChar]) -> Vec<TextLine> {
    let groups = cluster_char_groups(chars);
    let mut lines: Vec<TextLine> = Vec::new();
    for mut group in groups {
        group.sort_by(|a, b| {
            a.x0
                .partial_cmp(&b.x0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        let max_fs = group
            .iter()
            .map(|c| c.font_size.max(1.0))
            .fold(0.0f32, f32::max);
        let gap_limit = max_fs * 1.5;
        let mut segment: Vec<&TextChar> = Vec::new();
        let mut seg_right = f32::NEG_INFINITY;
        for ch in group {
            if !segment.is_empty() && ch.x0 - seg_right > gap_limit {
                let line = make_text_line(std::mem::take(&mut segment));
                if !line.text.is_empty() {
                    lines.push(line);
                }
                seg_right = f32::NEG_INFINITY;
            }
            seg_right = seg_right.max(ch.x1);
            segment.push(ch);
        }
        if !segment.is_empty() {
            let line = make_text_line(segment);
            if !line.text.is_empty() {
                lines.push(line);
            }
        }
    }
    lines.sort_by(|a, b| {
        a.center_y()
            .partial_cmp(&b.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal))
    });
    lines
}

fn median(mut values: Vec<f32>) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = values.len();
    if n % 2 == 1 {
        values[n / 2]
    } else {
        (values[n / 2 - 1] + values[n / 2]) * 0.5
    }
}

/// Lower median: prefers the smaller side for even sample counts so a single
/// oversized paragraph gap does not distort the estimated normal line gap.
fn lower_median(mut values: Vec<f32>) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values[(values.len() - 1) / 2]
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

fn needs_space_between(last: char, first: char) -> bool {
    if is_cjk(last) || is_cjk(first) {
        return false;
    }
    // Punctuation should hug the preceding/following token rather than get a
    // spurious space (e.g. "%" + "discount" is a word boundary, but
    // "word" + "." is not).
    if matches!(first, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '%') {
        return false;
    }
    if matches!(last, '(' | '[' | '{' | '-' | '/') {
        return false;
    }
    true
}

fn ends_with_sentence_punct(s: &str) -> bool {
    s.chars()
        .rev()
        .find(|c| !c.is_whitespace())
        .map(|c| matches!(c, '。' | '”' | '！' | '？' | '.' | '!' | '?' | '；' | ';'))
        .unwrap_or(false)
}

/// Join two wrapped line fragments: direct concatenation for Chinese, a space
/// for ASCII word boundaries, and de-hyphenation for English line breaks.
pub fn join_wrapped_text(prev: &str, next: &str) -> String {
    let prev = prev.trim_end();
    let next = next.trim_start();
    if prev.is_empty() {
        return next.to_string();
    }
    if next.is_empty() {
        return prev.to_string();
    }
    let last = prev.chars().last().unwrap();
    let first = next.chars().next().unwrap();
    if last == '-' && prev.chars().rev().nth(1).map(|c| c.is_alphabetic()).unwrap_or(false) {
        let mut s = prev.to_string();
        s.pop();
        s.push_str(next);
        return s;
    }
    if needs_space_between(last, first) {
        format!("{prev} {next}")
    } else {
        format!("{prev}{next}")
    }
}

/// Merge physical lines into logical paragraphs.
///
/// Split rules:
/// * vertical line gap > 1.4 × normal (median) line gap;
/// * previous line ends with sentence punctuation AND next line has a
///   first-line indent (delta_x >= 1.5 × font_size).
pub fn merge_lines_to_paragraphs(lines: &[TextLine]) -> Vec<Paragraph> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<&TextLine> = lines.iter().collect();
    sorted.sort_by(|a, b| {
        a.center_y()
            .partial_cmp(&b.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
    });

    let body_left = sorted
        .iter()
        .map(|l| l.x0)
        .fold(f32::INFINITY, f32::min);

    // Normal line gap = median of consecutive center-to-center gaps.
    let mut gaps: Vec<f32> = Vec::new();
    for pair in sorted.windows(2) {
        let g = pair[1].center_y() - pair[0].center_y();
        if g > 0.0 {
            gaps.push(g);
        }
    }
    let font_sizes: Vec<f32> = sorted.iter().map(|l| l.font_size.max(1.0)).collect();
    let typical_font = median(font_sizes).max(1.0);
    // Cap the estimated normal gap near typical line leading so sparse pages
    // (e.g. one heading and one body line) still split correctly.
    let normal_gap = if gaps.is_empty() {
        typical_font * 1.2
    } else {
        lower_median(gaps).min(typical_font * 1.3)
    };

    let mut paragraphs: Vec<Paragraph> = Vec::new();
    let mut current = String::new();
    let mut current_indent = false;
    let mut current_y = 0.0f32;
    let mut prev_line: Option<&TextLine> = None;

    let flush = |paragraphs: &mut Vec<Paragraph>,
                 current: &mut String,
                 indent: bool,
                 y: f32| {
        let trimmed = current.trim();
        if !trimmed.is_empty() {
            paragraphs.push(Paragraph {
                text: trimmed.to_string(),
                indent,
                y,
            });
        }
        current.clear();
    };

    for line in sorted {
        match prev_line {
            None => {
                current = line.text.clone();
                current_indent = line.x0 - body_left >= 1.5 * line.font_size.max(1.0);
                current_y = line.y0;
            }
            Some(prev) => {
                let gap = line.center_y() - prev.center_y();
                let indent = line.x0 - body_left >= 1.5 * line.font_size.max(1.0);
                let large_gap = gap > normal_gap * 1.4;
                let punct_indent_split = ends_with_sentence_punct(&prev.text) && indent;
                if large_gap || punct_indent_split {
                    flush(&mut paragraphs, &mut current, current_indent, current_y);
                    current = line.text.clone();
                    current_indent = indent;
                    current_y = line.y0;
                } else {
                    let joined = join_wrapped_text(&current, &line.text);
                    current = joined;
                }
            }
        }
        prev_line = Some(line);
    }
    flush(&mut paragraphs, &mut current, current_indent, current_y);
    paragraphs
}

/// Compute the base body font size: character-count weighted mode of line
/// font sizes (rounded to 0.5pt buckets).
pub fn detect_base_font_size(lines: &[TextLine]) -> f32 {
    let mut buckets: HashMap<i32, usize> = HashMap::new();
    for line in lines {
        let key = (line.font_size * 2.0).round() as i32;
        *buckets.entry(key).or_default() += line.char_count.max(1);
    }
    buckets
        .into_iter()
        .max_by_key(|(_, count)| *count)
        .map(|(k, _)| k as f32 / 2.0)
        .unwrap_or(12.0)
}

/// Heading level for a line, or `None` if it is body text.
pub fn heading_level(line: &TextLine, base_size: f32) -> Option<u8> {
    if base_size <= 0.0 {
        return None;
    }
    let ratio = line.font_size / base_size;
    if ratio < 1.25 {
        return None;
    }
    Some(if ratio >= 1.6 {
        1
    } else if ratio >= 1.4 {
        2
    } else {
        3
    })
}

/// Font family names that imply a monospace font.
fn is_monospace_font_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("mono")
        || lower.contains("courier")
        || lower.contains("consolas")
        || lower.contains("menlo")
        || lower.contains("code")
        || lower.contains("fixed")
}

/// Infer bold weight from Pdfium's font weight value / name.
fn is_bold_font(name: &str, weight: Option<PdfFontWeight>) -> bool {
    let heavy = match weight {
        Some(PdfFontWeight::Weight600)
        | Some(PdfFontWeight::Weight700Bold)
        | Some(PdfFontWeight::Weight800)
        | Some(PdfFontWeight::Weight900) => true,
        Some(PdfFontWeight::Custom(w)) => w >= 600,
        _ => false,
    };
    if heavy {
        return true;
    }
    let lower = name.to_ascii_lowercase();
    lower.contains("bold")
        || lower.contains("black")
        || lower.contains("heavy")
        || lower.contains("semibold")
        || lower.contains("demibold")
}

/// Raw extraction result shared by the legacy `TextPage` and the new `PageIR`
/// adapter.
struct RawPage {
    width: f32,
    height: f32,
    chars: Vec<TextChar>,
    images: Vec<PageImage>,
    rule_lines: Vec<RuleLine>,
    fill_boxes: Vec<FillBox>,
}

/// Classify a normalized path bounding box into a vector rule line.
/// Horizontal: width >= 0.25 && height <= 0.006.
/// Vertical: height >= 0.20 && width <= 0.006.
pub fn classify_rule_line(bbox: NormRect) -> Option<LineOrientation> {
    let w = bbox.width();
    let h = bbox.height();
    if w >= 0.25 && h <= 0.006 {
        Some(LineOrientation::Horizontal)
    } else if h >= 0.20 && w <= 0.006 {
        Some(LineOrientation::Vertical)
    } else {
        None
    }
}

/// Shade/border boxes must span a meaningful area (0.02..=0.85) and contain
/// at least one text character inside their bounds.
pub fn is_fill_box_candidate(
    bbox: NormRect,
    has_border: bool,
    is_shaded: bool,
    chars: &[TextChar],
    page_w: f32,
    page_h: f32,
) -> bool {
    if !has_border && !is_shaded {
        return false;
    }
    let area = bbox.area();
    if !(0.02..=0.85).contains(&area) {
        return false;
    }
    chars.iter().any(|ch| {
        let p = NormRect::from_abs(
            ch.x0 + ch.width() * 0.5,
            ch.y0 + ch.height() * 0.5,
            ch.x0 + ch.width() * 0.5,
            ch.y0 + ch.height() * 0.5,
            page_w,
            page_h,
        );
        p.x0 >= bbox.x0 && p.x0 <= bbox.x1 && p.y0 >= bbox.y0 && p.y0 <= bbox.y1
    })
}

fn extract_raw_page(
    doc: &PdfDocument<'_>,
    page: &PdfPage,
    page_index: usize,
) -> Result<RawPage> {
    let page_w = page.width().value;
    let page_h = page.height().value;
    let mut chars = Vec::new();

    if let Ok(text) = page.text() {
        for ch in text.chars().iter() {
            let Some(c) = ch.unicode_char() else {
                continue;
            };
            if c == '\r' || c == '\n' || c == '\u{0000}' {
                continue;
            }
            // Keep raw control/ligature glyphs here; `GlyphSanitizer` maps
            // line-end hyphen controls, TeX ligatures and PUA glyphs during
            // line construction where neighbor context is available.
            let rect = match ch.loose_bounds() {
                Ok(r) => r,
                Err(_) => continue,
            };
            let font_size = ch.scaled_font_size().value;
            let font_name = ch.font_name();
            let x0 = rect.left().value;
            let x1 = rect.right().value;
            // PDF coordinates are bottom-up; convert to top-down.
            let y0 = page_h - rect.top().value;
            let y1 = page_h - rect.bottom().value;
            chars.push(TextChar {
                text: c,
                x0,
                y0,
                x1,
                y1,
                font_size: if font_size > 0.0 { font_size } else { 12.0 },
                is_bold: is_bold_font(&font_name, ch.font_weight()),
                is_monospace: ch.font_is_fixed_pitch() || is_monospace_font_name(&font_name),
                font_name,
            });
        }
    }

    let mut images = Vec::new();
    let mut raw_rule_lines: Vec<(NormRect, LineOrientation)> = Vec::new();
    let mut raw_fill_candidates: Vec<(NormRect, bool, bool)> = Vec::new();
    let page_area = (page_w * page_h).max(1.0);
    let objects = page.objects();
    let object_count = objects.len();
    for oi in 0..object_count {
        let Ok(obj) = objects.get(oi) else {
            continue;
        };
        if let Some(path) = obj.as_path_object() {
            if let Ok(bounds) = obj.bounds() {
                let left = bounds.left().value;
                let right = bounds.right().value;
                let top_pdf = bounds.top().value;
                let bottom_pdf = bounds.bottom().value;
                let bbox = NormRect::from_abs(
                    left,
                    page_h - top_pdf,
                    right,
                    page_h - bottom_pdf,
                    page_w,
                    page_h,
                );
                if let Some(orientation) = classify_rule_line(bbox) {
                    raw_rule_lines.push((bbox, orientation));
                }
                let has_border = path.is_stroked().unwrap_or(false);
                let filled = !matches!(
                    path.fill_mode(),
                    Ok(PdfPathFillMode::None) | Err(_)
                );
                let fill_color = obj.fill_color().ok();
                let is_shaded = filled
                    && fill_color
                        .map(|c| {
                            let lum = (c.red() as u32 + c.green() as u32 + c.blue() as u32) / 3;
                            lum > 120 && c.alpha() > 0
                        })
                        .unwrap_or(false);
                raw_fill_candidates.push((bbox, has_border, is_shaded));
            }
        }
        let Some(img) = obj.as_image_object() else {
            continue;
        };
        let quad = match img.bounds() {
            Ok(q) => q,
            Err(_) => continue,
        };
        let left = quad.left().value;
        let right = quad.right().value;
        let top_pdf = quad.top().value;
        let bottom_pdf = quad.bottom().value;
        let w = (right - left).abs();
        let h = (top_pdf - bottom_pdf).abs();
        if w <= 1.0 || h <= 1.0 {
            continue;
        }
        // Skip full-page background / scan images.
        if (w * h) / page_area > 0.70 {
            continue;
        }
        let dyn_img = match img.get_processed_image(doc) {
            Ok(i) => i,
            Err(_) => continue,
        };
        let data = match compress_image_for_epub(&dyn_img) {
            Ok(data) => data,
            Err(_) => continue,
        };
        let asset_id = format!("img-p{}-{}", page_index, images.len() + 1);
        images.push(PageImage {
            asset_id: asset_id.clone(),
            file_name: format!("{asset_id}.jpg"),
            media_type: "image/jpeg".to_string(),
            data,
            x: left,
            y: page_h - top_pdf,
            width: w,
            height: h,
        });
    }

    let rule_lines: Vec<RuleLine> = raw_rule_lines
        .into_iter()
        .map(|(bbox, orientation)| RuleLine { bbox, orientation })
        .collect();
    let fill_boxes: Vec<FillBox> = raw_fill_candidates
        .into_iter()
        .filter(|(bbox, border, shaded)| {
            is_fill_box_candidate(*bbox, *border, *shaded, &chars, page_w, page_h)
        })
        .map(|(bbox, has_border, is_shaded)| FillBox {
            bbox,
            has_border,
            is_shaded,
        })
        .collect();

    Ok(RawPage {
        width: page_w,
        height: page_h,
        chars,
        images,
        rule_lines,
        fill_boxes,
    })
}

/// Convert a live Pdfium page into a [`TextPage`] (chars + non-fullscreen
/// inline images compressed to JPEG for EPUB embedding).
pub fn extract_text_page(
    doc: &PdfDocument<'_>,
    page: &PdfPage,
    page_index: usize,
) -> Result<TextPage> {
    let raw = extract_raw_page(doc, page, page_index)?;
    Ok(TextPage {
        page_index,
        width: raw.width,
        height: raw.height,
        chars: raw.chars,
        images: raw.images,
    })
}

/// A page converted to the unified Layout IR, together with the extracted
/// image assets referenced by its `ImageRegion`s.
#[derive(Debug, Clone, Default)]
pub struct LayoutPage {
    pub ir: PageIR,
    pub images: Vec<PageImage>,
}

/// Convert a live Pdfium page into Layout IR (`PageIR` + image assets).
///
/// Text spans keep font size, bold/monospace flags, font name and their exact
/// normalized bounding boxes. Inline images become `ImageRegion` placeholders
/// whose `image_id` indexes into `LayoutPage::images`.
pub fn extract_layout_page(
    doc: &PdfDocument<'_>,
    page: &PdfPage,
    page_index: usize,
) -> Result<LayoutPage> {
    let raw = extract_raw_page(doc, page, page_index)?;
    let mut elements: Vec<RawElement> = Vec::new();
    for line in cluster_layout_fragments(&raw.chars) {
        let bbox = NormRect::from_abs(line.x0, line.y0, line.x1, line.y1, raw.width, raw.height);
        elements.push(RawElement::TextSpan(TextSpan {
            text: line.text,
            bbox,
            font_size: line.font_size,
            is_bold: line.is_bold,
            is_monospace: line.is_monospace,
            font_name: line.font_name,
            source: ExtractSource::Vector,
        }));
    }
    for img in &raw.images {
        let bbox = NormRect::from_abs(
            img.x,
            img.y,
            img.x + img.width,
            img.y + img.height,
            raw.width,
            raw.height,
        );
        elements.push(RawElement::ImageRegion(ImageRegion {
            bbox,
            image_id: img.asset_id.clone(),
        }));
    }
    Ok(LayoutPage {
        ir: PageIR {
            page_index,
            width_pt: raw.width,
            height_pt: raw.height,
            elements,
            rule_lines: raw.rule_lines,
            fill_boxes: raw.fill_boxes,
        },
        images: raw.images,
    })
}

/// Maximum nesting depth of native PDF bookmarks kept in the document IR.
pub const MAX_BOOKMARK_DEPTH: u8 = 4;

fn collect_bookmark_tree(
    bookmark: &PdfBookmark,
    level: u8,
    page_count: usize,
    out: &mut Vec<BookmarkEntry>,
) {
    if level > MAX_BOOKMARK_DEPTH {
        return;
    }
    let title = bookmark.title().unwrap_or_default();
    let title = title.trim().to_string();
    let page_index = bookmark
        .destination()
        .and_then(|d| d.page_index().ok())
        .map(|i| i.max(0) as usize);
    if let (false, Some(page_index)) = (title.is_empty(), page_index) {
        if page_index < page_count {
            out.push(BookmarkEntry {
                title,
                level,
                page_index,
            });
        }
    }
    if level < MAX_BOOKMARK_DEPTH {
        for child in bookmark.iter_direct_children() {
            collect_bookmark_tree(&child, level + 1, page_count, out);
        }
    }
}

/// Extract the native PDF outline tree as a flattened, level-accurate list.
///
/// Recursion is limited to [`MAX_BOOKMARK_DEPTH`] levels; empty titles and
/// bookmarks targeting out-of-range pages are dropped. The result is stored on
/// [`layout_ir::DocumentAST::bookmarks`] (and therefore serialized by
/// `--dump-layout-ir`).
pub fn extract_bookmarks(doc: &PdfDocument<'_>, page_count: usize) -> Vec<BookmarkEntry> {
    let mut out = Vec::new();
    let Some(root) = doc.bookmarks().root() else {
        return out;
    };
    for bookmark in root.iter_siblings() {
        collect_bookmark_tree(&bookmark, 1, page_count, &mut out);
    }
    out
}

/// Serialize any Layout IR structure to pretty JSON (used by
/// `--dump-layout-ir`).
pub fn layout_ir_to_json<T: Serialize>(value: &T) -> Result<String> {
    serde_json::to_string_pretty(value)
        .map_err(|e| PipelineError::Epub(format!("导出 Layout IR JSON 失败: {e}")))
}

/// Build semantic chapters from vector pages (T05 + T06 combined pipeline).
///
/// Steps:
/// 1. Detect repeated header/footer templates from the first 20 pages.
/// 2. Cluster chars into lines and drop header/footer lines.
/// 3. Compute body base font size and split headings (>= 1.25× base).
/// 4. Merge remaining lines into paragraphs, inserting page images by Y order.
pub fn extract_chapters(pages: &[TextPage], fallback_title: &str) -> Vec<Chapter> {
    let page_refs: Vec<&TextPage> = pages.iter().collect();
    let hf = detect_header_footer_templates(&page_refs, 20);

    // First pass: lines per page with headers/footers removed.
    let mut page_lines: Vec<Vec<TextLine>> = Vec::with_capacity(pages.len());
    let mut all_lines: Vec<TextLine> = Vec::new();
    for page in pages {
        let lines: Vec<TextLine> = cluster_lines(&page.chars)
            .into_iter()
            .filter(|l| !hf.is_header_footer(l, page.height))
            .collect();
        all_lines.extend(lines.iter().cloned());
        page_lines.push(lines);
    }
    let base_size = detect_base_font_size(&all_lines);

    let mut chapters: Vec<Chapter> = Vec::new();
    let fallback = if fallback_title.trim().is_empty() {
        "正文"
    } else {
        fallback_title.trim()
    };

    for (page_idx, page) in pages.iter().enumerate() {
        let lines = &page_lines[page_idx];
        // Split lines into runs of body text and headings while keeping Y.
        // Each item carries its top Y for interleaving with images.
        enum Item {
            Paragraph(Paragraph, f32),
            Heading(u8, String, f32),
            /// Index into `page.images`.
            Image(usize),
        }
        let mut items: Vec<Item> = Vec::new();
        let mut body_run: Vec<TextLine> = Vec::new();

        let flush_run = |run: &mut Vec<TextLine>, items: &mut Vec<Item>| {
            if run.is_empty() {
                return;
            }
            for p in merge_lines_to_paragraphs(run) {
                let y = p.y;
                items.push(Item::Paragraph(p, y));
            }
            run.clear();
        };

        for line in lines {
            if let Some(level) = heading_level(line, base_size) {
                flush_run(&mut body_run, &mut items);
                items.push(Item::Heading(level, line.text.clone(), line.y0));
            } else {
                body_run.push(line.clone());
            }
        }
        flush_run(&mut body_run, &mut items);

        for (img_idx, img) in page.images.iter().enumerate() {
            let in_page = img.y >= -1.0 && img.y <= page.height + 1.0;
            if in_page {
                items.push(Item::Image(img_idx));
            }
        }

        items.sort_by(|a, b| {
            let ya = match a {
                Item::Paragraph(_, y) => *y,
                Item::Heading(_, _, y) => *y,
                Item::Image(idx) => page.images[*idx].y,
            };
            let yb = match b {
                Item::Paragraph(_, y) => *y,
                Item::Heading(_, _, y) => *y,
                Item::Image(idx) => page.images[*idx].y,
            };
            ya.partial_cmp(&yb).unwrap_or(std::cmp::Ordering::Equal)
        });

        for item in items {
            match item {
                Item::Heading(level, text, _) => {
                    chapters.push(Chapter {
                        title: text.clone(),
                        level,
                        blocks: vec![ContentBlock::Heading { level, text }],
                    });
                }
                Item::Paragraph(p, _) => {
                    if chapters.is_empty() {
                        chapters.push(Chapter {
                            title: fallback.to_string(),
                            level: 1,
                            blocks: Vec::new(),
                        });
                    }
                    let chapter = chapters.last_mut().unwrap();
                    chapter.blocks.push(ContentBlock::Paragraph {
                        text: p.text,
                        indent: p.indent,
                    });
                }
                Item::Image(idx) => {
                    if chapters.is_empty() {
                        chapters.push(Chapter {
                            title: fallback.to_string(),
                            level: 1,
                            blocks: Vec::new(),
                        });
                    }
                    let chapter = chapters.last_mut().unwrap();
                    chapter.blocks.push(ContentBlock::Image {
                        asset_id: page.images[idx].asset_id.clone(),
                        caption: None,
                    });
                }
            }
        }
    }

    if chapters.is_empty() {
        chapters.push(Chapter {
            title: fallback.to_string(),
            level: 1,
            blocks: Vec::new(),
        });
    }
    chapters
}

/// Collect all image assets from extracted pages (deduplicated by asset id).
pub fn collect_assets(pages: &[TextPage]) -> Vec<ImageAsset> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for page in pages {
        for img in &page.images {
            if seen.insert(img.asset_id.clone()) {
                out.push(ImageAsset {
                    id: img.asset_id.clone(),
                    file_name: img.file_name.clone(),
                    data: img.data.clone(),
                    media_type: img.media_type.clone(),
                });
            }
        }
    }
    out
}

/// Extract vector pages from a document (helper used by the pipeline).
pub fn extract_document_pages(
    doc: &PdfDocument<'_>,
    page_count: usize,
) -> Result<Vec<TextPage>> {
    let mut pages = Vec::with_capacity(page_count);
    for i in 0..page_count {
        let page = doc
            .pages()
            .get(i as i32)
            .map_err(|e| PipelineError::PdfOpen(format!("读取第 {} 页失败: {e}", i + 1)))?;
        pages.push(extract_text_page(doc, &page, i)?);
    }
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build synthetic chars for a line of text starting at (x, y).
    fn line_chars(text: &str, x: f32, y: f32, font_size: f32) -> Vec<TextChar> {
        let mut out = Vec::new();
        let mut cx = x;
        for ch in text.chars() {
            let w = if ch.is_ascii() { font_size * 0.5 } else { font_size };
            out.push(TextChar {
                text: ch,
                x0: cx,
                y0: y,
                x1: cx + w,
                y1: y + font_size,
                font_size,
                is_bold: false,
                is_monospace: false,
                font_name: String::new(),
            });
            cx += w;
        }
        out
    }

    fn make_page(width: f32, height: f32, lines: &[(&str, f32, f32, f32)]) -> TextPage {
        let mut chars = Vec::new();
        for (text, x, y, fs) in lines {
            chars.extend(line_chars(text, *x, *y, *fs));
        }
        TextPage {
            page_index: 0,
            width,
            height,
            chars,
            images: Vec::new(),
        }
    }

    #[test]
    fn cluster_lines_preserves_bold_and_monospace_metadata() {
        let mut chars = line_chars("code();", 40.0, 100.0, 10.0);
        for c in &mut chars {
            c.is_monospace = true;
            c.font_name = "Courier New".into();
        }
        let mut heading = line_chars("Chapter 1", 40.0, 50.0, 24.0);
        for c in &mut heading {
            c.is_bold = true;
            c.font_name = "Arial Bold".into();
        }
        chars.extend(heading);
        let lines = cluster_lines(&chars);
        assert_eq!(lines.len(), 2);
        let code = lines.iter().find(|l| l.text == "code();").unwrap();
        assert!(code.is_monospace);
        assert_eq!(code.font_name, "Courier New");
        let head = lines.iter().find(|l| l.text == "Chapter 1").unwrap();
        assert!(head.is_bold);
        assert_eq!(head.font_name, "Arial Bold");
        // NormRect conversion keeps the exact bbox normalized.
        let bbox = NormRect::from_abs(head.x0, head.y0, head.x1, head.y1, 600.0, 800.0);
        assert!((bbox.x0 - head.x0 / 600.0).abs() < 1e-5);
        assert!((bbox.y1 - head.y1 / 800.0).abs() < 1e-5);
        let span = TextSpan {
            text: head.text.clone(),
            bbox,
            font_size: head.font_size,
            is_bold: head.is_bold,
            is_monospace: head.is_monospace,
            font_name: head.font_name.clone(),
            source: ExtractSource::Vector,
        };
        let json = layout_ir_to_json(&span).unwrap();
        assert!(json.contains("\"is_bold\": true"));
        assert!(json.contains("\"font_name\": \"Arial Bold\""));
        assert!(json.contains("\"font_size\""));
        assert!(json.contains("\"x0\""));
    }

    #[test]
    fn merged_wrapped_chinese_lines_form_one_paragraph() {
        let page = make_page(
            600.0,
            800.0,
            &[
                ("这是一个被PDF强行折断的", 50.0, 100.0, 12.0),
                ("中文句子应该无缝合并。", 50.0, 120.0, 12.0),
            ],
        );
        let lines = cluster_lines(&page.chars);
        assert_eq!(lines.len(), 2);
        let paras = merge_lines_to_paragraphs(&lines);
        assert_eq!(paras.len(), 1, "{paras:?}");
        assert_eq!(paras[0].text, "这是一个被PDF强行折断的中文句子应该无缝合并。");
    }

    #[test]
    fn english_wrapped_lines_get_space_and_dehyphenate() {
        let a = join_wrapped_text("This is a long", "sentence.");
        assert_eq!(a, "This is a long sentence.");
        let b = join_wrapped_text("inter-", "national");
        assert_eq!(b, "international");
        let c = join_wrapped_text("receive a 15%", "discount on these titles");
        assert_eq!(c, "receive a 15% discount on these titles");
        let d = join_wrapped_text("中文句子", "继续没有空格。");
        assert_eq!(d, "中文句子继续没有空格。");
    }

    #[test]
    fn missing_space_glyphs_between_italic_words_are_recovered() {
        // Some embedded italic subsets emit no space glyph; the visual gap
        // between words must still produce a single space, not glue the words.
        let mut chars = Vec::new();
        let mut x = 100.0f32;
        for word in ["former", "Director,", "Software", "Quality", "Institute"] {
            for ch in word.chars() {
                let w = if ch.is_ascii() { 4.0 } else { 8.0 };
                chars.push(TextChar {
                    text: ch,
                    x0: x,
                    y0: 200.0,
                    x1: x + w,
                    y1: 208.0,
                    font_size: 8.0,
                    is_bold: false,
                    is_monospace: false,
                    font_name: "TimesTen-Italic".into(),
                });
                x += w;
            }
            x += 2.5; // word space without a space glyph
        }
        let lines = cluster_lines(&chars);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "former Director, Software Quality Institute");
    }

    #[test]
    fn centered_single_column_page_keeps_line_order() {
        // Narrow centered lines on both sides of the page midpoint must not be
        // mistaken for two columns when a full-width paragraph crosses them.
        let page = make_page(
            600.0,
            800.0,
            &[
                ("Press Operating Committee", 180.0, 80.0, 11.0),
                ("Chair", 280.0, 110.0, 10.0),
                ("Linda Shafer", 250.0, 130.0, 8.0),
                ("James Conrad, Associate Professor UNC Charlotte", 150.0, 170.0, 8.0),
                ("IEEE Computer Society Publications", 140.0, 220.0, 11.0),
                ("The world-renowned IEEE Computer Society publishes, promotes, and distributes a wide variety of", 70.0, 250.0, 8.0),
                ("authoritative computer science and engineering texts. These books are available from most retail", 70.0, 265.0, 8.0),
            ],
        );
        let lines = cluster_lines(&page.chars);
        let text: Vec<char> = lines.iter().map(|l| l.text.chars().next().unwrap()).collect();
        assert_eq!(text.first(), Some(&'P'));
        assert_eq!(lines.last().unwrap().text, "authoritative computer science and engineering texts. These books are available from most retail");
    }

    #[test]
    fn large_gap_splits_paragraph() {
        let page = make_page(
            600.0,
            800.0,
            &[
                ("第一段第一行。", 50.0, 100.0, 12.0),
                ("第一段第二行。", 50.0, 120.0, 12.0),
                ("第二段内容，间距明显更大。", 50.0, 160.0, 12.0),
            ],
        );
        let lines = cluster_lines(&page.chars);
        let paras = merge_lines_to_paragraphs(&lines);
        assert_eq!(paras.len(), 2, "{paras:?}");
        assert_eq!(paras[0].text, "第一段第一行。第一段第二行。");
        assert_eq!(paras[1].text, "第二段内容，间距明显更大。");
    }

    #[test]
    fn sentence_punct_plus_indent_splits_paragraph() {
        let page = make_page(
            600.0,
            800.0,
            &[
                ("第一段结束。", 50.0, 100.0, 12.0),
                ("缩进的新段落开始。", 74.0, 120.0, 12.0),
            ],
        );
        let lines = cluster_lines(&page.chars);
        let paras = merge_lines_to_paragraphs(&lines);
        assert_eq!(paras.len(), 2, "{paras:?}");
        assert!(paras[1].indent);
    }

    #[test]
    fn headers_and_footers_are_detected_and_removed() {
        let mut pages = Vec::new();
        for i in 0..5 {
            let page = make_page(
                600.0,
                800.0,
                &[
                    ("我的书名", 250.0, 20.0, 10.0),
                    ("正文内容各不相同的一段文字。", 50.0, 200.0, 12.0),
                    (&format!("第 {} 页", i + 1), 280.0, 760.0, 10.0),
                ],
            );
            pages.push(page);
        }
        let page_refs: Vec<&TextPage> = pages.iter().collect();
        let hf = detect_header_footer_templates(&page_refs, 20);
        assert!(hf.templates().contains(&normalize_header_footer_text("我的书名")));
        assert!(hf.templates().contains(&normalize_header_footer_text("第 1 页")));

        let chapters = extract_chapters(&pages, "测试书");
        assert_eq!(chapters.len(), 1);
        // Only body paragraphs remain, no header / footer text.
        let texts: Vec<String> = chapters
            .iter()
            .flat_map(|c| c.blocks.iter())
            .filter_map(|b| match b {
                ContentBlock::Paragraph { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().all(|t| !t.contains("我的书名") && !t.contains("页")));
        assert!(texts.iter().all(|t| t.contains("正文内容")));
    }

    #[test]
    fn headings_split_chapters_with_levels() {
        let mut page = make_page(
            600.0,
            800.0,
            &[
                ("第一章 总览", 50.0, 50.0, 24.0),
                ("这是第一章的正文内容，字号为基准大小。", 50.0, 100.0, 12.0),
                ("1.1 小节标题", 50.0, 150.0, 17.0),
                ("小节正文内容，同样使用基准字号。", 50.0, 190.0, 12.0),
            ],
        );
        page.page_index = 0;
        let chapters = extract_chapters(&[page], "书名");
        assert_eq!(chapters.len(), 2, "{chapters:#?}");
        assert_eq!(chapters[0].title, "第一章 总览");
        assert_eq!(chapters[0].level, 1);
        assert_eq!(chapters[1].title, "1.1 小节标题");
        assert_eq!(chapters[1].level, 2); // 17/12 = 1.42 -> level 2

        // Verify blocks: heading + paragraph in each chapter.
        assert!(matches!(chapters[0].blocks[0], ContentBlock::Heading { level: 1, .. }));
        assert!(matches!(chapters[0].blocks[1], ContentBlock::Paragraph { .. }));
    }

    #[test]
    fn images_are_inserted_between_paragraphs_by_y() {
        let mut page = make_page(
            600.0,
            800.0,
            &[
                ("图片上方的正文段落。", 50.0, 100.0, 12.0),
                ("图片下方的正文段落。", 50.0, 300.0, 12.0),
            ],
        );
        page.images.push(PageImage {
            asset_id: "img-p0-1".into(),
            file_name: "img-p0-1.png".into(),
            media_type: "image/png".into(),
            data: vec![1, 2, 3],
            x: 100.0,
            y: 150.0,
            width: 200.0,
            height: 100.0,
        });
        let chapters = extract_chapters(&[page.clone()], "书名");
        let blocks = &chapters[0].blocks;
        assert_eq!(blocks.len(), 3, "{blocks:#?}");
        assert!(matches!(blocks[0], ContentBlock::Paragraph { .. }));
        assert!(matches!(blocks[1], ContentBlock::Image { ref asset_id, .. } if asset_id == "img-p0-1"));
        assert!(matches!(blocks[2], ContentBlock::Paragraph { .. }));

        let assets = collect_assets(&[page]);
        assert_eq!(assets.len(), 1);
        assert_eq!(assets[0].data, vec![1, 2, 3]);
    }

    fn glyph_run(text: &str, x: f32, y: f32, fs: f32, word_gap: f32) -> Vec<TextChar> {
        let mut out = Vec::new();
        let mut cx = x;
        for word in text.split(' ') {
            for c in word.chars() {
                let w = fs * 0.5;
                out.push(TextChar {
                    text: c,
                    x0: cx,
                    y0: y,
                    x1: cx + w,
                    y1: y + fs,
                    font_size: fs,
                    is_bold: false,
                    is_monospace: false,
                    font_name: String::new(),
                });
                cx += w;
            }
            cx += word_gap;
        }
        out
    }

    #[test]
    fn adaptive_spacing_restores_missing_word_spaces_and_collapses_wide_gaps() {
        // No space glyphs at all; word boundaries are encoded only by gaps.
        let mut chars = glyph_run("Conrad,Associate Professor of Computer Science", 50.0, 100.0, 10.0, 2.6);
        // Simulate a justified line with one very wide gap (> 1.8 * font size).
        let mut second = glyph_run("Wide Gap", 50.0, 130.0, 10.0, 22.0);
        chars.append(&mut second);
        let lines = cluster_lines(&chars);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(
            lines[0].text,
            "Conrad, Associate Professor of Computer Science"
        );
        assert!(!lines[0].text.contains("  "));
        assert!(!lines[0].has_wide_gap);
        assert_eq!(lines[1].text, "Wide Gap");
        assert!(lines[1].has_wide_gap);
        assert!(!lines[1].text.contains("  "));
    }

    #[test]
    fn glyph_sanitizer_restores_line_end_hyphen_controls_and_ligatures() {
        // U+0002 / U+001F at line end become soft hyphens.
        assert_eq!(
            GlyphSanitizer::sanitize_text("hyphen\u{0002}"),
            format!("hyphen{SOFT_HYPHEN}")
        );
        assert_eq!(
            GlyphSanitizer::sanitize_text("hyphen\u{001F}"),
            format!("hyphen{SOFT_HYPHEN}")
        );
        // TeX/Type1 shifted ligature codes sandwiched between ASCII letters.
        assert_eq!(
            GlyphSanitizer::sanitize_text("o\u{000B}ice"),
            "office"
        );
        assert_eq!(GlyphSanitizer::sanitize_text("de\u{000C}ne"), "define");
        assert_eq!(GlyphSanitizer::sanitize_text("con\u{000D}ict"), "conflict");
        assert_eq!(GlyphSanitizer::sanitize_text("di\u{000E}cult"), "difficult");
        assert_eq!(GlyphSanitizer::sanitize_text("ba\u{000F}e"), "baffle");
        // Control code not surrounded by ASCII letters is dropped.
        assert_eq!(GlyphSanitizer::sanitize_text("a \u{000C} 1"), "a  1");
        // Unicode and private-use ligatures.
        assert_eq!(GlyphSanitizer::sanitize_text("e\u{FB03}cient"), "efficient");
        assert_eq!(GlyphSanitizer::sanitize_text("o\u{E000}ice"), "office");
        // Remaining invisible controls and zero-width spaces are removed.
        assert_eq!(
            GlyphSanitizer::sanitize_text("a\u{0001}b\u{200B}c\u{0007}d"),
            "abcd"
        );

        // End-to-end through char clustering: line-end U+0002 becomes a soft
        // hyphen and the sanitized text is clean.
        let chars = vec![
            TextChar {
                text: 's',
                x0: 10.0,
                y0: 20.0,
                x1: 15.0,
                y1: 30.0,
                font_size: 10.0,
                is_bold: false,
                is_monospace: false,
                font_name: String::new(),
            },
            TextChar {
                text: 'a',
                x0: 15.0,
                y0: 20.0,
                x1: 20.0,
                y1: 30.0,
                font_size: 10.0,
                is_bold: false,
                is_monospace: false,
                font_name: String::new(),
            },
            TextChar {
                text: '\u{0002}',
                x0: 20.0,
                y0: 20.0,
                x1: 23.0,
                y1: 30.0,
                font_size: 10.0,
                is_bold: false,
                is_monospace: false,
                font_name: String::new(),
            },
        ];
        let lines = cluster_lines(&chars);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, format!("sa{SOFT_HYPHEN}"));
        assert!(!lines[0].text.contains('\u{0002}'));
    }

    #[test]
    fn vector_rule_lines_and_fill_boxes_are_classified() {
        assert_eq!(
            classify_rule_line(NormRect::new(0.1, 0.1, 0.9, 0.103)),
            Some(LineOrientation::Horizontal)
        );
        assert_eq!(
            classify_rule_line(NormRect::new(0.5, 0.2, 0.503, 0.9)),
            Some(LineOrientation::Vertical)
        );
        assert_eq!(
            classify_rule_line(NormRect::new(0.1, 0.1, 0.9, 0.5)),
            None
        );

        let text_chars = glyph_run("Note", 100.0, 100.0, 10.0, 2.5);
        // Inside the box -> accepted. 600x800 => 0.1..0.9 x 0.05..0.25 = 0.16 area.
        let inside = NormRect::new(0.1, 0.05, 0.9, 0.25);
        assert!(is_fill_box_candidate(
            inside,
            true,
            true,
            &text_chars,
            600.0,
            800.0
        ));
        let outside = NormRect::new(0.6, 0.6, 0.9, 0.8);
        assert!(!is_fill_box_candidate(
            outside,
            true,
            true,
            &text_chars,
            600.0,
            800.0
        ));
        // Too small / no style rejected.
        assert!(!is_fill_box_candidate(
            NormRect::new(0.1, 0.1, 0.12, 0.12),
            true,
            true,
            &text_chars,
            600.0,
            800.0
        ));
        assert!(!is_fill_box_candidate(
            inside,
            false,
            false,
            &text_chars,
            600.0,
            800.0
        ));
    }
}
