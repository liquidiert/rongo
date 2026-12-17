// Hide the console window for release builds on Windows.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use gpui_kit::*;
use rongo::RongoApp;

fn main() {
    gpui_kit::application().with_assets(gpui_kit::assets::Assets).run(|cx| {
        gpui_kit::init(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let options = rongo::window_options(cx);
        gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| RongoApp::new(window, cx))).detach_and_log_err(cx);
        cx.activate(true);
    });
}
