use crate::{chat::{PlanItem, WorkerUpdate, WorkState}, theme::*};
use gpui::{prelude::*, *};
use gpui_kit::component::{scroll::Scrollbar, tooltip::Tooltip};
use std::{collections::HashMap, ops::Range};

const HEADER: f32 = 26.;
const ROW: f32 = 22.;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section { Plan, Workers }

impl Section {
    fn title(self) -> &'static str {
        match self { Self::Plan => "Tarefas", Self::Workers => "Subagentes" }
    }
}

struct Row {
    title: SharedString,
    detail: Option<SharedString>,
    state: WorkState,
}

fn active(state: WorkState) -> bool { matches!(state, WorkState::Pending | WorkState::Running) }

fn status(state: WorkState) -> (&'static str, u32) {
    match state {
        WorkState::Pending => ("Pendente", palette().muted),
        WorkState::Running => ("Em andamento", palette().accent),
        WorkState::Done => ("Concluído", palette().git_added),
        WorkState::Failed => ("Falhou", palette().git_deleted),
        WorkState::Cancelled => ("Cancelado", palette().git_modified),
        WorkState::Unknown => ("Estado não informado", palette().faint),
    }
}

#[derive(Default)]
pub(super) struct Tracker {
    plan: Vec<Row>,
    completed: usize,
    workers: Vec<Row>,
    by_id: HashMap<String, usize>,
    // Keep active workers ahead of finished ones without moving their identities or sorting on progress.
    order: Vec<usize>,
    running: usize,
    plan_folded: bool,
    workers_folded: bool,
    plan_scroll: UniformListScrollHandle,
    workers_scroll: UniformListScrollHandle,
}

impl Tracker {
    pub(super) fn is_empty(&self) -> bool { self.plan.is_empty() && self.workers.is_empty() }

    pub(super) fn replace_plan(&mut self, plan: Vec<PlanItem>) {
        let previous = self.plan.iter().position(|r| r.state == WorkState::Running);
        self.completed = plan.iter().filter(|i| i.state == WorkState::Done).count();
        self.plan = plan.into_iter().map(|i| Row { title: i.title.into(), detail: None, state: i.state }).collect();
        let current = self.plan.iter().position(|r| r.state == WorkState::Running);
        if current != previous && let Some(i) = current {
            self.plan_scroll.scroll_to_item(i, ScrollStrategy::Nearest);
        }
    }

    pub(super) fn update_worker(&mut self, update: WorkerUpdate) {
        let WorkerUpdate { id, name, detail, state } = update;
        let index = if let Some(&ix) = self.by_id.get(&id) {
            let row = &mut self.workers[ix];
            let prior = row.state;
            self.running -= usize::from(prior == WorkState::Running);
            row.state = state;
            if let Some(name) = name { row.title = name.into(); }
            if let Some(detail) = detail { row.detail = Some(detail.into()); }
            if active(prior) == active(state) {
                self.running += usize::from(state == WorkState::Running);
                return;
            }
            self.order.retain(|&i| i != ix);
            ix
        } else {
            let ix = self.workers.len();
            let title = name.unwrap_or_else(|| id.clone()).into();
            self.by_id.insert(id, ix);
            self.workers.push(Row { title, detail: detail.map(Into::into), state });
            ix
        };
        self.running += usize::from(state == WorkState::Running);
        let pos = self.order.partition_point(|&i| active(self.workers[i].state));
        self.order.insert(pos, index);
    }

    pub(super) fn disconnect(&mut self) {
        for row in &mut self.plan {
            if row.state == WorkState::Running { row.state = WorkState::Unknown; }
        }
        for row in &mut self.workers {
            if active(row.state) { row.state = WorkState::Unknown; }
        }
        self.running = 0;
    }

    fn size(&self, section: Section) -> (usize, bool) {
        match section {
            Section::Plan => (self.plan.len(), self.plan_folded),
            Section::Workers => (self.workers.len(), self.workers_folded),
        }
    }

    fn visible_rows(&self, section: Section, w: &Window) -> usize {
        let (count, folded) = self.size(section);
        if folded { return 0; }
        let budget: usize = if w.viewport_size().height < px(480.) { 2 } else { 5 };
        let (other, share) = match section {
            Section::Plan => (Section::Workers, budget / 2),
            Section::Workers => (Section::Plan, budget.div_ceil(2)),
        };
        let (other_count, other_folded) = self.size(other);
        count.min(budget - if other_folded { 0 } else { other_count.min(share) })
    }

    fn row(&self, section: Section, i: usize) -> Stateful<Div> {
        let row = match section { Section::Plan => &self.plan[i], Section::Workers => &self.workers[self.order[i]] };
        let (label, color) = status(row.state);
        let detail = row.detail.as_ref().filter(|s| !s.is_empty());
        let full: SharedString = match detail {
            Some(d) => format!("{} · {label} — {d}", row.title).into(),
            None => format!("{} · {label}", row.title).into(),
        };
        let mark = div().flex_none().size(px(12.)).flex().items_center().justify_center();
        let mark = match row.state {
            WorkState::Done | WorkState::Failed | WorkState::Cancelled => mark.child(svg().size(px(12.)).text_color(rgb(color)).path(match row.state {
                WorkState::Done => "icons/check.svg", WorkState::Failed => "icons/x.svg", _ => "icons/minus.svg",
            })),
            state => mark.child(div().size(px(7.)).rounded_full().border_1().border_color(rgb(color))
                .when(state == WorkState::Running, |d| d.bg(rgb(color)))),
        };
        div().id((section.title(), i)).role(Role::Group).aria_label(full.clone()).w_full().min_w_0().h(px(ROW))
            .pl(px(7.)).pr(px(10.)).flex().items_center().gap(px(6.)).border_l_1().border_color(rgb(palette().line))
            .child(mark).child(div().min_w_0().truncate().text_size(px(13.)).text_color(rgb(if row.state == WorkState::Done { palette().muted } else { palette().text }))
                .when(section == Section::Plan && row.state == WorkState::Done, |d| d.line_through()).child(row.title.clone()))
            .when_some(detail, |d, detail| d.child(div().flex_1().min_w_0().truncate().text_size(px(12.)).text_color(rgb(palette().muted)).child(detail.clone())))
            .when(section == Section::Workers || matches!(row.state, WorkState::Unknown | WorkState::Failed | WorkState::Cancelled), |d| d.when(detail.is_none(), |d| d.child(div().flex_1()))
                .child(div().flex_none().text_size(px(11.)).text_color(rgb(color)).child(label)))
            .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
    }

    fn section(&self, section: Section, w: &Window, cx: &Context<Self>) -> Div {
        let (count, folded) = self.size(section);
        let title = section.title();
        let summary = match section {
            Section::Plan => format!("{}/{count}", self.completed),
            Section::Workers if self.running > 0 => format!("{} em execução", self.running),
            Section::Workers => count.to_string(),
        };
        let header = div().id(title).role(Role::Button).aria_label(format!("{title}: {summary}"))
            .aria_expanded(!folded).tab_index(0).cursor_pointer().rounded(px(4.)).h(px(HEADER)).w_full()
            .flex().items_center().gap(px(6.)).hover(|s| s.bg(rgb(palette().selected))).focus_visible(|s| s.bg(rgb(palette().focus)))
            .on_click(cx.listener(move |t, _, _, cx| {
                let flag = match section { Section::Plan => &mut t.plan_folded, Section::Workers => &mut t.workers_folded };
                *flag = !*flag;
                cx.notify();
            }))
            .child(svg().path(if folded { "icons/chevron-right.svg" } else { "icons/chevron-down.svg" }).size(px(12.)).text_color(rgb(palette().muted)))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(13.)).text_color(rgb(palette().text)).child(title))
            .child(div().text_size(px(12.)).text_color(rgb(if section == Section::Workers && self.running > 0 { palette().accent } else { palette().muted })).child(summary));
        div().w_full().min_w_0().flex().flex_col().child(header).when(!folded, |d| {
            let handle = match section { Section::Plan => &self.plan_scroll, Section::Workers => &self.workers_scroll };
            let visible = self.visible_rows(section, w);
            d.child(div().relative().ml(px(5.)).min_w_0().child(uniform_list(("tracking-list", section as usize), count,
                cx.processor(move |t, range: Range<usize>, _, _| range.map(|i| t.row(section, i)).collect()))
                .h(px(ROW * visible as f32)).w_full().track_scroll(handle)).when(count > visible, |d| d.child(Scrollbar::vertical(handle))))
        })
    }
}

impl Render for Tracker {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().w_full().min_w_0().flex().flex_col().overflow_hidden()
            .when(!self.plan.is_empty(), |d| d.child(self.section(Section::Plan, w, cx)))
            .when(!self.workers.is_empty(), |d| d.child(self.section(Section::Workers, w, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::Tracker;
    use crate::chat::{PlanItem, WorkState::*, WorkerUpdate};

    #[test]
    fn plan_replaces_instead_of_accumulating_and_empty_clears() {
        let mut t = Tracker::default();
        for state in [Running, Done] { t.replace_plan(vec![PlanItem { title: "Review".into(), state }]); }
        assert_eq!((t.completed, t.plan.len()), (1, 1));
        t.replace_plan(vec![]);
        assert!(t.is_empty());
    }

    #[test]
    fn workers_merge_by_identity_and_keep_active_work_visible_first() {
        let mut t = Tracker::default();
        let update = |id: &str, name: Option<&str>, state| WorkerUpdate { id: id.into(), name: name.map(Into::into), detail: None, state };
        t.update_worker(update("a", Some("Review"), Running));
        t.update_worker(update("b", Some("Review"), Running));
        t.update_worker(update("a", None, Failed));
        t.update_worker(update("a", None, Failed));
        assert_eq!(t.workers.len(), 2);
        assert_eq!(t.order, [1, 0]);
        assert_eq!(t.running, 1);
        assert_eq!(t.workers[0].title.as_ref(), "Review");
        t.disconnect();
        assert_eq!(t.running, 0);
        assert_eq!(t.workers[0].state, Failed);
        assert_eq!(t.workers[1].state, Unknown);
    }
}
