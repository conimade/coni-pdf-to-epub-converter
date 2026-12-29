//! Right panel: single-page thumbnail list with route badges and clickable
//! per-page route override tags.

use core_pipeline::model::PageRoute;
use windows::Win32::Foundation::{COLORREF, RECT};

use super::{colors, rect, width, Fonts, Layout, Painter};
use crate::app::App;

const HEADER_HEIGHT: f32 = 56.0;
const ROW_HEIGHT: f32 = 132.0;
const ROW_GAP: f32 = 8.0;

fn row_stride(layout: &Layout) -> i32 {
    ((ROW_HEIGHT + ROW_GAP) * layout.scale) as i32
}

fn list_rect(layout: &Layout) -> RECT {
    let pad = (10.0 * layout.scale) as i32;
    RECT {
        left: layout.preview.left + pad,
        top: layout.preview.top + ((HEADER_HEIGHT * layout.scale) as i32),
        right: layout.preview.right - pad,
        bottom: layout.preview.bottom - pad,
    }
}

fn page_count(app: &App) -> usize {
    app.preview
        .inspection
        .as_ref()
        .map(|i| i.pages.len())
        .unwrap_or(0)
}

pub fn content_height(app: &App, layout: &Layout) -> i32 {
    let n = page_count(app);
    if n == 0 {
        0
    } else {
        n as i32 * row_stride(layout) - ((ROW_GAP * layout.scale) as i32)
    }
}

pub fn max_scroll(app: &App, layout: &Layout) -> i32 {
    let list = list_rect(layout);
    (content_height(app, layout) - super::height(&list)).max(0)
}

fn row_rect(layout: &Layout, list: RECT, index: usize, scroll: i32) -> RECT {
    let stride = row_stride(layout);
    let row_h = (ROW_HEIGHT * layout.scale) as i32;
    rect(
        list.left,
        list.top - scroll + index as i32 * stride,
        width(&list),
        row_h,
    )
}

fn thumb_box(layout: &Layout, row: RECT) -> RECT {
    let s = layout.scale;
    let pad = (12.0 * s) as i32;
    rect(
        row.left + pad,
        row.top + (11.0 * s) as i32,
        (108.0 * s) as i32,
        (super::height(&row) - (22.0 * s) as i32).max(0),
    )
}

fn tag_rect(layout: &Layout, row: RECT) -> RECT {
    let s = layout.scale;
    let w = (116.0 * s) as i32;
    let h = (30.0 * s) as i32;
    let pad = (12.0 * s) as i32;
    rect(row.right - pad - w, row.top + (12.0 * s) as i32, w, h)
}

/// Returns the page index whose route tag was clicked.
pub fn hit(app: &App, layout: &Layout, x: i32, y: i32) -> Option<usize> {
    let list = list_rect(layout);
    if !super::contains(&list, x, y) {
        return None;
    }
    let n = page_count(app);
    if n == 0 {
        return None;
    }
    let rel = y - list.top + app.scroll_preview;
    if rel < 0 {
        return None;
    }
    let stride = row_stride(layout).max(1);
    let idx = (rel / stride) as usize;
    if idx >= n {
        return None;
    }
    let row = row_rect(layout, list, idx, app.scroll_preview);
    if super::contains(&tag_rect(layout, row), x, y) {
        Some(idx)
    } else {
        None
    }
}

fn route_colors(route: &PageRoute) -> (COLORREF, COLORREF) {
    match route {
        PageRoute::VectorText => (colors::ACCENT_SOFT, colors::ACCENT),
        PageRoute::OcrScan { .. } => (colors::WARN_SOFT, colors::WARN),
        PageRoute::Blank => (colors::TRACK, colors::MUTED),
    }
}

pub fn draw(app: &App, p: &Painter, layout: &Layout, fonts: &Fonts) {
    let s = layout.scale;
    let panel = layout.preview;
    p.round_rect(panel, (10.0 * s) as i32, colors::PANEL, Some(colors::BORDER));

    let pad = (14.0 * s) as i32;
    let header = rect(
        panel.left + pad,
        panel.top + (8.0 * s) as i32,
        width(&panel) - pad * 2,
        (24.0 * s) as i32,
    );
    let Some(item) = app.selected_item() else {
        p.text_left_vcenter("单页预览", header, colors::TEXT, &fonts.heading);
        p.hline(
            panel.left,
            panel.right,
            panel.top + ((HEADER_HEIGHT * s) as i32),
            colors::BORDER,
        );
        let hint = rect(
            panel.left + (24.0 * s) as i32,
            panel.top + super::height(&panel) / 2 - (34.0 * s) as i32,
            width(&panel) - (48.0 * s) as i32,
            (68.0 * s) as i32,
        );
        p.text(
            "在左侧选择一个 PDF 文件\n即可预览每页缩略图与自动通道检测结果",
            hint,
            colors::MUTED,
            &fonts.normal,
            windows::Win32::Graphics::Gdi::DT_CENTER.0
                | windows::Win32::Graphics::Gdi::DT_WORDBREAK.0
                | windows::Win32::Graphics::Gdi::DT_NOPREFIX.0,
        );
        return;
    };

    let title = app
        .preview
        .inspection
        .as_ref()
        .map(|i| i.title.clone())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| item.display_name.clone());
    let total_text = app
        .preview
        .inspection
        .as_ref()
        .map(|i| format!("共 {} 页", i.page_count))
        .unwrap_or_default();
    p.text_left_vcenter(
        &title,
        rect(
            header.left,
            header.top,
            width(&header) - (110.0 * s) as i32,
            super::height(&header),
        ),
        colors::TEXT,
        &fonts.heading,
    );
    p.text_right_vcenter(
        &total_text,
        header,
        colors::MUTED,
        &fonts.small,
    );
    // Subtitle with routing hint.
    p.text_left_vcenter(
        "点击页面右侧标签可在 [文本解码] 与 [OCR识别] 之间切换，并自动重新转换",
        rect(
            panel.left + pad,
            panel.top + (32.0 * s) as i32,
            width(&panel) - pad * 2,
            (18.0 * s) as i32,
        ),
        colors::MUTED,
        &fonts.tiny,
    );
    p.hline(
        panel.left,
        panel.right,
        panel.top + ((HEADER_HEIGHT * s) as i32),
        colors::BORDER,
    );

    let list = list_rect(layout);
    if let Some(err) = &app.preview.error {
        p.text(
            &format!("无法预览：{err}"),
            rect(
                list.left + (8.0 * s) as i32,
                list.top + (20.0 * s) as i32,
                width(&list) - (16.0 * s) as i32,
                (60.0 * s) as i32,
            ),
            colors::DANGER,
            &fonts.normal,
            windows::Win32::Graphics::Gdi::DT_LEFT.0
                | windows::Win32::Graphics::Gdi::DT_WORDBREAK.0
                | windows::Win32::Graphics::Gdi::DT_NOPREFIX.0,
        );
        return;
    }
    let Some(inspection) = &app.preview.inspection else {
        p.text_center_vcenter(
            "正在分析页面类型，请稍候…",
            rect(list.left, list.top + (20.0 * s) as i32, width(&list), (40.0 * s) as i32),
            colors::MUTED,
            &fonts.normal,
        );
        return;
    };

    let saved = p.clip(list);
    let stride = row_stride(layout);
    let row_h = (ROW_HEIGHT * s) as i32;
    let mut y = list.top - app.scroll_preview;
    for (idx, page) in inspection.pages.iter().enumerate() {
        if y + row_h >= list.top && y <= list.bottom {
            let row = rect(list.left, y, width(&list), row_h);
            draw_page_row(app, p, layout, row, idx, page, item, fonts);
        }
        y += stride;
    }
    p.restore_clip(saved);

    // Scrollbar.
    let max_s = max_scroll(app, layout);
    if max_s > 0 {
        let track_x = panel.right - (6.0 * s) as i32;
        let track = rect(track_x, list.top, (4.0 * s) as i32, super::height(&list));
        p.round_rect(track, (2.0 * s) as i32, colors::TRACK, None);
        let ratio = super::height(&list) as f32 / content_height(app, layout).max(1) as f32;
        let thumb_h = ((super::height(&list) as f32) * ratio).max((24.0 * s) as i32 as f32) as i32;
        let travel = (super::height(&list) - thumb_h).max(0);
        let scroll_ratio = app.scroll_preview as f32 / max_s as f32;
        let thumb_y = list.top + (travel as f32 * scroll_ratio) as i32;
        p.round_rect(
            rect(track_x, thumb_y, (4.0 * s) as i32, thumb_h),
            (2.0 * s) as i32,
            colors::MUTED,
            None,
        );
    }
}

fn draw_page_row(
    app: &App,
    p: &Painter,
    layout: &Layout,
    row: RECT,
    idx: usize,
    page: &core_pipeline::pipeline::PageInspection,
    item: &crate::state::QueueItem,
    fonts: &Fonts,
) {
    let s = layout.scale;
    p.round_rect(row, (8.0 * s) as i32, colors::PANEL_ALT, Some(colors::BORDER));

    // Thumbnail box.
    let box_r = thumb_box(layout, row);
    p.round_rect(box_r, (6.0 * s) as i32, colors::PANEL, Some(colors::BORDER));
    if let Some(Some(thumb)) = app.preview.thumbs.get(idx) {
        let fit = fit_rect(
            box_r,
            thumb.width as i32,
            thumb.height as i32,
            (4.0 * s) as i32,
        );
        super::draw_thumb(p.hdc, thumb, fit);
    } else {
        p.text_center_vcenter("渲染中…", box_r, colors::MUTED, &fonts.tiny);
    }

    let tag = tag_rect(layout, row);
    let content_x = box_r.right + (14.0 * s) as i32;
    let content_w = (tag.left - (10.0 * s) as i32 - content_x).max(40);

    // Page number + manual marker.
    let title_r = rect(content_x, row.top + (14.0 * s) as i32, content_w, (24.0 * s) as i32);
    p.text_left_vcenter(&format!("第 {} 页", idx + 1), title_r, colors::TEXT, &fonts.bold_small);
    let is_manual = item.overrides.iter().any(|(i, _)| *i == idx);
    if is_manual {
        let manual_r = rect(
            title_r.left + (64.0 * s) as i32,
            row.top + (17.0 * s) as i32,
            (44.0 * s) as i32,
            (18.0 * s) as i32,
        );
        p.round_rect(manual_r, (9.0 * s) as i32, colors::ACCENT_SOFT, None);
        p.text_center_vcenter("手动", manual_r, colors::ACCENT, &fonts.tiny);
    }

    // Route tag button.
    let (bg, fg) = route_colors(&page.effective_route);
    p.round_rect(tag, (6.0 * s) as i32, bg, Some(fg));
    p.text_center_vcenter(
        crate::state::route_label(&page.effective_route),
        tag,
        fg,
        &fonts.bold_small,
    );

    // Route details.
    p.text_left_vcenter(
        &crate::state::route_detail(&page.effective_route),
        rect(
            content_x,
            row.top + (50.0 * s) as i32,
            (row.right - (12.0 * s) as i32 - content_x).max(40),
            (22.0 * s) as i32,
        ),
        colors::TEXT,
        &fonts.small,
    );
    let auto_text = format!("自动检测：{}", crate::state::route_label(&page.auto_route));
    p.text_left_vcenter(
        &auto_text,
        rect(
            content_x,
            row.top + (76.0 * s) as i32,
            (row.right - (12.0 * s) as i32 - content_x).max(40),
            (20.0 * s) as i32,
        ),
        colors::MUTED,
        &fonts.small,
    );
    if is_manual {
        p.text_left_vcenter(
            "已手动覆盖（点击右侧标签可继续切换）",
            rect(
                content_x,
                row.top + (98.0 * s) as i32,
                (row.right - (12.0 * s) as i32 - content_x).max(40),
                (18.0 * s) as i32,
            ),
            colors::ACCENT,
            &fonts.tiny,
        );
    }

}

/// Fit `img_w` x `img_h` inside `outer` (with padding) preserving aspect ratio.
fn fit_rect(outer: RECT, img_w: i32, img_h: i32, pad: i32) -> RECT {
    let avail_w = (width(&outer) - pad * 2).max(1);
    let avail_h = (super::height(&outer) - pad * 2).max(1);
    if img_w <= 0 || img_h <= 0 {
        return outer;
    }
    let scale = (avail_w as f32 / img_w as f32).min(avail_h as f32 / img_h as f32);
    let w = ((img_w as f32 * scale) as i32).max(1);
    let h = ((img_h as f32 * scale) as i32).max(1);
    rect(
        outer.left + (width(&outer) - w) / 2,
        outer.top + (super::height(&outer) - h) / 2,
        w,
        h,
    )
}
