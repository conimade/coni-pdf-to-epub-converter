//! Top toolbar (global mode, file/output selection, run controls) and the
//! first-use OCR model download dialog.

use core_pipeline::model::ConversionMode;
use core_pipeline::model_mgr::default_model_dir;
use windows::Win32::Foundation::RECT;

use super::{colors, inset, rect, width, Fonts, Layout, Painter};
use crate::app::App;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolbarHit {
    Mode(ConversionMode),
    AddPdf,
    Start,
    Cancel,
    OpenModelDialog,
    OutputDir,
    ModelDownload,
    ModelClose,
}

pub fn hit(app: &App, layout: &Layout, x: i32, y: i32) -> Option<ToolbarHit> {
    if app.show_model_dialog {
        if super::contains(&layout.dialog_download, x, y) {
            return Some(ToolbarHit::ModelDownload);
        }
        if super::contains(&layout.dialog_close, x, y) {
            return Some(ToolbarHit::ModelClose);
        }
        return None;
    }
    if super::contains(&layout.mode_auto, x, y) {
        return Some(ToolbarHit::Mode(ConversionMode::Auto));
    }
    if super::contains(&layout.mode_text, x, y) {
        return Some(ToolbarHit::Mode(ConversionMode::ForceText));
    }
    if super::contains(&layout.mode_ocr, x, y) {
        return Some(ToolbarHit::Mode(ConversionMode::ForceOcr));
    }
    if super::contains(&layout.btn_add, x, y) {
        return Some(ToolbarHit::AddPdf);
    }
    if super::contains(&layout.btn_start, x, y) {
        return Some(ToolbarHit::Start);
    }
    if super::contains(&layout.btn_cancel, x, y) {
        return Some(ToolbarHit::Cancel);
    }
    if super::contains(&layout.btn_model, x, y) {
        return Some(ToolbarHit::OpenModelDialog);
    }
    if super::contains(&layout.btn_output, x, y) {
        return Some(ToolbarHit::OutputDir);
    }
    None
}

fn button(
    p: &Painter,
    r: RECT,
    label: &str,
    bg: windows::Win32::Foundation::COLORREF,
    fg: windows::Win32::Foundation::COLORREF,
    border: Option<windows::Win32::Foundation::COLORREF>,
    font: &windows::Win32::Graphics::Gdi::HFONT,
    radius: i32,
) {
    p.round_rect(r, radius, bg, border);
    p.text_center_vcenter(label, r, fg, font);
}

pub fn draw(app: &App, p: &Painter, layout: &Layout, fonts: &Fonts) {
    let s = layout.scale;
    p.fill(layout.toolbar, colors::PANEL);
    p.hline(
        layout.toolbar.left,
        layout.toolbar.right,
        layout.toolbar.bottom - 1,
        colors::BORDER,
    );

    // Mode segmented control.
    let modes = [
        (layout.mode_auto, ConversionMode::Auto, "自动混合"),
        (layout.mode_text, ConversionMode::ForceText, "强制文本"),
        (layout.mode_ocr, ConversionMode::ForceOcr, "强制 OCR"),
    ];
    for (r, mode, label) in modes {
        if app.settings.mode == mode {
            button(p, r, label, colors::ACCENT, colors::PANEL, None, &fonts.bold_small, (6.0 * s) as i32);
        } else {
            button(
                p,
                r,
                label,
                colors::PANEL_ALT,
                colors::TEXT,
                Some(colors::BORDER),
                &fonts.normal,
                (6.0 * s) as i32,
            );
        }
    }

    // Action buttons.
    button(
        p,
        layout.btn_add,
        "添加 PDF",
        colors::PANEL,
        colors::ACCENT,
        Some(colors::ACCENT),
        &fonts.button,
        (6.0 * s) as i32,
    );
    let start_bg = if app.worker_running {
        colors::ACCENT_SOFT
    } else {
        colors::ACCENT
    };
    let start_fg = if app.worker_running {
        colors::MUTED
    } else {
        colors::PANEL
    };
    button(
        p,
        layout.btn_start,
        "开始转换",
        start_bg,
        start_fg,
        None,
        &fonts.button,
        (6.0 * s) as i32,
    );
    let (cancel_bg, cancel_fg, cancel_border) = if app.worker_running {
        (
            colors::DANGER_SOFT,
            colors::DANGER,
            Some(colors::DANGER),
        )
    } else {
        (colors::PANEL_ALT, colors::MUTED, Some(colors::BORDER))
    };
    button(
        p,
        layout.btn_cancel,
        "取消",
        cancel_bg,
        cancel_fg,
        cancel_border,
        &fonts.button,
        (6.0 * s) as i32,
    );

    // Model status pill (click opens model dialog).
    let (mbg, mfg) = if app.model_info.ready {
        (colors::SUCCESS_SOFT, colors::SUCCESS)
    } else {
        (colors::WARN_SOFT, colors::WARN)
    };
    button(
        p,
        layout.btn_model,
        &app.model_info.summary,
        mbg,
        mfg,
        None,
        &fonts.small,
        (17.0 * s) as i32,
    );

    // Output directory row.
    let row2 = layout.btn_output;
    p.text_left_vcenter(
        "输出目录",
        rect(
            layout.output_label_x,
            row2.top,
            (row2.left - layout.output_label_x).max(0),
            super::height(&row2),
        ),
        colors::MUTED,
        &fonts.normal,
    );
    let out_text = match app.settings.output_dir.as_deref() {
        Some(dir) if !dir.trim().is_empty() => format!("输出到：{dir}"),
        _ => "默认：与源 PDF 所在目录相同（点击选择输出目录）".to_string(),
    };
    button(
        p,
        layout.btn_output,
        &out_text,
        colors::PANEL_ALT,
        colors::TEXT,
        Some(colors::BORDER),
        &fonts.normal,
        (6.0 * s) as i32,
    );
}

pub fn draw_model_dialog(app: &App, p: &Painter, layout: &Layout, fonts: &Fonts) {
    let s = layout.scale;
    // Dim background (opaque light gray veil) and dialog card.
    p.fill(rect(0, 0, layout.width, layout.height), colors::OVERLAY);
    let shadow = rect(layout.dialog.left + (3.0 * s) as i32, layout.dialog.top + (4.0 * s) as i32, width(&layout.dialog), super::height(&layout.dialog));
    p.round_rect(shadow, (12.0 * s) as i32, colors::BORDER, None);
    p.round_rect(layout.dialog, (12.0 * s) as i32, colors::PANEL, Some(colors::BORDER));

    let m = (22.0 * s) as i32;
    let x = layout.dialog.left + m;
    let w = width(&layout.dialog) - m * 2;
    let mut y = layout.dialog.top + (18.0 * s) as i32;
    p.text_left_vcenter(
        "下载离线 OCR 模型",
        rect(x, y, w, (30.0 * s) as i32),
        colors::TEXT,
        &fonts.title,
    );
    y += (38.0 * s) as i32;
    p.text_wrapped(
        "首次使用 OCR 识别前，需要下载离线 PP-OCR 模型文件（约 18 MB）。模型仅保存在本机，所有识别完全离线进行。",
        rect(x, y, w, (40.0 * s) as i32),
        colors::MUTED,
        &fonts.normal,
    );
    y += (48.0 * s) as i32;
    let dir_text = format!("模型目录：{}", default_model_dir().display());
    p.text_left_vcenter(
        &dir_text,
        rect(x, y, w, (20.0 * s) as i32),
        colors::MUTED,
        &fonts.small,
    );
    y += (26.0 * s) as i32;

    // File list card.
    let list_h = (app.model_info.files.len() as i32).max(1) * (26.0 * s) as i32
        + (14.0 * s) as i32;
    let list_r = rect(x, y, w, list_h);
    p.round_rect(list_r, (8.0 * s) as i32, colors::PANEL_ALT, Some(colors::BORDER));
    if app.model_info.files.is_empty() {
        p.text_left_vcenter(
            "正在检查模型文件…",
            inset(list_r, (12.0 * s) as i32, 0),
            colors::MUTED,
            &fonts.small,
        );
    } else {
        let mut row_y = list_r.top + (7.0 * s) as i32;
        for (name, status) in &app.model_info.files {
            let row = rect(
                list_r.left + (12.0 * s) as i32,
                row_y,
                width(&list_r) - (24.0 * s) as i32,
                (26.0 * s) as i32,
            );
            p.text_left_vcenter(name, row, colors::TEXT, &fonts.small);
            let color = if status.starts_with("已就绪") {
                colors::SUCCESS
            } else if status.contains("损坏") {
                colors::DANGER
            } else {
                colors::WARN
            };
            p.text_right_vcenter(status, row, color, &fonts.small);
            row_y += (26.0 * s) as i32;
        }
    }
    y += list_h + (14.0 * s) as i32;

    // Download progress / error area.
    let info_h = (54.0 * s) as i32;
    let info_r = rect(x, y, w, info_h);
    if app.download.active {
        let overall = app.download.overall_progress();
        let bar_r = rect(
            info_r.left,
            info_r.top + (4.0 * s) as i32,
            width(&info_r),
            (10.0 * s) as i32,
        );
        p.round_rect(bar_r, (5.0 * s) as i32, colors::TRACK, None);
        let fill_w = ((width(&bar_r) as f32) * overall) as i32;
        if fill_w > 0 {
            p.round_rect(
                rect(bar_r.left, bar_r.top, fill_w.max((10.0 * s) as i32), super::height(&bar_r)),
                (5.0 * s) as i32,
                colors::ACCENT,
                None,
            );
        }
        let dl = app.download.downloaded_bytes;
        let total = app
            .download
            .total_bytes
            .map(crate::state::human_size)
            .unwrap_or_else(|| "?".to_string());
        let label = format!(
            "正在下载 {} ({}/{})  {} / {}  · {:.0}%",
            app.download.file_name,
            app.download.file_index + 1,
            app.download.total_files.max(1),
            crate::state::human_size(dl),
            total,
            overall * 100.0
        );
        p.text_left_vcenter(
            &label,
            rect(info_r.left, info_r.top + (18.0 * s) as i32, width(&info_r), (22.0 * s) as i32),
            colors::TEXT,
            &fonts.small,
        );
    } else if let Some(err) = &app.download.error {
        p.text_wrapped(
            &format!("下载失败：{err}"),
            info_r,
            colors::DANGER,
            &fonts.small,
        );
    }

    // Buttons.
    let download_disabled = app.download.active;
    let dl_label = if app.download.active {
        "下载中…"
    } else if app.model_info.ready {
        "已就绪"
    } else if app.model_info.files.iter().any(|(_, s)| s.contains("损坏")) {
        "重新下载"
    } else {
        "一键下载"
    };
    let dl_bg = if download_disabled || app.model_info.ready {
        colors::ACCENT_SOFT
    } else {
        colors::ACCENT
    };
    let dl_fg = if download_disabled || app.model_info.ready {
        colors::MUTED
    } else {
        colors::PANEL
    };
    button(
        p,
        layout.dialog_download,
        dl_label,
        dl_bg,
        dl_fg,
        None,
        &fonts.button,
        (6.0 * s) as i32,
    );
    button(
        p,
        layout.dialog_close,
        "关闭",
        colors::PANEL,
        colors::TEXT,
        Some(colors::BORDER),
        &fonts.button,
        (6.0 * s) as i32,
    );

}
