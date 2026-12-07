use super::model_identity::ModelIdentity;
use crate::theme::palette;
use gpui::{prelude::*, *};
use gpui_kit::component::{
    IndexPath,
    list::{List, ListDelegate, ListItem, ListState},
};

const ROW_HEIGHT: f32 = 49.;

pub(super) struct ModelCatalog {
    entries: Vec<ModelIdentity>,
    confirmed: Option<usize>,
    matches: Vec<usize>,
    filtered: bool,
}

impl ModelCatalog {
    pub(super) fn new(entries: Vec<ModelIdentity>, confirmed: Option<usize>) -> Self {
        Self {
            entries,
            confirmed,
            matches: Vec::new(),
            filtered: false,
        }
    }

    pub(super) fn source(&self, row: usize) -> Option<usize> {
        if self.filtered {
            self.matches.get(row).copied()
        } else {
            (row < self.entries.len()).then_some(row)
        }
    }

    pub(super) fn reset(
        list: &mut ListState<Self>,
        w: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        if list.delegate().filtered {
            list.set_query("", w, cx);
        }
        let selected = list.delegate().confirmed.unwrap_or(0);
        list.set_selected_index(Some(IndexPath::new(selected)), w, cx);
        list.scroll_to_selected_item(w, cx);
    }
}

impl ListDelegate for ModelCatalog {
    type Item = ListItem;

    fn perform_search(
        &mut self,
        query: &str,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        self.matches.clear();
        self.filtered = !query.is_empty();
        if self.filtered {
            self.matches.extend(
                self.entries
                    .iter()
                    .enumerate()
                    .filter_map(|(i, m)| m.matches(query).then_some(i)),
            );
        }
        Task::ready(())
    }

    fn items_count(&self, _: usize, _: &App) -> usize {
        if self.filtered {
            self.matches.len()
        } else {
            self.entries.len()
        }
    }

    // ListState owns keyboard focus; the confirmed provider choice is independent of it.
    fn set_selected_index(
        &mut self,
        _: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
    }

    fn render_item(
        &mut self,
        ix: IndexPath,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let index = self.source(ix.row)?;
        let model = &self.entries[index];
        let active = Some(index) == self.confirmed;
        let details = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .justify_center()
            .child(
                div()
                    .truncate()
                    .text_size(px(14.))
                    .line_height(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(model.name.clone()),
            )
            .when(model.route != model.name, |d| {
                d.child(
                    div()
                        .truncate()
                        .text_color(rgb(palette().muted))
                        .text_size(px(11.))
                        .line_height(px(16.))
                        .child(model.route.clone()),
                )
            });
        Some(
            ListItem::new(("model-option", index))
                .h(px(ROW_HEIGHT))
                .px(px(10.))
                .py_0()
                .rounded(px(7.))
                .child(
                    div()
                        .id(("model-identity", index))
                        .role(Role::Group)
                        .aria_label(model.title.clone())
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_none()
                                .w(px(3.))
                                .h(px(24.))
                                .rounded_full()
                                .when(active, |d| d.bg(rgb(palette().accent))),
                        )
                        .child(details)
                        .when_some(model.provider.as_ref(), |d, provider| {
                            d.child(
                                div()
                                    .max_w(relative(0.4))
                                    .truncate()
                                    .px(px(6.))
                                    .rounded(px(4.))
                                    .bg(rgb(palette().accent_soft))
                                    .text_color(rgb(palette().accent))
                                    .text_size(px(11.))
                                    .line_height(px(18.))
                                    .child(provider.clone()),
                            )
                        }),
                ),
        )
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        div()
            .px(px(15.))
            .py(px(20.))
            .text_color(rgb(palette().muted))
            .text_size(px(13.))
            .child("Nenhum modelo encontrado. Tente outro nome, provedor ou ID.")
    }
}

fn keycap(key: &'static str) -> Div {
    div()
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(palette().focus))
        .px(px(4.))
        .text_size(px(11.))
        .line_height(px(16.))
        .text_color(rgb(palette().text))
        .child(key)
}

pub(super) fn panel(list: &Entity<ListState<ModelCatalog>>, w: &Window, cx: &App) -> Div {
    let count = list.read(cx).delegate().entries.len();
    let bounds = w.viewport_size();
    // With the panel anchored above the composer, shrinking it would move the search field under the pointer.
    let list_height = (px(44.) + px(ROW_HEIGHT) * count.min(6) as f32).min(bounds.height * 0.52);
    div()
        .w(px(412.).min(bounds.width - px(20.)))
        .flex()
        .flex_col()
        .bg(rgb(palette().panel))
        .text_color(rgb(palette().text))
        .border_1()
        .border_color(rgb(palette().focus))
        .rounded(px(13.))
        .overflow_hidden()
        .shadow_lg()
        .child(
            div()
                .bg(rgb(palette().raised))
                .px(px(16.))
                .py(px(12.))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Escolher modelo"),
                )
                .child(
                    div()
                        .text_color(rgb(palette().muted))
                        .text_size(px(12.))
                        .child(format!("{count} no catálogo")),
                ),
        )
        .child(
            div().h(list_height).child(
                List::new(list)
                    .p(px(5.))
                    .max_h(list_height)
                    .search_placeholder("Buscar por nome, provedor ou ID"),
            ),
        )
        .child(
            div()
                .bg(rgb(palette().raised))
                .border_t_1()
                .border_color(rgb(palette().line))
                .px(px(14.))
                .py(px(7.))
                .flex()
                .items_center()
                .gap(px(5.))
                .text_size(px(11.))
                .text_color(rgb(palette().muted))
                .child(keycap("↑ ↓"))
                .child("Navegar")
                .child(div().w(px(8.)))
                .child(keycap("Enter"))
                .child("Selecionar"),
        )
}
