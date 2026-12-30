//! End-to-end conversion pipeline.
//!
//! Integrates [`PdfiumLoader`] → [`PageClassifier`] → [`text_extract`] /
//! [`OcrEngine`] → [`EpubWriter`]. Progress and per-page routing decisions are
//! streamed through a `crossbeam-channel` as [`PipelineEvent`] values, and a
//! cooperative [`CancellationToken`] stops a run between pages.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crossbeam_channel::Sender;
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use layout_ir::{DocumentAST, LayoutMode, PageIR};

use crate::classifier::PageClassifier;
use crate::epub_writer::EpubWriter;
use crate::error::{PipelineError, Result};
use crate::image_encode::compress_rgba_for_epub;
use crate::layout_bridge::ast_to_book_document;
use crate::layout_engine::{combine_asts, dump_layout_ir, ocr_page_to_ir};
use crate::model::{
    BookDocument, BookMetadata, Chapter, ContentBlock, ConversionConfig, ImageAsset, OcrOutputMode,
    PageRoute, ScanReason,
};
use crate::model_mgr::ModelManager;
use crate::ocr_engine::{ocr_to_blocks, OcrEngine, OcrPageResult};
use crate::pdf_loader::{self, PdfiumLoader};
use crate::text_extract::{
    collect_assets, extract_chapters, extract_layout_page, extract_text_page, TextPage,
};

/// Progress stage labels shown in the UI.
pub const STAGE_CLASSIFY: &str = "检测中";
pub const STAGE_CONVERT: &str = "转换中";
pub const STAGE_OCR: &str = "OCR 识别中";
pub const STAGE_PACK: &str = "打包中";
pub const STAGE_DONE: &str = "已完成";

/// Rasterization DPI for image-only pages (covers, title pages, illustrations).
const IMAGE_PAGE_DPI: u32 = 150;

/// Events emitted by the conversion pipeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PipelineEvent {
    PageClassified {
        task_id: String,
        page_idx: usize,
        route: PageRoute,
    },
    ProgressUpdated {
        task_id: String,
        current_page: usize,
        total_pages: usize,
        stage: String,
    },
    TaskCompleted {
        task_id: String,
        output_path: String,
        warnings: Vec<String>,
    },
    TaskFailed {
        task_id: String,
        error_msg: String,
    },
}

/// Lightweight cooperative cancellation token (cloneable, thread-safe).
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    flag: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self::default()
    }

    /// Request cancellation. Safe to call from any thread.
    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// Clear the cancellation flag so the token can be reused.
    pub fn reset(&self) {
        self.flag.store(false, Ordering::SeqCst);
    }
}

/// Pluggable OCR backend so tests (and alternative engines) can run without
/// ONNX models. The production implementation is [`OcrEngine`].
pub trait OcrBackend: Send {
    fn recognize_page(&mut self, page: &PdfPage, dpi: u32) -> Result<OcrPageResult>;
}

impl OcrBackend for OcrEngine {
    fn recognize_page(&mut self, page: &PdfPage, dpi: u32) -> Result<OcrPageResult> {
        self.recognize_pdf_page(page, dpi)
    }
}

/// Result of a successful conversion run.
#[derive(Debug, Clone)]
pub struct ConversionOutcome {
    pub output_path: PathBuf,
    pub warnings: Vec<String>,
    pub page_routes: Vec<PageRoute>,
}

/// Per-page inspection result used by the GUI preview panel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PageInspection {
    pub page_index: usize,
    pub auto_route: PageRoute,
    pub effective_route: PageRoute,
}

/// Result of inspecting a PDF without converting it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentInspection {
    pub title: String,
    pub page_count: usize,
    pub pages: Vec<PageInspection>,
    /// Flattened outline: `(title, level, page_index)`.
    pub outline: Vec<(String, u8, Option<usize>)>,
}

/// Classify every page of a PDF without running OCR or writing output.
pub fn inspect_pdf(pdf_path: &Path, config: &ConversionConfig) -> Result<DocumentInspection> {
    let loader = PdfiumLoader::new()?;
    let doc = loader.open(pdf_path)?;
    let page_count = PdfiumLoader::page_count(&doc);
    let title = pdf_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "未命名".to_string());

    let mut pages = Vec::with_capacity(page_count);
    for i in 0..page_count {
        let page = loader.page(&doc, i)?;
        let auto_route = PageClassifier::classify_page_at(&page, i);
        let page_override = config
            .page_overrides
            .iter()
            .rev()
            .find(|(idx, _)| *idx == i)
            .map(|(_, r)| r.clone());
        let effective_route =
            PageClassifier::resolve_route(auto_route.clone(), config.mode, page_override);
        pages.push(PageInspection {
            page_index: i,
            auto_route,
            effective_route,
        });
    }

    let mut outline = Vec::new();
    pdf_loader::flatten_outlines(&pdf_loader::extract_outlines(&doc), 1, &mut outline);

    Ok(DocumentInspection {
        title,
        page_count,
        pages,
        outline,
    })
}

/// Render a page thumbnail PNG (used by the GUI preview panel).
pub fn render_page_thumbnail(pdf_path: &Path, page_index: usize, max_size: i32) -> Result<Vec<u8>> {
    let loader = PdfiumLoader::new()?;
    let doc = loader.open(pdf_path)?;
    let page = loader.page(&doc, page_index)?;
    pdf_loader::render_thumbnail_png(&page, max_size)
}

/// The main conversion pipeline for a single PDF task.
pub struct ConversionPipeline {
    config: ConversionConfig,
    events: Sender<PipelineEvent>,
    cancel: CancellationToken,
    ocr: Option<Box<dyn OcrBackend>>,
}

impl ConversionPipeline {
    /// Create a pipeline using the real ONNX OCR engine (loaded lazily only
    /// when a page is routed to OCR).
    pub fn new(
        config: ConversionConfig,
        events: Sender<PipelineEvent>,
        cancel: CancellationToken,
    ) -> Self {
        Self {
            config,
            events,
            cancel,
            ocr: None,
        }
    }

    /// Create a pipeline with a pre-built OCR backend (bypasses model lookup).
    pub fn with_ocr_backend(
        config: ConversionConfig,
        events: Sender<PipelineEvent>,
        cancel: CancellationToken,
        backend: Box<dyn OcrBackend>,
    ) -> Self {
        Self {
            config,
            events,
            cancel,
            ocr: Some(backend),
        }
    }

    pub fn config(&self) -> &ConversionConfig {
        &self.config
    }

    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    fn emit(&self, event: PipelineEvent) {
        let _ = self.events.send(event);
    }

    fn check_cancel(&self) -> Result<()> {
        if self.cancel.is_cancelled() {
            Err(PipelineError::Cancelled)
        } else {
            Ok(())
        }
    }

    fn ensure_ocr_engine(&mut self) -> Result<()> {
        if self.ocr.is_some() {
            return Ok(());
        }
        let mgr = match self.config.model_dir.as_deref() {
            Some(dir) if !dir.trim().is_empty() => ModelManager::with_dir(dir),
            _ => ModelManager::new(),
        };
        let engine = OcrEngine::from_model_manager(&mgr, self.config.prefer_gpu)?;
        self.ocr = Some(Box::new(engine));
        Ok(())
    }

    fn resolve_output_target(&self, pdf_path: &Path) -> PathBuf {
        let stem = pdf_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "output".to_string());
        let out_dir = self
            .config
            .output_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(crate::model::default_output_dir)
            .unwrap_or_else(|| {
                pdf_path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."))
            });
        out_dir.join(format!("{stem}.epub"))
    }

    /// Run a full conversion for one PDF and emit task lifecycle events.
    ///
    /// On failure a [`PipelineEvent::TaskFailed`] is emitted before the error
    /// is returned. On success [`PipelineEvent::TaskCompleted`] is emitted.
    pub fn run_task(&mut self, task_id: &str, pdf_path: &Path) -> Result<ConversionOutcome> {
        let result = self.run_task_inner(task_id, pdf_path);
        match &result {
            Ok(outcome) => self.emit(PipelineEvent::TaskCompleted {
                task_id: task_id.to_string(),
                output_path: outcome.output_path.to_string_lossy().into_owned(),
                warnings: outcome.warnings.clone(),
            }),
            Err(err) => self.emit(PipelineEvent::TaskFailed {
                task_id: task_id.to_string(),
                error_msg: err.to_string(),
            }),
        }
        result
    }

    fn run_task_inner(&mut self, task_id: &str, pdf_path: &Path) -> Result<ConversionOutcome> {
        self.check_cancel()?;
        let loader = PdfiumLoader::new()?;
        let doc = loader.open(pdf_path)?;
        let total = PdfiumLoader::page_count(&doc);
        if total == 0 {
            return Err(PipelineError::CorruptPdf(format!(
                "PDF 不包含任何页面: {}",
                pdf_path.display()
            )));
        }
        let title = pdf_path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "未命名书籍".to_string());
        let mut warnings: Vec<String> = Vec::new();

        // ---- Phase 1: per-page classification ----
        self.emit(PipelineEvent::ProgressUpdated {
            task_id: task_id.to_string(),
            current_page: 0,
            total_pages: total,
            stage: STAGE_CLASSIFY.to_string(),
        });
        let mut routes: Vec<PageRoute> = Vec::with_capacity(total);
        for i in 0..total {
            self.check_cancel()?;
            let page = loader.page(&doc, i)?;
            let auto_route = PageClassifier::classify_page_at(&page, i);
            let page_override = self
                .config
                .page_overrides
                .iter()
                .rev()
                .find(|(idx, _)| *idx == i)
                .map(|(_, r)| r.clone());
            let effective =
                PageClassifier::resolve_route(auto_route, self.config.mode, page_override);
            routes.push(effective.clone());
            self.emit(PipelineEvent::PageClassified {
                task_id: task_id.to_string(),
                page_idx: i,
                route: effective,
            });
            self.emit(PipelineEvent::ProgressUpdated {
                task_id: task_id.to_string(),
                current_page: i + 1,
                total_pages: total,
                stage: STAGE_CLASSIFY.to_string(),
            });
        }

        // Load OCR models up front if any page needs OCR; a missing/corrupt
        // model set is a task-level failure (the UI prompts to download).
        let needs_ocr = routes.iter().any(|r| matches!(r, PageRoute::OcrScan { .. }));
        if needs_ocr {
            self.ensure_ocr_engine()?;
        }

        self.check_cancel()?;

        // ---- Phase 2: layout reconstruction modes (V1.1) ----
        if self.config.layout_mode != LayoutMode::Raw {
            return self.run_layout_task(
                task_id, &loader, &doc, total, &routes, &title, pdf_path,
            );
        }

        // ---- Phase 2 (raw): V1.0 per-page conversion in document order ----
        self.emit(PipelineEvent::ProgressUpdated {
            task_id: task_id.to_string(),
            current_page: 0,
            total_pages: total,
            stage: STAGE_CONVERT.to_string(),
        });

        let mut chapters: Vec<Chapter> = Vec::new();
        let mut assets: Vec<ImageAsset> = Vec::new();
        let mut pending_vector: Vec<TextPage> = Vec::new();

        let flush_vector = |pending: &mut Vec<TextPage>,
                            chapters: &mut Vec<Chapter>,
                            assets: &mut Vec<ImageAsset>| {
            if pending.is_empty() {
                return;
            }
            let run_chapters = extract_chapters(pending, &title);
            chapters.extend(run_chapters);
            assets.extend(collect_assets(pending));
            pending.clear();
        };

        for (i, route) in routes.iter().cloned().enumerate() {
            self.check_cancel()?;
            let stage = if matches!(route, PageRoute::OcrScan { .. }) {
                STAGE_OCR
            } else {
                STAGE_CONVERT
            };
            self.emit(PipelineEvent::ProgressUpdated {
                task_id: task_id.to_string(),
                current_page: i,
                total_pages: total,
                stage: stage.to_string(),
            });

            match route {
                PageRoute::VectorText => {
                    let page = loader.page(&doc, i)?;
                    match extract_text_page(&doc, &page, i) {
                        Ok(text_page) => pending_vector.push(text_page),
                        Err(e) => {
                            flush_vector(&mut pending_vector, &mut chapters, &mut assets);
                            let msg = format!("第 {} 页文本解码失败: {e}", i + 1);
                            warnings.push(msg.clone());
                            chapters.push(Chapter {
                                title: format!("第 {} 页", i + 1),
                                level: 1,
                                blocks: vec![ContentBlock::Paragraph {
                                    text: format!("【{msg}】"),
                                    indent: false,
                                }],
                            });
                        }
                    }
                }
                PageRoute::OcrScan { .. } => {
                    // Keep document order: flush any preceding vector run.
                    flush_vector(&mut pending_vector, &mut chapters, &mut assets);
                    let page = loader.page(&doc, i)?;
                    let dpi = self.config.ocr_dpi;
                    let result = match self.ocr.as_mut() {
                        Some(engine) => engine.recognize_page(&page, dpi),
                        None => Err(PipelineError::OcrFailed("OCR 引擎未初始化".into())),
                    };
                    match result {
                        Ok(ocr_result) => {
                            match self.config.ocr_output_mode {
                                OcrOutputMode::Reflow => {
                                    let mut blocks = ocr_to_blocks(
                                        &ocr_result,
                                        OcrOutputMode::Reflow,
                                        &format!("ocr-page-{i}"),
                                    );
                                    if blocks.is_empty() {
                                        let msg = format!("第 {} 页未识别出文字", i + 1);
                                        warnings.push(msg.clone());
                                        blocks.push(ContentBlock::Paragraph {
                                            text: format!("【{msg}】"),
                                            indent: false,
                                        });
                                    }
                                    chapters.push(Chapter {
                                        title: format!("第 {} 页（OCR）", i + 1),
                                        level: 1,
                                        blocks,
                                    });
                                }
                                OcrOutputMode::OriginalImageWithHiddenText => {
                                    let asset_id = format!("ocr-page-{i}");
                                    match encode_page_jpeg(&page, dpi) {
                                        Ok(data) => {
                                            assets.push(ImageAsset {
                                                id: asset_id.clone(),
                                                file_name: format!("{asset_id}.jpg"),
                                                data,
                                                media_type: "image/jpeg".to_string(),
                                            });
                                            chapters.push(Chapter {
                                                title: format!("第 {} 页（OCR）", i + 1),
                                                level: 1,
                                                blocks: ocr_to_blocks(
                                                    &ocr_result,
                                                    OcrOutputMode::OriginalImageWithHiddenText,
                                                    &asset_id,
                                                ),
                                            });
                                        }
                                        Err(e) => {
                                            let msg = format!(
                                                "第 {} 页原图对照模式渲染失败: {e}",
                                                i + 1
                                            );
                                            warnings.push(msg.clone());
                                            chapters.push(Chapter {
                                                title: format!("第 {} 页（OCR）", i + 1),
                                                level: 1,
                                                blocks: vec![ContentBlock::Paragraph {
                                                    text: format!("【{msg}】"),
                                                    indent: false,
                                                }],
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            // Single-page OCR failure must not abort the whole book.
                            let msg = format!("第 {} 页 OCR 识别失败: {e}", i + 1);
                            warnings.push(msg.clone());
                            chapters.push(Chapter {
                                title: format!("第 {} 页（OCR）", i + 1),
                                level: 1,
                                blocks: vec![ContentBlock::Paragraph {
                                    text: format!("【{msg}】"),
                                    indent: false,
                                }],
                            });
                        }
                    }
                }
                PageRoute::ImagePage => {
                    // Keep document order: flush any preceding vector run.
                    flush_vector(&mut pending_vector, &mut chapters, &mut assets);
                    let page = loader.page(&doc, i)?;
                    let asset_id = format!("page-image-{i}");
                    match encode_page_jpeg(&page, IMAGE_PAGE_DPI) {
                        Ok(data) => {
                            assets.push(ImageAsset {
                                id: asset_id.clone(),
                                file_name: format!("{asset_id}.jpg"),
                                data,
                                media_type: "image/jpeg".to_string(),
                            });
                            chapters.push(Chapter {
                                title: format!("第 {} 页", i + 1),
                                level: 1,
                                blocks: vec![ContentBlock::PageImage { asset_id }],
                            });
                        }
                        Err(e) => {
                            let msg = format!("第 {} 页图片渲染失败: {e}", i + 1);
                            warnings.push(msg.clone());
                            chapters.push(Chapter {
                                title: format!("第 {} 页", i + 1),
                                level: 1,
                                blocks: vec![ContentBlock::Paragraph {
                                    text: format!("【{msg}】"),
                                    indent: false,
                                }],
                            });
                        }
                    }
                }
                PageRoute::Blank => {
                    // Nothing to emit for blank pages.
                }
            }

            self.emit(PipelineEvent::ProgressUpdated {
                task_id: task_id.to_string(),
                current_page: i + 1,
                total_pages: total,
                stage: stage.to_string(),
            });
        }
        flush_vector(&mut pending_vector, &mut chapters, &mut assets);

        if chapters.is_empty() {
            warnings.push("文档中没有可提取的文本或可识别的图像".to_string());
            chapters.push(Chapter {
                title: title.clone(),
                level: 1,
                blocks: vec![ContentBlock::Paragraph {
                    text: "【文档中没有可提取的文本或可识别的图像】".to_string(),
                    indent: false,
                }],
            });
        }

        self.check_cancel()?;

        // ---- Phase 3: EPUB packaging (atomic write) ----
        self.emit(PipelineEvent::ProgressUpdated {
            task_id: task_id.to_string(),
            current_page: total,
            total_pages: total,
            stage: STAGE_PACK.to_string(),
        });
        let document = BookDocument {
            metadata: BookMetadata {
                title,
                author: String::new(),
                language: "zh-CN".to_string(),
                identifier: String::new(),
            },
            chapters,
            assets,
        };
        let target = self.resolve_output_target(pdf_path);
        let output_path = EpubWriter::new().write_to_path(&document, &target)?;

        self.emit(PipelineEvent::ProgressUpdated {
            task_id: task_id.to_string(),
            current_page: total,
            total_pages: total,
            stage: STAGE_DONE.to_string(),
        });

        Ok(ConversionOutcome {
            output_path,
            warnings,
            page_routes: routes,
        })
    }

    /// V1.1 layout reconstruction path (`auto` / `single` / `double`).
    ///
    /// Vector and reflowed-OCR pages are collected as `PageIR`s in document
    /// order, reconstructed into a `DocumentAST` (header/footer filtering,
    /// XY-cut reading order, typography profiling, paragraph merging and
    /// semantic mapping) and then split into EPUB chapters. Image pages and
    /// OCR "original image with hidden text" pages keep their dedicated
    /// chapter rendering and preserve document order between layout runs.
    #[allow(clippy::too_many_arguments)]
    fn run_layout_task(
        &mut self,
        task_id: &str,
        loader: &PdfiumLoader,
        doc: &PdfDocument<'_>,
        total: usize,
        routes: &[PageRoute],
        title: &str,
        pdf_path: &Path,
    ) -> Result<ConversionOutcome> {
        enum Slot {
            Page(PageIR),
            Fixed(Chapter),
        }

        let mode = self.config.layout_mode;
        let title = title.to_string();
        let bookmarks = crate::text_extract::extract_bookmarks(doc, total);
        let mut warnings: Vec<String> = Vec::new();
        let mut slots: Vec<Slot> = Vec::new();
        let mut all_pages: Vec<PageIR> = Vec::new();
        let mut assets: Vec<ImageAsset> = Vec::new();
        let mut seen_assets: HashSet<String> = HashSet::new();
        let mut push_asset = |asset: ImageAsset, assets: &mut Vec<ImageAsset>| {
            if seen_assets.insert(asset.id.clone()) {
                assets.push(asset);
            }
        };

        self.emit(PipelineEvent::ProgressUpdated {
            task_id: task_id.to_string(),
            current_page: 0,
            total_pages: total,
            stage: STAGE_CONVERT.to_string(),
        });

        for (i, route) in routes.iter().cloned().enumerate() {
            self.check_cancel()?;
            let stage = if matches!(route, PageRoute::OcrScan { .. }) {
                STAGE_OCR
            } else {
                STAGE_CONVERT
            };
            self.emit(PipelineEvent::ProgressUpdated {
                task_id: task_id.to_string(),
                current_page: i,
                total_pages: total,
                stage: stage.to_string(),
            });

            match route {
                PageRoute::VectorText => {
                    let page = loader.page(doc, i)?;
                    match extract_layout_page(doc, &page, i) {
                        Ok(layout_page) => {
                            for img in layout_page.images {
                                push_asset(
                                    ImageAsset {
                                        id: img.asset_id.clone(),
                                        file_name: img.file_name.clone(),
                                        data: img.data.clone(),
                                        media_type: img.media_type.clone(),
                                    },
                                    &mut assets,
                                );
                            }
                            slots.push(Slot::Page(layout_page.ir.clone()));
                            all_pages.push(layout_page.ir);
                        }
                        Err(e) => {
                            let msg = format!("第 {} 页文本解码失败: {e}", i + 1);
                            warnings.push(msg.clone());
                            slots.push(Slot::Fixed(Chapter {
                                title: format!("第 {} 页", i + 1),
                                level: 1,
                                blocks: vec![ContentBlock::Paragraph {
                                    text: format!("【{msg}】"),
                                    indent: false,
                                }],
                            }));
                        }
                    }
                }
                PageRoute::OcrScan { .. } => {
                    let page = loader.page(doc, i)?;
                    let dpi = self.config.ocr_dpi;
                    let output_mode = self.config.ocr_output_mode;
                    let result = match self.ocr.as_mut() {
                        Some(engine) => engine.recognize_page(&page, dpi),
                        None => Err(PipelineError::OcrFailed("OCR 引擎未初始化".into())),
                    };
                    match result {
                        Ok(ocr_result) => match output_mode {
                            OcrOutputMode::Reflow => {
                                let ir = ocr_page_to_ir(
                                    &ocr_result,
                                    page.width().value,
                                    page.height().value,
                                    i,
                                    dpi,
                                );
                                if ir.spans().next().is_none() {
                                    let msg = format!("第 {} 页未识别出文字", i + 1);
                                    warnings.push(msg.clone());
                                    slots.push(Slot::Fixed(Chapter {
                                        title: format!("第 {} 页（OCR）", i + 1),
                                        level: 1,
                                        blocks: vec![ContentBlock::Paragraph {
                                            text: format!("【{msg}】"),
                                            indent: false,
                                        }],
                                    }));
                                } else {
                                    slots.push(Slot::Page(ir.clone()));
                                    all_pages.push(ir);
                                }
                            }
                            OcrOutputMode::OriginalImageWithHiddenText => {
                                let asset_id = format!("ocr-page-{i}");
                                match encode_page_jpeg(&page, dpi) {
                                    Ok(data) => {
                                        push_asset(
                                            ImageAsset {
                                                id: asset_id.clone(),
                                                file_name: format!("{asset_id}.jpg"),
                                                data,
                                                media_type: "image/jpeg".to_string(),
                                            },
                                            &mut assets,
                                        );
                                        slots.push(Slot::Fixed(Chapter {
                                            title: format!("第 {} 页（OCR）", i + 1),
                                            level: 1,
                                            blocks: ocr_to_blocks(
                                                &ocr_result,
                                                OcrOutputMode::OriginalImageWithHiddenText,
                                                &asset_id,
                                            ),
                                        }));
                                    }
                                    Err(e) => {
                                        let msg = format!(
                                            "第 {} 页原图对照模式渲染失败: {e}",
                                            i + 1
                                        );
                                        warnings.push(msg.clone());
                                        slots.push(Slot::Fixed(Chapter {
                                            title: format!("第 {} 页（OCR）", i + 1),
                                            level: 1,
                                            blocks: vec![ContentBlock::Paragraph {
                                                text: format!("【{msg}】"),
                                                indent: false,
                                            }],
                                        }));
                                    }
                                }
                            }
                        },
                        Err(e) => {
                            let msg = format!("第 {} 页 OCR 识别失败: {e}", i + 1);
                            warnings.push(msg.clone());
                            slots.push(Slot::Fixed(Chapter {
                                title: format!("第 {} 页（OCR）", i + 1),
                                level: 1,
                                blocks: vec![ContentBlock::Paragraph {
                                    text: format!("【{msg}】"),
                                    indent: false,
                                }],
                            }));
                        }
                    }
                }
                PageRoute::ImagePage => {
                    let page = loader.page(doc, i)?;
                    let asset_id = format!("page-image-{i}");
                    match encode_page_jpeg(&page, IMAGE_PAGE_DPI) {
                        Ok(data) => {
                            push_asset(
                                ImageAsset {
                                    id: asset_id.clone(),
                                    file_name: format!("{asset_id}.jpg"),
                                    data,
                                    media_type: "image/jpeg".to_string(),
                                },
                                &mut assets,
                            );
                            slots.push(Slot::Fixed(Chapter {
                                title: format!("第 {} 页", i + 1),
                                level: 1,
                                blocks: vec![ContentBlock::PageImage { asset_id }],
                            }));
                        }
                        Err(e) => {
                            let msg = format!("第 {} 页图片渲染失败: {e}", i + 1);
                            warnings.push(msg.clone());
                            slots.push(Slot::Fixed(Chapter {
                                title: format!("第 {} 页", i + 1),
                                level: 1,
                                blocks: vec![ContentBlock::Paragraph {
                                    text: format!("【{msg}】"),
                                    indent: false,
                                }],
                            }));
                        }
                    }
                }
                PageRoute::Blank => {}
            }

            self.emit(PipelineEvent::ProgressUpdated {
                task_id: task_id.to_string(),
                current_page: i + 1,
                total_pages: total,
                stage: stage.to_string(),
            });
        }

        // ---- Build chapters by grouping consecutive layout pages ----
        let mut chapters: Vec<Chapter> = Vec::new();
        let mut run_asts: Vec<DocumentAST> = Vec::new();
        let mut pending_run: Vec<PageIR> = Vec::new();
        let body_assets = assets.clone();

        let flush_run = |run: &mut Vec<PageIR>,
                         chapters: &mut Vec<Chapter>,
                         run_asts: &mut Vec<DocumentAST>,
                         assets: &[ImageAsset]| {
            if run.is_empty() {
                return;
            }
            let layout = layout_ir::reconstruct_pages_with_bookmarks(run, mode, &bookmarks);
            run_asts.push(layout.ast.clone());
            let doc = ast_to_book_document(&layout.ast, &title, "zh-CN", assets.to_vec());
            chapters.extend(doc.chapters);
            run.clear();
        };

        for slot in slots {
            match slot {
                Slot::Page(page) => pending_run.push(page),
                Slot::Fixed(chapter) => {
                    flush_run(&mut pending_run, &mut chapters, &mut run_asts, &body_assets);
                    chapters.push(chapter);
                }
            }
        }
        flush_run(&mut pending_run, &mut chapters, &mut run_asts, &body_assets);

        let mut combined_ast = combine_asts(&run_asts, all_pages.len());
        combined_ast.bookmarks = bookmarks.clone();
        if let Some(dump_path) = self.config.dump_layout_ir.as_deref() {
            let trimmed = dump_path.trim();
            if !trimmed.is_empty() {
                dump_layout_ir(Path::new(trimmed), mode, &all_pages, &combined_ast)?;
            }
        }
        if let Some(debug_dir) = self.config.dump_debug_pages.as_deref() {
            let trimmed = debug_dir.trim();
            if !trimmed.is_empty() {
                crate::debug_pages::dump_debug_pages(Path::new(trimmed), mode, &all_pages)?;
            }
        }

        if chapters.is_empty() {
            warnings.push("文档中没有可提取的文本或可识别的图像".to_string());
            chapters.push(Chapter {
                title: title.clone(),
                level: 1,
                blocks: vec![ContentBlock::Paragraph {
                    text: "【文档中没有可提取的文本或可识别的图像】".to_string(),
                    indent: false,
                }],
            });
        }

        self.check_cancel()?;

        // ---- EPUB packaging (atomic write) ----
        self.emit(PipelineEvent::ProgressUpdated {
            task_id: task_id.to_string(),
            current_page: total,
            total_pages: total,
            stage: STAGE_PACK.to_string(),
        });
        let document = BookDocument {
            metadata: BookMetadata {
                title,
                author: String::new(),
                language: "zh-CN".to_string(),
                identifier: String::new(),
            },
            chapters,
            assets,
        };
        let target = self.resolve_output_target(pdf_path);
        let output_path = EpubWriter::new().write_to_path(&document, &target)?;

        self.emit(PipelineEvent::ProgressUpdated {
            task_id: task_id.to_string(),
            current_page: total,
            total_pages: total,
            stage: STAGE_DONE.to_string(),
        });

        Ok(ConversionOutcome {
            output_path,
            warnings,
            page_routes: routes.to_vec(),
        })
    }
}

/// Render a page image for EPUB embedding, JPEG-compressed via mozjpeg-rs.
fn encode_page_jpeg(page: &PdfPage, dpi: u32) -> Result<Vec<u8>> {
    let rgba = pdf_loader::render_page_image(page, dpi)?;
    compress_rgba_for_epub(&rgba)
}

/// Convenience helper to convert a single PDF on the calling thread.
///
/// The GUI should call this from a background worker thread (or construct a
/// [`ConversionPipeline`] itself) so the UI message loop is never blocked.
pub fn convert_pdf_blocking(
    task_id: &str,
    pdf_path: &Path,
    config: ConversionConfig,
    events: Sender<PipelineEvent>,
    cancel: CancellationToken,
) -> Result<ConversionOutcome> {
    let mut pipeline = ConversionPipeline::new(config, events, cancel);
    pipeline.run_task(task_id, pdf_path)
}

/// Default page route override helper for forced OCR pages.
pub fn forced_ocr_route() -> PageRoute {
    PageRoute::OcrScan {
        reason: ScanReason::UserForced,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ocr_engine::OcrTextBox;
    use std::io::Cursor;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    // ---------- Minimal valid PDF generator (uncompressed, Helvetica) ----------

    fn pdf_escape(s: &str) -> String {
        s.replace('\\', "\\\\")
            .replace('(', "\\(")
            .replace(')', "\\)")
    }

    /// Each element is either `Some(text_lines)` for a vector text page or
    /// `None` for a blank page.
    fn build_test_pdf(pages: &[Option<&[&str]>]) -> Vec<u8> {
        let streams: Vec<String> = pages
            .iter()
            .map(|page| match page {
                Some(lines) => {
                    let mut s = String::from("BT\n/F1 12 Tf\n14 TL\n72 720 Td\n");
                    for line in *lines {
                        s.push_str(&format!("({}) Tj\nT*\n", pdf_escape(line)));
                    }
                    s.push_str("ET\n");
                    s
                }
                None => String::new(),
            })
            .collect();
        build_test_pdf_streams(&streams)
    }

    /// Build a PDF where each page uses the supplied raw content stream.
    fn build_test_pdf_streams(streams: &[String]) -> Vec<u8> {
        let page_count = streams.len();
        let first_page_obj = 4usize;
        // Object numbering: 1 catalog, 2 pages, 3 font, then page/content pairs.
        let mut objects: Vec<String> = Vec::new();
        objects.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
        let kids: Vec<String> = (0..page_count)
            .map(|i| format!("{} 0 R", first_page_obj + i * 2))
            .collect();
        objects.push(format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            kids.join(" "),
            page_count
        ));
        objects.push(
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>"
                .to_string(),
        );

        for (i, stream) in streams.iter().enumerate() {
            let page_obj = first_page_obj + i * 2;
            let content_obj = page_obj + 1;
            objects.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
                content_obj
            ));
            objects.push(format!(
                "<< /Length {} >>\nstream\n{}endstream",
                stream.len(),
                stream
            ));
        }

        let mut out = String::from("%PDF-1.4\n%\u{00E2}\u{00E3}\u{00CF}\u{00D3}\n");
        let mut offsets: Vec<usize> = Vec::new();
        for (idx, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.push_str(&format!("{} 0 obj\n{}\nendobj\n", idx + 1, body));
        }
        let xref_pos = out.len();
        out.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
        out.push_str("0000000000 65535 f \n");
        for off in &offsets {
            out.push_str(&format!("{:010} 00000 n \n", off));
        }
        out.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            objects.len() + 1,
            xref_pos
        ));
        out.into_bytes()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coni-pipeline-test-{}-{}-{}",
            tag,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_pdf(dir: &Path, name: &str, pages: &[Option<&[&str]>]) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, build_test_pdf(pages)).unwrap();
        path
    }

    fn drain_events(rx: &crossbeam_channel::Receiver<PipelineEvent>) -> Vec<PipelineEvent> {
        rx.try_iter().collect()
    }

    fn event_task_completed(events: &[PipelineEvent]) -> Option<(String, Vec<String>)> {
        events.iter().find_map(|e| match e {
            PipelineEvent::TaskCompleted {
                output_path,
                warnings,
                ..
            } => Some((output_path.clone(), warnings.clone())),
            _ => None,
        })
    }

    fn event_failed(events: &[PipelineEvent]) -> Option<String> {
        events.iter().find_map(|e| match e {
            PipelineEvent::TaskFailed { error_msg, .. } => Some(error_msg.clone()),
            _ => None,
        })
    }

    fn classified_routes(events: &[PipelineEvent]) -> Vec<(usize, PageRoute)> {
        events
            .iter()
            .filter_map(|e| match e {
                PipelineEvent::PageClassified { page_idx, route, .. } => {
                    Some((*page_idx, route.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn read_epub_entries(path: &Path) -> Vec<(String, Vec<u8>)> {
        use std::io::Read;
        let data = std::fs::read(path).unwrap();
        let mut archive = zip::ZipArchive::new(Cursor::new(data)).unwrap();
        let mut out = Vec::new();
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).unwrap();
            let name = f.name().to_string();
            let mut buf = Vec::new();
            f.read_to_end(&mut buf).unwrap();
            out.push((name, buf));
        }
        out
    }

    fn chapter_xhtml_texts(path: &Path) -> Vec<String> {
        let entries = read_epub_entries(path);
        let mut chapters: Vec<(String, String)> = entries
            .into_iter()
            .filter(|(n, _)| n.starts_with("OEBPS/text/chapter-") && n.ends_with(".xhtml"))
            .map(|(n, d)| (n, String::from_utf8(d).unwrap()))
            .collect();
        chapters.sort_by(|a, b| a.0.cmp(&b.0));
        chapters.into_iter().map(|(_, x)| x).collect()
    }

    // ---------- Fake OCR backend ----------

    struct FakeOcr {
        calls: Arc<AtomicUsize>,
        delay: Duration,
        fail_on_call: Option<usize>,
    }

    impl FakeOcr {
        fn new(calls: Arc<AtomicUsize>) -> Self {
            Self {
                calls,
                delay: Duration::ZERO,
                fail_on_call: None,
            }
        }
    }

    impl OcrBackend for FakeOcr {
        fn recognize_page(&mut self, _page: &PdfPage, _dpi: u32) -> Result<OcrPageResult> {
            let call = self.calls.fetch_add(1, Ordering::SeqCst);
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
            if self.fail_on_call == Some(call) {
                return Err(PipelineError::OcrFailed("模拟 OCR 故障".into()));
            }
            let box1 = OcrTextBox {
                x0: 10.0,
                y0: 10.0,
                x1: 300.0,
                y1: 40.0,
                text: format!("模拟 OCR 识别文本 {}", call + 1),
                confidence: 0.99,
            };
            Ok(OcrPageResult {
                text: box1.text.clone(),
                boxes: vec![box1],
            })
        }
    }

    // ---------- Tests ----------

    #[test]
    fn cancellation_token_basics() {
        let token = CancellationToken::new();
        assert!(!token.is_cancelled());
        token.cancel();
        assert!(token.is_cancelled());
        assert!(token.clone().is_cancelled());
        token.reset();
        assert!(!token.is_cancelled());
    }

    #[test]
    fn inspect_pdf_reports_auto_and_effective_routes() {
        let dir = temp_dir("inspect");
        let pages: &[Option<&[&str]>] = &[
            Some(&["Hello vector page one."]),
            None,
            Some(&["Hello vector page three."]),
        ];
        let pdf = write_pdf(&dir, "book.pdf", pages);
        let mut config = ConversionConfig::default();
        config.page_overrides.push((2, forced_ocr_route()));
        let info = inspect_pdf(&pdf, &config).unwrap();
        assert_eq!(info.page_count, 3);
        assert_eq!(info.title, "book");
        assert!(matches!(info.pages[0].auto_route, PageRoute::VectorText));
        assert_eq!(info.pages[1].auto_route, PageRoute::Blank);
        assert_eq!(info.pages[2].auto_route, PageRoute::VectorText);
        assert!(matches!(info.pages[2].effective_route, PageRoute::OcrScan { .. }));
        // Effective route for page 0 respects global mode.
        let force = ConversionConfig {
            mode: crate::model::ConversionMode::ForceOcr,
            ..Default::default()
        };
        let info2 = inspect_pdf(&pdf, &force).unwrap();
        assert!(matches!(info2.pages[0].effective_route, PageRoute::OcrScan { .. }));
        // Thumbnail rendering returns a PNG.
        let png = render_page_thumbnail(&pdf, 0, 120).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        // Source PDF untouched.
        assert_eq!(std::fs::read(&pdf).unwrap(), build_test_pdf(pages));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn mixed_routing_pipeline_emits_events_and_builds_ordered_epub() {
        let dir = temp_dir("mixed");
        let pages: &[Option<&[&str]>] = &[
            Some(&["Alpha vector page text for testing."]),
            None, // blank page
            Some(&["This page will be forced to OCR."]),
            Some(&["Omega vector page text at the end."]),
        ];
        let pdf = write_pdf(&dir, "mixed book.pdf", pages);
        let out_dir = dir.join("out");

        let mut config = ConversionConfig {
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            // This test pins the V1.0 chapter-per-run behaviour of raw mode.
            layout_mode: LayoutMode::Raw,
            ..Default::default()
        };
        config.page_overrides.push((2, forced_ocr_route()));

        let (tx, rx) = crossbeam_channel::unbounded();
        let token = CancellationToken::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut pipeline = ConversionPipeline::with_ocr_backend(
            config,
            tx,
            token,
            Box::new(FakeOcr::new(calls.clone())),
        );
        let outcome = pipeline.run_task("task-1", &pdf).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1, "only forced OCR page uses OCR");
        assert_eq!(outcome.page_routes.len(), 4);
        assert!(matches!(outcome.page_routes[0], PageRoute::VectorText));
        assert_eq!(outcome.page_routes[1], PageRoute::Blank);
        assert!(matches!(outcome.page_routes[2], PageRoute::OcrScan { .. }));
        assert!(matches!(outcome.page_routes[3], PageRoute::VectorText));
        assert_eq!(outcome.output_path, out_dir.join("mixed book.epub"));
        assert!(outcome.output_path.is_file());
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);

        let events = drain_events(&rx);
        let routes = classified_routes(&events);
        assert_eq!(routes.len(), 4, "{events:?}");
        assert_eq!(routes[0].0, 0);
        assert!(matches!(routes[0].1, PageRoute::VectorText));
        assert_eq!(routes[1].1, PageRoute::Blank);
        assert!(matches!(routes[2].1, PageRoute::OcrScan { .. }));
        assert!(matches!(routes[3].1, PageRoute::VectorText));

        let (completed_path, warnings) =
            event_task_completed(&events).expect("TaskCompleted event");
        assert_eq!(completed_path, outcome.output_path.to_string_lossy());
        assert!(warnings.is_empty());
        assert!(event_failed(&events).is_none());
        // Progress reaches total pages in both classification and conversion.
        assert!(events.iter().any(|e| matches!(
            e,
            PipelineEvent::ProgressUpdated { stage, current_page, total_pages, .. }
            if stage == STAGE_PACK && *current_page == 4 && *total_pages == 4
        )));

        // Verify EPUB structure and ordering: vector text, OCR text, vector text.
        let entries = read_epub_entries(&outcome.output_path);
        assert_eq!(entries[0].0, "mimetype");
        assert_eq!(entries[0].1, epub_mimetype_bytes());
        let chapters = chapter_xhtml_texts(&outcome.output_path);
        assert_eq!(chapters.len(), 3, "expected 3 chapters, got {}", chapters.len());
        assert!(chapters[0].contains("Alpha vector page text"), "{}", chapters[0]);
        // Page index 2 is forced to OCR, so its vector text must NOT appear.
        assert!(!chapters[0].contains("forced to OCR"), "{}", chapters[0]);
        assert!(chapters[1].contains("模拟 OCR 识别文本 1"), "{}", chapters[1]);
        assert!(chapters[2].contains("Omega vector page text"), "{}", chapters[2]);
        let order_ok = chapters[0].find("Alpha").unwrap() < chapters[0].len()
            && chapters[1].contains("模拟 OCR")
            && chapters[2].contains("Omega");
        assert!(order_ok);

        // Source PDF remains byte-identical.
        assert_eq!(std::fs::read(&pdf).unwrap(), build_test_pdf(pages));
        std::fs::remove_dir_all(&dir).ok();
    }

    fn epub_mimetype_bytes() -> Vec<u8> {
        crate::epub_writer::EPUB_MIMETYPE.as_bytes().to_vec()
    }

    #[test]
    fn ocr_original_image_mode_embeds_page_image_and_hidden_text() {
        let dir = temp_dir("ocrimg");
        let pages: &[Option<&[&str]>] = &[None, None]; // both pages forced to OCR
        let pdf = write_pdf(&dir, "scan.pdf", pages);
        let out_dir = dir.join("out");
        let config = ConversionConfig {
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            mode: crate::model::ConversionMode::ForceOcr,
            ocr_output_mode: OcrOutputMode::OriginalImageWithHiddenText,
            ocr_dpi: 72,
            ..Default::default()
        };

        let (tx, _rx) = crossbeam_channel::unbounded();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut pipeline = ConversionPipeline::with_ocr_backend(
            config,
            tx,
            CancellationToken::new(),
            Box::new(FakeOcr::new(calls.clone())),
        );
        let outcome = pipeline.run_task("task-img", &pdf).unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let entries = read_epub_entries(&outcome.output_path);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.iter().any(|n| n.starts_with("OEBPS/images/") && n.ends_with(".jpg")), "{names:?}");
        // JPEG magic bytes in embedded asset (mozjpeg-rs compression).
        let (_, jpg) = entries
            .iter()
            .find(|(n, _)| n.starts_with("OEBPS/images/"))
            .unwrap();
        assert_eq!(&jpg[..3], &[0xFF, 0xD8, 0xFF]);
        let chapters = chapter_xhtml_texts(&outcome.output_path);
        assert_eq!(chapters.len(), 2);
        assert!(chapters[0].contains("ocr-fallback-page"));
        assert!(chapters[0].contains("ocr-hidden-text"));
        assert!(chapters[0].contains("模拟 OCR 识别文本 1"));
        assert!(chapters[1].contains("模拟 OCR 识别文本 2"));
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cancelled_task_responds_immediately_and_writes_no_output() {
        let dir = temp_dir("cancel");
        let pages: &[Option<&[&str]>] = &[Some(&["page"]), Some(&["page"]), Some(&["page"]), Some(&["page"])];
        let pdf = write_pdf(&dir, "cancel.pdf", pages);
        let out_dir = dir.join("out");
        let config = ConversionConfig {
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            mode: crate::model::ConversionMode::ForceOcr,
            ..Default::default()
        };

        let (tx, rx) = crossbeam_channel::unbounded();
        let token = CancellationToken::new();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut backend = FakeOcr::new(calls.clone());
        backend.delay = Duration::from_millis(200);
        let worker_token = token.clone();
        let handle = std::thread::spawn(move || {
            let mut pipeline = ConversionPipeline::with_ocr_backend(
                config,
                tx,
                worker_token,
                Box::new(backend),
            );
            pipeline.run_task("task-cancel", &pdf)
        });

        // Cancel as soon as the first page is classified.
        let mut saw_classified = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_secs(2)) {
                Ok(PipelineEvent::PageClassified { page_idx: 0, .. }) => {
                    saw_classified = true;
                    token.cancel();
                    break;
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        assert!(saw_classified, "expected PageClassified(0)");
        let start = Instant::now();
        let result = handle.join().unwrap();
        let elapsed = start.elapsed();
        assert!(matches!(result, Err(PipelineError::Cancelled)), "{result:?}");
        assert!(
            elapsed < Duration::from_millis(1200),
            "cancellation took too long: {elapsed:?}"
        );
        // At most the page already started could have invoked OCR; in practice
        // cancellation is observed before page 0 conversion begins.
        assert!(calls.load(Ordering::SeqCst) <= 1);
        let events = drain_events(&rx);
        assert!(event_task_completed(&events).is_none());
        assert!(event_failed(&events).is_some());
        assert!(!out_dir.join("cancel.epub").exists(), "no output on cancel");
        assert!(!dir.join("cancel.epub").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn missing_ocr_models_fail_task_before_writing_output() {
        let dir = temp_dir("nomodels");
        let pages: &[Option<&[&str]>] = &[Some(&["forced ocr"])];
        let pdf = write_pdf(&dir, "nomodel.pdf", pages);
        let empty_models = dir.join("models");
        std::fs::create_dir_all(&empty_models).unwrap();
        let out_dir = dir.join("out");
        let config = ConversionConfig {
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            mode: crate::model::ConversionMode::ForceOcr,
            model_dir: Some(empty_models.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut pipeline = ConversionPipeline::new(config, tx, CancellationToken::new());
        let err = pipeline.run_task("task-nomodel", &pdf).unwrap_err();
        assert!(matches!(err, PipelineError::OcrModelMissing(_)), "{err:?}");
        let events = drain_events(&rx);
        assert!(!events.is_empty());
        assert!(event_task_completed(&events).is_none());
        let msg = event_failed(&events).expect("TaskFailed event");
        assert!(msg.contains("模型"), "{msg}");
        assert!(!out_dir.join("nomodel.epub").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn single_page_ocr_failure_becomes_warning_and_placeholder() {
        let dir = temp_dir("ocrfail");
        let pages: &[Option<&[&str]>] = &[None, None, None];
        let pdf = write_pdf(&dir, "ocrfail.pdf", pages);
        let out_dir = dir.join("out");
        let config = ConversionConfig {
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            mode: crate::model::ConversionMode::ForceOcr,
            ..Default::default()
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let calls = Arc::new(AtomicUsize::new(0));
        let mut backend = FakeOcr::new(calls.clone());
        backend.fail_on_call = Some(1); // second OCR page fails
        let mut pipeline = ConversionPipeline::with_ocr_backend(
            config,
            tx,
            CancellationToken::new(),
            Box::new(backend),
        );
        let outcome = pipeline.run_task("task-ocrfail", &pdf).unwrap();
        assert!(outcome.output_path.is_file());
        assert_eq!(outcome.warnings.len(), 1, "{:?}", outcome.warnings);
        assert!(outcome.warnings[0].contains("第 2 页"), "{:?}", outcome.warnings);
        let chapters = chapter_xhtml_texts(&outcome.output_path);
        assert_eq!(chapters.len(), 3);
        assert!(chapters[0].contains("模拟 OCR 识别文本 1"));
        assert!(chapters[1].contains("OCR 识别失败"));
        assert!(chapters[2].contains("模拟 OCR 识别文本 3"));
        let events = drain_events(&rx);
        let (_, warnings) = event_task_completed(&events).expect("completed");
        assert_eq!(warnings.len(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn cover_and_title_pages_without_text_are_embedded_as_images() {
        let dir = temp_dir("cover");
        let cover = "0.1 0.4 0.7 rg\n72 72 468 648 re f\n".to_string();
        let title = "0.2 0.2 0.2 rg\n200 500 212 40 re f\n".to_string();
        let blank = String::new();
        let body =
            "BT\n/F1 12 Tf\n14 TL\n72 720 Td\n(Body text after the cover.) Tj\nT*\nET\n".to_string();
        let pdf = dir.join("cover.pdf");
        std::fs::write(&pdf, build_test_pdf_streams(&[cover, title, blank, body])).unwrap();
        let out_dir = dir.join("out");
        let config = ConversionConfig {
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut pipeline = ConversionPipeline::new(config, tx, CancellationToken::new());
        let outcome = pipeline.run_task("task-cover", &pdf).unwrap();

        assert_eq!(
            outcome.page_routes,
            vec![
                PageRoute::ImagePage,
                PageRoute::ImagePage,
                PageRoute::Blank,
                PageRoute::VectorText
            ]
        );
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);

        let entries = read_epub_entries(&outcome.output_path);
        let image_names: Vec<&str> = entries
            .iter()
            .filter(|(n, _)| n.starts_with("OEBPS/images/"))
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(image_names.len(), 2, "{image_names:?}");
        for (name, data) in &entries {
            if name.starts_with("OEBPS/images/") {
                assert!(name.ends_with(".jpg"), "{name}");
                assert_eq!(&data[..3], &[0xFF, 0xD8, 0xFF], "{name}");
                assert_eq!(&data[data.len() - 2..], &[0xFF, 0xD9], "{name}");
            }
        }
        let chapters = chapter_xhtml_texts(&outcome.output_path);
        assert_eq!(chapters.len(), 3, "two image pages + one text chapter");
        assert!(chapters[0].contains("class=\"page-image\""), "{}", chapters[0]);
        assert!(chapters[0].contains("page-image-body"), "{}", chapters[0]);
        assert!(!chapters[0].contains("chapter-title"), "{}", chapters[0]);
        assert!(chapters[1].contains("class=\"page-image\""), "{}", chapters[1]);
        assert!(chapters[2].contains("Body text after the cover."), "{}", chapters[2]);

        let events = drain_events(&rx);
        let routes = classified_routes(&events);
        assert_eq!(routes[0].1, PageRoute::ImagePage);
        assert_eq!(routes[1].1, PageRoute::ImagePage);
        assert_eq!(routes[2].1, PageRoute::Blank);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn layout_mode_auto_reconstructs_columns_and_dumps_layout_ir() {
        let dir = temp_dir("layout-auto");
        // Two pages: a full-width H1 title above a two-column body, with a
        // page number in the footer of each page.
        let page1 = "BT\n/F1 24 Tf\n1 0 0 1 150 740 Tm\n(Two Column Title) Tj\n\
                     /F1 12 Tf\n1 0 0 1 50 700 Tm\n(Left column line one.) Tj\n\
                     1 0 0 1 50 682 Tm\n(Left column line two.) Tj\n\
                     1 0 0 1 330 700 Tm\n(Right column line one.) Tj\n\
                     1 0 0 1 330 682 Tm\n(Right column line two.) Tj\n\
                     1 0 0 1 280 24 Tm\n(- 1 -) Tj\nET\n"
            .to_string();
        let page2 = "BT\n/F1 12 Tf\n1 0 0 1 50 700 Tm\n(Left second page text.) Tj\n\
                     1 0 0 1 330 700 Tm\n(Right second page text.) Tj\n\
                     1 0 0 1 280 24 Tm\n(- 2 -) Tj\nET\n"
            .to_string();
        let pdf = dir.join("two-column.pdf");
        std::fs::write(&pdf, build_test_pdf_streams(&[page1, page2])).unwrap();
        let out_dir = dir.join("out");
        let dump_path = dir.join("dump").join("layout-ir.json");
        let config = ConversionConfig {
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            layout_mode: LayoutMode::Auto,
            dump_layout_ir: Some(dump_path.to_string_lossy().into_owned()),
            ..Default::default()
        };

        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut pipeline = ConversionPipeline::new(config, tx, CancellationToken::new());
        let outcome = pipeline.run_task("task-layout", &pdf).unwrap();
        assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);

        let chapters = chapter_xhtml_texts(&outcome.output_path);
        // One H1 heading => one chapter (with both pages of body text).
        assert_eq!(chapters.len(), 1, "{chapters:?}");
        let html = &chapters[0];
        assert!(
            html.contains("Two Column Title</h1>"),
            "heading should become a semantic H1: {html}"
        );
        let left1 = html.find("Left column line one.").unwrap();
        let left2 = html.find("Left column line two.").unwrap();
        let right1 = html.find("Right column line one.").unwrap();
        let right2 = html.find("Right column line two.").unwrap();
        assert!(left1 < left2 && left2 < right1 && right1 < right2, "{html}");
        // Page numbers in the footer are filtered out.
        assert!(!html.contains("- 1 -") && !html.contains("- 2 -"), "{html}");
        // Second page content is present after the first page columns.
        let sleft = html.find("Left second page text.").unwrap();
        let sright = html.find("Right second page text.").unwrap();
        assert!(right2 < sleft && sleft < sright, "{html}");

        // --dump-layout-ir wrote a JSON document with pages + AST.
        let dumped = std::fs::read_to_string(&dump_path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&dumped).unwrap();
        assert_eq!(value["layout_mode"], "auto");
        let pages = value["pages"].as_array().unwrap();
        assert_eq!(pages.len(), 2);
        let elements = pages[0]["elements"].as_array().unwrap();
        assert!(!elements.is_empty());
        assert_eq!(value["ast"]["page_count"], 2);
        assert!(!value["ast"]["blocks"].as_array().unwrap().is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn layout_mode_single_and_double_accept_configuration() {
        for mode in [LayoutMode::Single, LayoutMode::Double] {
            let dir = temp_dir(&format!("layout-{mode:?}"));
            let pages: &[Option<&[&str]>] = &[Some(&["A simple single column line."]), None];
            let pdf = write_pdf(&dir, "book.pdf", pages);
            let out_dir = dir.join("out");
            let config = ConversionConfig {
                output_dir: Some(out_dir.to_string_lossy().into_owned()),
                layout_mode: mode,
                ..Default::default()
            };
            let (tx, _rx) = crossbeam_channel::unbounded();
            let mut pipeline = ConversionPipeline::new(config, tx, CancellationToken::new());
            let outcome = pipeline.run_task("task-mode", &pdf).unwrap();
            let chapters = chapter_xhtml_texts(&outcome.output_path);
            assert!(chapters.iter().any(|c| c.contains("A simple single column line.")));
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    #[test]
    fn all_blank_pdf_still_outputs_valid_epub_with_notice() {
        let dir = temp_dir("blank");
        let pages: &[Option<&[&str]>] = &[None, None];
        let pdf = write_pdf(&dir, "blank.pdf", pages);
        let out_dir = dir.join("out");
        let config = ConversionConfig {
            output_dir: Some(out_dir.to_string_lossy().into_owned()),
            ..Default::default()
        };
        let (tx, _rx) = crossbeam_channel::unbounded();
        let mut pipeline = ConversionPipeline::new(config, tx, CancellationToken::new());
        let outcome = pipeline.run_task("task-blank", &pdf).unwrap();
        assert!(outcome.output_path.is_file());
        assert_eq!(outcome.page_routes, vec![PageRoute::Blank, PageRoute::Blank]);
        assert_eq!(outcome.warnings.len(), 1);
        let chapters = chapter_xhtml_texts(&outcome.output_path);
        assert_eq!(chapters.len(), 1);
        assert!(chapters[0].contains("没有可提取的文本"));
        let events = drain_events(&_rx);
        assert!(event_task_completed(&events).is_some());
        std::fs::remove_dir_all(&dir).ok();
    }
}
