#![cfg_attr(not(test), windows_subsystem = "windows")]

//! Windows desktop shell for coni-pdf-to-epub-converter.
//!
//! The original specification named the "NSH" native shell framework, which
//! does not exist as a GUI framework on crates.io (the `nsh` crate there is a
//! command-line shell). This crate therefore implements the same native Win32
//! window, message loop, drag & drop, GDI rendering and thread bridge directly
//! with the `windows` crate.

mod app;
mod state;
mod ui;
mod win;

use std::cell::RefCell;
use std::path::PathBuf;

use core_pipeline::model::ConversionMode;
use crossbeam_channel::unbounded;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateSolidBrush, EndPaint, InvalidateRect, UpdateWindow, PAINTSTRUCT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect,
    GetMessageW, GetSystemMetrics, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, SetTimer, ShowWindow, TranslateMessage, CS_HREDRAW, CS_VREDRAW,
    IDC_ARROW, MSG, SM_CXSCREEN, SM_CYSCREEN, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE,
    WM_DESTROY, WM_DROPFILES, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEWHEEL, WM_PAINT, WM_SIZE,
    WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;

use app::{App, WM_APP_WAKE};
use ui::Layout;

thread_local! {
    static APP: RefCell<Option<App>> = RefCell::new(None);
}

const WINDOW_CLASS: &str = "ConiPdfToEpubMainWindow";
const WINDOW_TITLE: &str = "PDF 转 EPUB 转换器 · 逐页智能混合路由";

fn loword_i32(v: isize) -> i32 {
    (v & 0xFFFF) as i16 as i32
}

fn hiword_i32(v: isize) -> i32 {
    ((v >> 16) & 0xFFFF) as i16 as i32
}

fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|cell| cell.borrow_mut().as_mut().map(f))
}

fn client_size(hwnd: HWND) -> (i32, i32) {
    let mut rc = windows::Win32::Foundation::RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut rc);
    }
    ((rc.right - rc.left).max(0), (rc.bottom - rc.top).max(0))
}

fn invalidate(hwnd: HWND) {
    unsafe {
        let _ = InvalidateRect(hwnd, None, false);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let smoke_test = args.iter().any(|a| a == "--smoke-test");
    let initial_paths: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with("--"))
        .map(PathBuf::from)
        .collect();
    if let Err(err) = run(smoke_test, &initial_paths) {
        let msg = format!("启动失败: {err}");
        eprintln!("{msg}");
        if !smoke_test {
            unsafe { win_message_box(&msg) };
        }
        std::process::exit(1);
    }
}

fn run(smoke_test: bool, initial_paths: &[PathBuf]) -> windows::core::Result<()> {
    unsafe {
        let hmodule = GetModuleHandleW(None)?;
        let hinstance = HINSTANCE(hmodule.0);
        let class_name = win::to_wide(WINDOW_CLASS);
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: win::load_app_icon().unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(ui::colors::BG),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: win::pcwstr(&class_name),
        };
        RegisterClassW(&wc);

        let screen_w = GetSystemMetrics(SM_CXSCREEN);
        let screen_h = GetSystemMetrics(SM_CYSCREEN);
        // Use system DPI to size the initial window on the primary monitor.
        let sys_dpi = GetDpiForSystem();
        let scale = if sys_dpi > 0 { sys_dpi as f32 / 96.0 } else { 1.0 };
        let init_w = ((1280.0 * scale) as i32).min((screen_w as f32 * 0.92) as i32);
        let init_h = ((820.0 * scale) as i32).min((screen_h as f32 * 0.90) as i32);
        let x = (screen_w - init_w) / 2;
        let y = (screen_h - init_h) / 2;
        let title = win::to_wide(WINDOW_TITLE);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            win::pcwstr(&class_name),
            win::pcwstr(&title),
            WS_OVERLAPPEDWINDOW | WINDOW_STYLE(0x1000_0000), // WS_VISIBLE
            x,
            y,
            init_w,
            init_h,
            None,
            None,
            hinstance,
            None,
        )?;

        let (tx, rx) = unbounded();
        APP.with(|cell| {
            *cell.borrow_mut() = Some(App::new(hwnd, tx, rx));
        });
        DragAcceptFiles(hwnd, true);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        with_app(|app| {
            app.dpi_scale = dpi_scale(hwnd);
            app.spawn_model_check();
            if !initial_paths.is_empty() {
                app.add_paths(initial_paths);
            }
        });
        if smoke_test {
            SetTimer(hwnd, 1, 700, None);
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        // Drop application state before returning so worker handles and fonts
        // are released cleanly.
        APP.with(|cell| {
            cell.borrow_mut().take();
        });
    }
    Ok(())
}

fn dpi_scale(hwnd: HWND) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi >= 96 {
        dpi as f32 / 96.0
    } else {
        1.0
    }
}

unsafe fn win_message_box(text: &str) {
    let text = win::to_wide(text);
    let cap = win::to_wide("PDF 转 EPUB 转换器");
    let _ = windows::Win32::UI::WindowsAndMessaging::MessageBoxW(
        None,
        win::pcwstr(&text),
        win::pcwstr(&cap),
        windows::Win32::UI::WindowsAndMessaging::MB_OK
            | windows::Win32::UI::WindowsAndMessaging::MB_ICONERROR,
    );
}

unsafe fn handle_drop(hdrop: windows::Win32::UI::Shell::HDROP) {
    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
    let mut paths = Vec::new();
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, None) as usize;
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len + 1];
        let copied = DragQueryFileW(hdrop, i, Some(&mut buf[..])) as usize;
        if copied > 0 {
            let s = String::from_utf16_lossy(&buf[..copied.min(len)]);
            paths.push(PathBuf::from(s));
        }
    }
    DragFinish(hdrop);
    with_app(|app| {
        app.add_paths(&paths);
    });
}

unsafe fn handle_click(hwnd: HWND, lparam: LPARAM) {
    let x = loword_i32(lparam.0);
    let y = hiword_i32(lparam.0);
    let (cw, ch) = client_size(hwnd);

    let mut need_dialog_action: Option<ui::toolbar::ToolbarHit> = None;
    with_app(|app| {
        let layout = Layout::compute(cw, ch, app.dpi_scale);
        if app.show_model_dialog {
            match ui::toolbar::hit(app, &layout, x, y) {
                Some(ui::toolbar::ToolbarHit::ModelDownload) => {
                    need_dialog_action = Some(ui::toolbar::ToolbarHit::ModelDownload);
                }
                Some(ui::toolbar::ToolbarHit::ModelClose) => {
                    need_dialog_action = Some(ui::toolbar::ToolbarHit::ModelClose);
                }
                _ => {}
            }
            return;
        }
        if let Some(action) = ui::toolbar::hit(app, &layout, x, y) {
            match action {
                ui::toolbar::ToolbarHit::Mode(mode) => {
                    app.settings.mode = mode;
                    app.status_message = format!("全局模式：{}", mode_label(mode));
                }
                ui::toolbar::ToolbarHit::AddPdf => {
                    // File dialog must run outside the RefCell borrow below,
                    // but pick_pdf_files only needs hwnd; handle after.
                    app.status_message = "__PICK_FILES__".to_string();
                }
                ui::toolbar::ToolbarHit::Start => app.start_batch(),
                ui::toolbar::ToolbarHit::Cancel => app.cancel_batch(),
                ui::toolbar::ToolbarHit::OpenModelDialog => {
                    app.show_model_dialog = true;
                }
                ui::toolbar::ToolbarHit::OutputDir => {
                    app.status_message = "__PICK_FOLDER__".to_string();
                }
                _ => {}
            }
            return;
        }
        if let Some(id) = ui::queue::hit(app, &layout, x, y) {
            app.select_task(id);
            return;
        }
        if let Some(page_idx) = ui::preview::hit(app, &layout, x, y) {
            app.click_page_route(page_idx);
        }
    });

    if let Some(action) = need_dialog_action {
        match action {
            ui::toolbar::ToolbarHit::ModelDownload => {
                with_app(|app| app.start_model_download());
            }
            ui::toolbar::ToolbarHit::ModelClose => {
                with_app(|app| app.show_model_dialog = false);
            }
            _ => {}
        }
        invalidate(hwnd);
        return;
    }

    // Handle modal picker actions outside the app borrow (they pump messages).
    let pending = with_app(|app| {
        if app.status_message == "__PICK_FILES__" {
            app.status_message.clear();
            Some("files")
        } else if app.status_message == "__PICK_FOLDER__" {
            app.status_message.clear();
            Some("folder")
        } else {
            None
        }
    })
    .flatten();
    match pending {
        Some("files") => {
            let files = win::pick_pdf_files(hwnd);
            with_app(|app| app.add_paths(&files));
        }
        Some("folder") => {
            if let Some(dir) = win::pick_folder(hwnd) {
                with_app(|app| {
                    app.settings.output_dir = Some(dir.to_string_lossy().into_owned());
                    app.status_message = format!("输出目录：{}", dir.display());
                });
            }
        }
        _ => {}
    }
    invalidate(hwnd);
}

fn mode_label(mode: ConversionMode) -> &'static str {
    match mode {
        ConversionMode::Auto => "自动混合",
        ConversionMode::ForceText => "强制文本",
        ConversionMode::ForceOcr => "强制 OCR",
    }
}

unsafe fn handle_wheel(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) {
    let delta = hiword_i32(wparam.0 as isize) as i32;
    if delta == 0 {
        return;
    }
    let mut pt = POINT {
        x: loword_i32(lparam.0),
        y: hiword_i32(lparam.0),
    };
    let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
    let (cw, ch) = client_size(hwnd);
    with_app(|app| {
        let layout = Layout::compute(cw, ch, app.dpi_scale);
        let step = (52.0 * app.dpi_scale) as i32;
        let lines = if delta > 0 { -3 } else { 3 };
        if ui::contains(&layout.queue, pt.x, pt.y) {
            let max_s = ui::queue::max_scroll(app, &layout);
            app.scroll_queue = (app.scroll_queue + lines * step).clamp(0, max_s);
        } else if ui::contains(&layout.preview, pt.x, pt.y) {
            let max_s = ui::preview::max_scroll(app, &layout);
            app.scroll_preview = (app.scroll_preview + lines * step).clamp(0, max_s);
        }
    });
    invalidate(hwnd);
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let (cw, ch) = client_size(hwnd);
            with_app(|app| {
                ui::paint_to_screen(app, hwnd, hdc, cw, ch);
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let (cw, ch) = client_size(hwnd);
            with_app(|app| {
                app.dpi_scale = dpi_scale(hwnd);
                let layout = Layout::compute(cw, ch, app.dpi_scale);
                app.scroll_queue = app.scroll_queue.clamp(0, ui::queue::max_scroll(app, &layout));
                app.scroll_preview =
                    app.scroll_preview.clamp(0, ui::preview::max_scroll(app, &layout));
            });
            invalidate(hwnd);
            LRESULT(0)
        }
        WM_APP_WAKE => {
            let wake = with_app(|app| app.handle_events()).unwrap_or(false);
            if wake {
                invalidate(hwnd);
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            handle_drop(windows::Win32::UI::Shell::HDROP(wparam.0 as *mut _));
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            handle_click(hwnd, lparam);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            handle_wheel(hwnd, wparam, lparam);
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == 1 {
                let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            with_app(|app| {
                if let Some(token) = &app.cancel_token {
                    token.cancel();
                }
            });
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loword_hiword_extract_signed_coordinates() {
        let lparam = (-12isize & 0xFFFF) | ((340isize & 0xFFFF) << 16);
        assert_eq!(loword_i32(lparam), -12);
        assert_eq!(hiword_i32(lparam), 340);
        let lparam = (640isize & 0xFFFF) | ((-5isize & 0xFFFF) << 16);
        assert_eq!(loword_i32(lparam), 640);
        assert_eq!(hiword_i32(lparam), -5);
    }

    #[test]
    fn mode_labels() {
        assert_eq!(mode_label(ConversionMode::Auto), "自动混合");
        assert_eq!(mode_label(ConversionMode::ForceText), "强制文本");
        assert_eq!(mode_label(ConversionMode::ForceOcr), "强制 OCR");
    }
}
