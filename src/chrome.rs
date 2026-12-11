use crate::{
    InspectorMode, Phoenix, TOOLS,
    explorer::Explorer,
    panes::DividerGhost,
    review::Review,
    tabs::{Closing, Content, Tab},
    theme::*,
    workspace::{Entry, folder_name, menu_entry, wash},
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon, Sizable,
    button::{Button, ButtonVariants},
    menu::{ContextMenuExt, DropdownMenu, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement,
    tooltip::Tooltip,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Arc;

/// Official marks, in TOOLS order.
const TOOL_SVGS: [&str; TOOLS.len()] = [
    include_str!("../assets/icons/powershell.svg"),
    include_str!("../assets/icons/codex.svg"),
    include_str!("../assets/icons/claude.svg"),
    include_str!("../assets/icons/omp.svg"),
    include_str!("../assets/icons/opencode.svg"),
];
/// Launcher tiles, tinted toward each mark's brand color.
const TOOL_TILES: [u32; TOOLS.len()] = [0x1b2536, 0x2b2c33, 0x30231e, 0x272a3d, 0x242424];

const INSPECTOR_DIVIDER: f32 = 8.;
const INSPECTOR_CARD_BASIS: f32 = 240.;

struct InspectorDividerDrag;

fn inspector_split_share(height: Pixels, pointer_y: Pixels) -> Option<f32> {
    // Keep both cards usable; distribute only the space beyond their common basis.
    let extra = height - px(INSPECTOR_DIVIDER + 2. * INSPECTOR_CARD_BASIS);
    let leading = pointer_y - px(INSPECTOR_DIVIDER / 2. + INSPECTOR_CARD_BASIS);
    (extra > px(0.)).then(|| (leading / extra).clamp(0., 1.))
}

thread_local! {
    static TOOL_LOGOS: RefCell<HashMap<(usize, u32, Option<u32>), Arc<Image>>> = RefCell::default();
}

/// GPUI rasterizes an SVG image at its intrinsic size and samples it without mipmaps, so each
/// mark is rasterized at exactly the device pixels it covers instead of being scaled down.
fn tool_logo(index: usize, dimension: f32, scale: f32, ink: Option<(&str, u32)>) -> Img {
    let device = (dimension * scale).round() as u32;
    let image = TOOL_LOGOS.with_borrow_mut(|cache| {
        cache
            .entry((index, device, ink.map(|(_, color)| color)))
            .or_insert_with(|| {
                let svg = TOOL_SVGS[index].replacen(
                    "<svg ",
                    &format!("<svg width=\"{device}\" height=\"{device}\" "),
                    1,
                );
                let svg = match ink {
                    Some((source, color)) => svg.replace(source, &format!("#{color:06x}")),
                    None => svg,
                };
                Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))
            })
            .clone()
    });
    img(image)
        .size(px(dimension))
        .flex_none()
        .object_fit(ObjectFit::Contain)
}

pub(crate) fn agent_logo(tool: &str, dimension: f32, scale: f32) -> Img {
    let index = TOOLS.iter().position(|&(name, _)| name == tool).expect("known session tool");
    // Monochrome marks need dark ink on a light tab. The launcher keeps the
    // supplied white marks on their branded dark tiles in every appearance.
    let p = palette();
    let ink = match (p.light, tool) {
        (true, "Codex") => Some(("#ffffff", p.text)),
        (true, "OpenCode") => Some(("#EEEEEE", p.text)),
        _ => None,
    };
    tool_logo(index, dimension, scale, ink)
}

fn icon(path: &'static str, color: u32, dimension: f32) -> Svg {
    svg()
        .path(path)
        .size(px(dimension))
        .flex_none()
        .text_color(rgb(color))
}

pub(crate) const HEADER_BUTTON_HEIGHT: f32 = 28.;

/// The frame every header tool button shares: a compact square that lights up on hover.
pub(crate) fn tool_frame(id: &'static str, title: impl Into<SharedString>) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(title)
        .tab_index(0)
        .size(px(HEADER_BUTTON_HEIGHT))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(3.))
        .cursor_pointer()
        .hover(|d| d.bg(wash(palette().text, 0.07)))
        .focus_visible(|d| d.bg(rgb(palette().focus)))
        .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
}

pub(crate) fn tool_button(
    id: &'static str,
    title: &'static str,
    path: &'static str,
    active: bool,
) -> Stateful<Div> {
    // Active reads by color alone: the accent against the faint idle glyphs.
    tool_frame(id, title)
        .tooltip(move |w, cx| Tooltip::new(title).build(w, cx))
        .child(icon(path, if active { palette().accent } else { palette().faint }, 15.))
}

/// Header buttons sit together on one quiet plate, like a segmented control.
pub(crate) fn toolbar() -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.))
        .p(px(3.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(palette().line))
        .bg(rgb(palette().raised))
}

/// Separates the actions from the view toggles inside a toolbar.
fn toolbar_divider() -> Div {
    div().w(px(1.)).h(px(16.)).mx(px(3.)).flex_none().bg(rgb(palette().line))
}

/// Keep the unsaved marker visible even when a long name is truncated.
pub(crate) fn document_title(title: SharedString, unsaved: bool) -> Div {
    div().min_w_0().flex().items_center()
        .when(unsaved, |d| d.font_weight(FontWeight::BOLD))
        .child(div().min_w_0().truncate().child(title))
        .when(unsaved, |d| d.child(div().flex_none().child("*")))
}

/// `(index, count)` places the tab in the strip, for the context menu.
fn workspace_tab(
    tab: &Tab,
    selected: bool,
    (index, count): (usize, usize),
    scale: f32,
    cx: &Context<Phoenix>,
) -> impl IntoElement {
    let id = tab.id;
    let display_id = tab.as_terminal().map_or(id, |terminal| terminal.primary().id);
    let (title, label, tip, glyph, terminal, exited) = match &tab.content {
        Content::Browser(tab) => {
            let title = tab.0.as_ref().map_or_else(|_| "Navegador".into(), |browser| browser.title());
            let label = format!("Navegador: {title}");
            (title, label.clone(), label, icon("icons/globe.svg", palette().accent, 14.).into_any_element(), false, false)
        }
        Content::File { path, title, .. } => (
            title.clone(),
            format!("Arquivo: {title}"),
            path.display().to_string(),
            crate::file_icons::file(path, crate::file_icons::FilePlace::Tab, scale, cx),
            false,
            false,
        ),
        Content::Diff { title, path, .. } => (
            title.clone(),
            format!("Comparação: {title}"),
            path.clone(),
            icon("icons/git-compare.svg", palette().compare, 14.).into_any_element(),
            false,
            false,
        ),
        Content::Chat { tool, view, .. } => (
            SharedString::from(format!("{tool} · Chat")),
            format!("Chat {id}: {tool}"),
            format!("Conversa com {tool} #{id}"),
            icon("icons/message-square.svg", palette().accent, 14.).into_any_element(),
            true,
            !view.read(cx).running(),
        ),
        Content::Terminal(terminal) => {
            let primary = terminal.primary();
            let tool = &primary.tool;
            let (exited, state) = if terminal.split_count() == 1 {
                let exit = primary.session.exit.lock().unwrap();
                (exit.is_some(), exit.as_deref().unwrap_or("Em execução").to_owned())
            } else if terminal.panes().iter().any(|pane| pane.session.running()) {
                (false, "Em execução".into())
            } else {
                (true, "Todas as sessões encerradas".into())
            };
            (
                SharedString::from(*tool),
                format!("Sessão {display_id}: {tool}"),
                format!("{tool} #{display_id} · {state}"),
                if *tool == crate::run::TAB {
                    icon("icons/play.svg", palette().muted, 14.).into_any_element()
                } else {
                    agent_logo(tool, 14., scale).into_any_element()
                },
                true,
                exited,
            )
        }
    };
    let tip: SharedString = tip.into();
    let unsaved = matches!(&tab.content, Content::File { view, .. } if view.read(cx).dirty());
    let tab_radius = px(4.);
    div()
        .id(("tab", id))
        .h(px(32.))
        .max_w(px(220.))
        .flex_none()
        .flex()
        .items_center()
        .pr(px(4.))
        .rounded(tab_radius)
        .when(selected, |d| d.bg(rgb(palette().selected)))
        .when(!selected, |d| d.hover(|d| d.bg(rgb(palette().raised))))
        .child(
            div()
                .id(("select-tab", id))
                .role(Role::Button)
                .aria_label(label)
                .aria_description(if unsaved { format!("{tip} · Alterações não salvas").into() } else { tip.clone() })
                .aria_selected(selected)
                .tab_index(0)
                .h_full()
                .min_w_0()
                .flex()
                .items_center()
                .pl(px(10.))
                .pr(px(6.))
                .gap(px(7.))
                .rounded_l(tab_radius)
                .cursor_pointer()
                .text_color(rgb(if selected { palette().text } else { palette().muted }))
                .focus_visible(|d| d.bg(rgb(palette().focus)))
                .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                .on_click(cx.listener(move |v, _, w, cx| v.activate_tab(id, w, cx)))
                .child(glyph)
                .child(document_title(title, unsaved))
                .when(exited, |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(palette().faint))
                            .child("encerrada"),
                    )
                })
                .when(terminal, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(rgb(palette().faint))
                            .child(format!("#{display_id}")),
                    )
                }),
        )
        .child(
            div()
                .id(("close-tab", id))
                .role(Role::Button)
                .aria_label(format!("Fechar aba {id}"))
                .tab_index(0)
                .size(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(palette().line)))
                .focus_visible(|d| d.bg(rgb(palette().focus)))
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .tooltip(|w, cx| Tooltip::new("Fechar aba").build(w, cx))
                .on_click(cx.listener(move |v, _, w, cx| v.close_tab(id, w, cx)))
                .child(icon("icons/x.svg", if selected { palette().muted } else { palette().faint }, 12.)),
        )
        .context_menu({
            let this = cx.weak_entity();
            let terminal = matches!(tab.content, Content::Terminal(_));
            move |menu: PopupMenu, _, _| {
                let item = |label: &'static str, glyph: &'static str, which: Closing, enabled: bool| {
                    let this = this.clone();
                    let entry = if enabled { Entry::Normal } else { Entry::Disabled };
                    menu_entry(label, glyph, entry).on_click(move |_, w, cx| {
                        let _ = this.update(cx, |v, cx| v.close_tabs(id, which, w, cx));
                    })
                };
                let split = |label: &'static str, glyph: &'static str, axis: Axis| {
                    let this = this.clone();
                    menu_entry(label, glyph, Entry::Normal).on_click(move |_, w, cx| {
                        let _ = this.update(cx, |v, cx| {
                            v.activate_tab(id, w, cx);
                            v.split_terminal(axis, w, cx);
                        });
                    })
                };
                menu.min_w(px(220.))
                    .when(terminal, |menu| {
                        menu.item(split("Dividir à direita", "icons/columns-2.svg", Axis::Horizontal))
                            .item(split("Dividir abaixo", "icons/rows-2.svg", Axis::Vertical))
                            .separator()
                    })
                    .item(item("Fechar", "icons/x.svg", Closing::This, true))
                    .item(item("Fechar outras", "icons/copy-x.svg", Closing::Others, count > 1))
                    .item(item(
                        "Fechar à direita",
                        "icons/arrow-right-to-line.svg",
                        Closing::Right,
                        index + 1 < count,
                    ))
                    .separator()
                    .item(item("Fechar todas", "icons/square-x.svg", Closing::All, true))
            }
        })
}

impl Phoenix {

    fn new_tab_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        Button::new("new-tab").ghost().small().icon(Icon::empty().path("icons/plus.svg"))
            .accessibility_label("Nova aba").tooltip("Nova aba").cursor_pointer()
            .dropdown_menu_with_anchor(Anchor::TopLeft, move |menu, _, _| {
                let mut menu = menu.min_w(px(200.));
                for (i, &(name, _)) in TOOLS.iter().enumerate() {
                    let owner = owner.clone();
                    if i == 1 { menu = menu.separator(); }
                    menu = menu.item(PopupMenuItem::element(move |w, _| {
                        div().flex().items_center().gap_2().py_1()
                            .child(tool_logo(i, 16., w.scale_factor(), None)).child(name)
                    }).accessibility_label(name).on_click(move |_, w, cx| {
                        let _ = owner.update(cx, |v, cx| v.launch(i, w, cx));
                    }));
                }
                let owner = owner.clone();
                menu.separator().item(menu_entry("Navegador", "icons/globe.svg", Entry::Normal)
                    .on_click(move |_, w, cx| { let _ = owner.update(cx, |v, cx| v.open_browser(w, cx)); }))
            })
    }

    fn launchpad(&self, scale: f32, cx: &Context<Self>) -> Div {
        let mut list = div()
            .flex()
            .flex_col()
            .w_full()
            .p(px(6.))
            .gap(px(2.))
            .rounded(px(14.))
            .border_1()
            .border_color(rgb(palette().line))
            .bg(rgb(palette().raised));
        for (i, (name, bin)) in TOOLS.iter().enumerate() {
            let tile = TOOL_TILES[i];
            list = list.child(
                div()
                    .id(("launch", i))
                    .role(Role::Button)
                    .aria_label(format!("Abrir {name}"))
                    .h(px(58.))
                    .px(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .rounded(px(10.))
                    .cursor_pointer()
                    .hover(|d| d.bg(rgb(palette().selected)))
                    .on_click(cx.listener(move |v, _, w, cx| v.launch(i, w, cx)))
                    .child(
                        div()
                            .size(px(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(10.))
                            .bg(rgb(tile))
                            .child(tool_logo(i, 20., scale, None)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(*name),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette().faint))
                                    .child(*bin),
                            ),
                    )
                    .child(
                        div()
                            .flex_none()
                            .px(px(7.))
                            .py(px(2.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(palette().line))
                            .bg(rgb(palette().panel))
                            .text_size(px(11.))
                            .text_color(rgb(palette().muted))
                            .child(format!("Ctrl {}", i + 1)),
                    ),
            );
        }
        div()
            .absolute()
            .inset_0()
            .bg(rgb(palette().panel))
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .child(
                div()
                    .w_full()
                    .max_w(px(500.))
                    .flex()
                    .flex_col()
                    .gap(px(20.))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .justify_between()
                            .px(px(4.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .text_size(px(28.))
                                            .line_height(px(34.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Nova sessão"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .text_color(rgb(palette().muted))
                                            .child(if self.prefs.agent_chat {
                                                "Os agentes abrem no Chat. O PowerShell abre no terminal."
                                            } else {
                                                "Escolha o terminal ou agente."
                                            }),
                                    ),
                            )
                    )
                    .child(list),
            )
    }

    fn workspace_status(&self, cx: &Context<Self>) -> Stateful<Div> {
        let directory = self.directory.clone();
        let parent = directory.parent().and_then(|p| p.file_name());
        let folder = div().id("footer-path").min_w_0().flex().items_center().gap(px(5.))
            .child(icon("icons/folder.svg", palette().muted, 14.))
            .when_some(parent, |d, parent| d
                .child(div().min_w_0().max_w(px(94.)).truncate().text_color(rgb(palette().muted))
                    .child(parent.to_string_lossy().into_owned()))
                .child(icon("icons/chevron-right.svg", palette().faint, 11.)))
            .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().text)).child(folder_name(&directory)))
            .tooltip(move |w, cx| Tooltip::new(directory.display().to_string()).build(w, cx));
        let repo = self.review.as_ref().and_then(|review| review.read(cx).repo.as_ref());
        div().id("workspace-status").role(Role::Group).aria_label("Status do projeto")
            .flex_none().flex().items_center().h(px(34.)).px(px(9.)).gap(px(10.))
            .border_t_1().border_color(rgb(palette().line)).bg(rgb(palette().raised)).text_size(px(12.))
            .child(div().flex_1().min_w_0().flex().items_center().gap(px(9.)).overflow_hidden()
                .child(folder)
                .when_some(repo, |d, repo| {
                    let branch = SharedString::from(repo.branch.clone());
                    d.child(div().id("footer-branch").min_w_0().max_w(px(208.)).h(px(21.))
                        .flex().items_center().gap(px(4.)).px(px(7.)).rounded(px(6.))
                        .bg(rgb(palette().accent_soft)).text_color(rgb(palette().accent)).text_size(px(11.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon("icons/git-branch.svg", palette().accent, 12.))
                        .child(div().min_w_0().truncate().child(branch.clone()))
                        .tooltip(move |w, cx| Tooltip::new(branch.clone()).build(w, cx)))
                }))
            .when(self.browser.as_ref().is_some_and(|b| b.showing_copy_toast()), |footer| {
                footer.child(div().id("browser-copy-toast").role(Role::Status).aria_label("Elemento copiado")
                    .flex_none().flex().items_center().gap_1().px_2().rounded(px(5.))
                    .bg(rgb(palette().accent_soft)).text_color(rgb(palette().text))
                    .child(icon("icons/check.svg", palette().accent, 14.)).child("Elemento copiado"))
            })
            .child(div().w(px(1.)).h(px(14.)).flex_none().bg(rgb(palette().selected)))
            .children(self.limits_button(cx))
            .child(div().id("resources").role(Role::Button).aria_label("Gerenciador de recursos")
                .tab_index(0).cursor_pointer().flex_none().flex().items_center()
                .gap(px(6.)).h(px(25.)).px(px(6.)).rounded(px(6.))
                .text_color(rgb(palette().text)).font_weight(FontWeight::MEDIUM)
                .hover(|d| d.bg(rgb(palette().selected))).focus_visible(|d| d.bg(rgb(palette().focus)))
                .on_click(cx.listener(|v, _, w, cx| v.open_resources(w, cx)))
                .child(icon("icons/activity.svg", palette().muted, 14.)).child("Recursos")
                .child(icon("icons/chevron-up.svg", palette().muted, 11.)))
    }

    /// Subfolders of a checkout share an index. Once Git identifies the checkout,
    /// reattach its existing executor before exposing actions in this project.
    pub(crate) fn adopt_parked_review(&mut self, folder: &std::path::Path, root: &std::path::Path, cx: &mut Context<Self>) {
        if self.directory != folder { return; }
        let previous = self.parked_reviews.iter().find_map(|(path, review)| {
            review.read(cx).repo.as_ref().filter(|repo| repo.root == root).map(|_| path.clone())
        });
        if let Some(previous) = previous && let Some(review) = self.parked_reviews.remove(&previous) {
            review.update(cx, |r, cx| {
                r.folder = folder.to_owned();
                r.set_visible(true, cx);
            });
            self.review = Some(review);
            cx.notify();
        }
    }

    pub(crate) fn release_parked_review(&mut self, folder: &std::path::Path, cx: &App) {
        if self.parked_reviews.get(folder).is_some_and(|r| !r.read(cx).has_pending_writes())
            && let Some(review) = self.parked_reviews.remove(folder)
        {
            let message = &review.read(cx).info;
            if !message.is_empty() {
                self.git_results.insert(folder.to_owned(), message.clone());
            }
        }
    }

    pub(crate) fn render_workspace(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        let width = f32::from(w.viewport_size().width);
        let compact = width < 780.;
        // A split terminal needs a usable viewport even if both rails were pinned
        // while the window was wider. Do not overwrite either visibility preference.
        let split_terminal = !self.settings && !self.launcher_open
            && self.current_terminal().is_some_and(|terminal| terminal.split_count() > 1);
        let room_for_rail = !split_terminal || width >= 480.;
        let nav = self.show_nav.unwrap_or(!compact) && room_for_rail;
        if self.context_folder.as_ref() != Some(&self.directory) {
            let previous = self.context_folder.replace(self.directory.clone());
            if let (Some(previous), Some(review)) = (previous, self.review.take()) {
                review.update(cx, |r, cx| r.set_visible(false, cx));
                if review.read(cx).has_pending_writes() {
                    self.parked_reviews.insert(previous, review);
                }
            }
            self.review = self.parked_reviews.remove(&self.directory);
            self.explorer = None;
        }
        let inspect = self.show_inspector.unwrap_or(width >= 1000.) && room_for_rail
            && (!split_terminal || !compact || !nav);
        // Without projects the open folder is only a fallback, such as the user's home, and
        // nothing in it is the user's to browse. A folder in the rail (a project's, or one
        // open outside them with tabs, while projects exist) is.
        let browsable = self.prefs.folders.contains(&self.project_of(&self.directory))
            || (!self.prefs.folders.is_empty() && !self.tabs.is_empty());
        let show_files = inspect && browsable && self.prefs.inspector_mode != InspectorMode::Git;
        let show_git = inspect && browsable && self.prefs.inspector_mode != InspectorMode::Files;
        let diff = self.active_diff().cloned();
        // The file tree colors files by Git status, so it observes the repository too.
        let git_observed = browsable && (inspect || (diff.is_some() && !self.launcher_open));
        if !browsable {
            // A project removed while open leaves no tree watching its folder.
            self.explorer = None;
        }
        if git_observed && self.review.is_none() {
            let owner = cx.weak_entity();
            let result = self.git_results.remove(&self.directory);
            self.review = Some(cx.new(|cx| {
                let mut review = Review::new(self.directory.clone(), owner, w, cx);
                if let Some(result) = result { review.info = result; }
                review
            }));
        }
        if let Some(review) = &self.review {
            review.update(cx, |r, cx| r.set_visible(git_observed, cx));
        }
        if show_files && self.explorer.is_none() {
            let owner = cx.weak_entity();
            let explorer = cx.new(|cx| Explorer::new(self.directory.clone(), owner, w, cx));
            if let Some(repo) = self.review.as_ref().and_then(|r| r.read(cx).repo.clone()) {
                explorer.update(cx, |e, cx| e.sync_git(&repo, cx));
            }
            self.explorer = Some(explorer);
        }
        let document = self.active_document();
        let launchpad = self.launcher_open || self.tabs.is_empty();
        let session = self.session();
        let showing_terminal = !self.settings && !launchpad && session.is_some();
        let scroll_state = w.use_state(cx, |_, _| (ScrollHandle::new(), Cell::new(None)));
        let (scroll, revealed) = scroll_state.read(cx);
        let mut strip = div()
            .id("workspace-tabs")
            .role(Role::Group)
            .aria_label("Abas do projeto")
            .h_full()
            .min_w_0()
            .flex_1()
            .flex()
            .items_center()
            .gap(px(2.))
            .overflow_x_scroll()
            .track_scroll(scroll);
        for (index, tab) in self.tabs.iter().enumerate() {
            let id = tab.id;
            let selected = id == self.active;
            // Reveal a new selection or adapt to a resized strip, but never undo manual scrolling.
            let selection = Some((id, index, width, nav, inspect));
            if selected && revealed.replace(selection) != selection {
                scroll.scroll_to_item(index);
            }
            let place = (index, self.tabs.len());
            strip = strip.child(workspace_tab(tab, selected, place, w.scale_factor(), cx));
        }
        let header = div()
            .flex()
            .tab_group()
            .items_center()
            .h(px(48.))
            .flex_none()
            .gap_1()
            .px_2()
            .border_b_1()
            .border_color(rgb(palette().line))
            .child(
                toolbar().child(
                    tool_button(
                        "side-nav",
                        "Alternar navegação",
                        "icons/panel-left.svg",
                        nav,
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.show_nav = Some(!nav);
                        if compact && !nav {
                            v.show_inspector = Some(false)
                        }
                        cx.notify()
                    })),
                ),
            )
            // The strip scrolls its own content; the scrollbar overlays it from outside.
            .child(
                div()
                    .relative()
                    .h_full()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .child(strip)
                    .horizontal_scrollbar(scroll),
            )
            .child(
                toolbar()
                    .child(self.new_tab_menu(cx))
                    .child(self.run_button(cx))
                    .child(toolbar_divider())
                    .child(tool_button("project-search", "Pesquisar no projeto (F3)", "icons/search.svg", false)
                        .aria_description("Atalho: F3")
                        .on_click(cx.listener(|v, _, w, cx| v.open_search(w, cx))))
                    .child(tool_button("browser", "Navegador do projeto", "icons/globe.svg",
                        self.browser_tab().is_some() && !launchpad && !self.settings)
                        .on_click(cx.listener(|v, _, w, cx| v.open_browser(w, cx))))
                    .child(
                        tool_button(
                            "session-chooser",
                            "Nova sessão",
                            "icons/house.svg",
                            launchpad,
                        )
                        .aria_description("Escolher PowerShell, Codex, Claude Code, Oh My Pi ou OpenCode")
                        .aria_expanded(launchpad)
                        .on_click(cx.listener(|v, _, w, cx| {
                            if v.launcher_open && v.active != 0 {
                                v.activate_tab(v.active, w, cx);
                            } else {
                                v.launcher_open = true;
                                v.settings = false;
                                w.focus(&v.workspace_focus, cx);
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        tool_button(
                            "inspector",
                            "Inspetor de arquivos e Git",
                            "icons/panel-right.svg",
                            inspect,
                        )
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.show_inspector = Some(!inspect);
                            if compact && !inspect {
                                v.show_nav = Some(false)
                            }
                            cx.notify()
                        })),
                    ),
            );
        let body = div()
            .id(if showing_terminal {
                "console-area"
            } else if self.browser_tab().is_some() && !self.settings && !launchpad {
                "project-browser"
            } else {
                "workspace-content"
            })
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .bg(rgb(palette().panel))
            .overflow_hidden();
        let update_notice = self.render_update_notice(cx);
        let obscured = crate::modal::is_open(cx) || self.creator.is_some() || self.footer_popover.is_some()
            || update_notice.is_some() || (nav && self.browser.is_some() && self.project_palette_open(cx));
        if let Some(browser) = &self.browser {
            if self.settings || launchpad {
                browser.hide();
            } else if obscured {
                browser.cancel_selection();
            }
        }
        let body = if self.settings {
            body.child(self.settings_page(w.scale_factor(), cx))
        } else if launchpad {
            body.child(self.launchpad(w.scale_factor(), cx))
        } else if let Some(tab) = self.browser_tab() {
            let body = body.role(Role::Group).aria_label("Navegador");
            match &tab.0 {
                Ok(browser) => {
                    let body = body.child(browser.toolbar(cx));
                    if browser.ready() {
                        body.child(div().relative().flex_1().min_h_0().child(browser.surface(obscured)))
                    } else {
                        body.child(div().id("browser-loading").p_3().role(Role::Status).child("Iniciando navegador…"))
                    }
                }
                Err(failure) => body.child(div().id("webview-error").p_3().flex().flex_col().items_start().gap_2()
                    .child(div().id("browser-start-error").role(Role::Status)
                        .aria_label(failure.message.clone()).child(failure.message.clone()))
                    .child(tool_frame("retry-webview", "Tentar novamente").w_auto().px_2().child("Tentar novamente")
                        .on_click(cx.listener(|v, _, w, cx| v.retry_browser(w, cx))))
                    .child(tool_frame("get-webview", "Obter WebView2 da Microsoft").w_auto().px_2()
                        .child("Obter WebView2 da Microsoft")
                        .on_click(|_, _, cx| cx.open_url("https://developer.microsoft.com/microsoft-edge/webview2/#download")))),
            }
        } else if let Some(chat) = self.active_chat() {
            body.child(chat.clone())
        } else if let Some(doc) = document {
            body.child(doc)
        } else if let Some(diff) = diff {
            body.child(diff)
        } else {
            body.role(Role::Group)
                .aria_label("Área do terminal")
                .p_2()
                .child(crate::workspace::WorkspacePart::element(&self.terminal_surface, w))
        };
        let center = div()
            .h_full()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .rounded(px(12.))
            .border_1()
            .border_color(rgb(palette().line))
            .bg(rgb(palette().panel))
            .overflow_hidden()
            .child(header)
            .when(!self.notice.is_empty(), |d| {
                d.child(
                    div()
                        .id("workspace-notice")
                        .role(Role::Status)
                        .aria_label(self.notice.clone())
                        .px(px(14.))
                        .py(px(6.))
                        .bg(rgb(palette().warning_fill))
                        .border_b_1()
                        .border_color(rgb(palette().warning_border))
                        .text_color(rgb(palette().warning))
                        .child(self.notice.clone()),
                )
            })
            .when(showing_terminal && !self.composing.text.is_empty(), |d| {
                d.child(div().px_3().child(self.composing.text.clone()))
            })
            .child(body)
            .child(self.workspace_status(cx));
        let mut layout = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .px_2()
            .pb_2()
            .gap_2()
            .overflow_hidden();
        if nav {
            layout = layout.child(
                div()
                    // tests/window-timing.ps1 clicks and samples pixels at these rail widths.
                    .w(px(if width < 1100. { 270. } else { 302. }))
                    .flex_none()
                    .h_full()
                    .overflow_hidden()
                    .child(crate::workspace::WorkspacePart::element(&self.workspace_rail, w)),
            );
        }
        layout = layout.child(center);
        if inspect {
            let split = show_files && show_git;
            let mut segments = div()
                .flex_1()
                .flex()
                .items_center()
                .p(px(3.))
                .gap(px(2.))
                .rounded(px(6.))
                .bg(rgb(palette().frame));
            for (mode, label, glyph) in [
                (InspectorMode::Files, "Arquivos", "icons/folder-tree.svg"),
                (InspectorMode::Git, "Git", "icons/git-branch.svg"),
                (InspectorMode::Split, "Split", "icons/rows-2.svg"),
            ] {
                let on = mode == self.prefs.inspector_mode;
                segments = segments.child(
                    div()
                        .id(label)
                        .role(Role::Button)
                        .aria_label(label)
                        .aria_selected(on)
                        .tab_index(0)
                        .focus_visible(|d| d.bg(rgb(palette().focus)))
                        .cursor_pointer()
                        .flex_1()
                        .flex()
                        .justify_center()
                        .gap(px(6.))
                        .items_center()
                        .rounded(px(7.))
                        .h(px(28.))
                        .px(px(if split { 6. } else { 12. }))
                        .border_1()
                        .border_color(rgb(if on { palette().line } else { palette().frame }))
                        .text_color(rgb(if on { palette().text } else { palette().muted }))
                        .when(on, |d| d.bg(rgb(palette().selected)))
                        .when(!on, |d| d.hover(|d| d.bg(rgb(palette().raised)).text_color(rgb(palette().text))))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            if v.prefs.inspector_mode != mode {
                                v.prefs.inspector_mode = mode;
                                v.persist();
                                cx.notify();
                            }
                        }))
                        .child(icon(glyph, if on { palette().accent } else { palette().muted }, 14.))
                        .child(label),
                );
            }
            let bar = div()
                .flex_none()
                .flex()
                .items_center()
                .h(px(48.))
                .px_2()
                .border_b_1()
                .border_color(rgb(palette().line))
                .gap(px(4.))
                .child(segments)
                .when(split, |bar| {
                    bar.child(
                        tool_button(
                            "inspector-reset-split", "Restaurar divisão padrão",
                            "icons/rotate-ccw.svg", self.inspector_files_share != 0.5,
                        )
                        .on_click(cx.listener(|v, _, _, cx| {
                            if v.inspector_files_share != 0.5 {
                                v.inspector_files_share = 0.5;
                                cx.notify();
                            }
                        })),
                    )
                });
            let section = || div().flex().flex_col().flex_1().min_h_0().overflow_hidden();
            let card = || {
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .bg(rgb(palette().panel))
                    .rounded(px(12.))
                    .border_1()
                    .border_color(rgb(palette().line))
                    .overflow_hidden()
            };
            // Cached: terminal output re-renders the window every frame, and these
            // panels only change when they notify themselves.
            let files = show_files.then(|| {
                let explorer = self.explorer.as_ref().unwrap().clone();
                section().child(explorer.cached(StyleRefinement::default().size_full()))
            });
            let git = show_git.then(|| {
                let review = self.review.as_ref().unwrap().clone();
                section().child(review.cached(StyleRefinement::default().size_full()))
            });
            // Split mode stacks Files and Git as two cards; the mode switch heads the first.
            let pane = div()
                .flex()
                .flex_col()
                .h_full()
                .w(px((width * 0.25).clamp(275., 355.)))
                .flex_none();
            let pane = match (files, git) {
                (Some(files), Some(git)) => {
                    let share = self.inspector_files_share;
                    let sized_card = |share| card().flex_basis(px(INSPECTOR_CARD_BASIS)).flex_grow(share);
                    let divider = div()
                        .id("inspector-divider")
                        .role(Role::Group)
                        .aria_label("Redimensionar Arquivos e Git")
                        .h(px(INSPECTOR_DIVIDER))
                        .flex_none()
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::ResizeUpDown)
                        .hover(|d| d.bg(rgb(palette().line)))
                        .tooltip(|w, cx| Tooltip::new("Arraste para redimensionar Arquivos e Git").build(w, cx))
                        .on_drag(InspectorDividerDrag, |_, _, _, cx| cx.new(|_| DividerGhost))
                        .child(div().w(px(32.)).h(px(2.)).rounded_full().bg(rgb(palette().faint)));
                    pane.on_drag_move(cx.listener(|v, e: &DragMoveEvent<InspectorDividerDrag>, _, cx| {
                        if let Some(share) = inspector_split_share(e.bounds.size.height, e.event.position.y - e.bounds.origin.y)
                            && share != v.inspector_files_share
                        {
                            v.inspector_files_share = share;
                            cx.notify();
                        }
                    }))
                    .child(sized_card(share).child(bar).child(files))
                    .child(divider)
                    .child(sized_card(1. - share).child(git))
                }
                (files, git) => pane.child(card().child(bar).children(files).children(git).when(!browsable, |card| {
                    card.child(
                        div()
                            .id("inspector-empty")
                            .role(Role::Status)
                            .flex_1()
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(8.))
                            .p(px(24.))
                            .text_center()
                            .child(icon("icons/folder-plus.svg", palette().faint, 22.))
                            .child(div().text_size(px(13.)).text_color(rgb(palette().muted)).child("Nenhum projeto aberto"))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(palette().faint))
                                    .child("Adicione um projeto para ver os arquivos e o Git."),
                            ),
                    )
                })),
            };
            layout = layout.child(pane);
        }
        let frame = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(palette().frame))
            .text_color(rgb(palette().text))
            .text_size(px(14.))
            .overflow_hidden();
        #[cfg(windows)]
        let frame = frame.child(self.title_bar(
            w,
            self.footer_popover.is_some() || self.creator.is_some() || crate::modal::is_open(cx),
        ));
        #[cfg(not(windows))]
        let frame = frame.pt_2();
        frame.child(
            layout
                .relative()
                .children(update_notice)
                .children(self.footer_overlay(w, cx))
                .children(self.creator_overlay(cx))
                .children(crate::modal::overlay(cx)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{inspector_split_share, px};

    #[test]
    fn inspector_split_stops_before_either_card_loses_its_reserved_height() {
        let height = px(888.);
        assert_eq!(inspector_split_share(height, px(100.)), Some(0.));
        assert_eq!(inspector_split_share(height, px(344.)), Some(0.25));
        assert_eq!(inspector_split_share(height, px(544.)), Some(0.75));
        assert_eq!(inspector_split_share(height, px(800.)), Some(1.));
    }

    #[test]
    fn inspector_split_has_no_drag_range_when_there_is_only_room_for_the_cards() {
        assert_eq!(inspector_split_share(px(488.), px(244.)), None);
        assert_eq!(inspector_split_share(px(400.), px(200.)), None);
    }
}
