//! The Documents tab: query bar, paged results, insert / edit / clone / delete.

use crate::ui;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use rongo_core::export::Format;
use rongo_core::mongo::{self, FindQuery, Mongo, Namespace};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use rongo_core::shell::{self, Printed};

const PAGE_SIZES: [i64; 4] = [10, 20, 50, 100];
const COLLAPSED_LINES: usize = 14;

struct DocItem {
    doc: bson::Document,
    printed: Printed,
    expanded: bool,
}

/// A bulk operation on everything the current filter matches.
enum Bulk {
    Exporting { path: std::path::PathBuf, progress: Arc<AtomicU64> },
    ConfirmDelete {
        filter: bson::Document,
        /// `None` while counting.
        count: Option<u64>,
        /// Present when the filter is empty: type the collection name to confirm.
        confirm: Option<Entity<InputState>>,
        deleting: bool,
        error: Option<String>,
    },
}

enum RowMode {
    Edit { editor: Entity<EditorState>, error: Option<String>, saving: bool },
    ConfirmDelete { deleting: bool, error: Option<String> },
}

pub struct DocumentsView {
    mongo: Mongo,
    ns: Namespace,
    filter: Entity<InputState>,
    project: Entity<InputState>,
    sort: Entity<InputState>,
    show_options: bool,
    page_size: i64,
    page: u64,
    items: Vec<DocItem>,
    total: Option<u64>,
    loading: bool,
    error: Option<String>,
    notice: Option<String>,
    /// Row being edited or confirmed for deletion, by index into `items`.
    row: Option<(usize, RowMode)>,
    insert: Option<(Entity<EditorState>, Option<String>)>,
    bulk: Option<Bulk>,
    /// Ties query results to the request that produced them.
    request: u64,
    _subscriptions: Vec<Subscription>,
}

fn editor(text: String, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
    cx.new(|cx| EditorState::new(window, cx).line_number(true).auto_close(true).default_value(text))
}

impl DocumentsView {
    pub fn new(mongo: Mongo, ns: Namespace, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Filter, e.g. { status: \"active\", age: { $gt: 30 } }"));
        let project = cx.new(|cx| InputState::new(window, cx).placeholder("Project, e.g. { name: 1, _id: 0 }"));
        let sort = cx.new(|cx| InputState::new(window, cx).placeholder("Sort, e.g. { createdAt: -1 }"));
        let mut subs = Vec::new();
        for input in [&filter, &project, &sort] {
            subs.push(cx.subscribe_in(input, window, |this, _, e: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = e {
                    this.page = 0;
                    this.run(cx);
                }
            }));
        }
        let mut this = Self {
            mongo,
            ns,
            filter,
            project,
            sort,
            show_options: false,
            page_size: 20,
            page: 0,
            items: Vec::new(),
            total: None,
            loading: false,
            error: None,
            notice: None,
            row: None,
            insert: None,
            bulk: None,
            request: 0,
            _subscriptions: subs,
        };
        this.run(cx);
        this
    }

    fn query(&self, cx: &App) -> Result<FindQuery, String> {
        let parse = |state: &Entity<InputState>, what: &str| {
            shell::parse_document(&state.read(cx).value()).map_err(|e| format!("{what}: {e}"))
        };
        let filter = parse(&self.filter, "Filter")?;
        let projection = parse(&self.project, "Project")?;
        let sort = parse(&self.sort, "Sort")?;
        Ok(FindQuery {
            filter,
            projection: (!projection.is_empty()).then_some(projection),
            sort: (!sort.is_empty()).then_some(sort),
            skip: self.page * self.page_size as u64,
            limit: self.page_size,
        })
    }

    pub fn run(&mut self, cx: &mut Context<Self>) {
        let query = match self.query(cx) {
            Ok(q) => q,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.request += 1;
        let request = self.request;
        self.loading = true;
        self.error = None;
        self.row = None;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move { mongo.find(&ns, query).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.request != request {
                    return;
                }
                this.loading = false;
                match result {
                    Ok(r) => {
                        this.total = r.total;
                        this.items = r
                            .docs
                            .into_iter()
                            .map(|doc| DocItem { printed: shell::print_document(&doc), doc, expanded: false })
                            .collect();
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

    fn reset_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.filter, &self.project, &self.sort] {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.page = 0;
        self.run(cx);
    }

    fn start_insert(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let text = text.unwrap_or_else(|| "{\n  \n}".to_string());
        let ed = editor(text, window, cx);
        ed.update(cx, |s, cx| s.focus(window, cx));
        self.insert = Some((ed, None));
        cx.notify();
    }

    fn save_insert(&mut self, cx: &mut Context<Self>) {
        let Some((ed, error)) = &mut self.insert else { return };
        let text = ed.read(cx).value().to_string();
        let docs = match shell::parse_document_array(&text) {
            Ok(d) if d.is_empty() => {
                *error = Some("Nothing to insert.".into());
                cx.notify();
                return;
            }
            Ok(d) => d,
            Err(e) => {
                *error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move { mongo.insert_many(&ns, docs).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(n) => {
                        this.insert = None;
                        this.notice = Some(format!("Inserted {n} document{}.", if n == 1 { "" } else { "s" }));
                        this.run(cx);
                    }
                    Err(e) => {
                        if let Some((_, error)) = &mut this.insert {
                            *error = Some(format!("{e:#}"));
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_edit(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(ix) else { return };
        let ed = editor(item.printed.text.clone(), window, cx);
        ed.update(cx, |s, cx| s.focus(window, cx));
        self.row = Some((ix, RowMode::Edit { editor: ed, error: None, saving: false }));
        cx.notify();
    }

    fn save_edit(&mut self, cx: &mut Context<Self>) {
        let Some((ix, RowMode::Edit { editor, error, saving })) = &mut self.row else { return };
        let ix = *ix;
        let Some(id) = self.items.get(ix).and_then(|i| i.doc.get("_id").cloned()) else {
            *error = Some("This document has no _id and cannot be updated in place.".into());
            cx.notify();
            return;
        };
        let replacement = match shell::parse_document(&editor.read(cx).value()) {
            Ok(d) => d,
            Err(e) => {
                *error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        *saving = true;
        *error = None;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn({
            let replacement = replacement.clone();
            async move { mongo.replace_one(&ns, id, replacement).await }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        let mut stored = replacement;
                        if let Some(item) = this.items.get_mut(ix) {
                            if !stored.contains_key("_id") {
                                let mut with_id = bson::doc! { "_id": item.doc.get("_id").cloned().unwrap() };
                                with_id.extend(stored);
                                stored = with_id;
                            }
                            item.printed = shell::print_document(&stored);
                            item.doc = stored;
                        }
                        this.row = None;
                        this.notice = Some("Document updated.".into());
                    }
                    Err(e) => {
                        if let Some((_, RowMode::Edit { error, saving, .. })) = &mut this.row {
                            *saving = false;
                            *error = Some(format!("{e:#}"));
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

    fn clone_doc(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.items.get(ix) else { return };
        let mut copy = item.doc.clone();
        copy.remove("_id");
        self.start_insert(Some(shell::to_shell_string(&copy)), window, cx);
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        let Some((ix, RowMode::ConfirmDelete { deleting, error })) = &mut self.row else { return };
        let ix = *ix;
        let Some(id) = self.items.get(ix).and_then(|i| i.doc.get("_id").cloned()) else {
            *error = Some("This document has no _id and cannot be deleted from here.".into());
            cx.notify();
            return;
        };
        *deleting = true;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move { mongo.delete_one(&ns, id).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.row = None;
                        if ix < this.items.len() {
                            this.items.remove(ix);
                        }
                        this.total = this.total.map(|t| t.saturating_sub(1));
                        this.notice = Some("Document deleted.".into());
                    }
                    Err(e) => {
                        if let Some((_, RowMode::ConfirmDelete { deleting, error })) = &mut this.row {
                            *deleting = false;
                            *error = Some(format!("{e:#}"));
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

    fn start_export(&mut self, format: Format, cx: &mut Context<Self>) {
        if matches!(self.bulk, Some(Bulk::Exporting { .. })) {
            return;
        }
        let query = match self.query(cx) {
            Ok(q) => q,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        let dir = dirs::download_dir().or_else(dirs::home_dir).unwrap_or_else(|| ".".into());
        let name = format!("{}.{}", self.ns.coll, format.extension());
        let chosen = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn(async move |this, cx| {
            let path = match chosen.await {
                Ok(Ok(Some(path))) => path,
                Ok(Ok(None)) | Err(_) => return, // cancelled
                Ok(Err(e)) => {
                    this.update(cx, |this, cx| {
                        this.error = Some(format!("Could not open the save dialog: {e:#}"));
                        cx.notify();
                    })
                    .ok();
                    return;
                }
            };
            let progress = Arc::new(AtomicU64::new(0));
            let Ok((mongo, ns)) = this.update(cx, |this, cx| {
                this.bulk = Some(Bulk::Exporting { path: path.clone(), progress: progress.clone() });
                this.error = None;
                this.notice = None;
                cx.notify();
                (this.mongo.clone(), this.ns.clone())
            }) else {
                return;
            };
            let task = mongo::spawn({
                let (path, progress) = (path.clone(), progress.clone());
                async move { mongo.export(&ns, query, format, path, progress).await }
            });
            // Redraw the counter while the export runs.
            let ticker = this.clone();
            cx.spawn(async move |cx| {
                loop {
                    cx.background_executor().timer(Duration::from_millis(250)).await;
                    let running = ticker
                        .update(cx, |this, cx| {
                            cx.notify();
                            matches!(this.bulk, Some(Bulk::Exporting { .. }))
                        })
                        .unwrap_or(false);
                    if !running {
                        break;
                    }
                }
            })
            .detach();
            let result = task.await;
            this.update(cx, |this, cx| {
                this.bulk = None;
                match result {
                    Ok(n) => {
                        this.notice = Some(format!(
                            "Exported {n} document{} to {}",
                            if n == 1 { "" } else { "s" },
                            path.display()
                        ))
                    }
                    Err(e) => this.error = Some(format!("Export failed: {e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn start_delete_matching(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let filter = match shell::parse_document(&self.filter.read(cx).value()) {
            Ok(f) => f,
            Err(e) => {
                self.error = Some(format!("Filter: {e}"));
                cx.notify();
                return;
            }
        };
        // Empty filter = everything: ask for the collection name, with a
        // placeholder that cannot be mistaken for an answer.
        let confirm = filter
            .is_empty()
            .then(|| cx.new(|cx| InputState::new(window, cx).placeholder("collection name")));
        self.bulk = Some(Bulk::ConfirmDelete { filter: filter.clone(), count: None, confirm, deleting: false, error: None });
        self.error = None;
        self.notice = None;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move { mongo.count(&ns, filter).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if let Some(Bulk::ConfirmDelete { count, error, .. }) = &mut this.bulk {
                    match result {
                        Ok(n) => *count = Some(n),
                        Err(e) => *error = Some(format!("Counting failed: {e:#}")),
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn delete_matching(&mut self, cx: &mut Context<Self>) {
        let ns_coll = self.ns.coll.clone();
        let Some(Bulk::ConfirmDelete { filter, count: Some(_), confirm, deleting, error }) = &mut self.bulk else {
            return;
        };
        if let Some(input) = confirm
            && input.read(cx).value().trim() != ns_coll
        {
            *error = Some(format!("Type {ns_coll} to confirm deleting every document."));
            cx.notify();
            return;
        }
        *deleting = true;
        *error = None;
        let filter = filter.clone();
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move { mongo.delete_many(&ns, filter).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(n) => {
                        this.bulk = None;
                        this.notice = Some(format!("Deleted {n} document{}.", if n == 1 { "" } else { "s" }));
                        this.page = 0;
                        this.run(cx);
                    }
                    Err(e) => {
                        if let Some(Bulk::ConfirmDelete { deleting, error, .. }) = &mut this.bulk {
                            *deleting = false;
                            *error = Some(format!("{e:#}"));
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

    fn render_bulk(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        match self.bulk.as_ref()? {
            Bulk::Exporting { path, progress } => Some(
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(theme.radius)
                    .bg(theme.muted)
                    .text_sm()
                    .child(IconName::LoaderCircle)
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "Exporting to {} … {} documents",
                        path.display(),
                        progress.load(Ordering::Relaxed)
                    )))
                    .into_any_element(),
            ),
            Bulk::ConfirmDelete { filter, count, confirm, deleting, error } => {
                let everything = filter.is_empty();
                let message = match count {
                    None => "Counting matching documents…".to_string(),
                    Some(0) => "No documents match this filter.".to_string(),
                    Some(n) if everything => format!("This deletes ALL {n} documents in {}. It cannot be undone.", self.ns),
                    Some(n) => format!(
                        "Delete {n} document{} in {} matching {}? This cannot be undone.",
                        if *n == 1 { "" } else { "s" },
                        self.ns,
                        shell::to_shell_string_inline(&bson::Bson::Document(filter.clone()))
                    ),
                };
                let can_delete = matches!(count, Some(n) if *n > 0) && !deleting;
                Some(
                    v_flex()
                        .gap_2()
                        .p_3()
                        .rounded(theme.radius)
                        .border_1()
                        .border_color(theme.danger)
                        .bg(theme.danger.opacity(0.08))
                        .child(div().text_sm().text_color(theme.danger).whitespace_normal().child(message))
                        .when_some(confirm.as_ref().filter(|_| can_delete), |d, input| {
                            d.child(
                                h_flex()
                                    .gap_2()
                                    .child(ui::muted(format!("Type {} to confirm:", self.ns.coll), cx))
                                    .child(div().w(px(220.)).child(Input::new(input).small())),
                            )
                        })
                        .when_some(error.as_ref(), |d, e| d.child(ui::error_banner(e, cx)))
                        .child(
                            h_flex()
                                .gap_2()
                                .justify_end()
                                .child(Button::new("cancel-bulk-delete").ghost().small().label("Cancel").on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.bulk = None;
                                        cx.notify();
                                    },
                                )))
                                .child(
                                    Button::new("confirm-bulk-delete")
                                        .danger()
                                        .small()
                                        .label(match count {
                                            Some(n) if *n > 0 => format!("Delete {n}"),
                                            _ => "Delete".to_string(),
                                        })
                                        .loading(*deleting)
                                        .disabled(!can_delete)
                                        .on_click(cx.listener(|this, _, _, cx| this.delete_matching(cx))),
                                ),
                        )
                        .into_any_element(),
                )
            }
        }
    }

    fn copy(&mut self, ix: usize, cx: &mut Context<Self>) {
        if let Some(item) = self.items.get(ix) {
            cx.write_to_clipboard(ClipboardItem::new_string(item.printed.text.clone()));
            self.notice = Some("Copied to clipboard.".into());
            cx.notify();
        }
    }

    fn render_query_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().child(Input::new(&self.filter).prefix(div().text_xs().font_weight(FontWeight::SEMIBOLD).child("Filter"))))
                    .child(
                        Button::new("options")
                            .ghost()
                            .label(if self.show_options { "Fewer options" } else { "More options" })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_options = !this.show_options;
                                cx.notify();
                            })),
                    )
                    .child(Button::new("reset").ghost().label("Reset").on_click(cx.listener(|this, _, window, cx| this.reset_query(window, cx))))
                    .child(
                        Button::new("find")
                            .primary()
                            .label("Find")
                            .loading(self.loading)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.page = 0;
                                this.run(cx);
                            })),
                    ),
            )
            .when(self.show_options, |d| {
                d.child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(Input::new(&self.project).prefix(div().text_xs().font_weight(FontWeight::SEMIBOLD).child("Project"))))
                        .child(div().flex_1().child(Input::new(&self.sort).prefix(div().text_xs().font_weight(FontWeight::SEMIBOLD).child("Sort")))),
                )
            })
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let start = self.page * self.page_size as u64;
        let shown = self.items.len() as u64;
        let range = if shown == 0 {
            "0".to_string()
        } else {
            format!("{}–{}", start + 1, start + shown)
        };
        let of = match self.total {
            Some(t) => format!("{range} of {t}"),
            None => range,
        };
        let has_next = match self.total {
            Some(t) => start + shown < t,
            None => shown as i64 == self.page_size,
        };
        h_flex()
            .gap_2()
            .child(
                Button::new("add-data")
                    .outline()
                    .small()
                    .icon(IconName::Plus)
                    .label("Insert document")
                    .on_click(cx.listener(|this, _, window, cx| this.start_insert(None, window, cx))),
            )
            .child({
                let this = cx.entity().downgrade();
                Button::new("export")
                    .outline()
                    .small()
                    .icon(IconName::ArrowDown)
                    .label("Export")
                    .tooltip("Export every document matching the filter, projection and sort")
                    .disabled(matches!(self.bulk, Some(Bulk::Exporting { .. })))
                    .dropdown_menu(move |menu, _, _| {
                        let item = |label: &'static str, format: Format| {
                            let this = this.clone();
                            PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                this.update(cx, |v, cx| v.start_export(format, cx)).ok();
                            })
                        };
                        menu.item(item("JSON", Format::Json))
                            .item(item("JSON (canonical, exact types)", Format::JsonCanonical))
                            .item(item("CSV", Format::Csv))
                    })
            })
            .child(
                Button::new("delete-matching")
                    .ghost()
                    .small()
                    .icon(IconName::Delete)
                    .label("Delete matching")
                    .tooltip("Delete every document matching the filter")
                    .on_click(cx.listener(|this, _, window, cx| this.start_delete_matching(window, cx))),
            )
            .child(div().flex_1())
            .child(ui::muted(of, cx))
            .child(
                h_flex().gap_0p5().children(PAGE_SIZES.iter().map(|&n| {
                    Button::new(("page-size", n as usize))
                        .xsmall()
                        .map(|b| if n == self.page_size { b.primary() } else { b.ghost() })
                        .label(n.to_string())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.page_size = n;
                            this.page = 0;
                            this.run(cx);
                        }))
                })),
            )
            .child(
                Button::new("prev")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronLeft)
                    .disabled(self.page == 0 || self.loading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page = this.page.saturating_sub(1);
                        this.run(cx);
                    })),
            )
            .child(
                Button::new("next")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronRight)
                    .disabled(!has_next || self.loading)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.page += 1;
                        this.run(cx);
                    })),
            )
            .child(
                Button::new("refresh-docs")
                    .ghost()
                    .small()
                    .icon(IconName::RefreshCw)
                    .tooltip("Refresh")
                    .on_click(cx.listener(|this, _, _, cx| this.run(cx))),
            )
    }

    fn render_insert(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let (ed, error) = self.insert.as_ref()?;
        let theme = cx.theme();
        Some(
            v_flex()
                .gap_2()
                .p_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(theme.primary)
                .child(ui::label("INSERT DOCUMENT — one document, or an array of documents", cx))
                .child(Editor::new(ed).h(px(220.)))
                .when_some(error.as_ref(), |d, e| d.child(ui::error_banner(e, cx)))
                .child(
                    h_flex()
                        .gap_2()
                        .justify_end()
                        .child(Button::new("cancel-insert").ghost().small().label("Cancel").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.insert = None;
                                cx.notify();
                            },
                        )))
                        .child(
                            Button::new("save-insert")
                                .primary()
                                .small()
                                .label("Insert")
                                .on_click(cx.listener(|this, _, _, cx| this.save_insert(cx))),
                        ),
                ),
        )
    }

    fn render_item(&self, ix: usize, item: &DocItem, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let card = v_flex()
            .id(("doc", ix))
            .group("doc-card")
            .w_full()
            .p_3()
            .gap_2()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .bg(theme.background);

        match &self.row {
            Some((row, RowMode::Edit { editor, error, saving })) if *row == ix => {
                let lines = editor.read(cx).value().lines().count().clamp(4, 30);
                return card
                    .border_color(theme.primary)
                    .child(Editor::new(editor).h(px(lines as f32 * 20.0 + 16.0)))
                    .when_some(error.as_ref(), |d, e| d.child(ui::error_banner(e, cx)))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(ui::muted("Editing replaces the whole document. _id cannot change.", cx))
                            .child(div().flex_1())
                            .child(Button::new("cancel-edit").ghost().small().label("Cancel").on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.row = None;
                                    cx.notify();
                                },
                            )))
                            .child(
                                Button::new("save-edit")
                                    .primary()
                                    .small()
                                    .label("Update")
                                    .loading(*saving)
                                    .on_click(cx.listener(|this, _, _, cx| this.save_edit(cx))),
                            ),
                    )
                    .into_any_element();
            }
            _ => {}
        }

        let (shown, hidden) = match (item.expanded, ui::truncate_lines(&item.printed, COLLAPSED_LINES)) {
            (false, Some((short, hidden))) => (short, hidden),
            _ => (item.printed.clone(), 0),
        };
        let confirm = match &self.row {
            Some((row, RowMode::ConfirmDelete { deleting, error })) if *row == ix => Some((*deleting, error.clone())),
            _ => None,
        };
        let action = |id: &'static str, icon: IconName, tip: &'static str| {
            Button::new((id, ix)).ghost().xsmall().icon(icon).tooltip(tip)
        };
        card.when(confirm.is_some(), |d| d.border_color(theme.danger).bg(theme.danger.opacity(0.06)))
            .child(
                h_flex()
                    .items_start()
                    .child(div().flex_1().min_w_0().child(ui::code(&shown, cx)))
                    .child(
                        h_flex()
                            .invisible()
                            .group_hover("doc-card", |s| s.visible())
                            .child(action("edit", IconName::Replace, "Edit").on_click(cx.listener(move |this, _, window, cx| this.start_edit(ix, window, cx))))
                            .child(action("copy", IconName::Copy, "Copy").on_click(cx.listener(move |this, _, _, cx| this.copy(ix, cx))))
                            .child(action("clone", IconName::Plus, "Clone").on_click(cx.listener(move |this, _, window, cx| this.clone_doc(ix, window, cx))))
                            .child(action("delete", IconName::Delete, "Delete").on_click(cx.listener(move |this, _, _, cx| {
                                this.row = Some((ix, RowMode::ConfirmDelete { deleting: false, error: None }));
                                cx.notify();
                            }))),
                    ),
            )
            .when(hidden > 0 || item.expanded && ui::truncate_lines(&item.printed, COLLAPSED_LINES).is_some(), |d| {
                d.child(
                    Button::new(("expand", ix))
                        .link()
                        .xsmall()
                        .label(if item.expanded { "Show less".to_string() } else { format!("Show {hidden} more lines") })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(item) = this.items.get_mut(ix) {
                                item.expanded = !item.expanded;
                            }
                            cx.notify();
                        })),
                )
            })
            .when_some(confirm, |d, (deleting, error)| {
                d.when_some(error, |d, e| d.child(ui::error_banner(&e, cx))).child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().text_sm().text_color(theme.danger).child("Delete this document?"))
                        .child(Button::new("cancel-delete").ghost().small().label("Cancel").on_click(cx.listener(
                            |this, _, _, cx| {
                                this.row = None;
                                cx.notify();
                            },
                        )))
                        .child(
                            Button::new("confirm-delete")
                                .danger()
                                .small()
                                .label("Delete")
                                .loading(deleting)
                                .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Render for DocumentsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let items: Vec<AnyElement> = self.items.iter().enumerate().map(|(ix, item)| self.render_item(ix, item, cx)).collect();
        let empty = self.items.is_empty() && !self.loading && self.error.is_none();
        v_flex()
            .size_full()
            .child(
                v_flex()
                    .p_4()
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(self.render_query_bar(cx))
                    .when_some(self.error.clone(), |d, e| d.child(ui::error_banner(&e, cx)))
                    .child(self.render_toolbar(cx))
                    .children(self.render_bulk(cx)),
            )
            .child(
                v_flex()
                    .id("documents")
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .gap_2()
                    .overflow_y_scrollbar()
                    .when_some(self.notice.clone(), |d, n| d.child(ui::info_banner(&n, cx)))
                    .children(self.render_insert(cx))
                    .when(empty, |d| d.child(div().h(px(200.)).child(ui::empty_state("No documents", "Nothing matches this query.", cx))))
                    .children(items),
            )
    }
}
