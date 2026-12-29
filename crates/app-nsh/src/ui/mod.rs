//! Lightweight GDI renderer and layout: all panels are painted into an
//! off-screen bitmap (double buffering) and hit-tested from the same layout.

pub mod preview;
pub mod queue;
pub mod toolbar;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, DrawTextW, FillRect, LineTo, MoveToEx, RestoreDC,
    RoundRect, SaveDC, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DRAW_TEXT_FORMAT, DT_CENTER, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FF_DONTCARE, FW_BOLD,
    FW_NORMAL, FW_SEMIBOLD, FONT_WEIGHT, HDC, HFONT, OUT_DEFAULT_PRECIS, PS_SOLID, SRCCOPY,
    TRANSPARENT,
};

use crate::app::App;

pub const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    COLORREF(r | (g << 8) | (b << 16))
}

pub mod colors {
    use super::{rgb, COLORREF};
    pub const BG: COLORREF = rgb(243, 244, 246);
    pub const PANEL: COLORREF = rgb(255, 255, 255);
    pub const PANEL_ALT: COLORREF = rgb(249, 250, 251);
    pub const BORDER: COLORREF = rgb(229, 231, 235);
    pub const TEXT: COLORREF = rgb(31, 41, 55);
    pub const MUTED: COLORREF = rgb(107, 114, 128);
    pub const ACCENT: COLORREF = rgb(37, 99, 235);
    pub const ACCENT_SOFT: COLORREF = rgb(219, 234, 254);
    pub const SUCCESS: COLORREF = rgb(22, 163, 74);
    pub const SUCCESS_SOFT: COLORREF = rgb(220, 252, 231);
    pub const DANGER: COLORREF = rgb(220, 38, 38);
    pub const DANGER_SOFT: COLORREF = rgb(254, 226, 226);
    pub const WARN: COLORREF = rgb(217, 119, 6);
    pub const WARN_SOFT: COLORREF = rgb(254, 243, 199);
    pub const TRACK: COLORREF = rgb(229, 231, 235);
    pub const SELECTED: COLORREF = rgb(239, 246, 255);
    pub const OVERLAY: COLORREF = rgb(160, 170, 184);
}

pub fn rect(x: i32, y: i32, w: i32, h: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + w.max(0),
        bottom: y + h.max(0),
    }
}

pub fn inset(r: RECT, dx: i32, dy: i32) -> RECT {
    RECT {
        left: r.left + dx,
        top: r.top + dy,
        right: r.right - dx,
        bottom: r.bottom - dy,
    }
}

pub fn contains(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

pub fn width(r: &RECT) -> i32 {
    (r.right - r.left).max(0)
}

pub fn height(r: &RECT) -> i32 {
    (r.bottom - r.top).max(0)
}

/// GDI wrapper with simple, leak-free primitive drawing.
pub struct Painter {
    pub hdc: HDC,
}

impl Painter {
    pub fn new(hdc: HDC) -> Self {
        Self { hdc }
    }

    pub fn fill(&self, r: RECT, color: COLORREF) {
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        unsafe {
            let brush = CreateSolidBrush(color);
            FillRect(self.hdc, &r, brush);
            let _ = DeleteObject(brush);
        }
    }

    pub fn round_rect(&self, r: RECT, radius: i32, fill: COLORREF, border: Option<COLORREF>) {
        if r.right <= r.left || r.bottom <= r.top {
            return;
        }
        unsafe {
            let brush = CreateSolidBrush(fill);
            let pen_color = border.unwrap_or(fill);
            let pen = CreatePen(PS_SOLID, 1, pen_color);
            let old_brush = SelectObject(self.hdc, brush);
            let old_pen = SelectObject(self.hdc, pen);
            let _ = RoundRect(
                self.hdc,
                r.left,
                r.top,
                r.right,
                r.bottom,
                radius.max(1) * 2,
                radius.max(1) * 2,
            );
            SelectObject(self.hdc, old_brush);
            SelectObject(self.hdc, old_pen);
            let _ = DeleteObject(brush);
            let _ = DeleteObject(pen);
        }
    }

    pub fn hline(&self, x1: i32, x2: i32, y: i32, color: COLORREF) {
        unsafe {
            let pen = CreatePen(PS_SOLID, 1, color);
            let old = SelectObject(self.hdc, pen);
            let _ = MoveToEx(self.hdc, x1, y, None);
            let _ = LineTo(self.hdc, x2, y);
            SelectObject(self.hdc, old);
            let _ = DeleteObject(pen);
        }
    }

    /// Draw single-line text clipped/ellipsized inside `r`.
    pub fn text(&self, text: &str, r: RECT, color: COLORREF, font: &HFONT, flags: u32) {
        if text.is_empty() || r.right <= r.left || r.bottom <= r.top {
            return;
        }
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        let mut rc = r;
        unsafe {
            let old_font = SelectObject(self.hdc, *font);
            SetBkMode(self.hdc, TRANSPARENT);
            SetTextColor(self.hdc, color);
            let _ = DrawTextW(
                self.hdc,
                &mut wide,
                &mut rc,
                DRAW_TEXT_FORMAT(flags),
            );
            SelectObject(self.hdc, old_font);
        }
    }

    pub fn text_left_vcenter(&self, text: &str, r: RECT, color: COLORREF, font: &HFONT) {
        self.text(
            text,
            r,
            color,
            font,
            DT_LEFT.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0 | 0x8000, // DT_END_ELLIPSIS
        );
    }

    pub fn text_center_vcenter(&self, text: &str, r: RECT, color: COLORREF, font: &HFONT) {
        self.text(
            text,
            r,
            color,
            font,
            DT_CENTER.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0,
        );
    }

    pub fn text_right_vcenter(&self, text: &str, r: RECT, color: COLORREF, font: &HFONT) {
        self.text(
            text,
            r,
            color,
            font,
            DT_RIGHT.0 | DT_VCENTER.0 | DT_SINGLELINE.0 | DT_NOPREFIX.0,
        );
    }

    pub fn text_wrapped(&self, text: &str, r: RECT, color: COLORREF, font: &HFONT) {
        self.text(
            text,
            r,
            color,
            font,
            DT_LEFT.0 | DT_WORDBREAK.0 | DT_NOPREFIX.0,
        );
    }

    /// Save clipping region; caller must call `restore_clip`.
    pub fn clip(&self, r: RECT) -> i32 {
        unsafe {
            let saved = SaveDC(self.hdc);
            let _ = windows::Win32::Graphics::Gdi::IntersectClipRect(
                self.hdc,
                r.left,
                r.top,
                r.right,
                r.bottom,
            );
            saved
        }
    }

    pub fn restore_clip(&self, saved: i32) {
        unsafe {
            let _ = RestoreDC(self.hdc, saved);
        }
    }
}

/// Cached GDI fonts for one paint pass.
pub struct Fonts {
    pub normal: HFONT,
    pub small: HFONT,
    pub tiny: HFONT,
    pub bold: HFONT,
    pub bold_small: HFONT,
    pub title: HFONT,
    pub heading: HFONT,
    pub button: HFONT,
}

fn make_font(px: f32, weight: FONT_WEIGHT) -> HFONT {
    let face = crate::win::to_wide("Microsoft YaHei UI");
    unsafe {
        CreateFontW(
            -(px.max(8.0).round() as i32),
            0,
            0,
            0,
            weight.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 as u32) | ((FF_DONTCARE.0 as u32) << 4),
            PCWSTR(face.as_ptr()),
        )
    }
}

impl Fonts {
    pub fn new(s: f32) -> Self {
        Self {
            normal: make_font(13.0 * s, FW_NORMAL),
            small: make_font(11.5 * s, FW_NORMAL),
            tiny: make_font(10.0 * s, FW_NORMAL),
            bold: make_font(14.0 * s, FW_SEMIBOLD),
            bold_small: make_font(12.0 * s, FW_BOLD),
            title: make_font(17.0 * s, FW_BOLD),
            heading: make_font(15.0 * s, FW_SEMIBOLD),
            button: make_font(12.5 * s, FW_SEMIBOLD),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [
                self.normal,
                self.small,
                self.tiny,
                self.bold,
                self.bold_small,
                self.title,
                self.heading,
                self.button,
            ] {
                let _ = DeleteObject(f);
            }
        }
    }
}

/// Physical-pixel layout for the current client size and DPI scale.
#[derive(Debug, Clone)]
pub struct Layout {
    pub scale: f32,
    pub width: i32,
    pub height: i32,
    pub toolbar: RECT,
    pub mode_auto: RECT,
    pub mode_text: RECT,
    pub mode_ocr: RECT,
    pub btn_add: RECT,
    pub btn_start: RECT,
    pub btn_cancel: RECT,
    pub btn_model: RECT,
    pub output_label_x: i32,
    pub btn_output: RECT,
    pub queue: RECT,
    pub preview: RECT,
    pub status: RECT,
    pub dialog: RECT,
    pub dialog_download: RECT,
    pub dialog_close: RECT,
}

impl Layout {
    pub fn compute(w: i32, h: i32, scale: f32) -> Self {
        let s = scale.max(0.75);
        let m = (12.0 * s) as i32;
        let toolbar_h = (88.0 * s) as i32;
        let row1_y = m;
        let row1_h = (34.0 * s) as i32;
        let gap = (4.0 * s) as i32;
        let mut x = m;
        let mb_w = (92.0 * s) as i32;
        let mode_auto = rect(x, row1_y, mb_w, row1_h);
        x += mb_w + gap;
        let mode_text = rect(x, row1_y, mb_w, row1_h);
        x += mb_w + gap;
        let mode_ocr = rect(x, row1_y, mb_w, row1_h);
        x += mb_w + (16.0 * s) as i32;
        let btn_add = rect(x, row1_y, (96.0 * s) as i32, row1_h);
        x += (96.0 * s) as i32 + (8.0 * s) as i32;
        let btn_start = rect(x, row1_y, (104.0 * s) as i32, row1_h);
        x += (104.0 * s) as i32 + (8.0 * s) as i32;
        let btn_cancel = rect(x, row1_y, (78.0 * s) as i32, row1_h);
        let btn_model = rect(
            w - m - (176.0 * s) as i32,
            row1_y,
            (176.0 * s) as i32,
            row1_h,
        );

        let row2_y = row1_y + row1_h + (10.0 * s) as i32;
        let row2_h = (28.0 * s) as i32;
        let label_w = (68.0 * s) as i32;
        let out_x = m + label_w;
        let avail = (btn_model.left - m - out_x).max((160.0 * s) as i32);
        let out_w = avail.min((560.0 * s) as i32);
        let btn_output = rect(out_x, row2_y, out_w, row2_h);

        let status_h = (26.0 * s) as i32;
        let top = toolbar_h + (4.0 * s) as i32;
        let bottom = (h - status_h - m).max(top + 40);
        let content_w = (w - m * 2).max(200);
        let left_w = ((content_w as f32) * 0.40)
            .clamp(280.0 * s, 520.0 * s)
            .min((content_w - 200) as f32) as i32;
        let queue_r = rect(m, top, left_w, bottom - top);
        let preview_x = queue_r.right + m;
        let preview_r = rect(preview_x, top, w - m - preview_x, bottom - top);
        let status = rect(0, h - status_h, w, status_h);

        let dw = ((600.0 * s) as i32).min(w - 32).max(320);
        let dh = ((380.0 * s) as i32).min(h - 32).max(220);
        let dx = (w - dw) / 2;
        let dy = (h - dh) / 2;
        let dialog = rect(dx, dy, dw, dh);
        let bw = (104.0 * s) as i32;
        let bh = (30.0 * s) as i32;
        let dialog_close = rect(dialog.right - m - bw, dialog.bottom - m - bh, bw, bh);
        let dialog_download = rect(
            dialog_close.left - (10.0 * s) as i32 - bw,
            dialog_close.top,
            bw,
            bh,
        );

        Self {
            scale: s,
            width: w,
            height: h,
            toolbar: rect(0, 0, w, toolbar_h),
            mode_auto,
            mode_text,
            mode_ocr,
            btn_add,
            btn_start,
            btn_cancel,
            btn_model,
            output_label_x: m,
            btn_output,
            queue: queue_r,
            preview: preview_r,
            status,
            dialog,
            dialog_download,
            dialog_close,
        }
    }
}

/// Paint the whole application into `mem_dc` (already backed by a bitmap of
/// size `w` x `h`).
pub fn draw(app: &App, mem_dc: HDC, w: i32, h: i32) {
    let p = Painter::new(mem_dc);
    let layout = Layout::compute(w, h, app.dpi_scale);
    let fonts = Fonts::new(layout.scale);
    p.fill(rect(0, 0, w, h), colors::BG);
    toolbar::draw(app, &p, &layout, &fonts);
    queue::draw(app, &p, &layout, &fonts);
    preview::draw(app, &p, &layout, &fonts);
    draw_status_bar(app, &p, &layout, &fonts);
    if app.show_model_dialog {
        toolbar::draw_model_dialog(app, &p, &layout, &fonts);
    }
}

fn draw_status_bar(app: &App, p: &Painter, layout: &Layout, fonts: &Fonts) {
    p.fill(layout.status, colors::PANEL);
    p.hline(layout.status.left, layout.status.right, layout.status.top, colors::BORDER);
    let text = if app.status_message.is_empty() {
        "就绪"
    } else {
        &app.status_message
    };
    let r = inset(layout.status, (12.0 * layout.scale) as i32, 0);
    p.text_left_vcenter(text, r, colors::MUTED, &fonts.small);
}

/// Blit a top-down BGRA bitmap into `target_hdc` scaled into `r`.
pub fn draw_thumb(
    target_hdc: HDC,
    thumb: &crate::state::Thumb,
    r: RECT,
) {
    use windows::Win32::Graphics::Gdi::{
        SetStretchBltMode, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        HALFTONE,
    };
    if thumb.width == 0 || thumb.height == 0 || r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: thumb.width as i32,
            biHeight: -(thumb.height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            biSizeImage: 0,
            biXPelsPerMeter: 0,
            biYPelsPerMeter: 0,
            biClrUsed: 0,
            biClrImportant: 0,
        },
        bmiColors: [windows::Win32::Graphics::Gdi::RGBQUAD::default()],
    };
    unsafe {
        SetStretchBltMode(target_hdc, HALFTONE);
        let _ = StretchDIBits(
            target_hdc,
            r.left,
            r.top,
            width(&r),
            height(&r),
            0,
            0,
            thumb.width as i32,
            thumb.height as i32,
            Some(thumb.bgra.as_ptr() as *const core::ffi::c_void),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

/// Render the whole window with double buffering. Returns the client size.
pub fn paint_to_screen(app: &App, _hwnd: HWND, target: HDC, w: i32, h: i32) {
    if w <= 0 || h <= 0 {
        return;
    }
    unsafe {
        let mem_dc = CreateCompatibleDC(target);
        let bmp = CreateCompatibleBitmap(target, w, h);
        let old = SelectObject(mem_dc, bmp);
        draw(app, mem_dc, w, h);
        let _ = BitBlt(target, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem_dc);
    }
}

