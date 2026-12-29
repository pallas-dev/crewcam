//! crewcam desktop app.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod color;
mod desktop;
mod editor;
mod frame;
mod ingest;
mod state;
mod text_input;
mod theme;
mod ui;
mod update;

use editor::Editor;
use gpui::{
    App, Bounds, Focusable, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size,
};
use gpui_platform::application;

fn main() {
    // One crewcam per settings file: a second start brings the first one up.
    let show_requests = match desktop::single_instance(&state::instance_key()) {
        desktop::Instance::First(s) => s,
        desktop::Instance::Other => return,
    };
    application()
        .with_assets(assets::Assets)
        .run(|cx: &mut App| {
            theme::init_font(cx);
            text_input::bind_keys(cx);
            let tray = desktop::Tray::new()
                .inspect_err(|e| eprintln!("tray icon: {e}"))
                .ok();
            let bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
            cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("crewcam".into()),
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                move |window, cx| {
                    let editor = cx.new(|cx| Editor::new(window, cx));
                    let hwnd = desktop::hwnd(window);
                    editor.update(cx, |e, _| e.attach_desktop(hwnd, tray, show_requests));
                    let closing = editor.clone();
                    window.on_window_should_close(cx, move |_, cx| {
                        closing.update(cx, |e, cx| e.should_close(cx))
                    });
                    let input_focus = editor.read(cx).input.focus_handle(cx);
                    window.focus(&input_focus, cx);
                    editor
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
