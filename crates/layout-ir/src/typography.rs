//! Whole-book typography profiling: body font size mode and heading thresholds.

use std::collections::HashMap;

use crate::ir::{PhysicalLine, SemanticBlock};

/// Font-size analysis across the whole book.
#[derive(Debug, Clone, PartialEq)]
pub struct TypographyProfiler {
    /// Character-count-weighted mode of font sizes (points).
    pub body_font_size: f32,
    /// Minimum font size for H1 (`>= body * 1.45`).
    pub h1_threshold: f32,
    /// Minimum font size for H2 (`>= body * 1.25`).
    pub h2_threshold: f32,
    /// Minimum font size for H3 (`>= body * 1.12` and bold).
    pub h3_threshold: f32,
}

impl Default for TypographyProfiler {
    fn default() -> Self {
        Self::from_body_size(12.0)
    }
}

impl TypographyProfiler {
    /// Compute thresholds from an explicit body font size.
    pub fn from_body_size(body: f32) -> Self {
        let body = if body.is_finite() && body > 0.0 {
            body
        } else {
            12.0
        };
        Self {
            body_font_size: body,
            h1_threshold: body * 1.45,
            h2_threshold: body * 1.25,
            h3_threshold: body * 1.12,
        }
    }

    /// Analyze all physical lines of the book.
    ///
    /// Font sizes are bucketed at 0.5pt resolution and each bucket is weighted
    /// by its character count, so scattered footnotes / table text / captions
    /// cannot outvote the main body text. OCR height jitter is already
    /// smoothed by `ocr_adapter` before lines reach this stage.
    pub fn from_lines(lines: &[PhysicalLine]) -> Self {
        let mut buckets: HashMap<i32, usize> = HashMap::new();
        for line in lines {
            if !line.font_size.is_finite() || line.font_size <= 0.0 {
                continue;
            }
            let key = (line.font_size * 2.0).round() as i32;
            if key <= 0 {
                continue;
            }
            *buckets.entry(key).or_default() += line.char_count.max(1);
        }
        let body = buckets
            .into_iter()
            .max_by(|a, b| {
                // Highest char count wins; ties prefer the larger font size
                // (more likely body than tiny footnotes).
                a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0))
            })
            .map(|(k, _)| k as f32 / 2.0)
            .unwrap_or(12.0);
        Self::from_body_size(body)
    }

    /// Heading level (1..=3) for a line, or `None` for body text.
    pub fn heading_level(&self, line: &PhysicalLine) -> Option<u8> {
        let size = line.font_size;
        if !size.is_finite() || size <= 0.0 {
            return None;
        }
        // Allow a small epsilon so values on the threshold count.
        let eps = 0.001;
        if size + eps >= self.h1_threshold {
            Some(1)
        } else if size + eps >= self.h2_threshold {
            Some(2)
        } else if size + eps >= self.h3_threshold && line.is_bold {
            Some(3)
        } else {
            None
        }
    }

    /// Convert a heading line into a `SemanticBlock::Heading`.
    pub fn heading_block(&self, line: &PhysicalLine, page_idx: usize) -> Option<SemanticBlock> {
        self.heading_level(line).map(|level| SemanticBlock::Heading {
            level,
            text: line.text.trim().to_string(),
            page_idx,
        })
    }

    /// Normalized body line height in the same `[0, 1]` Y space as boxes,
    /// given the page height in points.
    pub fn body_norm_height(&self, page_height_pt: f32) -> f32 {
        if page_height_pt.is_finite() && page_height_pt > 0.0 {
            self.body_font_size / page_height_pt
        } else {
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::NormRect;
    use crate::ir::ExtractSource;

    fn line(text: &str, font_size: f32, is_bold: bool) -> PhysicalLine {
        PhysicalLine {
            text: text.to_string(),
            bbox: NormRect::new(0.1, 0.1, 0.9, 0.13),
            font_size,
            is_bold,
            is_monospace: false,
            font_name: String::new(),
            source: ExtractSource::Vector,
            char_count: text.chars().count(),
            column_id: 0,
            column_left: 0.1,
            column_right: 0.9,
            has_wide_gap: false,
            is_footnote: false,
            is_margin_note: false,
        }
    }

    #[test]
    fn body_font_is_character_weighted_mode_despite_footnotes_and_tables() {
        let mut lines = Vec::new();
        // 30 body lines of 12pt, long paragraphs.
        for i in 0..30 {
            lines.push(line(
                &format!("这是一段很长的正文内容第{i}行，用来确保正文字符数占绝对优势。"),
                12.0,
                false,
            ));
        }
        // Many tiny footnote lines at 8pt, short.
        for i in 0..60 {
            lines.push(line(&format!("注{}", i), 8.0, false));
        }
        // Table cells at 9.5pt.
        for i in 0..40 {
            lines.push(line(&format!("表格数据{i}"), 9.5, false));
        }
        // A few 13pt captions.
        for i in 0..5 {
            lines.push(line(&format!("图 {i} 说明文字"), 13.0, false));
        }
        let profiler = TypographyProfiler::from_lines(&lines);
        assert_eq!(profiler.body_font_size, 12.0);
        assert!((profiler.h1_threshold - 17.4).abs() < 1e-4);
        assert!((profiler.h2_threshold - 15.0).abs() < 1e-4);
        assert!((profiler.h3_threshold - 13.44).abs() < 1e-4);
    }

    #[test]
    fn heading_levels_follow_threshold_rules() {
        let p = TypographyProfiler::from_body_size(12.0);
        assert_eq!(p.heading_level(&line("H1", 18.0, false)), Some(1));
        assert_eq!(p.heading_level(&line("H2", 16.0, false)), Some(2));
        // 14pt is >= 1.12*12 only counts when bold.
        assert_eq!(p.heading_level(&line("H3", 14.0, true)), Some(3));
        assert_eq!(p.heading_level(&line("body", 14.0, false)), None);
        assert_eq!(p.heading_level(&line("body", 12.0, true)), None);
        // Just below thresholds.
        assert_eq!(p.heading_level(&line("x", 17.0, true)), Some(2));
        assert_eq!(p.heading_level(&line("x", 13.0, true)), None);
    }

    #[test]
    fn empty_input_falls_back_to_12pt() {
        let p = TypographyProfiler::from_lines(&[]);
        assert_eq!(p.body_font_size, 12.0);
    }
}
