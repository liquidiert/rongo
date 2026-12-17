//! Small shared pieces of UI.

use gpui_kit::component::{ActiveTheme as _, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rongo_core::shell::{Printed, Token};
use std::sync::{Arc, LazyLock};

static LOGO: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/icon-128.png").to_vec()))
});

/// The app icon at `size`.
pub fn logo(size: Pixels) -> Img {
    img(LOGO.clone()).size(size).flex_shrink_0()
}

/// Logo plus product name.
pub fn brand(cx: &App) -> Div {
    h_flex()
        .gap_2()
        .items_center()
        .child(logo(px(28.)))
        .child(
            div()
                .font_weight(FontWeight::BOLD)
                .text_color(cx.theme().foreground)
                .child(crate::APP_NAME),
        )
}

/// Monospaced, syntax-colored rendering of printed shell syntax.
pub fn code(printed: &Printed, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let highlights: Vec<(std::ops::Range<usize>, HighlightStyle)> = printed
        .tokens
        .iter()
        .filter_map(|(range, token)| {
            let color = match token {
                Token::Key => theme.foreground,
                Token::String => theme.green,
                Token::Number => theme.blue,
                Token::Keyword => theme.magenta,
                Token::Constructor => theme.cyan,
                Token::Punctuation => return None,
            };
            Some((range.clone(), HighlightStyle { color: Some(color), ..Default::default() }))
        })
        .collect();
    div()
        .font_family(theme.mono_font_family.clone())
        .text_size(theme.mono_font_size)
        .text_color(theme.muted_foreground)
        .whitespace_normal()
        .child(StyledText::new(printed.text.clone()).with_highlights(highlights))
}

/// First `max_lines` lines of `printed`, keeping token ranges valid.
pub fn truncate_lines(printed: &Printed, max_lines: usize) -> Option<(Printed, usize)> {
    let total = printed.text.lines().count();
    if total <= max_lines {
        return None;
    }
    let cut = printed.text.match_indices('\n').nth(max_lines - 1).map(|(i, _)| i)?;
    let text = format!("{}\n  …", &printed.text[..cut]);
    let tokens = printed.tokens.iter().filter(|(r, _)| r.end <= cut).cloned().collect();
    Some((Printed { text, tokens }, total - max_lines))
}

pub fn error_banner(message: &str, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        .bg(theme.danger.opacity(0.12))
        .border_1()
        .border_color(theme.danger.opacity(0.5))
        .text_color(theme.danger)
        .text_sm()
        .items_start()
        .child(div().pt_0p5().flex_shrink_0().child(IconName::CircleAlert))
        .child(div().flex_1().min_w_0().whitespace_normal().child(message.to_string()))
}

pub fn info_banner(message: &str, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .gap_2()
        .px_3()
        .py_2()
        .rounded(theme.radius)
        .bg(theme.success.opacity(0.12))
        .text_color(theme.success)
        .text_sm()
        .child(IconName::CircleCheck)
        .child(div().flex_1().min_w_0().whitespace_normal().child(message.to_string()))
}

pub fn muted(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_sm().text_color(cx.theme().muted_foreground).child(text.into())
}

pub fn label(text: impl Into<SharedString>, cx: &App) -> Div {
    div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(cx.theme().muted_foreground).child(text.into())
}

/// A small rounded tag like Compass' "UNIQUE" / "TTL" badges.
pub fn tag(text: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .px_1p5()
        .rounded_sm()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .bg(color.opacity(0.15))
        .text_color(color)
        .child(text.into())
}

/// A horizontal bar split into colored segments by share (0..=1).
pub fn share_bar(segments: &[(f64, Hsla)], cx: &App) -> Div {
    h_flex()
        .h(px(8.))
        .w_full()
        .rounded_sm()
        .overflow_hidden()
        .bg(cx.theme().muted)
        .children(segments.iter().map(|(share, color)| {
            div().h_full().w(relative(share.clamp(0.0, 1.0) as f32)).bg(*color)
        }))
}

pub fn empty_state(title: &str, hint: &str, cx: &App) -> Div {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_1()
        .child(div().text_color(cx.theme().foreground).child(title.to_string()))
        .when(!hint.is_empty(), |d| d.child(muted(hint.to_string(), cx)))
}

/// Palette for type bars, stable per type name.
pub fn type_color(name: &str, cx: &App) -> Hsla {
    let t = cx.theme();
    match name {
        "String" => t.green,
        "Int32" | "Int64" | "Double" | "Decimal128" => t.blue,
        "Document" => t.magenta,
        "Array" => t.cyan,
        "ObjectId" => t.yellow,
        "Date" | "Timestamp" => t.red,
        "Boolean" => t.blue_light,
        "Null" | "Undefined" => t.muted_foreground,
        _ => t.magenta_light,
    }
}
