//! Recursive XY-cut column segmentation and reading-order sorting.

use serde::{Deserialize, Serialize};

use crate::geom::NormRect;
use crate::ir::{ExtractSource, PageIR, PhysicalLine, RawElement, TextSpan};

/// How aggressively layout analysis may split columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum LayoutMode {
    /// Automatic detection (default).
    #[default]
    Auto,
    /// Treat every page as single-column (no gutter splitting).
    Single,
    /// Allow two/multi-column gutter splitting (same algorithm as auto, but
    /// keeps trying column splits before horizontal splits when possible).
    Double,
    /// Bypass layout reconstruction (V1.0 compatible raw output).
    Raw,
}

/// Maximum share of a line's vertical span used for row grouping.
const LINE_Y_OVERLAP: f32 = 0.5;
/// Y gap must exceed this multiple of the line height to split horizontally.
const Y_SPLIT_FACTOR: f32 = 2.5;
/// Minimum gutter width (normalized page width) for a column split.
const MIN_GUTTER_WIDTH: f32 = 0.025;
/// Center region where the vertical gutter is searched.
const GUTTER_CENTER_MIN: f32 = 0.35;
const GUTTER_CENTER_MAX: f32 = 0.65;

/// Build physical lines from a page's text spans (group spans by Y overlap,
/// sort by X within a row, merge text fragments into one line).
pub fn build_physical_lines(spans: &[&TextSpan]) -> Vec<PhysicalLine> {
    if spans.is_empty() {
        return Vec::new();
    }
    // Sort by vertical center then x for deterministic grouping.
    let mut sorted: Vec<&TextSpan> = spans.to_vec();
    sorted.sort_by(|a, b| {
        a.bbox
            .center_y()
            .partial_cmp(&b.bbox.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.bbox
                    .x0
                    .partial_cmp(&b.bbox.x0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    let mut groups: Vec<Vec<&TextSpan>> = Vec::new();
    for span in sorted {
        let mut placed = false;
        if let Some(group) = groups.last_mut() {
            // Compare with the group's union rect.
            let mut union = group[0].bbox;
            for s in group.iter().skip(1) {
                union = union.union(&s.bbox);
            }
            if row_overlap(&union, &span.bbox) {
                group.push(span);
                placed = true;
            }
        }
        if !placed {
            groups.push(vec![span]);
        }
    }

    let mut lines: Vec<PhysicalLine> = Vec::new();
    for mut group in groups {
        group.sort_by(|a, b| {
            a.bbox
                .x0
                .partial_cmp(&b.bbox.x0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        // Split a visual row into horizontal clusters at wide gaps so two
        // columns on the same baseline stay separate until XY-cut decides.
        let mut clusters: Vec<Vec<&TextSpan>> = Vec::new();
        let mut cluster_right = f32::NEG_INFINITY;
        let mut cluster_height = 0.0f32;
        for span in group {
            let row_height = span.bbox.height().max(1e-4);
            if let Some(last) = clusters.last_mut() {
                let gap = span.bbox.x0 - cluster_right;
                let limit = cluster_height.min(row_height).max(1e-4) * 1.2;
                if gap <= limit {
                    last.push(span);
                    cluster_right = cluster_right.max(span.bbox.x1);
                    cluster_height = cluster_height.max(row_height);
                    continue;
                }
            }
            cluster_right = span.bbox.x1;
            cluster_height = row_height;
            clusters.push(vec![span]);
        }
        for group in clusters {
            if let Some(line) = make_line_from_spans(&group) {
                lines.push(line);
            }
        }
    }
    lines.sort_by(|a, b| {
        a.bbox
            .y0
            .partial_cmp(&b.bbox.y0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.bbox
                    .x0
                    .partial_cmp(&b.bbox.x0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    lines
}

fn make_line_from_spans(group: &[&TextSpan]) -> Option<PhysicalLine> {
    if group.is_empty() {
        return None;
    }
    let mut text = String::new();
    for span in group {
        let piece = span.text.trim();
        if piece.is_empty() {
            continue;
        }
        if text.is_empty() {
            text.push_str(piece);
        } else {
            text = join_fragments(&text, piece);
        }
    }
    if text.is_empty() {
        return None;
    }
    let mut bbox = group[0].bbox;
    let mut char_count = 0usize;
    let mut weighted_font = 0.0f32;
    let mut bold_chars = 0usize;
    let mut mono_chars = 0usize;
    let mut font_name = String::new();
    let mut source = group[0].source;
    for span in group {
        bbox = bbox.union(&span.bbox);
        let n = span.text.trim().chars().count().max(1);
        char_count += n;
        weighted_font += span.font_size * n as f32;
        if span.is_bold {
            bold_chars += n;
        }
        if span.is_monospace {
            mono_chars += n;
        }
        if font_name.is_empty() && !span.font_name.is_empty() {
            font_name = span.font_name.clone();
        }
        if span.source == ExtractSource::Ocr {
            source = ExtractSource::Ocr;
        }
    }
    Some(PhysicalLine {
        text: text.trim().to_string(),
        bbox,
        font_size: if char_count > 0 {
            weighted_font / char_count as f32
        } else {
            group[0].font_size
        },
        is_bold: char_count > 0 && bold_chars * 2 > char_count,
        is_monospace: char_count > 0 && mono_chars * 2 > char_count,
        font_name,
        source,
        char_count,
        column_id: 0,
        column_left: bbox.x0,
        column_right: bbox.x1,
    })
}

fn row_overlap(a: &NormRect, b: &NormRect) -> bool {
    let ah = a.height();
    let bh = b.height();
    let min_h = ah.min(bh);
    if min_h <= 0.0 {
        return false;
    }
    a.y_overlap(b) / min_h > LINE_Y_OVERLAP
}

fn is_cjk_char(c: char) -> bool {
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

fn join_fragments(prev: &str, next: &str) -> String {
    let last = prev.chars().last();
    let first = next.chars().next();
    match (last, first) {
        (Some(l), Some(f))
            if !is_cjk_char(l)
                && !is_cjk_char(f)
                && !matches!(f, ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '%')
                && !matches!(l, '(' | '[' | '{' | '-' | '/') =>
        {
            format!("{prev} {next}")
        }
        _ => format!("{prev}{next}"),
    }
}

/// Sort all text spans of a page into reading order and return physical lines
/// annotated with their column bounds/IDs.
pub fn sort_page_spans(spans: &[&TextSpan], page_width: f32, mode: LayoutMode) -> Vec<PhysicalLine> {
    let mut lines = build_physical_lines(spans);
    if lines.is_empty() {
        return lines;
    }
    let page_rect = NormRect::unit();
    match mode {
        LayoutMode::Single => {
            sort_single_column(&mut lines, page_rect);
            for line in &mut lines {
                line.column_id = 0;
            }
        }
        LayoutMode::Auto | LayoutMode::Double => {
            let mut next_col = 0usize;
            let mut out = Vec::with_capacity(lines.len());
            // Double mode still uses the same recursive algorithm; gutter split
            // is prioritized because horizontal large gaps are only taken when
            // no valid gutter exists inside the current region.
            xy_cut(&mut lines, page_rect, &mut next_col, &mut out, mode);
            lines = out;
        }
        LayoutMode::Raw => {
            // Keep incoming order (V1.0 raw mode is handled by the caller).
            sort_single_column(&mut lines, page_rect);
        }
    }
    let _ = page_width;
    lines
}

/// Convenience: extract spans from a `PageIR` and sort into physical lines.
pub fn sort_page(page: &PageIR, mode: LayoutMode) -> Vec<PhysicalLine> {
    let spans: Vec<&TextSpan> = page.spans().collect();
    sort_page_spans(&spans, page.width_pt, mode)
}

fn sort_single_column(lines: &mut Vec<PhysicalLine>, rect: NormRect) {
    lines.sort_by(|a, b| {
        a.bbox
            .center_y()
            .partial_cmp(&b.bbox.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.bbox
                    .x0
                    .partial_cmp(&b.bbox.x0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    merge_same_row_lines(lines);
    for line in lines.iter_mut() {
        line.column_left = rect.x0;
        line.column_right = rect.x1;
    }
}

/// Merge adjacent lines that sit on the same visual row (Y overlap > 50%)
/// into one physical line ordered left-to-right. Used inside a single column
/// leaf where no further split is possible.
fn merge_same_row_lines(lines: &mut Vec<PhysicalLine>) {
    if lines.len() < 2 {
        return;
    }
    lines.sort_by(|a, b| {
        a.bbox
            .center_y()
            .partial_cmp(&b.bbox.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.bbox
                    .x0
                    .partial_cmp(&b.bbox.x0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let mut out: Vec<PhysicalLine> = Vec::with_capacity(lines.len());
    for line in lines.drain(..) {
        if let Some(last) = out.last_mut() {
            if row_overlap(&last.bbox, &line.bbox) {
                let total = (last.char_count + line.char_count).max(1) as f32;
                last.text = join_fragments(&last.text, &line.text);
                last.bbox = last.bbox.union(&line.bbox);
                last.font_size = (last.font_size * last.char_count.max(1) as f32
                    + line.font_size * line.char_count.max(1) as f32)
                    / total;
                last.char_count += line.char_count;
                last.is_bold = last.is_bold && line.is_bold;
                last.is_monospace = last.is_monospace && line.is_monospace;
                if last.font_name.is_empty() {
                    last.font_name = line.font_name;
                }
                if line.source == ExtractSource::Ocr {
                    last.source = ExtractSource::Ocr;
                }
                continue;
            }
        }
        out.push(line);
    }
    *lines = out;
}

fn median_line_height(lines: &[PhysicalLine]) -> f32 {
    let mut hs: Vec<f32> = lines
        .iter()
        .map(|l| l.bbox.height())
        .filter(|h| *h > 0.0)
        .collect();
    if hs.is_empty() {
        return 0.02;
    }
    hs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    hs[hs.len() / 2]
}

fn xy_cut(
    lines: &mut Vec<PhysicalLine>,
    rect: NormRect,
    next_col: &mut usize,
    out: &mut Vec<PhysicalLine>,
    mode: LayoutMode,
) {
    if lines.is_empty() {
        return;
    }
    if lines.len() == 1 {
        finish_leaf(lines, rect, next_col, out);
        return;
    }

    let line_height = median_line_height(lines);

    // 1. Vertical gutter split in the center region (auto/double modes).
    if mode != LayoutMode::Single {
        if let Some(gutter_x) = find_vertical_gutter(lines, rect) {
            let mut left: Vec<PhysicalLine> = Vec::new();
            let mut right: Vec<PhysicalLine> = Vec::new();
            let mut spanners: Vec<PhysicalLine> = Vec::new();
            let eps = 1e-4;
            for l in lines.drain(..) {
                if l.bbox.x0 < gutter_x - eps && l.bbox.x1 > gutter_x + eps {
                    spanners.push(l);
                } else if l.bbox.center_x() < gutter_x {
                    left.push(l);
                } else {
                    right.push(l);
                }
            }
            if !left.is_empty() && !right.is_empty() {
                // Spanner lines (e.g. a centered title crossing the gutter)
                // must sit entirely above or below the column body; otherwise
                // the gutter guess is unreliable and we fall back.
                let col_top = left
                    .iter()
                    .chain(right.iter())
                    .map(|l| l.bbox.y0)
                    .fold(f32::INFINITY, f32::min);
                let col_bottom = left
                    .iter()
                    .chain(right.iter())
                    .map(|l| l.bbox.y1)
                    .fold(f32::NEG_INFINITY, f32::max);
                let mut top: Vec<PhysicalLine> = Vec::new();
                let mut bottom: Vec<PhysicalLine> = Vec::new();
                let mut spanners_ok = true;
                for s in &spanners {
                    if s.bbox.y1 <= col_top + 0.01 {
                        top.push(s.clone());
                    } else if s.bbox.y0 >= col_bottom - 0.01 {
                        bottom.push(s.clone());
                    } else {
                        spanners_ok = false;
                        break;
                    }
                }
                if spanners_ok {
                    let left_rect = rect_with_x(rect, rect.x0, gutter_x);
                    let right_rect = rect_with_x(rect, gutter_x, rect.x1);
                    if !top.is_empty() {
                        let top_rect = rect_with_y(rect, rect.y0, col_top.max(rect.y0));
                        xy_cut(&mut top, top_rect, next_col, out, mode);
                    }
                    xy_cut(&mut left, left_rect, next_col, out, mode);
                    xy_cut(&mut right, right_rect, next_col, out, mode);
                    if !bottom.is_empty() {
                        let bottom_rect =
                            rect_with_y(rect, col_bottom.min(rect.y1), rect.y1);
                        xy_cut(&mut bottom, bottom_rect, next_col, out, mode);
                    }
                    return;
                }
                // Fallback: restore every original line (including every
                // spanner) so no content is ever dropped on a bad gutter guess.
                left.extend(right);
                left.extend(spanners);
                *lines = left;
                lines.sort_by(|a, b| {
                    a.bbox
                        .y0
                        .partial_cmp(&b.bbox.y0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| {
                            a.bbox
                                .x0
                                .partial_cmp(&b.bbox.x0)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                });
            } else {
                // Fallback if classification failed: restore lines.
                left.extend(right);
                left.extend(spanners);
                *lines = left;
                lines.sort_by(|a, b| {
                    a.bbox
                        .y0
                        .partial_cmp(&b.bbox.y0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| {
                            a.bbox
                                .x0
                                .partial_cmp(&b.bbox.x0)
                                .unwrap_or(std::cmp::Ordering::Equal)
                        })
                });
            }
        }
    }

    // 2. Horizontal split at the largest Y gap > 2.5 * line height.
    if let Some(split_idx) = find_horizontal_gap(lines, line_height) {
        // Partition sorted lines into top/bottom.
        lines.sort_by(|a, b| {
            a.bbox
                .y0
                .partial_cmp(&b.bbox.y0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    a.bbox
                        .x0
                        .partial_cmp(&b.bbox.x0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        let mut bottom = lines.split_off(split_idx);
        let top = std::mem::take(lines);
        let mut top = top;
        let cut_y = top
            .iter()
            .map(|l| l.bbox.y1)
            .fold(f32::NEG_INFINITY, f32::max)
            .max(bottom.iter().map(|l| l.bbox.y0).fold(f32::INFINITY, f32::min));
        let top_rect = rect_with_y(rect, rect.y0, cut_y);
        let bottom_rect = rect_with_y(rect, cut_y, rect.y1);
        xy_cut(&mut top, top_rect, next_col, out, mode);
        xy_cut(&mut bottom, bottom_rect, next_col, out, mode);
        return;
    }

    finish_leaf(lines, rect, next_col, out);
}

fn finish_leaf(
    lines: &mut Vec<PhysicalLine>,
    rect: NormRect,
    next_col: &mut usize,
    out: &mut Vec<PhysicalLine>,
) {
    let col_id = *next_col;
    *next_col += 1;
    // Sort within the leaf and merge same-row fragments into physical lines.
    sort_single_column(lines, rect);
    // sort_single_column assigns per-line column ids; overwrite with the leaf id.
    let (min_x, max_x) = lines
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), l| {
            (lo.min(l.bbox.x0), hi.max(l.bbox.x1))
        });
    let left = if min_x.is_finite() { min_x } else { rect.x0 };
    let right = if max_x.is_finite() { max_x } else { rect.x1 };
    for l in lines.iter_mut() {
        l.column_id = col_id;
        l.column_left = left.min(l.bbox.x0);
        l.column_right = right.max(l.bbox.x1);
    }
    out.extend(lines.drain(..));
}

fn rect_with_x(rect: NormRect, x0: f32, x1: f32) -> NormRect {
    NormRect::new(x0.max(rect.x0), rect.y0, x1.min(rect.x1), rect.y1)
}

fn rect_with_y(rect: NormRect, y0: f32, y1: f32) -> NormRect {
    NormRect::new(rect.x0, y0.max(rect.y0), rect.x1, y1.min(rect.y1))
}

/// Find a vertical gutter in the center region: the widest x interval with
/// minimal line coverage (normally zero), at least `MIN_GUTTER_WIDTH` wide,
/// with non-spanning lines on both sides that overlap vertically.
///
/// Using minimum-coverage rather than strictly-zero coverage allows a
/// full-width/centered title crossing the gutter to be treated as a spanner
/// band instead of hiding the two-column structure underneath it.
fn find_vertical_gutter(lines: &[PhysicalLine], rect: NormRect) -> Option<f32> {
    let lo = rect.x0.max(GUTTER_CENTER_MIN);
    let hi = rect.x1.min(GUTTER_CENTER_MAX);
    if hi - lo < MIN_GUTTER_WIDTH || lines.is_empty() {
        return None;
    }
    const STEPS: usize = 120;
    let mut counts = vec![0usize; STEPS + 1];
    for l in lines {
        let a = l.bbox.x0.max(lo);
        let b = l.bbox.x1.min(hi);
        if b <= a {
            continue;
        }
        for (k, count) in counts.iter_mut().enumerate() {
            let x = lo + (hi - lo) * k as f32 / STEPS as f32;
            if x >= a && x <= b {
                *count += 1;
            }
        }
    }
    let min_count = *counts.iter().min()?;
    if min_count >= lines.len() {
        return None;
    }
    // Find the widest contiguous run at minimum coverage.
    let mut best: Option<(usize, usize)> = None;
    let mut k = 0usize;
    while k <= STEPS {
        if counts[k] == min_count {
            let start = k;
            while k <= STEPS && counts[k] == min_count {
                k += 1;
            }
            let end = k - 1;
            if best
                .map(|(s, e)| (end - start) > (e - s))
                .unwrap_or(true)
            {
                best = Some((start, end));
            }
        } else {
            k += 1;
        }
    }
    let (s, e) = best?;
    let gx = lo + (hi - lo) * (s as f32 + e as f32) * 0.5 / STEPS as f32;
    let eps = 1e-4;
    let left: Vec<&PhysicalLine> = lines
        .iter()
        .filter(|l| l.bbox.x1 <= gx + eps && l.bbox.center_x() < gx)
        .collect();
    let right: Vec<&PhysicalLine> = lines
        .iter()
        .filter(|l| l.bbox.x0 >= gx - eps && l.bbox.center_x() > gx)
        .collect();
    if left.is_empty() || right.is_empty() {
        return None;
    }
    // Non-spanning left/right lines must overlap vertically so a lone header
    // line separated by a margin gap is not mistaken for two columns.
    let left_y = left
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(t, b), l| {
            (t.min(l.bbox.y0), b.max(l.bbox.y1))
        });
    let right_y = right
        .iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(t, b), l| {
            (t.min(l.bbox.y0), b.max(l.bbox.y1))
        });
    let overlap = left_y.1.min(right_y.1) - left_y.0.max(right_y.0);
    let min_h = (left_y.1 - left_y.0)
        .min(right_y.1 - right_y.0)
        .max(1e-4);
    if overlap <= 0.0 || overlap / min_h < 0.2 {
        return None;
    }
    // For clean zero-coverage gaps, enforce the minimum gutter width.
    if min_count == 0 {
        let width = (hi - lo) * (e - s) as f32 / STEPS as f32;
        if width < MIN_GUTTER_WIDTH {
            return None;
        }
    }
    Some(gx)
}

/// Largest horizontal gap between stacked rows that exceeds
/// `Y_SPLIT_FACTOR * line_height`. Returns the split index in lines sorted by
/// `y0`.
fn find_horizontal_gap(lines: &[PhysicalLine], line_height: f32) -> Option<usize> {
    let mut sorted: Vec<&PhysicalLine> = lines.iter().collect();
    sorted.sort_by(|a, b| {
        a.bbox
            .y0
            .partial_cmp(&b.bbox.y0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                a.bbox
                    .x0
                    .partial_cmp(&b.bbox.x0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });
    let threshold = line_height.max(1e-4) * Y_SPLIT_FACTOR;
    let mut max_bottom = f32::NEG_INFINITY;
    let mut best_gap = 0.0f32;
    let mut best_idx: Option<usize> = None;
    for (i, line) in sorted.iter().enumerate() {
        if i > 0 {
            let gap = line.bbox.y0 - max_bottom;
            if gap > threshold && gap > best_gap {
                best_gap = gap;
                best_idx = Some(i);
            }
        }
        max_bottom = max_bottom.max(line.bbox.y1);
    }
    best_idx
}

/// Extract only the sorted text lines of a page (ignoring images), for tests
/// and quick previews.
pub fn page_text_lines(page: &PageIR, mode: LayoutMode) -> Vec<String> {
    sort_page(page, mode).into_iter().map(|l| l.text).collect()
}

/// Collect raw text spans from a page (helper for tests).
pub fn text_spans(page: &PageIR) -> Vec<&TextSpan> {
    page.elements
        .iter()
        .filter_map(|e| match e {
            RawElement::TextSpan(s) => Some(s),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::NormRect;
    use crate::ir::{ExtractSource, PageIR, RawElement, TextSpan};

    fn sp(text: &str, x0: f32, y0: f32, x1: f32, y1: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: NormRect::new(x0, y0, x1, y1),
            font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            font_name: String::new(),
            source: ExtractSource::Vector,
        }
    }

    fn page_with(spans: Vec<TextSpan>) -> PageIR {
        PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements: spans.into_iter().map(RawElement::TextSpan).collect(),
        }
    }

    #[test]
    fn two_column_page_reads_left_top_to_bottom_then_right() {
        let mut spans = Vec::new();
        // Interleave input order deliberately to simulate raw extraction order.
        for i in 0..5 {
            let y = 0.15 + i as f32 * 0.08;
            spans.push(sp(&format!("R{}", i + 1), 0.55, y, 0.92, y + 0.03));
        }
        for i in 0..5 {
            let y = 0.15 + i as f32 * 0.08;
            spans.push(sp(&format!("L{}", i + 1), 0.08, y, 0.46, y + 0.03));
        }
        let page = page_with(spans);
        let lines = page_text_lines(&page, LayoutMode::Auto);
        assert_eq!(
            lines,
            vec!["L1", "L2", "L3", "L4", "L5", "R1", "R2", "R3", "R4", "R5"]
        );
        // Lines on the left share a column id distinct from the right.
        let sorted = sort_page(&page, LayoutMode::Auto);
        assert_eq!(sorted[0].column_id, sorted[4].column_id);
        assert_ne!(sorted[0].column_id, sorted[5].column_id);
    }

    #[test]
    fn full_width_title_above_two_columns_is_read_in_order() {
        let mut spans = vec![sp("Full Width Title", 0.2, 0.06, 0.8, 0.10)];
        for i in 0..3 {
            let y = 0.20 + i as f32 * 0.07;
            spans.push(sp(&format!("L{}", i + 1), 0.08, y, 0.46, y + 0.03));
            spans.push(sp(&format!("R{}", i + 1), 0.55, y, 0.92, y + 0.03));
        }
        let lines = page_text_lines(&page_with(spans), LayoutMode::Auto);
        assert_eq!(lines, vec!["Full Width Title", "L1", "L2", "L3", "R1", "R2", "R3"]);
    }

    #[test]
    fn single_column_rows_are_sorted_top_to_bottom() {
        let mut spans = vec![
            sp("Line C", 0.1, 0.32, 0.9, 0.35),
            sp("Line A", 0.1, 0.10, 0.9, 0.13),
            sp("Line B", 0.1, 0.20, 0.9, 0.23),
        ];
        // Split fragments on the same row merge left-to-right.
        spans.push(sp(" Row A right", 0.6, 0.10, 0.9, 0.13));
        let lines = page_text_lines(&page_with(spans), LayoutMode::Auto);
        assert_eq!(
            lines,
            vec!["Line A Row A right", "Line B", "Line C"]
        );
    }

    #[test]
    fn centered_single_column_page_is_not_split_into_columns() {
        // Centered short lines alternate around the midpoint, but the
        // full-width body lines crossing the center in the middle of the page
        // prove this is one column, not a two-column layout.
        let spans = vec![
            sp("Press Operating Committee", 0.34, 0.10, 0.66, 0.125),
            sp("Chair", 0.44, 0.15, 0.56, 0.17),
            sp("Linda Shafer", 0.38, 0.18, 0.62, 0.20),
            sp("James Conrad", 0.36, 0.22, 0.64, 0.24),
            sp("IEEE Computer Society Publications", 0.28, 0.30, 0.72, 0.325),
            sp("The world-renowned IEEE Computer Society publishes, promotes, and distributes a wide variety of", 0.20, 0.35, 0.80, 0.37),
            sp("authoritative computer science and engineering texts. These books are available from most retail", 0.20, 0.38, 0.80, 0.40),
        ];
        let sorted = sort_page(&page_with(spans), LayoutMode::Auto);
        let texts: Vec<&str> = sorted.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts[0], "Press Operating Committee");
        assert_eq!(texts[3], "James Conrad");
        assert_eq!(texts[4], "IEEE Computer Society Publications");
        // The centered header block must stay one column (horizontal band
        // splits are fine, a vertical gutter split is not).
        assert!(
            sorted[..4].iter().all(|l| l.column_id == sorted[0].column_id),
            "{texts:?}"
        );
    }

    #[test]
    fn fragments_on_same_row_keep_space_after_punctuation() {
        let spans = vec![
            sp("receive a 15%", 0.20, 0.30, 0.62, 0.32),
            sp("discount", 0.63, 0.30, 0.70, 0.32),
        ];
        let lines = page_text_lines(&page_with(spans), LayoutMode::Auto);
        assert_eq!(lines, vec!["receive a 15% discount"]);
    }

    #[test]
    fn single_mode_never_splits_columns() {
        let mut spans = Vec::new();
        for i in 0..3 {
            let y = 0.15 + i as f32 * 0.08;
            spans.push(sp(&format!("L{}", i + 1), 0.08, y, 0.46, y + 0.03));
            spans.push(sp(&format!("R{}", i + 1), 0.55, y, 0.92, y + 0.03));
            // A full-width line ties rows together.
            spans.push(sp(&format!("W{}", i + 1), 0.08, y + 0.04, 0.92, y + 0.06));
        }
        let page = page_with(spans);
        let lines = page_text_lines(&page, LayoutMode::Single);
        assert!(lines.iter().any(|l| l.contains("L1")), "{lines:?}");
        // In single mode there is only one column id for all lines.
        let sorted = sort_page(&page, LayoutMode::Single);
        assert!(sorted.iter().all(|l| l.column_id == sorted[0].column_id));
    }

}
