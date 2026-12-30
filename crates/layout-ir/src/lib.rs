//! Layout intermediate representation (Layout IR) and layout reconstruction
//! engine for the PDF → EPUB pipeline.

pub mod english_dict;
pub mod geom;
pub mod header_footer;
pub mod ir;
pub mod paragraph;
pub mod profiler;
pub mod semantic;
pub mod typography;
pub mod xycut;

pub use geom::NormRect;
pub use header_footer::{filter_headers_footers, HeaderFooterFilter};
pub use paragraph::{merge_paragraphs, PageLayoutInput, ParagraphMerger};
pub use semantic::{reconstruct_pages, ReconciledLayout};
pub use typography::TypographyProfiler;
pub use xycut::{sort_page, sort_page_spans, LayoutMode};
pub use ir::{
    DocumentAST, ExtractSource, FillBox, FootnoteItem, ImageRegion, LineOrientation, PageIR,
    ParagraphKind, PhysicalLine, RawElement, RuleLine, SemanticBlock, TextSpan,
};
pub use profiler::{BookLayoutModel, BookLayoutProfiler};
