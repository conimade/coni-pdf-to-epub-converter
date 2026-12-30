//! EPUB 3.0 packager.
//!
//! Produces a standards-compliant EPUB 3 archive from a [`BookDocument`]:
//! * `mimetype` is the first ZIP entry and is stored uncompressed;
//! * `META-INF/container.xml` points at `OEBPS/content.opf`;
//! * package metadata, manifest and spine live in `content.opf`;
//! * `OEBPS/nav.xhtml` and `OEBPS/toc.ncx` provide navigation;
//! * one XHTML document per chapter, plus a shared CSS stylesheet and images.
//!
//! Files are written atomically (`target.tmp` → fsync → rename). If the target
//! already exists, ` (1)`, ` (2)`, … is appended to the file stem.

use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::error::{PipelineError, Result};
use crate::model::{BookDocument, Chapter, ContentBlock, ImageAsset};

/// The fixed EPUB mimetype string.
pub const EPUB_MIMETYPE: &str = "application/epub+zip";

/// Default stylesheet bundled into every generated EPUB.
pub const DEFAULT_CSS: &str = include_str!("../../../assets/default.css");

/// An image asset with its resolved internal path.
#[derive(Debug, Clone)]
struct AssetSlot {
    id: String,
    href: String,
    media_type: String,
    data: Vec<u8>,
}

/// Holds the stylesheet used for generated chapter documents.
#[derive(Debug, Clone)]
pub struct EpubWriter {
    css: String,
}

impl Default for EpubWriter {
    fn default() -> Self {
        Self::new()
    }
}

impl EpubWriter {
    /// Create a writer using the bundled [`DEFAULT_CSS`].
    pub fn new() -> Self {
        Self {
            css: DEFAULT_CSS.to_string(),
        }
    }

    /// Create a writer with custom CSS.
    pub fn with_css(css: impl Into<String>) -> Self {
        Self { css: css.into() }
    }

    /// Render the document to an in-memory EPUB byte buffer.
    pub fn write_to_bytes(&self, doc: &BookDocument) -> Result<Vec<u8>> {
        let chapters: Vec<Chapter> = if doc.chapters.is_empty() {
            vec![Chapter {
                title: doc.metadata.title.clone(),
                level: 1,
                blocks: Vec::new(),
            }]
        } else {
            doc.chapters.clone()
        };

        let language = if doc.metadata.language.trim().is_empty() {
            "zh-CN".to_string()
        } else {
            doc.metadata.language.trim().to_string()
        };
        let title = if doc.metadata.title.trim().is_empty() {
            "未命名书籍".to_string()
        } else {
            doc.metadata.title.trim().to_string()
        };
        let identifier = if doc.metadata.identifier.trim().is_empty() {
            derive_identifier(&title, &chapters)
        } else {
            doc.metadata.identifier.trim().to_string()
        };
        let modified = current_utc_timestamp();

        let assets = build_asset_slots(&doc.assets);

        // ---- Chapter documents ----
        let mut chapter_docs: Vec<(String, String)> = Vec::with_capacity(chapters.len());
        for (idx, chapter) in chapters.iter().enumerate() {
            let file_name = format!("chapter-{:04}.xhtml", idx + 1);
            let xhtml = render_chapter_xhtml(chapter, idx == 0, &language, &assets, &chapters);
            chapter_docs.push((file_name, xhtml));
        }

        // ---- Navigation ----
        let nav_xhtml = render_nav_xhtml(&chapters, &language, &title);
        let ncx = render_ncx(&chapters, &identifier, &title);

        // ---- OPF package ----
        let opf = render_opf(doc, &title, &language, &identifier, &modified, &chapters, &assets);

        let container = r#"<?xml version="1.0" encoding="utf-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        let stored = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let deflated = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        let zip_err = |e: zip::result::ZipError| PipelineError::Epub(e.to_string());
        let write_entry = |zip: &mut ZipWriter<Cursor<Vec<u8>>>,
                           name: &str,
                           data: &[u8],
                           options: SimpleFileOptions|
         -> Result<()> {
            zip.start_file(name, options).map_err(zip_err)?;
            zip.write_all(data)?;
            Ok(())
        };

        // 1. mimetype MUST be first and uncompressed.
        write_entry(&mut zip, "mimetype", EPUB_MIMETYPE.as_bytes(), stored)?;
        // 2. container
        write_entry(
            &mut zip,
            "META-INF/container.xml",
            container.as_bytes(),
            deflated,
        )?;
        // 3. package document
        write_entry(&mut zip, "OEBPS/content.opf", opf.as_bytes(), deflated)?;
        // 4. navigation
        write_entry(&mut zip, "OEBPS/nav.xhtml", nav_xhtml.as_bytes(), deflated)?;
        write_entry(&mut zip, "OEBPS/toc.ncx", ncx.as_bytes(), deflated)?;
        // 5. stylesheet
        write_entry(&mut zip, "OEBPS/styles/style.css", self.css.as_bytes(), deflated)?;
        // 6. chapters
        for (file_name, xhtml) in &chapter_docs {
            write_entry(
                &mut zip,
                &format!("OEBPS/text/{file_name}"),
                xhtml.as_bytes(),
                deflated,
            )?;
        }
        // 7. images
        for asset in &assets {
            write_entry(
                &mut zip,
                &format!("OEBPS/{}", asset.href),
                &asset.data,
                deflated,
            )?;
        }

        let cursor = zip.finish().map_err(zip_err)?;
        Ok(cursor.into_inner())
    }

    /// Write an EPUB atomically to `target_path`.
    ///
    /// When `target_path` already exists, a numeric suffix ` (1)`, ` (2)`, …
    /// is inserted before the extension and the actual path written is
    /// returned.
    pub fn write_to_path(&self, doc: &BookDocument, target_path: &Path) -> Result<PathBuf> {
        let bytes = self.write_to_bytes(doc)?;
        write_bytes_atomically(&bytes, target_path)
    }
}

/// Write `bytes` atomically to a unique path derived from `target_path`.
pub fn write_bytes_atomically(bytes: &[u8], target_path: &Path) -> Result<PathBuf> {
    let final_path = unique_output_path(target_path);
    if let Some(parent) = final_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file_name = final_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output.epub".to_string());
    let tmp_name = format!(
        ".{}.{}.{}.tmp",
        file_name,
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp_path = final_path.with_file_name(tmp_name);

    let write_result = (|| -> Result<()> {
        let mut file = fs::File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, &final_path)?;
        Ok(())
    })();

    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(final_path)
}

/// Return `path` if free, otherwise `stem (1).ext`, `stem (2).ext`, …
pub fn unique_output_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output".to_string());
    let ext = path.extension().map(|e| e.to_string_lossy().into_owned());
    for n in 1u32.. {
        let name = match &ext {
            Some(ext) if !ext.is_empty() => format!("{stem} ({n}).{ext}"),
            _ => format!("{stem} ({n})"),
        };
        let candidate = parent.join(name);
        if !candidate.exists() {
            return candidate;
        }
    }
    unreachable!("unbounded numeric suffix search")
}

fn build_asset_slots(assets: &[ImageAsset]) -> Vec<AssetSlot> {
    let mut used = HashSet::new();
    let mut out = Vec::with_capacity(assets.len());
    for (i, asset) in assets.iter().enumerate() {
        let href = unique_asset_href(i, asset, &mut used);
        let media_type = asset_media_type(asset, &href);
        out.push(AssetSlot {
            id: asset.id.clone(),
            href,
            media_type,
            data: asset.data.clone(),
        });
    }
    out
}

fn unique_asset_href(index: usize, asset: &ImageAsset, used: &mut HashSet<String>) -> String {
    let original = asset.file_name.trim();
    let base = if original.is_empty() {
        format!(
            "image-{:04}.{}",
            index + 1,
            extension_for_media(&asset.media_type)
        )
    } else {
        original.to_string()
    };
    // Take only the final path component and strip characters unsafe in ZIP.
    let base = base
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("image")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect::<String>();
    let base = if base.is_empty() || base == "." || base == ".." {
        format!("image-{:04}.png", index + 1)
    } else {
        base
    };
    let mut href = format!("images/{:04}-{}", index + 1, base);
    let mut counter = 1;
    while !used.insert(href.clone()) {
        href = format!("images/{:04}-{}-{}", index + 1, counter, base);
        counter += 1;
    }
    href
}

fn extension_for_media(media_type: &str) -> &'static str {
    match media_type.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/svg+xml" => "svg",
        "image/webp" => "webp",
        _ => "png",
    }
}

fn asset_media_type(asset: &ImageAsset, href: &str) -> String {
    let declared = asset.media_type.trim().to_ascii_lowercase();
    if !declared.is_empty() {
        return if declared == "image/jpg" {
            "image/jpeg".to_string()
        } else {
            declared
        };
    }
    let ext = Path::new(href)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        _ => "image/png",
    }
    .to_string()
}

/// Escape text for XML text nodes and attribute values, dropping control
/// characters that are illegal in XML 1.0.
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' => out.push('\t'),
            '\n' => out.push('\n'),
            '\r' => out.push('\r'),
            c if (c as u32) < 0x20 => {}
            c if (c as u32) == 0xFFFE || (c as u32) == 0xFFFF => {}
            c => out.push(c),
        }
    }
    out
}

fn derive_identifier(title: &str, chapters: &[Chapter]) -> String {
    use sha2::Digest as _;
    let mut hasher = sha2::Sha256::new();
    hasher.update(title.as_bytes());
    for chapter in chapters {
        hasher.update(chapter.title.as_bytes());
        for block in &chapter.blocks {
            match block {
                ContentBlock::Heading { text, .. } => hasher.update(text.as_bytes()),
                ContentBlock::Paragraph { text, .. }
                | ContentBlock::PlainParagraph { text }
                | ContentBlock::MarginNote { text } => hasher.update(text.as_bytes()),
                ContentBlock::List { items, .. } => {
                    for item in items {
                        hasher.update(item.as_bytes());
                    }
                }
                ContentBlock::Table { headers, rows } => {
                    for h in headers {
                        hasher.update(h.as_bytes());
                    }
                    for row in rows {
                        for cell in row {
                            hasher.update(cell.as_bytes());
                        }
                    }
                }
                ContentBlock::Callout { title, paragraphs } => {
                    if let Some(t) = title {
                        hasher.update(t.as_bytes());
                    }
                    for p in paragraphs {
                        hasher.update(p.as_bytes());
                    }
                }
                ContentBlock::TocEntry {
                    title, page_label, ..
                } => {
                    hasher.update(title.as_bytes());
                    hasher.update(page_label.as_bytes());
                }
                ContentBlock::FootnoteSection { notes } => {
                    for n in notes {
                        hasher.update(n.id.as_bytes());
                        hasher.update(n.marker.as_bytes());
                        hasher.update(n.text.as_bytes());
                    }
                }
                ContentBlock::CodeBlock { code } => hasher.update(code.as_bytes()),
                ContentBlock::Image { asset_id, .. } => hasher.update(asset_id.as_bytes()),
                ContentBlock::PageImage { asset_id } => hasher.update(asset_id.as_bytes()),
                ContentBlock::OcrFallbackPage {
                    asset_id,
                    hidden_text,
                } => {
                    hasher.update(asset_id.as_bytes());
                    hasher.update(hidden_text.as_bytes());
                }
            }
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(32);
    for b in digest.iter().take(16) {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{:02x}", b);
    }
    format!(
        "urn:uuid:{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// Normalize a TOC entry or chapter title for link matching: strip leader
/// runs, leading chapter/section numbers and tabs/spaces, fold case.
fn normalize_toc_match_title(text: &str) -> String {
    let cleaned = strip_toc_leaders(text);
    let mut kept: Vec<&str> = Vec::new();
    let mut skipping = true;
    for token in cleaned.split_whitespace() {
        if skipping {
            let lower = token.to_ascii_lowercase();
            let trimmed = token.trim_matches(|c: char| matches!(c, '.' | ':' | '、' | '。'));
            let is_digits = !trimmed.is_empty()
                && trimmed
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == '.')
                && trimmed.chars().any(|c| c.is_ascii_digit());
            let is_roman = !trimmed.is_empty()
                && trimmed.len() <= 5
                && trimmed
                    .chars()
                    .all(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C'));
            let is_word_prefix = matches!(lower.as_str(), "chapter" | "part" | "section");
            let is_cn_prefix = token.starts_with('第')
                && token.chars().any(|c| c.is_ascii_digit())
                && token.chars().all(|c| {
                    c == '第' || c == '章' || c == '节' || c.is_ascii_digit()
                });
            if is_digits || is_roman || is_word_prefix || is_cn_prefix || trimmed.is_empty() {
                continue;
            }
            skipping = false;
        }
        kept.push(token);
    }
    kept.join(" ").to_lowercase()
}

fn chapter_link_targets(chapters: &[Chapter]) -> Vec<(String, String)> {
    let mut targets: Vec<(String, String)> = Vec::new();
    for (idx, chapter) in chapters.iter().enumerate() {
        let href = format!("chapter-{:04}.xhtml", idx + 1);
        let mut add = |title: &str| {
            let norm = normalize_toc_match_title(title);
            if !norm.is_empty() && !targets.iter().any(|(t, h)| *t == norm && *h == href) {
                targets.push((norm, href.clone()));
            }
        };
        add(&chapter.title);
        for block in &chapter.blocks {
            if let ContentBlock::Heading { text, .. } = block {
                add(text);
            }
        }
    }
    targets
}

fn resolve_toc_link(title: &str, targets: &[(String, String)]) -> Option<String> {
    let norm = normalize_toc_match_title(title);
    if norm.is_empty() {
        return None;
    }
    if let Some((_, href)) = targets.iter().find(|(t, _)| *t == norm) {
        return Some(href.clone());
    }
    let mut best: Option<(usize, &str)> = None;
    for (target, href) in targets {
        let shorter_len = norm.chars().count().min(target.chars().count());
        if shorter_len < 2 {
            continue;
        }
        if target.starts_with(&norm) || norm.starts_with(target.as_str()) {
            let common = norm
                .chars()
                .zip(target.chars())
                .take_while(|(a, b)| a == b)
                .count();
            if best.is_none_or(|(n, _)| common > n) {
                best = Some((common, href));
            }
        }
    }
    best.map(|(_, href)| href.to_string())
}

fn render_chapter_xhtml(
    chapter: &Chapter,
    is_first: bool,
    language: &str,
    assets: &[AssetSlot],
    chapters: &[Chapter],
) -> String {
    let lang = escape_xml(language);
    let chapter_title = if chapter.title.trim().is_empty() {
        if is_first {
            "正文".to_string()
        } else {
            "未命名章节".to_string()
        }
    } else {
        chapter.title.trim().to_string()
    };

    let link_targets = if chapter
        .blocks
        .iter()
        .any(|b| matches!(b, ContentBlock::TocEntry { .. }))
    {
        chapter_link_targets(chapters)
    } else {
        Vec::new()
    };
    let mut body = String::new();
    let mut skipped_duplicate_heading = false;
    // A chapter made up solely of full-page images (cover / title page /
    // illustration) is rendered without a visible chapter title heading.
    let image_only = !chapter.blocks.is_empty()
        && chapter
            .blocks
            .iter()
            .all(|b| matches!(b, ContentBlock::PageImage { .. }));
    for (i, block) in chapter.blocks.iter().enumerate() {
        match block {
            ContentBlock::PageImage { asset_id } => {
                let Some(asset) = assets.iter().find(|a| &a.id == asset_id) else {
                    continue;
                };
                let src = format!("../{}", asset.href);
                body.push_str("<div class=\"page-image\">\n");
                body.push_str(&format!(
                    "<img src=\"{}\" alt=\"页面图片\"/>\n",
                    escape_xml(&src)
                ));
                body.push_str("</div>\n");
            }
            ContentBlock::Heading { level, text } => {
                // The chapter's leading heading duplicates the chapter title
                // rendered immediately below; avoid showing it twice.
                if i == 0
                    && !skipped_duplicate_heading
                    && text.trim() == chapter_title
                    && (*level).clamp(1, 6) == chapter.level.clamp(1, 6)
                {
                    skipped_duplicate_heading = true;
                    continue;
                }
                let lvl = (*level).clamp(1, 6);
                body.push_str(&format!("<h{lvl}>{}</h{lvl}>\n", escape_xml(text.trim())));
            }
            ContentBlock::Paragraph { text, indent: _ } => {
                body.push_str(&format!(
                    "<p class=\"prose\">{}</p>\n",
                    escape_xml(text.trim())
                ));
            }
            ContentBlock::PlainParagraph { text } => {
                body.push_str(&format!(
                    "<p class=\"plain\">{}</p>\n",
                    escape_xml(text.trim())
                ));
            }
            ContentBlock::List { ordered, items } => {
                let tag = if *ordered { "ol" } else { "ul" };
                body.push_str(&format!("<{tag}>\n"));
                for item in items {
                    body.push_str(&format!("<li>{}</li>\n", escape_xml(item.trim())));
                }
                body.push_str(&format!("</{tag}>\n"));
            }
            ContentBlock::Table { headers, rows } => {
                body.push_str("<table>\n");
                if !headers.is_empty() {
                    body.push_str("<thead>\n<tr>\n");
                    for h in headers {
                        body.push_str(&format!("<th>{}</th>\n", escape_xml(h.trim())));
                    }
                    body.push_str("</tr>\n</thead>\n");
                }
                if !rows.is_empty() {
                    body.push_str("<tbody>\n");
                    for row in rows {
                        body.push_str("<tr>\n");
                        for cell in row {
                            body.push_str(&format!("<td>{}</td>\n", escape_xml(cell.trim())));
                        }
                        body.push_str("</tr>\n");
                    }
                    body.push_str("</tbody>\n");
                }
                body.push_str("</table>\n");
            }
            ContentBlock::Callout { title, paragraphs } => {
                body.push_str("<blockquote class=\"callout\">\n");
                if let Some(t) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    body.push_str(&format!(
                        "<p class=\"callout-title\"><strong>{}</strong></p>\n",
                        escape_xml(t)
                    ));
                }
                for p in paragraphs {
                    body.push_str(&format!("<p>{}</p>\n", escape_xml(p.trim())));
                }
                body.push_str("</blockquote>\n");
            }
            ContentBlock::MarginNote { text } => {
                body.push_str(&format!(
                    "<aside class=\"margin-note\"><p>{}</p></aside>\n",
                    escape_xml(text.trim())
                ));
            }
            ContentBlock::TocEntry {
                title,
                page_label,
                target_chapter,
            } => {
                let clean_title = strip_toc_leaders(title);
                let clean_label = strip_toc_leaders(page_label);
                let explicit_target = target_chapter
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let resolved_target = explicit_target
                    .or_else(|| resolve_toc_link(&clean_title, &link_targets));
                let title_html = if let Some(target) = resolved_target {
                    format!(
                        "<a href=\"{}\">{}</a>",
                        escape_xml(&target),
                        escape_xml(&clean_title)
                    )
                } else {
                    escape_xml(&clean_title)
                };
                body.push_str(&format!(
                    "<p class=\"toc-entry\"><span class=\"toc-title\">{}</span><span class=\"toc-page\">{}</span></p>\n",
                    title_html,
                    escape_xml(clean_label.trim())
                ));
            }
            ContentBlock::FootnoteSection { notes } => {
                if !notes.is_empty() {
                    // Visible superscript reference links (EPUB 3 popup
                    // footnote anchors) preceding the footnote list.
                    body.push_str("<p class=\"footnote-refs\">");
                    for note in notes {
                        let marker = if note.marker.trim().is_empty() {
                            "1"
                        } else {
                            note.marker.trim()
                        };
                        body.push_str(&format!(
                            "<a epub:type=\"noteref\" href=\"#{}\" class=\"footnote-ref\">{}</a> ",
                            escape_xml(note.id.trim()),
                            escape_xml(marker)
                        ));
                    }
                    body.push_str("</p>\n");
                    body.push_str("<section epub:type=\"footnotes\" class=\"footnotes\">\n");
                    for note in notes {
                        let marker = if note.marker.trim().is_empty() {
                            ""
                        } else {
                            note.marker.trim()
                        };
                        body.push_str(&format!(
                            "<aside epub:type=\"footnote\" id=\"{}\"><p>{}{}{}</p></aside>\n",
                            escape_xml(note.id.trim()),
                            if marker.is_empty() {
                                String::new()
                            } else {
                                format!("{}&nbsp;", escape_xml(marker))
                            },
                            escape_xml(note.text.trim()),
                            ""
                        ));
                    }
                    body.push_str("</section>\n");
                }
            }
            ContentBlock::CodeBlock { code } => {
                body.push_str("<pre><code>");
                body.push_str(&escape_xml(code));
                body.push_str("</code></pre>\n");
            }
            ContentBlock::Image { asset_id, caption } => {
                let Some(asset) = assets.iter().find(|a| &a.id == asset_id) else {
                    continue;
                };
                let src = format!("../{}", asset.href);
                let alt = caption
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("插图");
                body.push_str("<figure>\n");
                body.push_str(&format!(
                    "<img src=\"{}\" alt=\"{}\"/>\n",
                    escape_xml(&src),
                    escape_xml(alt)
                ));
                if let Some(cap) = caption.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    body.push_str(&format!("<figcaption>{}</figcaption>\n", escape_xml(cap)));
                }
                body.push_str("</figure>\n");
            }
            ContentBlock::OcrFallbackPage {
                asset_id,
                hidden_text,
            } => {
                let Some(asset) = assets.iter().find(|a| &a.id == asset_id) else {
                    continue;
                };
                let src = format!("../{}", asset.href);
                body.push_str("<div class=\"ocr-fallback-page\">\n");
                body.push_str(&format!(
                    "<img src=\"{}\" alt=\"扫描页\"/>\n",
                    escape_xml(&src)
                ));
                body.push_str(&format!(
                    "<div class=\"ocr-hidden-text\">{}</div>\n",
                    escape_xml(hidden_text)
                ));
                body.push_str("</div>\n");
            }
        }
    }

    let body_tag = if image_only {
        "<body class=\"page-image-body\">"
    } else {
        "<body>"
    };
    let heading = if image_only {
        String::new()
    } else {
        format!(
            "<h{hl} class=\"chapter-title\">{title}</h{hl}>\n",
            hl = chapter.level.clamp(1, 6),
            title = escape_xml(&chapter_title),
        )
    };
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
<head>
<meta charset="utf-8"/>
<title>{title}</title>
<link rel="stylesheet" type="text/css" href="../styles/style.css"/>
</head>
{body_tag}
<section class="chapter" epub:type="chapter">
{heading}{body}</section>
</body>
</html>
"#,
        lang = lang,
        title = escape_xml(&chapter_title),
        body_tag = body_tag,
        heading = heading,
        body = body,
    )
}

/// Remove TOC leader runs (`....`, `····`, `----`, 3+ chars) from a title or
/// page label while preserving the remaining text for two-column alignment.
fn strip_toc_leaders(text: &str) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < chars.len() {
        if matches!(chars[i], '.' | '·' | '-' | '…') {
            let start = i;
            let leader = chars[i];
            while i < chars.len()
                && (chars[i] == leader || matches!(chars[i], '·' | '.') && matches!(leader, '·' | '.'))
            {
                i += 1;
            }
            if i - start >= 3 {
                // Drop the leader run; keep a single separating space if the
                // following character is not whitespace.
                if !out.is_empty() && !out.ends_with(' ') {
                    // no-op: trailing whitespace is trimmed below
                }
                continue;
            }
            for c in &chars[start..i] {
                out.push(*c);
            }
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out.trim().to_string()
}

fn chapter_href(index: usize) -> String {
    format!("text/chapter-{:04}.xhtml", index + 1)
}

fn render_nav_ol(chapters: &[Chapter], idx: &mut usize, parent_level: u8, out: &mut String) {
    out.push_str("<ol>\n");
    while *idx < chapters.len() && chapters[*idx].level > parent_level {
        let i = *idx;
        let level = chapters[i].level.clamp(1, 6);
        let title = if chapters[i].title.trim().is_empty() {
            format!("第 {} 章", i + 1)
        } else {
            chapters[i].title.trim().to_string()
        };
        out.push_str(&format!(
            "<li><a href=\"{}\">{}</a>",
            chapter_href(i),
            escape_xml(&title)
        ));
        *idx += 1;
        if *idx < chapters.len() && chapters[*idx].level > level {
            out.push('\n');
            render_nav_ol(chapters, idx, level, out);
        }
        out.push_str("</li>\n");
    }
    out.push_str("</ol>\n");
}

fn render_nav_xhtml(chapters: &[Chapter], language: &str, book_title: &str) -> String {
    let mut list = String::new();
    let mut idx = 0usize;
    render_nav_ol(chapters, &mut idx, 0, &mut list);
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}" lang="{lang}">
<head>
<meta charset="utf-8"/>
<title>目录 - {book}</title>
<link rel="stylesheet" type="text/css" href="styles/style.css"/>
</head>
<body>
<nav epub:type="toc" id="toc">
<h1>目录</h1>
{list}</nav>
</body>
</html>
"#,
        lang = escape_xml(language),
        book = escape_xml(book_title),
        list = list,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_ncx_nav_points(
    chapters: &[Chapter],
    idx: &mut usize,
    parent_level: u8,
    play_order: &mut u32,
    indent: usize,
    out: &mut String,
) {
    while *idx < chapters.len() && chapters[*idx].level > parent_level {
        let i = *idx;
        let level = chapters[i].level.clamp(1, 6);
        let title = if chapters[i].title.trim().is_empty() {
            format!("第 {} 章", i + 1)
        } else {
            chapters[i].title.trim().to_string()
        };
        *play_order += 1;
        let pad = "  ".repeat(indent);
        out.push_str(&format!(
            "{pad}<navPoint id=\"navPoint-{n}\" playOrder=\"{n}\">\n",
            n = *play_order
        ));
        out.push_str(&format!(
            "{pad}  <navLabel><text>{}</text></navLabel>\n",
            escape_xml(&title)
        ));
        out.push_str(&format!(
            "{pad}  <content src=\"{}\"/>\n",
            chapter_href(i)
        ));
        *idx += 1;
        if *idx < chapters.len() && chapters[*idx].level > level {
            render_ncx_nav_points(chapters, idx, level, play_order, indent + 1, out);
        }
        out.push_str(&format!("{pad}</navPoint>\n"));
    }
}

fn render_ncx(chapters: &[Chapter], identifier: &str, book_title: &str) -> String {
    let depth = chapters
        .iter()
        .map(|c| c.level.clamp(1, 6))
        .max()
        .unwrap_or(1);
    let mut points = String::new();
    let mut idx = 0usize;
    let mut play_order = 0u32;
    render_ncx_nav_points(chapters, &mut idx, 0, &mut play_order, 1, &mut points);
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<ncx xmlns="http://www.daisy.org/z3986/2005/ncx/" version="2005-1">
  <head>
    <meta name="dtb:uid" content="{uid}"/>
    <meta name="dtb:depth" content="{depth}"/>
    <meta name="dtb:totalPageCount" content="0"/>
    <meta name="dtb:maxPageNumber" content="0"/>
  </head>
  <docTitle><text>{title}</text></docTitle>
  <navMap>
{points}  </navMap>
</ncx>
"#,
        uid = escape_xml(identifier),
        depth = depth,
        title = escape_xml(book_title),
        points = points,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_opf(
    doc: &BookDocument,
    title: &str,
    language: &str,
    identifier: &str,
    modified: &str,
    chapters: &[Chapter],
    assets: &[AssetSlot],
) -> String {
    let mut manifest = String::new();
    manifest.push_str("    <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n");
    manifest.push_str("    <item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>\n");
    manifest.push_str("    <item id=\"css\" href=\"styles/style.css\" media-type=\"text/css\"/>\n");
    for i in 0..chapters.len() {
        manifest.push_str(&format!(
            "    <item id=\"chapter-{:04}\" href=\"{}\" media-type=\"application/xhtml+xml\"/>\n",
            i + 1,
            chapter_href(i)
        ));
    }
    for (i, asset) in assets.iter().enumerate() {
        manifest.push_str(&format!(
            "    <item id=\"image-{:04}\" href=\"{}\" media-type=\"{}\"/>\n",
            i + 1,
            escape_xml(&asset.href),
            escape_xml(&asset.media_type)
        ));
    }

    let mut spine = String::new();
    for i in 0..chapters.len() {
        spine.push_str(&format!(
            "    <itemref idref=\"chapter-{:04}\"/>\n",
            i + 1
        ));
    }

    let author = doc.metadata.author.trim();
    let creator_line = if author.is_empty() {
        String::new()
    } else {
        format!("    <dc:creator>{}</dc:creator>\n", escape_xml(author))
    };

    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="book-id" xml:lang="{lang}">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:identifier id="book-id">{identifier}</dc:identifier>
    <dc:title>{title}</dc:title>
{creator}    <dc:language>{lang}</dc:language>
    <meta property="dcterms:modified">{modified}</meta>
  </metadata>
  <manifest>
{manifest}  </manifest>
  <spine toc="ncx">
{spine}  </spine>
</package>
"#,
        lang = escape_xml(language),
        identifier = escape_xml(identifier),
        title = escape_xml(title),
        creator = creator_line,
        modified = modified,
        manifest = manifest,
        spine = spine,
    )
}

fn current_utc_timestamp() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let second = rem % 60;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{minute:02}:{second:02}Z")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    fn sample_doc() -> BookDocument {
        BookDocument {
            metadata: crate::model::BookMetadata {
                title: "测试 & <书名>".into(),
                author: "作者甲".into(),
                language: "zh-CN".into(),
                identifier: String::new(),
            },
            chapters: vec![
                Chapter {
                    title: "第一章 开始".into(),
                    level: 1,
                    blocks: vec![
                        ContentBlock::Heading {
                            level: 1,
                            text: "第一章 开始".into(),
                        },
                        ContentBlock::Paragraph {
                            text: "这是第一段，包含特殊字符 <tag> & \"quote\"。".into(),
                            indent: true,
                        },
                        ContentBlock::Image {
                            asset_id: "img-1".into(),
                            caption: Some("示意图".into()),
                        },
                    ],
                },
                Chapter {
                    title: "1.1 子节".into(),
                    level: 2,
                    blocks: vec![
                        ContentBlock::Heading {
                            level: 2,
                            text: "1.1 子节".into(),
                        },
                        ContentBlock::Paragraph {
                            text: "子节正文。".into(),
                            indent: false,
                        },
                        ContentBlock::OcrFallbackPage {
                            asset_id: "scan-1".into(),
                            hidden_text: "隐藏的 OCR 文本".into(),
                        },
                    ],
                },
            ],
            assets: vec![
                ImageAsset {
                    id: "img-1".into(),
                    file_name: "figure 1.png".into(),
                    data: vec![0x89, b'P', b'N', b'G', 1, 2, 3],
                    media_type: "image/png".into(),
                },
                ImageAsset {
                    id: "scan-1".into(),
                    file_name: "scan.jpg".into(),
                    data: vec![0xFF, 0xD8, 0xFF, 0xE0],
                    media_type: "image/jpeg".into(),
                },
            ],
        }
    }

    fn read_zip(bytes: &[u8]) -> Vec<(String, CompressionMethod, Vec<u8>)> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
        let mut out = Vec::new();
        for i in 0..archive.len() {
            let mut file = archive.by_index(i).unwrap();
            let name = file.name().to_string();
            let method = file.compression();
            let mut data = Vec::new();
            file.read_to_end(&mut data).unwrap();
            out.push((name, method, data));
        }
        out
    }

    fn assert_xml_well_formed(name: &str, data: &[u8]) {
        let mut reader = quick_xml::Reader::from_reader(data);
        let mut buf = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(quick_xml::events::Event::Eof) => break,
                Ok(_) => {}
                Err(e) => panic!("{name} is not well-formed XML: {e}"),
            }
            buf.clear();
        }
    }

    #[test]
    fn mimetype_is_first_and_stored_uncompressed() {
        let writer = EpubWriter::new();
        let bytes = writer.write_to_bytes(&sample_doc()).unwrap();
        // Inspect raw local file header: first entry name must be "mimetype"
        // and compression method 0 (stored).
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        let method = u16::from_le_bytes([bytes[8], bytes[9]]);
        assert_eq!(method, 0, "mimetype must be stored (no compression)");
        let name_len = u16::from_le_bytes([bytes[26], bytes[27]]) as usize;
        let name = &bytes[30..30 + name_len];
        assert_eq!(name, b"mimetype");
        let comp_size = u32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]) as usize;
        let content = &bytes[30 + name_len..30 + name_len + comp_size];
        assert_eq!(content, EPUB_MIMETYPE.as_bytes());

        let entries = read_zip(&bytes);
        assert_eq!(entries[0].0, "mimetype");
        assert_eq!(entries[0].1, CompressionMethod::Stored);
        assert_eq!(entries[0].2, EPUB_MIMETYPE.as_bytes());
    }

    #[test]
    fn required_entries_and_xml_are_valid() {
        let bytes = EpubWriter::new().write_to_bytes(&sample_doc()).unwrap();
        let entries = read_zip(&bytes);
        let names: Vec<&str> = entries.iter().map(|(n, _, _)| n.as_str()).collect();
        for required in [
            "mimetype",
            "META-INF/container.xml",
            "OEBPS/content.opf",
            "OEBPS/nav.xhtml",
            "OEBPS/toc.ncx",
            "OEBPS/styles/style.css",
            "OEBPS/text/chapter-0001.xhtml",
            "OEBPS/text/chapter-0002.xhtml",
        ] {
            assert!(names.contains(&required), "missing {required} in {names:?}");
        }
        let find = |name: &str| -> &[u8] {
            &entries
                .iter()
                .find(|(n, _, _)| n == name)
                .unwrap_or_else(|| panic!("missing {name}"))
                .2
        };
        assert_xml_well_formed("container.xml", find("META-INF/container.xml"));
        assert_xml_well_formed("content.opf", find("OEBPS/content.opf"));
        assert_xml_well_formed("nav.xhtml", find("OEBPS/nav.xhtml"));
        assert_xml_well_formed("toc.ncx", find("OEBPS/toc.ncx"));
        assert_xml_well_formed("chapter-1", find("OEBPS/text/chapter-0001.xhtml"));
        assert_xml_well_formed("chapter-2", find("OEBPS/text/chapter-0002.xhtml"));

        let container = String::from_utf8(find("META-INF/container.xml").to_vec()).unwrap();
        assert!(container.contains("OEBPS/content.opf"));
        let opf = String::from_utf8(find("OEBPS/content.opf").to_vec()).unwrap();
        assert!(opf.contains("version=\"3.0\""));
        assert!(opf.contains("dcterms:modified"));
        assert!(opf.contains("properties=\"nav\""));
        assert!(opf.contains("测试 &amp; &lt;书名&gt;"));
        assert!(opf.contains("image-0001") && opf.contains("image/jpeg"));
        assert!(opf.contains("idref=\"chapter-0002\""));

        let ch1 = String::from_utf8(find("OEBPS/text/chapter-0001.xhtml").to_vec()).unwrap();
        assert!(ch1.contains("&lt;tag&gt; &amp; &quot;quote&quot;"));
        assert!(ch1.contains("../images/0001-figure_1.png"));
        assert!(ch1.contains("<figcaption>示意图</figcaption>"));
        // Leading heading duplicates chapter title and must be rendered once.
        assert_eq!(ch1.matches("<h1").count(), 1);

        let ch2 = String::from_utf8(find("OEBPS/text/chapter-0002.xhtml").to_vec()).unwrap();
        assert!(ch2.contains("ocr-hidden-text"));
        assert!(ch2.contains("隐藏的 OCR 文本"));
        assert!(ch2.contains("../images/0002-scan.jpg"));

        let ncx = String::from_utf8(find("OEBPS/toc.ncx").to_vec()).unwrap();
        assert!(ncx.contains("playOrder=\"1\""));
        assert!(ncx.contains("playOrder=\"2\""));
        assert!(ncx.contains("text/chapter-0002.xhtml"));
        assert!(ncx.contains("dtb:depth\" content=\"2\""));

        let nav = String::from_utf8(find("OEBPS/nav.xhtml").to_vec()).unwrap();
        assert!(nav.contains("epub:type=\"toc\""));
        assert!(nav.contains("href=\"text/chapter-0001.xhtml\""));
        // Nested list for level-2 chapter.
        assert!(nav.matches("<ol>").count() == 2);
    }

    #[test]
    fn write_to_path_is_atomic_and_appends_suffix_on_collision() {
        let dir = std::env::temp_dir().join(format!(
            "coni-epub-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("book.epub");
        let writer = EpubWriter::new();
        let doc = sample_doc();

        let first = writer.write_to_path(&doc, &target).unwrap();
        assert_eq!(first, target);
        assert!(first.is_file());
        let first_len = fs::metadata(&first).unwrap().len();
        assert!(first_len > 0);

        let second = writer.write_to_path(&doc, &target).unwrap();
        assert_eq!(second, dir.join("book (1).epub"));
        let third = writer.write_to_path(&doc, &target).unwrap();
        assert_eq!(third, dir.join("book (2).epub"));
        // Original file was not overwritten/truncated.
        assert_eq!(fs::metadata(&first).unwrap().len(), first_len);
        // Both are complete, valid ZIP archives.
        for p in [&first, &second, &third] {
            let data = fs::read(p).unwrap();
            let entries = read_zip(&data);
            assert_eq!(entries[0].0, "mimetype");
        }
        // No temp files left behind.
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");

        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn empty_document_still_produces_valid_epub() {
        let doc = BookDocument::default();
        let bytes = EpubWriter::new().write_to_bytes(&doc).unwrap();
        let entries = read_zip(&bytes);
        let opf = &entries
            .iter()
            .find(|(n, _, _)| n == "OEBPS/content.opf")
            .unwrap()
            .2;
        assert_xml_well_formed("opf", opf);
        let opf = String::from_utf8(opf.clone()).unwrap();
        assert!(opf.contains("未命名书籍"));
        assert!(opf.contains("zh-CN"));
        assert!(opf.contains("urn:uuid:"));
        assert!(entries
            .iter()
            .any(|(n, _, _)| n == "OEBPS/text/chapter-0001.xhtml"));
    }

    #[test]
    fn escape_xml_handles_markup_and_control_chars() {
        assert_eq!(
            escape_xml("a<b>&\"'\u{0001}c"),
            "a&lt;b&gt;&amp;&quot;&apos;c"
        );
    }

    #[test]
    fn default_stylesheet_is_bundled_with_refined_rules() {
        let doc = sample_doc();
        let bytes = EpubWriter::new().write_to_bytes(&doc).unwrap();
        let entries = read_zip(&bytes);
        let css = entries
            .iter()
            .find(|(n, _, _)| n == "OEBPS/styles/style.css")
            .expect("style.css must be bundled");
        let css = String::from_utf8(css.2.clone()).unwrap();
        assert_eq!(css, DEFAULT_CSS);
        for rule in [
            "line-height: 1.65",
            "text-indent: 2em",
            "font-family: \"SFMono-Regular\", Consolas",
            "white-space: pre-wrap",
            "max-width: 100%",
            "prefers-color-scheme: dark",
            "break-after: avoid",
            "figure img",
        ] {
            assert!(css.contains(rule), "missing CSS rule `{rule}`");
        }
        // Every chapter links the stylesheet.
        let ch1 = entries
            .iter()
            .find(|(n, _, _)| n == "OEBPS/text/chapter-0001.xhtml")
            .unwrap();
        let ch1 = String::from_utf8(ch1.2.clone()).unwrap();
        assert!(ch1.contains("href=\"../styles/style.css\""));
    }
}
