//! Adapter from PaddleOCR output ([`OcrPageResult`]) to the unified Layout IR
//! (`PageIR` with `ExtractSource::Ocr` spans).
//!
//! Includes line-height clustering to smooth detection-box jitter and image
//! region filtering so text detected inside illustrations is discarded.

use std::collections::HashMap;

use layout_ir::{ExtractSource, ImageRegion, NormRect, PageIR, RawElement, TextSpan};

use crate::ocr_engine::OcrPageResult;

/// Page dimensions needed to normalize OCR pixel boxes: raster dimensions in
/// pixels and the corresponding page size in PDF points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OcrPageDims {
    pub width_px: f32,
    pub height_px: f32,
    pub width_pt: f32,
    pub height_pt: f32,
}

impl OcrPageDims {
    /// Derive pixel dimensions from PDF points at a given DPI.
    pub fn from_points(width_pt: f32, height_pt: f32, dpi: u32) -> Self {
        let scale = dpi.max(1) as f32 / 72.0;
        Self {
            width_px: (width_pt * scale).max(1.0),
            height_px: (height_pt * scale).max(1.0),
            width_pt,
            height_pt,
        }
    }
}

/// Convert one OCR page result into `PageIR`.
///
/// * boxes are normalized to `[0, 1]` and clamped;
/// * `font_size` is the box height scaled to PDF points;
/// * spans whose center lies inside an `ImageRegion` (or that are mostly
///   covered by one) are filtered out to avoid OCR garbage from illustrations;
/// * line heights are clustered on the page to smooth detection jitter.
pub fn ocr_result_to_page_ir(
    result: &OcrPageResult,
    dims: OcrPageDims,
    page_index: usize,
    image_regions: &[ImageRegion],
) -> PageIR {
    let width_px = dims.width_px.max(1.0);
    let height_px = dims.height_px.max(1.0);
    let mut spans: Vec<TextSpan> = Vec::new();
    for b in &result.boxes {
        let text = b.text.trim();
        if text.is_empty() {
            continue;
        }
        if !(b.x0.is_finite()
            && b.y0.is_finite()
            && b.x1.is_finite()
            && b.y1.is_finite())
        {
            continue;
        }
        let bbox = NormRect::from_abs(b.x0, b.y0, b.x1, b.y1, width_px, height_px);
        if bbox.area() <= 0.0 {
            continue;
        }
        // Illustration protection: drop text that sits inside an image region.
        if image_regions
            .iter()
            .any(|img| image_covers_span(&img.bbox, &bbox))
        {
            continue;
        }
        let font_size = (bbox.height() * dims.height_pt.max(1.0)).max(1.0);
        spans.push(TextSpan {
            text: text.to_string(),
            bbox,
            font_size,
            is_bold: false,
            is_monospace: false,
            font_name: String::new(),
            source: ExtractSource::Ocr,
        });
    }

    // Smooth line-height jitter within this page.
    let heights: Vec<f32> = spans.iter().map(|s| s.font_size).collect();
    if heights.len() >= 2 {
        let centers = cluster_1d(&heights, 3);
        for span in &mut spans {
            if let Some(center) = nearest_center(&centers, span.font_size) {
                span.font_size = center;
            }
        }
    }

    let mut elements: Vec<RawElement> = spans.into_iter().map(RawElement::TextSpan).collect();
    for img in image_regions {
        elements.push(RawElement::ImageRegion(img.clone()));
    }

    PageIR {
        page_index,
        width_pt: dims.width_pt,
        height_pt: dims.height_pt,
        elements,
        ..Default::default()
    }
}

/// Smooth OCR box heights across the whole book by clustering all OCR span
/// font sizes and snapping each to its cluster center. Useful when page-level
/// clusters differ slightly across scanned pages.
pub fn stabilize_ocr_heights(pages: &mut [PageIR]) {
    let mut all: Vec<f32> = Vec::new();
    for page in pages.iter() {
        for span in page.spans() {
            if span.source == ExtractSource::Ocr && span.font_size > 0.0 {
                all.push(span.font_size);
            }
        }
    }
    if all.len() < 2 {
        return;
    }
    let centers = cluster_1d(&all, 3);
    for page in pages.iter_mut() {
        for elem in &mut page.elements {
            if let RawElement::TextSpan(span) = elem {
                if span.source == ExtractSource::Ocr {
                    if let Some(center) = nearest_center(&centers, span.font_size) {
                        span.font_size = center;
                    }
                }
            }
        }
    }
}

/// Whether an image region covers an OCR text span enough to discard it.
fn image_covers_span(image: &NormRect, span: &NormRect) -> bool {
    let cx = span.center_x();
    let cy = span.center_y();
    if image.contains_point(cx, cy) {
        return true;
    }
    image.overlap_ratio_of(span) >= 0.5
}

fn nearest_center(centers: &[f32], value: f32) -> Option<f32> {
    centers
        .iter()
        .copied()
        .min_by(|a, b| {
            (value - *a)
                .abs()
                .partial_cmp(&(value - *b).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

/// Deterministic 1-D k-means returning sorted cluster centers.
fn cluster_1d(values: &[f32], max_k: usize) -> Vec<f32> {
    let mut sorted: Vec<f32> = values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .collect();
    if sorted.is_empty() {
        return Vec::new();
    }
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    // Merge near-identical values so k does not exceed distinct buckets.
    let mut distinct: Vec<f32> = Vec::new();
    for v in &sorted {
        if distinct
            .last()
            .map(|last| (*v - *last).abs() > 0.25)
            .unwrap_or(true)
        {
            distinct.push(*v);
        }
    }
    let k = distinct.len().min(max_k.max(1));
    // Initialize centers evenly across the sorted distinct values.
    let mut centers: Vec<f32> = (0..k)
        .map(|i| {
            let idx = if k == 1 {
                0
            } else {
                (i * (sorted.len() - 1)) / (k - 1).max(1)
            };
            sorted[idx]
        })
        .collect();
    for _ in 0..16 {
        let mut sums = vec![0.0f32; k];
        let mut counts = vec![0usize; k];
        for v in &sorted {
            let mut best = 0usize;
            let mut best_d = f32::INFINITY;
            for (i, c) in centers.iter().enumerate() {
                let d = (*v - *c).abs();
                if d < best_d {
                    best_d = d;
                    best = i;
                }
            }
            sums[best] += *v;
            counts[best] += 1;
        }
        let mut changed = false;
        let mut next: Vec<f32> = Vec::with_capacity(k);
        for i in 0..k {
            let mean = if counts[i] > 0 {
                sums[i] / counts[i] as f32
            } else {
                centers[i]
            };
            if (mean - centers[i]).abs() > 1e-4 {
                changed = true;
            }
            next.push(mean);
        }
        centers = next;
        if !changed {
            break;
        }
    }
    // Drop near-identical centers, then merge centers within 12% of each
    // other so small detection jitter does not form separate "font sizes".
    centers.retain(|c| c.is_finite());
    centers.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let mut merged: Vec<f32> = Vec::new();
    for c in centers {
        if let Some(last) = merged.last_mut() {
            if (*last - c).abs() <= last.abs().max(1e-3) * 0.12 {
                *last = (*last + c) * 0.5;
                continue;
            }
        }
        merged.push(c);
    }
    merged
}

/// Cluster OCR box heights directly (exposed for tests / callers that work
/// with raw OCR boxes before building `PageIR`).
pub fn cluster_line_heights(heights: &[f32]) -> Vec<f32> {
    cluster_1d(heights, 3)
}

/// Histogram-like helper: count occurrences per cluster center for debugging.
#[allow(dead_code)]
pub fn height_cluster_counts(heights: &[f32]) -> HashMap<usize, usize> {
    let centers = cluster_line_heights(heights);
    let mut out = HashMap::new();
    for (idx, _) in centers.iter().enumerate() {
        out.insert(idx, 0);
    }
    for h in heights {
        if let Some(c) = nearest_center(&centers, *h) {
            let idx = centers
                .iter()
                .position(|x| (*x - c).abs() < 1e-4)
                .unwrap_or(0);
            *out.entry(idx).or_insert(0) += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr_engine::OcrTextBox;

    fn tb(x0: f32, y0: f32, x1: f32, y1: f32, text: &str) -> OcrTextBox {
        OcrTextBox {
            x0,
            y0,
            x1,
            y1,
            text: text.to_string(),
            confidence: 0.99,
        }
    }

    #[test]
    fn ocr_boxes_map_to_normalized_spans_with_point_font_size() {
        let result = OcrPageResult {
            text: "Line one\nLine two".into(),
            boxes: vec![
                tb(0.0, 0.0, 1240.0, 40.0, "Line one"),
                tb(0.0, 60.0, 1240.0, 100.0, "Line two"),
            ],
        };
        let dims = OcrPageDims::from_points(612.0, 792.0, 250);
        let ir = ocr_result_to_page_ir(&result, dims, 0, &[]);
        assert_eq!(ir.page_index, 0);
        assert!((ir.width_pt - 612.0).abs() < 1e-4);
        let spans: Vec<_> = ir.spans().collect();
        assert_eq!(spans.len(), 2);
        for s in &spans {
            assert_eq!(s.source, ExtractSource::Ocr);
            assert!((s.font_size - 40.0 * 792.0 / (792.0 * 250.0 / 72.0)).abs() < 0.05);
            assert!(s.bbox.x0 >= 0.0 && s.bbox.x1 <= 1.0);
            assert!(s.bbox.y0 >= 0.0 && s.bbox.y1 <= 1.0);
        }
    }

    #[test]
    fn out_of_bounds_boxes_are_clamped_without_panic() {
        let result = OcrPageResult {
            text: "x".into(),
            boxes: vec![
                tb(-100.0, -50.0, 99999.0, 99999.0, "oversized"),
                tb(10.0, 10.0, 10.0, 10.0, "degenerate"),
                tb(f32::NAN, 0.0, 10.0, 10.0, "nan"),
            ],
        };
        let dims = OcrPageDims::from_points(600.0, 800.0, 150);
        let ir = ocr_result_to_page_ir(&result, dims, 0, &[]);
        let spans: Vec<_> = ir.spans().collect();
        // oversized clamped to unit, degenerate & NaN dropped
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].bbox, NormRect::unit());
    }

    #[test]
    fn image_regions_filter_out_ocr_text_inside_illustrations() {
        let dims = OcrPageDims::from_points(600.0, 800.0, 100);
        // Pixel space 833x1111. Box inside image area (0..400, 0..400 px).
        let result = OcrPageResult {
            text: "figure label\nbody text".into(),
            boxes: vec![
                tb(50.0, 50.0, 350.0, 90.0, "figure label"),
                tb(50.0, 700.0, 350.0, 740.0, "body text"),
            ],
        };
        let image = ImageRegion {
            bbox: NormRect::new(0.0, 0.0, 0.5, 0.4),
            image_id: "img-p0-1".into(),
        };
        let ir = ocr_result_to_page_ir(&result, dims, 0, &[image]);
        let texts: Vec<_> = ir.spans().map(|s| s.text.as_str()).collect();
        assert_eq!(texts, vec!["body text"]);
        assert_eq!(ir.image_regions().count(), 1);
    }

    #[test]
    fn height_jitter_is_smoothed_by_clustering() {
        // Three body lines with slightly different detection heights.
        let result = OcrPageResult {
            text: "a\nb\nc\nd".into(),
            boxes: vec![
                tb(0.0, 0.0, 500.0, 30.0, "a"),
                tb(0.0, 100.0, 500.0, 131.0, "b"),
                tb(0.0, 200.0, 500.0, 229.0, "c"),
                tb(0.0, 300.0, 500.0, 190.0, "d"), // huge heading-ish box
            ],
        };
        let dims = OcrPageDims::from_points(500.0, 1000.0, 100);
        let ir = ocr_result_to_page_ir(&result, dims, 0, &[]);
        let sizes: Vec<f32> = ir.spans().map(|s| s.font_size).collect();
        // First three should be equal after clustering.
        assert!((sizes[0] - sizes[1]).abs() < 1e-4, "{sizes:?}");
        assert!((sizes[1] - sizes[2]).abs() < 1e-4, "{sizes:?}");
        // Big heading distinct.
        assert!(sizes[3] > sizes[0] * 2.0, "{sizes:?}");
    }

    #[test]
    fn whole_book_height_stabilization_snaps_pages_together() {
        let mk = |page_index: usize, h_px: f32| PageIR {
            page_index,
            width_pt: 600.0,
            height_pt: 800.0,
            elements: vec![RawElement::TextSpan(TextSpan {
                text: "x".into(),
                bbox: NormRect::new(0.1, 0.1, 0.9, 0.1 + h_px / 1000.0),
                font_size: h_px * 0.8,
                is_bold: false,
                is_monospace: false,
                font_name: String::new(),
                source: ExtractSource::Ocr,
            })],
            ..Default::default()
        };
        let mut pages = vec![mk(0, 20.0), mk(1, 21.0), mk(2, 20.5), mk(3, 60.0)];
        stabilize_ocr_heights(&mut pages);
        let s0 = pages[0].spans().next().unwrap().font_size;
        let s1 = pages[1].spans().next().unwrap().font_size;
        let s2 = pages[2].spans().next().unwrap().font_size;
        let s3 = pages[3].spans().next().unwrap().font_size;
        assert!((s0 - s1).abs() < 1e-4);
        assert!((s0 - s2).abs() < 1e-4);
        assert!(s3 > s0 * 2.0);
    }
}
