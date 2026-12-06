use crate::{
    resources::ResourceManager,
    theme::*,
    usage::{Snapshot, TerminalRoot, Usage},
    workspace::folder_name,
};
use gpui::{prelude::*, *};
use std::{collections::BTreeMap, path::Path};

fn memory(bytes: u64) -> String {
    for (unit, size) in [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)] {
        if bytes >= size {
            return format!("{:.1} {unit}", bytes as f64 / size as f64).replace('.', ",");
        }
    }
    format!("{bytes} B")
}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div().id(id).role(Role::Button).aria_label(label)
        .focusable().tab_stop(true).focus_visible(|s| s.bg(rgb(FOCUS)))
        .cursor_pointer().rounded(px(5.)).px(px(6.)).py(px(5.))
        .text_color(rgb(MUTED)).hover(|s| s.bg(rgb(SELECTED)).text_color(rgb(TEXT)))
        .child(label)
}

fn columns() -> Div {
    div().w_full().flex_none().flex().items_center().gap(px(8.)).px(px(14.)).h(px(32.))
}

fn name_cell() -> Div {
    div().flex_1().min_w_0().truncate()
}

fn number_cell(width: f32) -> Div {
    div().w(px(width)).flex_none().text_right()
}

fn usage_row(label: impl IntoElement, usage: Usage) -> Div {
    let cpu = usage.cpu.map_or_else(|| "—".to_owned(), |v| format!("{v:.1}%").replace('.', ","));
    columns().child(name_cell().child(label))
        .child(number_cell(51.).child(cpu))
        .child(number_cell(87.).child(memory(usage.bytes)))
}

fn memory_summary(snapshot: &Snapshot) -> Div {
    let mut bytes = [snapshot.app.bytes, 0, 0];
    for (root, usage) in &snapshot.sessions {
        bytes[if root.tool == "PowerShell" { 2 } else { 1 }] += usage.bytes;
    }
    let total = bytes.iter().sum::<u64>();
    let mut bar = div().flex().h(px(5.)).rounded(px(3.)).bg(rgb(LINE)).overflow_hidden();
    let mut labels = div().flex().w_full().gap(px(6.));
    for ((label, tint), value) in [("Phoenix", ACCENT), ("Agentes", GIT_RENAMED), ("Terminais", GIT_ADDED)].into_iter().zip(bytes) {
        if value != 0 {
            bar = bar.child(div().h_full().w(relative((value as f64 / total as f64) as f32)).bg(rgb(tint)));
        }
        labels = labels.child(div().flex_1().min_w_0().flex().flex_col()
            .child(div().text_color(rgb(tint)).child(label))
            .child(div().font_weight(FontWeight::SEMIBOLD).text_size(px(14.)).child(memory(value))));
    }
    div().flex_none().flex().flex_col().gap(px(9.)).px(px(14.)).py(px(12.)).child(labels).child(bar)
}

fn message(text: impl Into<SharedString>, color: u32) -> Div {
    div().px(px(14.)).py(px(8.)).text_color(rgb(color)).child(text.into())
}

impl Render for ResourceManager {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut panel = div().size_full().flex().flex_col().overflow_hidden()
            .bg(rgb(PANEL)).text_color(rgb(TEXT)).font_family(UI_FONT).text_size(px(12.))
            .child(div().flex_none().flex().items_center().px(px(12.)).py(px(10.)).gap(px(3.))
                .border_b_1().border_color(rgb(LINE))
                .child(name_cell().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child("Gerenciador de recursos"))
                .child(button("resources-refresh", "Atualizar")
                    .when(self.loading, |b| b.aria_description("Atualização em andamento"))
                    .when(!self.loading, |b| b.on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))))
                .child(button("resources-close", "Fechar").on_click(cx.listener(|this, _, w, cx| this.close(w, cx)))));
        if let Some(error) = &self.error {
            panel = panel.child(message(format!("Não foi possível atualizar: {error}"), GIT_DELETED));
        }
        let Some(snapshot) = &self.snapshot else {
            if self.error.is_none() {
                panel = panel.child(message(if self.loading { "Coletando dados de uso…" } else { "Nenhuma amostra disponível." }, MUTED));
            }
            return panel;
        };
        panel = panel.child(memory_summary(snapshot)).child(columns().bg(rgb(RAISED)).text_color(rgb(MUTED))
            .child(name_cell().child("Nome")).child(number_cell(51.).child("CPU")).child(number_cell(87.).child("Memória (WS)")));
        let mut rows = div().id("resources-list").flex_1().min_h_0().overflow_y_scroll()
            .child(usage_row("Phoenix IDE", snapshot.app));
        let mut groups: BTreeMap<&Path, Vec<&(TerminalRoot, Usage)>> = BTreeMap::new();
        for session in &snapshot.sessions {
            groups.entry(&session.0.folder).or_default().push(session);
        }
        if groups.is_empty() {
            rows = rows.child(message("Nenhuma sessão ativa nos projetos.", MUTED));
        }
        for (folder, mut sessions) in groups {
            sessions.sort_unstable_by_key(|(root, _)| root.id);
            let mut subtotal = Usage { bytes: 0, cpu: Some(0.) };
            for (_, usage) in &sessions {
                subtotal.bytes += usage.bytes;
                subtotal.cpu = subtotal.cpu.zip(usage.cpu).map(|(a, b)| a + b);
            }
            let expanded = !self.collapsed.contains(folder);
            let count = sessions.len();
            let noun = if count == 1 { "sessão" } else { "sessões" };
            let arrow = if expanded { "▾" } else { "▸" };
            let label = format!("{arrow}  {} · {count} {noun}", folder_name(folder));
            let path = folder.to_owned();
            rows = rows.child(usage_row(label, subtotal)
                .id(SharedString::from(format!("resource-folder-{folder:?}")))
                .role(Role::Button).aria_expanded(expanded)
                .aria_label(format!("{}: {count} {noun}", folder.display()))
                .focusable().tab_stop(true).focus_visible(|s| s.bg(rgb(FOCUS)))
                .bg(rgb(RAISED)).hover(|s| s.bg(rgb(SELECTED))).cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.collapsed.remove(&path) { this.collapsed.insert(path.clone()); }
                    cx.notify();
                })));
            if expanded {
                for (root, usage) in sessions {
                    rows = rows.child(usage_row(div().pl(px(16.)).child(format!("{}  #{}", root.tool, root.id)), *usage)
                        .id(("resource-session", root.id as usize)));
                }
            }
        }
        panel.child(rows).child(div().flex_none().border_t_1().border_color(rgb(LINE))
            .child(message(if snapshot.app.cpu.is_none() || snapshot.sessions.iter().any(|(_, u)| u.cpu.is_none()) {
                "CPU: aguardando a próxima amostra (—)."
            } else {
                "CPU: % do sistema. WS: memória residente."
            }, MUTED)))
    }
}
