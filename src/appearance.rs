//! Light / dark mode: the saved setting, applying it, and the toggle button.

use gpui_kit::component::{
    IconName, Sizable as _, Theme, ThemeMode,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::*;
use rongo_core::settings::{Appearance, Settings};

/// The current setting, shared by every view.
struct Current(Settings);

impl Global for Current {}

/// Load the saved setting and apply it to `window`.
pub fn init(window: &mut Window, cx: &mut App) {
    cx.set_global(Current(Settings::load()));
    apply(window, cx);
}

pub fn current(cx: &App) -> Appearance {
    cx.try_global::<Current>().map(|c| c.0.appearance).unwrap_or_default()
}

/// Apply the setting; with `System`, read the window's appearance now.
pub fn apply(window: &mut Window, cx: &mut App) {
    match current(cx) {
        Appearance::System => Theme::sync_system_appearance(Some(window), cx),
        Appearance::Light => Theme::change(ThemeMode::Light, Some(window), cx),
        Appearance::Dark => Theme::change(ThemeMode::Dark, Some(window), cx),
    }
    window.refresh();
}

pub fn set(appearance: Appearance, window: &mut Window, cx: &mut App) {
    let mut settings = cx.try_global::<Current>().map(|c| c.0.clone()).unwrap_or_default();
    settings.appearance = appearance;
    if let Err(e) = settings.save() {
        eprintln!("rongo: could not save settings: {e:#}");
    }
    cx.set_global(Current(settings));
    apply(window, cx);
}

/// Icon button cycling System → Light → Dark.
pub fn toggle_button(id: impl Into<ElementId>, cx: &App) -> Button {
    let appearance = current(cx);
    let icon = match appearance {
        Appearance::System => IconName::Palette,
        Appearance::Light => IconName::Sun,
        Appearance::Dark => IconName::Moon,
    };
    Button::new(id)
        .ghost()
        .xsmall()
        .icon(icon)
        .tooltip(format!("{} (click to change)", appearance.label()))
        .on_click(move |_, window, cx| set(appearance.next(), window, cx))
}
