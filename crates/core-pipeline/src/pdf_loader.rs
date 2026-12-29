//! Safe `pdfium-render` loader wrapper.
//!
//! Responsibilities:
//! * Locate and dynamically load `pdfium.dll` from well-known locations.
//! * Open PDF files read-only, mapping low-level errors to [`PipelineError`].
//! * Extract built-in outline bookmarks.
//! * Render single-page thumbnails to PNG bytes and full pages to RGBA.

use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use image::{ImageFormat, RgbaImage};
use pdfium_render::prelude::*;

use crate::error::{PipelineError, Result};

/// A single node of the PDF built-in outline tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineItem {
    pub title: String,
    /// 0-based page index the bookmark points to.
    pub page_index: Option<usize>,
    pub children: Vec<OutlineItem>,
}

/// Global Pdfium instance. Pdfium's library bindings can only be initialized
/// once per process, so all loaders share this instance.
static GLOBAL_PDFIUM: OnceLock<std::result::Result<Pdfium, String>> = OnceLock::new();

/// Safe wrapper around a dynamically loaded Pdfium library.
pub struct PdfiumLoader {
    pdfium: &'static Pdfium,
}

/// The platform library file name (`pdfium.dll` on Windows).
pub fn platform_library_name() -> String {
    Pdfium::pdfium_platform_library_name().to_string_lossy().into_owned()
}

/// Default candidate search paths for `pdfium.dll`.
///
/// Priority: explicit env var → executable directory → `assets/` next to
/// executable → `assets/` in working directory → working directory → dev
/// workspace root (`../../assets` from `target/debug`).
pub fn default_library_candidates() -> Vec<PathBuf> {
    let file = platform_library_name();
    let mut candidates = Vec::new();

    if let Ok(explicit) = std::env::var("CONI_PDFIUM_DLL") {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit));
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join(&file));
            // Walk up from the executable directory: covers Cargo's
            // target/<profile>/build/<pkg>/<hash>/out test executables as
            // well as installed layouts (`<app>/assets/pdfium.dll`).
            let mut cursor = Some(dir);
            for _ in 0..8 {
                let Some(d) = cursor else { break };
                candidates.push(d.join("assets").join(&file));
                cursor = d.parent();
            }
        }
    }

    // Development fallback: the workspace `assets/` directory next to the
    // crate source (crates/core-pipeline -> ../../assets).
    let manifest_assets = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("assets")
        .join(&file);
    candidates.push(manifest_assets);

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("assets").join(&file));
        candidates.push(cwd.join(&file));
    }

    // De-duplicate while preserving priority order.
    let mut seen = std::collections::HashSet::new();
    candidates.retain(|p| seen.insert(p.clone()));
    candidates
}

/// Resolve the first existing library file among `candidates`.
pub fn resolve_library_in(candidates: &[PathBuf]) -> Result<PathBuf> {
    for p in candidates {
        if p.is_file() {
            return Ok(p.clone());
        }
    }
    let searched = candidates
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("; ");
    Err(PipelineError::PdfiumLoad(format!(
        "未找到 {}，请将其放置到程序同级目录或 assets/ 目录。已搜索路径: [{}]",
        platform_library_name(),
        searched
    )))
}

/// Locate `pdfium.dll` using the default search paths.
pub fn locate_library() -> Result<PathBuf> {
    resolve_library_in(&default_library_candidates())
}

/// Map a pdfium-render error into our unified error type.
fn map_pdfium_error(err: PdfiumError, context_path: Option<&Path>) -> PipelineError {
    let suffix = context_path
        .map(|p| format!(" ({})", p.display()))
        .unwrap_or_default();
    match err {
        PdfiumError::PdfiumLibraryInternalError(inner) => match inner {
            PdfiumInternalError::PasswordError | PdfiumInternalError::SecurityError => {
                PipelineError::EncryptedPdf(format!("{inner:?}{suffix}"))
            }
            PdfiumInternalError::FormatError
            | PdfiumInternalError::FileError
            | PdfiumInternalError::PageError => {
                PipelineError::CorruptPdf(format!("{inner:?}{suffix}"))
            }
            PdfiumInternalError::Unknown => PipelineError::CorruptPdf(format!("未知错误{suffix}")),
        },
        PdfiumError::IoError(e) => PipelineError::PdfOpen(format!("{e}{suffix}")),
        other => PipelineError::PdfOpen(format!("{other}{suffix}")),
    }
}

fn init_global_pdfium() -> Result<&'static Pdfium> {
    let cell = GLOBAL_PDFIUM.get_or_init(|| {
        let path = locate_library().map_err(|e| e.to_string())?;
        let bindings = Pdfium::bind_to_library(&path).map_err(|e| {
            format!(
                "无法加载 {}: {e}。请确认其为 Windows x64 版本的 pdfium 动态库。",
                path.display()
            )
        })?;
        Ok(Pdfium::new(bindings))
    });
    match cell {
        Ok(p) => Ok(p),
        Err(msg) => Err(PipelineError::PdfiumLoad(msg.clone())),
    }
}

impl PdfiumLoader {
    /// Initialize (or reuse) the global Pdfium instance.
    ///
    /// Returns a clear Chinese error instead of panicking when the DLL is
    /// missing or incompatible.
    pub fn new() -> Result<Self> {
        let pdfium = init_global_pdfium()?;
        Ok(Self { pdfium })
    }

    /// Access the underlying Pdfium instance.
    pub fn pdfium(&self) -> &'static Pdfium {
        self.pdfium
    }

    /// Open a PDF file read-only. Never modifies the source file.
    pub fn open<'a>(&'a self, path: &Path) -> Result<PdfDocument<'a>> {
        let meta = std::fs::metadata(path).map_err(|e| {
            PipelineError::PdfOpen(format!("文件不存在或无法访问 {}: {e}", path.display()))
        })?;
        if !meta.is_file() {
            return Err(PipelineError::PdfOpen(format!(
                "路径不是文件: {}",
                path.display()
            )));
        }
        // Quick header sanity check to distinguish corrupt files cleanly.
        {
            use std::io::Read;
            let mut file = std::fs::File::open(path).map_err(|e| {
                PipelineError::PdfOpen(format!("无法打开 {}: {e}", path.display()))
            })?;
            let mut header = [0u8; 5];
            let n = file.read(&mut header).unwrap_or(0);
            if n < 5 || &header[..5] != b"%PDF-" {
                // Still let pdfium try (some PDFs have leading whitespace),
                // but only when the file is non-empty.
                if meta.len() == 0 {
                    return Err(PipelineError::CorruptPdf(format!(
                        "空文件: {}",
                        path.display()
                    )));
                }
            }
        }

        let doc = self
            .pdfium
            .load_pdf_from_file(path, None)
            .map_err(|e| map_pdfium_error(e, Some(path)))?;
        Ok(doc)
    }

    /// Convenience: number of pages in the opened document.
    pub fn page_count(doc: &PdfDocument) -> usize {
        doc.pages().len() as usize
    }

    /// Get a single page by 0-based index.
    pub fn page<'a>(&self, doc: &PdfDocument<'a>, index: usize) -> Result<PdfPage<'a>> {
        let total = Self::page_count(doc);
        if index >= total {
            return Err(PipelineError::PageOutOfRange {
                requested: index,
                total,
            });
        }
        doc.pages()
            .get(index as i32)
            .map_err(|e| map_pdfium_error(e, None))
    }
}

fn walk_bookmark(bm: &PdfBookmark) -> OutlineItem {
    let title = bm.title().unwrap_or_default();
    let page_index = bm
        .destination()
        .and_then(|d| d.page_index().ok())
        .map(|i| i.max(0) as usize);
    let children = bm
        .iter_direct_children()
        .map(|child| walk_bookmark(&child))
        .collect();
    OutlineItem {
        title,
        page_index,
        children,
    }
}

/// Extract the built-in PDF outline tree (empty if the PDF has no bookmarks).
pub fn extract_outlines(doc: &PdfDocument) -> Vec<OutlineItem> {
    let mut out = Vec::new();
    if let Some(root) = doc.bookmarks().root() {
        for bm in root.iter_siblings() {
            out.push(walk_bookmark(&bm));
        }
    }
    out
}

/// Flatten outline items depth-first into `(title, level, page_index)` tuples.
pub fn flatten_outlines(items: &[OutlineItem], level: u8, out: &mut Vec<(String, u8, Option<usize>)>) {
    for item in items {
        out.push((item.title.clone(), level, item.page_index));
        flatten_outlines(&item.children, level.saturating_add(1), out);
    }
}

/// Render a single page into RGBA bytes at the given DPI (72 DPI = 1:1 points).
///
/// Returns `(width, height, rgba_bytes)`.
pub fn render_page_rgba(page: &PdfPage, dpi: u32) -> Result<(u32, u32, Vec<u8>)> {
    let scale = (dpi.max(36) as f32) / 72.0;
    let config = PdfRenderConfig::new().scale_page_by_factor(scale);
    let bitmap = page
        .render_with_config(&config)
        .map_err(|e| map_pdfium_error(e, None))?;
    let w = bitmap.width();
    let h = bitmap.height();
    if w <= 0 || h <= 0 {
        return Err(PipelineError::PdfOpen(format!(
            "页面渲染结果尺寸无效: {w}x{h}"
        )));
    }
    let rgba = bitmap.as_rgba_bytes();
    let expected = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .unwrap_or(0);
    if rgba.len() != expected {
        return Err(PipelineError::PdfOpen(format!(
            "位图缓冲区尺寸不匹配: 期望 {expected} 字节，实际 {} 字节",
            rgba.len()
        )));
    }
    Ok((w as u32, h as u32, rgba))
}

/// Render a single page into an RGBA [`RgbaImage`].
pub fn render_page_image(page: &PdfPage, dpi: u32) -> Result<RgbaImage> {
    let (w, h, rgba) = render_page_rgba(page, dpi)?;
    RgbaImage::from_raw(w, h, rgba)
        .ok_or_else(|| PipelineError::PdfOpen("无法构造 RGBA 图像".into()))
}

/// Render a page thumbnail PNG bounded by `max_size` pixels on both axes.
pub fn render_thumbnail_png(page: &PdfPage, max_size: i32) -> Result<Vec<u8>> {
    let config = PdfRenderConfig::new().thumbnail(max_size.max(16));
    let bitmap = page
        .render_with_config(&config)
        .map_err(|e| map_pdfium_error(e, None))?;
    let w = bitmap.width();
    let h = bitmap.height();
    if w <= 0 || h <= 0 {
        return Err(PipelineError::PdfOpen(format!(
            "缩略图渲染结果尺寸无效: {w}x{h}"
        )));
    }
    let rgba = bitmap.as_rgba_bytes();
    let img = RgbaImage::from_raw(w as u32, h as u32, rgba)
        .ok_or_else(|| PipelineError::PdfOpen("缩略图缓冲区尺寸不匹配".into()))?;
    let mut cursor = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(img)
        .write_to(&mut cursor, ImageFormat::Png)
        .map_err(|e| PipelineError::Epub(format!("PNG 编码失败: {e}")))?;
    Ok(cursor.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coni-pdf-test-{}-{}-{}",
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

    #[test]
    fn missing_dll_path_returns_clear_error() {
        let dir = temp_dir("nodll");
        let err = resolve_library_in(&[dir.join("pdfium.dll")]).unwrap_err();
        assert!(matches!(err, PipelineError::PdfiumLoad(_)));
        assert!(err.to_string().contains("pdfium"));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn open_nonexistent_file_is_error_not_panic() {
        let dir = temp_dir("missingpdf");
        let missing = dir.join("does-not-exist.pdf");
        match PdfiumLoader::new() {
            Ok(loader) => {
                let err = loader.open(&missing).unwrap_err();
                assert!(matches!(err, PipelineError::PdfOpen(_)), "{err:?}");
            }
            Err(PipelineError::PdfiumLoad(_)) => {
                // DLL missing in this environment: graceful error is acceptable.
            }
            Err(other) => panic!("unexpected error: {other:?}"),
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn open_corrupt_file_returns_error_not_panic() {
        let dir = temp_dir("corruptpdf");
        let bad = dir.join("broken.pdf");
        fs::write(&bad, b"this is definitely not a pdf file").unwrap();
        match PdfiumLoader::new() {
            Ok(loader) => {
                let err = loader.open(&bad).unwrap_err();
                assert!(
                    matches!(err, PipelineError::CorruptPdf(_) | PipelineError::PdfOpen(_)),
                    "{err:?}"
                );
            }
            Err(PipelineError::PdfiumLoad(_)) => {}
            Err(other) => panic!("unexpected error: {other:?}"),
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn open_empty_file_is_corrupt_error() {
        let dir = temp_dir("emptypdf");
        let empty = dir.join("empty.pdf");
        fs::write(&empty, b"").unwrap();
        match PdfiumLoader::new() {
            Ok(loader) => {
                let err = loader.open(&empty).unwrap_err();
                assert!(matches!(err, PipelineError::CorruptPdf(_)), "{err:?}");
            }
            Err(PipelineError::PdfiumLoad(_)) => {}
            Err(other) => panic!("unexpected error: {other:?}"),
        }
        fs::remove_dir_all(&dir).ok();
    }
}
