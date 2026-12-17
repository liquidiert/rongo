//! The Indexes tab: list, create and drop indexes.

use crate::ui;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rongo_core::mongo::{self, IndexInfo, Mongo, Namespace, NewIndex};
use rongo_core::shell;

struct CreateForm {
    keys: Entity<InputState>,
    name: Entity<InputState>,
    ttl: Entity<InputState>,
    partial: Entity<InputState>,
    unique: bool,
    sparse: bool,
    creating: bool,
    error: Option<String>,
}

pub struct IndexesView {
    mongo: Mongo,
    ns: Namespace,
    indexes: Vec<IndexInfo>,
    loading: bool,
    error: Option<String>,
    notice: Option<String>,
    form: Option<CreateForm>,
    confirm_drop: Option<String>,
}

impl IndexesView {
    pub fn new(mongo: Mongo, ns: Namespace, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            mongo,
            ns,
            indexes: Vec::new(),
            loading: false,
            error: None,
            notice: None,
            form: None,
            confirm_drop: None,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move { mongo.indexes(&ns).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(i) => {
                        this.indexes = i;
                        this.error = None;
                    }
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn open_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let keys = cx.new(|cx| InputState::new(window, cx).placeholder("{ email: 1 }  or  { location: \"2dsphere\" }"));
        keys.update(cx, |s, cx| s.focus(window, cx));
        self.form = Some(CreateForm {
            keys,
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Generated from the keys if empty")),
            ttl: cx.new(|cx| InputState::new(window, cx).placeholder("Seconds, e.g. 3600")),
            partial: cx.new(|cx| InputState::new(window, cx).placeholder("{ status: \"active\" }")),
            unique: false,
            sparse: false,
            creating: false,
            error: None,
        });
        cx.notify();
    }

    fn create(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.form else { return };
        let parsed = (|| -> Result<NewIndex, String> {
            let keys = shell::parse_document(&form.keys.read(cx).value()).map_err(|e| format!("Keys: {e}"))?;
            if keys.is_empty() {
                return Err("Keys: give at least one field, e.g. { email: 1 }".into());
            }
            let ttl_text = form.ttl.read(cx).value().trim().to_string();
            let ttl_seconds = if ttl_text.is_empty() {
                None
            } else {
                Some(ttl_text.parse::<u64>().map_err(|_| "TTL must be a whole number of seconds".to_string())?)
            };
            let partial = shell::parse_document(&form.partial.read(cx).value()).map_err(|e| format!("Partial filter: {e}"))?;
            Ok(NewIndex {
                keys,
                name: Some(form.name.read(cx).value().trim().to_string()),
                unique: form.unique,
                sparse: form.sparse,
                ttl_seconds,
                partial_filter: Some(partial),
            })
        })();
        let index = match parsed {
            Ok(i) => i,
            Err(e) => {
                form.error = Some(e);
                cx.notify();
                return;
            }
        };
        form.creating = true;
        form.error = None;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move { mongo.create_index(&ns, index).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(name) => {
                        this.form = None;
                        this.notice = Some(format!("Created index {name}."));
                        this.refresh(cx);
                    }
                    Err(e) => {
                        if let Some(form) = &mut this.form {
                            form.creating = false;
                            form.error = Some(format!("{e:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn drop_index(&mut self, name: String, cx: &mut Context<Self>) {
        self.confirm_drop = None;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn({
            let name = name.clone();
            async move { mongo.drop_index(&ns, &name).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.notice = Some(format!("Dropped index {name}."));
                        this.refresh(cx);
                    }
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn render_form(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let form = self.form.as_ref()?;
        let theme = cx.theme();
        let field = |label: &str, input: &Entity<InputState>, cx: &App| {
            v_flex().flex_1().gap_1().child(ui::label(label.to_string(), cx)).child(Input::new(input).small())
        };
        Some(
            v_flex()
                .gap_3()
                .p_4()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.primary)
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Create index"))
                .child(h_flex().gap_3().child(field("KEYS", &form.keys, cx)).child(field("NAME", &form.name, cx)))
                .child(h_flex().gap_3().child(field("TTL (EXPIRE AFTER)", &form.ttl, cx)).child(field("PARTIAL FILTER", &form.partial, cx)))
                .child(
                    h_flex()
                        .gap_4()
                        .child(Checkbox::new("unique").label("Unique").checked(form.unique).on_click(cx.listener(|this, c: &bool, _, cx| {
                            if let Some(f) = &mut this.form {
                                f.unique = *c;
                            }
                            cx.notify();
                        })))
                        .child(Checkbox::new("sparse").label("Sparse").checked(form.sparse).on_click(cx.listener(|this, c: &bool, _, cx| {
                            if let Some(f) = &mut this.form {
                                f.sparse = *c;
                            }
                            cx.notify();
                        }))),
                )
                .when_some(form.error.as_ref(), |d, e| d.child(ui::error_banner(e, cx)))
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("cancel-index").ghost().small().label("Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.form = None;
                            cx.notify();
                        })))
                        .child(
                            Button::new("create-index")
                                .primary()
                                .small()
                                .label("Create index")
                                .loading(form.creating)
                                .on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                        ),
                ),
        )
    }
}

impl Render for IndexesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let head = |text: &'static str, w: Option<f32>| {
            let d = div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(theme.muted_foreground).child(text);
            match w {
                Some(w) => d.w(px(w)).flex_shrink_0(),
                None => d.flex_1().min_w_0(),
            }
        };
        let rows: Vec<AnyElement> = self
            .indexes
            .iter()
            .enumerate()
            .map(|(ix, index)| {
                let name = index.name.clone();
                let confirming = self.confirm_drop.as_deref() == Some(index.name.as_str());
                let mut tags = Vec::new();
                if index.unique {
                    tags.push(ui::tag("UNIQUE", theme.blue));
                }
                if index.sparse {
                    tags.push(ui::tag("SPARSE", theme.cyan));
                }
                if let Some(ttl) = index.ttl_seconds {
                    tags.push(ui::tag(format!("TTL {ttl}s"), theme.yellow));
                }
                if index.partial_filter.is_some() {
                    tags.push(ui::tag("PARTIAL", theme.magenta));
                }
                if index.hidden {
                    tags.push(ui::tag("HIDDEN", theme.muted_foreground));
                }
                v_flex()
                    .id(("index", ix))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .px_3()
                            .py_2()
                            .gap_3()
                            .child(div().w(px(220.)).flex_shrink_0().font_weight(FontWeight::SEMIBOLD).truncate().child(index.name.clone()))
                            .child(div().flex_1().min_w_0().child(ui::code(&shell::print_value_inline(&bson::Bson::Document(index.keys.clone())), cx)))
                            .child(h_flex().w(px(220.)).flex_shrink_0().gap_1().flex_wrap().children(tags))
                            .child(
                                div()
                                    .w(px(90.))
                                    .flex_shrink_0()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(index.ops.map(|o| o.to_string()).unwrap_or_else(|| "–".into())),
                            )
                            .child(
                                div().w(px(40.)).flex_shrink_0().when(index.name != "_id_", |d| {
                                    d.child(Button::new(("drop", ix)).ghost().xsmall().icon(IconName::Delete).tooltip("Drop index").on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.confirm_drop = Some(name.clone());
                                            cx.notify();
                                        }),
                                    ))
                                }),
                            ),
                    )
                    .when(confirming, |d| {
                        let name = index.name.clone();
                        d.child(
                            h_flex()
                                .px_3()
                                .py_2()
                                .gap_2()
                                .bg(theme.danger.opacity(0.08))
                                .child(div().flex_1().text_sm().text_color(theme.danger).child(format!("Drop index {}?", index.name)))
                                .child(Button::new("cancel-drop-index").ghost().small().label("Cancel").on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.confirm_drop = None;
                                        cx.notify();
                                    },
                                )))
                                .child(
                                    Button::new("confirm-drop-index")
                                        .danger()
                                        .small()
                                        .label("Drop")
                                        .on_click(cx.listener(move |this, _, _, cx| this.drop_index(name.clone(), cx))),
                                ),
                        )
                    })
                    .into_any_element()
            })
            .collect();

        v_flex()
            .id("indexes")
            .size_full()
            .p_4()
            .gap_3()
            .overflow_y_scrollbar()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("new-index")
                            .primary()
                            .small()
                            .icon(IconName::Plus)
                            .label("Create index")
                            .on_click(cx.listener(|this, _, window, cx| this.open_form(window, cx))),
                    )
                    .child(
                        Button::new("refresh-indexes")
                            .ghost()
                            .small()
                            .icon(IconName::RefreshCw)
                            .loading(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .when_some(self.notice.clone(), |d, n| d.child(ui::info_banner(&n, cx)))
            .when_some(self.error.clone(), |d, e| d.child(ui::error_banner(&e, cx)))
            .children(self.render_form(cx))
            .child(
                v_flex()
                    .rounded(theme.radius)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .px_3()
                            .py_2()
                            .gap_3()
                            .bg(theme.muted.opacity(0.5))
                            .border_b_1()
                            .border_color(theme.border)
                            .child(head("NAME", Some(220.)))
                            .child(head("KEYS", None))
                            .child(head("PROPERTIES", Some(220.)))
                            .child(head("USAGE", Some(90.)))
                            .child(div().w(px(40.))),
                    )
                    .children(rows),
            )
    }
}
