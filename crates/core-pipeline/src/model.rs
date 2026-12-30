//! Semantic IR (Intermediate Representation) and configuration types.

use std::path::PathBuf;

pub use layout_ir::{FootnoteItem, LayoutMode};
use serde::{Deserialize, Serialize};

/// Default output directory: the current user's Downloads folder.
///
/// Windows uses `%USERPROFILE%\\Downloads`; other platforms fall back to
/// `$HOME/Downloads`. Returns `None` when neither home variable is set, in
/// which case callers should fall back to the source PDF's directory.
pub fn default_output_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))?;
    Some(PathBuf::from(home).join("Downloads"))
}

/// How a single PDF page should be processed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageRoute {
    /// Standard vector text decoding channel.
    VectorText,
    /// Offline OCR channel with a reason.
    OcrScan { reason: ScanReason },
    /// Image-only page (cover, title page, full-page illustration): render
    /// the page as-is and embed it directly into the EPUB.
    ImagePage,
    /// Blank page, skip content generation.
    Blank,
}

/// Why a page was routed to the OCR channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScanReason {
    /// Fewer than 20 valid chars and image coverage > 50%.
    LowTextHighImage,
    /// Replacement / private-use garbled ratio > 15%.
    BrokenUnicode,
    /// More than 500 path objects and zero text chars.
    VectorOutlinedPath,
    /// User manually forced OCR.
    UserForced,
}

/// Global conversion mode selectable in the UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConversionMode {
    /// Automatic per-page classification.
    Auto,
    /// Force vector text decoding for all pages.
    ForceText,
    /// Force OCR for all pages.
    ForceOcr,
}

/// OCR output layout mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OcrOutputMode {
    /// Pure reflowed text + images.
    Reflow,
    /// Keep the page scan image with hidden OCR text overlay.
    OriginalImageWithHiddenText,
}

/// Global configuration for a conversion run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversionConfig {
    /// Global routing mode.
    pub mode: ConversionMode,
    /// Rasterization DPI for OCR (150 / 250 / 300).
    pub ocr_dpi: u32,
    /// OCR output mode.
    pub ocr_output_mode: OcrOutputMode,
    /// Prefer DirectML GPU acceleration when available.
    pub prefer_gpu: bool,
    /// Output directory; `None` means [`default_output_dir`] (the user's
    /// Downloads folder, falling back to the source PDF directory).
    pub output_dir: Option<String>,
    /// Per-page manual route overrides (0-based page index → route).
    pub page_overrides: Vec<(usize, PageRoute)>,
    /// Model directory override (defaults to `%LOCALAPPDATA%` location).
    pub model_dir: Option<String>,
    /// Layout reconstruction mode (`auto` by default, `raw` = V1.0 output).
    #[serde(default)]
    pub layout_mode: LayoutMode,
    /// Optional path to write the intermediate Layout IR / DocumentAST JSON.
    #[serde(default)]
    pub dump_layout_ir: Option<String>,
    /// Optional directory to write annotated per-page PNG debug overlays.
    #[serde(default)]
    pub dump_debug_pages: Option<String>,
}

impl Default for ConversionConfig {
    fn default() -> Self {
        Self {
            mode: ConversionMode::Auto,
            ocr_dpi: 250,
            ocr_output_mode: OcrOutputMode::Reflow,
            prefer_gpu: true,
            output_dir: None,
            page_overrides: Vec::new(),
            model_dir: None,
            layout_mode: LayoutMode::Auto,
            dump_layout_ir: None,
            dump_debug_pages: None,
        }
    }
}

/// Metadata of the produced e-book.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BookMetadata {
    pub title: String,
    pub author: String,
    pub language: String,
    pub identifier: String,
}

/// A logical chapter (h1) with nested-level blocks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Chapter {
    pub title: String,
    /// 1 = h1, 2 = h2, 3 = h3
    pub level: u8,
    pub blocks: Vec<ContentBlock>,
}

/// A single content block inside a chapter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ContentBlock {
    Heading { level: u8, text: String },
    Paragraph { text: String, indent: bool },
    /// Short / roster / copyright line rendered as `p.plain` (left aligned,
    /// no first-line indent).
    PlainParagraph { text: String },
    /// Ordered or unordered list rendered as `<ul>` / `<ol>`.
    List { ordered: bool, items: Vec<String> },
    /// Table rendered with `<thead>` headers and `<tbody>` rows.
    Table { headers: Vec<String>, rows: Vec<Vec<String>> },
    /// Callout box rendered as `<blockquote class="callout">`.
    Callout {
        title: Option<String>,
        paragraphs: Vec<String>,
    },
    /// Margin note rendered as `<aside class="margin-note">`.
    MarginNote { text: String },
    /// Table-of-contents entry.
    TocEntry {
        title: String,
        page_label: String,
        target_chapter: Option<String>,
    },
    /// EPUB 3 popup footnote section.
    FootnoteSection { notes: Vec<FootnoteItem> },
    /// Preformatted code block; whitespace and line breaks must be preserved.
    CodeBlock { code: String },
    Image { asset_id: String, caption: Option<String> },
    /// Full-page image (cover / title page / illustration page) embedded
    /// as-is without any surrounding text.
    PageImage { asset_id: String },
    /// Original page image with hidden OCR text (comparison mode).
    OcrFallbackPage { asset_id: String, hidden_text: String },
}

/// An image asset referenced by blocks via `asset_id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageAsset {
    pub id: String,
    pub file_name: String,
    pub data: Vec<u8>,
    pub media_type: String,
}

/// The unified semantic document produced by either channel.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BookDocument {
    pub metadata: BookMetadata,
    pub chapters: Vec<Chapter>,
    pub assets: Vec<ImageAsset>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_default_is_auto_250dpi() {
        let cfg = ConversionConfig::default();
        assert_eq!(cfg.mode, ConversionMode::Auto);
        assert_eq!(cfg.ocr_dpi, 250);
        assert_eq!(cfg.ocr_output_mode, OcrOutputMode::Reflow);
        assert!(cfg.prefer_gpu);
    }

    #[test]
    fn book_document_roundtrip_json() {
        let doc = BookDocument {
            metadata: BookMetadata {
                title: "测试书".into(),
                author: "作者".into(),
                language: "zh-CN".into(),
                identifier: "urn:uuid:test".into(),
            },
            chapters: vec![Chapter {
                title: "第一章".into(),
                level: 1,
                blocks: vec![
                    ContentBlock::Heading { level: 1, text: "第一章".into() },
                    ContentBlock::Paragraph { text: "正文。".into(), indent: true },
                    ContentBlock::Image { asset_id: "img1".into(), caption: None },
                    ContentBlock::OcrFallbackPage { asset_id: "p1".into(), hidden_text: "OCR".into() },
                ],
            }],
            assets: vec![ImageAsset {
                id: "img1".into(),
                file_name: "img1.png".into(),
                data: vec![1, 2, 3],
                media_type: "image/png".into(),
            }],
        };
        let json = serde_json::to_string(&doc).unwrap();
        let back: BookDocument = serde_json::from_str(&json).unwrap();
        assert_eq!(back.chapters.len(), 1);
        assert_eq!(back.chapters[0].blocks.len(), 4);
        assert_eq!(back.assets[0].data, vec![1, 2, 3]);
    }

    #[test]
    fn page_route_roundtrip() {
        let r = PageRoute::OcrScan { reason: ScanReason::BrokenUnicode };
        let s = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<PageRoute>(&s).unwrap(), r);
    }

    #[test]
    fn error_messages_are_chinese_friendly() {
        let e = crate::error::PipelineError::PdfiumLoad("not found".into());
        assert!(e.to_string().contains("无法加载 pdfium"));
        let e = crate::error::PipelineError::EncryptedPdf("x".into());
        assert!(e.to_string().contains("加密"));
    }
}
