//! Offline PaddleOCR (PP-OCRv4) inference engine on top of ONNX Runtime.
//!
//! Pipeline:
//! 1. DBNet text detection (det.onnx) with connected-component post-processing.
//! 2. Direction classification (cls.onnx) to correct 180° rotated lines.
//! 3. CRNN/SVTR recognition (rec.onnx) with CTC greedy decoding + keys.txt.
//! 4. Dual-column layout detection and top-to-bottom / left-to-right reading
//!    order reconstruction.
//!
//! DirectML GPU acceleration is opt-in via `CONI_OCR_ENABLE_DIRECTML=1`:
//! on some integrated GPUs / drivers DirectML inference hangs indefinitely
//! (not just fails at session creation), so the default is multi-threaded
//! CPU inference which is reliable and still fast for PP-OCR.

use std::collections::VecDeque;
use std::path::Path;

use image::{imageops::FilterType, RgbImage};
use ort::execution_providers::{CPUExecutionProvider, DirectMLExecutionProvider};
use ort::session::{builder::GraphOptimizationLevel, Session};
use ort::value::Tensor;
use pdfium_render::prelude::PdfPage;
use serde::{Deserialize, Serialize};

use crate::error::{PipelineError, Result};
use crate::model::OcrOutputMode;
use crate::model_mgr::ModelManager;
use crate::pdf_loader;

/// A single recognized text line with its bounding box in image pixels.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrTextBox {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
    pub text: String,
    pub confidence: f32,
}

impl OcrTextBox {
    pub fn width(&self) -> f32 {
        (self.x1 - self.x0).max(0.0)
    }
    pub fn height(&self) -> f32 {
        (self.y1 - self.y0).max(0.0)
    }
    pub fn center_x(&self) -> f32 {
        (self.x0 + self.x1) * 0.5
    }
    pub fn center_y(&self) -> f32 {
        (self.y0 + self.y1) * 0.5
    }
}

/// OCR result for one page.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OcrPageResult {
    /// Reading-order sorted text lines joined by newline.
    pub text: String,
    /// Recognized boxes sorted in reading order.
    pub boxes: Vec<OcrTextBox>,
}

impl OcrPageResult {
    /// Group lines into simple paragraphs: consecutive lines are joined unless
    /// the previous line ends with sentence punctuation and the next one is
    /// indented, or the vertical gap is significantly larger than average.
    pub fn paragraphs(&self) -> Vec<String> {
        if self.boxes.is_empty() {
            return Vec::new();
        }
        // Average line height as baseline for gap detection.
        let mut heights: Vec<f32> = self.boxes.iter().map(|b| b.height()).collect();
        heights.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let median_h = heights[heights.len() / 2].max(1.0);
        let left = self
            .boxes
            .iter()
            .map(|b| b.x0)
            .fold(f32::INFINITY, f32::min);

        let mut out: Vec<String> = Vec::new();
        let mut current = String::new();
        let mut prev: Option<&OcrTextBox> = None;
        for b in &self.boxes {
            let text = b.text.trim();
            if text.is_empty() {
                continue;
            }
            match prev {
                None => current = text.to_string(),
                Some(p) => {
                    let gap = b.y0 - p.y1;
                    let big_gap = gap > median_h * 0.9;
                    let indent = b.x0 - left >= median_h * 1.2;
                    let punct = p
                        .text
                        .trim_end()
                        .chars()
                        .last()
                        .map(|c| matches!(c, '。' | '！' | '？' | '.' | '!' | '?' | '”' | '；' | ';'))
                        .unwrap_or(false);
                    if big_gap || (punct && indent) {
                        if !current.trim().is_empty() {
                            out.push(current.trim().to_string());
                        }
                        current = text.to_string();
                    } else {
                        current = join_ocr_lines(&current, text);
                    }
                }
            }
            prev = Some(b);
        }
        if !current.trim().is_empty() {
            out.push(current.trim().to_string());
        }
        out
    }
}

fn join_ocr_lines(a: &str, b: &str) -> String {
    let a = a.trim_end();
    let b = b.trim_start();
    if a.is_empty() {
        return b.to_string();
    }
    if b.is_empty() {
        return a.to_string();
    }
    let last = a.chars().last().unwrap();
    let first = b.chars().next().unwrap();
    if last.is_ascii_alphanumeric() && first.is_ascii_alphanumeric() {
        format!("{a} {b}")
    } else {
        format!("{a}{b}")
    }
}

/// Runtime info about the engine.
#[derive(Debug, Clone)]
pub struct OcrRuntimeInfo {
    pub directml_enabled: bool,
}

/// The PP-OCR inference engine holding three ONNX sessions.
pub struct OcrEngine {
    det: Session,
    cls: Session,
    rec: Session,
    keys: Vec<String>,
    runtime: OcrRuntimeInfo,
    det_max_side: u32,
    det_threshold: f32,
    unclip_ratio: f32,
}

fn ort_err(context: &str, err: ort::Error) -> PipelineError {
    PipelineError::OcrFailed(format!("{context}: {err}"))
}

/// DirectML inference can hang indefinitely on some drivers even though
/// session creation succeeds, so GPU execution is disabled unless explicitly
/// enabled by the user through this environment variable.
fn directml_opt_in() -> bool {
    std::env::var("CONI_OCR_ENABLE_DIRECTML")
        .map(|v| {
            let v = v.trim();
            v == "1" || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("yes")
        })
        .unwrap_or(false)
}

fn build_session(model_path: &Path, prefer_gpu: bool, threads: usize) -> Result<(Session, bool)> {
    let try_build = |gpu: bool| -> std::result::Result<Session, ort::Error> {
        let builder = Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(threads.max(1))?;
        let builder = if gpu {
            builder.with_execution_providers([DirectMLExecutionProvider::default().build()])?
        } else {
            builder.with_execution_providers([CPUExecutionProvider::default().build()])?
        };
        builder.commit_from_file(model_path)
    };

    if prefer_gpu {
        match try_build(true) {
            Ok(session) => return Ok((session, true)),
            Err(_) => {
                // DirectML unavailable / driver issue: fall through to CPU.
            }
        }
    }
    let session = try_build(false).map_err(|e| {
        PipelineError::OcrFailed(format!("加载 OCR 模型 {} 失败: {e}", model_path.display()))
    })?;
    Ok((session, false))
}

impl OcrEngine {
    /// Load models from the directory managed by `ModelManager` after
    /// verifying their presence & integrity.
    pub fn from_model_manager(mgr: &ModelManager, prefer_gpu: bool) -> Result<Self> {
        mgr.verify_all()?;
        Self::from_model_dir(mgr.dir(), prefer_gpu)
    }

    /// Load `det.onnx`, `cls.onnx`, `rec.onnx` and `keys.txt` from `dir`.
    pub fn from_model_dir(dir: &Path, prefer_gpu: bool) -> Result<Self> {
        let prefer_gpu = prefer_gpu && directml_opt_in();
        let det_path = dir.join("det.onnx");
        let cls_path = dir.join("cls.onnx");
        let rec_path = dir.join("rec.onnx");
        let keys_path = dir.join("keys.txt");
        for p in [&det_path, &cls_path, &rec_path, &keys_path] {
            if !p.is_file() {
                return Err(PipelineError::OcrModelMissing(format!(
                    "OCR 模型文件缺失: {}",
                    p.display()
                )));
            }
        }
        let threads = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).clamp(1, 4))
            .unwrap_or(2);

        let (det, det_dml) = build_session(&det_path, prefer_gpu, threads)?;
        let (cls, cls_dml) = build_session(&cls_path, prefer_gpu, threads)?;
        let (rec, rec_dml) = build_session(&rec_path, prefer_gpu, threads)?;

        let keys_raw = std::fs::read_to_string(&keys_path).map_err(|e| {
            PipelineError::OcrModelCorrupt(format!("无法读取 {}: {e}", keys_path.display()))
        })?;
        let keys: Vec<String> = keys_raw
            .lines()
            .map(|l| l.trim_end_matches('\r').to_string())
            .collect();
        if keys.is_empty() {
            return Err(PipelineError::OcrModelCorrupt(
                "keys.txt 为空，无法解码识别结果".into(),
            ));
        }

        Ok(Self {
            det,
            cls,
            rec,
            keys,
            runtime: OcrRuntimeInfo {
                directml_enabled: det_dml && cls_dml && rec_dml,
            },
            det_max_side: 960,
            det_threshold: 0.3,
            unclip_ratio: 1.5,
        })
    }

    pub fn runtime_info(&self) -> &OcrRuntimeInfo {
        &self.runtime
    }

    /// Rasterize a PDF page at the configured DPI and run OCR on it.
    pub fn recognize_pdf_page(
        &mut self,
        page: &PdfPage,
        dpi: u32,
    ) -> Result<OcrPageResult> {
        let rgba = pdf_loader::render_page_image(page, dpi)?;
        // Composite onto white so transparent areas do not turn black in OCR.
        let rgb = image::DynamicImage::ImageRgba8(rgba).to_rgb8();
        self.recognize_rgb(&rgb)
    }

    /// Run full detection → direction correction → recognition on an RGB image.
    pub fn recognize_rgb(&mut self, img: &RgbImage) -> Result<OcrPageResult> {
        let (orig_w, orig_h) = (img.width(), img.height());
        if orig_w == 0 || orig_h == 0 {
            return Ok(OcrPageResult::default());
        }

        // ---- Stage 1: DBNet detection ----
        let (det_data, rw, rh) = preprocess_det(img, self.det_max_side);
        let det_tensor = Tensor::from_array((
            vec![1usize, 3, rh as usize, rw as usize],
            det_data,
        ))
        .map_err(|e| ort_err("构造检测输入张量失败", e))?;
        let (prob_data, out_w, out_h) = {
            let outputs = self
                .det
                .run(ort::inputs![det_tensor])
                .map_err(|e| ort_err("DBNet 检测推理失败", e))?;
            let (shape, data) = outputs[0]
                .try_extract_tensor::<f32>()
                .map_err(|e| ort_err("读取 DBNet 输出失败", e))?;
            let dims: Vec<i64> = shape.iter().copied().collect();
            let (out_h, out_w) = match dims.len() {
                4 => (dims[2].max(1) as u32, dims[3].max(1) as u32),
                3 => (dims[1].max(1) as u32, dims[2].max(1) as u32),
                2 => (dims[0].max(1) as u32, dims[1].max(1) as u32),
                _ => (rh, rw),
            };
            let map = data[..(out_h as usize * out_w as usize).min(data.len())].to_vec();
            (map, out_w, out_h)
        };

        let boxes = postprocess_det(
            &prob_data,
            out_w,
            out_h,
            orig_w,
            orig_h,
            self.det_threshold,
            self.unclip_ratio,
        );

        // ---- Stage 2 + 3: direction classifier + recognizer ----
        let mut results: Vec<OcrTextBox> = Vec::new();
        for (bx0, by0, bx1, by1) in boxes {
            let Some(crop) = crop_rgb(img, bx0, by0, bx1, by1) else {
                continue;
            };
            if crop.width() < 4 || crop.height() < 4 {
                continue;
            }
            let crop = if self.classify_rotated(&crop)? {
                image::imageops::rotate180(&crop)
            } else {
                crop
            };
            let (text, confidence) = self.recognize_line(&crop)?;
            if text.trim().is_empty() || confidence < 0.3 {
                continue;
            }
            results.push(OcrTextBox {
                x0: bx0 as f32,
                y0: by0 as f32,
                x1: bx1 as f32,
                y1: by1 as f32,
                text,
                confidence,
            });
        }

        // Words on the same physical line are detected as separate components
        // by DBNet; merge nearby ones so a line is not mistaken for columns.
        merge_boxes_in_rows(&mut results);
        sort_reading_order(&mut results, orig_w as f32);
        let text = results
            .iter()
            .map(|b| b.text.clone())
            .collect::<Vec<_>>()
            .join("\n");
        Ok(OcrPageResult {
            text,
            boxes: results,
        })
    }

    /// Returns `true` when the cropped line is upside-down (180°).
    fn classify_rotated(&mut self, crop: &RgbImage) -> Result<bool> {
        let (data, w, h) = preprocess_cls(crop);
        let tensor = Tensor::from_array((vec![1usize, 3, h as usize, w as usize], data))
            .map_err(|e| ort_err("构造方向分类输入张量失败", e))?;
        let outputs = self
            .cls
            .run(ort::inputs![tensor])
            .map_err(|e| ort_err("方向分类推理失败", e))?;
        let (_, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| ort_err("读取方向分类输出失败", e))?;
        // Output: [1, 2] -> [0°, 180°]
        Ok(data.len() >= 2 && data[1] > data[0])
    }

    fn recognize_line(&mut self, crop: &RgbImage) -> Result<(String, f32)> {
        let (data, w, h) = preprocess_rec(crop);
        let tensor = Tensor::from_array((vec![1usize, 3, h as usize, w as usize], data))
            .map_err(|e| ort_err("构造识别输入张量失败", e))?;
        let outputs = self
            .rec
            .run(ort::inputs![tensor])
            .map_err(|e| ort_err("文字识别推理失败", e))?;
        let (shape, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| ort_err("读取文字识别输出失败", e))?;
        let dims: Vec<i64> = shape.iter().copied().collect();
        let (seq_len, num_classes) = match dims.len() {
            3 => (dims[1].max(1) as usize, dims[2].max(1) as usize),
            2 => (dims[0].max(1) as usize, dims[1].max(1) as usize),
            _ => {
                return Err(PipelineError::OcrFailed(format!(
                    "无法识别的 OCR 输出维度: {dims:?}"
                )))
            }
        };
        Ok(ctc_decode(data, seq_len, num_classes, &self.keys))
    }
}

/// Resize keeping aspect ratio so the longest side equals `max_side` (or the
/// image is scaled down only), then round width/height up to multiples of 32.
fn det_resize_dims(w: u32, h: u32, max_side: u32) -> (u32, u32) {
    let max_side = max_side.max(64) as f32;
    let long = w.max(h) as f32;
    let mut ratio = if long > max_side { max_side / long } else { 1.0 };
    // Ensure short side is at least 32 after rounding.
    let mut rw = ((w as f32 * ratio) / 32.0).ceil() as u32 * 32;
    let mut rh = ((h as f32 * ratio) / 32.0).ceil() as u32 * 32;
    if rw < 32 {
        rw = 32;
    }
    if rh < 32 {
        rh = 32;
    }
    // Cap very large dimensions.
    if rw.max(rh) > 1280 {
        ratio = 1280.0 / rw.max(rh) as f32;
        rw = (((rw as f32 * ratio) / 32.0).ceil() as u32 * 32).max(32);
        rh = (((rh as f32 * ratio) / 32.0).ceil() as u32 * 32).max(32);
    }
    (rw, rh)
}

/// Build a CHW normalized f32 tensor for DBNet.
/// ImageNet mean/std normalization, RGB order.
pub fn preprocess_det(img: &RgbImage, max_side: u32) -> (Vec<f32>, u32, u32) {
    let (rw, rh) = det_resize_dims(img.width(), img.height(), max_side);
    let resized = image::imageops::resize(img, rw, rh, FilterType::Triangle);
    let mean = [0.485f32, 0.456, 0.406];
    let std = [0.229f32, 0.224, 0.225];
    let plane = (rw * rh) as usize;
    let mut data = vec![0f32; plane * 3];
    for (idx, px) in resized.pixels().enumerate() {
        for c in 0..3 {
            let v = px[c] as f32 / 255.0;
            data[c * plane + idx] = (v - mean[c]) / std[c];
        }
    }
    (data, rw, rh)
}

/// Find binary connected components in the DBNet probability map and turn them
/// into expanded axis-aligned boxes scaled back to original image pixels.
pub fn postprocess_det(
    prob: &[f32],
    out_w: u32,
    out_h: u32,
    orig_w: u32,
    orig_h: u32,
    threshold: f32,
    unclip_ratio: f32,
) -> Vec<(u32, u32, u32, u32)> {
    let w = out_w as usize;
    let h = out_h as usize;
    if w == 0 || h == 0 || prob.len() < w * h {
        return Vec::new();
    }
    let mut visited = vec![false; w * h];
    let mut boxes = Vec::new();
    let mut queue: VecDeque<(usize, usize)> = VecDeque::new();

    for sy in 0..h {
        for sx in 0..w {
            let start = sy * w + sx;
            if visited[start] || prob[start] < threshold {
                continue;
            }
            visited[start] = true;
            queue.clear();
            queue.push_back((sx, sy));
            let mut count = 0usize;
            let mut min_x = sx;
            let mut max_x = sx;
            let mut min_y = sy;
            let mut max_y = sy;
            while let Some((x, y)) = queue.pop_front() {
                count += 1;
                min_x = min_x.min(x);
                max_x = max_x.max(x);
                min_y = min_y.min(y);
                max_y = max_y.max(y);
                // 8-connectivity
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        if dx == 0 && dy == 0 {
                            continue;
                        }
                        let nx = x as i32 + dx;
                        let ny = y as i32 + dy;
                        if nx < 0 || ny < 0 || nx >= w as i32 || ny >= h as i32 {
                            continue;
                        }
                        let ni = ny as usize * w + nx as usize;
                        if !visited[ni] && prob[ni] >= threshold {
                            visited[ni] = true;
                            queue.push_back((nx as usize, ny as usize));
                        }
                    }
                }
            }
            if count < 3 {
                continue;
            }
            let bw = (max_x - min_x + 1) as f32;
            let bh = (max_y - min_y + 1) as f32;
            if bw < 2.0 || bh < 2.0 {
                continue;
            }
            // DBNet "unclip" expansion (axis-aligned approximation).
            let area = count as f32;
            let perimeter = 2.0 * (bw + bh);
            let offset = (area * unclip_ratio / perimeter).max(0.0);
            let sx_scale = orig_w as f32 / out_w as f32;
            let sy_scale = orig_h as f32 / out_h as f32;
            let x0 = ((min_x as f32 - offset) * sx_scale).floor().max(0.0);
            let y0 = ((min_y as f32 - offset) * sy_scale).floor().max(0.0);
            let x1 = (((max_x + 1) as f32 + offset) * sx_scale).ceil().min(orig_w as f32);
            let y1 = (((max_y + 1) as f32 + offset) * sy_scale).ceil().min(orig_h as f32);
            if x1 - x0 >= 3.0 && y1 - y0 >= 3.0 {
                boxes.push((x0 as u32, y0 as u32, x1 as u32, y1 as u32));
            }
        }
    }
    // Top-to-bottom, left-to-right pre-order.
    boxes.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    boxes
}

fn crop_rgb(img: &RgbImage, x0: u32, y0: u32, x1: u32, y1: u32) -> Option<RgbImage> {
    let x0 = x0.min(img.width());
    let y0 = y0.min(img.height());
    let x1 = x1.min(img.width());
    let y1 = y1.min(img.height());
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    let view = image::imageops::crop_imm(img, x0, y0, x1 - x0, y1 - y0);
    Some(view.to_image())
}

/// Direction classifier input: 192×48, normalized (x/255 - 0.5) / 0.5.
pub fn preprocess_cls(img: &RgbImage) -> (Vec<f32>, u32, u32) {
    let (w, h) = (192u32, 48u32);
    let resized = image::imageops::resize(img, w, h, FilterType::Triangle);
    let plane = (w * h) as usize;
    let mut data = vec![0f32; plane * 3];
    for (idx, px) in resized.pixels().enumerate() {
        for c in 0..3 {
            let v = px[c] as f32 / 255.0;
            data[c * plane + idx] = (v - 0.5) / 0.5;
        }
    }
    (data, w, h)
}

/// Recognizer input: height fixed at 48, width proportional to aspect ratio,
/// normalized (x/255 - 0.5) / 0.5.
pub fn preprocess_rec(img: &RgbImage) -> (Vec<f32>, u32, u32) {
    let h = 48u32;
    let w_src = img.width().max(1) as f32;
    let h_src = img.height().max(1) as f32;
    let w = ((w_src * h as f32 / h_src).round() as u32).clamp(16, 1280);
    let resized = image::imageops::resize(img, w, h, FilterType::Triangle);
    let plane = (w * h) as usize;
    let mut data = vec![0f32; plane * 3];
    for (idx, px) in resized.pixels().enumerate() {
        for c in 0..3 {
            let v = px[c] as f32 / 255.0;
            data[c * plane + idx] = (v - 0.5) / 0.5;
        }
    }
    (data, w, h)
}

/// Greedy CTC decoding.
///
/// Class 0 is blank, classes `1..=keys.len()` map to `keys[i - 1]`, and the
/// final class (`keys.len() + 1`) maps to a space character.
pub fn ctc_decode(
    data: &[f32],
    seq_len: usize,
    num_classes: usize,
    keys: &[String],
) -> (String, f32) {
    if seq_len == 0 || num_classes == 0 || data.len() < seq_len * num_classes {
        return (String::new(), 0.0);
    }
    let mut text = String::new();
    let mut prev_idx = 0usize;
    let mut score_sum = 0.0f32;
    let mut kept = 0usize;
    for t in 0..seq_len {
        let row = &data[t * num_classes..(t + 1) * num_classes];
        let mut best_idx = 0usize;
        let mut best_val = f32::NEG_INFINITY;
        for (i, &v) in row.iter().enumerate() {
            if v > best_val {
                best_val = v;
                best_idx = i;
            }
        }
        if best_idx != 0 && best_idx != prev_idx {
            if best_idx <= keys.len() {
                text.push_str(&keys[best_idx - 1]);
            } else if best_idx == keys.len() + 1 {
                text.push(' ');
            }
            // Approximate confidence with the raw max logit via sigmoid-like
            // squash (models usually output softmax probabilities already).
            let conf = if (0.0..=1.0).contains(&best_val) {
                best_val
            } else {
                1.0 / (1.0 + (-best_val).exp())
            };
            score_sum += conf;
            kept += 1;
        }
        prev_idx = best_idx;
    }
    let confidence = if kept > 0 { score_sum / kept as f32 } else { 0.0 };
    (text, confidence)
}

/// Merge boxes that sit on the same physical line and are separated by a
/// normal word gap (≤ 1.2 × line height). Genuine multi-column gutters are
/// wider and stay separate.
pub fn merge_boxes_in_rows(boxes: &mut Vec<OcrTextBox>) {
    if boxes.len() < 2 {
        return;
    }
    boxes.sort_by(|a, b| {
        a.center_y()
            .partial_cmp(&b.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal))
    });
    // Group by vertical center proximity, then merge horizontally close boxes.
    let mut result: Vec<OcrTextBox> = Vec::with_capacity(boxes.len());
    let mut i = 0usize;
    while i < boxes.len() {
        let mut j = i + 1;
        let row_center = boxes[i].center_y();
        let row_h = boxes[i].height().max(1.0);
        while j < boxes.len() {
            let tol = row_h.min(boxes[j].height().max(1.0)) * 0.5;
            if (boxes[j].center_y() - row_center).abs() <= tol {
                j += 1;
            } else {
                break;
            }
        }
        let mut row: Vec<OcrTextBox> = boxes[i..j].to_vec();
        row.sort_by(|a, b| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal));
        let mut merged: Vec<OcrTextBox> = Vec::new();
        for b in row {
            if let Some(last) = merged.last_mut() {
                let gap = b.x0 - last.x1;
                let limit = last.height().max(b.height()).max(1.0) * 1.2;
                if gap <= limit {
                    let w_a = last.width().max(1.0);
                    let w_b = b.width().max(1.0);
                    let conf = (last.confidence * w_a + b.confidence * w_b) / (w_a + w_b);
                    last.text = join_ocr_lines(&last.text, &b.text);
                    last.x0 = last.x0.min(b.x0);
                    last.y0 = last.y0.min(b.y0);
                    last.x1 = last.x1.max(b.x1);
                    last.y1 = last.y1.max(b.y1);
                    last.confidence = conf;
                    continue;
                }
            }
            merged.push(b);
        }
        result.extend(merged);
        i = j;
    }
    *boxes = result;
}

fn sort_group_single_column(group: &mut [OcrTextBox]) {
    // Sort by top Y, then group boxes whose vertical spans overlap into rows.
    group.sort_by(|a, b| {
        a.center_y()
            .partial_cmp(&b.center_y())
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x0.partial_cmp(&b.x0).unwrap_or(std::cmp::Ordering::Equal))
    });
    let mut i = 0;
    while i < group.len() {
        let mut j = i + 1;
        let row_center = group[i].center_y();
        let row_h = group[i].height().max(1.0);
        while j < group.len() {
            let overlap_threshold = row_h.min(group[j].height().max(1.0)) * 0.5;
            if (group[j].center_y() - row_center).abs() <= overlap_threshold {
                j += 1;
            } else {
                break;
            }
        }
        group[i..j].sort_by(|a, b| {
            a.x0
                .partial_cmp(&b.x0)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        i = j;
    }
}

/// Detect whether the boxes form a two-column layout (clear vertical gutter)
/// and reorder them into reading order in place.
///
/// Two-column layout: sort by X center, find the largest X gap; if it exceeds
/// 5% of page width, both sides have >= 2 boxes, and their Y ranges overlap
/// substantially, read the whole left column top-to-bottom, then the right.
/// Otherwise read single-column row by row.
pub fn sort_reading_order(boxes: &mut Vec<OcrTextBox>, page_width: f32) {
    if boxes.len() < 2 {
        return;
    }
    let mut order: Vec<usize> = (0..boxes.len()).collect();
    order.sort_by(|&a, &b| {
        boxes[a]
            .center_x()
            .partial_cmp(&boxes[b].center_x())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut best_gap = 0.0f32;
    let mut split: Option<usize> = None;
    for k in 1..order.len() {
        let gap = boxes[order[k]].center_x() - boxes[order[k - 1]].center_x();
        if gap > best_gap {
            best_gap = gap;
            split = Some(k);
        }
    }

    if let Some(k) = split {
        let left = &order[..k];
        let right = &order[k..];
        let both_have_lines = left.len() >= 2 && right.len() >= 2;
        let gutter_ok = best_gap > page_width * 0.05;
        let y_range = |idxs: &[usize]| -> (f32, f32) {
            let top = idxs
                .iter()
                .map(|&i| boxes[i].y0)
                .fold(f32::INFINITY, f32::min);
            let bottom = idxs
                .iter()
                .map(|&i| boxes[i].y1)
                .fold(f32::NEG_INFINITY, f32::max);
            (top, bottom)
        };
        let (lt, lb) = y_range(left);
        let (rt, rb) = y_range(right);
        let overlap = lb.min(rb) - lt.max(rt);
        let min_height = (lb - lt).min(rb - rt).max(1.0);
        if both_have_lines && gutter_ok && overlap > min_height * 0.3 {
            // Two-column reading order.
            let mut left_boxes: Vec<OcrTextBox> = left.iter().map(|&i| boxes[i].clone()).collect();
            let mut right_boxes: Vec<OcrTextBox> = right.iter().map(|&i| boxes[i].clone()).collect();
            sort_group_single_column(&mut left_boxes);
            sort_group_single_column(&mut right_boxes);
            left_boxes.extend(right_boxes);
            *boxes = left_boxes;
            return;
        }
    }

    sort_group_single_column(boxes);
}

/// Convert an OCR page result into semantic content blocks according to the
/// configured output mode.
///
/// * [`OcrOutputMode::Reflow`]: paragraphs as `ContentBlock::Paragraph`.
/// * [`OcrOutputMode::OriginalImageWithHiddenText`]: single
///   `ContentBlock::OcrFallbackPage` referencing the full-page scan asset.
pub fn ocr_to_blocks(
    result: &OcrPageResult,
    mode: OcrOutputMode,
    page_asset_id: &str,
) -> Vec<crate::model::ContentBlock> {
    use crate::model::ContentBlock;
    match mode {
        OcrOutputMode::Reflow => result
            .paragraphs()
            .into_iter()
            .map(|text| ContentBlock::Paragraph {
                text,
                indent: false,
            })
            .collect(),
        OcrOutputMode::OriginalImageWithHiddenText => vec![ContentBlock::OcrFallbackPage {
            asset_id: page_asset_id.to_string(),
            hidden_text: result.text.clone(),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tb(x0: f32, y0: f32, x1: f32, y1: f32, text: &str) -> OcrTextBox {
        OcrTextBox {
            x0,
            y0,
            x1,
            y1,
            text: text.to_string(),
            confidence: 0.99,
        }
    }

    #[test]
    fn same_row_word_boxes_are_merged_before_reading_order() {
        let mut boxes = vec![
            tb(160.0, 100.0, 260.0, 130.0, "WORLD"),
            tb(40.0, 100.0, 130.0, 130.0, "HELLO"),
            tb(40.0, 160.0, 140.0, 190.0, "SECOND"),
        ];
        merge_boxes_in_rows(&mut boxes);
        sort_reading_order(&mut boxes, 620.0);
        let texts: Vec<&str> = boxes.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, vec!["HELLO WORLD", "SECOND"]);
        assert_eq!(boxes[0].x0, 40.0);
        assert_eq!(boxes[0].x1, 260.0);
    }

    #[test]
    fn wide_column_gutter_is_not_merged() {
        let mut boxes = vec![
            tb(40.0, 100.0, 250.0, 130.0, "L1"),
            tb(340.0, 100.0, 560.0, 130.0, "R1"),
            tb(40.0, 160.0, 250.0, 190.0, "L2"),
            tb(340.0, 160.0, 560.0, 190.0, "R2"),
        ];
        merge_boxes_in_rows(&mut boxes);
        assert_eq!(boxes.len(), 4, "{boxes:?}");
        sort_reading_order(&mut boxes, 620.0);
        let texts: Vec<&str> = boxes.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, vec!["L1", "L2", "R1", "R2"]);
    }

    #[test]
    fn reading_order_two_columns_left_then_right() {
        let mut boxes = vec![
            tb(320.0, 100.0, 580.0, 130.0, "R1"),
            tb(40.0, 100.0, 280.0, 130.0, "L1"),
            tb(320.0, 160.0, 580.0, 190.0, "R2"),
            tb(40.0, 160.0, 280.0, 190.0, "L2"),
            tb(320.0, 220.0, 580.0, 250.0, "R3"),
            tb(40.0, 220.0, 280.0, 250.0, "L3"),
        ];
        sort_reading_order(&mut boxes, 620.0);
        let texts: Vec<&str> = boxes.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, vec!["L1", "L2", "L3", "R1", "R2", "R3"]);
    }

    #[test]
    fn reading_order_single_column_rows_left_to_right() {
        let mut boxes = vec![
            tb(300.0, 100.0, 500.0, 130.0, "B"),
            tb(40.0, 100.0, 280.0, 130.0, "A"),
            tb(40.0, 160.0, 500.0, 190.0, "C"),
        ];
        sort_reading_order(&mut boxes, 620.0);
        let texts: Vec<&str> = boxes.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(texts, vec!["A", "B", "C"]);
    }

    #[test]
    fn reading_order_no_false_two_column_for_single_column_indent() {
        // Wide left margin on body lines should not be treated as two columns.
        let mut boxes = vec![
            tb(40.0, 100.0, 500.0, 130.0, "Title line"),
            tb(100.0, 160.0, 500.0, 190.0, "Body line 1"),
            tb(40.0, 220.0, 500.0, 250.0, "Body line 2"),
            tb(40.0, 280.0, 500.0, 310.0, "Body line 3"),
        ];
        sort_reading_order(&mut boxes, 620.0);
        let texts: Vec<&str> = boxes.iter().map(|b| b.text.as_str()).collect();
        assert_eq!(
            texts,
            vec!["Title line", "Body line 1", "Body line 2", "Body line 3"]
        );
    }

    #[test]
    fn ctc_decode_skips_blank_and_repeats() {
        // classes: 0=blank, 1='a', 2='b', 3=space
        let keys = vec!["a".to_string(), "b".to_string()];
        // T=6, C=4 (blank, a, b, space)
        let mut data = vec![0f32; 6 * 4];
        // t0: a (1), t1: a (repeat -> skip), t2: blank, t3: b (2), t4: space (3), t5: a (1)
        let seq = [1usize, 1, 0, 2, 3, 1];
        for (t, &idx) in seq.iter().enumerate() {
            data[t * 4 + idx] = 0.9;
        }
        let (text, conf) = ctc_decode(&data, 6, 4, &keys);
        assert_eq!(text, "ab a");
        assert!(conf > 0.5);
    }

    #[test]
    fn postprocess_det_finds_component_and_scales_to_original() {
        // 32x32 map, component in rows 4..8, cols 5..15 (one box).
        let (w, h) = (32usize, 32usize);
        let mut prob = vec![0f32; w * h];
        for y in 4..8 {
            for x in 5..15 {
                prob[y * w + x] = 0.9;
            }
        }
        let boxes = postprocess_det(&prob, 32, 32, 64, 64, 0.3, 1.5);
        assert_eq!(boxes.len(), 1);
        let (x0, y0, x1, y1) = boxes[0];
        // Scaling factor 2x; expansion pushes bounds slightly outward.
        assert!(x0 <= 10 && x1 >= 30, "{boxes:?}");
        assert!(y0 <= 8 && y1 >= 16, "{boxes:?}");
    }

    #[test]
    fn postprocess_det_ignores_noise() {
        let mut prob = vec![0f32; 32 * 32];
        prob[10 * 32 + 10] = 0.9; // single pixel < min count
        let boxes = postprocess_det(&prob, 32, 32, 32, 32, 0.3, 1.5);
        assert!(boxes.is_empty());
    }

    #[test]
    fn ocr_to_blocks_respects_output_mode() {
        let result = OcrPageResult {
            text: "Hello world".into(),
            boxes: vec![
                tb(40.0, 100.0, 400.0, 130.0, "First line"),
                tb(40.0, 132.0, 400.0, 162.0, "second line"),
            ],
        };
        let reflow = ocr_to_blocks(&result, OcrOutputMode::Reflow, "page-1");
        assert_eq!(reflow.len(), 1);
        let compare = ocr_to_blocks(
            &result,
            OcrOutputMode::OriginalImageWithHiddenText,
            "page-1",
        );
        assert_eq!(compare.len(), 1);
        assert!(matches!(
            compare[0],
            crate::model::ContentBlock::OcrFallbackPage { ref asset_id, .. } if asset_id == "page-1"
        ));
    }

    // ---- Mini 5x7 bitmap font for generating an end-to-end test image ----
    const GLYPHS: &[(char, [u8; 7])] = &[
        ('A', [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11]),
        ('B', [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E]),
        ('C', [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E]),
        ('D', [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E]),
        ('E', [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F]),
        ('H', [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11]),
        ('I', [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E]),
        ('L', [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F]),
        ('O', [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E]),
        ('R', [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11]),
        ('S', [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E]),
        ('T', [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04]),
        ('W', [0x11, 0x11, 0x11, 0x11, 0x15, 0x15, 0x0A]),
        ('1', [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E]),
        ('2', [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F]),
        ('3', [0x1E, 0x01, 0x01, 0x0E, 0x01, 0x01, 0x1E]),
        (' ', [0, 0, 0, 0, 0, 0, 0]),
    ];

    fn draw_text(img: &mut RgbImage, text: &str, x: i32, y: i32, scale: u32) {
        let mut cx = x;
        for ch in text.chars() {
            if let Some((_, rows)) = GLYPHS.iter().find(|(c, _)| *c == ch) {
                for (ry, row) in rows.iter().enumerate() {
                    for rx in 0..5u32 {
                        if row & (1 << (4 - rx)) != 0 {
                            for dy in 0..scale {
                                for dx in 0..scale {
                                    let px = cx + (rx * scale + dx) as i32;
                                    let py = y + (ry as u32 * scale + dy) as i32;
                                    if px >= 0
                                        && py >= 0
                                        && (px as u32) < img.width()
                                        && (py as u32) < img.height()
                                    {
                                        img.put_pixel(px as u32, py as u32, image::Rgb([0, 0, 0]));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            cx += (6 * scale) as i32;
        }
    }

    fn test_model_dir() -> Option<PathBuf> {
        let dir = std::env::var("CONI_TEST_OCR_MODELS")
            .map(PathBuf::from)
            .unwrap_or_else(|_| crate::model_mgr::default_model_dir());
        if dir.join("det.onnx").is_file()
            && dir.join("cls.onnx").is_file()
            && dir.join("rec.onnx").is_file()
            && dir.join("keys.txt").is_file()
        {
            Some(dir)
        } else {
            None
        }
    }

    #[test]
    fn end_to_end_ocr_on_generated_text_image() {
        let Some(dir) = test_model_dir() else {
            eprintln!(
                "[skip] OCR models not found; set CONI_TEST_OCR_MODELS to a directory with det.onnx/cls.onnx/rec.onnx/keys.txt"
            );
            return;
        };
        let mut engine = OcrEngine::from_model_dir(&dir, true)
            .expect("OCR engine should initialize (DirectML or CPU fallback)");
        // White 640x260 page with two lines of text.
        let mut img = RgbImage::from_pixel(640, 260, image::Rgb([255, 255, 255]));
        draw_text(&mut img, "HELLO THERE", 40, 50, 8);
        draw_text(&mut img, "TEST 123", 40, 160, 8);

        let result = engine.recognize_rgb(&img).expect("OCR inference failed");
        let norm = result.text.to_uppercase();
        eprintln!(
            "OCR result (directml={}): {:?}",
            engine.runtime_info().directml_enabled, result.text
        );
        assert!(!result.boxes.is_empty(), "should detect text boxes");
        assert!(!result.text.trim().is_empty(), "should recognize non-empty text");
        assert!(norm.contains("HELLO"), "expected HELLO in {:?}", result.text);
        assert!(norm.contains("THERE"), "expected THERE in {:?}", result.text);
        assert!(norm.contains("123"), "expected 123 in {:?}", result.text);
        assert!(result.boxes.len() >= 2, "expected two lines: {:?}", result.boxes);
        // Reading order: top line before bottom line.
        assert!(result.boxes[0].y0 < result.boxes[1].y0);
    }
}
