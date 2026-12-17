//! The Schema tab: sample documents and show fields, presence and types.

use crate::ui;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rongo_core::mongo::{self, Mongo, Namespace};
use rongo_core::schema::{self, Schema};

pub struct SchemaView {
    mongo: Mongo,
    ns: Namespace,
    sample_size: Entity<InputState>,
    loading: bool,
    error: Option<String>,
    schema: Option<Schema>,
    _subscription: Subscription,
}

impl SchemaView {
    pub fn new(mongo: Mongo, ns: Namespace, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let sample_size = cx.new(|cx| InputState::new(window, cx).default_value("1000"));
        let sub = cx.subscribe(&sample_size, |this, _, e: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } = e {
                this.analyze(cx);
            }
        });
        let mut this = Self { mongo, ns, sample_size, loading: false, error: None, schema: None, _subscription: sub };
        this.analyze(cx);
        this
    }

    fn analyze(&mut self, cx: &mut Context<Self>) {
        let size: i64 = match self.sample_size.read(cx).value().trim().parse() {
            Ok(n) if (1..=100_000).contains(&n) => n,
            _ => {
                self.error = Some("Sample size must be a number from 1 to 100000.".into());
                cx.notify();
                return;
            }
        };
        self.loading = true;
        self.error = None;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move {
            let docs = mongo.sample(&ns, size).await?;
            Ok(schema::analyze(&docs))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(s) => this.schema = Some(s),
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}

impl Render for SchemaView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let rows: Vec<AnyElement> = self
            .schema
            .iter()
            .flat_map(|s| s.fields.iter())
            .enumerate()
            .map(|(ix, f)| {
                let name = f.path.rsplit(['.']).next().unwrap_or(&f.path).to_string();
                let show_path = f.depth > 0 && name != f.path;
                let shares = f.type_shares();
                let segments: Vec<(f64, Hsla)> = shares.iter().map(|(n, s)| (*s, ui::type_color(n, cx))).collect();
                h_flex()
                    .id(("field", ix))
                    .w_full()
                    .gap_4()
                    .py_2()
                    .px_3()
                    .items_start()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .w(px(260.))
                            .flex_shrink_0()
                            .pl(px(f.depth as f32 * 16.0))
                            .child(div().font_weight(FontWeight::SEMIBOLD).truncate().child(name))
                            .when(show_path, |d| d.child(div().text_xs().text_color(theme.muted_foreground).truncate().child(f.path.clone())))
                            .child(ui::muted(format!("in {:.0}% of documents", f.presence() * 100.0), cx)),
                    )
                    .child(
                        v_flex()
                            .w(px(320.))
                            .flex_shrink_0()
                            .gap_1()
                            .child(ui::share_bar(&segments, cx))
                            .child(h_flex().gap_2().flex_wrap().children(shares.iter().map(|(n, s)| {
                                h_flex()
                                    .gap_1()
                                    .text_xs()
                                    .child(div().size(px(8.)).rounded_full().bg(ui::type_color(n, cx)))
                                    .child(format!("{n} {:.0}%", s * 100.0))
                            }))),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .children(f.samples.iter().map(|s| {
                                div()
                                    .text_xs()
                                    .truncate()
                                    .font_family(theme.mono_font_family.clone())
                                    .text_color(theme.muted_foreground)
                                    .child(s.clone())
                            })),
                    )
                    .into_any_element()
            })
            .collect();

        v_flex()
            .size_full()
            .child(
                h_flex()
                    .p_4()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(ui::muted("Sample size", cx))
                    .child(div().w(px(110.)).child(Input::new(&self.sample_size).small()))
                    .child(
                        Button::new("analyze")
                            .primary()
                            .small()
                            .label("Analyze")
                            .loading(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.analyze(cx))),
                    )
                    .child(div().flex_1())
                    .when_some(self.schema.as_ref(), |d, s| {
                        d.child(ui::muted(format!("{} documents sampled · {} fields", s.sampled, s.fields.len()), cx))
                    }),
            )
            .when_some(self.error.clone(), |d, e| d.child(div().p_4().child(ui::error_banner(&e, cx))))
            .child(
                v_flex()
                    .id("schema-fields")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .when(self.schema.as_ref().is_some_and(|s| s.fields.is_empty()), |d| {
                        d.child(div().h(px(200.)).child(ui::empty_state("No fields", "The collection is empty.", cx)))
                    })
                    .children(rows),
            )
    }
}
