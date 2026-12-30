//! Layout intermediate representation (Layout IR) and layout reconstruction
//! engine for the PDF → EPUB pipeline.

pub mod geom;
pub mod header_footer;
pub mod ir;
pub mod paragraph;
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
    DocumentAST, ExtractSource, ImageRegion, PageIR, PhysicalLine, RawElement, SemanticBlock,
    TextSpan,
};
