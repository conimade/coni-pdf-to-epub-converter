//! Orchestration helpers for the V1.1 Layout IR conversion engine.
//!
//! Collects per-page [`PageIR`] values from vector / OCR extraction and turns
//! them into a semantic [`DocumentAST`] via the `layout-ir` algorithms. The
//! pipeline calls into this module for all non-`raw` layout modes; `raw` keeps
//! the V1.0 extraction path untouched.

use std::fs;
use std::path::Path;

use layout_ir::{DocumentAST, LayoutMode, PageIR};
use serde::{Deserialize, Serialize};

use crate::error::{PipelineError, Result};
use crate::ocr_adapter::{ocr_result_to_page_ir, OcrPageDims};
use crate::ocr_engine::OcrPageResult;

/// Combined debug dump written by `--dump-layout-ir`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LayoutIrDump {
    pub layout_mode: LayoutMode,
    pub pages: Vec<PageIR>,
    pub ast: DocumentAST,
}

/// Convert one OCR page result to `PageIR` using the raster/point geometry of
/// the page, without illustration filtering (scanned pages often consist of a
/// single full-page background image, which must not suppress all OCR text).
pub fn ocr_page_to_ir(
    result: &OcrPageResult,
    page_width_pt: f32,
    page_height_pt: f32,
    page_index: usize,
    dpi: u32,
) -> PageIR {
    let dims = OcrPageDims::from_points(
        page_width_pt.max(1.0),
        page_height_pt.max(1.0),
        dpi,
    );
    ocr_result_to_page_ir(result, dims, page_index, &[])
}

/// Merge semantic blocks from several layout runs into one AST for dumping.
pub fn combine_asts(runs: &[DocumentAST], page_count: usize) -> DocumentAST {
    let mut blocks = Vec::new();
    for run in runs {
        for block in &run.blocks {
            // Avoid duplicating consecutive page break markers across runs.
            if matches!(block, layout_ir::SemanticBlock::PageBreak)
                && matches!(blocks.last(), Some(layout_ir::SemanticBlock::PageBreak))
            {
                continue;
            }
            blocks.push(block.clone());
        }
    }
    let bookmarks = runs
        .iter()
        .flat_map(|r| r.bookmarks.iter().cloned())
        .collect::<Vec<_>>();
    let mut deduped: Vec<layout_ir::BookmarkEntry> = Vec::new();
    for bm in bookmarks {
        if !deduped.contains(&bm) {
            deduped.push(bm);
        }
    }
    DocumentAST {
        page_count,
        blocks,
        bookmarks: deduped,
    }
}

/// Write the Layout IR debug dump atomically (tmp → fsync → rename).
pub fn dump_layout_ir(
    path: &Path,
    mode: LayoutMode,
    pages: &[PageIR],
    ast: &DocumentAST,
) -> Result<()> {
    let dump = LayoutIrDump {
        layout_mode: mode,
        pages: pages.to_vec(),
        ast: ast.clone(),
    };
    let json = serde_json::to_string_pretty(&dump)
        .map_err(|e| PipelineError::Epub(format!("导出 Layout IR JSON 失败: {e}")))?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file_name = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "layout-ir.json".to_string());
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    let write_result = (|| -> Result<()> {
        use std::io::Write;
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_result
}

#[cfg(test)]
mod tests {
    use super::*;
    use layout_ir::{ExtractSource, NormRect, RawElement, SemanticBlock, TextSpan};

    #[test]
    fn dump_layout_ir_round_trips_pages_and_ast() {
        let dir = std::env::temp_dir().join(format!(
            "coni-layout-dump-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("nested").join("layout.json");
        let page = PageIR {
            page_index: 0,
            width_pt: 595.0,
            height_pt: 842.0,
            elements: vec![RawElement::TextSpan(TextSpan {
                text: "Hello".into(),
                bbox: NormRect::new(0.1, 0.1, 0.5, 0.12),
                font_size: 12.0,
                is_bold: false,
                is_monospace: false,
                font_name: "Helvetica".into(),
                source: ExtractSource::Vector,
            })],
            ..Default::default()
        };
        let ast = DocumentAST {
            page_count: 1,
            blocks: vec![SemanticBlock::Paragraph {
                text: "Hello".into(),
                kind: layout_ir::ParagraphKind::Prose,
            }],
            bookmarks: Vec::new(),
        };
        dump_layout_ir(&path, LayoutMode::Auto, std::slice::from_ref(&page), &ast).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let parsed: LayoutIrDump = serde_json::from_str(&text).unwrap();
        assert_eq!(parsed.layout_mode, LayoutMode::Auto);
        assert_eq!(parsed.pages.len(), 1);
        assert_eq!(parsed.pages[0].width_pt, 595.0);
        match &parsed.pages[0].elements[0] {
            RawElement::TextSpan(s) => {
                assert_eq!(s.font_name, "Helvetica");
                assert_eq!(s.font_size, 12.0);
                assert!((s.bbox.x1 - 0.5).abs() < 1e-6);
            }
            _ => panic!("expected text span"),
        }
        assert_eq!(parsed.ast.blocks.len(), 1);
        // No leftover temp files.
        let leftovers: Vec<_> = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ocr_page_to_ir_normalizes_and_clamps_boxes() {
        let result = OcrPageResult {
            text: "Hello".into(),
            boxes: vec![crate::ocr_engine::OcrTextBox {
                x0: -5.0,
                y0: 10.0,
                x1: 150.0,
                y1: 40.0,
                text: "Hello".into(),
                confidence: 0.99,
            }],
        };
        let page = ocr_page_to_ir(&result, 612.0, 792.0, 3, 144);
        assert_eq!(page.page_index, 3);
        assert_eq!(page.spans().count(), 1);
        let span = page.spans().next().unwrap();
        assert_eq!(span.source, ExtractSource::Ocr);
        assert!(span.bbox.x0 >= 0.0 && span.bbox.x1 <= 1.0);
        assert!(span.bbox.y0 >= 0.0 && span.bbox.y1 <= 1.0);
    }
}
