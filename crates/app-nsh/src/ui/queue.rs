//! Left panel: batch conversion queue with live progress bars and badges.

use nsh_core::prelude::*;

use super::{colors, progress_bar};
use crate::app::UiState;
use crate::state::{QueueItem, TaskStatus};

fn badge_colors(status: &TaskStatus) -> (Rgba, Rgba) {
    match status {
        TaskStatus::Pending => (colors::PANEL_ALT, colors::MUTED),
        TaskStatus::Running => (colors::ACCENT_SOFT, colors::ACCENT),
        TaskStatus::Done => (colors::SUCCESS_SOFT, colors::SUCCESS),
        TaskStatus::Failed => (colors::DANGER_SOFT, colors::DANGER),
        TaskStatus::Cancelled => (colors::TRACK, colors::MUTED),
    }
}

fn row(state: Signal<UiState>, item: &QueueItem, selected: bool) -> View {
    let id = item.id.clone();
    let (bg, border) = if selected {
        (colors::SELECTED, colors::ACCENT)
    } else {
        (colors::PANEL_ALT, colors::BORDER)
    };
    let (badge_bg, badge_fg) = badge_colors(&item.status);
    let badge = item.status.badge_text();
    let progress = item.progress();
    let fill = match item.status {
        TaskStatus::Done => colors::SUCCESS,
        TaskStatus::Failed => colors::DANGER,
        _ => colors::ACCENT,
    };
    let detail = if let Some(err) = &item.error {
        err.clone()
    } else if item.total_pages > 0 {
        format!(
            "{}  {}/{} 页",
            item.stage, item.current_page, item.total_pages
        )
    } else if !item.stage.is_empty() {
        item.stage.clone()
    } else {
        item.path.to_string_lossy().into_owned()
    };
    let detail_color = if item.error.is_some() {
        colors::DANGER
    } else {
        colors::MUTED
    };

    view()
        .w_full()
        .flex_col()
        .gap(px(6.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .bg(bg)
        .border(px(1.0))
        .border_color(border)
        .active(|s| s.opacity(0.85))
        .on_press(move || {
            let id = id.clone();
            state.update(|s| s.select_task(id));
        })
        .child(
            view()
                .w_full()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    text(item.display_name.clone())
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(colors::TEXT),
                )
                .child(
                    view()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(10.0))
                        .bg(badge_bg)
                        .child(
                            text(badge)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(badge_fg),
                        ),
                ),
        )
        .child(
            text(detail)
                .text_size(px(11.0))
                .text_color(detail_color),
        )
        .child(progress_bar(progress, fill, 6.0))
}

/// Build the queue panel.
pub fn build(state: Signal<UiState>, s: &UiState) -> View {
    let total = s.queue.len();
    let done = s
        .queue
        .iter()
        .filter(|q| q.status == TaskStatus::Done)
        .count();
    let selected_id = s.selected.clone();

    let header = view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(14.0))
        .py(px(12.0))
        .child(
            text(format!("转换队列 ({total})"))
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors::TEXT),
        )
        .child(
            text(format!("已完成 {done}/{total}"))
                .text_size(px(12.0))
                .text_color(colors::MUTED),
        );

    let body: AnyElement = if s.queue.is_empty() {
        view()
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .child(
                text("拖拽 PDF 文件或文件夹到窗口\n或点击上方「添加 PDF」并开始")
                    .text_size(px(13.0))
                    .text_color(colors::MUTED)
                    .text_center(),
            )
            .into_element()
    } else {
        let rows: Vec<View> = s
            .queue
            .iter()
            .map(|item| {
                let is_sel = selected_id.as_deref() == Some(item.id.as_str());
                row(state, item, is_sel)
            })
            .collect();
        scroll()
            .w_full()
            .flex_1()
            .p(px(8.0))
            .gap(px(6.0))
            .children(rows)
            .into_element()
    };

    view()
        .w_full()
        .h_full()
        .flex_col()
        .rounded(px(10.0))
        .bg(colors::PANEL)
        .border(px(1.0))
        .border_color(colors::BORDER)
        .overflow_hidden()
        .child(header)
        .child(view().w_full().h(px(1.0)).bg(colors::BORDER))
        .child(body)
}
