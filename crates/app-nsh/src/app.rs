//! Runtime application state and thread bridge for the NSH shell.
//!
//! The NSH engine thread owns [`UiState`]; background threads only
//! communicate through [`Waker`], which pushes an [`AppEvent`] into a
//! crossbeam channel. A periodic timer on the engine thread drains the
//! channel and applies events to the reactive state.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use core_pipeline::model::PageRoute;
use core_pipeline::model_mgr::{DownloadProgress, ModelManager};
use core_pipeline::pipeline::{
    inspect_pdf, render_page_thumbnail, CancellationToken, ConversionPipeline, PipelineEvent,
};
use crossbeam_channel::Sender;

use crate::state::{
    apply_pipeline_event, collect_pdf_files, query_model_info, route_label, AppEvent, AppSettings,
    DownloadState, EventEffect, ModelInfo, PreviewState, QueueItem, TaskStatus,
};

/// Cloneable handle used by worker threads to notify the UI thread.
#[derive(Clone)]
pub struct Waker {
    tx: Sender<AppEvent>,
}

impl Waker {
    pub fn new(tx: Sender<AppEvent>) -> Self {
        Self { tx }
    }

    pub fn send(&self, ev: AppEvent) {
        let _ = self.tx.send(ev);
    }
}

/// All mutable application state owned by the NSH engine thread.
#[derive(Clone)]
pub struct UiState {
    pub settings: AppSettings,
    pub queue: Vec<QueueItem>,
    pub selected: Option<String>,
    pub preview: PreviewState,
    pub next_id: u64,
    pub status_message: String,
    pub model_info: ModelInfo,
    pub download: DownloadState,
    pub show_model_dialog: bool,
    pub worker_running: bool,
    pub cancel_token: Option<CancellationToken>,
    pub pending_reconvert: Option<String>,
    waker: Waker,
    /// Guard so repeated model status checks do not spawn duplicates.
    model_check_running: Arc<AtomicBool>,
}

impl UiState {
    pub fn new(tx: Sender<AppEvent>) -> Self {
        Self {
            settings: AppSettings::default(),
            queue: Vec::new(),
            selected: None,
            preview: PreviewState::default(),
            next_id: 1,
            status_message: "拖拽 PDF 文件或文件夹到窗口即可开始".to_string(),
            model_info: ModelInfo::default(),
            download: DownloadState::default(),
            show_model_dialog: false,
            worker_running: false,
            cancel_token: None,
            pending_reconvert: None,
            waker: Waker::new(tx),
            model_check_running: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn spawn_model_check(&self) {
        if self.model_check_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let waker = self.waker.clone();
        let guard = self.model_check_running.clone();
        let model_dir = self.settings.model_dir.clone();
        thread::spawn(move || {
            let mgr = match model_dir.as_deref() {
                Some(dir) if !dir.trim().is_empty() => ModelManager::with_dir(dir),
                _ => ModelManager::new(),
            };
            let info = query_model_info(&mgr);
            guard.store(false, Ordering::SeqCst);
            waker.send(AppEvent::ModelInfo(info));
        });
    }

    /// Add files/folders (from drag-drop or file dialog) to the queue.
    pub fn add_paths(&mut self, inputs: &[PathBuf]) {
        let pdfs = collect_pdf_files(inputs);
        if pdfs.is_empty() {
            self.status_message = "未找到可转换的 PDF 文件".to_string();
            return;
        }
        let first_new_id = {
            let mut id = None;
            for path in pdfs {
                let task_id = format!("task-{}", self.next_id);
                self.next_id += 1;
                if id.is_none() {
                    id = Some(task_id.clone());
                }
                self.queue.push(QueueItem::new(task_id, path));
            }
            id
        };
        self.status_message = format!("已添加 {} 个 PDF 文件", self.queue.len());
        if self.selected.is_none() {
            if let Some(id) = first_new_id {
                self.select_task(id);
            }
        }
    }

    pub fn selected_item(&self) -> Option<&QueueItem> {
        let id = self.selected.as_deref()?;
        self.queue.iter().find(|q| q.id == id)
    }

    /// Select a queue item and load its page inspection + thumbnails in the
    /// background.
    pub fn select_task(&mut self, id: String) {
        let Some(item) = self.queue.iter().find(|q| q.id == id) else {
            return;
        };
        let path = item.path.clone();
        let cfg = item.build_config(&self.settings.base_config());
        self.selected = Some(id.clone());
        self.preview = PreviewState {
            task_id: id.clone(),
            inspection: None,
            thumbs: Vec::new(),
            requested: Arc::new(std::sync::Mutex::new(Default::default())),
            error: None,
        };
        let waker = self.waker.clone();
        thread::spawn(move || {
            let result = inspect_pdf(&path, &cfg).map_err(|e| e.to_string());
            waker.send(AppEvent::InspectDone {
                task_id: id,
                result,
            });
        });
    }

    /// Lazily render thumbnails only for the page range that is currently
    /// visible in the preview viewport. Requests are de-duplicated per page.
    /// Takes `&self` so it can be called from a scroll callback without
    /// triggering a reactive state update.
    pub fn request_thumbnails(&self, task_id: &str, first: usize, last: usize) {
        if self.preview.task_id != task_id {
            return;
        }
        let total = self.preview.thumbs.len();
        if total == 0 || first >= total {
            return;
        }
        let last = last.min(total - 1);
        let Some(path) = self
            .queue
            .iter()
            .find(|q| q.id == task_id)
            .map(|q| q.path.clone())
        else {
            return;
        };
        let mut missing = Vec::new();
        {
            let mut requested = match self.preview.requested.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            for (page_index, thumb) in self
                .preview
                .thumbs
                .iter()
                .enumerate()
                .take(last + 1)
                .skip(first)
            {
                if thumb.is_none() && requested.insert(page_index) {
                    missing.push(page_index);
                }
            }
        }
        if missing.is_empty() {
            return;
        }
        let waker = self.waker.clone();
        let task_id = task_id.to_string();
        thread::spawn(move || {
            for page_index in missing {
                let result = render_page_thumbnail(&path, page_index, 220)
                    .map_err(|e| e.to_string())
                    .and_then(|png| crate::state::decode_png_to_thumb(&png));
                waker.send(AppEvent::ThumbDone {
                    task_id: task_id.clone(),
                    page_index,
                    result,
                });
            }
        });
    }

    /// Apply all pending background events.
    pub fn handle_events(&mut self, events: Vec<AppEvent>) {
        for ev in events {
            self.handle_event(ev);
        }
    }

    fn handle_event(&mut self, ev: AppEvent) {
        match ev {
            AppEvent::Pipeline(pe) => {
                let task_id = pipeline_task_id(&pe).to_string();
                let effect = {
                    let Some(item) = self.queue.iter_mut().find(|q| q.id == task_id) else {
                        return;
                    };
                    apply_pipeline_event(item, &pe)
                };
                match &pe {
                    PipelineEvent::TaskCompleted { output_path, .. } => {
                        self.status_message = format!("转换完成: {output_path}");
                    }
                    PipelineEvent::TaskFailed { error_msg, .. } => {
                        self.status_message = error_msg.clone();
                    }
                    PipelineEvent::ProgressUpdated {
                        task_id,
                        current_page,
                        total_pages,
                        stage,
                    } if self.selected.as_deref() == Some(task_id.as_str()) => {
                        self.status_message =
                            format!("{stage}  {current_page}/{total_pages} 页");
                    }
                    _ => {}
                }
                if effect == EventEffect::OpenModelDialog {
                    self.show_model_dialog = true;
                }
            }
            AppEvent::InspectDone { task_id, result } => {
                if self.preview.task_id != task_id {
                    return;
                }
                match result {
                    Ok(inspection) => {
                        let page_count = inspection.page_count;
                        self.preview.thumbs = vec![None; page_count];
                        if let Ok(mut requested) = self.preview.requested.lock() {
                            requested.clear();
                        }
                        self.preview.inspection = Some(inspection);
                    }
                    Err(e) => {
                        self.preview.error = Some(e.clone());
                        self.status_message = format!("无法预览该 PDF: {e}");
                    }
                }
            }
            AppEvent::ThumbDone {
                task_id,
                page_index,
                result,
            } => {
                if self.preview.task_id != task_id {
                    return;
                }
                if let Ok(thumb) = result {
                    if page_index < self.preview.thumbs.len() {
                        self.preview.thumbs[page_index] = Some(thumb);
                    }
                }
            }
            AppEvent::ModelInfo(info) => {
                self.model_info = info;
                if self.download.active && self.model_info.ready {
                    self.download.active = false;
                }
            }
            AppEvent::ModelProgress(p) => {
                self.download.on_progress(&p);
            }
            AppEvent::ModelDownloadDone(result) => {
                self.download.active = false;
                match result {
                    Ok(()) => {
                        self.download.error = None;
                        self.status_message = "OCR 模型下载完成".to_string();
                    }
                    Err(e) => {
                        self.download.error = Some(e.clone());
                        self.status_message = format!("OCR 模型下载失败: {e}");
                    }
                }
                self.spawn_model_check();
            }
            AppEvent::BatchFinished => {
                self.worker_running = false;
                self.cancel_token = None;
                if let Some(id) = self.pending_reconvert.take() {
                    let still_exists = self
                        .queue
                        .iter()
                        .any(|q| q.id == id && q.status == TaskStatus::Pending);
                    if still_exists && !self.worker_running {
                        self.start_single(id);
                    }
                }
            }
        }
    }

    fn model_gate_blocks_ocr(&self) -> bool {
        // Only block when we positively know models are missing/corrupt.
        !self.model_info.files.is_empty() && !self.model_info.ready
    }

    /// Start converting all unfinished queue items.
    pub fn start_batch(&mut self) {
        if self.worker_running {
            self.status_message = "正在批量转换，请等待完成或取消".to_string();
            return;
        }
        if self.queue.is_empty() {
            self.status_message = "请先添加 PDF 文件".to_string();
            return;
        }
        let mut ids: Vec<String> = self
            .queue
            .iter()
            .filter(|q| q.status != TaskStatus::Done)
            .map(|q| q.id.clone())
            .collect();
        if ids.is_empty() {
            // All done: pressing Start again re-converts the whole queue.
            ids = self.queue.iter().map(|q| q.id.clone()).collect();
        }
        let needs_ocr = self.settings.mode == core_pipeline::model::ConversionMode::ForceOcr
            || self.preview.inspection.as_ref().is_some_and(|i| {
                i.pages
                    .iter()
                    .any(|p| matches!(p.effective_route, PageRoute::OcrScan { .. }))
            });
        if needs_ocr && self.model_gate_blocks_ocr() {
            self.show_model_dialog = true;
            self.status_message = "需要先下载 OCR 模型".to_string();
            return;
        }
        self.spawn_worker_for(&ids);
    }

    /// Re-run conversion for a single task (used after page override change).
    pub fn start_single(&mut self, id: String) {
        if self.worker_running {
            if let Some(item) = self.queue.iter_mut().find(|q| q.id == id) {
                item.reset_for_run();
            }
            self.pending_reconvert = Some(id);
            self.status_message = "当前任务完成后将重转所选文件".to_string();
            return;
        }
        let Some(item) = self.queue.iter().find(|q| q.id == id) else {
            return;
        };
        let needs_ocr = self.settings.mode == core_pipeline::model::ConversionMode::ForceOcr
            || item.has_ocr_override()
            || self.preview.inspection.as_ref().is_some_and(|i| {
                i.pages
                    .iter()
                    .any(|p| matches!(p.effective_route, PageRoute::OcrScan { .. }))
            });
        if needs_ocr && self.model_gate_blocks_ocr() {
            if let Some(item) = self.queue.iter_mut().find(|q| q.id == id) {
                item.reset_for_run();
            }
            self.show_model_dialog = true;
            self.status_message = "需要先下载 OCR 模型".to_string();
            return;
        }
        self.spawn_worker_for(&[id]);
    }

    fn spawn_worker_for(&mut self, ids: &[String]) {
        let base = self.settings.base_config();
        let mut jobs: Vec<(String, PathBuf, core_pipeline::model::ConversionConfig)> = Vec::new();
        for id in ids {
            if let Some(item) = self.queue.iter_mut().find(|q| &q.id == id) {
                item.reset_for_run();
                jobs.push((item.id.clone(), item.path.clone(), item.build_config(&base)));
            }
        }
        if jobs.is_empty() {
            return;
        }
        let (ptx, prx) = crossbeam_channel::unbounded::<PipelineEvent>();
        let waker = self.waker.clone();
        thread::spawn(move || {
            for ev in prx {
                waker.send(AppEvent::Pipeline(ev));
            }
        });
        let token = CancellationToken::new();
        self.cancel_token = Some(token.clone());
        self.worker_running = true;
        self.status_message = format!("开始转换 {} 个文件", jobs.len());
        let waker = self.waker.clone();
        thread::spawn(move || {
            for (id, path, cfg) in jobs {
                if token.is_cancelled() {
                    break;
                }
                let mut pipeline = ConversionPipeline::new(cfg, ptx.clone(), token.clone());
                if let Err(core_pipeline::error::PipelineError::Cancelled) =
                    pipeline.run_task(&id, &path)
                {
                    break;
                }
            }
            drop(ptx);
            waker.send(AppEvent::BatchFinished);
        });
    }

    pub fn cancel_batch(&mut self) {
        if let Some(token) = &self.cancel_token {
            token.cancel();
            self.status_message = "已请求取消转换".to_string();
        }
    }

    /// Toggle the manual route of one page and re-trigger conversion.
    pub fn click_page_route(&mut self, page_idx: usize) {
        let Some(selected_id) = self.selected.clone() else {
            return;
        };
        let Some(inspection) = self.preview.inspection.as_mut() else {
            return;
        };
        let Some(page) = inspection.pages.get_mut(page_idx) else {
            return;
        };
        let current = page.effective_route.clone();
        let new_route = match self.queue.iter_mut().find(|q| q.id == selected_id) {
            Some(item) => item.toggle_override(page_idx, &current),
            None => return,
        };
        page.effective_route = new_route.clone();
        self.status_message = format!(
            "第 {} 页切换为 {}，正在重新转换",
            page_idx + 1,
            route_label(&new_route)
        );
        self.start_single(selected_id);
    }

    pub fn start_model_download(&mut self) {
        if self.download.active {
            return;
        }
        self.download = DownloadState {
            active: true,
            ..Default::default()
        };
        let waker = self.waker.clone();
        let model_dir = self.settings.model_dir.clone();
        thread::spawn(move || {
            let mgr = match model_dir.as_deref() {
                Some(dir) if !dir.trim().is_empty() => ModelManager::with_dir(dir),
                _ => ModelManager::new(),
            };
            let mut last_post = std::time::Instant::now();
            let res = mgr
                .download_all_with_progress(|p: DownloadProgress| {
                    // Throttle UI updates; always send the first of each file.
                    let now = std::time::Instant::now();
                    if p.downloaded_bytes == 0
                        || now.duration_since(last_post).as_millis() >= 120
                    {
                        last_post = now;
                        waker.send(AppEvent::ModelProgress(p));
                    }
                })
                .map_err(|e| e.to_string());
            waker.send(AppEvent::ModelDownloadDone(res));
            let info = query_model_info(&mgr);
            waker.send(AppEvent::ModelInfo(info));
        });
    }
}

fn pipeline_task_id(ev: &PipelineEvent) -> &str {
    match ev {
        PipelineEvent::PageClassified { task_id, .. }
        | PipelineEvent::ProgressUpdated { task_id, .. }
        | PipelineEvent::TaskCompleted { task_id, .. }
        | PipelineEvent::TaskFailed { task_id, .. } => task_id,
    }
}
