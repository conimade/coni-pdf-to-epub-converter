//! V1.1 golden-sample regression tests and layout performance benchmark.
//!
//! Four representative sample classes are synthesized as real minimal PDFs
//! (or PageIR for OCR-heavy scans) so the suite runs without external fixture
//! files:
//! 1. single-column novel (headers/footers, cross-page paragraph, chapters);
//! 2. two-column academic paper (title + columns reading order);
//! 3. technical book with an indented monospace code block;
//! 4. scanned image/text PDF driven through the OCR adapter.
//!
//! A 300-page vector PageIR benchmark asserts the layout reconstruction budget
//! (`<= 1.5s`).

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use core_pipeline::model::{ConversionConfig, ConversionMode, LayoutMode};
use core_pipeline::pipeline::{
    CancellationToken, ConversionPipeline, OcrBackend, PipelineEvent,
};
use core_pipeline::error::Result as PipelineResult;
use core_pipeline::ocr_engine::{OcrPageResult, OcrTextBox};
use layout_ir::{
    reconstruct_pages, ExtractSource, NormRect, PageIR, RawElement, SemanticBlock, TextSpan,
};
use pdfium_render::prelude::PdfPage;

// ---------------------------------------------------------------- PDF helper

fn pdf_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('(', "\\(")
        .replace(')', "\\)")
}

/// Build a minimal valid PDF (612x792) where each page stream may reference
/// `/F1` (Helvetica) and `/F2` (Courier).
fn build_pdf(streams: &[String]) -> Vec<u8> {
    let page_count = streams.len();
    // Objects: 1 catalog, 2 pages, 3 F1, 4 F2, then page/content pairs.
    let first_page_obj = 5usize;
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
    objects.push(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>"
            .to_string(),
    );
    for (i, stream) in streams.iter().enumerate() {
        let page_obj = first_page_obj + i * 2;
        let content_obj = page_obj + 1;
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R /F2 4 0 R >> >> /Contents {} 0 R >>",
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

fn text(x: f32, y: f32, s: &str) -> String {
    format!("1 0 0 1 {x} {y} Tm\n({}) Tj\n", pdf_escape(s))
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "coni-golden-{}-{}-{}",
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

struct EpubOutput {
    chapters: Vec<String>,
    nav: String,
    warnings: Vec<String>,
}

fn read_epub_chapters(path: &Path) -> EpubOutput {
    let data = std::fs::read(path).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(data)).unwrap();
    let mut chapters: Vec<(String, String)> = Vec::new();
    let mut nav = String::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().to_string();
        let mut buf = String::new();
        f.read_to_string(&mut buf).unwrap();
        if name.starts_with("OEBPS/text/chapter-") && name.ends_with(".xhtml") {
            chapters.push((name, buf));
        } else if name == "OEBPS/nav.xhtml" {
            nav = buf;
        }
    }
    chapters.sort_by(|a, b| a.0.cmp(&b.0));
    EpubOutput {
        chapters: chapters.into_iter().map(|(_, x)| x).collect(),
        nav,
        warnings: Vec::new(),
    }
}

fn convert_streams(tag: &str, streams: &[String], configure: impl FnOnce(&mut ConversionConfig)) -> EpubOutput {
    let dir = temp_dir(tag);
    let pdf = dir.join("sample.pdf");
    std::fs::write(&pdf, build_pdf(streams)).unwrap();
    let out_dir = dir.join("out");
    let mut config = ConversionConfig {
        output_dir: Some(out_dir.to_string_lossy().into_owned()),
        ..Default::default()
    };
    configure(&mut config);
    let (tx, _rx) = crossbeam_channel::unbounded::<PipelineEvent>();
    let mut pipeline = ConversionPipeline::new(config, tx, CancellationToken::new());
    let outcome = pipeline.run_task("golden", &pdf).unwrap();
    let mut out = read_epub_chapters(&outcome.output_path);
    out.warnings = outcome.warnings;
    let _ = std::fs::remove_dir_all(&dir);
    out
}

// ---------------------------------------------------------------- 1. Novel

#[test]
fn golden_single_column_novel_headers_footers_and_cross_page_stitching() {
    let page1 = format!(
        "BT\n/F1 12 Tf\n{}\n/F1 22 Tf\n{}\n/F1 12 Tf\n{}\n{}\n{}\n{}\nET\n",
        text(220.0, 760.0, "THE GOLDEN NOVEL"), // repeated header
        text(180.0, 735.0, "Chapter One"),
        text(72.0, 700.0, "It was a bright cold day in April, and the clocks were"),
        text(72.0, 684.0, "striking thirteen. Winston Smith slipped quickly through"),
        text(72.0, 668.0, "the glass doors of Victory Mansions, and then"),
        text(290.0, 30.0, "- 1 -"),
    );
    let page2 = format!(
        "BT\n/F1 12 Tf\n{}\n{}\n{}\n{}\n{}\n{}\nET\n",
        text(220.0, 760.0, "THE GOLDEN NOVEL"),
        text(72.0, 700.0, "the story continued without any pause, and the clocks"),
        text(72.0, 684.0, "struck thirteen as if nothing had changed."),
        text(72.0, 668.0, "A new paragraph begins here."),
        text(290.0, 30.0, "- 2 -"),
        text(72.0, 100.0, "The final line of the first chapter."),
    );
    let page3 = format!(
        "BT\n/F1 12 Tf\n{}\n/F1 22 Tf\n{}\n/F1 12 Tf\n{}\n{}\nET\n",
        text(220.0, 760.0, "THE GOLDEN NOVEL"),
        text(180.0, 735.0, "Chapter Two"),
        text(72.0, 700.0, "The second chapter began quietly."),
        text(290.0, 30.0, "- 3 -"),
    );
    let out = convert_streams("novel", &[page1, page2, page3], |_| {});
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    // Two H1 chapter headings -> two chapter documents + nav entries.
    assert_eq!(out.chapters.len(), 2, "{:?}", out.chapters);
    assert!(out.nav.contains("Chapter One"), "{}", out.nav);
    assert!(out.nav.contains("Chapter Two"), "{}", out.nav);
    let all = out.chapters.join("\n");
    // Repeated header and varied page-number formats are removed.
    assert!(!all.contains("THE GOLDEN NOVEL"), "{all}");
    for marker in ["- 1 -", "- 2 -", "- 3 -"] {
        assert!(!all.contains(marker), "page number leaked: {marker}\n{all}");
    }
    // Cross-page paragraph stitching: page 1's trailing "and then" joins
    // page 2's opening line with a single space.
    assert!(
        all.contains("and then the story continued without any pause"),
        "{all}"
    );
    assert!(
        all.contains("A new paragraph begins here."),
        "{all}"
    );
    assert!(
        all.contains("The second chapter began quietly."),
        "{all}"
    );
}

// ---------------------------------------------------------------- 2. Paper

#[test]
fn golden_two_column_paper_keeps_left_then_right_reading_order() {
    let page1 = format!(
        "BT\n/F1 12 Tf\n{}\n{}\n/F1 22 Tf\n{}\n/F1 12 Tf\n{}\n{}\n{}\n{}\nET\n",
        text(220.0, 760.0, "JOURNAL OF LAYOUT"),
        text(290.0, 30.0, "- 1 -"),
        text(150.0, 730.0, "A Study of Column Order"),
        text(50.0, 690.0, "Left column alpha line one."),
        text(50.0, 674.0, "Left column beta line two."),
        text(330.0, 690.0, "Right column gamma line one."),
        text(330.0, 674.0, "Right column delta line two."),
    );
    let page2 = format!(
        "BT\n/F1 12 Tf\n{}\n{}\n{}\n{}\nET\n",
        text(220.0, 760.0, "JOURNAL OF LAYOUT"),
        text(50.0, 690.0, "Left second page epsilon."),
        text(330.0, 690.0, "Right second page zeta."),
        text(290.0, 30.0, "- 2 -"),
    );
    let out = convert_streams("paper", &[page1, page2], |_| {});
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    let all = out.chapters.join("\n");
    assert!(!all.contains("JOURNAL OF LAYOUT"), "{all}");
    assert!(!all.contains("- 1 -") && !all.contains("- 2 -"), "{all}");
    let pos = |s: &str| all.find(s).unwrap_or_else(|| panic!("missing {s}\n{all}"));
    assert!(pos("A Study of Column Order") < pos("Left column alpha line one."));
    assert!(pos("Left column alpha line one.") < pos("Left column beta line two."));
    assert!(pos("Left column beta line two.") < pos("Right column gamma line one."));
    assert!(pos("Right column gamma line one.") < pos("Right column delta line two."));
    assert!(pos("Right column delta line two.") < pos("Left second page epsilon."));
    assert!(pos("Left second page epsilon.") < pos("Right second page zeta."));
}

// ---------------------------------------------------------------- 3. Tech book

#[test]
fn golden_technical_book_preserves_code_block_indentation() {
    let page = format!(
        "BT\n/F1 22 Tf\n{}\n/F1 12 Tf\n{}\n/F2 10 Tf\n{}\n{}\n{}\n{}\n{}\n{}\nET\n",
        text(150.0, 735.0, "Chapter 1 Rust"),
        text(72.0, 700.0, "The following program prints a value."),
        text(72.0, 670.0, "fn main() {"),
        text(96.0, 656.0, "let x = 1;"),
        text(96.0, 642.0, "if x > 0 {"),
        text(120.0, 628.0, "println!(\"ok\");"),
        text(96.0, 614.0, "}"),
        text(72.0, 600.0, "}"),
    );
    let out = convert_streams("tech", &[page], |_| {});
    assert!(out.warnings.is_empty(), "{:?}", out.warnings);
    assert_eq!(out.chapters.len(), 1, "{:?}", out.chapters);
    let html = &out.chapters[0];
    assert!(html.contains("The following program prints a value."), "{html}");
    assert!(html.contains("<pre><code>"), "code block missing: {html}");
    let expected_code = "fn main() {\n    let x = 1;\n    if x &gt; 0 {\n        println!(&quot;ok&quot;);\n    }\n}</code></pre>";
    assert!(
        html.contains(expected_code),
        "code indentation/newlines wrong:\n{html}\nexpected:\n{expected_code}"
    );
    // The paragraph before the code block stays outside <pre>.
    let paragraph_pos = html.find("The following program prints a value.").unwrap();
    let code_pos = html.find("<pre><code>").unwrap();
    assert!(paragraph_pos < code_pos, "{html}");
}

// ---------------------------------------------------------------- 4. Scanned

struct GoldenScannedOcr {
    call: AtomicUsize,
}

impl OcrBackend for GoldenScannedOcr {
    fn recognize_page(&mut self, _page: &PdfPage, dpi: u32) -> PipelineResult<OcrPageResult> {
        let idx = self.call.fetch_add(1, Ordering::SeqCst) + 1;
        // Page geometry in raster pixels for the requested DPI.
        let w = 612.0 * dpi as f32 / 72.0;
        let h = 792.0 * dpi as f32 / 72.0;
        let r = |fx0: f32, fy0: f32, fx1: f32, fy1: f32| -> (f32, f32, f32, f32) {
            (fx0 * w, fy0 * h, fx1 * w, fy1 * h)
        };
        let mut boxes = Vec::new();
        let mut push = |rect: (f32, f32, f32, f32), text: String| {
            boxes.push(OcrTextBox {
                x0: rect.0,
                y0: rect.1,
                x1: rect.2,
                y1: rect.3,
                text,
                confidence: 0.98,
            });
        };
        push(r(0.22, 0.025, 0.78, 0.05), "SCANNED HANDBOOK".into());
        if idx == 1 {
            push(
                r(0.10, 0.18, 0.90, 0.205),
                "First scanned paragraph line on page one.".into(),
            );
            // Slight box-height jitter (0.18..0.205 vs 0.215..0.242) exercises
            // the OCR line-height stabilization.
            push(
                r(0.10, 0.215, 0.90, 0.242),
                "Second line continues the scanned text.".into(),
            );
        } else {
            push(
                r(0.10, 0.18, 0.90, 0.205),
                "Second page scanned text is here.".into(),
            );
        }
        push(r(0.47, 0.955, 0.53, 0.98), format!("- {idx} -"));
        let text = boxes
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        Ok(OcrPageResult { text, boxes })
    }
}

#[test]
fn golden_scanned_pdf_through_ocr_adapter_filters_margins() {
    let dir = temp_dir("scan");
    let pdf = dir.join("scan.pdf");
    // Blank vector pages, forced through OCR.
    std::fs::write(&pdf, build_pdf(&[String::new(), String::new()])).unwrap();
    let out_dir = dir.join("out");
    let config = ConversionConfig {
        output_dir: Some(out_dir.to_string_lossy().into_owned()),
        mode: ConversionMode::ForceOcr,
        ocr_dpi: 72,
        layout_mode: LayoutMode::Auto,
        ..Default::default()
    };
    let (tx, _rx) = crossbeam_channel::unbounded::<PipelineEvent>();
    let backend = GoldenScannedOcr {
        call: AtomicUsize::new(0),
    };
    let mut pipeline = ConversionPipeline::with_ocr_backend(
        config,
        tx,
        CancellationToken::new(),
        Box::new(backend),
    );
    let outcome = pipeline.run_task("golden-scan", &pdf).unwrap();
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    let out = read_epub_chapters(&outcome.output_path);
    let all = out.chapters.join("\n");
    assert!(!all.contains("SCANNED HANDBOOK"), "{all}");
    assert!(!all.contains("- 1 -") && !all.contains("- 2 -"), "{all}");
    assert!(all.contains("First scanned paragraph line on page one."), "{all}");
    assert!(all.contains("Second line continues the scanned text."), "{all}");
    assert!(all.contains("Second page scanned text is here."), "{all}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ocr_adapter_illustration_filter_drops_text_inside_image_regions() {
    use core_pipeline::ocr_adapter::{ocr_result_to_page_ir, OcrPageDims};
    let dims = OcrPageDims::from_points(600.0, 800.0, 72);
    let result = OcrPageResult {
        text: String::new(),
        boxes: vec![
            OcrTextBox {
                x0: 50.0,
                y0: 100.0,
                x1: 500.0,
                y1: 130.0,
                text: "Body text on scanned page.".into(),
                confidence: 0.99,
            },
            OcrTextBox {
                x0: 150.0,
                y0: 300.0,
                x1: 400.0,
                y1: 330.0,
                text: "GARBAGE IN FIGURE".into(),
                confidence: 0.60,
            },
        ],
    };
    let image = layout_ir::ImageRegion {
        bbox: NormRect::new(0.15, 0.30, 0.75, 0.60),
        image_id: "img-1".into(),
    };
    let page = ocr_result_to_page_ir(&result, dims, 0, &[image]);
    let texts: Vec<&str> = page.spans().map(|s| s.text.as_str()).collect();
    assert_eq!(texts, vec!["Body text on scanned page."]);
}

// ---------------------------------------------------------------- 5. Perf

fn synthetic_two_column_page(page_index: usize) -> PageIR {
    let mut elements = Vec::new();
    let push_span = |elements: &mut Vec<RawElement>,
                     text: String,
                     x0: f32,
                     y0: f32,
                     x1: f32,
                     y1: f32,
                     font_size: f32| {
        elements.push(RawElement::TextSpan(TextSpan {
            text,
            bbox: NormRect::new(x0, y0, x1, y1),
            font_size,
            is_bold: false,
            is_monospace: false,
            font_name: "Times".into(),
            source: ExtractSource::Vector,
        }));
    };
    // Running header + page number (exercises header/footer filtering).
    push_span(
        &mut elements,
        "PROCEEDINGS OF THE LAYOUT SOCIETY".into(),
        0.25,
        0.03,
        0.75,
        0.045,
        10.0,
    );
    push_span(
        &mut elements,
        format!("- {} -", page_index + 1),
        0.46,
        0.96,
        0.54,
        0.975,
        10.0,
    );
    if page_index.is_multiple_of(20) {
        push_span(
            &mut elements,
            format!("Section {} Introduction", page_index / 20 + 1),
            0.2,
            0.06,
            0.8,
            0.095,
            20.0,
        );
    }
    for col in 0..2 {
        let x0 = if col == 0 { 0.08 } else { 0.53 };
        let x1 = if col == 0 { 0.47 } else { 0.92 };
        for line in 0..22 {
            let y0 = 0.13 + line as f32 * 0.035;
            if y0 > 0.90 {
                break;
            }
            push_span(
                &mut elements,
                format!(
                    "Column {} line {} of page {} with representative body text for layout analysis.",
                    col + 1,
                    line + 1,
                    page_index + 1
                ),
                x0,
                y0,
                x1,
                y0 + 0.02,
                12.0,
            );
        }
    }
    PageIR {
        page_index,
        width_pt: 612.0,
        height_pt: 792.0,
        elements,
        ..Default::default()
    }
}

#[test]
fn performance_300_page_vector_layout_reconstruction_within_budget() {
    let pages: Vec<PageIR> = (0..300).map(synthetic_two_column_page).collect();
    let start = Instant::now();
    let layout = reconstruct_pages(&pages, LayoutMode::Auto);
    let elapsed = start.elapsed();
    assert!(layout.ast.blocks.len() > 300, "suspiciously few blocks");
    assert!(layout.profiler.body_font_size > 0.0);
    // Sanity check reading order of the first page: left column before right.
    let texts: Vec<String> = layout
        .ast
        .blocks
        .iter()
        .filter_map(|b| match b {
            SemanticBlock::Paragraph { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    let joined = texts.join("\n");
    let left = joined.find("Column 1 line 1 of page 1").unwrap();
    let right = joined.find("Column 2 line 1 of page 1").unwrap();
    assert!(left < right, "two-column order broken");
    assert!(
        elapsed.as_secs_f64() <= 1.5,
        "300-page layout reconstruction took {:.3}s (budget 1.5s)",
        elapsed.as_secs_f64()
    );
}

// ---------------------------------------------------------------- 6. V1.2

#[test]
fn golden_v12_table_callout_and_footnotes_are_semantically_reconstructed() {
    let span = |text: &str, (x0, y0, x1, y1): (f32, f32, f32, f32), size: f32| {
        RawElement::TextSpan(TextSpan {
            text: text.into(),
            bbox: NormRect::new(x0, y0, x1, y1),
            font_size: size,
            is_bold: false,
            is_monospace: false,
            font_name: "Times".into(),
            source: ExtractSource::Vector,
        })
    };
    let mut elements = vec![
        span(
            "This opening body paragraph provides enough regular prose characters for typography profiling across the document.",
            (0.1, 0.08, 0.9, 0.095),
            12.0,
        ),
        span(
            "Another long body paragraph line continues with regular prose serving as the dominant body font on the page.",
            (0.1, 0.11, 0.9, 0.125),
            12.0,
        ),
        // Wired table grid (2 columns x 2 rows with header row).
        span("Name", (0.12, 0.205, 0.2, 0.219), 10.0),
        span("Value", (0.52, 0.205, 0.6, 0.219), 10.0),
        span("Alpha", (0.12, 0.27, 0.2, 0.284), 10.0),
        span("1", (0.52, 0.27, 0.54, 0.284), 10.0),
        span("Beta", (0.12, 0.35, 0.2, 0.364), 10.0),
        span("2", (0.52, 0.35, 0.54, 0.364), 10.0),
        // Shaded callout box (90% of the 0.8-wide column).
        span("Note: keep this together", (0.15, 0.52, 0.78, 0.535), 11.0),
        span("inside the shaded box.", (0.15, 0.55, 0.78, 0.565), 11.0),
        // Footnote below the bottom rule.
        span("1 First footnote text that", (0.1, 0.82, 0.7, 0.83), 8.0),
        span("continues on the next line.", (0.12, 0.84, 0.7, 0.85), 8.0),
    ];
    // Body filler to keep body font size at 12pt.
    for i in 0..4 {
        let y = 0.66 + i as f32 * 0.03;
        elements.push(span(
            "More regular body prose keeps the dominant twelve point font for footnotes.",
            (0.1, y, 0.9, y + 0.015),
            12.0,
        ));
    }
    let mut page = PageIR {
        page_index: 0,
        width_pt: 600.0,
        height_pt: 800.0,
        elements,
        ..Default::default()
    };
    use layout_ir::{FillBox, LineOrientation, RuleLine};
    for y in [0.20, 0.24, 0.32, 0.40] {
        page.rule_lines.push(RuleLine {
            bbox: NormRect::new(0.1, y, 0.9, y + 0.003),
            orientation: LineOrientation::Horizontal,
        });
    }
    for x in [0.10, 0.50, 0.90] {
        page.rule_lines.push(RuleLine {
            bbox: NormRect::new(x, 0.20, x + 0.003, 0.40),
            orientation: LineOrientation::Vertical,
        });
    }
    page.rule_lines.push(RuleLine {
        bbox: NormRect::new(0.1, 0.78, 0.9, 0.782),
        orientation: LineOrientation::Horizontal,
    });
    page.fill_boxes.push(FillBox {
        bbox: NormRect::new(0.14, 0.48, 0.86, 0.62),
        has_border: true,
        is_shaded: true,
    });
    let ast = reconstruct_pages(&[page], LayoutMode::Auto).ast;
    let table = ast
        .blocks
        .iter()
        .find_map(|b| match b {
            SemanticBlock::Table { headers, rows } => Some((headers.clone(), rows.clone())),
            _ => None,
        })
        .expect("table block");
    assert_eq!(table.0, vec!["Name", "Value"]);
    assert_eq!(table.1, vec![vec!["Alpha", "1"], vec!["Beta", "2"]]);
    assert!(ast.blocks.iter().any(|b| matches!(
        b,
        SemanticBlock::Callout { paragraphs, .. }
            if paragraphs.join(" ").contains("keep this together")
    )));
    let notes = ast
        .blocks
        .iter()
        .find_map(|b| match b {
            SemanticBlock::FootnoteSection { notes } => Some(notes.clone()),
            _ => None,
        })
        .expect("footnote section");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].id, "fn-ch1-1");
    assert!(notes[0].text.contains("continues on the next line"), "{notes:?}");
}

#[test]
fn golden_v12_debug_pages_and_code_line_numbers_end_to_end() {
    let page = format!(
        "BT\n/F1 12 Tf\n{}\n/F2 10 Tf\n{}\n{}\n{}\n{}\nET\n",
        text(72.0, 700.0, "The following program prints a value."),
        text(72.0, 670.0, "1 fn main() {"),
        text(72.0, 656.0, "2     let x = 1;"),
        text(72.0, 642.0, "3     println!(\"ok\");"),
        text(72.0, 628.0, "4 }"),
    );
    let dir = temp_dir("v12-debug");
    let pdf = dir.join("sample.pdf");
    std::fs::write(&pdf, build_pdf(&[page])).unwrap();
    let out_dir = dir.join("out");
    let debug_dir = dir.join("debug");
    let config = ConversionConfig {
        output_dir: Some(out_dir.to_string_lossy().into_owned()),
        dump_debug_pages: Some(debug_dir.to_string_lossy().into_owned()),
        ..Default::default()
    };
    let (tx, _rx) = crossbeam_channel::unbounded::<PipelineEvent>();
    let mut pipeline = ConversionPipeline::new(config, tx, CancellationToken::new());
    let outcome = pipeline.run_task("golden-v12", &pdf).unwrap();
    assert!(outcome.warnings.is_empty(), "{:?}", outcome.warnings);
    let out = read_epub_chapters(&outcome.output_path);
    let html = &out.chapters[0];
    assert!(html.contains("<pre><code>"), "{html}");
    assert!(html.contains("fn main() {"), "{html}");
    assert!(html.contains("let x = 1;"), "{html}");
    assert!(
        !html.contains("1 fn main") && !html.contains("4 }"),
        "line numbers leaked: {html}"
    );
    let debug_png = debug_dir.join("page_0001_debug.png");
    let bytes = std::fs::read(&debug_png).expect("debug PNG missing");
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert_eq!(decoded.width(), 800);
    assert!(decoded.height() > 200);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------- 7. V1.2.1

fn v121_span(text: &str, x0: f32, y0: f32, x1: f32, y1: f32, fs: f32, bold: bool) -> RawElement {
    RawElement::TextSpan(TextSpan {
        text: text.to_string(),
        bbox: NormRect::new(x0, y0, x1, y1),
        font_size: fs,
        is_bold: bold,
        is_monospace: false,
        font_name: "Times".into(),
        source: ExtractSource::Vector,
    })
}

#[test]
fn golden_v121_native_bookmarks_are_the_authoritative_epub_toc() {
    use core_pipeline::epub_writer::EpubWriter;
    use core_pipeline::layout_bridge::ast_to_book_document;
    use layout_ir::{reconstruct_pages_with_bookmarks, BookmarkEntry};

    let make_page = |idx: usize| PageIR {
        page_index: idx,
        width_pt: 600.0,
        height_pt: 800.0,
        elements: vec![
            // A large bold caption would have been a heading under the old
            // font-size heuristic; bookmark mode must ignore it completely.
            v121_span("Figure 1: Not a heading", 0.12, 0.10, 0.75, 0.13, 24.0, true),
            v121_span(
                "Regular body prose line that fills the column width for this book page.",
                0.10,
                0.20,
                0.90,
                0.215,
                12.0,
                false,
            ),
            v121_span(
                "A second regular body prose line continues the page content cleanly.",
                0.10,
                0.24,
                0.90,
                0.255,
                12.0,
                false,
            ),
        ],
        ..Default::default()
    };
    let pages: Vec<PageIR> = (0..3).map(make_page).collect();
    let bookmarks = vec![
        BookmarkEntry { title: "Chapter One".into(), level: 1, page_index: 0 },
        BookmarkEntry { title: "Section 1.1".into(), level: 2, page_index: 0 },
        BookmarkEntry { title: "Chapter Two".into(), level: 1, page_index: 1 },
        BookmarkEntry { title: "Chapter Three".into(), level: 1, page_index: 2 },
    ];
    let layout = reconstruct_pages_with_bookmarks(&pages, layout_ir::LayoutMode::Auto, &bookmarks);
    assert_eq!(layout.ast.bookmarks, bookmarks);
    let headings: Vec<(u8, String, usize)> = layout
        .ast
        .blocks
        .iter()
        .filter_map(|b| match b {
            SemanticBlock::Heading { level, text, page_idx } => {
                Some((*level, text.clone(), *page_idx))
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        headings,
        vec![
            (1, "Chapter One".to_string(), 0),
            (2, "Section 1.1".to_string(), 0),
            (1, "Chapter Two".to_string(), 1),
            (1, "Chapter Three".to_string(), 2),
        ]
    );
    assert!(
        headings.iter().all(|(_, t, _)| !t.contains("Figure 1")),
        "heuristic caption leaked into bookmarks TOC: {headings:?}"
    );

    let doc = ast_to_book_document(&layout.ast, "Bookmarks Book", "en", Vec::new());
    assert_eq!(doc.chapters.len(), 4, "{:?}", doc.chapters.iter().map(|c| &c.title).collect::<Vec<_>>());
    assert_eq!(doc.chapters[0].title, "Chapter One");
    assert_eq!(doc.chapters[1].title, "Section 1.1");
    assert_eq!(doc.chapters[1].level, 2);
    assert_eq!(doc.chapters[2].title, "Chapter Two");
    assert_eq!(doc.chapters[3].title, "Chapter Three");

    let bytes = EpubWriter::new().write_to_bytes(&doc).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut nav = String::new();
    archive.by_name("OEBPS/nav.xhtml").unwrap().read_to_string(&mut nav).unwrap();
    for title in ["Chapter One", "Section 1.1", "Chapter Two", "Chapter Three"] {
        assert!(nav.contains(title), "nav missing bookmark {title}: {nav}");
    }
    assert!(!nav.contains("Figure 1"), "heuristic caption in nav: {nav}");
    // Nested bookmark level produces a nested <ol> in nav.xhtml.
    assert!(nav.matches("<ol>").count() >= 2, "{nav}");
}

#[test]
fn golden_v121_single_column_book_is_not_mis_split_by_centered_lines() {
    use layout_ir::BookLayoutProfiler;

    let mut pages = Vec::new();
    for i in 0..4 {
        let mut elements = Vec::new();
        for row in 0..5 {
            let y = 0.12 + row as f32 * 0.04;
            elements.push(v121_span(
                "A full width single column prose line that reaches both margins of the page.",
                0.10,
                y,
                0.90,
                y + 0.015,
                12.0,
                false,
            ));
        }
        pages.push(PageIR {
            page_index: i,
            width_pt: 600.0,
            height_pt: 800.0,
            elements,
            ..Default::default()
        });
    }
    // A centered dedication-like page whose lines alternate left/right of the
    // page midline. A local XY-cut would split it; the whole book must lock.
    let mut centered = Vec::new();
    for (row, label) in ["line zero", "line one", "line two", "line three"]
        .iter()
        .enumerate()
    {
        let y = 0.18 + row as f32 * 0.05;
        let (x0, x1) = if row % 2 == 0 { (0.14, 0.44) } else { (0.56, 0.86) };
        centered.push(v121_span(label, x0, y, x1, y + 0.015, 12.0, false));
    }
    pages.push(PageIR {
        page_index: 4,
        width_pt: 600.0,
        height_pt: 800.0,
        elements: centered,
        ..Default::default()
    });

    let model = BookLayoutProfiler::analyze(&pages);
    assert!(model.single_column_lock, "single-column book must lock: {model:?}");
    let layout = reconstruct_pages(&pages, layout_ir::LayoutMode::Auto);
    let joined: String = layout
        .ast
        .blocks
        .iter()
        .filter_map(|b| match b {
            SemanticBlock::Paragraph { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    let positions: Vec<usize> = ["line zero", "line one", "line two", "line three"]
        .iter()
        .map(|needle| joined.find(needle).unwrap_or_else(|| panic!("missing {needle}: {joined}")))
        .collect();
    assert!(
        positions.windows(2).all(|w| w[0] < w[1]),
        "centered page reading order broken: {positions:?} in {joined}"
    );
}

#[test]
fn golden_v121_justified_prose_never_becomes_a_borderless_table() {
    let elements = vec![
        v121_span(
            "Normal body prose introduces the suspicious justified block below.",
            0.10,
            0.08,
            0.90,
            0.095,
            12.0,
            false,
        ),
        // Four rows of wide-gap aligned fragments, which the old whitespace
        // heuristic turned into an unwired table.
        v121_span("The quick brown fox", 0.10, 0.24, 0.37, 0.252, 12.0, false),
        v121_span("jumps over the lazy dog", 0.50, 0.24, 0.90, 0.252, 12.0, false),
        v121_span("broad justified spacing", 0.10, 0.30, 0.37, 0.312, 12.0, false),
        v121_span("between every single word", 0.50, 0.30, 0.90, 0.312, 12.0, false),
        v121_span("because the typesetter", 0.10, 0.36, 0.37, 0.372, 12.0, false),
        v121_span("stretched all interword gaps", 0.50, 0.36, 0.90, 0.372, 12.0, false),
        v121_span("until the paragraph touches", 0.10, 0.42, 0.37, 0.432, 12.0, false),
        v121_span("both margins exactly.", 0.50, 0.42, 0.90, 0.432, 12.0, false),
    ];
    let page = PageIR {
        page_index: 0,
        width_pt: 600.0,
        height_pt: 800.0,
        elements,
        ..Default::default()
    };
    let layout = reconstruct_pages(&[page], layout_ir::LayoutMode::Auto);
    assert!(
        !layout
            .ast
            .blocks
            .iter()
            .any(|b| matches!(b, SemanticBlock::Table { .. })),
        "justified prose became a table: {:?}",
        layout.ast.blocks
    );
    let text: String = layout
        .ast
        .blocks
        .iter()
        .filter_map(|b| match b {
            SemanticBlock::Paragraph { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    assert!(text.contains("quick brown fox"), "{text}");
    assert!(text.contains("both margins"), "{text}");
}

// ---------------------------------------------------------------- 8. V1.2.2

fn epub_chapters_from_bytes(bytes: &[u8]) -> Vec<(String, String)> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes.to_vec())).unwrap();
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let mut f = archive.by_index(i).unwrap();
        let name = f.name().to_string();
        if name.starts_with("OEBPS/text/chapter-") && name.ends_with(".xhtml") {
            let mut buf = String::new();
            f.read_to_string(&mut buf).unwrap();
            out.push((name, buf));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[test]
fn golden_v122_t701_same_page_chapter_number_heading_is_merged() {
    use core_pipeline::epub_writer::EpubWriter;
    use core_pipeline::layout_bridge::ast_to_book_document;
    use layout_ir::{reconstruct_pages_with_bookmarks, BookmarkEntry};

    let pages: Vec<PageIR> = (0..3)
        .map(|idx| PageIR {
            page_index: idx,
            width_pt: 600.0,
            height_pt: 800.0,
            elements: vec![v121_span(
                "Regular body prose line that fills the column width for this book page.",
                0.10,
                0.20,
                0.90,
                0.215,
                12.0,
                false,
            )],
            ..Default::default()
        })
        .collect();
    let bookmarks = vec![
        BookmarkEntry { title: "Chapter One".into(), level: 1, page_index: 0 },
        BookmarkEntry { title: "10".into(), level: 2, page_index: 1 },
        BookmarkEntry { title: "TCP TIMERS".into(), level: 1, page_index: 1 },
        BookmarkEntry { title: "Chapter Two".into(), level: 1, page_index: 2 },
    ];
    let layout = reconstruct_pages_with_bookmarks(&pages, layout_ir::LayoutMode::Auto, &bookmarks);
    let headings: Vec<String> = layout
        .ast
        .blocks
        .iter()
        .filter_map(|b| match b {
            SemanticBlock::Heading { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(headings, vec!["Chapter One", "10 TCP TIMERS", "Chapter Two"]);
    assert!(headings.iter().all(|h| h.trim() != "10"), "{headings:?}");
    let doc = ast_to_book_document(&layout.ast, "TCP Book", "en", Vec::new());
    assert_eq!(doc.chapters.len(), 3, "{:?}", doc.chapters.iter().map(|c| &c.title).collect::<Vec<_>>());
    assert_eq!(doc.chapters[1].title, "10 TCP TIMERS");
    let bytes = EpubWriter::new().write_to_bytes(&doc).unwrap();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut nav = String::new();
    archive.by_name("OEBPS/nav.xhtml").unwrap().read_to_string(&mut nav).unwrap();
    assert!(nav.contains("10 TCP TIMERS"), "{nav}");
    assert!(!nav.contains(">10</a>"), "isolated number in nav: {nav}");
}

#[test]
fn golden_v122_t702_leaderless_toc_entries_never_invert_page_numbers() {
    use core_pipeline::epub_writer::EpubWriter;
    use core_pipeline::layout_bridge::ast_to_book_document;

    let mut elements = Vec::new();
    for i in 0..8 {
        let y = 0.12 + i as f32 * 0.035;
        elements.push(v121_span(
            &format!("18.{} Network layer topic", i + 1),
            0.10,
            y,
            0.55,
            y + 16.0 / 800.0,
            12.0,
            false,
        ));
        elements.push(v121_span(
            &format!("{}", 705 + i),
            0.82,
            y + 4.0 / 800.0,
            0.90,
            y + 20.0 / 800.0,
            12.0,
            false,
        ));
    }
    let page = PageIR {
        page_index: 0,
        width_pt: 600.0,
        height_pt: 800.0,
        elements,
        ..Default::default()
    };
    let ast = reconstruct_pages(&[page], layout_ir::LayoutMode::Auto).ast;
    let entries: Vec<(String, String)> = ast
        .blocks
        .iter()
        .filter_map(|b| match b {
            SemanticBlock::TocEntry { title, page_label, .. } => {
                Some((title.clone(), page_label.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(entries.len(), 8, "{:?}", ast.blocks);
    let doc = ast_to_book_document(&ast, "Leaderless TOC", "en", Vec::new());
    let bytes = EpubWriter::new().write_to_bytes(&doc).unwrap();
    let chapters = epub_chapters_from_bytes(&bytes);
    let html = &chapters[0].1;
    assert_eq!(html.matches("<p class=\"toc-entry\">").count(), 8, "{html}");
    for (i, (title, label)) in entries.iter().enumerate() {
        assert_eq!(title, &format!("18.{} Network layer topic", i + 1));
        assert_eq!(label, &format!("{}", 705 + i));
        let expected = format!(
            "<p class=\"toc-entry\"><span class=\"toc-title\">{}</span><span class=\"toc-page\">{}</span></p>",
            title, label
        );
        assert!(html.contains(&expected), "missing aligned row {expected}: {html}");
    }
    assert!(
        !html.contains("toc-page\">705</span><span class=\"toc-title\">"),
        "page number inverted before title: {html}"
    );
}

#[test]
fn golden_v122_print_toc_entries_link_to_matching_chapter_files() {
    use core_pipeline::epub_writer::EpubWriter;
    use core_pipeline::layout_bridge::ast_to_book_document;
    use layout_ir::{DocumentAST, ParagraphKind};

    let ast = DocumentAST {
        page_count: 2,
        bookmarks: Vec::new(),
        blocks: vec![
            SemanticBlock::Heading {
                level: 1,
                text: "10 TCP TIMERS".into(),
                page_idx: 0,
            },
            SemanticBlock::Paragraph {
                text: "Timer chapter body.".into(),
                kind: ParagraphKind::Prose,
            },
            SemanticBlock::TocEntry {
                title: "TCP TIMERS".into(),
                page_label: "10".into(),
                target_chapter: None,
            },
            SemanticBlock::Heading {
                level: 1,
                text: "2 Memory".into(),
                page_idx: 1,
            },
            SemanticBlock::Paragraph {
                text: "Memory chapter body.".into(),
                kind: ParagraphKind::Prose,
            },
            SemanticBlock::TocEntry {
                title: "Memory".into(),
                page_label: "2".into(),
                target_chapter: None,
            },
        ],
    };
    let doc = ast_to_book_document(&ast, "Linkable TOC", "en", Vec::new());
    let bytes = EpubWriter::new().write_to_bytes(&doc).unwrap();
    let chapters = epub_chapters_from_bytes(&bytes);
    assert_eq!(chapters.len(), 2, "{chapters:?}");
    assert!(
        chapters[0].1.contains("<a href=\"chapter-0001.xhtml\">TCP TIMERS</a>"),
        "{}",
        chapters[0].1
    );
    // The second TOC entry is in chapter 2 and links to chapter 2.
    assert!(
        chapters[1].1.contains("<a href=\"chapter-0002.xhtml\">Memory</a>"),
        "{}",
        chapters[1].1
    );
}

#[test]
fn synthetic_page_ir_example_is_well_formed() {
    let page = synthetic_two_column_page(0);
    assert!(!page.elements.is_empty());
    for span in page.spans() {
        assert!(span.bbox.x0 >= 0.0 && span.bbox.x1 <= 1.0);
        assert!(span.bbox.y0 >= 0.0 && span.bbox.y1 <= 1.0);
    }
}
