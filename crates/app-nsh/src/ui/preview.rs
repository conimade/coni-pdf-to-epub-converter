//! Right panel: single-page thumbnail list with route badges and clickable
//! per-page route override tags.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::*;

use super::{colors, route_colors};
use crate::app::UiState;
use crate::state::{route_detail, route_label};

/// A single virtualized row: reacts to state changes for this page only.
fn page_row(state: Signal<UiState>, page_idx: usize) -> AnyElement {
    dynamic(move || {
        state.with(|s| {
            let Some(page) = s
                .preview
                .inspection
                .as_ref()
                .and_then(|i| i.pages.get(page_idx))
            else {
                return view().into_element();
            };
            let thumb = s.preview.thumbs.get(page_idx).and_then(|t| t.as_ref());
            render_page_row(
                state,
                page_idx,
                &page.effective_route,
                &page.auto_route,
                thumb,
            )
            .into_element()
        })
    })
}

fn render_page_row(
    state: Signal<UiState>,
    page_idx: usize,
    route: &core_pipeline::model::PageRoute,
    auto_route: &core_pipeline::model::PageRoute,
    thumb: Option<&crate::state::Thumb>,
) -> View {
    let (badge_bg, badge_fg) = route_colors(route);
    let label = route_label(route);
    let auto_text = if route == auto_route {
        format!("自动路由: {}", route_detail(auto_route))
    } else {
        format!(
            "手动覆写 (自动: {})",
            route_detail(auto_route)
        )
    };
    let detail = route_detail(route);

    let thumb_view: AnyElement = match thumb {
        Some(t) => image(ImageSrc::rgba(t.width, t.height, std::sync::Arc::clone(&t.rgba)))
            .w(px(108.0))
            .h(px(116.0))
            .object_fit(ResizeMode::Contain)
            .rounded(px(4.0))
            .bg(colors::PANEL_ALT)
            .into_element(),
        None => view()
            .w(px(108.0))
            .h(px(116.0))
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .bg(colors::PANEL_ALT)
            .child(
                text("加载中…")
                    .text_size(px(11.0))
                    .text_color(colors::MUTED),
            )
            .into_element(),
    };

    let badge = view()
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .bg(badge_bg)
        .active(|s| s.opacity(0.7))
        .on_press(move || {
            state.update(|s| s.click_page_route(page_idx));
        })
        .child(
            text(label)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(badge_fg),
        );

    view()
        .w_full()
        .flex_row()
        .items_center()
        .gap(px(14.0))
        .p(px(12.0))
        .rounded(px(8.0))
        .bg(colors::PANEL_ALT)
        .border(px(1.0))
        .border_color(colors::BORDER)
        .child(thumb_view)
        .child(
            view()
                .flex_1()
                .flex_col()
                .gap(px(4.0))
                .child(
                    text(format!("第 {} 页", page_idx + 1))
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(colors::TEXT),
                )
                .child(
                    text(detail)
                        .text_size(px(12.0))
                        .text_color(colors::TEXT),
                )
                .child(
                    text(auto_text)
                        .text_size(px(11.0))
                        .text_color(colors::MUTED),
                )
                .child(
                    text("点击右侧标签可切换该页路由并重新转换")
                        .text_size(px(11.0))
                        .text_color(colors::MUTED),
                ),
        )
        .child(badge)
}

/// Build the preview panel.
pub fn build(state: Signal<UiState>, s: &UiState) -> View {
    let Some(item) = s.selected_item() else {
        return view()
            .w_full()
            .h_full()
            .flex_col()
            .rounded(px(10.0))
            .bg(colors::PANEL)
            .border(px(1.0))
            .border_color(colors::BORDER)
            .overflow_hidden()
            .child(
                view()
                    .w_full()
                    .px(px(14.0))
                    .py(px(12.0))
                    .child(
                        text("单页预览")
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(colors::TEXT),
                    ),
            )
            .child(view().w_full().h(px(1.0)).bg(colors::BORDER))
            .child(
                view()
                    .w_full()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .p(px(24.0))
                    .child(
                        text("请在左侧选择一个 PDF 文件\n这里将预览每页缩略图与自动路由结果")
                            .text_size(px(13.0))
                            .text_color(colors::MUTED)
                            .text_center(),
                    ),
            );
    };

    let title = s
        .preview
        .inspection
        .as_ref()
        .map(|i| i.title.clone())
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| item.display_name.clone());
    let total_text = s
        .preview
        .inspection
        .as_ref()
        .map(|i| format!("共 {} 页", i.page_count))
        .unwrap_or_default();

    let header = view()
        .w_full()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(14.0))
        .py(px(12.0))
        .gap(px(10.0))
        .child(
            text(title)
                .text_size(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(colors::TEXT),
        )
        .child(
            text(total_text)
                .text_size(px(12.0))
                .text_color(colors::MUTED),
        );

    let body: AnyElement = if let Some(err) = &s.preview.error {
        view()
            .w_full()
            .flex_1()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .child(
                text(format!("无法预览该 PDF: {err}"))
                    .text_size(px(13.0))
                    .text_color(colors::DANGER)
                    .text_center(),
            )
            .into_element()
    } else if let Some(inspection) = &s.preview.inspection {
        let page_count = inspection.pages.len();
        let task_id = s.preview.task_id.clone();
        list(page_count, move |at| page_row(state, at.index()))
            .w_full()
            .flex_1()
            .content_padding(px(8.0))
            .row_gap(px(8.0))
            .estimated_item_size(px(150.0))
            .on_viewable_items_change(move |items: &ViewableItems| {
                if let Some((first, last)) = items.viewable {
                    let task_id = task_id.clone();
                    state.with(|s| s.request_thumbnails(&task_id, first, last));
                }
            })
            .into_element()
    } else {
        view()
            .w_full()
            .flex_1()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .child(
                text("正在分析 PDF 页面路由…")
                    .text_size(px(13.0))
                    .text_color(colors::MUTED),
            )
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
