//! NSH view builders shared by the toolbar, queue and preview panels.
//!
//! All panels are plain nsh views: layout is Taffy flexbox and painting is
//! done by `nsh-platform-windows` (Direct2D + DirectWrite). Event handlers
//! update the reactive [`UiState`](crate::app::UiState) signal.

pub mod preview;
pub mod queue;
pub mod toolbar;

use nsh_core::prelude::*;

/// Light palette shared by all panels (matches the original spec).
pub mod colors {
    use nsh_core::prelude::Rgba;
    use nsh_core::color::rgb;

    pub const BG: Rgba = rgb(0xf3f4f6);
    pub const PANEL: Rgba = rgb(0xffffff);
    pub const PANEL_ALT: Rgba = rgb(0xf9fafb);
    pub const BORDER: Rgba = rgb(0xe5e7eb);
    pub const TEXT: Rgba = rgb(0x1f2937);
    pub const MUTED: Rgba = rgb(0x6b7280);
    pub const ACCENT: Rgba = rgb(0x2563eb);
    pub const ACCENT_SOFT: Rgba = rgb(0xdbeafe);
    pub const SUCCESS: Rgba = rgb(0x16a34a);
    pub const SUCCESS_SOFT: Rgba = rgb(0xdcfce7);
    pub const DANGER: Rgba = rgb(0xdc2626);
    pub const DANGER_SOFT: Rgba = rgb(0xfee2e2);
    pub const WARN: Rgba = rgb(0xd97706);
    pub const WARN_SOFT: Rgba = rgb(0xfef3c7);
    pub const TRACK: Rgba = rgb(0xe5e7eb);
    pub const SELECTED: Rgba = rgb(0xeff6ff);
    pub const OVERLAY: Rgba = nsh_core::color::rgba(0xa0aab8cc);
}

/// A compact solid/outline button view.
pub fn action_button(
    label: impl Into<String>,
    bg: Rgba,
    fg: Rgba,
    border: Option<Rgba>,
    on_press: impl Fn() + 'static,
) -> View {
    let mut v = view()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .bg(bg)
        .items_center()
        .justify_center()
        .active(|s| s.opacity(0.7))
        .on_press(move || on_press());
    if let Some(b) = border {
        v = v.border(px(1.0)).border_color(b);
    }
    v.child(
        text(label.into())
            .text_size(px(13.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg),
    )
}

/// A thin horizontal progress bar (0.0..=1.0).
pub fn progress_bar(value: f32, fill: Rgba, height: f32) -> View {
    let fraction = value.clamp(0.0, 1.0);
    view()
        .w_full()
        .h(px(height))
        .rounded(px(height / 2.0))
        .bg(colors::TRACK)
        .overflow_hidden()
        .child(
            view()
                .w(relative(fraction))
                .h_full()
                .rounded(px(height / 2.0))
                .bg(fill),
        )
}

/// Convert a page-route into badge colors.
pub fn route_colors(route: &core_pipeline::model::PageRoute) -> (Rgba, Rgba) {
    use core_pipeline::model::PageRoute;
    match route {
        PageRoute::VectorText => (colors::ACCENT_SOFT, colors::ACCENT),
        PageRoute::OcrScan { .. } => (colors::WARN_SOFT, colors::WARN),
        PageRoute::ImagePage => (colors::SUCCESS_SOFT, colors::SUCCESS),
        PageRoute::Blank => (colors::TRACK, colors::MUTED),
    }
}
