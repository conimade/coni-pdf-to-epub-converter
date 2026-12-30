//! Normalized geometry helpers.

use serde::{Deserialize, Serialize};

/// A rectangle whose coordinates are normalized to `[0.0, 1.0]` relative to
/// the page width and height. `y0` is the top edge and `y1` the bottom edge.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct NormRect {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl NormRect {
    /// Build a rect from already-normalized coordinates, clamping to `[0, 1]`
    /// and ordering the corners.
    pub fn new(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self {
            x0: x0.min(x1).clamp(0.0, 1.0),
            y0: y0.min(y1).clamp(0.0, 1.0),
            x1: x0.max(x1).clamp(0.0, 1.0),
            y1: y0.max(y1).clamp(0.0, 1.0),
        }
    }

    /// Normalize an absolute rectangle (top-down coordinates) using the page
    /// dimensions. Invalid page sizes collapse to the origin.
    pub fn from_abs(x0: f32, y0: f32, x1: f32, y1: f32, page_w: f32, page_h: f32) -> Self {
        if !(page_w.is_finite() && page_h.is_finite()) || page_w <= 0.0 || page_h <= 0.0 {
            return Self::zero();
        }
        let (ax0, ax1) = (x0.min(x1), x0.max(x1));
        let (ay0, ay1) = (y0.min(y1), y0.max(y1));
        Self::new(
            ax0 / page_w,
            ay0 / page_h,
            ax1 / page_w,
            ay1 / page_h,
        )
    }

    pub fn zero() -> Self {
        Self {
            x0: 0.0,
            y0: 0.0,
            x1: 0.0,
            y1: 0.0,
        }
    }

    /// Full-page rect `[0, 0, 1, 1]`.
    pub fn unit() -> Self {
        Self {
            x0: 0.0,
            y0: 0.0,
            x1: 1.0,
            y1: 1.0,
        }
    }

    pub fn clamp(&self) -> Self {
        Self::new(self.x0, self.y0, self.x1, self.y1)
    }

    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }

    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }

    pub fn area(&self) -> f32 {
        self.width() * self.height()
    }

    pub fn center_x(&self) -> f32 {
        (self.x0 + self.x1) * 0.5
    }

    pub fn center_y(&self) -> f32 {
        (self.y0 + self.y1) * 0.5
    }

    /// Intersection rect, or `None` when the rects do not overlap.
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x0 = self.x0.max(other.x0);
        let y0 = self.y0.max(other.y0);
        let x1 = self.x1.min(other.x1);
        let y1 = self.y1.min(other.y1);
        if x1 <= x0 || y1 <= y0 {
            None
        } else {
            Some(Self { x0, y0, x1, y1 })
        }
    }

    /// Intersection-over-union in `[0.0, 1.0]`.
    pub fn iou(&self, other: &Self) -> f32 {
        let inter = self.intersect(other).map(|r| r.area()).unwrap_or(0.0);
        let union = self.area() + other.area() - inter;
        if union <= 0.0 {
            0.0
        } else {
            inter / union
        }
    }

    /// Fraction of `other`'s area covered by `self`.
    pub fn overlap_ratio_of(&self, other: &Self) -> f32 {
        let inter = self.intersect(other).map(|r| r.area()).unwrap_or(0.0);
        let denom = other.area();
        if denom <= 0.0 {
            0.0
        } else {
            inter / denom
        }
    }

    pub fn x_overlap(&self, other: &Self) -> f32 {
        (self.x1.min(other.x1) - self.x0.max(other.x0)).max(0.0)
    }

    pub fn y_overlap(&self, other: &Self) -> f32 {
        (self.y1.min(other.y1) - self.y0.max(other.y0)).max(0.0)
    }

    /// Horizontal overlap ratio relative to the shorter rect.
    pub fn x_overlap_ratio(&self, other: &Self) -> f32 {
        let denom = self.width().min(other.width());
        if denom <= 0.0 {
            0.0
        } else {
            self.x_overlap(other) / denom
        }
    }

    /// Vertical overlap ratio relative to the shorter rect.
    pub fn y_overlap_ratio(&self, other: &Self) -> f32 {
        let denom = self.height().min(other.height());
        if denom <= 0.0 {
            0.0
        } else {
            self.y_overlap(other) / denom
        }
    }

    pub fn contains_point(&self, x: f32, y: f32) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }

    pub fn union(&self, other: &Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }

    /// Project this rect onto the X axis as a 1-D segment `(x0, x1)`.
    pub fn project_x(&self) -> (f32, f32) {
        (self.x0, self.x1)
    }

    /// Project this rect onto the Y axis as a 1-D segment `(y0, y1)`.
    pub fn project_y(&self) -> (f32, f32) {
        (self.y0, self.y1)
    }

    pub fn translate(&self, dx: f32, dy: f32) -> Self {
        Self {
            x0: self.x0 + dx,
            y0: self.y0 + dy,
            x1: self.x1 + dx,
            y1: self.y1 + dy,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a4_normalization_precision() {
        // A4: 595 x 842 pt
        let r = NormRect::from_abs(72.0, 84.2, 523.0, 757.8, 595.0, 842.0);
        assert!((r.x0 - 72.0 / 595.0).abs() < 1e-5);
        assert!((r.y0 - 0.1).abs() < 1e-5);
        assert!((r.x1 - 523.0 / 595.0).abs() < 1e-5);
        assert!((r.y1 - 0.9).abs() < 1e-5);
    }

    #[test]
    fn letter_normalization_precision() {
        // US Letter: 612 x 792 pt
        let r = NormRect::from_abs(30.6, 39.6, 581.4, 752.4, 612.0, 792.0);
        assert!((r.x0 - 0.05).abs() < 1e-5);
        assert!((r.y0 - 0.05).abs() < 1e-5);
        assert!((r.x1 - 0.95).abs() < 1e-5);
        assert!((r.y1 - 0.95).abs() < 1e-5);
    }

    #[test]
    fn custom_page_size_normalization_precision() {
        let (w, h) = (320.5f32, 1000.25f32);
        let r = NormRect::from_abs(16.025, 250.0625, 304.475, 750.1875, w, h);
        assert!((r.x0 - 0.05).abs() < 1e-5);
        assert!((r.y0 - 0.25).abs() < 1e-5);
        assert!((r.x1 - 0.95).abs() < 1e-5);
        assert!((r.y1 - 0.75).abs() < 1e-5);
    }

    #[test]
    fn clamping_and_out_of_bounds() {
        let r = NormRect::from_abs(-50.0, -10.0, 700.0, 900.0, 600.0, 800.0);
        assert_eq!(r, NormRect::unit());
        let r2 = NormRect::new(0.9, 0.9, 0.1, 0.1);
        assert!((r2.x0 - 0.1).abs() < 1e-6);
        assert!((r2.x1 - 0.9).abs() < 1e-6);
        // Degenerate page size.
        assert_eq!(NormRect::from_abs(0.0, 0.0, 10.0, 10.0, 0.0, 0.0), NormRect::zero());
    }

    #[test]
    fn iou_and_projection() {
        let a = NormRect::new(0.0, 0.0, 0.5, 0.5);
        let b = NormRect::new(0.25, 0.25, 0.75, 0.75);
        // intersection 0.25*0.25=0.0625, union 0.25+0.25-0.0625=0.4375
        assert!((a.iou(&b) - 0.0625 / 0.4375).abs() < 1e-6);
        assert_eq!(a.iou(&a), 1.0);
        assert_eq!(a.project_x(), (0.0, 0.5));
        assert_eq!(a.project_y(), (0.0, 0.5));
        assert!(a.contains_point(0.25, 0.25));
        assert!(!a.contains_point(0.6, 0.25));
        assert!((a.x_overlap(&b) - 0.25).abs() < 1e-6);
        assert!((a.x_overlap_ratio(&b) - 0.5).abs() < 1e-6);
        assert!((a.y_overlap_ratio(&b) - 0.5).abs() < 1e-6);
        // Disjoint rects have zero IoU.
        let c = NormRect::new(0.8, 0.8, 1.0, 1.0);
        assert_eq!(a.iou(&c), 0.0);
        assert!(a.intersect(&c).is_none());
    }
}
