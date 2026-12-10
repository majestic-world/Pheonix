//! A terminal tab holds one or more panes, each running its own session. Splitting a
//! pane puts a new one beside or below it; the splits nest as a binary tree.

use crate::{Phoenix, Session, Size, TOOLS, modal::confirm, surface::{TerminalScrollbar, grid_size, pane_minimum}};
use gpui::{Axis, Bounds, Context, Empty, Pixels, Point, Render, ScrollHandle, Window, prelude::*, px, size};

pub(super) const DIVIDER: f32 = 6.;
pub(super) const PANE_HEADER: f32 = 26.;
pub(super) const PANE_PADDING: f32 = 4.;
pub(super) const PANE_BORDER: f32 = 1.;

fn main_length(axis: Axis, size: gpui::Size<Pixels>) -> Pixels {
    match axis {
        Axis::Horizontal => size.width,
        Axis::Vertical => size.height,
    }
}

pub(super) fn split_minimum(axis: Axis, first: gpui::Size<Pixels>, second: gpui::Size<Pixels>) -> gpui::Size<Pixels> {
    match axis {
        Axis::Horizontal => size(first.width + px(DIVIDER) + second.width, first.height.max(second.height)),
        Axis::Vertical => size(first.width.max(second.width), first.height + px(DIVIDER) + second.height),
    }
}

/// Divide only the space left after reserving the gutter and both subtrees' minima.
pub(super) fn divider_ratio(axis: Axis, bounds: Bounds<Pixels>, position: Point<Pixels>, first: gpui::Size<Pixels>, second: gpui::Size<Pixels>) -> Option<f32> {
    let extra = main_length(axis, bounds.size) - main_length(axis, split_minimum(axis, first, second));
    let delta = position - bounds.origin;
    let leading = match axis {
        Axis::Horizontal => delta.x,
        Axis::Vertical => delta.y,
    } - px(DIVIDER / 2.) - main_length(axis, first);
    (extra > px(0.)).then(|| (leading / extra).clamp(0., 1.))
}

pub(crate) struct Pane {
    pub id: u64,
    pub tool: &'static str,
    pub session: Session,
    /// Where the grid was last laid out and the region not clipped by the layout viewport.
    pub grid: Bounds<Pixels>,
    pub visible_grid: Bounds<Pixels>,
    pub display_offset: usize,
    /// The size in cells the session was last given.
    pub size: Size,
    pub scrollbar: TerminalScrollbar,
}

impl Pane {
    pub fn new(id: u64, tool: &'static str, session: Session, size: Size) -> Self {
        Self {
            id, tool, session, size, grid: Bounds::default(), visible_grid: Bounds::default(),
            display_offset: 0,
            scrollbar: TerminalScrollbar::default(),
        }
    }

    /// Run a new session in this pane, as a project's run does again in its tab.
    pub fn replace(&mut self, session: Session, size: Size) {
        self.session = session;
        self.size = size;
        self.display_offset = 0;
        self.scrollbar = TerminalScrollbar::default();
    }
}

#[derive(Debug, PartialEq)]
pub(crate) enum Layout {
    Pane(u64),
    Split {
        id: u64,
        axis: Axis,
        /// The share of the space beyond the minima that goes to the first child.
        ratio: f32,
        first: Box<Layout>,
        second: Box<Layout>,
    },
}

impl Layout {
    /// The pane the layout shows first: top left.
    fn first_pane(&self) -> u64 {
        match self {
            Layout::Pane(id) => *id,
            Layout::Split { first, .. } => first.first_pane(),
        }
    }

    /// Put `pane` after `target` along `axis`, sharing its space equally.
    fn split(&mut self, target: u64, axis: Axis, pane: u64, id: u64) -> bool {
        match self {
            Layout::Pane(current) if *current == target => {
                *self = Layout::Split {
                    id,
                    axis,
                    ratio: 0.5,
                    first: Box::new(Layout::Pane(target)),
                    second: Box::new(Layout::Pane(pane)),
                };
                true
            }
            Layout::Pane(_) => false,
            Layout::Split { first, second, .. } => {
                first.split(target, axis, pane, id) || second.split(target, axis, pane, id)
            }
        }
    }

    /// Remove `target`, giving its space to its sibling. Returns the pane that takes its
    /// place: the first one of that sibling. A lone pane is never removed.
    fn remove(&mut self, target: u64) -> Option<u64> {
        let Layout::Split { first, second, .. } = self else { return None };
        let kept = if **first == Layout::Pane(target) {
            second
        } else if **second == Layout::Pane(target) {
            first
        } else {
            return first.remove(target).or_else(|| second.remove(target));
        };
        let kept = std::mem::replace(&mut **kept, Layout::Pane(target));
        *self = kept;
        Some(self.first_pane())
    }

    fn set_ratio(&mut self, split: u64, value: f32) -> bool {
        match self {
            Layout::Pane(_) => false,
            Layout::Split { id, ratio, .. } if *id == split => {
                if *ratio == value { return false; }
                *ratio = value;
                true
            }
            Layout::Split { first, second, .. } => {
                first.set_ratio(split, value) || second.set_ratio(split, value)
            }
        }
    }
}

pub(crate) struct Terminal {
    /// In opening order; the first names the tab.
    panes: Vec<Pane>,
    layout: Layout,
    focused: u64,
    next_split: u64,
    pub layout_scroll: ScrollHandle,
}

impl Terminal {
    pub fn new(pane: Pane) -> Self {
        let id = pane.id;
        Self { panes: vec![pane], layout: Layout::Pane(id), focused: id, next_split: 0, layout_scroll: ScrollHandle::new() }
    }

    pub fn primary(&self) -> &Pane {
        &self.panes[0]
    }

    pub fn panes(&self) -> &[Pane] {
        &self.panes
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn split_count(&self) -> usize {
        self.panes.len()
    }

    pub fn pane(&self, id: u64) -> Option<&Pane> {
        self.panes.iter().find(|pane| pane.id == id)
    }

    pub fn pane_mut(&mut self, id: u64) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|pane| pane.id == id)
    }

    pub fn focused(&self) -> &Pane {
        self.pane(self.focused).expect("the focused pane is open")
    }

    /// Returns whether the focus moved.
    pub fn focus(&mut self, id: u64) -> bool {
        let moved = self.focused != id && self.pane(id).is_some();
        if moved {
            self.focused = id;
        }
        moved
    }

    /// Open `pane` after the focused one along `axis` and focus it.
    pub fn split(&mut self, axis: Axis, pane: Pane) {
        self.next_split += 1;
        let id = pane.id;
        if self.layout.split(self.focused, axis, id, self.next_split) {
            self.panes.push(pane);
            self.focused = id;
        }
    }

    /// Close pane `id`, unless it is the last one. The pane is returned so the caller decides
    /// when its session stops.
    pub fn close(&mut self, id: u64) -> Option<Pane> {
        let neighbor = self.layout.remove(id)?;
        if self.focused == id {
            self.focused = neighbor;
        }
        let at = self.panes.iter().position(|pane| pane.id == id)?;
        Some(self.panes.remove(at))
    }

    pub(super) fn set_ratio(&mut self, split: u64, ratio: f32) -> bool {
        self.layout.set_ratio(split, ratio)
    }
}

/// What a dragged divider carries: the split it resizes.
pub(crate) struct DividerDrag {
    pub tab: u64,
    pub split: u64,
}

/// Dragging a divider shows nothing but the panes resizing.
pub(crate) struct DividerGhost;

impl Render for DividerGhost {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl Phoenix {
    /// Open a PowerShell pane beside (`Axis::Horizontal`) or below the focused pane of the
    /// active terminal tab, in the project folder.
    pub(crate) fn split_terminal(&mut self, axis: Axis, w: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self.current_terminal() else { return };
        let pane = terminal.focused();
        let padding = px(2. * (PANE_PADDING + PANE_BORDER));
        let header = px(PANE_HEADER);
        let (minimum, grid) = (pane_minimum(self.advance), pane.grid.size);
        let pane_size = if terminal.split_count() > 1 {
            size(grid.width + padding, grid.height + padding + header)
        } else if grid.width > px(0.) && grid.height > px(0.) {
            grid
        } else {
            // A background terminal may not have been painted yet.
            let Size(cols, rows) = pane.size;
            size(px(self.advance * cols as f32 + crate::surface::GRID_GUTTER), px(crate::surface::ROW_HEIGHT * rows as f32))
        };
        if self.removing_here(cx) {
            return;
        }
        let required = split_minimum(axis, minimum, minimum);
        if pane_size.width < required.width || pane_size.height < required.height {
            self.notice = "O painel é pequeno demais para dividir nesta direção.".into();
            return cx.notify();
        }
        let mut available = pane_size;
        match axis {
            Axis::Horizontal => available.width = (available.width - px(DIVIDER)) / 2.,
            Axis::Vertical => available.height = (available.height - px(DIVIDER)) / 2.,
        }
        let size = grid_size(size(available.width - padding, available.height - padding - header), self.advance);
        let (name, _) = TOOLS[0];
        let (program, fallback) = self.program(0);
        match Session::open(&program, &self.directory, size, None, self.prefs.terminal_history) {
            Ok(session) => {
                self.next += 1;
                let id = self.next;
                self.watch_terminal(id, name, &session, true, w, cx);
                if let Some(terminal) = self.current_terminal_mut() {
                    terminal.split(axis, Pane::new(id, name, session, size));
                }
                self.notice = fallback.unwrap_or_default();
                w.focus(&self.focus, cx);
                self.sync_terminal_focus(w, cx);
            }
            Err(error) => self.notice = format!("{name}: {error:#}"),
        }
        cx.notify();
    }

    /// Give pane `id` of the active terminal the keyboard.
    pub(crate) fn focus_pane(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        if self.current_terminal_mut().is_some_and(|t| t.focus(id)) {
            cx.notify();
        }
        w.focus(&self.focus, cx);
        self.sync_terminal_focus(w, cx);
    }

    /// Close pane `id` of the active terminal, asking first while its program runs. The last
    /// pane closes the tab.
    pub(crate) fn close_pane(&mut self, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let tab = self.active;
        let Some(terminal) = self.current_terminal() else { return };
        if terminal.split_count() == 1 {
            return self.close_tab(tab, w, cx);
        }
        let Some(pane) = terminal.pane(id) else { return };
        let session = &pane.session;
        if session.running() || session.job.has_active_members().unwrap_or(true) {
            confirm(
                "Fechar o painel em execução?",
                &format!("A sessão {} #{id} será encerrada em {}.", pane.tool, self.directory.display()),
                "Encerrar sessão",
                true,
                w,
                cx,
                move |v, w, cx| v.remove_pane(tab, id, w, cx),
            );
        } else {
            self.remove_pane(tab, id, w, cx);
        }
    }

    fn remove_pane(&mut self, tab: u64, id: u64, w: &mut Window, cx: &mut Context<Self>) {
        let Some(terminal) = self.tabs.iter_mut().find(|t| t.id == tab).and_then(|t| t.as_terminal_mut()) else {
            return;
        };
        // Dropping the pane stops its session.
        drop(terminal.close(id));
        if self.terminal_drag.is_some_and(|drag| drag.pane() == id) {
            self.terminal_drag = None;
        }
        if tab == self.active {
            w.focus(&self.focus, cx);
            self.sync_terminal_focus(w, cx);
        }
        cx.notify();
    }

    pub(super) fn resize_split(&mut self, split: u64, ratio: f32, cx: &mut Context<Self>) {
        if self.current_terminal_mut().is_some_and(|terminal| terminal.set_ratio(split, ratio)) {
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(first: Layout, second: Layout, axis: Axis, id: u64) -> Layout {
        Layout::Split { id, axis, ratio: 0.5, first: Box::new(first), second: Box::new(second) }
    }

    #[test]
    fn splits_nest_where_the_target_pane_was() {
        let mut layout = Layout::Pane(1);
        assert!(layout.split(1, Axis::Horizontal, 2, 10));
        assert!(layout.split(2, Axis::Vertical, 3, 11));
        assert!(!layout.split(9, Axis::Vertical, 4, 12));
        let right = split(Layout::Pane(2), Layout::Pane(3), Axis::Vertical, 11);
        assert_eq!(layout, split(Layout::Pane(1), right, Axis::Horizontal, 10));
    }

    #[test]
    fn closing_a_pane_hands_its_space_and_the_focus_to_its_sibling() {
        let right = split(Layout::Pane(2), Layout::Pane(3), Axis::Vertical, 11);
        let mut layout = split(Layout::Pane(1), right, Axis::Horizontal, 10);
        // The left pane's sibling is the whole right column; its top pane takes over.
        assert_eq!(layout.remove(1), Some(2));
        assert_eq!(layout, split(Layout::Pane(2), Layout::Pane(3), Axis::Vertical, 11));
        assert_eq!(layout.remove(3), Some(2));
        assert_eq!(layout, Layout::Pane(2));
        assert_eq!(layout.remove(2), None);
        assert_eq!(layout, Layout::Pane(2));
    }

    #[test]
    fn divider_preserves_both_nested_subtree_minima() {
        let leaf = size(px(145.), px(76.));
        let nested = split_minimum(Axis::Vertical, leaf, leaf);
        assert_eq!(nested, size(px(145.), px(158.)));
        let required = split_minimum(Axis::Vertical, leaf, nested);
        assert_eq!(required, size(px(145.), px(240.)));
        let origin = gpui::point(px(0.), px(100.));
        let bounds = Bounds::new(origin, required);
        assert_eq!(divider_ratio(Axis::Vertical, bounds, origin, leaf, nested), None);
        let bounds = Bounds::new(origin, size(required.width, required.height + px(40.)));
        let ratio = |y| divider_ratio(Axis::Vertical, bounds, gpui::point(px(0.), px(y)), leaf, nested);
        assert_eq!(ratio(120.), Some(0.));
        assert_eq!(ratio(199.), Some(0.5)); // 76 px, half the divider, then 20 px of slack.
        assert_eq!(ratio(320.), Some(1.));
    }
}
