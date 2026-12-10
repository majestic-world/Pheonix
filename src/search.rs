//! Project search, after IntelliJ's Search Everywhere: one field over the projects and
//! worktrees listed in the rail, for when there are too many to scan by eye. F3 toggles it;
//! the header's magnifier opens it. Tab switches tabs, Enter opens the selected folder.
use crate::{Phoenix, modal, theme::palette, workspace::project_tile};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon, IconName,
    input::{Input, InputEvent, InputState},
    scroll::ScrollableElement,
};
use std::{collections::BinaryHeap, ops::Range, path::PathBuf};

actions!(search, [ToggleSearch, SearchUp, SearchDown, NextScope, PreviousScope]);

const CONTEXT: &str = "PhoenixSearch";
const ROW_HEIGHT: f32 = 34.;
const LIST_ROWS: usize = 12;

pub(crate) fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("f3", ToggleSearch, None),
        KeyBinding::new("up", SearchUp, Some(CONTEXT)),
        KeyBinding::new("down", SearchDown, Some(CONTEXT)),
        KeyBinding::new("tab", NextScope, Some(CONTEXT)),
        KeyBinding::new("shift-tab", PreviousScope, Some(CONTEXT)),
    ]);
}

/// The kind of place a tab lists.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Scope {
    #[default]
    All,
    Projects,
    Worktrees,
}

impl Scope {
    const ALL: [Self; 3] = [Self::All, Self::Projects, Self::Worktrees];

    fn label(self) -> &'static str {
        match self {
            Self::All => "Tudo",
            Self::Projects => "Projetos",
            Self::Worktrees => "Worktrees",
        }
    }

    fn step(self, by: isize) -> Self {
        let at = Self::ALL.iter().position(|s| *s == self).unwrap_or(0) as isize;
        Self::ALL[(at + by).rem_euclid(Self::ALL.len() as isize) as usize]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum PlaceKind {
    Project,
    /// The main checkout of a project's repository.
    Primary,
    Linked,
}

/// A folder the rail lists, as the search shows it.
pub(crate) struct Place {
    pub kind: PlaceKind,
    /// The project's name, or the worktree's branch.
    pub name: String,
    /// The project's name, for worktrees.
    pub project: String,
    pub workspace: Option<String>,
    /// The registered project this place belongs to.
    pub root: PathBuf,
    /// The folder the place opens.
    pub path: PathBuf,
    pub tint: u32,
    pub sessions: usize,
}

enum Row {
    Section(&'static str),
    /// Index into [`Search::places`].
    Hit(usize),
}

struct Search {
    owner: WeakEntity<Phoenix>,
    places: Vec<Place>,
    /// Lowercase `name`, project, workspace and path per place, for matching.
    keys: Vec<[String; 4]>,
    current: PathBuf,
    input: Entity<InputState>,
    scope: Scope,
    query: String,
    rows: Vec<Row>,
    selected: usize,
    scroll: UniformListScrollHandle,
    _input: Subscription,
}

/// How well a place's `keys` answer `query` (lowercase); lower is better. The name counts
/// most, then the project and workspace it sits in, then its folder.
fn rank(keys: &[String; 4], query: &str) -> Option<u8> {
    let [name, project, workspace, path] = keys;
    if query.is_empty() {
        return Some(0);
    }
    Some(if name == query {
        0
    } else if name.starts_with(query) {
        1
    } else if name.contains(query) {
        2
    } else if project.contains(query) || workspace.contains(query) {
        3
    } else if path.contains(query) {
        4
    } else if subsequence(name, query) {
        // Initials and abbreviations, as in "tf" for "TaskFlow".
        5
    } else {
        return None;
    })
}

fn subsequence(key: &str, query: &str) -> bool {
    let mut rest = key.chars();
    query.chars().filter(|c| !c.is_whitespace()).all(|q| rest.any(|k| k == q))
}

impl Search {
    fn new(
        places: Vec<Place>,
        current: PathBuf,
        scope: Scope,
        owner: WeakEntity<Phoenix>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(w, cx).placeholder("Nome do projeto, branch, workspace ou pasta"));
        let subscription = cx.subscribe_in(&input, w, |s, field, event: &InputEvent, w, cx| match event {
            InputEvent::Change => {
                s.query = field.read(cx).value().trim().to_lowercase();
                s.refresh(cx);
            }
            InputEvent::PressEnter { .. } => s.open(s.selected, w, cx),
            _ => {}
        });
        let keys = places
            .iter()
            .map(|p| {
                [
                    p.name.to_lowercase(),
                    p.project.to_lowercase(),
                    p.workspace.as_deref().unwrap_or_default().to_lowercase(),
                    p.path.display().to_string().to_lowercase(),
                ]
            })
            .collect();
        let mut search = Self {
            owner,
            places,
            keys,
            current,
            input,
            scope,
            query: String::new(),
            rows: Vec::new(),
            selected: 0,
            scroll: UniformListScrollHandle::new(),
            _input: subscription,
        };
        search.list();
        search
    }

    fn set_scope(&mut self, scope: Scope, cx: &mut Context<Self>) {
        if scope != self.scope {
            self.scope = scope;
            let _ = self.owner.update(cx, |v, _| v.search_scope = scope);
            self.refresh(cx);
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.list();
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The places matching the query in the current tab: in rail order while the query is
    /// empty, best first otherwise.
    fn list(&mut self) {
        self.rows.clear();
        let projects = |kind: PlaceKind| kind == PlaceKind::Project;
        match self.scope {
            Scope::All => {
                self.push("Projetos", projects);
                self.push("Worktrees", |k| !projects(k));
            }
            Scope::Projects => self.push("", projects),
            Scope::Worktrees => self.push("", |k| !projects(k)),
        }
        self.selected = self.rows.iter().position(|r| matches!(r, Row::Hit(_))).unwrap_or(0);
    }

    fn push(&mut self, title: &'static str, keep: impl Fn(PlaceKind) -> bool) {
        let mut found = BinaryHeap::new();
        for (i, _) in self.places.iter().enumerate().filter(|(_, p)| keep(p.kind)) {
            if let Some(rank) = rank(&self.keys[i], &self.query) {
                found.push(std::cmp::Reverse((rank, i)));
            }
        }
        if found.is_empty() {
            return;
        }
        if !title.is_empty() {
            self.rows.push(Row::Section(title));
        }
        self.rows.extend(std::iter::from_fn(|| found.pop()).map(|std::cmp::Reverse((_, i))| Row::Hit(i)));
    }

    /// Move the selection by `by` places, skipping headings and wrapping at the ends.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let hits: Vec<usize> =
            self.rows.iter().enumerate().filter(|(_, r)| matches!(r, Row::Hit(_))).map(|(i, _)| i).collect();
        let Some(at) = hits.iter().position(|i| *i == self.selected) else { return };
        self.selected = hits[(at as isize + by).rem_euclid(hits.len() as isize) as usize];
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn open(&mut self, ix: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Row::Hit(i)) = self.rows.get(ix) else { return };
        let place = &self.places[*i];
        let (root, path, workspace) = (place.root.clone(), place.path.clone(), place.workspace.clone());
        modal::cancel(w, cx);
        let _ = self.owner.update(cx, |v, cx| {
            // Unfold the rail down to the place, so it shows where it was found.
            v.collapsed_projects.remove(&root);
            if let Some(workspace) = workspace {
                v.collapsed_workspaces.remove(&workspace);
            }
            v.choose(path, w, cx);
        });
    }

    fn row(&self, ix: usize, cx: &Context<Self>) -> AnyElement {
        let p = palette();
        let i = match self.rows[ix] {
            Row::Section(title) => {
                return div()
                    .h(px(ROW_HEIGHT))
                    .flex()
                    .items_end()
                    .px(px(10.))
                    .pb(px(6.))
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(p.faint))
                    .child(title)
                    .into_any_element();
            }
            Row::Hit(i) => i,
        };
        let place = &self.places[i];
        let selected = ix == self.selected;
        let current = place.path == self.current;
        let branch = |glyph: &'static str| {
            svg().path(glyph).size(px(14.)).text_color(rgb(if current { place.tint } else { p.muted })).into_any_element()
        };
        let icon = match place.kind {
            PlaceKind::Project => project_tile(&place.name, place.tint).size(px(16.)).into_any_element(),
            PlaceKind::Primary => branch("icons/git-branch.svg"),
            PlaceKind::Linked => branch("icons/git-fork.svg"),
        };
        // Where the place sits: its workspace and, for a worktree, its project.
        let context: Vec<&str> = place
            .workspace
            .as_deref()
            .into_iter()
            .chain((place.kind != PlaceKind::Project).then_some(place.project.as_str()))
            .collect();
        let path: SharedString = place.path.display().to_string().into();
        div()
            .id(("search-result", ix))
            .role(Role::ListBoxOption)
            .aria_label(format!("Abrir: {}", place.name))
            .aria_selected(selected)
            .h(px(ROW_HEIGHT))
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(9.))
            .px(px(10.))
            .rounded(px(6.))
            .cursor_pointer()
            .text_size(px(13.))
            .when(selected, |d| d.bg(rgb(p.selected)))
            .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().raised))))
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .on_click(cx.listener(move |s, _, w, cx| s.open(ix, w, cx)))
            .child(div().size(px(16.)).flex_none().flex().items_center().justify_center().child(icon))
            .child(
                div()
                    .flex_none()
                    .max_w(px(260.))
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(p.text))
                    .child(marked(&place.name, &self.query)),
            )
            .when(!context.is_empty(), |d| {
                d.child(
                    div()
                        .flex_none()
                        .max_w(px(220.))
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(p.muted))
                        .child(context.join(" › ")),
                )
            })
            .child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(rgb(p.faint)).child(path))
            .when(place.sessions > 0, |d| {
                d.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_size(px(11.))
                        .text_color(rgb(p.muted))
                        .child(div().size(px(6.)).rounded_full().bg(rgb(p.git_added)))
                        .child(place.sessions.to_string()),
                )
            })
            .when(current, |d| {
                d.child(div().flex_none().text_size(px(11.)).text_color(rgb(p.accent)).child("aberto"))
            })
            .into_any_element()
    }
}

/// Where `query` (lowercase) first appears in `text`, as bytes of `text`, when lowercasing
/// keeps every character's byte length, so the match maps back onto whole characters.
fn match_range(text: &str, query: &str) -> Option<Range<usize>> {
    if query.is_empty() || !text.chars().all(|c| c.to_lowercase().map(char::len_utf8).sum::<usize>() == c.len_utf8()) {
        return None;
    }
    let at = text.to_lowercase().find(query)?;
    let range = at..at + query.len();
    (text.is_char_boundary(range.start) && text.is_char_boundary(range.end)).then_some(range)
}

/// `text` with the first place `query` appears in it emphasized.
fn marked(text: &str, query: &str) -> AnyElement {
    match match_range(text, query) {
        Some(range) => StyledText::new(text.to_owned())
            .with_highlights([(range, HighlightStyle {
                color: Some(rgb(palette().accent).into()),
                font_weight: Some(FontWeight::SEMIBOLD),
                ..Default::default()
            })])
            .into_any_element(),
        None => text.to_owned().into_any_element(),
    }
}

impl Render for Search {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let tabs = div().flex().items_center().gap(px(2.)).children(Scope::ALL.map(|scope| {
            let on = scope == self.scope;
            div()
                .id(scope.label())
                .role(Role::Tab)
                .aria_label(scope.label())
                .aria_selected(on)
                .h(px(28.))
                .px(px(11.))
                .flex()
                .items_center()
                .rounded(px(6.))
                .border_1()
                .cursor_pointer()
                .text_size(px(13.))
                .map(|d| {
                    if on {
                        d.bg(rgb(p.accent_soft)).border_color(rgb(p.accent)).text_color(rgb(p.text))
                    } else {
                        d.border_color(transparent_black())
                            .text_color(rgb(p.muted))
                            .hover(|d| d.bg(rgb(palette().raised)).text_color(rgb(palette().text)))
                    }
                })
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .on_click(cx.listener(move |s, _, _, cx| s.set_scope(scope, cx)))
                .child(scope.label())
        }));
        let field = Input::new(&self.input)
            .prefix(Icon::new(IconName::Search).size(px(15.)).text_color(rgb(p.muted)))
            .cleanable(true)
            .aria_label("Pesquisar projetos");
        let count = self.rows.len();
        let hits = self.rows.iter().filter(|r| matches!(r, Row::Hit(_))).count();
        let list = if count == 0 {
            div()
                .h(px(64.))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(rgb(p.faint))
                .child(if self.places.is_empty() { "Nenhum projeto adicionado." } else { "Nada encontrado." })
                .into_any_element()
        } else {
            div()
                .relative()
                .w_full()
                .h(px(count.min(LIST_ROWS) as f32 * ROW_HEIGHT))
                .child(
                    uniform_list(
                        "search-results",
                        count,
                        cx.processor(|s, range: Range<usize>, _, cx| range.map(|ix| s.row(ix, cx)).collect()),
                    )
                    .size_full()
                    .track_scroll(&self.scroll),
                )
                .vertical_scrollbar(&self.scroll)
                .into_any_element()
        };
        let hint = |keys: &'static str, label: &'static str| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(div().px(px(5.)).rounded(px(4.)).border_1().border_color(rgb(p.line)).text_color(rgb(p.muted)).child(keys))
                .child(label)
        };
        div()
            .id("project-search")
            .key_context(CONTEXT)
            .on_action(cx.listener(|s, _: &SearchUp, _, cx| s.step(-1, cx)))
            .on_action(cx.listener(|s, _: &SearchDown, _, cx| s.step(1, cx)))
            .on_action(cx.listener(|s, _: &NextScope, _, cx| s.set_scope(s.scope.step(1), cx)))
            .on_action(cx.listener(|s, _: &PreviousScope, _, cx| s.set_scope(s.scope.step(-1), cx)))
            .flex()
            .flex_col()
            .child(div().px(px(10.)).pt(px(10.)).pb(px(8.)).child(tabs))
            .child(div().px(px(10.)).pb(px(10.)).child(field))
            .child(div().border_t_1().border_color(rgb(p.line)).p(px(6.)).child(list))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .px(px(12.))
                    .py(px(7.))
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .bg(rgb(p.raised))
                    .text_size(px(11.))
                    .text_color(rgb(p.faint))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(hint("↑↓", "navegar"))
                            .child(hint("Enter", "abrir"))
                            .child(hint("Tab", "trocar aba"))
                            .child(hint("Esc", "fechar")),
                    )
                    .child(match hits {
                        0 => String::new(),
                        1 => "1 resultado".into(),
                        n => format!("{n} resultados"),
                    }),
            )
    }
}

impl Phoenix {
    pub(crate) fn toggle_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if modal::is_form::<Search>(cx) {
            modal::cancel(w, cx);
        } else {
            self.open_search(w, cx);
        }
    }

    /// Open the project search over the rail's projects, on the tab used last.
    pub(crate) fn open_search(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if modal::is_open(cx) || self.creator.is_some() || self.footer_popover.is_some() {
            return;
        }
        let places = self.search_places(cx);
        let (current, scope, owner) = (self.directory.clone(), self.search_scope, cx.weak_entity());
        let search = cx.new(|cx| Search::new(places, current, scope, owner, w, cx));
        let field = search.read(cx).input.focus_handle(cx);
        let back = w.focused(cx).unwrap_or_else(|| self.workspace_focus.clone());
        modal::anchored_form("Pesquisar projetos", px(760.), search.into(), &field, &back, w, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::match_range;

    #[test]
    fn highlights_only_whole_characters() {
        assert_eq!(match_range("TaskFlow", "flow"), Some(4..8));
        assert_eq!(match_range("Ação", "çã"), Some(1..5));
        // "İ" lowercases to two characters: emphasizing "i" would split it.
        assert_eq!(match_range("İẞ", "i"), None);
    }
}
