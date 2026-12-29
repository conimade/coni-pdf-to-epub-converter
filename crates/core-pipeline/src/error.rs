//! Unified error type for the conversion pipeline.

use thiserror::Error;

/// Errors that can occur anywhere in the PDF → EPUB pipeline.
#[derive(Debug, Error)]
pub enum PipelineError {
    /// `pdfium.dll` could not be located or loaded.
    #[error("无法加载 pdfium 动态库: {0}")]
    PdfiumLoad(String),

    /// The input PDF is password protected / encrypted.
    #[error("PDF 文件已加密，暂不支持解密转换: {0}")]
    EncryptedPdf(String),

    /// The input file is missing or unreadable.
    #[error("无法读取 PDF 文件: {0}")]
    PdfOpen(String),

    /// The input PDF is corrupt or structurally invalid.
    #[error("PDF 文件已损坏或格式无效: {0}")]
    CorruptPdf(String),

    /// A requested page index is out of range.
    #[error("页码越界: 请求第 {requested} 页，但文档共 {total} 页")]
    PageOutOfRange { requested: usize, total: usize },

    /// OCR model files are missing; the caller should trigger download.
    #[error("OCR 模型文件缺失: {0}")]
    OcrModelMissing(String),

    /// An OCR model failed integrity verification.
    #[error("OCR 模型校验失败: {0}")]
    OcrModelCorrupt(String),

    /// OCR inference failed for a page.
    #[error("OCR 识别失败: {0}")]
    OcrFailed(String),

    /// Filesystem / IO error.
    #[error("IO 异常: {0}")]
    Io(#[from] std::io::Error),

    /// EPUB packaging error.
    #[error("EPUB 打包失败: {0}")]
    Epub(String),

    /// XML serialization error.
    #[error("XML 处理失败: {0}")]
    Xml(String),

    /// Network download error.
    #[error("网络下载失败: {0}")]
    Network(String),

    /// JSON serialization error.
    #[error("序列化失败: {0}")]
    Serialization(String),

    /// The task was cancelled by the user.
    #[error("任务已取消")]
    Cancelled,
}

/// Convenience alias used across the crate.
pub type Result<T> = std::result::Result<T, PipelineError>;
