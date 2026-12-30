//! Visual debug overlays for Layout IR pages (`--dump-debug-pages`).
//!
//! Each page is rasterized into a PNG image with:
//! * text line bounding boxes and their reading-order index;
//! * image regions (green outlines);
//! * vector rule lines (orange) and fill boxes (purple);
//! * footnote lines (magenta).

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use image::{ImageEncoder, Rgb, RgbImage};
use layout_ir::{LineOrientation, LayoutMode, PageIR};

use crate::error::{PipelineError, Result};

type Color = [u8; 3];

const WHITE: Color = [255, 255, 255];
const TEXT: Color = [30, 110, 220];
const TEXT_ORDER: Color = [210, 30, 30];
const IMAGE: Color = [20, 160, 70];
const RULE: Color = [230, 120, 20];
const FILL: Color = [150, 70, 200];
const FOOTNOTE: Color = [200, 40, 160];

/// Render a page to an in-memory RGB image (exposed for tests/tools).
pub fn render_debug_page(page: &PageIR, mode: LayoutMode) -> RgbImage {
    let width: u32 = 800;
    let aspect = if page.width_pt > 1.0 && page.height_pt > 1.0 {
        page.height_pt / page.width_pt
    } else {
        1.4
    };
    let height = ((width as f32 * aspect).round() as u32).clamp(200, 1600);
    let mut img = RgbImage::from_pixel(width, height, Rgb(WHITE));

    let px = |x: f32| -> i32 { (x.clamp(0.0, 1.0) * (width - 1) as f32).round() as i32 };
    let py = |y: f32| -> i32 { (y.clamp(0.0, 1.0) * (height - 1) as f32).round() as i32 };

    // Fill boxes first (background annotations), then images and rules.
    for fb in &page.fill_boxes {
        draw_rect(&mut img, px(fb.bbox.x0), py(fb.bbox.y0), px(fb.bbox.x1), py(fb.bbox.y1), FILL, 2);
    }
    for region in page.image_regions() {
        let x0 = px(region.bbox.x0);
        let y0 = py(region.bbox.y0);
        let x1 = px(region.bbox.x1);
        let y1 = py(region.bbox.y1);
        draw_rect(&mut img, x0, y0, x1, y1, IMAGE, 2);
        draw_diagonal(&mut img, x0, y0, x1, y1, IMAGE);
        draw_diagonal(&mut img, x0, y1, x1, y0, IMAGE);
    }
    for rule in &page.rule_lines {
        match rule.orientation {
            LineOrientation::Horizontal => {
                let y = py(rule.bbox.center_y());
                draw_rect(&mut img, px(rule.bbox.x0), y - 1, px(rule.bbox.x1), y + 1, RULE, 2);
            }
            LineOrientation::Vertical => {
                let x = px(rule.bbox.center_x());
                draw_rect(&mut img, x - 1, py(rule.bbox.y0), x + 1, py(rule.bbox.y1), RULE, 2);
            }
        }
    }

    // Physical lines in reading order.
    let lines = layout_ir::sort_page(page, mode);
    for (idx, line) in lines.iter().enumerate() {
        let color = if line.is_footnote { FOOTNOTE } else { TEXT };
        let x0 = px(line.bbox.x0);
        let y0 = py(line.bbox.y0);
        let x1 = px(line.bbox.x1);
        let y1 = py(line.bbox.y1);
        draw_rect(&mut img, x0, y0, x1, y1, color, 1);
        // Reading-order index drawn at the top-left inside the line box.
        draw_number(&mut img, x0 + 2, y0 + 2, idx + 1, TEXT_ORDER, 2);
        if line.is_margin_note {
            // Side-column marker: short purple tick on the left edge.
            draw_rect(&mut img, x0.saturating_sub(3), y0, x0, y1, FILL, 2);
        }
    }
    img
}

/// Write one PNG per page into `dir`, named `page_0001_debug.png` etc.
///
/// All files are written atomically (`*.tmp` → fsync → rename).
pub fn dump_debug_pages(dir: &Path, mode: LayoutMode, pages: &[PageIR]) -> Result<Vec<PathBuf>> {
    if dir.as_os_str().is_empty() {
        return Err(PipelineError::Epub("调试页面输出目录为空".to_string()));
    }
    fs::create_dir_all(dir)?;
    let mut written = Vec::with_capacity(pages.len());
    for (idx, page) in pages.iter().enumerate() {
        let img = render_debug_page(page, mode);
        let mut png: Vec<u8> = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        encoder
            .write_image(
                img.as_raw(),
                img.width(),
                img.height(),
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|e| PipelineError::Epub(format!("编码调试 PNG 失败: {e}")))?;
        let final_path = dir.join(format!("page_{:04}_debug.png", idx + 1));
        let tmp_path = dir.join(format!(
            ".page_{:04}_debug.{}.tmp",
            idx + 1,
            std::process::id()
        ));
        let write_result = (|| -> Result<()> {
            let mut file = fs::File::create(&tmp_path)?;
            file.write_all(&png)?;
            file.sync_all()?;
            fs::rename(&tmp_path, &final_path)?;
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&tmp_path);
        }
        write_result?;
        written.push(final_path);
    }
    Ok(written)
}

fn put_pixel(img: &mut RgbImage, x: i32, y: i32, color: Color) {
    if x < 0 || y < 0 {
        return;
    }
    let (x, y) = (x as u32, y as u32);
    if x < img.width() && y < img.height() {
        img.put_pixel(x, y, Rgb(color));
    }
}

fn draw_rect(img: &mut RgbImage, x0: i32, y0: i32, x1: i32, y1: i32, color: Color, thickness: i32) {
    let (left, right) = if x0 <= x1 { (x0, x1) } else { (x1, x0) };
    let (top, bottom) = if y0 <= y1 { (y0, y1) } else { (y1, y0) };
    let t = thickness.max(1);
    for dx in 0..t {
        for x in left..=right {
            put_pixel(img, x, top + dx, color);
            put_pixel(img, x, bottom - dx, color);
        }
        for y in top..=bottom {
            put_pixel(img, left + dx, y, color);
            put_pixel(img, right - dx, y, color);
        }
    }
}

fn draw_diagonal(img: &mut RgbImage, x0: i32, y0: i32, x1: i32, y1: i32, color: Color) {
    let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
    for i in 0..=steps {
        let x = x0 + (x1 - x0) * i / steps;
        let y = y0 + (y1 - y0) * i / steps;
        put_pixel(img, x, y, color);
    }
}

/// 5x7 bitmap digits, one byte per row (bits 4..0 left-to-right).
const DIGITS: [[u8; 7]; 10] = [
    [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
    [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
    [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
    [0b11110, 0b00001, 0b00001, 0b01110, 0b00001, 0b00001, 0b11110],
    [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
    [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
    [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
    [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
    [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
    [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
];

fn draw_number(img: &mut RgbImage, x: i32, y: i32, mut value: usize, color: Color, scale: i32) {
    let mut digits = Vec::new();
    if value == 0 {
        digits.push(0usize);
    }
    while value > 0 {
        digits.push(value % 10);
        value /= 10;
    }
    digits.reverse();
    let mut cursor_x = x;
    for d in digits {
        let glyph = &DIGITS[d.min(9)];
        for (row, bits) in glyph.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            put_pixel(
                                img,
                                cursor_x + col * scale + sx,
                                y + row as i32 * scale + sy,
                                color,
                            );
                        }
                    }
                }
            }
        }
        cursor_x += 6 * scale;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use layout_ir::{
        ExtractSource, FillBox, ImageRegion, NormRect, RawElement, RuleLine, TextSpan,
    };

    fn sample_page() -> PageIR {
        PageIR {
            page_index: 0,
            width_pt: 600.0,
            height_pt: 800.0,
            elements: vec![
                RawElement::TextSpan(TextSpan {
                    text: "First line".into(),
                    bbox: NormRect::new(0.1, 0.1, 0.8, 0.13),
                    font_size: 12.0,
                    is_bold: false,
                    is_monospace: false,
                    font_name: "Times".into(),
                    source: ExtractSource::Vector,
                }),
                RawElement::TextSpan(TextSpan {
                    text: "Second line".into(),
                    bbox: NormRect::new(0.1, 0.15, 0.8, 0.18),
                    font_size: 12.0,
                    is_bold: false,
                    is_monospace: false,
                    font_name: "Times".into(),
                    source: ExtractSource::Vector,
                }),
                RawElement::ImageRegion(ImageRegion {
                    bbox: NormRect::new(0.2, 0.4, 0.6, 0.6),
                    image_id: "img-1".into(),
                }),
            ],
            rule_lines: vec![RuleLine {
                bbox: NormRect::new(0.1, 0.3, 0.9, 0.302),
                orientation: LineOrientation::Horizontal,
            }],
            fill_boxes: vec![FillBox {
                bbox: NormRect::new(0.15, 0.65, 0.85, 0.75),
                has_border: true,
                is_shaded: true,
            }],
        }
    }

    #[test]
    fn renders_overlays_with_non_white_pixels_in_expected_colors() {
        let page = sample_page();
        let img = render_debug_page(&page, LayoutMode::Auto);
        assert_eq!(img.width(), 800);
        assert_eq!(img.height(), 1067);
        let has_color = |target: Color| {
            img.pixels()
                .any(|p| p.0[0] == target[0] && p.0[1] == target[1] && p.0[2] == target[2])
        };
        assert!(has_color(TEXT), "text line boxes missing");
        assert!(has_color(TEXT_ORDER), "reading order numbers missing");
        assert!(has_color(IMAGE), "image outline missing");
        assert!(has_color(RULE), "vector rule missing");
        assert!(has_color(FILL), "fill box missing");
    }

    #[test]
    fn dump_debug_pages_writes_pngs_atomically() {
        let dir = std::env::temp_dir().join(format!(
            "coni-debug-pages-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let pages = vec![sample_page(), sample_page()];
        let paths = dump_debug_pages(&dir, LayoutMode::Auto, &pages).unwrap();
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[0].file_name().unwrap(), "page_0001_debug.png");
        assert_eq!(paths[1].file_name().unwrap(), "page_0002_debug.png");
        for path in &paths {
            let bytes = fs::read(path).unwrap();
            assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
            let decoded = image::load_from_memory(&bytes).unwrap();
            assert_eq!(decoded.width(), 800);
        }
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}
