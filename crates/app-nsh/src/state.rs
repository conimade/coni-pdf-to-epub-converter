//! Pure UI state model shared by the NSH shell and its unit tests.
//!
//! All data here is independent of any windowing API so queue, routing and
//! event handling logic can be tested without opening a window.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use core_pipeline::model::{
    ConversionConfig, ConversionMode, LayoutMode, OcrOutputMode, PageRoute, ScanReason,
};
use core_pipeline::model_mgr::{DownloadProgress, FileCheck, ModelManager, ModelStatus};
use core_pipeline::pipeline::{DocumentInspection, PipelineEvent};

/// Lifecycle of one queued PDF conversion task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskStatus {
    Pending,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn badge_text(&self) -> &'static str {
        match self {
            TaskStatus::Pending => "等待",
            TaskStatus::Running => "转换中",
            TaskStatus::Done => "完成",
            TaskStatus::Failed => "失败",
            TaskStatus::Cancelled => "已取消",
        }
    }
}

/// One PDF file in the conversion queue.
#[derive(Debug, Clone)]
pub struct QueueItem {
    pub id: String,
    pub path: PathBuf,
    pub display_name: String,
    pub status: TaskStatus,
    pub current_page: usize,
    pub total_pages: usize,
    pub stage: String,
    pub routes: Vec<PageRoute>,
    /// Per-page manual overrides (0-based page index → route).
    pub overrides: Vec<(usize, PageRoute)>,
    pub output_path: Option<String>,
    pub warnings: Vec<String>,
    pub error: Option<String>,
}

impl QueueItem {
    pub fn new(id: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let display_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        Self {
            id: id.into(),
            path,
            display_name,
            status: TaskStatus::Pending,
            current_page: 0,
            total_pages: 0,
            stage: String::new(),
            routes: Vec::new(),
            overrides: Vec::new(),
            output_path: None,
            warnings: Vec::new(),
            error: None,
        }
    }

    /// Reset runtime progress before a (re)conversion run.
    pub fn reset_for_run(&mut self) {
        self.status = TaskStatus::Pending;
        self.current_page = 0;
        self.total_pages = 0;
        self.stage = "等待".to_string();
        self.routes.clear();
        self.output_path = None;
        self.warnings.clear();
        self.error = None;
    }

    /// 0.0..=1.0 progress used by the queue progress bar.
    pub fn progress(&self) -> f32 {
        match self.status {
            TaskStatus::Done => 1.0,
            TaskStatus::Cancelled | TaskStatus::Failed | TaskStatus::Pending => 0.0,
            TaskStatus::Running => {
                if self.total_pages == 0 || self.current_page == 0 {
                    0.02
                } else {
                    (self.current_page as f32 / self.total_pages as f32).clamp(0.0, 1.0)
                }
            }
        }
    }

    /// Build a conversion config that combines global settings with this
    /// task's per-page overrides.
    pub fn build_config(&self, base: &ConversionConfig) -> ConversionConfig {
        let mut cfg = base.clone();
        cfg.page_overrides = self.overrides.clone();
        cfg
    }

    pub fn set_override(&mut self, page: usize, route: PageRoute) {
        if let Some(existing) = self.overrides.iter_mut().find(|(idx, _)| *idx == page) {
            existing.1 = route;
        } else {
            self.overrides.push((page, route));
        }
    }

    /// Toggle the manual route for a page: OCR ⇄ vector text.
    /// Returns the new override route.
    pub fn toggle_override(&mut self, page: usize, current: &PageRoute) -> PageRoute {
        let next = if matches!(current, PageRoute::OcrScan { .. }) {
            PageRoute::VectorText
        } else {
            PageRoute::OcrScan {
                reason: ScanReason::UserForced,
            }
        };
        self.set_override(page, next.clone());
        next
    }

    pub fn has_ocr_override(&self) -> bool {
        self.overrides
            .iter()
            .any(|(_, r)| matches!(r, PageRoute::OcrScan { .. }))
    }
}

/// Short badge label for a page route in the preview panel.
pub fn route_label(route: &PageRoute) -> &'static str {
    match route {
        PageRoute::VectorText => "[文本解码]",
        PageRoute::OcrScan { .. } => "[OCR识别]",
        PageRoute::ImagePage => "[图片页]",
        PageRoute::Blank => "[空白页]",
    }
}

pub fn route_detail(route: &PageRoute) -> String {
    match route {
        PageRoute::VectorText => "矢量文本直接提取".to_string(),
        PageRoute::OcrScan { reason } => match reason {
            ScanReason::LowTextHighImage => "低文本高图像，转 OCR".to_string(),
            ScanReason::BrokenUnicode => "字符映射乱码，转 OCR".to_string(),
            ScanReason::VectorOutlinedPath => "文字转曲路径，转 OCR".to_string(),
            ScanReason::UserForced => "用户手动指定 OCR".to_string(),
        },
        PageRoute::ImagePage => "图片页，原样嵌入 EPUB".to_string(),
        PageRoute::Blank => "空白页，不生成内容".to_string(),
    }
    .to_string()
}

/// Expand a mixture of files and directories into a deduplicated, sorted list
/// of PDF paths. Directories are scanned recursively.
pub fn collect_pdf_files(inputs: &[PathBuf]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push = |p: PathBuf| {
        let key = p
            .to_string_lossy()
            .replace('/', "\\")
            .to_ascii_lowercase();
        if seen.insert(key) {
            out.push(p);
        }
    };
    for input in inputs {
        if input.is_dir() {
            let mut found: Vec<PathBuf> = walkdir::WalkDir::new(input)
                .follow_links(false)
                .into_iter()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_file())
                .map(|e| e.path().to_path_buf())
                .filter(|p| is_pdf_path(p))
                .collect();
            found.sort_by_key(|p| p.to_string_lossy().to_ascii_lowercase());
            for p in found {
                push(p);
            }
        } else if input.is_file() && is_pdf_path(input) {
            push(input.clone());
        }
    }
    out
}

pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("pdf"))
        .unwrap_or(false)
}

/// Decoded thumbnail bitmap (straight RGBA, top-down rows), ready for
/// `nsh_core::element::ImageSrc::rgba`.
#[derive(Debug, Clone)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub rgba: Arc<[u8]>,
}

/// Decode a PNG thumbnail into straight RGBA bytes.
pub fn decode_png_to_thumb(png: &[u8]) -> Result<Thumb, String> {
    let img = image::load_from_memory(png)
        .map_err(|e| format!("缩略图解码失败: {e}"))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    Ok(Thumb {
        width,
        height,
        rgba: Arc::from(img.into_raw()),
    })
}

/// Convert a `file:` URL (as delivered by `FileDropEvent::uris`) into a local
/// path. Percent-encoded bytes are decoded and the leading slash before a
/// Windows drive letter is removed.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = if let Some(r) = uri.strip_prefix("file://") {
        // Strip an optional host: `file:///C:/...` or `file://localhost/C:/...`.
        let r = r.strip_prefix("localhost").unwrap_or(r);
        r
    } else if let Some(r) = uri.strip_prefix("file:") {
        r
    } else {
        return None;
    };
    let raw = rest.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hi = (raw[i + 1] as char).to_digit(16);
            let lo = (raw[i + 2] as char).to_digit(16);
            if let (Some(hi), Some(lo)) = (hi, lo) {
                bytes.push(((hi << 4) | lo) as u8);
                i += 3;
                continue;
            }
        }
        bytes.push(raw[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&bytes).into_owned();
    let decoded = if decoded.len() >= 3
        && decoded.as_bytes()[0] == b'/'
        && decoded.as_bytes()[1].is_ascii_alphabetic()
        && decoded.as_bytes()[2] == b':'
    {
        decoded[1..].to_string()
    } else {
        decoded
    };
    if decoded.is_empty() {
        None
    } else {
        Some(PathBuf::from(decoded))
    }
}

/// Preview panel data for the currently selected PDF.
#[derive(Debug, Clone, Default)]
pub struct PreviewState {
    pub task_id: String,
    pub inspection: Option<DocumentInspection>,
    pub thumbs: Vec<Option<Thumb>>,
    /// Page indices whose thumbnail has already been requested (lazy,
    /// viewport-driven generation). Interior-mutable so requesting a
    /// thumbnail on scroll does not itself trigger a UI re-render.
    pub requested: Arc<std::sync::Mutex<HashSet<usize>>>,
    pub error: Option<String>,
}

/// Cached OCR model status shown in toolbar and the download dialog.
#[derive(Debug, Clone)]
pub struct ModelInfo {
    pub ready: bool,
    pub summary: String,
    pub files: Vec<(String, String)>,
}

impl Default for ModelInfo {
    fn default() -> Self {
        Self {
            ready: false,
            summary: "OCR 模型：检测中…".to_string(),
            files: Vec::new(),
        }
    }
}

pub fn human_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Query the model manager and produce UI-friendly status details.
pub fn query_model_info(mgr: &ModelManager) -> ModelInfo {
    let status = mgr.status();
    let files = mgr
        .describe()
        .map(|list| {
            list.into_iter()
                .map(|(name, check)| {
                    let text = match check {
                        FileCheck::Ok { size } => format!("已就绪 ({})", human_size(size)),
                        FileCheck::Missing => "未下载".to_string(),
                        FileCheck::InvalidHash { .. } => "文件损坏，需重新下载".to_string(),
                    };
                    (name, text)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let (ready, summary) = match status {
        Ok(ModelStatus::Ready) => (true, "OCR 模型：已就绪".to_string()),
        Ok(ModelStatus::Missing(_)) => (false, "OCR 模型：未下载".to_string()),
        Ok(ModelStatus::Corrupt(_)) => (false, "OCR 模型：文件损坏".to_string()),
        Err(e) => (false, format!("OCR 模型：检测失败 ({e})")),
    };
    ModelInfo {
        ready,
        summary,
        files,
    }
}

/// Downloads progress info rendered in the modal dialog.
#[derive(Debug, Clone)]
pub struct DownloadState {
    pub active: bool,
    pub file_name: String,
    pub file_index: usize,
    pub total_files: usize,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub error: Option<String>,
}

impl Default for DownloadState {
    fn default() -> Self {
        Self {
            active: false,
            file_name: String::new(),
            file_index: 0,
            total_files: 0,
            downloaded_bytes: 0,
            total_bytes: None,
            error: None,
        }
    }
}

impl DownloadState {
    pub fn on_progress(&mut self, p: &DownloadProgress) {
        self.active = true;
        self.error = None;
        self.file_name = p.file_name.clone();
        self.file_index = p.file_index;
        self.total_files = p.total_files;
        self.downloaded_bytes = p.downloaded_bytes;
        self.total_bytes = p.total_bytes;
    }

    pub fn file_progress(&self) -> f32 {
        match self.total_bytes {
            Some(total) if total > 0 => {
                (self.downloaded_bytes as f32 / total as f32).clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }

    pub fn overall_progress(&self) -> f32 {
        if self.total_files == 0 {
            return 0.0;
        }
        let done = self.file_index as f32 + self.file_progress();
        (done / self.total_files as f32).clamp(0.0, 1.0)
    }
}

/// Events delivered from background worker threads to the UI thread.
pub enum AppEvent {
    Pipeline(PipelineEvent),
    InspectDone {
        task_id: String,
        result: Result<DocumentInspection, String>,
    },
    ThumbDone {
        task_id: String,
        page_index: usize,
        result: Result<Thumb, String>,
    },
    ModelInfo(ModelInfo),
    ModelProgress(DownloadProgress),
    ModelDownloadDone(Result<(), String>),
    BatchFinished,
}

/// Side effects requested after applying a pipeline event to a queue item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventEffect {
    None,
    OpenModelDialog,
}

/// Apply a pipeline event to the matching queue item.
pub fn apply_pipeline_event(item: &mut QueueItem, event: &PipelineEvent) -> EventEffect {
    match event {
        PipelineEvent::PageClassified {
            task_id,
            page_idx,
            route,
        } => {
            if *task_id != item.id {
                return EventEffect::None;
            }
            if *page_idx >= item.routes.len() {
                item.routes.resize(page_idx + 1, PageRoute::Blank);
            }
            item.routes[*page_idx] = route.clone();
            item.status = TaskStatus::Running;
            EventEffect::None
        }
        PipelineEvent::ProgressUpdated {
            task_id,
            current_page,
            total_pages,
            stage,
        } => {
            if *task_id != item.id {
                return EventEffect::None;
            }
            if item.status == TaskStatus::Pending {
                item.status = TaskStatus::Running;
            }
            item.current_page = *current_page;
            item.total_pages = *total_pages;
            item.stage = stage.clone();
            EventEffect::None
        }
        PipelineEvent::TaskCompleted {
            task_id,
            output_path,
            warnings,
        } => {
            if *task_id != item.id {
                return EventEffect::None;
            }
            item.status = TaskStatus::Done;
            item.stage = "已完成".to_string();
            item.current_page = item.total_pages.max(item.current_page);
            item.output_path = Some(output_path.clone());
            item.warnings = warnings.clone();
            item.error = None;
            EventEffect::None
        }
        PipelineEvent::TaskFailed {
            task_id,
            error_msg,
        } => {
            if *task_id != item.id {
                return EventEffect::None;
            }
            item.stage = String::new();
            if error_msg.contains("取消") {
                item.status = TaskStatus::Cancelled;
                item.error = None;
            } else {
                item.status = TaskStatus::Failed;
                item.error = Some(error_msg.clone());
            }
            if error_msg.contains("模型") {
                return EventEffect::OpenModelDialog;
            }
            EventEffect::None
        }
    }
}

/// Global settings shared by the toolbar.
#[derive(Debug, Clone)]
pub struct AppSettings {
    pub mode: ConversionMode,
    pub output_dir: Option<String>,
    pub ocr_dpi: u32,
    pub ocr_output_mode: OcrOutputMode,
    pub prefer_gpu: bool,
    pub model_dir: Option<String>,
    pub layout_mode: LayoutMode,
    pub dump_layout_ir: Option<String>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            mode: ConversionMode::Auto,
            output_dir: None,
            ocr_dpi: 250,
            ocr_output_mode: OcrOutputMode::Reflow,
            prefer_gpu: true,
            model_dir: None,
            layout_mode: LayoutMode::Auto,
            dump_layout_ir: None,
        }
    }
}

impl AppSettings {
    pub fn base_config(&self) -> ConversionConfig {
        ConversionConfig {
            mode: self.mode,
            ocr_dpi: self.ocr_dpi,
            ocr_output_mode: self.ocr_output_mode,
            prefer_gpu: self.prefer_gpu,
            output_dir: self.output_dir.clone(),
            page_overrides: Vec::new(),
            model_dir: self.model_dir.clone(),
            layout_mode: self.layout_mode,
            dump_layout_ir: self.dump_layout_ir.clone(),
            dump_debug_pages: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_pipeline::model_mgr::default_model_specs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coni-app-state-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn folder_import_collects_pdfs_recursively_and_dedupes() {
        let dir = temp_dir("import");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("b.PDF"), b"%PDF-1.4").unwrap();
        std::fs::write(dir.join("a.pdf"), b"%PDF-1.4").unwrap();
        std::fs::write(dir.join("note.txt"), b"hi").unwrap();
        std::fs::write(dir.join("sub").join("c.pdf"), b"%PDF-1.4").unwrap();
        let result = collect_pdf_files(&[dir.clone(), dir.join("a.pdf")]);
        let names: Vec<String> = result
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.pdf", "b.PDF", "c.pdf"]);
        // Nonexistent or non-PDF inputs are ignored.
        assert!(collect_pdf_files(&[dir.join("missing.pdf")]).is_empty());
        assert!(collect_pdf_files(&[dir.join("note.txt")]).is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn queue_item_toggle_override_roundtrip() {
        let mut item = QueueItem::new("t1", PathBuf::from("C:/tmp/book.pdf"));
        assert_eq!(item.display_name, "book.pdf");
        assert!(!item.has_ocr_override());
        // Vector → OCR
        let next = item.toggle_override(3, &PageRoute::VectorText);
        assert!(matches!(next, PageRoute::OcrScan { reason: ScanReason::UserForced }));
        assert!(item.has_ocr_override());
        assert_eq!(item.overrides.len(), 1);
        // OCR → Vector
        let next = item.toggle_override(3, &next);
        assert_eq!(next, PageRoute::VectorText);
        assert_eq!(item.overrides, vec![(3, PageRoute::VectorText)]);
        assert!(!item.has_ocr_override());
        // Blank → OCR
        let next = item.toggle_override(0, &PageRoute::Blank);
        assert!(matches!(next, PageRoute::OcrScan { .. }));
        let cfg = item.build_config(&AppSettings::default().base_config());
        assert_eq!(cfg.page_overrides.len(), 2);
    }

    #[test]
    fn pipeline_events_update_queue_item_and_progress() {
        let mut item = QueueItem::new("task-a", PathBuf::from("C:/tmp/a.pdf"));
        item.status = TaskStatus::Pending;
        // Events for another task are ignored.
        let other = PipelineEvent::TaskFailed {
            task_id: "task-b".into(),
            error_msg: "boom".into(),
        };
        assert_eq!(apply_pipeline_event(&mut item, &other), EventEffect::None);
        assert_eq!(item.status, TaskStatus::Pending);

        let e = PipelineEvent::ProgressUpdated {
            task_id: "task-a".into(),
            current_page: 2,
            total_pages: 4,
            stage: "转换中".into(),
        };
        apply_pipeline_event(&mut item, &e);
        assert_eq!(item.status, TaskStatus::Running);
        assert!((item.progress() - 0.5).abs() < 1e-6);

        let e = PipelineEvent::PageClassified {
            task_id: "task-a".into(),
            page_idx: 1,
            route: PageRoute::OcrScan {
                reason: ScanReason::LowTextHighImage,
            },
        };
        apply_pipeline_event(&mut item, &e);
        assert_eq!(item.routes.len(), 2);
        assert!(matches!(item.routes[1], PageRoute::OcrScan { .. }));

        let e = PipelineEvent::TaskCompleted {
            task_id: "task-a".into(),
            output_path: "C:/tmp/a.epub".into(),
            warnings: vec!["w".into()],
        };
        apply_pipeline_event(&mut item, &e);
        assert_eq!(item.status, TaskStatus::Done);
        assert_eq!(item.progress(), 1.0);
        assert_eq!(item.output_path.as_deref(), Some("C:/tmp/a.epub"));
        assert_eq!(item.warnings.len(), 1);
    }

    #[test]
    fn model_missing_failure_requests_dialog_and_cancel_is_cancelled() {
        let mut item = QueueItem::new("t", PathBuf::from("C:/tmp/t.pdf"));
        item.status = TaskStatus::Running;
        let e = PipelineEvent::TaskFailed {
            task_id: "t".into(),
            error_msg: "OCR 模型文件缺失: rec.onnx".into(),
        };
        assert_eq!(apply_pipeline_event(&mut item, &e), EventEffect::OpenModelDialog);
        assert_eq!(item.status, TaskStatus::Failed);

        let e = PipelineEvent::TaskFailed {
            task_id: "t".into(),
            error_msg: "任务已取消".into(),
        };
        assert_eq!(apply_pipeline_event(&mut item, &e), EventEffect::None);
        assert_eq!(item.status, TaskStatus::Cancelled);
    }

    #[test]
    fn download_progress_computation() {
        let mut d = DownloadState::default();
        assert_eq!(d.overall_progress(), 0.0);
        d.on_progress(&DownloadProgress {
            file_name: "det.onnx".into(),
            file_index: 1,
            total_files: 4,
            downloaded_bytes: 50,
            total_bytes: Some(100),
        });
        assert!((d.file_progress() - 0.5).abs() < 1e-6);
        assert!((d.overall_progress() - 1.5 / 4.0).abs() < 1e-6);
    }

    #[test]
    fn route_labels_are_human_readable() {
        assert_eq!(route_label(&PageRoute::VectorText), "[文本解码]");
        assert_eq!(
            route_label(&PageRoute::OcrScan {
                reason: ScanReason::BrokenUnicode
            }),
            "[OCR识别]"
        );
        assert!(route_detail(&PageRoute::Blank).contains("空白"));
        assert_eq!(route_label(&PageRoute::ImagePage), "[图片页]");
        assert!(route_detail(&PageRoute::ImagePage).contains("嵌入"));
    }

    #[test]
    fn file_uri_conversion_handles_windows_drive_and_escapes() {
        let p = file_uri_to_path("file:///C:/Users/a%20b/%E4%B8%AD%E6%96%87.pdf").unwrap();
        assert_eq!(p, PathBuf::from("C:/Users/a b/中文.pdf"));
        let p = file_uri_to_path("file://localhost/D:/docs/x.pdf").unwrap();
        assert_eq!(p, PathBuf::from("D:/docs/x.pdf"));
        assert!(file_uri_to_path("https://example.com/a.pdf").is_none());
    }

    #[test]
    fn model_info_reports_missing_files_for_empty_dir() {
        let dir = temp_dir("models");
        let mgr = ModelManager::with_dir(&dir);
        let info = query_model_info(&mgr);
        assert!(!info.ready);
        assert_eq!(info.files.len(), default_model_specs().len());
        for (_, text) in &info.files {
            assert_eq!(text, "未下载");
        }
        assert!(info.summary.contains("未下载"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
