//! Header / footer detection and filtering.

use std::collections::{HashMap, HashSet};

use crate::geom::NormRect;
use crate::ir::{PageIR, RawElement, TextSpan};

/// Top margin threshold: anything whose bottom edge is above this is a header
/// candidate.
pub const HEADER_MAX_Y: f32 = 0.08;
/// Bottom margin threshold: anything whose top edge is below this is a footer
/// candidate.
pub const FOOTER_MIN_Y: f32 = 0.92;
/// A repeated template must appear on at least this fraction of pages.
pub const REPEAT_FRACTION: f32 = 0.30;
/// Allowed vertical jitter (normalized) for repeated templates.
pub const Y_TOLERANCE: f32 = 0.015;

/// Whether a rect lies in the header or footer candidate margin.
pub fn in_margin(bbox: &NormRect) -> bool {
    bbox.y1 <= HEADER_MAX_Y || bbox.y0 >= FOOTER_MIN_Y
}

/// Normalize text for repetition comparison: digits (ASCII / full-width /
/// Chinese numerals) collapse to `#`, lowercase, whitespace collapsed.
pub fn normalize_footer_template(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c.is_ascii_digit() || ('０'..='９').contains(&c) {
            out.push('#');
        } else if c.is_whitespace() {
            out.push(' ');
        } else {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Normalize text for pure page-number detection.
///
/// Strips whitespace, decorative punctuation (`-`, `—`, `/`, `.`, `·`, ...)
/// and the markers `第`, `页`, `Page` / `P.`. Returns the remaining core.
pub fn strip_page_number_decoration(text: &str) -> String {
    let lower = text.to_lowercase();
    // Remove the word "page" and "p." markers.
    let mut without_page = lower.replace("page", "");
    let trimmed = without_page.trim_start().to_string();
    if let Some(rest) = trimmed.strip_prefix("p.") {
        without_page = rest.to_string();
    } else if let Some(rest) = trimmed.strip_prefix("p ") {
        without_page = rest.to_string();
    }
    let mut core = String::new();
    for c in without_page.chars() {
        if c.is_whitespace() {
            continue;
        }
        if matches!(
            c,
            '-' | '—' | '–' | '_' | '/' | '\\' | '.' | '·' | '•' | '、' | ',' | '，'
                | ':' | '：' | '(' | ')' | '（' | '）' | '[' | ']' | '【' | '】' | '第' | '页'
                | '|' | '~'
        ) {
            continue;
        }
        core.push(c);
    }
    core
}

fn is_roman_numeral(s: &str) -> bool {
    if s.is_empty() || s.len() > 15 {
        return false;
    }
    let s = s.to_ascii_lowercase();
    if !s.chars().all(|c| matches!(c, 'i' | 'v' | 'x' | 'l' | 'c' | 'd' | 'm')) {
        return false;
    }
    // Validate with the classic place-value grammar:
    // M{0,3} (CM|CD|D?C{0,3}) (XC|XL|L?X{0,3}) (IX|IV|V?I{0,3})
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let consume_repeat = |i: &mut usize, ch: u8, max: usize| {
        let mut n = 0usize;
        while *i < bytes.len() && bytes[*i] == ch && n < max {
            *i += 1;
            n += 1;
        }
    };
    consume_repeat(&mut i, b'm', 3);
    if s[i..].starts_with("cm") || s[i..].starts_with("cd") {
        i += 2;
    } else {
        if i < bytes.len() && bytes[i] == b'd' {
            i += 1;
        }
        consume_repeat(&mut i, b'c', 3);
    }
    if s[i..].starts_with("xc") || s[i..].starts_with("xl") {
        i += 2;
    } else {
        if i < bytes.len() && bytes[i] == b'l' {
            i += 1;
        }
        consume_repeat(&mut i, b'x', 3);
    }
    if s[i..].starts_with("ix") || s[i..].starts_with("iv") {
        i += 2;
    } else {
        if i < bytes.len() && bytes[i] == b'v' {
            i += 1;
        }
        consume_repeat(&mut i, b'i', 3);
    }
    i == s.len()
}

/// Whether the text (already known to be in a margin) is a page number in any
/// common format: `12`, `- 12 -`, `第 12 页`, `Page 12`, `12 / 300`, `xii`, ...
pub fn is_page_number(text: &str) -> bool {
    let core = strip_page_number_decoration(text);
    if core.is_empty() {
        return false;
    }
    if core.chars().all(|c| c.is_ascii_digit()) {
        // Avoid treating a huge numeric data token as a page number.
        return core.len() <= 6;
    }
    is_roman_numeral(&core)
}

/// Header/footer filter built from whole-book statistics.
#[derive(Debug, Clone, Default)]
pub struct HeaderFooterFilter {
    templates: HashSet<String>,
    sampled_pages: usize,
    /// Character-weighted dominant body font size (0 when unknown).
    body_font_size: f32,
}

impl HeaderFooterFilter {
    /// Analyze all candidate margin spans across the book.
    ///
    /// A normalized template (digits collapsed to `#`) is filtered when it
    /// appears in the margin of at least 30% of pages and its Y center stays
    /// within `0.015` of the median (at least 80% of its occurrences).
    pub fn detect(pages: &[PageIR]) -> Self {
        let total_pages = pages.len();
        // Character-weighted body font size mode (in 0.5pt buckets).
        let mut font_buckets: HashMap<i32, usize> = HashMap::new();
        for page in pages {
            for span in page.spans() {
                if in_margin(&span.bbox) || span.font_size <= 0.0 {
                    continue;
                }
                let key = (span.font_size * 2.0).round() as i32;
                *font_buckets.entry(key).or_default() += span.text.chars().count().max(1);
            }
        }
        let body_font_size = font_buckets
            .into_iter()
            .max_by_key(|(_, count)| *count)
            .map(|(k, _)| k as f32 / 2.0)
            .unwrap_or(0.0);
        if total_pages < 2 {
            return Self {
                templates: HashSet::new(),
                sampled_pages: total_pages,
                body_font_size,
            };
        }
        // template -> Vec<(page_idx, center_y)>
        let mut occurrences: HashMap<String, Vec<(usize, f32)>> = HashMap::new();
        for (page_idx, page) in pages.iter().enumerate() {
            let mut seen_on_page: HashSet<String> = HashSet::new();
            for span in page.spans() {
                if !in_margin(&span.bbox) {
                    continue;
                }
                let key = normalize_footer_template(&span.text);
                if key.is_empty() || !seen_on_page.insert(key.clone()) {
                    continue;
                }
                occurrences
                    .entry(key)
                    .or_default()
                    .push((page_idx, span.bbox.center_y()));
            }
        }
        let min_pages = ((total_pages as f32) * REPEAT_FRACTION).ceil() as usize;
        // A template must actually repeat: with 2–3 page documents the 30%
        // threshold rounds down to 1, which would wrongly drop unique margin
        // text (e.g. a cover/title line) that only occurred once.
        let min_pages = min_pages.max(2);
        let mut templates = HashSet::new();
        for (key, occ) in occurrences {
            let distinct_pages: HashSet<usize> = occ.iter().map(|(p, _)| *p).collect();
            if distinct_pages.len() < min_pages {
                continue;
            }
            let mut ys: Vec<f32> = occ.iter().map(|(_, y)| *y).collect();
            ys.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let median = ys[ys.len() / 2];
            let steady = ys
                .iter()
                .filter(|y| (**y - median).abs() < Y_TOLERANCE)
                .count();
            if (steady as f32) >= (ys.len() as f32) * 0.8 {
                templates.insert(key);
            }
        }
        Self {
            templates,
            sampled_pages: total_pages,
            body_font_size,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.templates.is_empty()
    }

    pub fn templates(&self) -> &HashSet<String> {
        &self.templates
    }

    pub fn sampled_pages(&self) -> usize {
        self.sampled_pages
    }

    /// Whether the given span should be removed.
    pub fn should_filter(&self, span: &TextSpan) -> bool {
        if !in_margin(&span.bbox) {
            return false;
        }
        if is_page_number(&span.text) {
            return true;
        }
        // Chapter-specific running headers often repeat only within a short
        // chapter, so global 30% frequency misses them. A small-font line in
        // the top header band (clearly smaller than body text) is a running
        // header, not body content or a margin note.
        if span.bbox.y1 <= HEADER_MAX_Y
            && self.body_font_size > 0.0
            && span.font_size > 0.0
            && span.font_size <= self.body_font_size * 0.88
        {
            return true;
        }
        self.templates
            .contains(&normalize_footer_template(&span.text))
    }

    /// Filter a page's text spans, retaining non-header/footer spans in their
    /// original order. Image regions are untouched.
    pub fn filter_page(&self, page: &PageIR) -> PageIR {
        let mut out = page.clone();
        out.elements.retain(|elem| match elem {
            RawElement::TextSpan(span) => !self.should_filter(span),
            RawElement::ImageRegion(_) => true,
        });
        out
    }

    /// Filter all pages.
    pub fn filter_book(&self, pages: &[PageIR]) -> Vec<PageIR> {
        pages.iter().map(|p| self.filter_page(p)).collect()
    }
}

/// Convenience: detect and filter in one call.
pub fn filter_headers_footers(pages: &[PageIR]) -> Vec<PageIR> {
    let filter = HeaderFooterFilter::detect(pages);
    filter.filter_book(pages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ir::{ExtractSource, PageIR, RawElement, TextSpan};

    fn span(text: &str, x0: f32, y0: f32, x1: f32, y1: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: NormRect::new(x0, y0, x1, y1),
            font_size: 10.0,
            is_bold: false,
            is_monospace: false,
            font_name: String::new(),
            source: ExtractSource::Vector,
        }
    }

    fn make_book(n: usize) -> Vec<PageIR> {
        let mut pages = Vec::new();
        for i in 0..n {
            let footer = match i % 4 {
                0 => format!("- {} -", i + 1),
                1 => format!("第 {} 页", i + 1),
                2 => format!("Page {}", i + 1),
                _ => format!("{} / {}", i + 1, n),
            };
            let mut elems = vec![
                // header book title in top margin
                RawElement::TextSpan(span("深入理解计算机系统", 0.25, 0.025, 0.75, 0.05)),
                // body first and last lines (just outside margins)
                RawElement::TextSpan(span(
                    &format!("第 {} 页的正文起始段落，内容各不相同。", i + 1),
                    0.1,
                    0.10,
                    0.9,
                    0.125,
                )),
                RawElement::TextSpan(span(
                    &format!("第 {} 页的正文结尾段落，不应被删除。", i + 1),
                    0.1,
                    0.88,
                    0.9,
                    0.905,
                )),
                // footer page number
                RawElement::TextSpan(span(&footer, 0.45, 0.95, 0.55, 0.97)),
            ];
            // A distinct body line in the middle.
            elems.push(RawElement::TextSpan(span(
                &format!("Middle content line {i}"),
                0.1,
                0.5,
                0.9,
                0.52,
            )));
            pages.push(PageIR {
                page_index: i,
                width_pt: 595.0,
                height_pt: 842.0,
                elements: elems,
                ..Default::default()
            });
        }
        pages
    }

    #[test]
    fn ten_page_header_footer_removal_is_complete_and_body_intact() {
        let pages = make_book(10);
        let filtered = filter_headers_footers(&pages);
        assert_eq!(filtered.len(), 10);
        let mut removed = 0usize;
        for (i, page) in filtered.iter().enumerate() {
            let texts: Vec<&str> = page.spans().map(|s| s.text.as_str()).collect();
            assert!(
                texts.iter().all(|t| !t.contains("深入理解计算机系统")),
                "page {i}: header leaked {texts:?}"
            );
            for t in &texts {
                assert!(
                    !is_page_number(t),
                    "page {i}: page number leaked: {t:?} in {texts:?}"
                );
            }
            assert!(texts.iter().any(|t| t.contains("正文起始段落")));
            assert!(texts.iter().any(|t| t.contains("正文结尾段落")));
            removed += 1;
        }
        assert_eq!(removed, 10);
        // Exact counts: 2 body lines + 1 middle line remain per page.
        for page in &filtered {
            assert_eq!(page.spans().count(), 3, "{:?}", page.spans().collect::<Vec<_>>());
        }
    }

    #[test]
    fn page_number_formats_are_recognized() {
        for s in [
            "12",
            "- 12 -",
            "— 12 —",
            "第 12 页",
            "第12页",
            "Page 12",
            "p. 12",
            "12 / 300",
            "· 3 ·",
            "xii",
            "xxviii",
            "xliv",
            "IV",
            "（8）",
        ] {
            assert!(is_page_number(s), "expected page number: {s:?}");
        }
        for s in [
            "Chapter 1",
            "第一章 总览",
            "1.1 小节标题",
            "2024 年报告",
            "",
        ] {
            assert!(!is_page_number(s), "not a page number: {s:?}");
        }
    }

    #[test]
    fn unique_margin_text_is_not_removed_when_not_repeated() {
        let pages = make_book(10);
        let filter = HeaderFooterFilter::detect(&pages);
        // A body sentence placed in a margin but unique to one page must stay.
        let unique = span("这是某页独有的边注文字", 0.1, 0.03, 0.5, 0.05);
        assert!(!filter.should_filter(&unique));
        // Repeated header is filtered.
        let header = span("深入理解计算机系统", 0.25, 0.025, 0.75, 0.05);
        assert!(filter.should_filter(&header));
        // Same template with slightly shifted Y within tolerance still matches
        // the normalized text; outside tolerance text unchanged anyway.
        let shifted = span("深入理解计算机系统", 0.25, 0.026, 0.75, 0.051);
        assert!(filter.should_filter(&shifted));
    }

    #[test]
    fn body_lines_in_middle_are_never_treated_as_margins() {
        let pages = make_book(10);
        let filter = HeaderFooterFilter::detect(&pages);
        let body = span("第 12 页", 0.1, 0.30, 0.3, 0.32);
        assert!(!in_margin(&body.bbox));
        assert!(!filter.should_filter(&body));
    }
}
