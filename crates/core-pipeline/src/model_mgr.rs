//! OCR model manager: default storage location, status checks, SHA-256
//! verification and resumable background download with progress callbacks.

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{PipelineError, Result};

/// Default base URL for PP-OCR ONNX model files (ModelScope raw-file API).
///
/// The `/models/.../resolve/` web path is not reliably downloadable by
/// non-browser clients; this API endpoint redirects to the LFS CDN.
pub const DEFAULT_MODEL_BASE_URL: &str =
    "https://www.modelscope.cn/api/v1/models/RapidAI/RapidOCR/repo?Revision=master";

/// PaddleOCR's Chinese dictionary (6623 lines) used by PP-OCRv4 recognition.
pub const DEFAULT_KEYS_URL: &str =
    "https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/main/ppocr/utils/ppocr_keys_v1.txt";

/// Optional proxy for model downloads, read from the environment.
///
/// Checked variables (first non-empty wins): `CONI_OCR_PROXY`, `HTTPS_PROXY`,
/// `HTTP_PROXY`, `ALL_PROXY` (and their lowercase forms).
fn proxy_from_env() -> Option<String> {
    const NAMES: [&str; 8] = [
        "CONI_OCR_PROXY",
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "ALL_PROXY",
        "coni_ocr_proxy",
        "https_proxy",
        "http_proxy",
        "all_proxy",
    ];
    for name in NAMES {
        if let Ok(value) = std::env::var(name) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    // If no proxy is configured but a local HTTP proxy is listening on the
    // conventional Clash port, use it for model downloads. This turns a
    // stalled direct connection into a fast one without any manual setup.
    if let Ok(addr) = "127.0.0.1:7897".parse::<std::net::SocketAddr>() {
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_ok() {
            return Some("http://127.0.0.1:7897".to_string());
        }
    }
    None
}

/// Description of a single model resource.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelSpec {
    /// Logical name, e.g. `det`.
    pub name: String,
    /// File name stored in the model directory.
    pub file_name: String,
    /// Download URL (empty means not downloadable).
    pub url: String,
    /// Expected lowercase hex SHA-256. `None` skips hash verification.
    pub expected_sha256: Option<String>,
}

impl ModelSpec {
    pub fn new(
        name: impl Into<String>,
        file_name: impl Into<String>,
        url: impl Into<String>,
        expected_sha256: Option<String>,
    ) -> Self {
        Self {
            name: name.into(),
            file_name: file_name.into(),
            url: url.into(),
            expected_sha256,
        }
    }
}

/// The four required PP-OCR resources.
pub fn default_model_specs() -> Vec<ModelSpec> {
    let base = std::env::var("CONI_OCR_MODEL_BASE_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL_BASE_URL.to_string());
    let base = base.trim_end_matches(['&', '=', '?']).to_string();
    let keys_url = std::env::var("CONI_OCR_KEYS_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_KEYS_URL.to_string());
    vec![
        ModelSpec::new(
            "det",
            "det.onnx",
            format!("{base}&FilePath=onnx/PP-OCRv4/det/ch_PP-OCRv4_det_mobile.onnx"),
            Some("d2a7720d45a54257208b1e13e36a8479894cb74155a5efe29462512d42f49da9".into()),
        ),
        ModelSpec::new(
            "cls",
            "cls.onnx",
            format!("{base}&FilePath=onnx/PP-OCRv4/cls/ch_ppocr_mobile_v2.0_cls_mobile.onnx"),
            Some("e47acedf663230f8863ff1ab0e64dd2d82b838fceb5957146dab185a89d6215c".into()),
        ),
        ModelSpec::new(
            "rec",
            "rec.onnx",
            format!("{base}&FilePath=onnx/PP-OCRv4/rec/ch_PP-OCRv4_rec_mobile.onnx"),
            Some("48fc40f24f6d2a207a2b1091d3437eb3cc3eb6b676dc3ef9c37384005483683b".into()),
        ),
        ModelSpec::new("keys", "keys.txt", keys_url, None),
    ]
}

/// Result of checking a single model file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileCheck {
    Missing,
    /// Hash mismatch: file exists but does not match expected SHA-256.
    InvalidHash { expected: String, actual: String },
    Ok { size: u64 },
}

/// Aggregate status for the whole model set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelStatus {
    Ready,
    Missing(Vec<String>),
    Corrupt(Vec<String>),
}

/// Download progress event delivered to UI callbacks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub file_name: String,
    pub file_index: usize,
    pub total_files: usize,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
}

/// Default model directory:
/// `%LOCALAPPDATA%\conimade\coni-pdf-to-epub-converter\models`
pub fn default_model_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local)
                .join("conimade")
                .join("coni-pdf-to-epub-converter")
                .join("models");
        }
    }
    std::env::temp_dir()
        .join("conimade")
        .join("coni-pdf-to-epub-converter")
        .join("models")
}

/// Compute lowercase hex SHA-256 of arbitrary bytes.
pub fn sha256_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex_encode(&hasher.finalize())
}

/// Compute lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_encode(&hasher.finalize()))
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{:02x}", b);
    }
    s
}

/// Manages OCR model files inside a directory.
#[derive(Debug, Clone)]
pub struct ModelManager {
    dir: PathBuf,
    specs: Vec<ModelSpec>,
}

impl ModelManager {
    /// Create a manager using the default `%LOCALAPPDATA%` directory and the
    /// default PP-OCR model specs.
    pub fn new() -> Self {
        Self {
            dir: default_model_dir(),
            specs: default_model_specs(),
        }
    }

    /// Create a manager with an explicit directory and default specs.
    pub fn with_dir(dir: impl Into<PathBuf>) -> Self {
        Self {
            dir: dir.into(),
            specs: default_model_specs(),
        }
    }

    /// Create a manager with an explicit directory and custom specs (useful
    /// for tests and mirror configurations).
    pub fn with_specs(dir: impl Into<PathBuf>, specs: Vec<ModelSpec>) -> Self {
        Self {
            dir: dir.into(),
            specs,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn specs(&self) -> &[ModelSpec] {
        &self.specs
    }

    pub fn file_path(&self, file_name: &str) -> PathBuf {
        self.dir.join(file_name)
    }

    /// Check one spec's file existence, size and SHA-256.
    pub fn check_file(&self, spec: &ModelSpec) -> Result<FileCheck> {
        let path = self.file_path(&spec.file_name);
        if !path.is_file() {
            return Ok(FileCheck::Missing);
        }
        let size = fs::metadata(&path)?.len();
        if size == 0 {
            return Ok(FileCheck::InvalidHash {
                expected: spec.expected_sha256.clone().unwrap_or_else(|| "<non-empty>".into()),
                actual: "empty file".into(),
            });
        }
        if let Some(expected) = &spec.expected_sha256 {
            let actual = sha256_file(&path)?;
            if !actual.eq_ignore_ascii_case(expected) {
                return Ok(FileCheck::InvalidHash {
                    expected: expected.clone(),
                    actual,
                });
            }
        }
        Ok(FileCheck::Ok { size })
    }

    /// Compute overall model status.
    pub fn status(&self) -> Result<ModelStatus> {
        let mut missing = Vec::new();
        let mut corrupt = Vec::new();
        for spec in &self.specs {
            match self.check_file(spec)? {
                FileCheck::Missing => missing.push(spec.file_name.clone()),
                FileCheck::InvalidHash { .. } => corrupt.push(spec.file_name.clone()),
                FileCheck::Ok { .. } => {}
            }
        }
        if !missing.is_empty() {
            Ok(ModelStatus::Missing(missing))
        } else if !corrupt.is_empty() {
            Ok(ModelStatus::Corrupt(corrupt))
        } else {
            Ok(ModelStatus::Ready)
        }
    }

    /// Return `Ok(())` only when all models exist and pass hash verification.
    pub fn verify_all(&self) -> Result<()> {
        match self.status()? {
            ModelStatus::Ready => Ok(()),
            ModelStatus::Missing(files) => Err(PipelineError::OcrModelMissing(format!(
                "缺少模型文件: {}（目录: {}）",
                files.join(", "),
                self.dir.display()
            ))),
            ModelStatus::Corrupt(files) => Err(PipelineError::OcrModelCorrupt(format!(
                "模型文件完整性校验失败: {}（目录: {}）",
                files.join(", "),
                self.dir.display()
            ))),
        }
    }

    /// Atomically install raw bytes as a model file after verifying its
    /// expected hash (if configured). Writes `.tmp` then renames.
    pub fn install_bytes(&self, spec: &ModelSpec, data: &[u8]) -> Result<()> {
        if data.is_empty() {
            return Err(PipelineError::OcrModelCorrupt(format!(
                "模型文件为空: {}",
                spec.file_name
            )));
        }
        if let Some(expected) = &spec.expected_sha256 {
            let actual = sha256_bytes(data);
            if !actual.eq_ignore_ascii_case(expected) {
                return Err(PipelineError::OcrModelCorrupt(format!(
                    "{} 哈希不匹配: 期望 {}, 实际 {}",
                    spec.file_name, expected, actual
                )));
            }
        }
        fs::create_dir_all(&self.dir)?;
        let final_path = self.file_path(&spec.file_name);
        let tmp_path = self.dir.join(format!("{}.tmp", spec.file_name));
        {
            let mut f = fs::File::create(&tmp_path)?;
            f.write_all(data)?;
            f.sync_all()?;
        }
        fs::rename(&tmp_path, &final_path)?;
        Ok(())
    }

    /// Check a single file and return a ready-to-use `Ok(FileCheck)` while
    /// keeping missing/corrupt distinguishable for UI badges.
    pub fn describe(&self) -> Result<Vec<(String, FileCheck)>> {
        let mut out = Vec::new();
        for spec in &self.specs {
            out.push((spec.file_name.clone(), self.check_file(spec)?));
        }
        Ok(out)
    }

    /// Download all missing/corrupt model files synchronously while emitting
    /// [`DownloadProgress`] events. Each file is downloaded to `<name>.part`
    /// (supports resume via HTTP Range when the server supports it), verified
    /// against the expected SHA-256, then atomically renamed into place.
    pub fn download_all_with_progress<F>(&self, mut on_progress: F) -> Result<()>
    where
        F: FnMut(DownloadProgress),
    {
        fs::create_dir_all(&self.dir)?;
        let total_files = self.specs.len();
        for (idx, spec) in self.specs.iter().enumerate() {
            match self.check_file(spec)? {
                FileCheck::Ok { .. } => {
                    let size = fs::metadata(self.file_path(&spec.file_name))
                        .map(|m| m.len())
                        .unwrap_or(0);
                    on_progress(DownloadProgress {
                        file_name: spec.file_name.clone(),
                        file_index: idx,
                        total_files,
                        downloaded_bytes: size,
                        total_bytes: Some(size),
                    });
                    continue;
                }
                FileCheck::Missing | FileCheck::InvalidHash { .. } => {}
            }
            if spec.url.trim().is_empty() {
                return Err(PipelineError::OcrModelMissing(format!(
                    "{} 缺失且没有配置下载地址",
                    spec.file_name
                )));
            }
            self.download_one(spec, idx, total_files, &mut on_progress)?;
        }
        self.verify_all()
    }

    fn download_one<F>(
        &self,
        spec: &ModelSpec,
        file_index: usize,
        total_files: usize,
        on_progress: &mut F,
    ) -> Result<()>
    where
        F: FnMut(DownloadProgress),
    {
        let final_path = self.file_path(&spec.file_name);
        let part_path = self.dir.join(format!("{}.part", spec.file_name));
        // Corrupt existing file -> remove so resume restarts cleanly.
        if final_path.exists() {
            let _ = fs::remove_file(&final_path);
        }

        const MAX_ATTEMPTS: u32 = 4;
        let mut last_err: Option<PipelineError> = None;
        for attempt in 1..=MAX_ATTEMPTS {
            match self.download_attempt(spec, &final_path, &part_path, file_index, total_files, on_progress) {
                Ok(()) => return Ok(()),
                Err(err) => {
                    last_err = Some(err);
                    if attempt < MAX_ATTEMPTS {
                        // Keep the `.part` file so the next attempt can resume.
                        std::thread::sleep(Duration::from_millis(500 * u64::from(attempt)));
                    }
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            PipelineError::Network(format!("下载 {} 失败", spec.file_name))
        }))
    }

    fn download_attempt<F>(
        &self,
        spec: &ModelSpec,
        final_path: &Path,
        part_path: &Path,
        file_index: usize,
        total_files: usize,
        on_progress: &mut F,
    ) -> Result<()>
    where
        F: FnMut(DownloadProgress),
    {
        let existing = fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);

        // Build a fresh agent per attempt so a stalled pooled connection is
        // dropped, and use explicit timeouts so a silent network hang turns
        // into an error that can be retried/resumed instead of waiting forever.
        let mut builder = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(15))
            .timeout_read(Duration::from_secs(20))
            .timeout_write(Duration::from_secs(20));
        if let Some(proxy) = proxy_from_env() {
            if let Ok(proxy) = ureq::Proxy::new(&proxy) {
                builder = builder.proxy(proxy);
            }
        }
        let agent = builder.build();

        let mut request = agent.get(&spec.url);
        if existing > 0 {
            request = request.set("Range", &format!("bytes={}-", existing));
        }
        let response = request
            .call()
            .map_err(|e| PipelineError::Network(format!("下载 {} 失败: {e}", spec.file_name)))?;
        let status = response.status();
        let resuming = existing > 0 && status == 206;
        // Server ignored Range and sent the whole file again: restart cleanly.
        if existing > 0 && !resuming {
            let _ = fs::remove_file(part_path);
        }
        let content_len: Option<u64> = response
            .header("Content-Length")
            .and_then(|v| v.trim().parse::<u64>().ok());
        let base = if resuming { existing } else { 0 };
        let total_bytes = content_len.map(|len| len + base);

        let mut file = if resuming {
            fs::OpenOptions::new().append(true).open(part_path)?
        } else {
            fs::File::create(part_path)?
        };
        let mut downloaded = base;
        on_progress(DownloadProgress {
            file_name: spec.file_name.clone(),
            file_index,
            total_files,
            downloaded_bytes: downloaded,
            total_bytes,
        });

        let mut reader = response.into_reader();
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(|e| {
                PipelineError::Network(format!("读取 {} 下载流失败: {e}", spec.file_name))
            })?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            downloaded += n as u64;
            on_progress(DownloadProgress {
                file_name: spec.file_name.clone(),
                file_index,
                total_files,
                downloaded_bytes: downloaded,
                total_bytes,
            });
        }
        file.sync_all()?;
        drop(file);

        if let Some(expected) = &spec.expected_sha256 {
            let actual = sha256_file(part_path)?;
            if !actual.eq_ignore_ascii_case(expected) {
                let _ = fs::remove_file(part_path);
                return Err(PipelineError::OcrModelCorrupt(format!(
                    "{} 下载后哈希校验失败: 期望 {}, 实际 {}",
                    spec.file_name, expected, actual
                )));
            }
        }
        fs::rename(part_path, final_path)?;
        Ok(())
    }

    /// Spawn a background thread that downloads models and forwards progress
    /// events through a channel. Returns a receiver of progress events; the
    /// `JoinHandle` resolves to the download result.
    pub fn spawn_download<F>(
        &self,
        mut on_progress: F,
    ) -> (
        tokio::sync::mpsc::UnboundedReceiver<DownloadProgress>,
        tokio::task::JoinHandle<Result<()>>,
    )
    where
        F: FnMut(DownloadProgress) + Send + 'static,
    {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let mgr = self.clone();
        let handle = tokio::task::spawn_blocking(move || {
            mgr.download_all_with_progress(|p| {
                let _ = tx.send(p.clone());
                on_progress(p);
            })
        });
        (rx, handle)
    }
}

impl Default for ModelManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coni-model-test-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn specs_with_hash(data: &[u8]) -> Vec<ModelSpec> {
        vec![
            ModelSpec::new("det", "det.onnx", "https://example.invalid/det.onnx", Some(sha256_bytes(data))),
            ModelSpec::new("keys", "keys.txt", "https://example.invalid/keys.txt", Some(sha256_bytes(data))),
        ]
    }

    #[test]
    fn default_dir_matches_localappdata_layout() {
        let dir = default_model_dir();
        let s = dir.to_string_lossy().replace('\\', "/");
        assert!(s.ends_with("conimade/coni-pdf-to-epub-converter/models"), "{s}");
    }

    #[test]
    fn missing_models_are_detected() {
        let dir = temp_dir("missing");
        let mgr = ModelManager::with_specs(&dir, specs_with_hash(b"good-model-bytes"));
        assert_eq!(mgr.check_file(&mgr.specs()[0]).unwrap(), FileCheck::Missing);
        let status = mgr.status().unwrap();
        assert_eq!(status, ModelStatus::Missing(vec!["det.onnx".into(), "keys.txt".into()]));
        let err = mgr.verify_all().unwrap_err();
        assert!(matches!(err, PipelineError::OcrModelMissing(_)), "{err:?}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn corrupt_file_hash_is_rejected() {
        let dir = temp_dir("corrupt");
        let good = b"good-model-bytes";
        let mgr = ModelManager::with_specs(&dir, specs_with_hash(good));
        // Install valid file first, then corrupt one copy.
        mgr.install_bytes(&mgr.specs()[0], good).unwrap();
        assert!(matches!(mgr.check_file(&mgr.specs()[0]).unwrap(), FileCheck::Ok { .. }));
        fs::write(mgr.file_path("keys.txt"), b"corrupted-content").unwrap();

        assert!(matches!(
            mgr.check_file(&mgr.specs()[1]).unwrap(),
            FileCheck::InvalidHash { .. }
        ));
        let status = mgr.status().unwrap();
        assert_eq!(status, ModelStatus::Corrupt(vec!["keys.txt".into()]));
        let err = mgr.verify_all().unwrap_err();
        assert!(matches!(err, PipelineError::OcrModelCorrupt(_)), "{err:?}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn install_bytes_rejects_bad_hash_and_leaves_no_file() {
        let dir = temp_dir("install");
        let mgr = ModelManager::with_specs(&dir, specs_with_hash(b"expected"));
        let err = mgr
            .install_bytes(&mgr.specs()[0], b"tampered")
            .unwrap_err();
        assert!(matches!(err, PipelineError::OcrModelCorrupt(_)));
        assert!(!mgr.file_path("det.onnx").exists());
        // No temp file left behind on verification failure.
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn install_bytes_is_atomic_and_verifiable() {
        let dir = temp_dir("atomic");
        let good = b"expected-model-content";
        let mgr = ModelManager::with_specs(&dir, specs_with_hash(good));
        mgr.install_bytes(&mgr.specs()[0], good).unwrap();
        mgr.install_bytes(&mgr.specs()[1], good).unwrap();
        assert_eq!(mgr.status().unwrap(), ModelStatus::Ready);
        assert!(mgr.verify_all().is_ok());
        assert!(!dir.join("det.onnx.tmp").exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn default_model_urls_have_single_file_path_and_expected_names() {
        let specs = default_model_specs();
        let det = specs.iter().find(|s| s.name == "det").unwrap();
        assert_eq!(det.url.matches("FilePath=").count(), 1, "{}", det.url);
        assert!(det.url.ends_with("&FilePath=onnx/PP-OCRv4/det/ch_PP-OCRv4_det_mobile.onnx"), "{}", det.url);
        for spec in &specs {
            assert_eq!(spec.url.matches("FilePath=").count(), if spec.name == "keys" { 0 } else { 1 }, "{}", spec.url);
            assert!(!spec.url.contains("PP-OCRv4/PP-OCRv4"), "{}", spec.url);
        }
    }

    #[test]
    fn sha256_known_vector() {
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn spawn_download_reports_progress_through_channel() {
        // All files already present => download_all emits a progress event for
        // each existing file and completes successfully.
        let dir = temp_dir("spawn");
        let good = b"data";
        let mgr = ModelManager::with_specs(&dir, specs_with_hash(good));
        mgr.install_bytes(&mgr.specs()[0], good).unwrap();
        mgr.install_bytes(&mgr.specs()[1], good).unwrap();
        let counter = std::sync::Arc::new(AtomicUsize::new(0));
        let c2 = counter.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (mut rx, handle) = {
            let _guard = rt.enter();
            mgr.spawn_download(move |_p| {
                c2.fetch_add(1, Ordering::SeqCst);
            })
        };
        let mut events = 0usize;
        while rx.blocking_recv().is_some() {
            events += 1;
        }
        let result = rt.block_on(handle).unwrap();
        assert!(result.is_ok(), "{result:?}");
        assert_eq!(events, 2);
        assert_eq!(counter.load(Ordering::SeqCst), 2);
        fs::remove_dir_all(&dir).ok();
    }
}
