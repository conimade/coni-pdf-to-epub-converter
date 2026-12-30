#![cfg_attr(all(not(test), not(debug_assertions)), windows_subsystem = "windows")]

//! Windows desktop shell for coni-pdf-to-epub-converter, built on NSH
//! (Native Shell, `nsh-core` / `nsh-base` / `nsh-platform-windows`).
//!
//! The UI is declared with Rust components and rendered by nsh's Win32 +
//! Direct2D/DirectWrite backend. Background conversion workers communicate
//! with the engine thread through a crossbeam channel polled by a timer.

mod app;
mod cli;
mod state;
mod ui;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use core_pipeline::pipeline::PipelineEvent;

use crossbeam_channel::unbounded;
use nsh_core::element::desktop;
use nsh_core::prelude::*;
use nsh_platform_windows::{AppOptions, AppSource, Root};

use app::UiState;
use state::{file_uri_to_path, AppEvent};

const WINDOW_TITLE: &str = "PDF 转 EPUB 转换器 · 逐页智能混合路由";

#[component]
pub fn ConiApp() -> impl IntoElement {
    let (tx, rx) = unbounded::<AppEvent>();
    let state = signal_with(UiState::new(tx), SignalEquals::Never);

    let options = cli::parse_args(std::env::args().skip(1))
        .unwrap_or_else(|err| panic!("命令行参数错误: {err}"));
    let initial_paths: Vec<PathBuf> = options.pdf_paths.clone();
    let smoke_test = options.smoke_test;

    state.update(|s| {
        s.settings.layout_mode = options.layout_mode;
        s.settings.dump_layout_ir = options.dump_layout_ir.clone();
    });
    if !initial_paths.is_empty() {
        state.update(|s| s.add_paths(&initial_paths));
    }
    state.with(|s| s.spawn_model_check());

    // Drain worker events on the engine thread every 40 ms. Progress/thumbnail
    // events are coalesced to at most ~3 UI updates/sec: rebuilding the whole
    // preview (potentially hundreds of page rows) on every page event is both
    // wasteful and, in NSH, retains the superseded image views until OOM.
    let pending: Rc<RefCell<Vec<AppEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let last_apply: Rc<RefCell<Instant>> =
        Rc::new(RefCell::new(Instant::now() - Duration::from_secs(1)));
    let pending_timer = Rc::clone(&pending);
    let last_timer = Rc::clone(&last_apply);
    set_interval(Duration::from_millis(40), move || {
        let mut queue = pending_timer.borrow_mut();
        queue.extend(rx.try_iter());
        if queue.is_empty() {
            return;
        }
        let immediate = queue.iter().any(is_immediate_event);
        if !immediate && last_timer.borrow().elapsed() < Duration::from_millis(300) {
            return;
        }
        let events: Vec<AppEvent> = std::mem::take(&mut *queue);
        drop(queue);
        *last_timer.borrow_mut() = Instant::now();
        state.update(|s| s.handle_events(events));
    });

    let smoke_scheduled = std::rc::Rc::new(std::cell::Cell::new(false));
    // A Rust app root declares its windows explicitly; the host window stays
    // invisible until the app opens `main`.
    desktop::window()
        .id("main")
        .title(WINDOW_TITLE)
        .default_size(size(px(1280.0), px(820.0)))
        .content(move || {
            if smoke_test && !smoke_scheduled.replace(true) {
                let win = desktop::current_window();
                set_timeout(Duration::from_millis(900), move || win.close());
            }
            view()
                .size_full()
                .flex_col()
                .bg(ui::colors::BG)
                .on_file_drop(move |e: &FileDropEvent| {
                    let paths: Vec<PathBuf> = e
                        .uris
                        .iter()
                        .filter_map(|u| file_uri_to_path(u))
                        .collect();
                    if !paths.is_empty() {
                        state.update(|s| s.add_paths(&paths));
                    }
                })
                .child(dynamic(move || {
                    state.with(|s| ui::toolbar::build(state, s))
                }))
                .child(
                    view()
                        .w_full()
                        .flex_1()
                        .flex_row()
                        .gap(px(10.0))
                        .p(px(12.0))
                        .child(
                            view()
                                .w(px(360.0))
                                .h_full()
                                .flex_none()
                                .child(dynamic(move || {
                                    state.with(|s| ui::queue::build(state, s))
                                })),
                        )
                        .child(
                            view()
                                .flex_1()
                                .h_full()
                                .child(dynamic(move || {
                                    state.with(|s| ui::preview::build(state, s))
                                })),
                        ),
                )
                .child(
                    view()
                        .w_full()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .px(px(14.0))
                        .py(px(7.0))
                        .bg(ui::colors::PANEL)
                        .border(px(1.0))
                        .border_color(ui::colors::BORDER)
                        .child(dynamic(move || {
                            state.with(|s| {
                                text(s.status_message.clone())
                                    .text_size(px(12.0))
                                    .text_color(ui::colors::MUTED)
                            })
                        }))
                        .child(
                            text("逐页智能混合路由: 文本解码 / OCR 识别")
                                .text_size(px(11.0))
                                .text_color(ui::colors::MUTED),
                        ),
                )
                .child(dynamic(move || {
                    state.with(|s| {
                        s.show_model_dialog
                            .then(|| ui::toolbar::model_dialog(state, s))
                    })
                }))
        })
}

fn is_immediate_event(ev: &AppEvent) -> bool {
    matches!(
        ev,
        AppEvent::InspectDone { .. }
            | AppEvent::ModelInfo(_)
            | AppEvent::ModelDownloadDone(_)
            | AppEvent::BatchFinished
            | AppEvent::Pipeline(
                PipelineEvent::TaskCompleted { .. } | PipelineEvent::TaskFailed { .. }
            )
    )
}

fn icon_path() -> Option<PathBuf> {
    let bytes = include_bytes!(concat!(env!("OUT_DIR"), "/app.ico"));
    let dir = std::env::temp_dir().join("conimade");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("coni-pdf-to-epub.ico");
    if std::fs::read(&path).ok().as_deref() != Some(&bytes[..]) {
        let tmp = dir.join("coni-pdf-to-epub.ico.tmp");
        std::fs::write(&tmp, bytes).ok()?;
        std::fs::rename(&tmp, &path).ok()?;
    }
    Some(path)
}

fn main() -> std::process::ExitCode {
    let options = match cli::parse_args(std::env::args().skip(1)) {
        Ok(options) => options,
        Err(err) => {
            eprintln!("参数错误: {err}");
            return std::process::ExitCode::from(2);
        }
    };
    if options.headless {
        return match cli::run_headless(&options) {
            Ok(0) => std::process::ExitCode::SUCCESS,
            Ok(_) => std::process::ExitCode::from(1),
            Err(err) => {
                eprintln!("{err}");
                std::process::ExitCode::from(2)
            }
        };
    }
    let source = AppSource::Rust(Root::of::<ConiApp>());
    let options = AppOptions {
        app_id: "com.conimade.coni-pdf-to-epub".to_string(),
        title: WINDOW_TITLE.to_string(),
        icon: icon_path(),
        size: (1280, 820),
        ..AppOptions::default()
    };
    nsh_platform_windows::run_app(source, options)
}
