//! Recursive XY-cut column segmentation and reading-order sorting.

use serde::{Deserialize, Serialize};

use crate::geom::NormRect;
use crate::ir::{
    ExtractSource, LineOrientation, PageIR, PhysicalLine, RawElement, RuleLine, TextSpan,
};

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
        has_wide_gap: false,
        is_footnote: false,
        is_margin_note: false,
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
    let owned: Vec<TextSpan> = spans.iter().map(|s| (*s).clone()).collect();
    sort_owned_spans(owned, page_width, mode, None, None)
}

fn sort_owned_spans(
    mut spans: Vec<TextSpan>,
    page_width: f32,
    mode: LayoutMode,
    forced_gutter: Option<f32>,
    gutter_prior: Option<f32>,
) -> Vec<PhysicalLine> {
    merge_drop_caps(&mut spans);
    let refs: Vec<&TextSpan> = spans.iter().collect();
    let mut lines = build_physical_lines(&refs);
    if lines.is_empty() {
        return lines;
    }
    // Leaderless printed TOC pages: pair left-zone titles with right-zone page
    // numbers by vertical center before generic XY-cut can misorder a slightly
    // offset page number ahead of the next row's title.
    if mode != LayoutMode::Raw && normalize_leaderless_toc_page(&mut lines, page_width) {
        return lines;
    }
    let page_rect = NormRect::unit();
    match mode {
        LayoutMode::Single => {
            sort_single_column(&mut lines, page_rect);
            let (min_x, max_x) = lines
                .iter()
                .fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), l| {
                    (lo.min(l.bbox.x0), hi.max(l.bbox.x1))
                });
            let left = if min_x.is_finite() { min_x } else { 0.0 };
            let right = if max_x.is_finite() { max_x } else { 1.0 };
            for line in &mut lines {
                line.column_id = 0;
                line.column_left = left.min(line.bbox.x0);
                line.column_right = right.max(line.bbox.x1);
            }
        }
        LayoutMode::Auto | LayoutMode::Double => {
            let mut next_col = 0usize;
            let mut out = Vec::with_capacity(lines.len());
            // Asymmetric narrow side columns are pulled out before XY-cut so
            // they are never merged into main-column rows.
            let margin_lines = extract_narrow_margin(&mut lines, page_rect);
            // Double mode still uses the same recursive algorithm; gutter split
            // is prioritized because horizontal large gaps are only taken when
            // no valid gutter exists inside the current region.
            xy_cut(
                &mut lines,
                page_rect,
                &mut next_col,
                &mut out,
                mode,
                forced_gutter,
                gutter_prior,
            );
            lines = out;
            mark_narrow_margin_columns(&mut lines);
            if !margin_lines.is_empty() {
                lines.extend(margin_lines);
            }
        }
        LayoutMode::Raw => {
            // Keep incoming order (V1.0 raw mode is handled by the caller).
            sort_single_column(&mut lines, page_rect);
        }
    }
    let _ = page_width;
    lines
}

fn is_toc_page_label_text(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.len() > 4 {
        return false;
    }
    if t.chars().all(|c| c.is_ascii_digit()) {
        return true;
    }
    t.chars()
        .all(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C'))
}

fn is_toc_title_text(text: &str) -> bool {
    let t = text.trim();
    if t.chars().count() < 2 {
        return false;
    }
    // Reject lines that are only leaders / punctuation.
    t.chars().any(|c| c.is_alphanumeric())
}

fn combine_toc_left_row(group: &[&PhysicalLine]) -> PhysicalLine {
    let mut sorted: Vec<&PhysicalLine> = group.to_vec();
    sorted.sort_by(|a, b| {
        a.bbox
            .x0
            .partial_cmp(&b.bbox.x0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut bbox = sorted[0].bbox;
    let mut text = String::new();
    let mut font_weighted = 0.0f32;
    let mut char_count = 0usize;
    let mut bold_chars = 0usize;
    let mut mono_chars = 0usize;
    let mut font_name = String::new();
    let mut source = sorted[0].source;
    for line in sorted {
        bbox = bbox.union(&line.bbox);
        let t = line.text.trim();
        if !t.is_empty() {
            if !text.is_empty() {
                text.push(' ');
            }
            text.push_str(t);
        }
        let n = line.text.trim().chars().count().max(1);
        char_count += n;
        font_weighted += line.font_size * n as f32;
        if line.is_bold {
            bold_chars += n;
        }
        if line.is_monospace {
            mono_chars += n;
        }
        if font_name.is_empty() && !line.font_name.is_empty() {
            font_name = line.font_name.clone();
        }
        if line.source == ExtractSource::Ocr {
            source = ExtractSource::Ocr;
        }
    }
    PhysicalLine {
        text: text.trim().to_string(),
        bbox,
        font_size: if char_count > 0 {
            font_weighted / char_count as f32
        } else {
            12.0
        },
        is_bold: char_count > 0 && bold_chars * 2 > char_count,
        is_monospace: char_count > 0 && mono_chars * 2 > char_count,
        font_name,
        source,
        char_count,
        column_id: 0,
        column_left: bbox.x0,
        column_right: bbox.x1,
        has_wide_gap: false,
        is_footnote: false,
        is_margin_note: false,
    }
}

/// Detect a leaderless printed TOC page and pair each left-zone title with the
/// nearest right-zone page number by vertical center. On success, replaces
/// `lines` with normalized `title ... page` rows in strict top-to-bottom order.
fn normalize_leaderless_toc_page(lines: &mut Vec<PhysicalLine>, page_width: f32) -> bool {
    let line_height = median_line_height(lines).max(1e-4);
    let mut left_lines: Vec<&PhysicalLine> = lines
        .iter()
        .filter(|l| l.bbox.x0 < 0.75 && is_toc_title_text(&l.text))
        .collect();
    let rights: Vec<&PhysicalLine> = lines
        .iter()
        .filter(|l| l.bbox.x0 >= 0.75 && is_toc_page_label_text(&l.text))
        .collect();
    if left_lines.len() < 8 || rights.len() < 8 {
        return false;
    }
    left_lines.sort_by(|a, b| {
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
    // Group left-zone fragments on the same visual row (e.g. isolated chapter
    // number + title) into one logical title row.
    let mut groups: Vec<Vec<&PhysicalLine>> = Vec::new();
    for line in left_lines {
        let same_row = groups.last().is_some_and(|g| {
            let cy = g.iter().map(|l| l.bbox.center_y()).sum::<f32>() / g.len() as f32;
            (cy - line.bbox.center_y()).abs() < 0.55 * line_height
        });
        if same_row {
            groups.last_mut().unwrap().push(line);
        } else {
            groups.push(vec![line]);
        }
    }
    let left_rows: Vec<PhysicalLine> = groups
        .iter()
        .map(|g| combine_toc_left_row(g))
        .collect();

    let mut used_right = vec![false; rights.len()];
    let mut pairs: Vec<(PhysicalLine, usize)> = Vec::new();
    let mut unpaired_left: Vec<PhysicalLine> = Vec::new();
    for row in left_rows {
        let mut best: Option<(usize, f32)> = None;
        for (ri, right) in rights.iter().enumerate() {
            if used_right[ri] {
                continue;
            }
            let diff = (row.bbox.center_y() - right.bbox.center_y()).abs();
            if diff < 0.6 * line_height && best.is_none_or(|(_, d)| diff < d) {
                best = Some((ri, diff));
            }
        }
        if let Some((ri, _)) = best {
            let right = rights[ri];
            let font_norm = if page_width > 1.0 {
                row.font_size / page_width
            } else {
                row.bbox.height().max(1e-4)
            };
            let gap = right.bbox.x0 - row.bbox.x1;
            if gap >= 2.0 * font_norm {
                used_right[ri] = true;
                pairs.push((row, ri));
                continue;
            }
        }
        unpaired_left.push(row);
    }
    if pairs.len() < 8 {
        return false;
    }
    // Right page numbers must share a consistent right edge.
    let count = pairs.len() as f32;
    let mean_x1: f32 = pairs.iter().map(|(_, ri)| rights[*ri].bbox.x1).sum::<f32>() / count;
    let variance: f32 = pairs
        .iter()
        .map(|(_, ri)| {
            let d = rights[*ri].bbox.x1 - mean_x1;
            d * d
        })
        .sum::<f32>()
        / count;
    if variance.sqrt() >= 0.015 {
        return false;
    }

    let mut out: Vec<(f32, f32, PhysicalLine)> = Vec::new();
    for (left, ri) in pairs {
        let right = rights[ri];
        let bbox = left.bbox.union(&right.bbox);
        let source = if right.source == ExtractSource::Ocr {
            ExtractSource::Ocr
        } else {
            left.source
        };
        let combined = PhysicalLine {
            text: format!("{} ... {}", left.text.trim(), right.text.trim()),
            bbox,
            font_size: left.font_size,
            is_bold: left.is_bold,
            is_monospace: left.is_monospace,
            font_name: left.font_name.clone(),
            source,
            char_count: left.char_count + right.char_count,
            column_id: 0,
            column_left: bbox.x0,
            column_right: bbox.x1,
            has_wide_gap: false,
            is_footnote: false,
            is_margin_note: false,
        };
        out.push((combined.bbox.center_y(), combined.bbox.x0, combined));
    }
    for row in unpaired_left {
        out.push((row.bbox.center_y(), row.bbox.x0, row));
    }
    for (ri, right) in rights.iter().enumerate() {
        if !used_right[ri] {
            out.push((right.bbox.center_y(), right.bbox.x0, (*right).clone()));
        }
    }
    for line in lines.iter() {
        let is_left = line.bbox.x0 < 0.75 && is_toc_title_text(&line.text);
        let is_right = line.bbox.x0 >= 0.75 && is_toc_page_label_text(&line.text);
        if !is_left && !is_right {
            out.push((line.bbox.center_y(), line.bbox.x0, line.clone()));
        }
    }
    out.sort_by(|a, b| {
        a.0.partial_cmp(&b.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    *lines = out.into_iter().map(|(_, _, l)| l).collect();
    true
}

/// Merge drop-cap spans into the first body line to their right.
///
/// A drop cap is a single-character span at least 1.8× the body font size with
/// 2–3 body rows aligned immediately to its right. Its character is prepended
/// to the right-hand first line, which inherits the body font size so it is
/// never misclassified as a heading.
fn merge_drop_caps(spans: &mut Vec<TextSpan>) {
    if spans.len() < 3 {
        return;
    }
    let body_fs = span_body_font_size(spans);
    if body_fs <= 0.0 {
        return;
    }
    let mut caps: Vec<usize> = Vec::new();
    for (i, s) in spans.iter().enumerate() {
        let trimmed = s.text.trim();
        let mut chars = trimmed.chars();
        let single = matches!((chars.next(), chars.next()), (Some(c), None) if !c.is_whitespace());
        if single && s.font_size >= body_fs * 1.8 {
            caps.push(i);
        }
    }
    if caps.is_empty() {
        return;
    }
    let mut remove: Vec<usize> = Vec::new();
    let mut edits: Vec<(usize, String, f32)> = Vec::new();
    for cap_idx in caps {
        let cap = spans[cap_idx].clone();
        let cap_char = cap.text.trim().chars().next().unwrap();
        // Collect spans to the right of the cap whose vertical center lies
        // inside the drop-cap band and whose left edge aligns near cap.x1.
        let mut rows: Vec<f32> = Vec::new();
        let mut candidates: Vec<(usize, f32, f32)> = Vec::new(); // (idx, y0, x0)
        for (i, s) in spans.iter().enumerate() {
            if i == cap_idx || s.text.trim().is_empty() {
                continue;
            }
            let cy = s.bbox.center_y();
            if cy < cap.bbox.y0 || cy > cap.bbox.y1 {
                continue;
            }
            if s.bbox.x0 < cap.bbox.x1 - 0.02 || s.bbox.x0 > cap.bbox.x1 + 0.12 {
                continue;
            }
            let mut is_new_row = true;
            for r in &rows {
                let tol = s.bbox.height().min(cap.bbox.height()).max(1e-4) * 0.5;
                if (cy - *r).abs() < tol {
                    is_new_row = false;
                    break;
                }
            }
            if is_new_row {
                rows.push(cy);
            }
            candidates.push((i, s.bbox.y0, s.bbox.x0));
        }
        if !(2..=3).contains(&rows.len()) {
            continue;
        }
        // Check left edges of the row-leading spans are aligned (within 0.03).
        let mut leading: Vec<(usize, f32, f32)> = Vec::new();
        for &(idx, y0, x0) in &candidates {
            let cy = spans[idx].bbox.center_y();
            let has_other_left = candidates.iter().any(|&(j, _, ox0)| {
                j != idx && (spans[j].bbox.center_y() - cy).abs() < 0.004 && ox0 < x0
            });
            if !has_other_left {
                leading.push((idx, y0, x0));
            }
        }
        if leading.len() < 2 {
            continue;
        }
        let min_x0 = leading.iter().map(|(_, _, x)| *x).fold(f32::INFINITY, f32::min);
        let max_x0 = leading.iter().map(|(_, _, x)| *x).fold(f32::NEG_INFINITY, f32::max);
        if max_x0 - min_x0 > 0.03 {
            continue;
        }
        leading.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let (first_idx, _, _) = leading[0];
        let new_text = format!("{cap_char}{}", spans[first_idx].text.trim_start());
        edits.push((first_idx, new_text, body_fs));
        remove.push(cap_idx);
    }
    for (idx, text, fs) in edits {
        spans[idx].text = text;
        spans[idx].font_size = fs;
    }
    remove.sort_unstable();
    remove.dedup();
    for idx in remove.into_iter().rev() {
        spans.remove(idx);
    }
}

fn span_body_font_size(spans: &[TextSpan]) -> f32 {
    let mut buckets: std::collections::HashMap<i32, usize> = std::collections::HashMap::new();
    for s in spans {
        if s.font_size <= 0.0 || !s.font_size.is_finite() {
            continue;
        }
        let key = (s.font_size * 2.0).round() as i32;
        *buckets.entry(key).or_default() += s.text.chars().count().max(1);
    }
    buckets
        .into_iter()
        .max_by_key(|(k, c)| (*c, *k))
        .map(|(k, _)| k as f32 / 2.0)
        .unwrap_or(12.0)
}

/// Pull out a narrow side column (width ratio < 0.38) before XY-cut so it is
/// never merged with main-column rows; lines are flagged `is_margin_note`.
fn extract_narrow_margin(lines: &mut Vec<PhysicalLine>, rect: NormRect) -> Vec<PhysicalLine> {
    if lines.len() < 2 {
        return Vec::new();
    }
    const STEPS: usize = 160;
    let lo = rect.x0.max(0.30);
    let hi = rect.x1.min(0.92);
    if hi <= lo {
        return Vec::new();
    }
    let mut counts = vec![0usize; STEPS + 1];
    for l in lines.iter() {
        let a = l.bbox.x0.max(lo);
        let b = l.bbox.x1.min(hi);
        if b <= a {
            continue;
        }
        for (k, c) in counts.iter_mut().enumerate() {
            let x = lo + (hi - lo) * k as f32 / STEPS as f32;
            if x >= a && x <= b {
                *c += 1;
            }
        }
    }
    // Find widest zero-coverage run.
    let mut best: Option<(usize, usize)> = None;
    let mut k = 0usize;
    while k <= STEPS {
        if counts[k] == 0 {
            let s = k;
            while k <= STEPS && counts[k] == 0 {
                k += 1;
            }
            let e = k - 1;
            if best.map(|(bs, be)| e - s > be - bs).unwrap_or(true) {
                best = Some((s, e));
            }
        } else {
            k += 1;
        }
    }
    let Some((s, e)) = best else {
        return Vec::new();
    };
    let gx = lo + (hi - lo) * (s as f32 + e as f32) * 0.5 / STEPS as f32;
    let (left, right): (Vec<PhysicalLine>, Vec<PhysicalLine>) =
        lines.drain(..).partition(|l| l.bbox.center_x() < gx);
    if left.is_empty() || right.is_empty() {
        *lines = left;
        lines.extend(right);
        return Vec::new();
    }
    let width = |v: &[PhysicalLine]| {
        let x0 = v.iter().map(|l| l.bbox.x0).fold(f32::INFINITY, f32::min);
        let x1 = v.iter().map(|l| l.bbox.x1).fold(f32::NEG_INFINITY, f32::max);
        (x1 - x0).max(0.0)
    };
    let lw = width(&left);
    let rw = width(&right);
    let ratio = lw.min(rw) / lw.max(rw).max(1e-4);
    if ratio >= 0.38 {
        *lines = left;
        lines.extend(right);
        return Vec::new();
    }
    let (mut main, mut margin) = if lw < rw {
        (right, left)
    } else {
        (left, right)
    };
    main.sort_by(|a, b| {
        a.bbox
            .y0
            .partial_cmp(&b.bbox.y0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    margin.sort_by(|a, b| {
        a.bbox
            .y0
            .partial_cmp(&b.bbox.y0)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    for l in margin.iter_mut() {
        l.is_margin_note = true;
    }
    *lines = main;
    margin
}

fn mark_narrow_margin_columns(lines: &mut [PhysicalLine]) {
    let mut bounds: std::collections::HashMap<usize, (f32, f32)> =
        std::collections::HashMap::new();
    for l in lines.iter() {
        let e = bounds
            .entry(l.column_id)
            .or_insert((f32::INFINITY, f32::NEG_INFINITY));
        e.0 = e.0.min(l.bbox.x0);
        e.1 = e.1.max(l.bbox.x1);
    }
    if bounds.len() != 2 {
        return;
    }
    let mut cols: Vec<(usize, f32)> = bounds
        .into_iter()
        .map(|(id, (x0, x1))| (id, (x1 - x0).max(0.0)))
        .collect();
    cols.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
    let narrow_id = cols[0].0;
    let max_w = cols[1].1;
    if max_w > 0.0 && cols[0].1 / max_w < 0.38 {
        for l in lines.iter_mut() {
            if l.column_id == narrow_id {
                l.is_margin_note = true;
            }
        }
    }
}

/// Convenience: extract spans from a `PageIR` and sort into physical lines.
pub fn sort_page(page: &PageIR, mode: LayoutMode) -> Vec<PhysicalLine> {
    sort_page_with_prior(page, mode, None)
}

/// Full page sort honouring vector rule lines (header/footnote bands, hard
/// vertical column dividers) and an optional whole-book gutter prior.
pub fn sort_page_with_prior(
    page: &PageIR,
    mode: LayoutMode,
    gutter_prior: Option<f32>,
) -> Vec<PhysicalLine> {
    let all_spans: Vec<TextSpan> = page.spans().cloned().collect();
    if all_spans.is_empty() {
        return Vec::new();
    }
    let body_fs = span_body_font_size(&all_spans);

    // ---- Horizontal vector rule isolation -------------------------------
    let mut top_rule_ys: Vec<f32> = Vec::new();
    let mut bottom_rule_ys: Vec<f32> = Vec::new();
    let mut forced_gutter: Option<f32> = None;
    for RuleLine { bbox, orientation } in &page.rule_lines {
        match orientation {
            LineOrientation::Horizontal => {
                let y = bbox.center_y();
                if y <= 0.12 {
                    top_rule_ys.push(y);
                } else if bbox.y0 >= 0.72 {
                    bottom_rule_ys.push(bbox.y0.min(bbox.center_y()));
                }
            }
            LineOrientation::Vertical => {
                let x = bbox.center_x();
                if (0.38..=0.62).contains(&x) && forced_gutter.is_none() {
                    forced_gutter = Some(x);
                }
            }
        }
    }

    let mut body_spans: Vec<TextSpan> = Vec::new();
    let mut footnote_spans: Vec<TextSpan> = Vec::new();
    for span in all_spans {
        // Header band above a top rule is dropped.
        if top_rule_ys
            .iter()
            .any(|y| span.bbox.y1 <= *y + 0.004)
        {
            continue;
        }
        // Text below a bottom rule with footnote-sized type goes to the
        // footnote extractor (never merged into body prose).
        let below_bottom = bottom_rule_ys.iter().any(|y| span.bbox.y0 >= *y - 0.004);
        let small_bottom = span.bbox.y0 >= 0.86 && span.font_size <= body_fs * 0.88;
        if (below_bottom && span.font_size <= body_fs * 0.96) || small_bottom {
            footnote_spans.push(span);
            continue;
        }
        body_spans.push(span);
    }

    let mut lines = sort_owned_spans(
        body_spans,
        page.width_pt,
        mode,
        forced_gutter,
        gutter_prior,
    );

    if !footnote_spans.is_empty() {
        let refs: Vec<&TextSpan> = footnote_spans.iter().collect();
        let mut fn_lines = build_physical_lines(&refs);
        fn_lines.sort_by(|a, b| {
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
        for l in fn_lines.iter_mut() {
            l.is_footnote = true;
            l.column_left = page_rect_left(l);
            l.column_right = page_rect_right(l);
        }
        lines.extend(fn_lines);
    }
    lines
}

fn page_rect_left(l: &PhysicalLine) -> f32 {
    l.bbox.x0
}

fn page_rect_right(l: &PhysicalLine) -> f32 {
    l.bbox.x1
}

/// Detect the vertical gutter center of a single page (for Pass 1 profiling).
pub fn page_gutter_center(page: &PageIR) -> Option<f32> {
    let spans: Vec<&TextSpan> = page.spans().collect();
    let lines = build_physical_lines(&spans);
    find_vertical_gutter(&lines, NormRect::unit())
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

#[allow(clippy::too_many_arguments)]
fn xy_cut(
    lines: &mut Vec<PhysicalLine>,
    rect: NormRect,
    next_col: &mut usize,
    out: &mut Vec<PhysicalLine>,
    mode: LayoutMode,
    forced_gutter: Option<f32>,
    gutter_prior: Option<f32>,
) {
    if lines.is_empty() {
        return;
    }
    if lines.len() == 1 {
        finish_leaf(lines, rect, next_col, out);
        return;
    }

    let line_height = median_line_height(lines);

    // 0. Two-column pages: split around cross-column spanning elements first
    // (full-width title / chart caption / banner), along their Y boundaries.
    // Pure two-column bands below/above are then split by the vertical gutter.
    if mode != LayoutMode::Single {
        let candidate_gutter = forced_gutter
            .filter(|gx| *gx >= rect.x0 && *gx <= rect.x1)
            .or_else(|| gutter_prior.filter(|gx| *gx >= rect.x0 && *gx <= rect.x1))
            .or_else(|| find_vertical_gutter_with_prior(lines, rect, gutter_prior));
        if let Some(gutter_x) = candidate_gutter {
            if split_around_spanning_line(
                lines,
                rect,
                next_col,
                out,
                mode,
                gutter_x,
                forced_gutter,
                gutter_prior,
            ) {
                return;
            }
        }
    }

    // 1. Vertical gutter split in the center region (auto/double modes).
    if mode != LayoutMode::Single {
        let gutter = forced_gutter.filter(|gx| *gx >= rect.x0 && *gx <= rect.x1).or_else(|| {
            find_vertical_gutter_with_prior(lines, rect, gutter_prior)
        });
        if let Some(gutter_x) = gutter {
            let forced = forced_gutter.is_some();
            let mut left: Vec<PhysicalLine> = Vec::new();
            let mut right: Vec<PhysicalLine> = Vec::new();
            let mut spanners: Vec<PhysicalLine> = Vec::new();
            let eps = 1e-4;
            for l in lines.drain(..) {
                if l.bbox.x0 < gutter_x - eps && l.bbox.x1 > gutter_x + eps {
                    if forced {
                        // Vertical rule hard split: crossing lines follow
                        // their horizontal center.
                        if l.bbox.center_x() < gutter_x {
                            left.push(l);
                        } else {
                            right.push(l);
                        }
                    } else {
                        spanners.push(l);
                    }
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
                        xy_cut(&mut top, top_rect, next_col, out, mode, None, None);
                    }
                    xy_cut(
                        &mut left,
                        left_rect,
                        next_col,
                        out,
                        mode,
                        None,
                        gutter_prior,
                    );
                    xy_cut(
                        &mut right,
                        right_rect,
                        next_col,
                        out,
                        mode,
                        None,
                        gutter_prior,
                    );
                    if !bottom.is_empty() {
                        let bottom_rect =
                            rect_with_y(rect, col_bottom.min(rect.y1), rect.y1);
                        xy_cut(&mut bottom, bottom_rect, next_col, out, mode, None, None);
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
        xy_cut(&mut top, top_rect, next_col, out, mode, None, gutter_prior);
        xy_cut(&mut bottom, bottom_rect, next_col, out, mode, None, gutter_prior);
        return;
    }

    finish_leaf(lines, rect, next_col, out);
}

/// If the band contains a line that visibly crosses `gutter_x`, split the
/// band horizontally along that spanning element's top/bottom bounds, process
/// the spanning band as single-column, and recurse for the two-column bands
/// above and below. Returns true when a split was performed.
#[allow(clippy::too_many_arguments)]
fn split_around_spanning_line(
    lines: &mut Vec<PhysicalLine>,
    rect: NormRect,
    next_col: &mut usize,
    out: &mut Vec<PhysicalLine>,
    mode: LayoutMode,
    gutter_x: f32,
    forced_gutter: Option<f32>,
    gutter_prior: Option<f32>,
) -> bool {
    let spanner = lines
        .iter()
        .filter(|l| {
            l.bbox.x0 < gutter_x - 0.01
                && l.bbox.x1 > gutter_x + 0.01
                && l.bbox.width() >= rect.width() * 0.45
        })
        .max_by(|a, b| {
            a.bbox
                .width()
                .partial_cmp(&b.bbox.width())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    let Some(spanner) = spanner else {
        return false;
    };
    let sy0 = spanner.bbox.y0;
    let sy1 = spanner.bbox.y1;
    let total = lines.len();
    let mut before: Vec<PhysicalLine> = Vec::new();
    let mut mid: Vec<PhysicalLine> = Vec::new();
    let mut after: Vec<PhysicalLine> = Vec::new();
    for l in lines.drain(..) {
        if l.bbox.y1 <= sy0 + 0.004 {
            before.push(l);
        } else if l.bbox.y0 >= sy1 - 0.004 {
            after.push(l);
        } else {
            mid.push(l);
        }
    }
    if mid.len() == total {
        *lines = mid;
        return false;
    }
    if !before.is_empty() {
        let top_rect = rect_with_y(rect, rect.y0, sy0.max(rect.y0));
        xy_cut(
            &mut before,
            top_rect,
            next_col,
            out,
            mode,
            forced_gutter,
            gutter_prior,
        );
    }
    if !mid.is_empty() {
        let mid_rect = rect_with_y(rect, sy0.max(rect.y0), sy1.min(rect.y1));
        xy_cut(
            &mut mid,
            mid_rect,
            next_col,
            out,
            LayoutMode::Single,
            None,
            None,
        );
    }
    if !after.is_empty() {
        let bottom_rect = rect_with_y(rect, sy1.min(rect.y1), rect.y1);
        xy_cut(
            &mut after,
            bottom_rect,
            next_col,
            out,
            mode,
            forced_gutter,
            gutter_prior,
        );
    }
    true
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
    out.append(lines);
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
    find_vertical_gutter_with_prior(lines, rect, None)
}

fn find_vertical_gutter_with_prior(
    lines: &[PhysicalLine],
    rect: NormRect,
    gutter_prior: Option<f32>,
) -> Option<f32> {
    let mut lo = rect.x0.max(GUTTER_CENTER_MIN);
    let mut hi = rect.x1.min(GUTTER_CENTER_MAX);
    if let Some(prior) = gutter_prior {
        // Verify/split only within ±0.02 of the whole-book gutter prior.
        lo = lo.max(prior - 0.02);
        hi = hi.min(prior + 0.02);
        if hi - lo < 0.005 {
            return None;
        }
    }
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
            ..Default::default()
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
    fn mid_page_cross_column_banner_splits_horizontally_before_columns() {
        let mut spans = vec![
            sp("Upper left one", 0.08, 0.20, 0.46, 0.22),
            sp("Upper left two", 0.08, 0.24, 0.46, 0.26),
            sp("Upper right one", 0.54, 0.20, 0.92, 0.22),
            sp("Upper right two", 0.54, 0.24, 0.92, 0.26),
            sp("Lower left one", 0.08, 0.52, 0.46, 0.54),
            sp("Lower right one", 0.54, 0.52, 0.92, 0.54),
        ];
        // Full-width banner crossing the gutter in the middle of the page.
        spans.push(sp(
            "Across-column banner spanning both text columns",
            0.08,
            0.38,
            0.92,
            0.41,
        ));
        let page = page_with(spans);
        let lines = sort_page(&page, LayoutMode::Auto);
        let pos = |needle: &str| {
            lines
                .iter()
                .position(|l| l.text.contains(needle))
                .unwrap_or_else(|| panic!("missing {needle}: {:?}", lines.iter().map(|l| &l.text).collect::<Vec<_>>()))
        };
        let ul1 = pos("Upper left one");
        let ul2 = pos("Upper left two");
        let ur1 = pos("Upper right one");
        let banner = pos("Across-column banner");
        let ll1 = pos("Lower left one");
        let lr1 = pos("Lower right one");
        assert!(ul1 < ul2 && ul2 < ur1, "upper left column then right column");
        assert!(ur1 < banner, "upper columns before banner");
        assert!(banner < ll1 && ll1 < lr1, "banner before lower columns");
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

    #[test]
    fn vertical_rule_hard_splits_two_columns() {
        let mut spans = Vec::new();
        for i in 0..3 {
            let y = 0.2 + i as f32 * 0.08;
            // Deliberately include a full-width line crossing the rule.
            spans.push(sp(&format!("L{i}"), 0.08, y, 0.45, y + 0.03));
            spans.push(sp(&format!("R{i}"), 0.55, y, 0.92, y + 0.03));
        }
        let mut page = page_with(spans);
        page.rule_lines.push(RuleLine {
            bbox: NormRect::new(0.498, 0.1, 0.502, 0.9),
            orientation: LineOrientation::Vertical,
        });
        let lines = sort_page(&page, LayoutMode::Auto);
        let texts: Vec<&str> = lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(texts[..3], ["L0", "L1", "L2"], "{texts:?}");
        assert_eq!(texts[3..], ["R0", "R1", "R2"], "{texts:?}");
    }

    #[test]
    fn narrow_side_column_is_marked_as_margin_note() {
        let mut spans = Vec::new();
        for i in 0..4 {
            let y = 0.15 + i as f32 * 0.08;
            spans.push(sp(&format!("Main body line {i}"), 0.05, y, 0.72, y + 0.03));
            spans.push(sp(&format!("Side {i}"), 0.78, y, 0.95, y + 0.03));
        }
        let page = page_with(spans);
        let lines = sort_page(&page, LayoutMode::Auto);
        let main: Vec<_> = lines.iter().filter(|l| !l.is_margin_note).collect();
        let notes: Vec<_> = lines.iter().filter(|l| l.is_margin_note).collect();
        assert_eq!(main.len(), 4, "{lines:?}");
        assert_eq!(notes.len(), 4, "{lines:?}");
        assert!(notes.iter().all(|l| l.text.starts_with("Side")));
    }

    #[test]
    fn drop_cap_merges_into_body_line_and_keeps_body_font_size() {
        let mut cap = sp("T", 0.10, 0.18, 0.17, 0.32);
        cap.font_size = 30.0;
        let spans = vec![
            cap,
            sp("he quick brown fox jumps over the lazy", 0.19, 0.19, 0.80, 0.22),
            sp("dog and keeps running through the field", 0.19, 0.25, 0.82, 0.28),
            sp("until the chapter ends here.", 0.19, 0.31, 0.60, 0.34),
        ];
        let page = page_with(spans);
        let lines = sort_page(&page, LayoutMode::Auto);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[0].text.starts_with("The quick"), "{lines:?}");
        assert!(lines[0].font_size < 12.0 * 1.25, "{lines:?}");
    }

    #[test]
    fn t702_leaderless_toc_page_pairs_right_page_numbers_by_center() {
        let mut spans = Vec::new();
        for i in 0..8 {
            let y = 0.12 + i as f32 * 0.035;
            spans.push(sp(
                &format!("18.{} Network layer topic", i + 1),
                0.10,
                y,
                0.55,
                y + 0.016,
            ));
            // Page numbers sit slightly lower than the title baseline and
            // right-align to the same edge.
            let x1 = 0.90 + (i % 2) as f32 * 0.001;
            spans.push(sp(
                &format!("{}", 700 + i),
                0.82,
                y + 0.004,
                x1,
                y + 0.020,
            ));
        }
        let lines = page_text_lines(&page_with(spans), LayoutMode::Auto);
        assert_eq!(lines.len(), 8, "{lines:?}");
        for (i, line) in lines.iter().enumerate() {
            assert!(
                line.starts_with(&format!("18.{} Network layer topic", i + 1)),
                "row {i} out of order: {lines:?}"
            );
            assert!(line.ends_with(&format!("{}", 700 + i)), "{lines:?}");
        }
    }

    #[test]
    fn horizontal_rules_isolate_header_and_footnote_band() {
        let mut header = sp("Running Header", 0.3, 0.03, 0.7, 0.06);
        header.font_size = 9.0;
        let mut fn1 = sp("1. Footnote text here.", 0.1, 0.82, 0.6, 0.85);
        fn1.font_size = 8.0;
        let spans = vec![
            header,
            sp(
                "This is a much longer body paragraph line that dominates the page.",
                0.1,
                0.20,
                0.9,
                0.23,
            ),
            fn1,
        ];
        let mut page = page_with(spans);
        page.rule_lines.push(RuleLine {
            bbox: NormRect::new(0.05, 0.09, 0.95, 0.092),
            orientation: LineOrientation::Horizontal,
        });
        page.rule_lines.push(RuleLine {
            bbox: NormRect::new(0.05, 0.78, 0.95, 0.782),
            orientation: LineOrientation::Horizontal,
        });
        let lines = sort_page(&page, LayoutMode::Auto);
        assert!(lines.iter().all(|l| !l.text.contains("Running Header")));
        assert!(lines
            .iter()
            .any(|l| l.text.contains("body paragraph") && !l.is_footnote));
        assert!(
            lines
                .iter()
                .any(|l| l.text.contains("Footnote") && l.is_footnote),
            "{lines:?}"
        );
    }
}
