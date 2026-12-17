//! One open collection, with the Documents / Aggregations / Schema / Indexes tabs.

use crate::aggregation::AggregationsView;
use crate::documents::DocumentsView;
use crate::indexes::IndexesView;
use crate::schema_view::SchemaView;
use gpui_kit::component::{
    ActiveTheme as _, h_flex,
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::*;
use rongo_core::mongo::{Mongo, Namespace};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Documents,
    Aggregations,
    Schema,
    Indexes,
}

const SECTIONS: [(Section, &str); 4] = [
    (Section::Documents, "Documents"),
    (Section::Aggregations, "Aggregations"),
    (Section::Schema, "Schema"),
    (Section::Indexes, "Indexes"),
];

pub struct CollectionView {
    pub ns: Namespace,
    mongo: Mongo,
    section: Section,
    documents: Entity<DocumentsView>,
    aggregations: Option<Entity<AggregationsView>>,
    schema: Option<Entity<SchemaView>>,
    indexes: Option<Entity<IndexesView>>,
}

impl CollectionView {
    pub fn new(mongo: Mongo, ns: Namespace, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let documents = cx.new(|cx| DocumentsView::new(mongo.clone(), ns.clone(), window, cx));
        Self { ns, mongo, section: Section::Documents, documents, aggregations: None, schema: None, indexes: None }
    }

    fn select(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        self.section = section;
        let (mongo, ns) = (self.mongo.clone(), self.ns.clone());
        match section {
            Section::Documents => {}
            Section::Aggregations if self.aggregations.is_none() => {
                self.aggregations = Some(cx.new(|cx| AggregationsView::new(mongo, ns, window, cx)));
            }
            Section::Schema if self.schema.is_none() => {
                self.schema = Some(cx.new(|cx| SchemaView::new(mongo, ns, window, cx)));
            }
            Section::Indexes if self.indexes.is_none() => {
                self.indexes = Some(cx.new(|cx| IndexesView::new(mongo, ns, window, cx)));
            }
            _ => {}
        }
        cx.notify();
    }
}

impl Render for CollectionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let selected = SECTIONS.iter().position(|(s, _)| *s == self.section).unwrap_or(0);
        let this = cx.entity().downgrade();
        let body: AnyElement = match self.section {
            Section::Documents => self.documents.clone().into_any_element(),
            Section::Aggregations => self.aggregations.clone().map(|v| v.into_any_element()).unwrap_or_else(|| div().into_any_element()),
            Section::Schema => self.schema.clone().map(|v| v.into_any_element()).unwrap_or_else(|| div().into_any_element()),
            Section::Indexes => self.indexes.clone().map(|v| v.into_any_element()).unwrap_or_else(|| div().into_any_element()),
        };
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .px_4()
                    .pt_3()
                    .gap_4()
                    .items_end()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .pb_2()
                            .child(div().text_xs().text_color(theme.muted_foreground).child(self.ns.db.clone()))
                            .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(self.ns.coll.clone())),
                    )
                    .child(
                        // Keyed by selection: the bar's spring-animated indicator
                        // otherwise stayed on the first tab in headless checks.
                        TabBar::new(SharedString::from(format!("sections-{selected}")))
                            .underline()
                            .selected_index(selected)
                            .on_click(move |ix, window, app| {
                                let section = SECTIONS[*ix].0;
                                this.update(app, |v, cx| v.select(section, window, cx)).ok();
                            })
                            .children(SECTIONS.iter().map(|(_, label)| Tab::new().label(*label))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(body))
    }
}
