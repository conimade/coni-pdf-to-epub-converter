//! Semantic block mapping: merged geometry blocks + images → `DocumentAST`.

use crate::geom::NormRect;
use crate::ir::{
    BookmarkEntry, FillBox, FootnoteItem, ImageRegion, LineOrientation, PageIR, PhysicalLine,
    RawElement, RuleLine, SemanticBlock, TextSpan,
};
use crate::paragraph::{
    join_paragraph_text, normalize_prose_text, MergedBlock, MergedKind, PageLayoutInput,
    ParagraphMerger,
};
use crate::profiler::BookLayoutProfiler;
use crate::typography::TypographyProfiler;
use crate::xycut::{sort_page_with_prior, LayoutMode};

/// A caption bound to an illustration on a page.
#[derive(Debug, Clone, PartialEq)]
pub struct BoundCaption {
    pub image_id: String,
    pub caption: String,
    pub image_bbox: crate::geom::NormRect,
}

/// Result of running the full layout reconstruction pipeline.
#[derive(Debug, Clone, Default)]
pub struct ReconciledLayout {
    pub ast: crate::ir::DocumentAST,
    pub profiler: TypographyProfiler,
    /// Captions matched to their image regions (useful for diagnostics / tests).
    pub captions: Vec<BoundCaption>,
}

const CAPTION_PREFIXES: &[&str] = &[
    "图", "圖", "Figure", "Fig.", "Fig ", "Table", "表", "插图", "Illustration", "Chart",
];

fn starts_with_caption_prefix(text: &str) -> bool {
    let t = text.trim_start();
    CAPTION_PREFIXES
        .iter()
        .any(|p| t.starts_with(p) || t.to_ascii_lowercase().starts_with(&p.to_ascii_lowercase()))
}

/// Detect caption lines directly below/above each image region and return
/// `(line_index, caption_text)` pairs for lines that should be bound to an
/// image rather than flowing as body text.
fn detect_page_captions(
    lines: &[PhysicalLine],
    images: &[(ImageRegion, usize)],
    body_font_size: f32,
) -> Vec<(usize, String)> {
    let mut consumed: Vec<(usize, String)> = Vec::new();
    for (img, _) in images {
        let mut best: Option<(usize, f32)> = None;
        for (idx, line) in lines.iter().enumerate() {
            if consumed.iter().any(|(i, _)| *i == idx) {
                continue;
            }
            let text = line.text.trim();
            if text.is_empty() {
                continue;
            }
            // Caption sits just below (or occasionally just above) the image.
            let below_gap = line.bbox.y0 - img.bbox.y1;
            let above_gap = img.bbox.y0 - line.bbox.y1;
            let gap = if (-0.01..=0.06).contains(&below_gap) {
                below_gap
            } else if (-0.01..=0.03).contains(&above_gap) {
                above_gap
            } else {
                continue;
            };
            let overlap = img.bbox.x_overlap(&line.bbox);
            let overlap_ok =
                overlap > 0.1 || line.bbox.x_overlap_ratio(&img.bbox) > 0.3 || line.bbox.x0 >= img.bbox.x0 - 0.05;
            if !overlap_ok {
                continue;
            }
            let prefix = starts_with_caption_prefix(text);
            let small = line.font_size <= body_font_size * 1.05;
            let short = text.chars().count() <= 80;
            let centered_under = line.bbox.x0 >= img.bbox.x0 - 0.08
                && line.bbox.x1 <= img.bbox.x1 + 0.08;
            let plausible = prefix
                || (small
                    && short
                    && gap <= 0.04
                    && (centered_under || overlap > 0.3));
            if !plausible {
                continue;
            }
            // Prefer closest caption below (or above if no below candidate).
            let score = gap + if below_gap >= 0.0 { 0.0 } else { 0.005 };
            if best.map(|(_, s)| score < s).unwrap_or(true) {
                best = Some((idx, score));
            }
        }
        if let Some((idx, _)) = best {
            consumed.push((idx, lines[idx].text.trim().to_string()));
        }
    }
    consumed
}

/// Keep only bookmarks with a non-empty title, a supported level and a target
/// page inside the document.
fn valid_bookmarks(bookmarks: &[BookmarkEntry], page_count: usize) -> Vec<&BookmarkEntry> {
    bookmarks
        .iter()
        .filter(|b| {
            !b.title.trim().is_empty()
                && b.page_index < page_count
                && (1..=4).contains(&b.level)
        })
        .collect()
}

/// Whether the bookmark list is authoritative (>= 3 valid entries).
pub fn has_authoritative_bookmarks(bookmarks: &[BookmarkEntry], page_count: usize) -> bool {
    valid_bookmarks(bookmarks, page_count).len() >= 3
}

/// Whether `text` is only an isolated chapter/part number such as `10`,
/// `IV`, `Chapter 3`, `Part 2` or `第 3 章`.
fn is_pure_chapter_number(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return false;
    }
    let chars: Vec<char> = t.chars().collect();
    // Pure Arabic numerals: 1..=3 digits.
    if (1..=3).contains(&chars.len()) && chars.iter().all(|c| c.is_ascii_digit()) {
        return true;
    }
    // Pure uppercase Roman numerals: ^[IVXLC]+$.
    if chars
        .iter()
        .all(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C'))
    {
        return true;
    }
    // `Chapter 10` / `Part 2` (case-insensitive prefix, optional spaces).
    let lower = t.to_ascii_lowercase();
    for prefix in ["chapter", "part"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let rest = rest.trim_start();
            if !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) {
                return true;
            }
        }
    }
    // `第 10 章` / `第10`.
    if let Some(rest) = t.strip_prefix('第') {
        let rest = rest.trim_start();
        let digits_end = rest
            .char_indices()
            .find(|(_, c)| !c.is_ascii_digit())
            .map(|(i, _)| i)
            .unwrap_or(rest.len());
        if digits_end > 0 {
            let tail = rest[digits_end..].trim();
            if tail.is_empty() || tail == "章" {
                return true;
            }
        }
    }
    false
}

/// Merge an isolated chapter-number bookmark with the following same-page
/// title bookmark.
fn merge_bookmark_entries(bookmarks: &[BookmarkEntry]) -> Vec<BookmarkEntry> {
    let mut out: Vec<BookmarkEntry> = Vec::with_capacity(bookmarks.len());
    for bm in bookmarks {
        if let Some(prev) = out.last_mut() {
            if prev.page_index == bm.page_index
                && is_pure_chapter_number(&prev.title)
                && !bm.title.trim().is_empty()
                && !is_pure_chapter_number(&bm.title)
            {
                prev.title = format!("{} {}", prev.title.trim(), bm.title.trim());
                prev.level = prev.level.min(bm.level);
                continue;
            }
        }
        out.push(bm.clone());
    }
    out
}

/// Merge adjacent same-page headings where the first is only a chapter number
/// (`10`) and the second is the real chapter title (`TCP TIMERS`).
fn merge_adjacent_chapter_number_headings(blocks: &mut Vec<SemanticBlock>) {
    let mut i = 0usize;
    while i + 1 < blocks.len() {
        let replacement = match (&blocks[i], &blocks[i + 1]) {
            (
                SemanticBlock::Heading {
                    level: prev_level,
                    text: prev_text,
                    page_idx: prev_page,
                },
                SemanticBlock::Heading {
                    level: curr_level,
                    text: curr_text,
                    page_idx: curr_page,
                },
            ) if prev_page == curr_page
                && is_pure_chapter_number(prev_text)
                && !curr_text.trim().is_empty()
                && !is_pure_chapter_number(curr_text) =>
            {
                Some(SemanticBlock::Heading {
                    level: (*prev_level).min(*curr_level),
                    text: format!("{} {}", prev_text.trim(), curr_text.trim()),
                    page_idx: *prev_page,
                })
            }
            _ => None,
        };
        if let Some(heading) = replacement {
            blocks[i] = heading;
            blocks.remove(i + 1);
        } else {
            i += 1;
        }
    }
}

/// Map merged blocks to semantic blocks. Images are interleaved per page by
/// their vertical/column position, with bound captions attached.
pub fn map_to_ast(
    pages: &[PageIR],
    merged: &[MergedBlock],
    profiler: &TypographyProfiler,
    page_images: &[Vec<(ImageRegion, Option<String>)>],
    bookmarks: &[BookmarkEntry],
) -> crate::ir::DocumentAST {
    let bookmark_entries = merge_bookmark_entries(bookmarks);
    let authoritative = valid_bookmarks(&bookmark_entries, pages.len());
    let bookmark_mode = authoritative.len() >= 3;
    let mut blocks: Vec<SemanticBlock> = Vec::new();
    let mut emitted_pages: Vec<usize> = Vec::new();
    let split_level = if merged
        .iter()
        .any(|b| matches!(b.kind, MergedKind::Heading(1)))
    {
        1u8
    } else if merged
        .iter()
        .any(|b| matches!(b.kind, MergedKind::Heading(2)))
    {
        2u8
    } else {
        0u8
    };
    let mut chapter_no = 1usize;
    let mut seen_chapter_heading = false;
    let mut fn_counters: std::collections::HashMap<usize, usize> =
        std::collections::HashMap::new();
    for (pos, page) in pages.iter().enumerate() {
        let page_idx = page.page_index;
        // Merged blocks belonging to this page (they are already in reading order).
        let page_blocks: Vec<&MergedBlock> = merged
            .iter()
            .filter(|b| b.page_idx == page_idx)
            .collect();
        let images = page_images.get(pos).cloned().unwrap_or_default();
        let page_bookmarks: Vec<&&BookmarkEntry> = if bookmark_mode {
            authoritative
                .iter()
                .filter(|b| b.page_index == page_idx)
                .collect()
        } else {
            Vec::new()
        };
        if page_blocks.is_empty() && images.is_empty() && page_bookmarks.is_empty() {
            continue;
        }
        if !emitted_pages.contains(&page_idx) {
            if !emitted_pages.is_empty() {
                blocks.push(SemanticBlock::PageBreak);
            }
            emitted_pages.push(page_idx);
        }
        // Native PDF bookmarks are the authoritative heading/TOC source. They
        // are injected at the start of their target page with their exact level.
        for bm in &page_bookmarks {
            blocks.push(SemanticBlock::Heading {
                level: bm.level.clamp(1, 4),
                text: normalize_prose_text(bm.title.trim()),
                page_idx,
            });
        }

        // Determine, for each image, the insertion index in page_blocks.
        let mut items: Vec<(usize, ImageInsertion)> = Vec::new();
        for (img, caption) in &images {
            let idx = image_insertion_index(&page_blocks, img);
            items.push((
                idx,
                ImageInsertion {
                    image_id: img.image_id.clone(),
                    caption: caption.clone(),
                },
            ));
        }
        // Stable insertion order among images at the same position: top first.
        items.sort_by(|a, b| {
            a.0.cmp(&b.0).then_with(|| {
                // Preserve relative order for equal keys.
                std::cmp::Ordering::Equal
            })
        });

        for (i, b) in page_blocks.iter().enumerate() {
            for (idx, img) in &items {
                if *idx == i {
                    blocks.push(SemanticBlock::Image {
                        image_id: img.image_id.clone(),
                        caption: img.caption.clone(),
                    });
                }
            }
            match b.kind {
                MergedKind::Heading(level) => {
                    if split_level != 0 && level == split_level {
                        if seen_chapter_heading {
                            chapter_no += 1;
                        }
                        seen_chapter_heading = true;
                    }
                    blocks.push(SemanticBlock::Heading {
                        level: level.clamp(1, 3),
                        text: normalize_prose_text(b.text.trim()),
                        page_idx,
                    })
                }
                MergedKind::Paragraph(kind) => blocks.push(SemanticBlock::Paragraph {
                    text: normalize_prose_text(b.text.trim()),
                    kind,
                }),
                MergedKind::Code => blocks.push(SemanticBlock::CodeBlock {
                    code: b.text.clone(),
                    language: None,
                }),
                MergedKind::MarginNote => blocks.push(SemanticBlock::MarginNote {
                    text: normalize_prose_text(b.text.trim()),
                }),
                MergedKind::TocEntry {
                    ref title,
                    ref page_label,
                    ref target_chapter,
                } => blocks.push(SemanticBlock::TocEntry {
                    title: title.clone(),
                    page_label: page_label.clone(),
                    target_chapter: target_chapter.clone(),
                }),
                MergedKind::List {
                    ordered,
                    ref items,
                } => blocks.push(SemanticBlock::List {
                    ordered,
                    items: items.clone(),
                }),
                MergedKind::Table {
                    ref headers,
                    ref rows,
                } => blocks.push(SemanticBlock::Table {
                    headers: headers.clone(),
                    rows: rows.clone(),
                }),
                MergedKind::Callout { ref text } => blocks.push(SemanticBlock::Callout {
                    title: None,
                    paragraphs: vec![text.clone()],
                }),
                MergedKind::FootnoteSection { ref notes } => {
                    let mut items = Vec::with_capacity(notes.len());
                    for (marker, text) in notes {
                        let counter = fn_counters.entry(chapter_no).or_insert(0usize);
                        *counter += 1;
                        items.push(FootnoteItem {
                            id: format!("fn-ch{chapter_no}-{counter}"),
                            marker: marker.clone(),
                            text: normalize_prose_text(text.trim()),
                        });
                    }
                    blocks.push(SemanticBlock::FootnoteSection { notes: items });
                }
            }
        }
        for (idx, img) in items {
            if idx >= page_blocks.len() {
                blocks.push(SemanticBlock::Image {
                    image_id: img.image_id.clone(),
                    caption: img.caption.clone(),
                });
            }
        }
    }
    // Preserve trailing profiler usage for API clarity.
    let _ = profiler;
    merge_adjacent_chapter_number_headings(&mut blocks);
    crate::ir::DocumentAST {
        page_count: pages.len(),
        blocks,
        bookmarks: bookmark_entries,
    }
}

struct ImageInsertion {
    image_id: String,
    caption: Option<String>,
}

fn image_insertion_index(page_blocks: &[&MergedBlock], img: &ImageRegion) -> usize {
    if page_blocks.is_empty() {
        return 0;
    }
    let img_y = img.bbox.y0;
    let img_cx = img.bbox.center_x();
    // Find the column whose bounds overlap the image's horizontal center most.
    let mut best_col: Option<(usize, f32)> = None;
    for b in page_blocks {
        let overlap = (b.column_right.min(img.bbox.x1) - b.column_left.max(img.bbox.x0)).max(0.0);
        if overlap > 0.0 {
            match best_col {
                Some((_, best)) if overlap <= best => {}
                _ => best_col = Some((b.column_id, overlap)),
            }
        }
    }
    if let Some((col, _)) = best_col {
        let mut first_after: Option<usize> = None;
        let mut last_in_col: Option<usize> = None;
        for (i, b) in page_blocks.iter().enumerate() {
            if b.column_id != col {
                continue;
            }
            last_in_col = Some(i);
            if first_after.is_none() && b.top_y > img_y {
                first_after = Some(i);
            }
        }
        if let Some(i) = first_after {
            return i;
        }
        if let Some(i) = last_in_col {
            return i + 1;
        }
    }
    // Fall back: insert before the first block starting below the image,
    // or at the end.
    let _ = img_cx;
    page_blocks
        .iter()
        .position(|b| b.top_y > img_y)
        .unwrap_or(page_blocks.len())
}

/// A non-prose semantic block (table / callout) extracted directly from page
/// geometry before paragraph merging.
#[derive(Debug, Clone)]
struct SemanticOverlay {
    page_idx: usize,
    top_y: f32,
    column_id: usize,
    column_left: f32,
    column_right: f32,
    font_size: f32,
    kind: MergedKind,
}

impl SemanticOverlay {
    fn into_merged(self) -> MergedBlock {
        let text = match &self.kind {
            MergedKind::Table { headers, .. } => headers.join("\t"),
            MergedKind::Callout { text } => text.clone(),
            _ => String::new(),
        };
        MergedBlock {
            kind: self.kind,
            text,
            page_idx: self.page_idx,
            indent: false,
            font_size: self.font_size,
            is_bold: false,
            is_monospace: false,
            column_id: self.column_id,
            column_left: self.column_left,
            column_right: self.column_right,
            top_y: self.top_y,
        }
    }
}

fn norm_center_inside(bbox: &NormRect, x: f32, y: f32) -> bool {
    x >= bbox.x0 - 0.002
        && x <= bbox.x1 + 0.002
        && y >= bbox.y0 - 0.002
        && y <= bbox.y1 + 0.002
}

/// Extract FillBox callouts: text lines whose centers lie inside a bordered /
/// shaded box are aggregated into a `Callout` block and removed from prose.
fn detect_callouts(
    page: &PageIR,
    lines: &[PhysicalLine],
) -> Vec<(FillBox, Vec<usize>, String)> {
    let mut results = Vec::new();
    let mut used: Vec<usize> = Vec::new();
    // Representative body column width on this page. XY-Cut leaves can shrink
    // around an isolated box, so take the widest leaf extent as the column
    // width reference.
    let page_col_width = lines
        .iter()
        .map(|l| l.column_right - l.column_left)
        .filter(|w| w.is_finite() && *w > 1e-4)
        .fold(0.0f32, f32::max);
    for fb in &page.fill_boxes {
        // Require an explicit visual treatment (shaded background or a full
        // border). A bare rectangle without either is not a callout.
        if !fb.is_shaded && !fb.has_border {
            continue;
        }
        let mut matched: Vec<usize> = Vec::new();
        for (idx, line) in lines.iter().enumerate() {
            if used.contains(&idx) || line.text.trim().is_empty() {
                continue;
            }
            if norm_center_inside(&fb.bbox, line.bbox.center_x(), line.bbox.center_y()) {
                matched.push(idx);
            }
        }
        if matched.is_empty() {
            continue;
        }
        // The box width must be 50%..=95% of the column width: narrow enough
        // to be a callout, not a full-page outer frame.
        let matched_width = matched
            .iter()
            .map(|&i| lines[i].column_right - lines[i].column_left)
            .filter(|w| w.is_finite() && *w > 1e-4)
            .fold(0.0f32, f32::max);
        let col_width = page_col_width.max(matched_width);
        if !(col_width.is_finite() && col_width > 1e-4) {
            continue;
        }
        let ratio = fb.bbox.width() / col_width;
        if !(0.50..=0.95).contains(&ratio) {
            continue;
        }
        matched.sort_by(|a, b| {
            lines[*a]
                .bbox
                .y0
                .partial_cmp(&lines[*b].bbox.y0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    lines[*a]
                        .bbox
                        .x0
                        .partial_cmp(&lines[*b].bbox.x0)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });
        let mut text = String::new();
        for &i in &matched {
            let t = lines[i].text.trim();
            if t.is_empty() {
                continue;
            }
            if text.is_empty() {
                text.push_str(t);
            } else {
                text = join_paragraph_text(&text, t);
            }
        }
        if text.is_empty() {
            continue;
        }
        used.extend(matched.iter().copied());
        results.push((fb.clone(), matched, normalize_prose_text(text.trim())));
    }
    results
}

fn dedup_sorted(mut values: Vec<f32>) -> Vec<f32> {
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    values.dedup_by(|a, b| (*a - *b).abs() < 0.004);
    values
}

/// Detect a wired grid table from horizontal + vertical vector rules.
fn detect_wired_table(page: &PageIR, spans: &[&TextSpan]) -> Option<(NormRect, Vec<String>, Vec<Vec<String>>)> {
    // Restrict grid rules to the vertical extent of the vertical rules so a
    // separate footnote rule lower on the page does not become a table row.
    let mut v_rules: Vec<&RuleLine> = page
        .rule_lines
        .iter()
        .filter(|r| r.orientation == LineOrientation::Vertical)
        .collect();
    if v_rules.is_empty() {
        return None;
    }
    // Keep the tallest/most extensive vertical-rule cluster.
    let v_y0 = v_rules
        .iter()
        .map(|r| r.bbox.y0)
        .fold(f32::INFINITY, f32::min);
    let v_y1 = v_rules
        .iter()
        .map(|r| r.bbox.y1)
        .fold(f32::NEG_INFINITY, f32::max);
    let pad = 0.01;
    v_rules.retain(|r| r.bbox.y0 <= v_y1 + pad && r.bbox.y1 >= v_y0 - pad);
    let mut h_ys: Vec<f32> = Vec::new();
    let mut v_xs: Vec<f32> = Vec::new();
    for rule in &page.rule_lines {
        match rule.orientation {
            LineOrientation::Horizontal => {
                let y = rule.bbox.center_y();
                if y >= v_y0 - pad && y <= v_y1 + pad {
                    h_ys.push(y);
                }
            }
            LineOrientation::Vertical => v_xs.push(rule.bbox.center_x()),
        }
    }
    let h_ys = dedup_sorted(h_ys);
    let v_xs = dedup_sorted(v_xs);
    // A closed rule grid must form at least 2 rows x 2 columns of regular cells.
    if h_ys.len() < 3 || v_xs.len() < 3 {
        return None;
    }
    let row_count = h_ys.len() - 1;
    let col_count = v_xs.len() - 1;
    if row_count < 2 || col_count < 2 {
        return None;
    }
    let mut grid: Vec<Vec<Vec<&TextSpan>>> = vec![vec![Vec::new(); col_count]; row_count];
    for s in spans {
        let cy = s.bbox.center_y();
        let cx = s.bbox.center_x();
        let Some(ri) = h_ys
            .windows(2)
            .position(|w| cy >= w[0] && cy <= w[1])
        else {
            continue;
        };
        let Some(ci) = v_xs
            .windows(2)
            .position(|w| cx >= w[0] && cx <= w[1])
        else {
            continue;
        };
        grid[ri][ci].push(s);
    }
    let mut table: Vec<Vec<String>> = Vec::with_capacity(row_count);
    let mut non_empty = 0usize;
    for row in &mut grid {
        let mut out_row = Vec::with_capacity(col_count);
        for cell in row.iter_mut() {
            cell.sort_by(|a, b| {
                a.bbox
                    .x0
                    .partial_cmp(&b.bbox.x0)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
            let text = cell
                .iter()
                .map(|s| s.text.trim())
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !text.is_empty() {
                non_empty += 1;
            }
            out_row.push(text);
        }
        table.push(out_row);
    }
    if non_empty < 2 || table.is_empty() || table[0].iter().all(|c| c.is_empty()) {
        return None;
    }
    let bbox = NormRect::new(
        v_xs[0],
        h_ys[0],
        *v_xs.last().unwrap(),
        *h_ys.last().unwrap(),
    );
    let headers = table.remove(0);
    Some((bbox, headers, table))
}

struct CellRow {
    spans: Vec<TextSpan>,
}

/// Detect an unwired / three-line table via aligned multi-column rows.
fn detect_aligned_table(
    spans: &[&TextSpan],
    region: Option<(f32, f32)>,
    min_cols: usize,
    min_rows: usize,
) -> Option<(NormRect, Vec<String>, Vec<Vec<String>>)> {
    let mut filtered: Vec<&TextSpan> = spans
        .iter()
        .copied()
        .filter(|s| {
            !s.text.trim().is_empty()
                && region
                    .map(|(y0, y1)| s.bbox.center_y() >= y0 - 0.002 && s.bbox.center_y() <= y1 + 0.002)
                    .unwrap_or(true)
        })
        .collect();
    if filtered.len() < min_cols * min_rows {
        return None;
    }
    filtered.sort_by(|a, b| {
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
    // Cluster spans into rows by vertical center.
    let mut rows: Vec<CellRow> = Vec::new();
    for s in filtered {
        let cy = s.bbox.center_y();
        if let Some(last) = rows.last_mut() {
            let last_cy = last
                .spans
                .iter()
                .map(|x| x.bbox.center_y())
                .sum::<f32>()
                / last.spans.len() as f32;
            let tol = last
                .spans
                .iter()
                .map(|x| x.bbox.height())
                .fold(s.bbox.height(), f32::min)
                .max(0.002)
                * 0.5;
            if (cy - last_cy).abs() <= tol {
                last.spans.push(s.clone());
                continue;
            }
        }
        rows.push(CellRow {
            spans: vec![s.clone()],
        });
    }
    for row in &mut rows {
        row.spans.sort_by(|a, b| {
            a.bbox
                .x0
                .partial_cmp(&b.bbox.x0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
    }
    // Qualifying rows: enough cells, every adjacent pair separated by a wide gap.
    let qualified: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            if row.spans.len() < min_cols {
                return false;
            }
            row.spans.windows(2).all(|w| {
                let gap = w[1].bbox.x0 - w[0].bbox.x1;
                let fh = w[0]
                    .bbox
                    .height()
                    .min(w[1].bbox.height())
                    .max(0.002);
                gap >= 1.8 * fh
            })
        })
        .map(|(i, _)| i)
        .collect();
    if qualified.len() < min_rows {
        return None;
    }
    // Find a consecutive run of rectangular rows with aligned column x0s.
    let mut best: Option<(Vec<usize>, usize)> = None; // (row indices, col count)
    let mut start = 0usize;
    while start < qualified.len() {
        let cols = rows[qualified[start]].spans.len();
        let mut end = start + 1;
        while end < qualified.len()
            && qualified[end] == qualified[end - 1] + 1
            && rows[qualified[end]].spans.len() == cols
        {
            end += 1;
        }
        let run = &qualified[start..end];
        if run.len() >= min_rows {
            let aligned = (0..cols).all(|c| {
                let xs: Vec<f32> = run.iter().map(|&ri| rows[ri].spans[c].bbox.x0).collect();
                let min = xs.iter().cloned().fold(f32::INFINITY, f32::min);
                let max = xs.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
                max - min < 0.01
            });
            if aligned && best.as_ref().map(|(r, _)| run.len() > r.len()).unwrap_or(true) {
                best = Some((run.to_vec(), cols));
            }
        }
        start = end;
    }
    let (run, cols) = best?;
    let mut table: Vec<Vec<String>> = Vec::with_capacity(run.len());
    let mut bbox = NormRect::new(1.0, 1.0, 0.0, 0.0);
    for &ri in &run {
        let mut out_row = Vec::with_capacity(cols);
        for s in &rows[ri].spans {
            bbox = NormRect::new(
                bbox.x0.min(s.bbox.x0),
                bbox.y0.min(s.bbox.y0),
                bbox.x1.max(s.bbox.x1),
                bbox.y1.max(s.bbox.y1),
            );
            out_row.push(s.text.trim().to_string());
        }
        table.push(out_row);
    }
    if table.is_empty() {
        return None;
    }
    let headers = table.remove(0);
    Some((bbox, headers, table))
}

fn detect_tables(
    page: &PageIR,
    spans: &[&TextSpan],
) -> Vec<(NormRect, Vec<String>, Vec<Vec<String>>)> {
    let mut out = Vec::new();
    if let Some(wired) = detect_wired_table(page, spans) {
        out.push(wired);
        return out;
    }
    // Pure-whitespace unwired table inference is intentionally disabled:
    // justified prose with wide inter-word gaps must never become a table.
    // Tables without vertical rules are supported only through an explicit
    // three-line vector rule set (top / header / bottom horizontal rules).
    let h_ys = dedup_sorted(
        page.rule_lines
            .iter()
            .filter(|r| r.orientation == LineOrientation::Horizontal)
            .map(|r| r.bbox.center_y())
            .collect(),
    );
    if h_ys.len() < 3 {
        return out;
    }
    let mut taken_boxes: Vec<NormRect> = Vec::new();
    for window in h_ys.windows(3) {
        if let Some(t) =
            detect_aligned_table(spans, Some((window[0], window[2])), 2, 2)
        {
            if taken_boxes.iter().all(|b| b.iou(&t.0) < 0.2) {
                taken_boxes.push(t.0);
                out.push(t);
            }
        }
    }
    out
}

/// Parse a leading footnote marker such as `1`, `1.`, `*`, `†`, `a)` and
/// return `(marker, remaining_text)`.
pub fn parse_footnote_marker(text: &str) -> Option<(String, String)> {
    let t = text.trim_start();
    if t.is_empty() {
        return None;
    }
    let mut chars = t.char_indices().peekable();
    let first = chars.peek().map(|(_, c)| *c)?;
    let (marker, rest_start) = if first.is_ascii_digit() {
        let mut end = 0usize;
        for (i, c) in t.char_indices() {
            if c.is_ascii_digit() {
                end = i + c.len_utf8();
            } else {
                break;
            }
        }
        if end == 0 || end > 4 {
            return None;
        }
        (t[..end].to_string(), end)
    } else if matches!(first, '*' | '†' | '‡')
        || (first.is_ascii_alphabetic() && t[first.len_utf8()..].starts_with(['.', ')']))
    {
        (first.to_string(), first.len_utf8())
    } else {
        return None;
    };
    let rest = &t[rest_start..];
    // Optional punctuation after numeric/alpha markers.
    let rest = if first.is_ascii_digit() || first.is_ascii_alphabetic() {
        rest.strip_prefix(['.', ')', '、']).unwrap_or(rest)
    } else {
        rest
    };
    // Must be followed by whitespace.
    let mut it = rest.char_indices();
    match it.next() {
        Some((_, c)) if c.is_whitespace() => {}
        _ => return None,
    }
    let content = rest.trim_start().to_string();
    if content.is_empty() {
        return None;
    }
    Some((marker, content))
}

fn build_footnote_items(lines: &[&PhysicalLine]) -> Vec<(String, String)> {
    let mut sorted: Vec<&PhysicalLine> = lines.to_vec();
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
    let mut notes: Vec<(String, String)> = Vec::new();
    for line in sorted {
        let text = line.text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some((marker, content)) = parse_footnote_marker(text) {
            notes.push((marker, content));
        } else if let Some(last) = notes.last_mut() {
            last.1 = join_paragraph_text(&last.1, text);
        } else {
            notes.push((String::new(), text.to_string()));
        }
    }
    notes
}

/// Strip overlay regions (tables / callouts / footnotes) from physical lines
/// and return overlays + remaining body lines.
fn extract_page_overlays(
    page: &PageIR,
    lines: Vec<PhysicalLine>,
    body_fs: f32,
) -> (Vec<SemanticOverlay>, Vec<PhysicalLine>) {
    let mut overlays: Vec<SemanticOverlay> = Vec::new();
    let mut mask = vec![false; lines.len()];

    // Footnotes: bottom-band / below-bottom-rule small-font lines.
    let fn_lines: Vec<&PhysicalLine> = lines
        .iter()
        .filter(|l| l.is_footnote && !l.text.trim().is_empty())
        .collect();
    if !fn_lines.is_empty() {
        let notes = build_footnote_items(&fn_lines);
        if !notes.is_empty() {
            for (i, l) in lines.iter().enumerate() {
                if l.is_footnote && !l.text.trim().is_empty() {
                    mask[i] = true;
                }
            }
            let first = fn_lines[0];
            overlays.push(SemanticOverlay {
                page_idx: page.page_index,
                top_y: first.bbox.y0,
                column_id: first.column_id,
                column_left: first.column_left,
                column_right: first.column_right,
                font_size: first.font_size,
                kind: MergedKind::FootnoteSection { notes },
            });
        }
    }

    let callouts = detect_callouts(page, &lines);
    let mut callout_boxes: Vec<NormRect> = Vec::new();
    for (fb, matched, text) in callouts {
        for &i in &matched {
            mask[i] = true;
        }
        callout_boxes.push(fb.bbox);
        let first = &lines[matched[0]];
        overlays.push(SemanticOverlay {
            page_idx: page.page_index,
            top_y: fb.bbox.y0,
            column_id: first.column_id,
            column_left: first.column_left,
            column_right: first.column_right,
            font_size: first.font_size.max(body_fs),
            kind: MergedKind::Callout { text },
        });
    }

    let all_spans: Vec<&TextSpan> = page.spans().collect();
    let spans: Vec<&TextSpan> = all_spans
        .into_iter()
        .filter(|s| {
            !callout_boxes
                .iter()
                .any(|b| norm_center_inside(b, s.bbox.center_x(), s.bbox.center_y()))
        })
        .collect();
    for (bbox, headers, rows) in detect_tables(page, &spans) {
        let mut matched_any = false;
        let mut template: Option<(usize, f32, f32, f32)> = None;
        for (i, line) in lines.iter().enumerate() {
            if mask[i] {
                continue;
            }
            if norm_center_inside(&bbox, line.bbox.center_x(), line.bbox.center_y()) {
                mask[i] = true;
                matched_any = true;
                if template.is_none() {
                    template = Some((
                        line.column_id,
                        line.column_left,
                        line.column_right,
                        line.font_size,
                    ));
                }
            }
        }
        let _ = matched_any;
        let (column_id, column_left, column_right, font_size) =
            template.unwrap_or((0, bbox.x0, bbox.x1, body_fs));
        overlays.push(SemanticOverlay {
            page_idx: page.page_index,
            top_y: bbox.y0,
            column_id,
            column_left,
            column_right,
            font_size,
            kind: MergedKind::Table { headers, rows },
        });
    }

    let remaining: Vec<PhysicalLine> = lines
        .into_iter()
        .enumerate()
        .filter_map(|(i, l)| if mask[i] { None } else { Some(l) })
        .collect();
    (overlays, remaining)
}

/// Run the complete layout reconstruction pipeline on filtered pages:
/// header/footer filter → XY-cut order → typography profile → paragraph merge
/// → semantic AST with image placement & caption binding.
pub fn reconstruct_pages(pages: &[PageIR], mode: LayoutMode) -> ReconciledLayout {
    reconstruct_pages_with_bookmarks(pages, mode, &[])
}

/// Like [`reconstruct_pages`], but with native PDF bookmarks supplied as the
/// authoritative heading/TOC source. When at least 3 valid bookmarks exist,
/// font-size/bold heading inference is completely disabled.
pub fn reconstruct_pages_with_bookmarks(
    pages: &[PageIR],
    mode: LayoutMode,
    bookmarks: &[BookmarkEntry],
) -> ReconciledLayout {
    if pages.is_empty() {
        return ReconciledLayout::default();
    }
    let bookmark_mode = has_authoritative_bookmarks(bookmarks, pages.len());
    let filter = crate::header_footer::HeaderFooterFilter::detect(pages);
    let filtered = filter.filter_book(pages);

    // Pass 1: whole-book layout priors (content box, gutter prior, indent).
    let book_model = BookLayoutProfiler::analyze(&filtered);
    let gutter_prior = book_model.gutter_prior;
    let effective_mode = if mode == LayoutMode::Auto && book_model.single_column_lock {
        LayoutMode::Single
    } else {
        mode
    };

    // Pass 2: XY-cut ordering per page + caption binding and image collection.
    let mut sorted_lines: Vec<Vec<PhysicalLine>> = Vec::with_capacity(filtered.len());
    let mut all_lines: Vec<PhysicalLine> = Vec::new();
    // First collect sorted lines without caption handling.
    for page in &filtered {
        let lines = sort_page_with_prior(page, effective_mode, gutter_prior);
        sorted_lines.push(lines);
    }
    all_lines.extend(sorted_lines.iter().flatten().cloned());
    let profiler = TypographyProfiler::from_lines(&all_lines);

    // Caption pass + build PageLayoutInputs.
    let mut inputs: Vec<PageLayoutInput> = Vec::with_capacity(filtered.len());
    let mut page_images: Vec<Vec<(ImageRegion, Option<String>)>> =
        Vec::with_capacity(filtered.len());
    let mut captions_all: Vec<BoundCaption> = Vec::new();
    let mut semantic_overlays: Vec<SemanticOverlay> = Vec::new();
    for (i, page) in filtered.iter().enumerate() {
        let mut lines = std::mem::take(&mut sorted_lines[i]);
        let mut images: Vec<(ImageRegion, usize)> = Vec::new();
        let mut order = 0usize;
        for elem in &page.elements {
            if let RawElement::ImageRegion(img) = elem {
                images.push((img.clone(), order));
                order += 1;
            }
        }
        let consumed = detect_page_captions(&lines, &images, profiler.body_font_size);
        // Map image -> caption by proximity (the consumed index is the closest
        // below/above candidate for some image; bind it to the nearest image).
        let mut image_captions: Vec<Option<String>> = vec![None; images.len()];
        for (line_idx, cap_text) in &consumed {
            let line = &lines[*line_idx];
            let mut best: Option<(usize, f32)> = None;
            for (img_idx, (img, _)) in images.iter().enumerate() {
                if image_captions[img_idx].is_some() {
                    continue;
                }
                let below = (line.bbox.y0 - img.bbox.y1).abs();
                let above = (img.bbox.y0 - line.bbox.y1).abs();
                let d = below.min(above);
                if d <= 0.07
                    && img.bbox.x_overlap(&line.bbox) > 0.05
                    && best.map(|(_, bd)| d < bd).unwrap_or(true)
                {
                    best = Some((img_idx, d));
                }
            }
            if let Some((img_idx, _)) = best {
                image_captions[img_idx] = Some(cap_text.clone());
                captions_all.push(BoundCaption {
                    image_id: images[img_idx].0.image_id.clone(),
                    caption: cap_text.clone(),
                    image_bbox: images[img_idx].0.bbox,
                });
            }
        }
        // Remove consumed caption lines.
        let mut consumed_indices: Vec<usize> = consumed.iter().map(|(i, _)| *i).collect();
        consumed_indices.sort_unstable();
        consumed_indices.dedup();
        for idx in consumed_indices.into_iter().rev() {
            if idx < lines.len() {
                lines.remove(idx);
            }
        }
        let mut page_img_list: Vec<(ImageRegion, Option<String>)> = Vec::new();
        for (img_idx, (img, _)) in images.into_iter().enumerate() {
            page_img_list.push((img, image_captions[img_idx].clone()));
        }
        page_images.push(page_img_list);
        let (overlays, remaining_lines) =
            extract_page_overlays(page, lines, profiler.body_font_size);
        semantic_overlays.extend(overlays);
        inputs.push(PageLayoutInput {
            page_index: page.page_index,
            page_width_pt: page.width_pt.max(1.0),
            page_height_pt: page.height_pt.max(1.0),
            lines: remaining_lines,
        });
    }
    let merger = ParagraphMerger::with_heading_inference(&profiler, !bookmark_mode);
    let mut merged = merger.merge(&inputs);
    for overlay in semantic_overlays {
        let block = overlay.into_merged();
        let pos = merged
            .iter()
            .position(|b| b.page_idx > block.page_idx || (b.page_idx == block.page_idx && b.top_y > block.top_y))
            .unwrap_or(merged.len());
        merged.insert(pos, block);
    }
    let ast = map_to_ast(&filtered, &merged, &profiler, &page_images, bookmarks);
    ReconciledLayout {
        ast,
        profiler,
        captions: captions_all,
    }
}

/// Convert text spans of a single page directly into semantic blocks (helper
/// for tests).
pub fn raw_page_to_ast(page: &PageIR, mode: LayoutMode) -> crate::ir::DocumentAST {
    reconstruct_pages(std::slice::from_ref(page), mode).ast
}

/// Ensure a span's text is trimmed (placeholder for future inline semantics).
pub fn cleaned_span_text(span: &TextSpan) -> String {
    span.text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::NormRect;
    use crate::ir::{ExtractSource, PageIR, RawElement};

    fn span(text: &str, bbox: (f32, f32, f32, f32), font_size: f32, bold: bool) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: NormRect::new(bbox.0, bbox.1, bbox.2, bbox.3),
            font_size,
            is_bold: bold,
            is_monospace: false,
            font_name: String::new(),
            source: ExtractSource::Vector,
        }
    }

    fn mono_span(text: &str, bbox: (f32, f32, f32, f32)) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: NormRect::new(bbox.0, bbox.1, bbox.2, bbox.3),
            font_size: 10.0,
            is_bold: false,
            is_monospace: true,
            font_name: "Courier New".into(),
            source: ExtractSource::Vector,
        }
    }

    #[test]
    fn t701_isolated_chapter_number_bookmark_merges_with_same_page_title() {
        let bookmarks = vec![
            BookmarkEntry {
                title: "9 PREVIOUS".into(),
                level: 1,
                page_index: 441,
            },
            BookmarkEntry {
                title: "10".into(),
                level: 2,
                page_index: 442,
            },
            BookmarkEntry {
                title: "TCP TIMERS".into(),
                level: 1,
                page_index: 442,
            },
            BookmarkEntry {
                title: "11 NEXT".into(),
                level: 1,
                page_index: 443,
            },
        ];
        let merged = merge_bookmark_entries(&bookmarks);
        assert_eq!(merged.len(), 3, "{merged:?}");
        assert_eq!(merged[1].title, "10 TCP TIMERS");
        assert_eq!(merged[1].page_index, 442);
        assert_eq!(merged[1].level, 1);

        // Also verify the block-level post-pass for inferred headings.
        let mut blocks = vec![
            SemanticBlock::Heading {
                level: 2,
                text: "10".into(),
                page_idx: 442,
            },
            SemanticBlock::Heading {
                level: 1,
                text: "TCP TIMERS".into(),
                page_idx: 442,
            },
        ];
        merge_adjacent_chapter_number_headings(&mut blocks);
        assert_eq!(
            blocks,
            vec![SemanticBlock::Heading {
                level: 1,
                text: "10 TCP TIMERS".into(),
                page_idx: 442,
            }]
        );
    }

    #[test]
    fn t702_leaderless_printed_toc_builds_ordered_toc_entries() {
        let mut elements = Vec::new();
        for i in 0..8 {
            let y = 0.12 + i as f32 * 0.035;
            elements.push(RawElement::TextSpan(span(
                &format!("18.{} Network layer topic", i + 1),
                (0.10, y, 0.55, y + 16.0 / 800.0),
                12.0,
                false,
            )));
            elements.push(RawElement::TextSpan(span(
                &format!("{}", 705 + i),
                (0.82, y + 4.0 / 800.0, 0.90, y + 20.0 / 800.0),
                12.0,
                false,
            )));
        }
        let page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        let entries: Vec<(String, String)> = ast
            .blocks
            .iter()
            .filter_map(|b| match b {
                SemanticBlock::TocEntry {
                    title, page_label, ..
                } => Some((title.clone(), page_label.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(entries.len(), 8, "{:?}", ast.blocks);
        for (i, (title, label)) in entries.iter().enumerate() {
            assert_eq!(title, &format!("18.{} Network layer topic", i + 1));
            assert_eq!(label, &format!("{}", 705 + i));
        }
    }

    #[test]
    fn technical_sample_preserves_code_indentation_and_maps_semantics() {
        // Page is 600x800pt; 12pt body => line height 0.015. 10pt monospace
        // code line: height 0.0125, char advance 0.6*10/600 = 0.01.
        let mut elements = vec![
            RawElement::TextSpan(span("Chapter 1 Rust", (0.1, 0.05, 0.6, 0.05 + 24.0 / 800.0), 24.0, true)),
            RawElement::TextSpan(span(
                "This chapter introduces Rust code blocks.",
                (0.1, 0.12, 0.9, 0.12 + 12.0 / 800.0),
                12.0,
                false,
            )),
        ];
        let h = 10.0 / 800.0;
        let cw = 10.0 * 0.6 / 600.0;
        let y0 = 0.20;
        let code = [
            ("fn main() {", 0),
            ("let x = 1;", 4),
            ("if x > 0 {", 4),
            ("println!(\"{}\", x);", 8),
            ("}", 4),
            ("}", 0),
        ];
        for (i, (text, indent)) in code.iter().enumerate() {
            let y = y0 + i as f32 * h * 1.2;
            elements.push(RawElement::TextSpan(mono_span(
                text,
                (0.1 + *indent as f32 * cw, y, 0.7, y + h),
            )));
        }
        let page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        let layout = reconstruct_pages(&[page], LayoutMode::Auto);
        let ast = layout.ast;
        assert!(matches!(ast.blocks[0], SemanticBlock::Heading { level: 1, .. }), "{:?}", ast.blocks);
        assert!(matches!(ast.blocks[1], SemanticBlock::Paragraph { .. }));
        match &ast.blocks[2] {
            SemanticBlock::CodeBlock { code, .. } => {
                let expected = "fn main() {\n    let x = 1;\n    if x > 0 {\n        println!(\"{}\", x);\n    }\n}";
                assert_eq!(code, expected);
            }
            other => panic!("expected code block, got {other:?}"),
        }
    }

    #[test]
    fn single_column_page_with_small_header_and_signature_keeps_all_body_lines() {
        // Mirrors a real acknowledgements page: roman page number top-left,
        // small-caps running header top-right, justified body, right-aligned
        // signature. A naive gutter guess must not drop spanner body lines and
        // the small header must be filtered even on a single page.
        let body = [
            "Writing a book was never even in my wildest dreams.",
            "The opportunity came by chance and then it became my choice.",
            "I have a couple of people to thank with whom my words fall short.",
            "It was solely his brainchild which he shared with me selflessly.",
        ];
        let mut elements = vec![
            RawElement::TextSpan(TextSpan {
                text: "xxviii".into(),
                bbox: NormRect::new(0.05, 0.056, 0.10, 0.068),
                font_size: 9.0,
                is_bold: false,
                is_monospace: false,
                font_name: "Times".into(),
                source: ExtractSource::Vector,
            }),
            RawElement::TextSpan(TextSpan {
                text: "ACKNOWLEDGMENTS".into(),
                bbox: NormRect::new(0.75, 0.058, 0.91, 0.068),
                font_size: 7.5,
                is_bold: false,
                is_monospace: false,
                font_name: "Times".into(),
                source: ExtractSource::Vector,
            }),
        ];
        for (i, line) in body.iter().enumerate() {
            let y = 0.11 + i as f32 * 0.017;
            elements.push(RawElement::TextSpan(TextSpan {
                text: (*line).into(),
                bbox: NormRect::new(0.20, y, 0.91, y + 0.013),
                font_size: 10.0,
                is_bold: false,
                is_monospace: false,
                font_name: "Times".into(),
                source: ExtractSource::Vector,
            }));
        }
        elements.push(RawElement::TextSpan(TextSpan {
            text: "M. A. V.".into(),
            bbox: NormRect::new(0.84, 0.20, 0.91, 0.213),
            font_size: 10.0,
            is_bold: false,
            is_monospace: false,
            font_name: "Times".into(),
            source: ExtractSource::Vector,
        }));
        let page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        let layout = reconstruct_pages(&[page], LayoutMode::Auto);
        let texts: Vec<String> = layout
            .ast
            .blocks
            .iter()
            .filter_map(|b| match b {
                SemanticBlock::Paragraph { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let joined = texts.join("\n");
        assert!(!joined.contains("xxviii"), "{joined}");
        assert!(!joined.contains("ACKNOWLEDGMENTS"), "{joined}");
        for line in body {
            assert!(joined.contains(line), "missing line {line:?} in {joined}");
        }
        assert!(joined.contains("M. A. V."), "{joined}");
    }

    #[test]
    fn image_regions_become_figure_blocks_with_bound_captions() {
        let mut elements = vec![
            RawElement::TextSpan(span("Before figure paragraph.", (0.1, 0.10, 0.9, 0.10 + 12.0 / 800.0), 12.0, false)),
            RawElement::ImageRegion(ImageRegion {
                bbox: NormRect::new(0.2, 0.20, 0.8, 0.50),
                image_id: "img-p0-1".into(),
            }),
            RawElement::TextSpan(span("图 1-1 系统架构示意图", (0.30, 0.515, 0.70, 0.515 + 10.0 / 800.0), 10.0, false)),
            RawElement::TextSpan(span("After figure paragraph.", (0.1, 0.60, 0.9, 0.60 + 12.0 / 800.0), 12.0, false)),
        ];
        let _ = &mut elements;
        let page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        let layout = reconstruct_pages(&[page], LayoutMode::Auto);
        let ast = layout.ast;
        let images: Vec<&SemanticBlock> = ast
            .blocks
            .iter()
            .filter(|b| matches!(b, SemanticBlock::Image { .. }))
            .collect();
        assert_eq!(images.len(), 1, "{:?}", ast.blocks);
        match images[0] {
            SemanticBlock::Image { image_id, caption } => {
                assert_eq!(image_id, "img-p0-1");
                assert_eq!(caption.as_deref(), Some("图 1-1 系统架构示意图"));
            }
            _ => unreachable!(),
        }
        // Caption was consumed, so it doesn't appear as a paragraph.
        let paragraphs: Vec<String> = ast
            .blocks
            .iter()
            .filter_map(|b| match b {
                SemanticBlock::Paragraph { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            paragraphs,
            vec!["Before figure paragraph.", "After figure paragraph."]
        );
        // Image appears between the two paragraphs.
        let img_pos = ast.blocks.iter().position(|b| matches!(b, SemanticBlock::Image { .. })).unwrap();
        let before_pos = ast.blocks.iter().position(|b| matches!(b, SemanticBlock::Paragraph { text, .. } if text.starts_with("Before"))).unwrap();
        let after_pos = ast.blocks.iter().position(|b| matches!(b, SemanticBlock::Paragraph { text, .. } if text.starts_with("After"))).unwrap();
        assert!(before_pos < img_pos && img_pos < after_pos, "{:?}", ast.blocks);
        assert_eq!(layout.captions.len(), 1);
    }

    #[test]
    fn two_column_academic_page_maps_reading_order_to_ast() {
        let p = |text: &str, x0: f32, y0: f32, x1: f32| {
            RawElement::TextSpan(span(
                text,
                (x0, y0, x1, y0 + 12.0 / 800.0),
                12.0,
                false,
            ))
        };
        let mut elements = vec![RawElement::TextSpan(span(
            "A Two Column Paper",
            (0.15, 0.05, 0.85, 0.05 + 20.0 / 800.0),
            20.0,
            true,
        ))];
        for i in 0..4 {
            let y = 0.15 + i as f32 * 0.025;
            elements.push(p(&format!("Left column sentence number {i}."), 0.08, y, 0.46));
            elements.push(p(&format!("Right column sentence number {i}."), 0.55, y, 0.92));
        }
        let page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        let texts: Vec<String> = ast
            .blocks
            .iter()
            .filter_map(|b| match b {
                SemanticBlock::Heading { text, .. } => Some(format!("H:{text}")),
                SemanticBlock::Paragraph { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        let joined = texts.join("|");
        let idx_l0 = joined.find("Left column sentence number 0").unwrap();
        let idx_l3 = joined.find("Left column sentence number 3").unwrap();
        let idx_r0 = joined.find("Right column sentence number 0").unwrap();
        let idx_r3 = joined.find("Right column sentence number 3").unwrap();
        assert!(idx_l0 < idx_l3 && idx_l3 < idx_r0 && idx_r0 < idx_r3, "{joined}");
    }

    #[test]
    fn wired_rule_grid_becomes_table_block() {
        let cell = |text: &str, x0: f32, y0: f32| {
            RawElement::TextSpan(span(
                text,
                (x0, y0, x0 + 0.08, y0 + 0.014),
                10.0,
                false,
            ))
        };
        let elements = vec![
            cell("Name", 0.12, 0.205),
            cell("Value", 0.52, 0.205),
            cell("Alpha", 0.12, 0.27),
            cell("1", 0.52, 0.27),
            cell("Beta", 0.12, 0.35),
            cell("2", 0.52, 0.35),
            RawElement::TextSpan(span(
                "Paragraph after the table.",
                (0.1, 0.60, 0.8, 0.615),
                12.0,
                false,
            )),
        ];
        let mut page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        for y in [0.20, 0.24, 0.32, 0.40] {
            page.rule_lines.push(RuleLine {
                bbox: NormRect::new(0.1, y, 0.9, y + 0.003),
                orientation: LineOrientation::Horizontal,
            });
        }
        for x in [0.10, 0.50, 0.90] {
            page.rule_lines.push(RuleLine {
                bbox: NormRect::new(x, 0.20, x + 0.003, 0.40),
                orientation: LineOrientation::Vertical,
            });
        }
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        let table = ast
            .blocks
            .iter()
            .find_map(|b| match b {
                SemanticBlock::Table { headers, rows } => Some((headers.clone(), rows.clone())),
                _ => None,
            })
            .expect("table block");
        assert_eq!(table.0, vec!["Name", "Value"]);
        assert_eq!(table.1.len(), 2, "{:?}", table.1);
        assert_eq!(table.1[0], vec!["Alpha", "1"]);
        assert_eq!(table.1[1], vec!["Beta", "2"]);
        assert!(ast.blocks.iter().any(|b| matches!(
            b,
            SemanticBlock::Paragraph { text, .. } if text.contains("Paragraph after")
        )));
    }

    #[test]
    fn aligned_wide_gap_rows_are_not_inferred_as_table_without_rules() {
        let cell = |text: &str, x0: f32, y0: f32| {
            RawElement::TextSpan(span(
                text,
                (x0, y0, x0 + 0.08, y0 + 0.014),
                10.0,
                false,
            ))
        };
        let elements = vec![
            RawElement::TextSpan(span(
                "Body text before the suspicious aligned rows.",
                (0.1, 0.10, 0.8, 0.115),
                12.0,
                false,
            )),
            cell("ColA", 0.10, 0.20),
            cell("ColB", 0.40, 0.20),
            cell("ColC", 0.70, 0.20),
            cell("a1", 0.10, 0.25),
            cell("b1", 0.40, 0.25),
            cell("c1", 0.70, 0.25),
            cell("a2", 0.10, 0.30),
            cell("b2", 0.40, 0.30),
            cell("c2", 0.70, 0.30),
        ];
        let page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        assert!(
            !ast.blocks
                .iter()
                .any(|b| matches!(b, SemanticBlock::Table { .. })),
            "whitespace-only alignment must not become a table: {:?}",
            ast.blocks
        );
    }

    #[test]
    fn three_line_rule_table_is_detected_but_whitespace_is_not() {
        let cell = |text: &str, x0: f32, y0: f32| {
            RawElement::TextSpan(span(
                text,
                (x0, y0, x0 + 0.08, y0 + 0.014),
                10.0,
                false,
            ))
        };
        let elements = vec![
            cell("ColA", 0.10, 0.22),
            cell("ColB", 0.50, 0.22),
            cell("a1", 0.10, 0.30),
            cell("b1", 0.50, 0.30),
            cell("a2", 0.10, 0.38),
            cell("b2", 0.50, 0.38),
            RawElement::TextSpan(span(
                "A regular body paragraph after the three line table that is long enough to be prose.",
                (0.1, 0.55, 0.85, 0.565),
                12.0,
                false,
            )),
        ];
        let mut page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        for y in [0.20, 0.26, 0.42] {
            page.rule_lines.push(RuleLine {
                bbox: NormRect::new(0.1, y, 0.9, y + 0.003),
                orientation: LineOrientation::Horizontal,
            });
        }
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        let table = ast
            .blocks
            .iter()
            .find_map(|b| match b {
                SemanticBlock::Table { headers, rows } => Some((headers.clone(), rows.clone())),
                _ => None,
            })
            .expect("three-line table");
        assert_eq!(table.0, vec!["ColA", "ColB"]);
        assert_eq!(table.1.len(), 2, "{:?}", table.1);
    }

    #[test]
    fn full_width_page_frame_is_not_a_callout() {
        let elements = vec![
            RawElement::TextSpan(span(
                "Regular body text inside a decorative page frame.",
                (0.12, 0.20, 0.88, 0.215),
                12.0,
                false,
            )),
            RawElement::TextSpan(span(
                "Another body line keeps the frame from being a callout.",
                (0.12, 0.25, 0.88, 0.265),
                12.0,
                false,
            )),
        ];
        let page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            fill_boxes: vec![FillBox {
                bbox: NormRect::new(0.02, 0.02, 0.98, 0.98),
                has_border: true,
                is_shaded: false,
            }],
            ..Default::default()
        };
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        assert!(!ast
            .blocks
            .iter()
            .any(|b| matches!(b, SemanticBlock::Callout { .. })));
    }

    #[test]
    fn fill_box_text_becomes_callout_not_prose() {
        let elements = vec![
            RawElement::TextSpan(span(
                "Outside paragraph before.",
                (0.1, 0.10, 0.8, 0.115),
                12.0,
                false,
            )),
            RawElement::TextSpan(span(
                "Note: keep this together",
                (0.15, 0.52, 0.72, 0.535),
                11.0,
                false,
            )),
            RawElement::TextSpan(span(
                "inside the shaded box.",
                (0.15, 0.55, 0.72, 0.565),
                11.0,
                false,
            )),
            RawElement::TextSpan(span(
                "Outside paragraph after.",
                (0.1, 0.75, 0.8, 0.765),
                12.0,
                false,
            )),
        ];
        let page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            fill_boxes: vec![FillBox {
                // 0.63 wide inside the 0.70-wide single-column body = 90%.
                bbox: NormRect::new(0.12, 0.48, 0.75, 0.62),
                has_border: true,
                is_shaded: true,
            }],
            ..Default::default()
        };
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        let callout = ast
            .blocks
            .iter()
            .find_map(|b| match b {
                SemanticBlock::Callout { paragraphs, .. } => Some(paragraphs.join(" ")),
                _ => None,
            })
            .expect("callout block");
        assert!(callout.contains("Note: keep this together"), "{callout}");
        assert!(callout.contains("inside the shaded box"), "{callout}");
        let prose: Vec<String> = ast
            .blocks
            .iter()
            .filter_map(|b| match b {
                SemanticBlock::Paragraph { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert!(prose.iter().any(|t| t.contains("Outside paragraph before")));
        assert!(prose.iter().any(|t| t.contains("Outside paragraph after")));
        assert!(
            !prose.iter().any(|t| t.contains("keep this together")),
            "{prose:?}"
        );
    }

    #[test]
    fn bottom_rule_footnotes_become_footnote_section_with_chapter_ids() {
        let elements = vec![
            RawElement::TextSpan(span(
                "Chapter One",
                (0.1, 0.08, 0.6, 0.08 + 20.0 / 800.0),
                20.0,
                true,
            )),
            RawElement::TextSpan(span(
                "This is a sufficiently long body paragraph line for typography profiling so that the body font size clearly dominates every footnote run on the page.",
                (0.1, 0.20, 0.9, 0.20 + 12.0 / 800.0),
                12.0,
                false,
            )),
            RawElement::TextSpan(span(
                "1 First footnote text that",
                (0.1, 0.82, 0.7, 0.82 + 8.0 / 800.0),
                8.0,
                false,
            )),
            RawElement::TextSpan(span(
                "continues on the next line.",
                (0.12, 0.835, 0.7, 0.835 + 8.0 / 800.0),
                8.0,
                false,
            )),
            RawElement::TextSpan(span(
                "2 Second footnote.",
                (0.1, 0.85, 0.7, 0.85 + 8.0 / 800.0),
                8.0,
                false,
            )),
        ];
        let mut page = PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        };
        page.rule_lines.push(RuleLine {
            bbox: NormRect::new(0.1, 0.78, 0.9, 0.782),
            orientation: LineOrientation::Horizontal,
        });
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        let notes = ast
            .blocks
            .iter()
            .find_map(|b| match b {
                SemanticBlock::FootnoteSection { notes } => Some(notes.clone()),
                _ => None,
            })
            .expect("footnote section");
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert_eq!(notes[0].id, "fn-ch1-1");
        assert_eq!(notes[0].marker, "1");
        assert!(notes[0].text.contains("First footnote text"), "{notes:?}");
        assert!(notes[0].text.contains("continues"), "{notes:?}");
        assert_eq!(notes[1].id, "fn-ch1-2");
        assert_eq!(notes[1].marker, "2");
        // Footnote text must not leak into body paragraphs.
        assert!(!ast.blocks.iter().any(|b| matches!(
            b,
            SemanticBlock::Paragraph { text, .. } if text.contains("Second footnote")
        )));
    }
}
