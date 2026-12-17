//! The connection screen: a connection string form and saved connections.

use crate::ui;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rongo_core::connections::{self, SavedConnection, Store};
use rongo_core::mongo::{self, Mongo, ServerInfo};

pub struct Connected {
    pub mongo: Mongo,
    pub info: ServerInfo,
    pub name: String,
}

pub struct ConnectView {
    uri: Entity<InputState>,
    name: Entity<InputState>,
    save_password: bool,
    store: Store,
    connecting: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Connected> for ConnectView {}

impl ConnectView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let uri = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("mongodb://user:password@host:27017/?authSource=admin")
                .default_value("mongodb://localhost:27017")
        });
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name (optional)"));
        let subs = vec![cx.subscribe_in(&uri, window, |this, _, event, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                this.connect(window, cx);
            }
        })];
        Self {
            uri,
            name,
            save_password: false,
            store: Store::load(),
            connecting: false,
            error: None,
            _subscriptions: subs,
        }
    }

    fn fill(&mut self, conn: &SavedConnection, window: &mut Window, cx: &mut Context<Self>) {
        let uri = conn.uri.clone();
        let name = conn.name.clone();
        self.uri.update(cx, |s, cx| s.set_value(uri, window, cx));
        self.name.update(cx, |s, cx| s.set_value(name, window, cx));
        self.save_password = connections::has_password(&conn.uri);
        self.error = None;
        cx.notify();
    }

    pub fn connect(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if self.connecting {
            return;
        }
        let uri = self.uri.read(cx).value().trim().to_string();
        if uri.is_empty() {
            self.error = Some("Enter a connection string.".into());
            cx.notify();
            return;
        }
        let typed_name = self.name.read(cx).value().trim().to_string();
        let name = if typed_name.is_empty() { connections::default_name(&uri) } else { typed_name };
        let saved_uri = if self.save_password { uri.clone() } else { connections::strip_password(&uri) };
        self.connecting = true;
        self.error = None;
        cx.notify();

        let task = mongo::spawn({
            let uri = uri.clone();
            async move { Mongo::connect(&uri).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.connecting = false;
                match result {
                    Ok((mongo, info)) => {
                        this.store.upsert(SavedConnection { name: name.clone(), uri: saved_uri, favorite: false });
                        if let Err(e) = this.store.save() {
                            eprintln!("rongo: could not save connections: {e:#}");
                        }
                        cx.emit(Connected { mongo, info, name });
                    }
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn remove(&mut self, name: &str, cx: &mut Context<Self>) {
        self.store.remove(name);
        if let Err(e) = self.store.save() {
            self.error = Some(format!("Could not save: {e:#}"));
        }
        cx.notify();
    }

    fn render_saved(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w(px(300.))
            .h_full()
            .flex_shrink_0()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .px_4()
                    .h(px(56.))
                    .items_center()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(div().flex_1().child(ui::brand(cx)))
                    .child(crate::appearance::toggle_button("appearance", cx)),
            )
            .child(
                h_flex()
                    .px_4()
                    .h(px(40.))
                    .items_center()
                    .child(ui::label("SAVED CONNECTIONS", cx)),
            )
            .child(
                v_flex()
                    .id("saved-connections")
                    .flex_1()
                    .min_h_0()
                    .px_2()
                    .gap_1()
                    .overflow_y_scrollbar()
                    .when(self.store.connections.is_empty(), |d| {
                        d.child(div().px_2().child(ui::muted("Connections you open are saved here.", cx)))
                    })
                    .children(self.store.connections.iter().enumerate().map(|(ix, conn)| {
                        let fill = conn.clone();
                        let connect = conn.clone();
                        let remove = conn.name.clone();
                        h_flex()
                            .id(("saved", ix))
                            .group("saved-row")
                            .w_full()
                            .gap_1()
                            .px_2()
                            .py_1p5()
                            .rounded(theme.radius)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.sidebar_accent))
                            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                                this.fill(&fill, window, cx);
                                if e.click_count() >= 2 {
                                    this.connect(window, cx);
                                }
                            }))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().text_sm().truncate().child(conn.name.clone()))
                                    .child(
                                        div()
                                            .text_xs()
                                            .truncate()
                                            .text_color(theme.muted_foreground)
                                            .child(connections::redact(&conn.uri)),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .invisible()
                                    .group_hover("saved-row", |s| s.visible())
                                    .child(
                                        Button::new(("connect-saved", ix))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Play)
                                            .tooltip("Connect")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.fill(&connect, window, cx);
                                                this.connect(window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new(("remove-saved", ix))
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::Delete)
                                            .tooltip("Remove")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.remove(&remove, cx);
                                            })),
                                    ),
                            )
                    })),
            )
    }
}

impl Render for ConnectView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let form = v_flex()
            .w(px(560.))
            .gap_4()
            .p_6()
            .rounded(theme.radius_lg)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(
                v_flex()
                    .gap_1()
                    .child(div().text_xl().font_weight(FontWeight::SEMIBOLD).child("New connection"))
                    .child(ui::muted("Connect to MongoDB 4.2 or newer, including 4.2-compatible services like Open Telekom Cloud DDS.", cx)),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .child(ui::label("CONNECTION STRING", cx))
                    .child(Input::new(&self.uri).aria_label("Connection string")),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .child(ui::label("NAME", cx))
                    .child(Input::new(&self.name).aria_label("Connection name")),
            )
            .child(
                Checkbox::new("save-password")
                    .label("Save password with this connection")
                    .checked(self.save_password)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.save_password = *checked;
                        cx.notify();
                    })),
            )
            .when_some(self.error.as_ref(), |d, e| d.child(ui::error_banner(e, cx)))
            .child(
                h_flex().justify_end().child(
                    Button::new("connect")
                        .primary()
                        .label(if self.connecting { "Connecting…" } else { "Connect" })
                        .loading(self.connecting)
                        .disabled(self.connecting)
                        .on_click(cx.listener(|this, _, window, cx| this.connect(window, cx))),
                ),
            );

        h_flex()
            .size_full()
            .child(self.render_saved(cx))
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .bg(cx.theme().muted.opacity(0.3))
                    .child(form),
            )
    }
}
