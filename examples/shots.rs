//! Render the real app headlessly and run driver commands against it, for
//! screenshots and UI checks without a display:
//!
//! ```sh
//! printf 'frame\nscreenshot /tmp/connect.png\n' | cargo run --example shots --features driver
//! ```
//!
//! Commands are the GPUI Kit driver's (`click`, `key`, `wait`, `frame`,
//! `screenshot`, …), one per line on stdin. Needs GPUI's offscreen renderer:
//! Metal on macOS, WGPU on Linux (Mesa lavapipe works without a GPU).

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::driver::Session;
use gpui_kit::*;
use std::io::BufRead as _;
use std::sync::Arc;
use std::time::Duration;

fn main() {
    let mut cx = HeadlessAppContext::with_platform(
        gpui_kit::platform::current_platform(true).text_system(),
        Arc::new(gpui_kit::assets::Assets),
        gpui_kit::platform::current_headless_renderer,
    );
    cx.update(gpui_kit::init);
    let mode = if std::env::var("RONGO_DARK").is_ok() { ThemeMode::Dark } else { ThemeMode::Light };
    cx.update(|cx| Theme::change(mode, None, cx));
    let opening = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: Default::default(),
                    size: size(px(1360.), px(860.)),
                })),
                focus: true,
                show: false,
                ..Default::default()
            },
            cx,
            |window, cx| cx.new(|cx| rongo::RongoApp::new(window, cx)),
        )
    });
    cx.run_until_parked();
    let handle = cx.update(|cx| cx.windows().last().copied()).expect("window");
    drop(opening);
    let mut session = Session::new();
    session.add_window(handle);

    for line in std::io::stdin().lock().lines() {
        let line = line.expect("stdin");
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // `settle <ms>`: let background (Tokio) work finish and the UI catch up.
        if let Some(ms) = line.strip_prefix("settle ") {
            let ms: u64 = ms.trim().parse().expect("settle milliseconds");
            let end = std::time::Instant::now() + Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
                cx.run_until_parked();
            }
            println!("{{\"ok\":true,\"settled\":{ms}}}");
            continue;
        }
        let reply = cx.update(|cx| session.execute(line, cx)).unwrap_or_else(|| "{\"ok\":false,\"error\":\"empty command\"}".to_string());
        cx.run_until_parked();
        println!("{reply}");
    }
}
