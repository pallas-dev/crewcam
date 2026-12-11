//! crewcam desktop app.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod assets;
mod editor;
mod ingest;
mod state;
mod text_input;
mod theme;
mod ui;

use editor::Editor;
use gpui::{
    App, Bounds, Focusable, TitlebarOptions, WindowBounds, WindowOptions, prelude::*, px, size,
};
use gpui_platform::application;

fn main() {
    // `--preset <id>` picks the preset the editor opens with.
    let args: Vec<String> = std::env::args().collect();
    let start_preset = args
        .iter()
        .position(|a| a == "--preset")
        .and_then(|i| args.get(i + 1))
        .cloned();

    application()
        .with_assets(assets::Assets)
        .run(move |cx: &mut App| {
            theme::init_font(cx);
            text_input::bind_keys(cx);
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
                    let editor = cx.new(|cx| Editor::new(start_preset, window, cx));
                    let input_focus = editor.read(cx).input.focus_handle(cx);
                    window.focus(&input_focus, cx);
                    editor
                },
            )
            .detach_and_log_err(cx);
            cx.activate(true);
        });
}
