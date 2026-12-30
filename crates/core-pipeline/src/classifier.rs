//! Per-page automatic route classifier.
//!
//! Heuristic rule chain (target < 2ms/page):
//! 1. Garbled Unicode ratio > 15% (and > 10 chars) → [`ScanReason::BrokenUnicode`]
//! 2. Valid chars < 20 and image coverage > 50% → [`ScanReason::LowTextHighImage`]
//! 3. Valid chars == 0 and path objects > 500 → [`ScanReason::VectorOutlinedPath`]
//! 4. Page 0 with zero valid chars and visible content → [`PageRoute::ImagePage`]
//!    (book cover / title image; never run OCR on it)
//! 5. Zero valid chars but visible rendered content → [`PageRoute::ImagePage`]
//! 6. Zero valid chars and blank rendering → [`PageRoute::Blank`]
//! 7. Otherwise → [`PageRoute::VectorText`]

use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use crate::model::{ConversionMode, PageRoute, ScanReason};

/// Threshold constants for the classifier.
pub const MIN_CHARS_FOR_GARBLED_CHECK: usize = 10;
pub const GARBLED_RATIO_THRESHOLD: f32 = 0.15;
pub const LOW_TEXT_CHAR_THRESHOLD: usize = 20;
pub const HIGH_IMAGE_RATIO_THRESHOLD: f32 = 0.50;
pub const OUTLINED_PATH_THRESHOLD: usize = 500;
/// Minimum fraction of non-white pixels in the rendered page for a zero-text
/// page to be treated as an image page instead of a blank page.
pub const NON_BLANK_INK_THRESHOLD: f32 = 0.002;
/// Thumbnail max size used for the blank-page ink probe.
const INK_PROBE_MAX_SIZE: i32 = 128;
/// RGB channel threshold below which a pixel counts as ink (non-white).
const INK_PIXEL_THRESHOLD: u8 = 245;

/// Measured page features consumed by the heuristic rules.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PageFeatures {
    /// Number of non-whitespace characters (including garbled ones).
    pub valid_chars: usize,
    /// Number of U+FFFD replacement chars or private-use-area chars.
    pub garbled_chars: usize,
    /// Union area of image bounding boxes divided by page area (0.0..=1.0+).
    pub image_ratio: f32,
    /// Number of path objects on the page.
    pub path_count: usize,
    /// Number of image objects on the page.
    pub image_count: usize,
    /// Fraction of non-white pixels in a small rendered thumbnail. Only
    /// computed for pages without extractable text (used to distinguish
    /// truly blank pages from image/vector-only cover pages).
    pub ink_ratio: f32,
}

/// Stateless classifier facade.
pub struct PageClassifier;

impl PageClassifier {
    /// Extract classification features from a live PDF page.
    pub fn extract_features<'a>(page: &'a PdfPage<'a>) -> PageFeatures {
        let page_w = page.width().value.max(1.0);
        let page_h = page.height().value.max(1.0);

        let mut valid_chars = 0usize;
        let mut garbled_chars = 0usize;
        if let Ok(text) = page.text() {
            for ch in text.chars().iter() {
                if let Some(c) = ch.unicode_char() {
                    if c.is_whitespace() {
                        continue;
                    }
                    valid_chars += 1;
                    if is_garbled(c) {
                        garbled_chars += 1;
                    }
                } else {
                    let v = ch.unicode_value();
                    if v == 0xFFFD {
                        valid_chars += 1;
                        garbled_chars += 1;
                    }
                }
            }
        }

        let mut path_count = 0usize;
        let mut image_count = 0usize;
        let mut rects: Vec<(f32, f32, f32, f32)> = Vec::new();
        let objects = page.objects();
        for obj in objects.iter() {
            if obj.as_path_object().is_some() {
                path_count += 1;
            }
            if let Some(img) = obj.as_image_object() {
                image_count += 1;
                if let Ok(q) = img.bounds() {
                    let l = q.left().value.clamp(0.0, page_w);
                    let r = q.right().value.clamp(0.0, page_w);
                    let b = q.bottom().value.clamp(0.0, page_h);
                    let t = q.top().value.clamp(0.0, page_h);
                    if r > l && t > b {
                        rects.push((l, b, r, t));
                    }
                }
            }
        }

        let image_ratio = (union_area(&rects) / (page_w as f64 * page_h as f64)) as f32;
        // Only probe rendered pixels for pages with no extractable text: this
        // is the only case where blank vs. image-only can be confused (e.g.
        // cover/title pages whose bitmap lives inside a Form XObject).
        let ink_ratio = if valid_chars == 0 {
            measure_ink_ratio(page).unwrap_or(0.0)
        } else {
            0.0
        };
        PageFeatures {
            valid_chars,
            garbled_chars,
            image_ratio,
            path_count,
            image_count,
            ink_ratio,
        }
    }

    /// Classify a live PDF page.
    pub fn classify_page<'a>(page: &'a PdfPage<'a>) -> PageRoute {
        Self::classify_features(&Self::extract_features(page))
    }

    /// Classify a live PDF page using its 0-based page index. The first page is
    /// treated as a cover: when it has no extractable text and visible content
    /// it is routed to [`PageRoute::ImagePage`] instead of OCR, even when a
    /// full-page bitmap makes it look like a scanned page.
    pub fn classify_page_at<'a>(page: &'a PdfPage<'a>, page_index: usize) -> PageRoute {
        Self::classify_features_at(&Self::extract_features(page), page_index)
    }

    /// Like [`Self::classify_features`] but aware of the page index.
    pub fn classify_features_at(f: &PageFeatures, page_index: usize) -> PageRoute {
        if page_index == 0
            && f.valid_chars < LOW_TEXT_CHAR_THRESHOLD
            && (f.image_ratio > HIGH_IMAGE_RATIO_THRESHOLD
                || (f.valid_chars == 0 && f.ink_ratio >= NON_BLANK_INK_THRESHOLD))
        {
            return PageRoute::ImagePage;
        }
        Self::classify_features(f)
    }

    /// Pure classification rule chain on pre-computed features (easy to unit test).
    pub fn classify_features(f: &PageFeatures) -> PageRoute {
        // Rule 1: broken Unicode mapping.
        if f.valid_chars > MIN_CHARS_FOR_GARBLED_CHECK
            && (f.garbled_chars as f32 / f.valid_chars as f32) > GARBLED_RATIO_THRESHOLD
        {
            return PageRoute::OcrScan {
                reason: ScanReason::BrokenUnicode,
            };
        }

        // Rule 2: scanned image page.
        if f.valid_chars < LOW_TEXT_CHAR_THRESHOLD
            && f.image_ratio > HIGH_IMAGE_RATIO_THRESHOLD
        {
            return PageRoute::OcrScan {
                reason: ScanReason::LowTextHighImage,
            };
        }

        // Rule 3: outlined / vectorised text (no real text objects).
        if f.valid_chars == 0 && f.path_count > OUTLINED_PATH_THRESHOLD {
            return PageRoute::OcrScan {
                reason: ScanReason::VectorOutlinedPath,
            };
        }

        // Rule 4: zero-text page with visible rendered content (cover, title
        // page, full-page illustration) -> embed as an image page.
        if f.valid_chars == 0 && f.ink_ratio >= NON_BLANK_INK_THRESHOLD {
            return PageRoute::ImagePage;
        }

        // Rule 5: blank page (no text and blank rendering).
        if f.valid_chars == 0 {
            return PageRoute::Blank;
        }

        // Rule 6: default vector text.
        PageRoute::VectorText
    }

    /// Resolve the effective route taking global mode and per-page override
    /// into account. Priority: per-page override > global mode > auto verdict.
    pub fn resolve_route(
        auto_route: PageRoute,
        mode: ConversionMode,
        page_override: Option<PageRoute>,
    ) -> PageRoute {
        if let Some(forced) = page_override {
            return forced;
        }
        match mode {
            ConversionMode::Auto => auto_route,
            ConversionMode::ForceText => PageRoute::VectorText,
            ConversionMode::ForceOcr => PageRoute::OcrScan {
                reason: ScanReason::UserForced,
            },
        }
    }
}

fn is_garbled(c: char) -> bool {
    let u = c as u32;
    u == 0xFFFD || (0xE000..=0xF8FF).contains(&u)
}

/// Fraction of non-white pixels in a small rendered thumbnail of the page.
/// Returns `Err` if pdfium cannot render the page.
fn measure_ink_ratio(page: &PdfPage) -> std::result::Result<f32, ()> {
    let config = PdfRenderConfig::new().thumbnail(INK_PROBE_MAX_SIZE);
    let bitmap = page.render_with_config(&config).map_err(|_| ())?;
    let w = bitmap.width();
    let h = bitmap.height();
    if w <= 0 || h <= 0 {
        return Err(());
    }
    let rgba = bitmap.as_rgba_bytes();
    let pixels = (w as usize).saturating_mul(h as usize);
    if pixels == 0 || rgba.len() < pixels * 4 {
        return Err(());
    }
    let mut ink = 0usize;
    for i in 0..pixels {
        let px = &rgba[i * 4..i * 4 + 4];
        // Treat fully transparent pixels as blank; otherwise compare on white.
        if px[3] > 0 && (px[0] < INK_PIXEL_THRESHOLD || px[1] < INK_PIXEL_THRESHOLD || px[2] < INK_PIXEL_THRESHOLD) {
            ink += 1;
        }
    }
    Ok(ink as f32 / pixels as f32)
}

/// Exact union area of axis-aligned rectangles via sweep line over X.
fn union_area(rects: &[(f32, f32, f32, f32)]) -> f64 {
    if rects.is_empty() {
        return 0.0;
    }
    let mut xs: Vec<f32> = Vec::with_capacity(rects.len() * 2);
    for &(l, _, r, _) in rects {
        xs.push(l);
        xs.push(r);
    }
    xs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    xs.dedup();

    let mut area = 0.0f64;
    for pair in xs.windows(2) {
        let x0 = pair[0];
        let x1 = pair[1];
        let dx = (x1 - x0) as f64;
        if dx <= 0.0 {
            continue;
        }
        let mid = (x0 + x1) * 0.5;
        let mut intervals: Vec<(f32, f32)> = rects
            .iter()
            .filter(|&&(l, _, r, _)| l <= mid && mid < r)
            .map(|&(_, b, _, t)| (b, t))
            .collect();
        intervals.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
        let mut covered = 0.0f64;
        let mut cur_start: Option<f32> = None;
        let mut cur_end: Option<f32> = None;
        for (s, e) in intervals {
            match (cur_start, cur_end) {
                (None, _) => {
                    cur_start = Some(s);
                    cur_end = Some(e);
                }
                (Some(cs), Some(ce)) if s <= ce => {
                    cur_end = Some(ce.max(e));
                    cur_start = Some(cs);
                }
                (Some(cs), Some(ce)) => {
                    covered += (ce - cs) as f64;
                    cur_start = Some(s);
                    cur_end = Some(e);
                }
                _ => {}
            }
        }
        if let (Some(cs), Some(ce)) = (cur_start, cur_end) {
            covered += (ce - cs) as f64;
        }
        area += dx * covered;
    }
    area
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feat(valid: usize, garbled: usize, img: f32, paths: usize) -> PageFeatures {
        PageFeatures {
            valid_chars: valid,
            garbled_chars: garbled,
            image_ratio: img,
            path_count: paths,
            image_count: if img > 0.0 { 1 } else { 0 },
            ink_ratio: 0.0,
        }
    }

    fn with_ink(mut f: PageFeatures, ink: f32) -> PageFeatures {
        f.ink_ratio = ink;
        f
    }

    #[test]
    fn first_page_full_page_image_cover_routes_to_image_page_not_ocr() {
        // Cover: zero extractable text, single full-page bitmap, visible ink.
        let cover = PageFeatures {
            valid_chars: 0,
            garbled_chars: 0,
            image_ratio: 1.0,
            path_count: 0,
            image_count: 1,
            ink_ratio: 0.31,
        };
        assert!(matches!(
            PageClassifier::classify_features(&cover),
            PageRoute::OcrScan { reason: ScanReason::LowTextHighImage }
        ));
        assert_eq!(
            PageClassifier::classify_features_at(&cover, 0),
            PageRoute::ImagePage
        );
        // Later zero-text full-page images still go through OCR (scans).
        assert!(matches!(
            PageClassifier::classify_features_at(&cover, 3),
            PageRoute::OcrScan { .. }
        ));
        // Real-world covers often keep a few stray text characters (e.g. the
        // TCP-IP book cover has 18 chars over a full-page image) and must
        // still avoid OCR.
        let cover_with_stray_text = PageFeatures {
            valid_chars: 18,
            garbled_chars: 0,
            image_ratio: 1.0,
            path_count: 0,
            image_count: 1,
            ink_ratio: 0.0,
        };
        assert_eq!(
            PageClassifier::classify_features_at(&cover_with_stray_text, 0),
            PageRoute::ImagePage
        );
        // A text-bearing first page keeps normal routing.
        let text_first = feat(30, 0, 0.9, 1);
        assert_eq!(
            PageClassifier::classify_features_at(&text_first, 0),
            PageRoute::VectorText
        );
    }

    #[test]
    fn zero_text_page_with_visible_content_routes_to_image_page() {
        // Cover / title page: no extractable text, small image coverage,
        // but rendered pixels are non-white -> embed as image page.
        let f = with_ink(feat(0, 0, 0.0, 0), 0.3);
        assert_eq!(PageClassifier::classify_features(&f), PageRoute::ImagePage);
        // Below ink threshold stays blank.
        let f = with_ink(feat(0, 0, 0.0, 0), NON_BLANK_INK_THRESHOLD * 0.5);
        assert_eq!(PageClassifier::classify_features(&f), PageRoute::Blank);
        // Text pages never become image pages even with ink.
        let f = with_ink(feat(30, 0, 0.1, 3), 0.5);
        assert_eq!(PageClassifier::classify_features(&f), PageRoute::VectorText);
    }

    #[test]
    fn low_text_high_image_routes_to_ocr() {
        let r = PageClassifier::classify_features(&feat(5, 0, 0.8, 3));
        assert_eq!(
            r,
            PageRoute::OcrScan {
                reason: ScanReason::LowTextHighImage
            }
        );
        // Boundary: exactly 50% is NOT > 50%.
        let r = PageClassifier::classify_features(&feat(5, 0, 0.50, 3));
        assert_ne!(
            r,
            PageRoute::OcrScan {
                reason: ScanReason::LowTextHighImage
            }
        );
        // 20 valid chars is not < 20.
        let r = PageClassifier::classify_features(&feat(20, 0, 0.95, 3));
        assert_eq!(r, PageRoute::VectorText);
    }

    #[test]
    fn broken_unicode_ratio_over_15_percent_routes_to_ocr() {
        // 2/10 garbled = 20% > 15%, valid > 10 required.
        let r = PageClassifier::classify_features(&feat(11, 2, 0.0, 0));
        assert_eq!(
            r,
            PageRoute::OcrScan {
                reason: ScanReason::BrokenUnicode
            }
        );
        // 1/11 = 9% -> text.
        let r = PageClassifier::classify_features(&feat(11, 1, 0.0, 0));
        assert_eq!(r, PageRoute::VectorText);
        // 2/10 is not > 10 chars, skip garbled rule -> image rule or text.
        let r = PageClassifier::classify_features(&feat(10, 10, 0.0, 0));
        assert_eq!(r, PageRoute::VectorText);
    }

    #[test]
    fn outlined_path_routes_to_ocr() {
        let r = PageClassifier::classify_features(&feat(0, 0, 0.0, 501));
        assert_eq!(
            r,
            PageRoute::OcrScan {
                reason: ScanReason::VectorOutlinedPath
            }
        );
        // Exactly 500 paths is not > 500.
        let r = PageClassifier::classify_features(&feat(0, 0, 0.0, 500));
        assert_eq!(r, PageRoute::Blank);
    }

    #[test]
    fn normal_text_and_blank_pages() {
        let r = PageClassifier::classify_features(&feat(200, 0, 0.2, 30));
        assert_eq!(r, PageRoute::VectorText);
        let r = PageClassifier::classify_features(&feat(0, 0, 0.0, 10));
        assert_eq!(r, PageRoute::Blank);
    }

    #[test]
    fn union_area_overlapping_images() {
        // Two overlapping 10x10 squares offset by 5 in x and y => 175 area.
        let rects = [(0.0, 0.0, 10.0, 10.0), (5.0, 5.0, 15.0, 15.0)];
        assert!((union_area(&rects) - 175.0).abs() < 1e-6);
        // Contained rectangle adds no area.
        let rects = [(0.0, 0.0, 10.0, 10.0), (2.0, 2.0, 5.0, 5.0)];
        assert!((union_area(&rects) - 100.0).abs() < 1e-6);
    }

    #[test]
    fn resolve_route_priority() {
        let auto = PageRoute::VectorText;
        assert_eq!(
            PageClassifier::resolve_route(PageRoute::ImagePage, ConversionMode::Auto, None),
            PageRoute::ImagePage
        );
        assert_eq!(
            PageClassifier::resolve_route(PageRoute::ImagePage, ConversionMode::ForceText, None),
            PageRoute::VectorText
        );
        assert_eq!(
            PageClassifier::resolve_route(auto.clone(), ConversionMode::ForceOcr, None),
            PageRoute::OcrScan {
                reason: ScanReason::UserForced
            }
        );
        assert_eq!(
            PageClassifier::resolve_route(auto.clone(), ConversionMode::ForceText, None),
            PageRoute::VectorText
        );
        // Override beats global mode.
        assert_eq!(
            PageClassifier::resolve_route(
                auto.clone(),
                ConversionMode::ForceText,
                Some(PageRoute::OcrScan {
                    reason: ScanReason::UserForced
                })
            ),
            PageRoute::OcrScan {
                reason: ScanReason::UserForced
            }
        );
        assert_eq!(
            PageClassifier::resolve_route(auto.clone(), ConversionMode::Auto, None),
            auto
        );
    }
}
