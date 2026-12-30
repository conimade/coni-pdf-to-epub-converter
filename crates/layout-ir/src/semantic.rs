//! Semantic block mapping: merged geometry blocks + images → `DocumentAST`.

use crate::ir::{ImageRegion, PageIR, PhysicalLine, RawElement, SemanticBlock, TextSpan};
use crate::paragraph::{
    normalize_prose_text, MergedBlock, MergedKind, PageLayoutInput, ParagraphMerger,
};
use crate::typography::TypographyProfiler;
use crate::xycut::{sort_page, LayoutMode};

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
            let gap = if below_gap >= -0.01 && below_gap <= 0.06 {
                below_gap
            } else if above_gap >= -0.01 && above_gap <= 0.03 {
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

/// Map merged blocks to semantic blocks. Images are interleaved per page by
/// their vertical/column position, with bound captions attached.
pub fn map_to_ast(
    pages: &[PageIR],
    merged: &[MergedBlock],
    profiler: &TypographyProfiler,
    page_images: &[Vec<(ImageRegion, Option<String>)>],
) -> crate::ir::DocumentAST {
    let mut blocks: Vec<SemanticBlock> = Vec::new();
    let mut emitted_pages: Vec<usize> = Vec::new();
    for (pos, page) in pages.iter().enumerate() {
        let page_idx = page.page_index;
        // Merged blocks belonging to this page (they are already in reading order).
        let page_blocks: Vec<&MergedBlock> = merged
            .iter()
            .filter(|b| b.page_idx == page_idx)
            .collect();
        let images = page_images.get(pos).cloned().unwrap_or_default();
        if page_blocks.is_empty() && images.is_empty() {
            continue;
        }
        if !emitted_pages.contains(&page_idx) {
            if !emitted_pages.is_empty() {
                blocks.push(SemanticBlock::PageBreak);
            }
            emitted_pages.push(page_idx);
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
                MergedKind::Heading(level) => blocks.push(SemanticBlock::Heading {
                    level: level.clamp(1, 3),
                    text: normalize_prose_text(b.text.trim()),
                    page_idx,
                }),
                MergedKind::Paragraph => blocks.push(SemanticBlock::Paragraph {
                    text: normalize_prose_text(b.text.trim()),
                }),
                MergedKind::Code => blocks.push(SemanticBlock::CodeBlock {
                    code: b.text.clone(),
                }),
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
    crate::ir::DocumentAST {
        page_count: pages.len(),
        blocks,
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

/// Run the complete layout reconstruction pipeline on filtered pages:
/// header/footer filter → XY-cut order → typography profile → paragraph merge
/// → semantic AST with image placement & caption binding.
pub fn reconstruct_pages(pages: &[PageIR], mode: LayoutMode) -> ReconciledLayout {
    if pages.is_empty() {
        return ReconciledLayout::default();
    }
    let filter = crate::header_footer::HeaderFooterFilter::detect(pages);
    let filtered = filter.filter_book(pages);

    // Pass 1: XY-cut ordering per page + caption binding and image collection.
    let mut sorted_lines: Vec<Vec<PhysicalLine>> = Vec::with_capacity(filtered.len());
    let mut all_lines: Vec<PhysicalLine> = Vec::new();
    // First collect sorted lines without caption handling.
    for page in &filtered {
        let lines = sort_page(page, mode);
        sorted_lines.push(lines);
    }
    all_lines.extend(sorted_lines.iter().flatten().cloned());
    let profiler = TypographyProfiler::from_lines(&all_lines);

    // Caption pass + build PageLayoutInputs.
    let mut inputs: Vec<PageLayoutInput> = Vec::with_capacity(filtered.len());
    let mut page_images: Vec<Vec<(ImageRegion, Option<String>)>> =
        Vec::with_capacity(filtered.len());
    let mut captions_all: Vec<BoundCaption> = Vec::new();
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
                if d <= 0.07 && img.bbox.x_overlap(&line.bbox) > 0.05 {
                    if best.map(|(_, bd)| d < bd).unwrap_or(true) {
                        best = Some((img_idx, d));
                    }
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
        inputs.push(PageLayoutInput {
            page_index: page.page_index,
            page_width_pt: page.width_pt.max(1.0),
            page_height_pt: page.height_pt.max(1.0),
            lines,
        });
    }
    let merger = ParagraphMerger::new(&profiler);
    let merged = merger.merge(&inputs);
    let ast = map_to_ast(&filtered, &merged, &profiler, &page_images);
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
        };
        let layout = reconstruct_pages(&[page], LayoutMode::Auto);
        let ast = layout.ast;
        assert!(matches!(ast.blocks[0], SemanticBlock::Heading { level: 1, .. }), "{:?}", ast.blocks);
        assert!(matches!(ast.blocks[1], SemanticBlock::Paragraph { .. }));
        match &ast.blocks[2] {
            SemanticBlock::CodeBlock { code } => {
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
        };
        let layout = reconstruct_pages(&[page], LayoutMode::Auto);
        let texts: Vec<String> = layout
            .ast
            .blocks
            .iter()
            .filter_map(|b| match b {
                SemanticBlock::Paragraph { text } => Some(text.clone()),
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
                SemanticBlock::Paragraph { text } => Some(text.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            paragraphs,
            vec!["Before figure paragraph.", "After figure paragraph."]
        );
        // Image appears between the two paragraphs.
        let img_pos = ast.blocks.iter().position(|b| matches!(b, SemanticBlock::Image { .. })).unwrap();
        let before_pos = ast.blocks.iter().position(|b| matches!(b, SemanticBlock::Paragraph { text } if text.starts_with("Before"))).unwrap();
        let after_pos = ast.blocks.iter().position(|b| matches!(b, SemanticBlock::Paragraph { text } if text.starts_with("After"))).unwrap();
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
        };
        let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
        let texts: Vec<String> = ast
            .blocks
            .iter()
            .filter_map(|b| match b {
                SemanticBlock::Heading { text, .. } => Some(format!("H:{text}")),
                SemanticBlock::Paragraph { text } => Some(text.clone()),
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
}
