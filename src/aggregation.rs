//! The Aggregations tab: a stage-by-stage pipeline builder with per-stage
//! previews, plus a text mode that edits the whole pipeline at once.

use crate::ui;
use bson::Document;
use gpui_kit::component::{
    ActiveTheme as _, IconName, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Editor, EditorState},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rongo_core::mongo::{self, Mongo, Namespace, PREVIEW_LIMIT};
use rongo_core::shell::{self, Printed};

/// Operators offered as quick-add buttons, with a starting template.
const TEMPLATES: [(&str, &str); 10] = [
    ("$match", "{\n  $match: {\n    \n  }\n}"),
    ("$project", "{\n  $project: {\n    _id: 0,\n    \n  }\n}"),
    ("$group", "{\n  $group: {\n    _id: \"$field\",\n    count: { $sum: 1 }\n  }\n}"),
    ("$sort", "{\n  $sort: {\n    \n  }\n}"),
    ("$limit", "{\n  $limit: 10\n}"),
    ("$unwind", "{\n  $unwind: {\n    path: \"$array\",\n    preserveNullAndEmptyArrays: false\n  }\n}"),
    ("$lookup", "{\n  $lookup: {\n    from: \"other\",\n    localField: \"field\",\n    foreignField: \"_id\",\n    as: \"joined\"\n  }\n}"),
    ("$addFields", "{\n  $addFields: {\n    \n  }\n}"),
    ("$count", "{\n  $count: \"total\"\n}"),
    ("$facet", "{\n  $facet: {\n    \n  }\n}"),
];

type Outcome = Result<Vec<Printed>, String>;

struct Stage {
    editor: Entity<EditorState>,
    enabled: bool,
    collapsed: bool,
    loading: bool,
    preview: Option<Outcome>,
}

pub struct AggregationsView {
    mongo: Mongo,
    ns: Namespace,
    stages: Vec<Stage>,
    text_mode: bool,
    text: Entity<EditorState>,
    running: bool,
    results: Option<Outcome>,
    error: Option<String>,
    /// Bumped on every run so late replies are ignored.
    generation: u64,
}

fn new_editor(text: &str, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
    let text = text.to_string();
    cx.new(|cx| EditorState::new(window, cx).line_number(true).auto_close(true).default_value(text))
}

fn printed(docs: Vec<Document>) -> Vec<Printed> {
    docs.iter().map(shell::print_document).collect()
}

impl AggregationsView {
    pub fn new(mongo: Mongo, ns: Namespace, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let text = new_editor("[\n  \n]", window, cx);
        let mut this = Self {
            mongo,
            ns,
            stages: Vec::new(),
            text_mode: false,
            text,
            running: false,
            results: None,
            error: None,
            generation: 0,
        };
        this.add_stage(TEMPLATES[0].1, window, cx);
        this
    }

    fn add_stage(&mut self, template: &str, window: &mut Window, cx: &mut Context<Self>) {
        let editor = new_editor(template, window, cx);
        editor.update(cx, |s, cx| s.focus(window, cx));
        self.stages.push(Stage { editor, enabled: true, collapsed: false, loading: false, preview: None });
        cx.notify();
    }

    /// Parse the enabled stages, up to and including `through`.
    fn pipeline(&self, through: Option<usize>, cx: &App) -> Result<Vec<Document>, String> {
        if self.text_mode {
            return shell::parse_document_array(&self.text.read(cx).value()).map_err(|e| format!("Pipeline: {e}"));
        }
        let last = through.unwrap_or(self.stages.len().saturating_sub(1));
        let mut out = Vec::new();
        for (ix, stage) in self.stages.iter().enumerate().take(last + 1) {
            if !stage.enabled {
                continue;
            }
            let doc = shell::parse_document(&stage.editor.read(cx).value())
                .map_err(|e| format!("Stage {}: {e}", ix + 1))?;
            if doc.len() != 1 || !doc.keys().next().is_some_and(|k| k.starts_with('$')) {
                return Err(format!("Stage {}: a stage is one operator, like {{ $match: {{ … }} }}", ix + 1));
            }
            out.push(doc);
        }
        Ok(out)
    }

    fn preview(&mut self, ix: usize, cx: &mut Context<Self>) {
        let pipeline = match self.pipeline(Some(ix), cx) {
            Ok(p) => p,
            Err(e) => {
                self.stages[ix].preview = Some(Err(e));
                cx.notify();
                return;
            }
        };
        if pipeline.last().is_some_and(|s| s.contains_key("$out") || s.contains_key("$merge")) {
            self.stages[ix].preview = Some(Err("$out and $merge write data, so they are not previewed. Use Run.".into()));
            cx.notify();
            return;
        }
        self.stages[ix].loading = true;
        let generation = self.generation;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        let task = mongo::spawn(async move { mongo.aggregate(&ns, pipeline, Some(PREVIEW_LIMIT)).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if let Some(stage) = this.stages.get_mut(ix) {
                    stage.loading = false;
                    stage.preview = Some(result.map(printed).map_err(|e| format!("{e:#}")));
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn preview_all(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.stages.len() {
            if self.stages[ix].enabled {
                self.preview(ix, cx);
            }
        }
    }

    fn run(&mut self, cx: &mut Context<Self>) {
        let pipeline = match self.pipeline(None, cx) {
            Ok(p) => p,
            Err(e) => {
                self.error = Some(e);
                cx.notify();
                return;
            }
        };
        self.generation += 1;
        let generation = self.generation;
        self.running = true;
        self.error = None;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        // Full runs are capped so a huge result cannot freeze the UI.
        let task = mongo::spawn(async move { mongo.aggregate(&ns, pipeline, Some(1000)).await });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.running = false;
                this.results = Some(result.map(printed).map_err(|e| format!("{e:#}")));
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn toggle_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.text_mode {
            match shell::parse_document_array(&self.text.read(cx).value()) {
                Ok(stages) => {
                    self.stages.clear();
                    for stage in stages {
                        let text = shell::to_shell_string(&stage);
                        self.add_stage(&text, window, cx);
                    }
                    self.text_mode = false;
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("Fix the pipeline before switching: {e}")),
            }
        } else {
            match self.pipeline(None, cx) {
                Ok(p) => {
                    let text = shell::docs_to_shell_array(&p);
                    self.text.update(cx, |s, cx| s.set_value(text, window, cx));
                    self.text_mode = true;
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("Fix the stages before switching: {e}")),
            }
        }
        cx.notify();
    }

    fn copy_pipeline(&mut self, cx: &mut Context<Self>) {
        match self.pipeline(None, cx) {
            Ok(p) => {
                cx.write_to_clipboard(ClipboardItem::new_string(shell::docs_to_shell_array(&p)));
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
        cx.notify();
    }

    fn render_outcome(&self, id: &'static str, ix: usize, outcome: &Outcome, max_height: Pixels, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        match outcome {
            Err(e) => ui::error_banner(e, cx).into_any_element(),
            Ok(docs) if docs.is_empty() => ui::muted("No documents.", cx).into_any_element(),
            Ok(docs) => v_flex()
                .gap_1()
                .child(ui::muted(
                    if docs.len() as i64 >= PREVIEW_LIMIT && id == "stage-out" {
                        format!("First {} documents", docs.len())
                    } else {
                        format!("{} document{}", docs.len(), if docs.len() == 1 { "" } else { "s" })
                    },
                    cx,
                ))
                .child(
                    h_flex()
                        .id((id, ix))
                        .max_h(max_height)
                        .gap_2()
                        .items_start()
                        .overflow_x_scrollbar()
                        .children(docs.iter().map(|p| {
                            div()
                                .flex_shrink_0()
                                .w(px(320.))
                                .max_h(max_height)
                                .overflow_hidden()
                                .p_2()
                                .rounded(theme.radius)
                                .border_1()
                                .border_color(theme.border)
                                .child(ui::code(&ui::truncate_lines(p, 18).map(|(t, _)| t).unwrap_or_else(|| p.clone()), cx))
                        })),
                )
                .into_any_element(),
        }
    }

    fn render_stage(&self, ix: usize, stage: &Stage, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let lines = stage.editor.read(cx).value().lines().count().clamp(3, 20);
        let operator = shell::parse_document(&stage.editor.read(cx).value())
            .ok()
            .and_then(|d| d.keys().next().cloned())
            .unwrap_or_else(|| "Stage".into());
        let n = self.stages.len();
        v_flex()
            .id(("stage", ix))
            .w_full()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.border)
            .when(!stage.enabled, |d| d.opacity(0.6))
            .child(
                h_flex()
                    .px_3()
                    .py_1p5()
                    .gap_2()
                    .bg(theme.muted.opacity(0.5))
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        Button::new(("collapse", ix))
                            .ghost()
                            .xsmall()
                            .icon(if stage.collapsed { IconName::ChevronRight } else { IconName::ChevronDown })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.stages[ix].collapsed = !this.stages[ix].collapsed;
                                cx.notify();
                            })),
                    )
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(format!("Stage {}", ix + 1)))
                    .child(ui::tag(operator, theme.primary))
                    .child(
                        Checkbox::new(("enabled", ix)).label("Enabled").checked(stage.enabled).on_click(cx.listener(
                            move |this, checked: &bool, _, cx| {
                                this.stages[ix].enabled = *checked;
                                cx.notify();
                            },
                        )),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new(("preview", ix))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Play)
                            .label("Preview")
                            .loading(stage.loading)
                            .on_click(cx.listener(move |this, _, _, cx| this.preview(ix, cx))),
                    )
                    .when(ix > 0, |d| {
                        d.child(Button::new(("up", ix)).ghost().xsmall().icon(IconName::ArrowUp).tooltip("Move up").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.stages.swap(ix, ix - 1);
                                cx.notify();
                            }),
                        ))
                    })
                    .when(ix + 1 < n, |d| {
                        d.child(Button::new(("down", ix)).ghost().xsmall().icon(IconName::ArrowDown).tooltip("Move down").on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.stages.swap(ix, ix + 1);
                                cx.notify();
                            }),
                        ))
                    })
                    .child(Button::new(("remove", ix)).ghost().xsmall().icon(IconName::Delete).tooltip("Remove stage").on_click(
                        cx.listener(move |this, _, _, cx| {
                            this.stages.remove(ix);
                            cx.notify();
                        }),
                    )),
            )
            .when(!stage.collapsed, |d| {
                d.child(
                    h_flex()
                        .items_start()
                        .gap_3()
                        .p_3()
                        .child(div().w(relative(0.4)).flex_shrink_0().child(Editor::new(&stage.editor).h(px(lines as f32 * 20.0 + 16.0))))
                        .child(div().flex_1().min_w_0().child(match &stage.preview {
                            Some(outcome) => self.render_outcome("stage-out", ix, outcome, px(260.), cx),
                            None => ui::muted("Preview shows the output of this stage.", cx).into_any_element(),
                        })),
                )
            })
            .into_any_element()
    }
}

impl Render for AggregationsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme().clone();
        let toolbar = h_flex()
            .gap_2()
            .child(
                Button::new("mode")
                    .outline()
                    .small()
                    .label(if self.text_mode { "Stages" } else { "Text" })
                    .tooltip("Switch between the stage builder and the whole pipeline as text")
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_mode(window, cx))),
            )
            .when(!self.text_mode, |d| {
                d.child(Button::new("preview-all").ghost().small().icon(IconName::Eye).label("Preview all").on_click(
                    cx.listener(|this, _, _, cx| this.preview_all(cx)),
                ))
            })
            .child(Button::new("copy-pipeline").ghost().small().icon(IconName::Copy).label("Copy pipeline").on_click(
                cx.listener(|this, _, _, cx| this.copy_pipeline(cx)),
            ))
            .child(div().flex_1())
            .child(
                Button::new("run")
                    .primary()
                    .small()
                    .icon(IconName::Play)
                    .label("Run")
                    .loading(self.running)
                    .on_click(cx.listener(|this, _, _, cx| this.run(cx))),
            );

        let body = if self.text_mode {
            v_flex().gap_2().child(ui::label("PIPELINE", cx)).child(Editor::new(&self.text).h(px(360.))).into_any_element()
        } else {
            let stages: Vec<AnyElement> = self.stages.iter().enumerate().map(|(ix, s)| self.render_stage(ix, s, cx)).collect();
            v_flex()
                .gap_3()
                .children(stages)
                .child(
                    h_flex().gap_1().flex_wrap().child(ui::muted("Add stage:", cx)).children(TEMPLATES.iter().enumerate().map(
                        |(ix, (op, template))| {
                            let template = *template;
                            Button::new(("add", ix)).outline().xsmall().label(*op).on_click(cx.listener(move |this, _, window, cx| {
                                this.add_stage(template, window, cx)
                            }))
                        },
                    )),
                )
                .into_any_element()
        };

        v_flex()
            .id("aggregations")
            .size_full()
            .p_4()
            .gap_3()
            .overflow_y_scrollbar()
            .child(toolbar)
            .when_some(self.error.clone(), |d, e| d.child(ui::error_banner(&e, cx)))
            .child(body)
            .when_some(self.results.as_ref(), |d, outcome| {
                d.child(
                    v_flex()
                        .gap_2()
                        .pt_3()
                        .border_t_1()
                        .border_color(theme.border)
                        .child(ui::label("RESULTS (at most 1000)", cx))
                        .child(match outcome {
                            Err(e) => ui::error_banner(e, cx).into_any_element(),
                            Ok(docs) if docs.is_empty() => ui::muted("The pipeline returned no documents.", cx).into_any_element(),
                            Ok(docs) => v_flex()
                                .gap_2()
                                .child(ui::muted(format!("{} documents", docs.len()), cx))
                                .children(docs.iter().map(|p| {
                                    div().p_3().rounded(theme.radius).border_1().border_color(theme.border).child(ui::code(p, cx))
                                }))
                                .into_any_element(),
                        }),
                )
            })
    }
}
