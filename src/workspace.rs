//! The connected workspace: database tree on the left, collection tabs on the right.

use crate::collection::CollectionView;
use crate::ui;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rongo_core::mongo::{self, CollectionInfo, CollectionKind, DatabaseInfo, Mongo, Namespace, ServerInfo, human_size};

pub struct Disconnect;

struct DbNode {
    info: DatabaseInfo,
    expanded: bool,
    loading: bool,
    collections: Option<Vec<CollectionInfo>>,
}

/// What the sidebar asks for confirmation on.
#[derive(Clone, PartialEq)]
enum PendingDrop {
    Database(String),
    Collection(Namespace),
}

pub struct Workspace {
    mongo: Mongo,
    info: ServerInfo,
    name: String,
    dbs: Vec<DbNode>,
    loading: bool,
    error: Option<String>,
    filter: Entity<InputState>,
    /// Database the "new collection" form is open for; `Some("")` asks for a database too.
    creating_in: Option<String>,
    new_db: Entity<InputState>,
    new_coll: Entity<InputState>,
    pending_drop: Option<PendingDrop>,
    tabs: Vec<Entity<CollectionView>>,
    active: usize,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Disconnect> for Workspace {}

impl Workspace {
    pub fn new(mongo: Mongo, info: ServerInfo, name: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
        let new_db = cx.new(|cx| InputState::new(window, cx).placeholder("Database name"));
        let new_coll = cx.new(|cx| InputState::new(window, cx).placeholder("Collection name"));
        let subs = vec![
            cx.subscribe(&filter, |_, _, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&new_coll, window, |this, _, e: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.create_collection(window, cx);
                }
            }),
        ];
        let mut this = Self {
            mongo,
            info,
            name,
            dbs: Vec::new(),
            loading: false,
            error: None,
            filter,
            creating_in: None,
            new_db,
            new_coll,
            pending_drop: None,
            tabs: Vec::new(),
            active: 0,
            _subscriptions: subs,
        };
        this.refresh(cx);
        this
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.loading = true;
        self.error = None;
        let mongo = self.mongo.clone();
        let task = mongo::spawn(async move { mongo.list_databases().await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(infos) => {
                        // Keep expanded databases expanded across refreshes.
                        let expanded: Vec<String> =
                            this.dbs.iter().filter(|d| d.expanded).map(|d| d.info.name.clone()).collect();
                        this.dbs = infos
                            .into_iter()
                            .map(|info| DbNode {
                                expanded: false,
                                loading: false,
                                collections: None,
                                info,
                            })
                            .collect();
                        for name in expanded {
                            this.toggle_db(&name, cx);
                        }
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

    fn load_collections(&mut self, db: &str, cx: &mut Context<Self>) {
        let Some(node) = self.dbs.iter_mut().find(|d| d.info.name == db) else { return };
        node.loading = true;
        let mongo = self.mongo.clone();
        let name = db.to_string();
        let task = mongo::spawn({
            let name = name.clone();
            async move { mongo.list_collections(&name).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(node) = this.dbs.iter_mut().find(|d| d.info.name == name) {
                    node.loading = false;
                    match result {
                        Ok(colls) => node.collections = Some(colls),
                        Err(e) => this.error = Some(format!("{e:#}")),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn toggle_db(&mut self, db: &str, cx: &mut Context<Self>) {
        let Some(node) = self.dbs.iter_mut().find(|d| d.info.name == db) else { return };
        node.expanded = !node.expanded;
        if node.expanded && node.collections.is_none() && !node.loading {
            self.load_collections(db, cx);
        }
        cx.notify();
    }

    pub fn open(&mut self, ns: Namespace, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ix) = self.tabs.iter().position(|t| t.read(cx).ns == ns) {
            self.active = ix;
        } else {
            let mongo = self.mongo.clone();
            let view = cx.new(|cx| CollectionView::new(mongo, ns, window, cx));
            self.tabs.push(view);
            self.active = self.tabs.len() - 1;
        }
        cx.notify();
    }

    fn close_tab(&mut self, ix: usize, cx: &mut Context<Self>) {
        if ix < self.tabs.len() {
            self.tabs.remove(ix);
            if self.active >= self.tabs.len() {
                self.active = self.tabs.len().saturating_sub(1);
            } else if self.active > ix {
                self.active -= 1;
            }
            cx.notify();
        }
    }

    /// Keep only the tabs for which `keep(index)` is true.
    fn retain_tabs(&mut self, keep: impl Fn(usize) -> bool, cx: &mut Context<Self>) {
        let (kept, active) = retain_indices(self.tabs.len(), self.active, keep);
        let old = std::mem::take(&mut self.tabs);
        self.tabs = old.into_iter().enumerate().filter(|(ix, _)| kept.contains(ix)).map(|(_, t)| t).collect();
        self.active = active;
        cx.notify();
    }

    fn tab_menu(
        menu: gpui_kit::component::menu::PopupMenu,
        this: WeakEntity<Self>,
        ix: usize,
        count: usize,
        ns: String,
    ) -> gpui_kit::component::menu::PopupMenu {
        let act = |f: fn(&mut Self, usize, &mut Context<Self>)| {
            let this = this.clone();
            move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                this.update(cx, |w, cx| f(w, ix, cx)).ok();
            }
        };
        menu.item(PopupMenuItem::new("Close").on_click(act(|w, ix, cx| w.close_tab(ix, cx))))
            .item(
                PopupMenuItem::new("Close others")
                    .disabled(count <= 1)
                    .on_click(act(|w, ix, cx| w.retain_tabs(|i| i == ix, cx))),
            )
            .item(
                PopupMenuItem::new("Close tabs to the right")
                    .disabled(ix + 1 >= count)
                    .on_click(act(|w, ix, cx| w.retain_tabs(|i| i <= ix, cx))),
            )
            .item(PopupMenuItem::new("Close all").on_click(act(|w, _, cx| w.retain_tabs(|_| false, cx))))
            .separator()
            .item(PopupMenuItem::new("Copy namespace").on_click(move |_, _, cx| {
                cx.write_to_clipboard(ClipboardItem::new_string(ns.clone()));
            }))
    }

    fn start_create(&mut self, db: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.creating_in = Some(db.unwrap_or_default());
        self.new_db.update(cx, |s, cx| s.set_value("", window, cx));
        self.new_coll.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.focus(window, cx);
        });
        if self.creating_in.as_deref() == Some("") {
            self.new_db.update(cx, |s, cx| s.focus(window, cx));
        }
        cx.notify();
    }

    fn create_collection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(db) = self.creating_in.clone() else { return };
        let db = if db.is_empty() { self.new_db.read(cx).value().trim().to_string() } else { db };
        let coll = self.new_coll.read(cx).value().trim().to_string();
        if db.is_empty() || coll.is_empty() {
            self.error = Some("Enter a database and a collection name.".into());
            cx.notify();
            return;
        }
        let ns = Namespace::new(db.clone(), coll);
        let mongo = self.mongo.clone();
        let task = mongo::spawn({
            let ns = ns.clone();
            async move { mongo.create_collection(&ns).await }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(()) => {
                        this.creating_in = None;
                        this.error = None;
                        if !this.dbs.iter().any(|d| d.info.name == db) {
                            this.dbs.push(DbNode {
                                info: DatabaseInfo { name: db.clone(), size_on_disk: None },
                                expanded: false,
                                loading: false,
                                collections: None,
                            });
                            this.dbs.sort_by(|a, b| a.info.name.cmp(&b.info.name));
                        }
                        if let Some(node) = this.dbs.iter_mut().find(|d| d.info.name == db) {
                            node.expanded = true;
                        }
                        this.load_collections(&db, cx);
                        this.open(ns, window, cx);
                    }
                    Err(e) => this.error = Some(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn confirm_drop(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.pending_drop.take() else { return };
        let mongo = self.mongo.clone();
        let task = mongo::spawn({
            let target = target.clone();
            async move {
                match &target {
                    PendingDrop::Database(db) => mongo.drop_database(db).await,
                    PendingDrop::Collection(ns) => mongo.drop_collection(ns).await,
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.tabs.retain(|t| {
                            let ns = &t.read(cx).ns;
                            match &target {
                                PendingDrop::Database(db) => &ns.db != db,
                                PendingDrop::Collection(dropped) => ns != dropped,
                            }
                        });
                        this.active = this.active.min(this.tabs.len().saturating_sub(1));
                        match &target {
                            PendingDrop::Database(db) => this.dbs.retain(|d| &d.info.name != db),
                            PendingDrop::Collection(ns) => {
                                let db = ns.db.clone();
                                this.load_collections(&db, cx);
                            }
                        }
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

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .px_3()
            .py_2()
            .gap_0p5()
            .border_b_1()
            .border_color(theme.sidebar_border)
            .child(
                h_flex()
                    .gap_1()
                    .child(div().mr_1().child(ui::logo(px(20.))))
                    .child(div().flex_1().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(self.name.clone()))
                    .child(
                        Button::new("refresh")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .tooltip("Refresh databases")
                            .loading(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(crate::appearance::toggle_button("appearance", cx))
                    .child(
                        Button::new("disconnect")
                            .ghost()
                            .xsmall()
                            .icon(IconName::WindowClose)
                            .tooltip("Disconnect")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Disconnect))),
                    ),
            )
            .child(
                div().text_xs().text_color(theme.muted_foreground).child(format!(
                    "MongoDB {} · wire {} · {}",
                    self.info.version, self.info.max_wire_version, self.info.topology
                )),
            )
    }

    fn render_create_form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ask_db = self.creating_in.as_deref() == Some("");
        let theme = cx.theme();
        v_flex()
            .mx_2()
            .my_1()
            .p_2()
            .gap_1p5()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background)
            .child(ui::label(
                if ask_db {
                    "CREATE DATABASE".to_string()
                } else {
                    format!("NEW COLLECTION IN {}", self.creating_in.clone().unwrap_or_default())
                },
                cx,
            ))
            .when(ask_db, |d| d.child(Input::new(&self.new_db).small()))
            .child(Input::new(&self.new_coll).small())
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(Button::new("cancel-create").ghost().xsmall().label("Cancel").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.creating_in = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        Button::new("confirm-create")
                            .primary()
                            .xsmall()
                            .label("Create")
                            .on_click(cx.listener(|this, _, window, cx| this.create_collection(window, cx))),
                    ),
            )
    }

    fn render_drop_confirm(&self, target: &PendingDrop, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let what = match target {
            PendingDrop::Database(db) => format!("Drop database {db} and all its collections?"),
            PendingDrop::Collection(ns) => format!("Drop collection {ns}?"),
        };
        v_flex()
            .mx_2()
            .my_1()
            .p_2()
            .gap_1p5()
            .rounded(theme.radius)
            .bg(theme.danger.opacity(0.1))
            .border_1()
            .border_color(theme.danger.opacity(0.5))
            .child(div().text_sm().text_color(theme.danger).child(what))
            .child(
                h_flex()
                    .gap_1()
                    .justify_end()
                    .child(Button::new("cancel-drop").ghost().xsmall().label("Cancel").on_click(cx.listener(
                        |this, _, _, cx| {
                            this.pending_drop = None;
                            cx.notify();
                        },
                    )))
                    .child(
                        Button::new("confirm-drop")
                            .danger()
                            .xsmall()
                            .label("Drop")
                            .on_click(cx.listener(|this, _, _, cx| this.confirm_drop(cx))),
                    ),
            )
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let active_ns = self.tabs.get(self.active).map(|t| t.read(cx).ns.clone());
        let mut rows: Vec<AnyElement> = Vec::new();

        for (dbix, node) in self.dbs.iter().enumerate() {
            let db_matches = query.is_empty() || node.info.name.to_lowercase().contains(&query);
            let colls: Vec<(usize, &CollectionInfo)> = node
                .collections
                .iter()
                .flatten()
                .enumerate()
                .filter(|(_, c)| db_matches || c.name.to_lowercase().contains(&query))
                .collect();
            if !db_matches && colls.is_empty() {
                continue;
            }
            let expanded = node.expanded || (!query.is_empty() && !colls.is_empty());
            let db = node.info.name.clone();
            let db_toggle = db.clone();
            let db_create = db.clone();
            let db_drop = db.clone();
            rows.push(
                h_flex()
                    .id(("db", dbix))
                    .group("db-row")
                    .h(px(28.))
                    .px_2()
                    .gap_1()
                    .rounded(theme.radius)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.sidebar_accent))
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_db(&db_toggle, cx)))
                    .child(if expanded { IconName::ChevronDown } else { IconName::ChevronRight })
                    .child(IconName::HardDrive)
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(db.clone()))
                    .when_some(node.info.size_on_disk, |d, size| {
                        d.child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .group_hover("db-row", |s| s.invisible())
                                .child(human_size(size)),
                        )
                    })
                    .child(
                        h_flex()
                            .invisible()
                            .group_hover("db-row", |s| s.visible())
                            .child(
                                Button::new(("new-coll", dbix))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Plus)
                                    .tooltip("Create collection")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.start_create(Some(db_create.clone()), window, cx);
                                    })),
                            )
                            .child(
                                Button::new(("drop-db", dbix))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Delete)
                                    .tooltip("Drop database")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.pending_drop = Some(PendingDrop::Database(db_drop.clone()));
                                        cx.notify();
                                    })),
                            ),
                    )
                    .into_any_element(),
            );
            if self.pending_drop == Some(PendingDrop::Database(db.clone())) {
                rows.push(self.render_drop_confirm(&PendingDrop::Database(db.clone()), cx).into_any_element());
            }
            if self.creating_in.as_deref() == Some(db.as_str()) {
                rows.push(self.render_create_form(cx).into_any_element());
            }
            if !expanded {
                continue;
            }
            if node.loading && node.collections.is_none() {
                rows.push(div().pl(px(44.)).py_1().child(ui::muted("Loading…", cx)).into_any_element());
            }
            if node.collections.as_ref().is_some_and(|c| c.is_empty()) {
                rows.push(div().pl(px(44.)).py_1().child(ui::muted("No collections", cx)).into_any_element());
            }
            for (cix, coll) in colls {
                let ns = Namespace::new(db.clone(), coll.name.clone());
                let selected = active_ns.as_ref() == Some(&ns);
                let open_ns = ns.clone();
                let drop_ns = ns.clone();
                let icon = match coll.kind {
                    CollectionKind::View => IconName::Eye,
                    CollectionKind::TimeSeries => IconName::Calendar,
                    CollectionKind::Collection => IconName::Folder,
                };
                rows.push(
                    h_flex()
                        .id(SharedString::from(format!("coll-{dbix}-{cix}")))
                        .group("coll-row")
                        .h(px(26.))
                        .pl(px(30.))
                        .pr_2()
                        .gap_1p5()
                        .rounded(theme.radius)
                        .cursor_pointer()
                        .when(selected, |d| d.bg(theme.sidebar_accent).text_color(theme.sidebar_accent_foreground))
                        .hover(|s| s.bg(theme.sidebar_accent))
                        .on_click(cx.listener(move |this, _, window, cx| this.open(open_ns.clone(), window, cx)))
                        .child(icon)
                        .child(div().flex_1().min_w_0().truncate().text_sm().child(coll.name.clone()))
                        .child(
                            div().invisible().group_hover("coll-row", |s| s.visible()).child(
                                Button::new(SharedString::from(format!("drop-{dbix}-{cix}")))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Delete)
                                    .tooltip("Drop collection")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.pending_drop = Some(PendingDrop::Collection(drop_ns.clone()));
                                        cx.notify();
                                    })),
                            ),
                        )
                        .into_any_element(),
                );
                if self.pending_drop == Some(PendingDrop::Collection(ns.clone())) {
                    rows.push(self.render_drop_confirm(&PendingDrop::Collection(ns), cx).into_any_element());
                }
            }
        }
        if rows.is_empty() && !self.loading {
            rows.push(div().px_2().child(ui::muted("No databases", cx)).into_any_element());
        }
        v_flex().id("db-tree").flex_1().min_h_0().px_1().gap_px().overflow_y_scrollbar().children(rows)
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w(px(280.))
            .flex_shrink_0()
            .h_full()
            .bg(theme.sidebar)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(self.render_header(cx))
            .child(
                h_flex()
                    .px_2()
                    .py_2()
                    .gap_1()
                    .child(div().flex_1().child(Input::new(&self.filter).small().cleanable(true)))
                    .child(
                        Button::new("create-db")
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .tooltip("Create database")
                            .on_click(cx.listener(|this, _, window, cx| this.start_create(None, window, cx))),
                    ),
            )
            .when(self.creating_in.as_deref() == Some(""), |d| d.child(self.render_create_form(cx)))
            .when_some(self.error.clone(), |d, e| d.child(div().px_2().pb_2().child(ui::error_banner(&e, cx))))
            .child(self.render_tree(cx))
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity().downgrade();
        let count = self.tabs.len();
        let tabs = self.tabs.iter().enumerate().map(|(ix, view)| {
            let ns = view.read(cx).ns.clone();
            let close = cx.entity().downgrade();
            let menu_target = cx.entity().downgrade();
            let ns_text = ns.to_string();
            // The menu sits on the tab's label: Tab itself cannot take one inside a
            // TabBar. A left click there still reaches the tab and selects it.
            Tab::new()
                .child(
                    div()
                        .id(("tab-label", ix))
                        .child(ns_text.clone())
                        .context_menu(move |menu, _, _| {
                            Self::tab_menu(menu, menu_target.clone(), ix, count, ns_text.clone())
                        }),
                )
                .suffix(
                Button::new(("close-tab", ix)).ghost().xsmall().icon(IconName::Close).on_click(move |_, _, app| {
                    close.update(app, |w, cx| w.close_tab(ix, cx)).ok();
                }),
            )
        });
        TabBar::new("collection-tabs")
            .selected_index(self.active)
            .on_click(move |ix, _, app| {
                let ix = *ix;
                this.update(app, |w, cx| {
                    w.active = ix;
                    cx.notify();
                })
                .ok();
            })
            .children(tabs)
    }
}

impl Render for Workspace {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if let Some(view) = self.tabs.get(self.active) {
            v_flex()
                .size_full()
                .child(self.render_tabs(cx))
                .child(div().flex_1().min_h_0().child(view.clone()))
                .into_any_element()
        } else {
            ui::empty_state(
                "No collection open",
                "Pick a collection in the sidebar, or create one with +.",
                cx,
            )
            .into_any_element()
        };
        h_flex()
            .size_full()
            .child(self.render_sidebar(cx))
            .child(div().flex_1().min_w_0().h_full().child(content))
    }
}

/// Which of `len` tabs survive `keep`, and the new active index: the active
/// tab if it stays, otherwise the closest kept tab before it (or the first).
fn retain_indices(len: usize, active: usize, keep: impl Fn(usize) -> bool) -> (Vec<usize>, usize) {
    let kept: Vec<usize> = (0..len).filter(|ix| keep(*ix)).collect();
    let new_active = match kept.iter().position(|ix| *ix == active) {
        Some(pos) => pos,
        None => kept.iter().filter(|ix| **ix < active).count().saturating_sub(1),
    };
    (kept, new_active)
}

#[cfg(test)]
mod tests {
    use super::retain_indices;

    #[test]
    fn close_others_keeps_only_the_clicked_tab() {
        assert_eq!(retain_indices(4, 3, |i| i == 1), (vec![1], 0));
    }

    #[test]
    fn close_right_keeps_active_when_left_of_cut() {
        assert_eq!(retain_indices(5, 1, |i| i <= 2), (vec![0, 1, 2], 1));
    }

    #[test]
    fn close_right_moves_active_to_last_kept() {
        assert_eq!(retain_indices(5, 4, |i| i <= 2), (vec![0, 1, 2], 2));
    }

    #[test]
    fn close_all_leaves_nothing() {
        assert_eq!(retain_indices(3, 2, |_| false), (vec![], 0));
    }
}
