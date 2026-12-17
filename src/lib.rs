//! Rongo Compass: a native MongoDB GUI.
//!
//! The binary in `main.rs` only opens a window with [`RongoApp`].

pub mod aggregation;
pub mod appearance;
pub mod collection;
pub mod connect;
pub mod documents;
pub mod indexes;
pub mod schema_view;
pub mod ui;
pub mod workspace;

/// Product name shown in titles and the UI.
pub const APP_NAME: &str = "Rongo Compass";

use connect::{ConnectView, Connected};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use workspace::{Disconnect, Workspace};

enum Screen {
    Connect(Entity<ConnectView>),
    Workspace(Entity<Workspace>),
}

pub struct RongoApp {
    screen: Screen,
    _subscription: Subscription,
}

impl RongoApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        appearance::init(window, cx);
        // Follow the OS switching between light and dark while the app runs.
        cx.observe_window_appearance(window, |_, window, cx| {
            if appearance::current(cx) == rongo_core::settings::Appearance::System {
                appearance::apply(window, cx);
            }
        })
        .detach();
        let (screen, sub) = Self::connect_screen(window, cx);
        Self { screen, _subscription: sub }
    }

    fn connect_screen(window: &mut Window, cx: &mut Context<Self>) -> (Screen, Subscription) {
        let view = cx.new(|cx| ConnectView::new(window, cx));
        let sub = cx.subscribe_in(&view, window, |this, _, event: &Connected, window, cx| {
            let workspace = cx.new(|cx| {
                Workspace::new(event.mongo.clone(), event.info.clone(), event.name.clone(), window, cx)
            });
            this._subscription = cx.subscribe_in(&workspace, window, |this, _, _: &Disconnect, window, cx| {
                let (screen, sub) = Self::connect_screen(window, cx);
                this.screen = screen;
                this._subscription = sub;
                window.set_window_title(APP_NAME);
                cx.notify();
            });
            window.set_window_title(&format!("{APP_NAME} — {}", event.name));
            this.screen = Screen::Workspace(workspace);
            cx.notify();
        });
        (Screen::Connect(view), sub)
    }
}

impl Render for RongoApp {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .font_family(theme.font_family.clone())
            .map(|d| match &self.screen {
                Screen::Connect(v) => d.child(v.clone()),
                Screen::Workspace(v) => d.child(v.clone()),
            })
    }
}

/// Window options shared by the app and the screenshot tool.
pub fn window_options(cx: &App) -> WindowOptions {
    let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions { title: Some(APP_NAME.into()), ..Default::default() }),
        app_id: Some("dev.liquidiert.rongo".into()),
        window_min_size: Some(size(px(900.), px(560.))),
        ..Default::default()
    }
}
