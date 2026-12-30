//! Whole-book Pass 1 layout profiler (`BookLayoutProfiler`).
//!
//! Scans all pages once and derives book-wide priors:
//! * content box `[book_x0, book_x1]` from the 5% / 95% quantiles of body text
//!   horizontal bounds;
//! * two-column gutter prior (`gutter_prior`) from a 0.01-bucket histogram of
//!   page gutter centers in `[0.42, 0.58]` (peak must cover >= 40% of pages);
//! * standard first-line indent step.

use std::collections::HashMap;

use crate::ir::{PageIR, RawElement, TextSpan};
use crate::xycut::{build_physical_lines, page_gutter_center};

/// Whole-book layout priors computed in Pass 1.
#[derive(Debug, Clone, PartialEq)]
pub struct BookLayoutModel {
    /// 5% quantile of body text `x0`.
    pub book_x0: f32,
    /// 95% quantile of body text `x1`.
    pub book_x1: f32,
    /// Locked center gutter coordinate when a stable two-column layout was
    /// detected on >= 40% of pages.
    pub gutter_prior: Option<f32>,
    /// Typical first-line indent step (normalized page width units).
    pub indent_step: Option<f32>,
    /// Number of pages analyzed.
    pub page_count: usize,
    /// Fraction of pages supporting `gutter_prior` (0.0 when none).
    pub gutter_support: f32,
    /// True when >= 65% of text pages have a median line width above 75% of
    /// the book content width (typical single-column book). In `Auto` mode
    /// this locks the whole book to `SingleColumn`.
    pub single_column_lock: bool,
}

impl Default for BookLayoutModel {
    fn default() -> Self {
        Self {
            book_x0: 0.0,
            book_x1: 1.0,
            gutter_prior: None,
            indent_step: None,
            page_count: 0,
            gutter_support: 0.0,
            single_column_lock: false,
        }
    }
}

/// Pass 1 analyzer.
#[derive(Debug, Clone, Default)]
pub struct BookLayoutProfiler;

impl BookLayoutProfiler {
    pub fn analyze(pages: &[PageIR]) -> BookLayoutModel {
        let page_count = pages.len();
        if page_count == 0 {
            return BookLayoutModel::default();
        }

        let mut x0s: Vec<f32> = Vec::new();
        let mut x1s: Vec<f32> = Vec::new();
        let mut indent_deltas: Vec<f32> = Vec::new();
        let mut body_font_sizes: Vec<f32> = Vec::new();

        for page in pages {
            let mut page_left = f32::INFINITY;
            let mut page_font_weighted = 0.0f32;
            let mut page_char_count = 0usize;
            for elem in &page.elements {
                let RawElement::TextSpan(span) = elem else {
                    continue;
                };
                // Skip running headers / footers at the page margins.
                if span.bbox.y1 <= 0.08 || span.bbox.y0 >= 0.92 {
                    continue;
                }
                if !span.bbox.x0.is_finite() || !span.bbox.x1.is_finite() {
                    continue;
                }
                x0s.push(span.bbox.x0.clamp(0.0, 1.0));
                x1s.push(span.bbox.x1.clamp(0.0, 1.0));
                page_left = page_left.min(span.bbox.x0);
                let n = span.text.chars().count().max(1);
                page_font_weighted += span.font_size * n as f32;
                page_char_count += n;
            }
            if !page_left.is_finite() {
                continue;
            }
            let body_fs = if page_char_count > 0 {
                page_font_weighted / page_char_count as f32
            } else {
                12.0
            };
            body_font_sizes.push(body_fs);
            // Collect plausible first-line indent deltas (0.5em..4em).
            let line_h = if page.height_pt > 0.0 {
                body_fs / page.height_pt
            } else {
                0.015
            };
            for elem in &page.elements {
                let RawElement::TextSpan(span) = elem else {
                    continue;
                };
                if span.bbox.y1 <= 0.08 || span.bbox.y0 >= 0.92 {
                    continue;
                }
                let delta = span.bbox.x0 - page_left;
                if delta >= (line_h * 0.5).max(0.004) && delta <= (line_h * 4.0).min(0.12) {
                    indent_deltas.push(delta);
                }
            }
        }

        x0s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        x1s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let book_x0 = quantile(&x0s, 0.05).unwrap_or(0.0);
        let book_x1 = quantile(&x1s, 0.95).unwrap_or(1.0);

        // Whole-book single-column lock: share of text pages whose median line
        // width exceeds 75% of the book content width.
        let content_width = (book_x1 - book_x0).max(1e-4);
        let mut text_pages = 0usize;
        let mut wide_pages = 0usize;
        for page in pages {
            let spans: Vec<&TextSpan> = page
                .elements
                .iter()
                .filter_map(|e| match e {
                    RawElement::TextSpan(s)
                        if s.bbox.y1 > 0.08 && s.bbox.y0 < 0.92 && !s.text.trim().is_empty() =>
                    {
                        Some(s)
                    }
                    _ => None,
                })
                .collect();
            if spans.is_empty() {
                continue;
            }
            text_pages += 1;
            let lines = build_physical_lines(&spans);
            let mut widths: Vec<f32> = lines
                .iter()
                .map(|l| l.bbox.width())
                .filter(|w| w.is_finite() && *w > 0.0)
                .collect();
            if widths.is_empty() {
                continue;
            }
            widths.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            let median = widths[widths.len() / 2];
            if median > content_width * 0.75 {
                wide_pages += 1;
            }
        }
        let single_column_lock =
            text_pages > 0 && wide_pages as f32 / text_pages as f32 >= 0.65;

        // Gutter histogram: bucket width 0.01 over [0.42, 0.58].
        let mut buckets: HashMap<i32, Vec<f32>> = HashMap::new();
        for page in pages {
            if let Some(gx) = page_gutter_center(page) {
                if (0.42..=0.58).contains(&gx) {
                    let bucket = (gx / 0.01).floor() as i32;
                    buckets.entry(bucket).or_default().push(gx);
                }
            }
        }
        let mut gutter_prior = None;
        let mut gutter_support = 0.0f32;
        if let Some((_bucket, values)) = buckets
            .iter()
            .max_by(|a, b| a.1.len().cmp(&b.1.len()).then_with(|| b.0.cmp(a.0)))
        {
            let support = values.len() as f32 / page_count as f32;
            if support >= 0.40 {
                // Mean of detections within the peak bucket, clamped to the
                // bucket's 0.01 range so the prior stays stable.
                let mean = values.iter().sum::<f32>() / values.len() as f32;
                let bucket_lo = (mean / 0.01).floor() * 0.01;
                gutter_prior = Some(mean.clamp(bucket_lo, bucket_lo + 0.01));
                gutter_support = support;
            }
        }

        // Indent step: mode of 0.005-normalized deltas, falling back to 2em.
        let mut indent_buckets: HashMap<i32, usize> = HashMap::new();
        for d in &indent_deltas {
            let key = (d / 0.005).round() as i32;
            *indent_buckets.entry(key).or_default() += 1;
        }
        let indent_step = indent_buckets
            .into_iter()
            .filter(|(_, count)| *count >= 2)
            .max_by_key(|(key, count)| (*count, *key))
            .map(|(key, _)| key as f32 * 0.005)
            .or_else(|| {
                let avg = body_font_sizes.iter().sum::<f32>()
                    / body_font_sizes.len().max(1) as f32;
                if avg > 0.0 {
                    Some((avg / 842.0) * 2.0)
                } else {
                    None
                }
            });

        BookLayoutModel {
            book_x0,
            book_x1,
            gutter_prior,
            indent_step,
            page_count,
            gutter_support,
            single_column_lock,
        }
    }
}

fn quantile(sorted: &[f32], q: f32) -> Option<f32> {
    if sorted.is_empty() {
        return None;
    }
    let idx = ((sorted.len() - 1) as f32 * q).round() as usize;
    sorted.get(idx.min(sorted.len() - 1)).copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::NormRect;
    use crate::ir::{ExtractSource, TextSpan};

    fn span(text: &str, x0: f32, y0: f32, x1: f32, y1: f32, fs: f32) -> RawElement {
        RawElement::TextSpan(TextSpan {
            text: text.into(),
            bbox: NormRect::new(x0, y0, x1, y1),
            font_size: fs,
            is_bold: false,
            is_monospace: false,
            font_name: String::new(),
            source: ExtractSource::Vector,
        })
    }

    fn two_col_page(i: usize) -> PageIR {
        let mut elements = Vec::new();
        for row in 0..5 {
            let y = 0.15 + row as f32 * 0.08;
            elements.push(span("Left column text", 0.1, y, 0.45, y + 0.02, 12.0));
            elements.push(span("Right column text", 0.55, y, 0.9, y + 0.02, 12.0));
        }
        PageIR {
            page_index: i,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        }
    }

    #[test]
    fn locks_gutter_prior_when_over_40_percent_pages_are_two_column() {
        let mut pages = Vec::new();
        for i in 0..5 {
            pages.push(two_col_page(i));
        }
        // Sparse page with a single full-width title should still inherit prior.
        let sparse = PageIR {
            page_index: 5,
            width_pt: 600.0,
            height_pt: 800.0,
            elements: vec![span("Title", 0.2, 0.1, 0.8, 0.14, 20.0)],
            ..Default::default()
        };
        pages.push(sparse);
        let model = BookLayoutProfiler::analyze(&pages);
        let gx = model.gutter_prior.expect("gutter prior");
        assert!((gx - 0.5).abs() < 0.02, "gx={gx}");
        assert!(model.gutter_support >= 0.40);
        assert!(model.book_x0 <= 0.11 && model.book_x1 >= 0.89);
    }

    #[test]
    fn single_column_book_has_no_gutter_prior() {
        let pages: Vec<PageIR> = (0..4)
            .map(|i| PageIR {
                page_index: i,
                width_pt: 600.0,
                height_pt: 800.0,
                elements: vec![
                    span("Body line one", 0.1, 0.2, 0.9, 0.22, 12.0),
                    span("Body line two", 0.1, 0.3, 0.9, 0.32, 12.0),
                ],
                ..Default::default()
            })
            .collect();
        let model = BookLayoutProfiler::analyze(&pages);
        assert!(model.gutter_prior.is_none());
        assert!(model.single_column_lock);
    }

    #[test]
    fn two_column_book_does_not_lock_single_column() {
        let pages: Vec<PageIR> = (0..5).map(two_col_page).collect();
        let model = BookLayoutProfiler::analyze(&pages);
        assert!(!model.single_column_lock);
        assert!(model.gutter_prior.is_some());
    }
}
