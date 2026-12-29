//! Left panel: batch conversion queue with live progress bars and badges.

use windows::Win32::Foundation::RECT;

use super::{colors, rect, width, Fonts, Layout, Painter};
use crate::app::App;
use crate::state::{TaskStatus, QueueItem};

const ROW_HEIGHT: f32 = 80.0;
const ROW_GAP: f32 = 6.0;
const HEADER_HEIGHT: f32 = 42.0;

fn row_stride(layout: &Layout) -> i32 {
    ((ROW_HEIGHT + ROW_GAP) * layout.scale) as i32
}

fn list_rect(layout: &Layout) -> RECT {
    let pad = (8.0 * layout.scale) as i32;
    RECT {
        left: layout.queue.left + pad,
        top: layout.queue.top + ((HEADER_HEIGHT * layout.scale) as i32),
        right: layout.queue.right - pad,
        bottom: layout.queue.bottom - pad,
    }
}

pub fn content_height(app: &App, layout: &Layout) -> i32 {
    if app.queue.is_empty() {
        0
    } else {
        app.queue.len() as i32 * row_stride(layout) - ((ROW_GAP * layout.scale) as i32)
    }
}

pub fn max_scroll(app: &App, layout: &Layout) -> i32 {
    let list = list_rect(layout);
    (content_height(app, layout) - super::height(&list)).max(0)
}

/// Returns the task id of the clicked queue row, if any.
pub fn hit(app: &App, layout: &Layout, x: i32, y: i32) -> Option<String> {
    let list = list_rect(layout);
    if !super::contains(&list, x, y) {
        return None;
    }
    let rel = y - list.top + app.scroll_queue;
    if rel < 0 {
        return None;
    }
    let stride = row_stride(layout).max(1);
    let idx = (rel / stride) as usize;
    if idx >= app.queue.len() {
        return None;
    }
    let within = rel % stride;
    if within > (ROW_HEIGHT * layout.scale) as i32 {
        return None;
    }
    Some(app.queue[idx].id.clone())
}

pub fn draw(app: &App, p: &Painter, layout: &Layout, fonts: &Fonts) {
    let s = layout.scale;
    let panel = layout.queue;
    p.round_rect(panel, (10.0 * s) as i32, colors::PANEL, Some(colors::BORDER));

    let pad = (14.0 * s) as i32;
    let header = rect(
        panel.left + pad,
        panel.top + (8.0 * s) as i32,
        width(&panel) - pad * 2,
        (28.0 * s) as i32,
    );
    let done = app
        .queue
        .iter()
        .filter(|q| q.status == TaskStatus::Done)
        .count();
    p.text_left_vcenter(
        &format!("转换队列（{}）", app.queue.len()),
        header,
        colors::TEXT,
        &fonts.heading,
    );
    p.text_right_vcenter(
        &format!("已完成 {done}/{}", app.queue.len()),
        header,
        colors::MUTED,
        &fonts.small,
    );
    p.hline(
        panel.left,
        panel.right,
        panel.top + ((HEADER_HEIGHT * s) as i32),
        colors::BORDER,
    );

    let list = list_rect(layout);
    if app.queue.is_empty() {
        let r = rect(
            list.left + (8.0 * s) as i32,
            list.top + (super::height(&list) / 2 - (40.0 * s) as i32),
            width(&list) - (16.0 * s) as i32,
            (80.0 * s) as i32,
        );
        p.text(
            "拖拽 PDF 文件或文件夹到这里\n或点击上方「添加 PDF」开始",
            r,
            colors::MUTED,
            &fonts.normal,
            windows::Win32::Graphics::Gdi::DT_CENTER.0
                | windows::Win32::Graphics::Gdi::DT_WORDBREAK.0
                | windows::Win32::Graphics::Gdi::DT_NOPREFIX.0,
        );
        return;
    }

    let saved = p.clip(list);
    let stride = row_stride(layout);
    let row_h = (ROW_HEIGHT * s) as i32;
    let mut y = list.top - app.scroll_queue;
    for item in &app.queue {
        if y + row_h >= list.top && y <= list.bottom {
            let row = rect(list.left, y, width(&list), row_h);
            draw_row(app, p, row, item, fonts, s);
        }
        y += stride;
    }
    p.restore_clip(saved);

    // Thin scrollbar when needed.
    let max_s = max_scroll(app, layout);
    if max_s > 0 {
        let track_x = panel.right - (6.0 * s) as i32;
        let track = rect(track_x, list.top, (4.0 * s) as i32, super::height(&list));
        p.round_rect(track, (2.0 * s) as i32, colors::TRACK, None);
        let ratio = super::height(&list) as f32 / content_height(app, layout).max(1) as f32;
        let thumb_h = ((super::height(&list) as f32) * ratio).max((24.0 * s) as i32 as f32) as i32;
        let travel = (super::height(&list) - thumb_h).max(0);
        let scroll_ratio = app.scroll_queue as f32 / max_s as f32;
        let thumb_y = list.top + (travel as f32 * scroll_ratio) as i32;
        p.round_rect(rect(track_x, thumb_y, (4.0 * s) as i32, thumb_h), (2.0 * s) as i32, colors::MUTED, None);
    }
}

fn draw_row(app: &App, p: &Painter, row: RECT, item: &QueueItem, fonts: &Fonts, s: f32) {
    let selected = app.selected.as_deref() == Some(item.id.as_str());
    let (bg, border) = if selected {
        (colors::SELECTED, colors::ACCENT)
    } else {
        (colors::PANEL_ALT, colors::BORDER)
    };
    p.round_rect(row, (8.0 * s) as i32, bg, Some(border));

    let pad = (10.0 * s) as i32;
    let inner_w = width(&row) - pad * 2;

    // Title.
    p.text(
        &item.display_name,
        rect(row.left + pad, row.top + (6.0 * s) as i32, inner_w - (64.0 * s) as i32, (22.0 * s) as i32),
        colors::TEXT,
        &fonts.bold_small,
        windows::Win32::Graphics::Gdi::DT_LEFT.0
            | windows::Win32::Graphics::Gdi::DT_VCENTER.0
            | windows::Win32::Graphics::Gdi::DT_SINGLELINE.0
            | windows::Win32::Graphics::Gdi::DT_NOPREFIX.0
            | 0x8000,
    );

    // Status badge.
    let badge_w = (56.0 * s) as i32;
    let badge_h = (22.0 * s) as i32;
    let badge = rect(row.right - pad - badge_w, row.top + (6.0 * s) as i32, badge_w, badge_h);
    let (badge_bg, badge_fg) = match item.status {
        TaskStatus::Pending => (colors::TRACK, colors::MUTED),
        TaskStatus::Running => (colors::ACCENT_SOFT, colors::ACCENT),
        TaskStatus::Done => (colors::SUCCESS_SOFT, colors::SUCCESS),
        TaskStatus::Failed => (colors::DANGER_SOFT, colors::DANGER),
        TaskStatus::Cancelled => (colors::TRACK, colors::MUTED),
    };
    p.round_rect(badge, (11.0 * s) as i32, badge_bg, None);
    p.text_center_vcenter(item.status.badge_text(), badge, badge_fg, &fonts.tiny);

    // Progress bar.
    let bar_y = row.top + (36.0 * s) as i32;
    let bar_h = (6.0 * s) as i32;
    let bar = rect(row.left + pad, bar_y, inner_w, bar_h);
    p.round_rect(bar, bar_h / 2, colors::TRACK, None);
    let progress = if item.status == TaskStatus::Running {
        item.progress()
    } else {
        item.progress()
    };
    let fill_w = ((inner_w as f32) * progress) as i32;
    if fill_w > 0 {
        let color = match item.status {
            TaskStatus::Done => colors::SUCCESS,
            TaskStatus::Failed => colors::DANGER,
            _ => colors::ACCENT,
        };
        p.round_rect(
            rect(bar.left, bar.top, fill_w.max(bar_h), bar_h),
            bar_h / 2,
            color,
            None,
        );
    }

    // Status line.
    let detail = match item.status {
        TaskStatus::Running => {
            let stage = if item.stage.is_empty() {
                "转换中"
            } else {
                item.stage.as_str()
            };
            format!(
                "{} · {}/{} 页",
                stage,
                item.current_page,
                item.total_pages.max(item.current_page)
            )
        }
        TaskStatus::Done => {
            if item.warnings.is_empty() {
                item.output_path
                    .as_deref()
                    .map(|p| format!("已输出: {p}"))
                    .unwrap_or_else(|| "转换完成".to_string())
            } else {
                format!(
                    "完成（{} 条提示）{}",
                    item.warnings.len(),
                    item.output_path
                        .as_deref()
                        .map(|p| format!(" → {p}"))
                        .unwrap_or_default()
                )
            }
        }
        TaskStatus::Failed => item
            .error
            .clone()
            .unwrap_or_else(|| "转换失败".to_string()),
        TaskStatus::Cancelled => "已取消".to_string(),
        TaskStatus::Pending => {
            if item.overrides.is_empty() {
                "等待转换".to_string()
            } else {
                format!("等待转换 · {} 处单页覆写", item.overrides.len())
            }
        }
    };
    let detail_color = match item.status {
        TaskStatus::Failed => colors::DANGER,
        TaskStatus::Done => colors::SUCCESS,
        TaskStatus::Running => colors::TEXT,
        _ => colors::MUTED,
    };
    p.text_left_vcenter(
        &detail,
        rect(row.left + pad, row.top + (46.0 * s) as i32, inner_w, (22.0 * s) as i32),
        detail_color,
        &fonts.small,
    );
}
