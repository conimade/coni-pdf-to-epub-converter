//! Layout intermediate representation (Layout IR) data structures.

use serde::{Deserialize, Serialize};

use crate::geom::NormRect;

/// Where a primitive text span came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtractSource {
    Vector,
    Ocr,
}

/// A run of text with typographic metadata and a normalized bounding box.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TextSpan {
    pub text: String,
    pub bbox: NormRect,
    /// Font size in points (vector: real pt; OCR: bbox.height * page_height_pt).
    pub font_size: f32,
    pub is_bold: bool,
    pub is_monospace: bool,
    /// Raw font name when known (empty for OCR spans).
    #[serde(default)]
    pub font_name: String,
    pub source: ExtractSource,
}

impl TextSpan {
    pub fn width(&self) -> f32 {
        self.bbox.width()
    }
    pub fn height(&self) -> f32 {
        self.bbox.height()
    }
}

/// A non-text image region (illustration, figure, scanned image block).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageRegion {
    pub bbox: NormRect,
    /// Identifier of the extracted / cropped image asset.
    pub image_id: String,
}

/// A raw element on a page before layout reconstruction.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum RawElement {
    TextSpan(TextSpan),
    ImageRegion(ImageRegion),
}

/// One page in the Layout IR.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PageIR {
    pub page_index: usize,
    /// Page width in PDF points (0 when unknown).
    pub width_pt: f32,
    /// Page height in PDF points (0 when unknown).
    pub height_pt: f32,
    pub elements: Vec<RawElement>,
}

impl PageIR {
    pub fn spans(&self) -> impl Iterator<Item = &TextSpan> {
        self.elements.iter().filter_map(|e| match e {
            RawElement::TextSpan(s) => Some(s),
            _ => None,
        })
    }

    pub fn image_regions(&self) -> impl Iterator<Item = &ImageRegion> {
        self.elements.iter().filter_map(|e| match e {
            RawElement::ImageRegion(img) => Some(img),
            _ => None,
        })
    }
}

/// A physical line of text after grouping spans by Y.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PhysicalLine {
    pub text: String,
    pub bbox: NormRect,
    pub font_size: f32,
    pub is_bold: bool,
    pub is_monospace: bool,
    /// Raw font name when known (empty for OCR lines).
    #[serde(default)]
    pub font_name: String,
    pub source: ExtractSource,
    /// Character count used for weighted typography statistics.
    pub char_count: usize,
    /// Column / region identifier assigned by XY-cut ordering.
    #[serde(default)]
    pub column_id: usize,
    /// Left and right bounds of the column this line belongs to.
    #[serde(default)]
    pub column_left: f32,
    #[serde(default)]
    pub column_right: f32,
}

impl PhysicalLine {
    pub fn height(&self) -> f32 {
        self.bbox.height()
    }
    pub fn center_y(&self) -> f32 {
        self.bbox.center_y()
    }
    pub fn center_x(&self) -> f32 {
        self.bbox.center_x()
    }
}

/// Semantic document tree node.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SemanticBlock {
    Heading {
        level: u8,
        text: String,
        page_idx: usize,
    },
    Paragraph {
        text: String,
    },
    CodeBlock {
        code: String,
    },
    Image {
        image_id: String,
        caption: Option<String>,
    },
    PageBreak,
}

/// Result of layout reconstruction: ordered semantic blocks for the whole book.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DocumentAST {
    pub page_count: usize,
    pub blocks: Vec<SemanticBlock>,
}
