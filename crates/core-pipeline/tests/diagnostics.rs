//! T-601: reproducible diagnostic pipeline for V1.2.1 heuristic misjudgement
//! investigation.
//!
//! Real-world PDFs are not checked into this repository, so the fixtures below
//! synthesize the representative page classes recorded in `problems/`:
//! * a single-column book whose centered pages must not be split into columns;
//! * justified prose lines with wide inter-word gaps that must not become a
//!   borderless `<table>`;
//! * a two-column paper with a mid-page full-width spanner;
//! * caption-heavy pages whose large figure captions must not become headings;
//! * a page-level border box that must not become a `<blockquote>`.
//!
//! The summary printed by `cargo test --test diagnostics -- --nocapture`
//! matches the diagnostic dump produced by `--dump-layout-ir` /
//! `--dump-debug-pages` for the same PageIR inputs.

use std::collections::BTreeMap;

use layout_ir::{
    reconstruct_pages, sort_page, BookLayoutProfiler, ExtractSource, FillBox, LayoutMode, NormRect,
    PageIR, RawElement, SemanticBlock, TextSpan,
};

fn span(text: &str, x0: f32, y0: f32, x1: f32, y1: f32, fs: f32) -> RawElement {
    RawElement::TextSpan(TextSpan {
        text: text.to_string(),
        bbox: NormRect::new(x0, y0, x1, y1),
        font_size: fs,
        is_bold: false,
        is_monospace: false,
        font_name: "Times".into(),
        source: ExtractSource::Vector,
    })
}

fn bold_span(text: &str, x0: f32, y0: f32, x1: f32, y1: f32, fs: f32) -> RawElement {
    match span(text, x0, y0, x1, y1, fs) {
        RawElement::TextSpan(mut s) => {
            s.is_bold = true;
            RawElement::TextSpan(s)
        }
        other => other,
    }
}

fn page(index: usize, elements: Vec<RawElement>) -> PageIR {
    PageIR {
        page_index: index,
        width_pt: 600.0,
        height_pt: 800.0,
        elements,
        ..Default::default()
    }
}

/// Full-width justified prose lines (single-column book pages).
fn prose_page(index: usize) -> PageIR {
    let mut elements = Vec::new();
    for i in 0..12 {
        let y = 0.12 + i as f32 * 0.03;
        elements.push(span(
            "A long justified prose line that spans the full text column width and ends normally.",
            0.1,
            y,
            0.9,
            y + 0.012,
            12.0,
        ));
    }
    page(index, elements)
}

/// Single-column centered page alternating around the midline.
fn centered_page(index: usize) -> PageIR {
    let mut elements = Vec::new();
    let lines = [
        "Press Operating Committee",
        "Chair",
        "Linda Shafer",
        "James Conrad",
        "IEEE Computer Society Publications",
        "A short centered dedication",
        "To everyone who reads",
    ];
    for (i, text) in lines.iter().enumerate() {
        let y = 0.15 + i as f32 * 0.05;
        // Narrow centered lines that alternate sides of the page midline:
        // a local XY-Cut sees a "gutter" at 0.5, but the book is single-column.
        if i % 2 == 0 {
            elements.push(span(text, 0.16, y, 0.48, y + 0.014, 12.0));
        } else {
            elements.push(span(text, 0.52, y, 0.84, y + 0.014, 12.0));
        }
    }
    page(index, elements)
}

/// Justified prose whose wide word gaps are split into aligned "columns".
fn wide_gap_prose_page(index: usize) -> PageIR {
    let mut elements = vec![span(
        "Normal body prose before the suspicious block.",
        0.1,
        0.08,
        0.9,
        0.095,
        12.0,
    )];
    let rows = [
        ("The quick brown fox jumps", "over the lazy dog", 0.24, 0.28, 0.40, 0.60, 0.80),
        ("broad justified spacing", "between every word", 0.30, 0.28, 0.40, 0.62, 0.86),
        ("because the typesetter", "stretched all gaps", 0.36, 0.27, 0.40, 0.61, 0.85),
        ("until the paragraph", "touches both margins.", 0.42, 0.29, 0.40, 0.63, 0.88),
    ];
    for (a, c, y, x1, x2a, x2b, x3) in rows {
        // Three spans per row separated by wide gaps, aligned column starts.
        elements.push(span(a, 0.1, y, x1, y + 0.012, 12.0));
        elements.push(span(c, x2a, y, x2b, y + 0.012, 12.0));
        elements.push(span("end", 0.93, y, 0.99, y + 0.012, 12.0));
        let _ = x3;
    }
    page(index, elements)
}

/// Caption-heavy page: oversized figure captions should not become headings.
fn caption_noise_page(index: usize) -> PageIR {
    let mut elements = Vec::new();
    elements.push(span(
        "Body prose that fills the column width so the twelve point font stays dominant across this page.",
        0.1,
        0.10,
        0.9,
        0.115,
        12.0,
    ));
    let captions = [
        "Figure 1: Overall architecture of the proposed system",
        "Table 2: Comparison of throughput across all workloads",
        "图 3 系统总体结构示意图",
    ];
    for (i, cap) in captions.iter().enumerate() {
        let y = 0.30 + i as f32 * 0.12;
        elements.push(bold_span(cap, 0.15, y, 0.85, y + 0.02, 20.0));
    }
    page(index, elements)
}

/// Two-column paper with a full-width title and a mid-page cross-column banner.
fn two_column_spanner_page(index: usize) -> PageIR {
    let mut elements = vec![span(
        "A Full Width Paper Title Across Both Columns",
        0.15,
        0.06,
        0.85,
        0.085,
        20.0,
    )];
    for i in 0..4 {
        let y = 0.15 + i as f32 * 0.05;
        elements.push(span(&format!("Left column body line number {i}."), 0.08, y, 0.46, y + 0.014, 12.0));
        elements.push(span(&format!("Right column body line number {i}."), 0.54, y, 0.92, y + 0.014, 12.0));
    }
    // Cross-column banner in the middle of the columns.
    elements.push(span(
        "Table 1: Across-column comparison banner spanning both text columns",
        0.08,
        0.36,
        0.92,
        0.38,
        11.0,
    ));
    for i in 0..4 {
        let y = 0.42 + i as f32 * 0.05;
        elements.push(span(&format!("Lower left column body line {i}."), 0.08, y, 0.46, y + 0.014, 12.0));
        elements.push(span(&format!("Lower right column body line {i}."), 0.54, y, 0.92, y + 0.014, 12.0));
    }
    page(index, elements)
}

/// A full-page decorative border box enclosing all body text.
fn page_border_callout_page(index: usize) -> PageIR {
    let mut elements = Vec::new();
    for i in 0..8 {
        let y = 0.12 + i as f32 * 0.04;
        elements.push(span(
            "Ordinary body prose inside a full page decorative border.",
            0.12,
            y,
            0.88,
            y + 0.014,
            12.0,
        ));
    }
    let mut p = page(index, elements);
    p.fill_boxes.push(FillBox {
        bbox: NormRect::new(0.02, 0.02, 0.98, 0.98),
        has_border: true,
        is_shaded: false,
    });
    p
}

/// Effective number of side-by-side text columns on a page: the maximum
/// number of vertically overlapping lines whose horizontal extents are
/// disjoint (spanners do not count as extra columns).
fn column_total(page: &PageIR, mode: LayoutMode) -> usize {
    let lines = sort_page(page, mode);
    // Bounds of every XY-cut leaf (column_id), excluding full-width spanners.
    let mut bounds: BTreeMap<usize, (f32, f32)> = BTreeMap::new();
    for l in &lines {
        let e = bounds
            .entry(l.column_id)
            .or_insert((f32::INFINITY, f32::NEG_INFINITY));
        e.0 = e.0.min(l.bbox.x0);
        e.1 = e.1.max(l.bbox.x1);
    }
    let mut intervals: Vec<(f32, f32)> = bounds
        .into_values()
        .filter(|(x0, x1)| x1 - x0 < 0.70)
        .collect();
    if intervals.is_empty() {
        return 1;
    }
    intervals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut clusters: Vec<(f32, f32)> = Vec::new();
    for (x0, x1) in intervals {
        if let Some(last) = clusters.last_mut() {
            if x0 <= last.1 - 0.02 {
                last.1 = last.1.max(x1);
                continue;
            }
        }
        clusters.push((x0, x1));
    }
    clusters.len().max(1)
}

#[derive(Debug, Default)]
struct DiagnosticSummary {
    heading_total: usize,
    headings_top20: Vec<String>,
    table_count: usize,
    callout_count: usize,
    list_count: usize,
    margin_note_count: usize,
    columns_per_page: Vec<usize>,
    table_paragraph_leaks: usize,
}

fn summarize(pages: &[PageIR]) -> DiagnosticSummary {
    let layout = reconstruct_pages(pages, LayoutMode::Auto);
    let ast = &layout.ast;
    let model = BookLayoutProfiler::analyze(pages);
    let effective_mode = if model.single_column_lock {
        LayoutMode::Single
    } else {
        LayoutMode::Auto
    };
    let mut s = DiagnosticSummary {
        columns_per_page: pages
            .iter()
            .map(|p| column_total(p, effective_mode))
            .collect(),
        ..Default::default()
    };
    for block in &ast.blocks {
        match block {
            SemanticBlock::Heading { text, .. } => {
                s.heading_total += 1;
                if s.headings_top20.len() < 20 {
                    s.headings_top20.push(text.clone());
                }
            }
            SemanticBlock::Table { .. } => {
                if layout.ast.blocks.iter().any(|b| matches!(b, SemanticBlock::Paragraph { .. })) {
                    s.table_paragraph_leaks += 1;
                }
                s.table_count += 1;
            }
            SemanticBlock::Callout { .. } => s.callout_count += 1,
            SemanticBlock::List { .. } => s.list_count += 1,
            SemanticBlock::MarginNote { .. } => s.margin_note_count += 1,
            _ => {}
        }
    }
    s
}

fn diagnostic_fixture() -> Vec<PageIR> {
    let mut pages = Vec::new();
    let mut idx = 0usize;
    for _ in 0..4 {
        pages.push(prose_page(idx));
        idx += 1;
    }
    pages.push(centered_page(idx));
    idx += 1;
    pages.push(wide_gap_prose_page(idx));
    idx += 1;
    pages.push(caption_noise_page(idx));
    idx += 1;
    pages.push(two_column_spanner_page(idx));
    idx += 1;
    pages.push(page_border_callout_page(idx));
    pages
}

#[test]
fn diagnostic_summary_is_reproducible_and_exposes_misjudgement_distribution() {
    let pages = diagnostic_fixture();
    let first = summarize(&pages);
    let second = summarize(&pages);
    println!("=== coni-pdf-to-epub V1.2.1 diagnostic summary ===");
    println!("Heading total: {}", first.heading_total);
    for (i, h) in first.headings_top20.iter().enumerate() {
        println!("  H#{:02}: {}", i + 1, h);
    }
    println!("Table: {}", first.table_count);
    println!("Callout: {}", first.callout_count);
    println!("List: {}", first.list_count);
    println!("MarginNote: {}", first.margin_note_count);
    println!("Columns per page (XY-Cut): {:?}", first.columns_per_page);
    println!("Table blocks on mixed prose pages: {}", first.table_paragraph_leaks);

    // Reproducibility: two runs over the same IR must yield identical stats.
    assert_eq!(first.heading_total, second.heading_total);
    assert_eq!(first.headings_top20, second.headings_top20);
    assert_eq!(first.table_count, second.table_count);
    assert_eq!(first.callout_count, second.callout_count);
    assert_eq!(first.list_count, second.list_count);
    assert_eq!(first.margin_note_count, second.margin_note_count);
    assert_eq!(first.columns_per_page, second.columns_per_page);

    // Fixture shape: all 9 pages are represented.
    assert_eq!(first.columns_per_page.len(), pages.len());
    assert!(first.columns_per_page.iter().all(|c| *c >= 1));
    // Two-column fixture must expose the two-column reading order.
    let two_col_page = pages
        .iter()
        .find(|p| {
            p.elements.iter().any(|e| matches!(
                e,
                RawElement::TextSpan(s) if s.text.contains("Full Width Paper Title")
            ))
        })
        .expect("two-column fixture page");
    let two_col = sort_page(two_col_page, LayoutMode::Auto);
    let left_first = two_col
        .iter()
        .position(|l| l.text.contains("Left column body line number 0"))
        .unwrap();
    let right_first = two_col
        .iter()
        .position(|l| l.text.contains("Right column body line number 0"))
        .unwrap();
    let left_lower = two_col
        .iter()
        .position(|l| l.text.contains("Lower left column body line 0"))
        .unwrap();
    assert!(left_first < right_first, "left column before right column");
    assert!(right_first < left_lower, "upper columns before lower block");

    // Every block in the AST is a semantic block (no panic / drop).
    let layout = reconstruct_pages(&pages, LayoutMode::Auto);
    assert_eq!(layout.ast.page_count, pages.len());
    let _ = BTreeMap::<String, usize>::new();
}

/// Snapshot of the V1.2.1 target invariants for the diagnostic fixture. This
/// acts as the acceptance gate: after the heuristic fixes, single-column
/// pages stay single column, justified prose is never a borderless table,
/// oversized captions are not headings, and page borders are not callouts.
#[test]
fn diagnostic_target_invariants() {
    let pages = diagnostic_fixture();
    let model = BookLayoutProfiler::analyze(&pages);
    assert!(model.single_column_lock, "fixture should lock as single-column book");
    let s = summarize(&pages);
    // Single-column pages (0..=4) must stay one column.
    assert!(
        s.columns_per_page[..5].iter().all(|c| *c == 1),
        "single-column pages split: {:?}",
        s.columns_per_page
    );
    // Two-column page with mid-page spanner must be read as left/right bands
    // when the book itself is not locked into single-column mode.
    assert!(
        column_total(&pages[7], LayoutMode::Auto) >= 2,
        "two-column spanner page did not split: {:?}",
        column_total(&pages[7], LayoutMode::Auto)
    );
    // No borderless wide-gap table on the justified prose page.
    assert_eq!(s.table_count, 0, "unexpected table detection");
    // Full-page decorative border must not be treated as a callout.
    assert_eq!(s.callout_count, 0, "page border became callout");
    // Figure/table captions must not become headings in the fallback path.
    assert!(
        s.headings_top20.iter().all(|h| !h.to_ascii_lowercase().starts_with("figure")
            && !h.to_ascii_lowercase().starts_with("table")
            && !h.starts_with('图')
            && !h.starts_with('表')),
        "caption noise became headings: {:?}",
        s.headings_top20
    );
    // Only the legitimate full-width paper title may remain as a heading.
    assert!(s.heading_total <= 1, "unexpected headings: {:?}", s.headings_top20);
}
