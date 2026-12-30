//! Top toolbar (global mode, file/output selection, run controls) and the
//! first-use OCR model download dialog.

use core_pipeline::model::ConversionMode;
use core_pipeline::model_mgr::default_model_dir;
use nsh_core::prelude::*;

use super::{action_button, colors, progress_bar};
use crate::app::UiState;
use crate::state::human_size;

fn mode_label(mode: ConversionMode) -> &'static str {
    match mode {
        ConversionMode::Auto => "自动混合",
        ConversionMode::ForceText => "强制文本",
        ConversionMode::ForceOcr => "强制 OCR",
    }
}

fn mode_button(state: Signal<UiState>, mode: ConversionMode) -> View {
    let selected = state.with(|s| s.settings.mode == mode);
    let label = mode_label(mode);
    if selected {
        action_button(label, colors::ACCENT, colors::PANEL, None, move || {
            state.with(|_| {})
        })
    } else {
        action_button(
            label,
            colors::PANEL_ALT,
            colors::TEXT,
            Some(colors::BORDER),
            move || {
                state.update(|s| {
                    s.settings.mode = mode;
                });
            },
        )
    }
}

/// Build the toolbar (two rows).
pub fn build(state: Signal<UiState>, s: &UiState) -> View {
    let running = s.worker_running;
    let model_ready = s.model_info.ready;
    let model_summary = s.model_info.summary.clone();
    let output_text = match s.settings.output_dir.as_deref() {
        Some(dir) if !dir.trim().is_empty() => format!("输出到: {dir}"),
        _ => match core_pipeline::model::default_output_dir() {
            Some(dir) => format!("输出到: {} (默认下载目录)", dir.display()),
            None => "默认: 与源 PDF 所在目录相同 (点击选择输出目录)".to_string(),
        },
    };

    // Mode segmented control.
    let seg = view()
        .flex_row()
        .gap(px(4.0))
        .child(mode_button(state, ConversionMode::Auto))
        .child(mode_button(state, ConversionMode::ForceText))
        .child(mode_button(state, ConversionMode::ForceOcr));

    let add_btn = action_button("添加 PDF", colors::PANEL, colors::ACCENT, Some(colors::ACCENT), move || {
        spawn(async move {
            let answer = file_dialog()
                .title("选择 PDF 文件")
                .filter(FileFilter::new("PDF 文件", ["pdf"]))
                .open_files()
                .await;
            if let Ok(paths) = answer {
                if !paths.is_empty() {
                    state.update(|s| s.add_paths(&paths));
                }
            }
        });
    });

    let start_label = if running { "正在转换…" } else { "开始转换" };
    let start_btn = action_button(
        start_label,
        if running { colors::ACCENT_SOFT } else { colors::ACCENT },
        if running { colors::MUTED } else { colors::PANEL },
        None,
        move || {
            state.update(|s| s.start_batch());
        },
    );

    let (cancel_bg, cancel_fg, cancel_border) = if running {
        (colors::DANGER_SOFT, colors::DANGER, Some(colors::DANGER))
    } else {
        (colors::PANEL_ALT, colors::MUTED, Some(colors::BORDER))
    };
    let cancel_btn = action_button("取消", cancel_bg, cancel_fg, cancel_border, move || {
        state.update(|s| s.cancel_batch());
    });

    let (model_bg, model_fg) = if model_ready {
        (colors::SUCCESS_SOFT, colors::SUCCESS)
    } else {
        (colors::WARN_SOFT, colors::WARN)
    };
    let model_btn = action_button(
        model_summary,
        model_bg,
        model_fg,
        None,
        move || {
            state.update(|s| s.show_model_dialog = true);
        },
    );

    let output_btn = action_button(
        output_text,
        colors::PANEL_ALT,
        colors::TEXT,
        Some(colors::BORDER),
        move || {
            spawn(async move {
                let answer = file_dialog()
                    .title("选择输出目录")
                    .button_label("选择目录")
                    .open_folder()
                    .await;
                if let Ok(Some(dir)) = answer {
                    state.update(|s| {
                        s.settings.output_dir = Some(dir.to_string_lossy().into_owned());
                        s.status_message = format!("输出目录: {}", dir.display());
                    });
                }
            });
        },
    );

    let row1 = view()
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(seg)
        .child(add_btn)
        .child(start_btn)
        .child(cancel_btn)
        .child(view().flex_1())
        .child(model_btn);

    let row2 = view()
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(
            text("输出目录")
                .text_size(px(12.0))
                .text_color(colors::MUTED),
        )
        .child(output_btn);

    view()
        .w_full()
        .flex_col()
        .gap(px(8.0))
        .p(px(14.0))
        .bg(colors::PANEL)
        .border_color(colors::BORDER)
        .child(row1)
        .child(row2)
}

/// The modal OCR model download dialog, drawn as an overlay.
pub fn model_dialog(state: Signal<UiState>, s: &UiState) -> Overlay {
    let model_dir_text = format!("模型目录: {}", default_model_dir().display());
    let files: Vec<View> = if s.model_info.files.is_empty() {
        vec![view().child(
            text("正在检查模型文件…")
                .text_size(px(12.0))
                .text_color(colors::MUTED),
        )]
    } else {
        s.model_info
            .files
            .iter()
            .map(|(name, status)| {
                view()
                    .w_full()
                    .flex_row()
                    .justify_between()
                    .child(
                        text(name.clone())
                            .text_size(px(12.0))
                            .text_color(colors::TEXT),
                    )
                    .child(
                        text(status.clone())
                            .text_size(px(12.0))
                            .text_color(colors::MUTED),
                    )
            })
            .collect()
    };

    let downloading = s.download.active;
    let download_error = s.download.error.clone();
    let progress = s.download.overall_progress();
    let progress_text = if downloading {
        let total = s
            .download
            .total_bytes
            .map(|t| format!(" / {}", human_size(t)))
            .unwrap_or_default();
        format!(
            "{} ({}/{}) {}{}",
            s.download.file_name,
            s.download.file_index + 1,
            s.download.total_files,
            human_size(s.download.downloaded_bytes),
            total
        )
    } else {
        String::new()
    };

    let mut body = view()
        .flex_col()
        .gap(px(10.0))
        .child(
            text("正在准备 OCR 模型")
                .text_size(px(18.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors::TEXT),
        )
        .child(
            text("首次使用 OCR 识别前，需要下载内置的 PP-OCR 模型文件 (约 18 MB)。模型将保存在本机，识别全程离线进行。")
                .text_size(px(13.0))
                .text_color(colors::MUTED),
        )
        .child(
            text(model_dir_text)
                .text_size(px(12.0))
                .text_color(colors::MUTED),
        )
        .child(
            view()
                .w_full()
                .flex_col()
                .gap(px(6.0))
                .p(px(12.0))
                .rounded(px(8.0))
                .bg(colors::PANEL_ALT)
                .border(px(1.0))
                .border_color(colors::BORDER)
                .children(files),
        );

    if downloading {
        body = body
            .child(
                text(progress_text)
                    .text_size(px(12.0))
                    .text_color(colors::TEXT),
            )
            .child(progress_bar(progress, colors::ACCENT, 8.0));
    }
    if let Some(err) = download_error {
        body = body.child(
            text(format!("下载失败: {err}"))
                .text_size(px(12.0))
                .text_color(colors::DANGER),
        );
    }

    let download_label = if downloading { "正在下载…" } else { "下载模型" };
    let download_btn = action_button(
        download_label,
        if downloading { colors::ACCENT_SOFT } else { colors::ACCENT },
        if downloading { colors::MUTED } else { colors::PANEL },
        None,
        move || {
            state.update(|s| s.start_model_download());
        },
    );
    let close_btn = action_button(
        "关闭",
        colors::PANEL_ALT,
        colors::TEXT,
        Some(colors::BORDER),
        move || {
            state.update(|s| s.show_model_dialog = false);
        },
    );

    body = body.child(
        view()
            .w_full()
            .flex_row()
            .justify_end()
            .gap(px(8.0))
            .child(download_btn)
            .child(close_btn),
    );

    let card = view()
        .w(px(620.0))
        .max_w(relative(0.92))
        .p(px(22.0))
        .rounded(px(12.0))
        .bg(colors::PANEL)
        .border(px(1.0))
        .border_color(colors::BORDER)
        .child(body);

    overlay()
        .absolute()
        .inset(px(0.0))
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .bg(colors::OVERLAY)
        .child(card)
}
