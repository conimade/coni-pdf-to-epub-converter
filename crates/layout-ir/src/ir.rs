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

/// Orientation of a vector rule line extracted from PDF path objects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LineOrientation {
    Horizontal,
    Vertical,
}

/// A thin vector line (header rule, column divider, table grid line).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleLine {
    pub bbox: NormRect,
    pub orientation: LineOrientation,
}

/// A bordered or shaded rectangle extracted from PDF path objects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FillBox {
    pub bbox: NormRect,
    pub has_border: bool,
    /// Light background shading (Callout boxes / code block backgrounds).
    pub is_shaded: bool,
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
    /// Vector rule lines (V1.2, defaults to empty for legacy JSON).
    #[serde(default)]
    pub rule_lines: Vec<RuleLine>,
    /// Bordered / shaded rectangles (V1.2, defaults to empty for legacy JSON).
    #[serde(default)]
    pub fill_boxes: Vec<FillBox>,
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
    /// Set when a horizontal gap >= 1.8 × font size was collapsed into a
    /// single space (wide-gap table/roster signal).
    #[serde(default)]
    pub has_wide_gap: bool,
    /// Line lies below the bottom rule / in the footnote band.
    #[serde(default)]
    pub is_footnote: bool,
    /// Line belongs to a narrow side column (MarginNote).
    #[serde(default)]
    pub is_margin_note: bool,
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

/// Paragraph typographic classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ParagraphKind {
    /// Long prose: first-line indent + justified text.
    #[default]
    Prose,
    /// Short lines / rosters / copyright blocks: no indent + left aligned.
    Plain,
}

/// A single footnote item collected into a chapter's footnote section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FootnoteItem {
    /// Anchor id, e.g. `fn-ch1-1`.
    pub id: String,
    /// Marker text, e.g. `1` or `*`.
    pub marker: String,
    pub text: String,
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
        /// Defaults to `Prose` so V1.1 JSON without this field still loads.
        #[serde(default)]
        kind: ParagraphKind,
    },
    List {
        ordered: bool,
        items: Vec<String>,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    CodeBlock {
        code: String,
        #[serde(default)]
        language: Option<String>,
    },
    Callout {
        title: Option<String>,
        paragraphs: Vec<String>,
    },
    MarginNote {
        text: String,
    },
    TocEntry {
        title: String,
        page_label: String,
        target_chapter: Option<String>,
    },
    Image {
        image_id: String,
        caption: Option<String>,
    },
    FootnoteSection {
        notes: Vec<FootnoteItem>,
    },
    PageBreak,
}

/// A native PDF outline / bookmark entry (authoritative table of contents).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BookmarkEntry {
    pub title: String,
    /// Outline depth, 1-based (1 = top-level chapter).
    pub level: u8,
    /// 0-based target page index.
    pub page_index: usize,
}

/// Result of layout reconstruction: ordered semantic blocks for the whole book.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DocumentAST {
    pub page_count: usize,
    pub blocks: Vec<SemanticBlock>,
    /// Native PDF bookmarks extracted from the document outline (V1.2.1).
    #[serde(default)]
    pub bookmarks: Vec<BookmarkEntry>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str) -> TextSpan {
        TextSpan {
            text: text.into(),
            bbox: NormRect::new(0.1, 0.1, 0.9, 0.12),
            font_size: 12.0,
            is_bold: false,
            is_monospace: false,
            font_name: String::new(),
            source: ExtractSource::Vector,
        }
    }

    #[test]
    fn page_ir_roundtrips_rule_lines_and_fill_boxes() {
        let page = PageIR {
            page_index: 1,
            width_pt: 595.0,
            height_pt: 842.0,
            elements: vec![RawElement::TextSpan(span("Body"))],
            rule_lines: vec![
                RuleLine {
                    bbox: NormRect::new(0.1, 0.1, 0.9, 0.102),
                    orientation: LineOrientation::Horizontal,
                },
                RuleLine {
                    bbox: NormRect::new(0.5, 0.1, 0.502, 0.9),
                    orientation: LineOrientation::Vertical,
                },
            ],
            fill_boxes: vec![FillBox {
                bbox: NormRect::new(0.1, 0.2, 0.9, 0.4),
                has_border: true,
                is_shaded: true,
            }],
        };
        let json = serde_json::to_string(&page).unwrap();
        let back: PageIR = serde_json::from_str(&json).unwrap();
        assert_eq!(back, page);
    }

    #[test]
    fn legacy_page_ir_json_without_new_vectors_still_deserializes() {
        let legacy = r#"{"page_index":0,"width_pt":600.0,"height_pt":800.0,"elements":[]}"#;
        let page: PageIR = serde_json::from_str(legacy).unwrap();
        assert!(page.rule_lines.is_empty());
        assert!(page.fill_boxes.is_empty());
    }

    #[test]
    fn all_semantic_blocks_roundtrip_and_legacy_paragraph_defaults_to_prose() {
        let blocks = vec![
            SemanticBlock::Heading {
                level: 1,
                text: "Chapter 1".into(),
                page_idx: 0,
            },
            SemanticBlock::Paragraph {
                text: "Prose text.".into(),
                kind: ParagraphKind::Prose,
            },
            SemanticBlock::Paragraph {
                text: "Short line".into(),
                kind: ParagraphKind::Plain,
            },
            SemanticBlock::List {
                ordered: true,
                items: vec!["One".into(), "Two".into()],
            },
            SemanticBlock::Table {
                headers: vec!["A".into(), "B".into()],
                rows: vec![vec!["1".into(), "2".into()]],
            },
            SemanticBlock::CodeBlock {
                code: "fn main() {}".into(),
                language: Some("rust".into()),
            },
            SemanticBlock::Callout {
                title: Some("Note".into()),
                paragraphs: vec!["Remember this.".into()],
            },
            SemanticBlock::MarginNote {
                text: "Side note".into(),
            },
            SemanticBlock::TocEntry {
                title: "Introduction".into(),
                page_label: "12".into(),
                target_chapter: Some("chapter-0002".into()),
            },
            SemanticBlock::Image {
                image_id: "img-1".into(),
                caption: Some("Figure 1".into()),
            },
            SemanticBlock::FootnoteSection {
                notes: vec![FootnoteItem {
                    id: "fn-ch1-1".into(),
                    marker: "1".into(),
                    text: "Footnote text.".into(),
                }],
            },
            SemanticBlock::PageBreak,
        ];
        let ast = DocumentAST {
            page_count: 2,
            blocks,
            bookmarks: vec![BookmarkEntry {
                title: "Chapter 1".into(),
                level: 1,
                page_index: 0,
            }],
        };
        let json = serde_json::to_string(&ast).unwrap();
        let back: DocumentAST = serde_json::from_str(&json).unwrap();
        assert_eq!(back, ast);

        // V1.1 Paragraph JSON without `kind` defaults to Prose.
        let legacy = r#"{"page_count":1,"blocks":[{"Paragraph":{"text":"old"}},{"CodeBlock":{"code":"x"}}]}"#;
        let parsed: DocumentAST = serde_json::from_str(legacy).unwrap();
        assert_eq!(
            parsed.blocks[0],
            SemanticBlock::Paragraph {
                text: "old".into(),
                kind: ParagraphKind::Prose
            }
        );
        assert_eq!(
            parsed.blocks[1],
            SemanticBlock::CodeBlock {
                code: "x".into(),
                language: None
            }
        );
    }
}
