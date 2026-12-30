//! Bridge between the Layout IR `DocumentAST` and the EPUB `BookDocument` model.

use layout_ir::{DocumentAST, SemanticBlock};

use crate::model::{
    BookDocument, BookMetadata, Chapter, ContentBlock, ImageAsset,
};

/// Split a `DocumentAST` into semantic `BookDocument` chapters and content
/// blocks.
///
/// * A level-1 heading starts a new XHTML chapter. If the book contains no
///   level-1 heading, level-2 headings are used as chapter boundaries instead.
/// * Headings, paragraphs, code blocks and figures map directly to
///   `ContentBlock` variants; `PageBreak` markers are dropped (chapter files
///   already provide natural page/section breaks).
pub fn ast_to_book_document(
    ast: &DocumentAST,
    title: &str,
    language: &str,
    assets: Vec<ImageAsset>,
) -> BookDocument {
    let split_level = if ast
        .blocks
        .iter()
        .any(|b| matches!(b, SemanticBlock::Heading { level: 1, .. }))
    {
        1u8
    } else if ast
        .blocks
        .iter()
        .any(|b| matches!(b, SemanticBlock::Heading { level: 2, .. }))
    {
        2u8
    } else {
        0u8
    };

    let fallback_title = if title.trim().is_empty() {
        "正文".to_string()
    } else {
        title.trim().to_string()
    };

    let mut chapters: Vec<Chapter> = Vec::new();
    let ensure_chapter = |chapters: &mut Vec<Chapter>| -> usize {
        if chapters.is_empty() {
            chapters.push(Chapter {
                title: fallback_title.clone(),
                level: 1,
                blocks: Vec::new(),
            });
        }
        chapters.len() - 1
    };

    for block in &ast.blocks {
        match block {
            SemanticBlock::Heading {
                level,
                text,
                page_idx: _,
            } => {
                let level = (*level).clamp(1, 6);
                if split_level != 0 && level == split_level {
                    chapters.push(Chapter {
                        title: text.trim().to_string(),
                        level,
                        blocks: vec![ContentBlock::Heading {
                            level,
                            text: text.trim().to_string(),
                        }],
                    });
                } else {
                    let idx = ensure_chapter(&mut chapters);
                    chapters[idx].blocks.push(ContentBlock::Heading {
                        level,
                        text: text.trim().to_string(),
                    });
                }
            }
            SemanticBlock::Paragraph { text } => {
                let idx = ensure_chapter(&mut chapters);
                chapters[idx].blocks.push(ContentBlock::Paragraph {
                    text: text.trim().to_string(),
                    indent: false,
                });
            }
            SemanticBlock::CodeBlock { code } => {
                let idx = ensure_chapter(&mut chapters);
                chapters[idx].blocks.push(ContentBlock::CodeBlock {
                    code: code.clone(),
                });
            }
            SemanticBlock::Image { image_id, caption } => {
                let idx = ensure_chapter(&mut chapters);
                chapters[idx].blocks.push(ContentBlock::Image {
                    asset_id: image_id.clone(),
                    caption: caption.clone(),
                });
            }
            SemanticBlock::PageBreak => {}
        }
    }

    if chapters.is_empty() {
        chapters.push(Chapter {
            title: fallback_title.clone(),
            level: 1,
            blocks: Vec::new(),
        });
    }

    BookDocument {
        metadata: BookMetadata {
            title: title.trim().to_string(),
            author: String::new(),
            language: if language.trim().is_empty() {
                "zh-CN".to_string()
            } else {
                language.to_string()
            },
            identifier: String::new(),
        },
        chapters,
        assets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub_writer::EpubWriter;
    use std::io::{Cursor, Read};

    fn dummy_asset(id: &str) -> ImageAsset {
        ImageAsset {
            id: id.to_string(),
            file_name: format!("{id}.png"),
            data: vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3],
            media_type: "image/png".to_string(),
        }
    }

    fn sample_ast() -> DocumentAST {
        DocumentAST {
            page_count: 3,
            blocks: vec![
                SemanticBlock::Heading {
                    level: 1,
                    text: "第一章 Rust 基础".into(),
                    page_idx: 0,
                },
                SemanticBlock::Paragraph {
                    text: "第一段正文。".into(),
                },
                SemanticBlock::CodeBlock {
                    code: "fn main() {\n    let x = 1;\n}".into(),
                },
                SemanticBlock::Image {
                    image_id: "img-p0-1".into(),
                    caption: Some("图 1 示例".into()),
                },
                SemanticBlock::PageBreak,
                SemanticBlock::Heading {
                    level: 2,
                    text: "1.1 子节".into(),
                    page_idx: 1,
                },
                SemanticBlock::Paragraph {
                    text: "子节正文。".into(),
                },
                SemanticBlock::Heading {
                    level: 1,
                    text: "第二章 进阶".into(),
                    page_idx: 2,
                },
                SemanticBlock::Paragraph {
                    text: "第二章正文。".into(),
                },
            ],
        }
    }

    fn read_epub(bytes: &[u8]) -> Vec<(String, String)> {
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).unwrap();
        let mut out = Vec::new();
        for i in 0..archive.len() {
            let mut f = archive.by_index(i).unwrap();
            let name = f.name().to_string();
            let mut data = Vec::new();
            f.read_to_end(&mut data).unwrap();
            out.push((name, String::from_utf8_lossy(&data).into_owned()));
        }
        out
    }

    #[test]
    fn ast_splits_chapters_by_h1_and_preserves_code_and_figures() {
        let doc = ast_to_book_document(
            &sample_ast(),
            "测试技术书",
            "zh-CN",
            vec![dummy_asset("img-p0-1")],
        );
        assert_eq!(doc.chapters.len(), 2);
        assert_eq!(doc.chapters[0].title, "第一章 Rust 基础");
        assert_eq!(doc.chapters[1].title, "第二章 进阶");

        let bytes = EpubWriter::new().write_to_bytes(&doc).unwrap();
        let entries = read_epub(&bytes);
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert!(names.contains(&"OEBPS/text/chapter-0001.xhtml"));
        assert!(names.contains(&"OEBPS/text/chapter-0002.xhtml"));
        assert!(!names.contains(&"OEBPS/text/chapter-0003.xhtml"));
        let ch1 = &entries
            .iter()
            .find(|(n, _)| n == "OEBPS/text/chapter-0001.xhtml")
            .unwrap()
            .1;
        assert!(ch1.contains("<pre><code>fn main() {"), "{ch1}");
        assert!(
            ch1.contains("fn main() {\n    let x = 1;\n}</code></pre>"),
            "indentation/newlines must be preserved: {ch1}"
        );
        assert!(ch1.contains("<figure>"), "{ch1}");
        assert!(ch1.contains("<figcaption>图 1 示例</figcaption>"), "{ch1}");
        assert!(ch1.contains("<h2>1.1 子节</h2>") || ch1.contains("1.1 子节"), "{ch1}");

        let nav = &entries
            .iter()
            .find(|(n, _)| n == "OEBPS/nav.xhtml")
            .unwrap()
            .1;
        assert!(nav.contains("第一章 Rust 基础"));
        assert!(nav.contains("第二章 进阶"));
        assert!(nav.contains("text/chapter-0001.xhtml"));
        assert!(nav.contains("text/chapter-0002.xhtml"));
    }

    #[test]
    fn no_h1_falls_back_to_h2_chapter_splitting() {
        let ast = DocumentAST {
            page_count: 1,
            blocks: vec![
                SemanticBlock::Heading {
                    level: 2,
                    text: "第一节".into(),
                    page_idx: 0,
                },
                SemanticBlock::Paragraph {
                    text: "正文一。".into(),
                },
                SemanticBlock::Heading {
                    level: 2,
                    text: "第二节".into(),
                    page_idx: 0,
                },
                SemanticBlock::Paragraph {
                    text: "正文二。".into(),
                },
            ],
        };
        let doc = ast_to_book_document(&ast, "无 H1 的书", "zh-CN", Vec::new());
        assert_eq!(doc.chapters.len(), 2);
        assert_eq!(doc.chapters[0].title, "第一节");
        assert_eq!(doc.chapters[1].title, "第二节");
    }

    #[test]
    fn ast_without_headings_produces_single_fallback_chapter() {
        let ast = DocumentAST {
            page_count: 1,
            blocks: vec![SemanticBlock::Paragraph {
                text: "只有正文。".into(),
            }],
        };
        let doc = ast_to_book_document(&ast, "书名", "zh-CN", Vec::new());
        assert_eq!(doc.chapters.len(), 1);
        assert_eq!(doc.chapters[0].title, "书名");
        assert_eq!(doc.chapters[0].blocks.len(), 1);
    }
}
