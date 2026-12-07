use crate::{
    resources::ResourceManager,
    theme::*,
    usage::{Snapshot, TerminalRoot, Usage},
    workspace::folder_name,
};
use gpui::{prelude::*, *};
use gpui_kit::component::scroll::ScrollableElement;
use std::{collections::BTreeMap, path::Path};

fn memory(bytes: u64) -> String {
    for (unit, size) in [("GiB", 1 << 30), ("MiB", 1 << 20), ("KiB", 1 << 10)] {
        if bytes >= size {
            return format!("{:.1} {unit}", bytes as f64 / size as f64).replace('.', ",");
        }
    }
    format!("{bytes} B")
}

fn glyph(path: &'static str, tint: u32, side: f32) -> Svg {
    svg().path(path).size(px(side)).flex_none().text_color(rgb(tint))
}

fn button(id: &'static str, label: &'static str) -> Stateful<Div> {
    div().id(id).role(Role::Button).aria_label(label)
        .focusable().tab_stop(true).focus_visible(|s| s.bg(rgb(palette().focus)))
        .flex_none().flex().items_center().justify_center().gap(px(6.)).h(px(28.))
        .cursor_pointer().rounded(px(7.)).text_color(rgb(palette().muted))
        .hover(|s| s.bg(rgb(palette().selected)).text_color(rgb(palette().text)))
}

fn columns() -> Div {
    div().w_full().flex_none().flex().items_center().gap(px(12.)).px(px(20.)).h(px(35.))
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
    let mut bytes = [snapshot.app.bytes, 0, 0, snapshot.browser.map_or(0, |u| u.bytes)];
    for (root, usage) in &snapshot.sessions {
        bytes[if root.tool == "PowerShell" { 2 } else { 1 }] += usage.bytes;
    }
    let total = bytes.iter().sum::<u64>();
    let mut bar = div().flex().h(px(7.)).rounded(px(4.)).bg(rgb(palette().line)).overflow_hidden();
    let mut labels = div().flex().w_full().gap(px(10.));
    for ((label, tint), value) in [("Phoenix", palette().accent), ("Agentes", palette().git_renamed),
        ("Terminais", palette().git_added), ("Navegador", palette().warning)].into_iter().zip(bytes)
        .take(if snapshot.browser.is_some() { 4 } else { 3 }) {
        if value != 0 {
            bar = bar.child(div().h_full().w(relative((value as f64 / total as f64) as f32)).bg(rgb(tint)));
        }
        labels = labels.child(div().flex_1().min_w_0().flex().flex_col().gap(px(3.))
            .child(div().flex().items_center().gap(px(6.)).text_color(rgb(palette().muted))
                .child(div().size(px(6.)).rounded_full().bg(rgb(tint))).child(label))
            .child(div().text_size(px(14.)).font_weight(FontWeight::MEDIUM).child(memory(value))));
    }
    div().flex_none().flex().flex_col().gap(px(12.)).px(px(20.)).py(px(16.))
        .child(div().flex().items_center().justify_between()
            .child(div().text_color(rgb(palette().muted)).child("Memória residente total"))
            .child(div().text_size(px(24.)).font_weight(FontWeight::SEMIBOLD).child(memory(total))))
        .child(bar).child(labels)
}

fn message(text: impl Into<SharedString>, color: u32) -> Div {
    div().px(px(20.)).py(px(9.)).text_color(rgb(color)).child(text.into())
}

impl Render for ResourceManager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let max_height = (window.viewport_size().height - px(72.)).min(px(574.));
        let mut panel = div().w_full().max_h(max_height).flex().flex_col().overflow_hidden()
            .bg(rgb(palette().panel)).text_color(rgb(palette().text)).text_size(px(12.))
            .child(div().flex_none().flex().items_center().px(px(18.)).py(px(13.)).gap(px(8.))
                .border_b_1().border_color(rgb(palette().line))
                .child(div().size(px(30.)).rounded(px(8.)).bg(rgb(palette().accent_soft))
                    .flex().items_center().justify_center().child(glyph("icons/activity.svg", palette().accent, 17.)))
                .child(name_cell().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child("Gerenciador de recursos"))
                .child(button("resources-refresh", "Atualizar").px(px(8.)).border_1().border_color(rgb(palette().selected))
                    .child(glyph("icons/refresh-cw.svg", palette().muted, 13.)).child("Atualizar")
                    .when(self.loading, |b| b.aria_description("Atualização em andamento"))
                    .when(!self.loading, |b| b.on_click(cx.listener(|this, _, _, cx| this.refresh(cx)))))
                .child(button("resources-close", "Fechar").w(px(28.)).child(glyph("icons/x.svg", palette().muted, 15.))
                    .on_click(cx.listener(|this, _, w, cx| this.close(w, cx)))));
        if let Some(error) = &self.error {
            panel = panel.child(message(format!("Não foi possível atualizar: {error}"), palette().git_deleted));
        }
        let Some(snapshot) = &self.snapshot else {
            if self.error.is_none() {
                panel = panel.child(message(if self.loading { "Coletando dados de uso…" } else { "Nenhuma amostra disponível." }, palette().muted));
            }
            return panel;
        };
        panel = panel.child(memory_summary(snapshot)).child(columns().h(px(28.)).bg(rgb(palette().raised))
            .border_b_1().border_color(rgb(palette().line)).text_size(px(11.)).text_color(rgb(palette().muted))
            .child(name_cell().child("Processo / sessão")).child(number_cell(51.).child("CPU")).child(number_cell(87.).child("Memória (WS)")));
        let mut rows = div().id("resources-list").min_h_0().overflow_y_scrollbar()
            .child(usage_row(div().flex().gap(px(8.)).items_center()
                .child(glyph("icons/cpu.svg", palette().accent, 14.)).child("Phoenix IDE"), snapshot.app));
        if let Some(usage) = snapshot.browser {
            rows = rows.child(usage_row(div().flex().gap(px(8.)).items_center()
                .child(glyph("icons/globe.svg", palette().warning, 14.)).child("Navegador (WebView2)"), usage)
                .id("resource-browser").role(Role::Group)
                .aria_label(format!("Navegador (WebView2): {}", memory(usage.bytes))));
        }
        let mut groups: BTreeMap<&Path, Vec<&(TerminalRoot, Usage)>> = BTreeMap::new();
        for session in &snapshot.sessions {
            groups.entry(&session.0.folder).or_default().push(session);
        }
        if groups.is_empty() {
            rows = rows.child(message("Nenhuma sessão ativa nos projetos.", palette().muted));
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
            let path = folder.to_owned();
            let arrow = if expanded { "icons/chevron-down.svg" } else { "icons/chevron-right.svg" };
            let label = div().flex().items_center().gap(px(8.))
                .child(glyph(arrow, palette().muted, 12.)).child(glyph("icons/folder.svg", palette().muted, 14.))
                .child(div().min_w_0().truncate().font_weight(FontWeight::MEDIUM).child(folder_name(folder)))
                .child(div().flex_none().text_size(px(11.)).text_color(rgb(palette().muted)).child(format!("{count} {noun}")));
            rows = rows.child(usage_row(label, subtotal)
                .id(SharedString::from(format!("resource-folder-{folder:?}")))
                .role(Role::Button).aria_expanded(expanded)
                .aria_label(format!("{}: {count} {noun}", folder.display()))
                .focusable().tab_stop(true).focus_visible(|s| s.bg(rgb(palette().focus)))
                .bg(rgb(palette().raised)).hover(|s| s.bg(rgb(palette().selected))).cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !this.collapsed.remove(&path) { this.collapsed.insert(path.clone()); }
                    cx.notify();
                })));
            if expanded {
                for (root, usage) in sessions {
                    let tint = if root.tool == "PowerShell" { palette().git_added } else { palette().git_renamed };
                    rows = rows.child(usage_row(div().pl(px(19.)).flex().items_center().gap(px(8.))
                        .child(glyph("icons/terminal.svg", tint, 13.)).child(root.tool)
                        .child(div().text_color(rgb(palette().muted)).child(format!("#{}", root.id))), *usage)
                        .id(("resource-session", root.id as usize)));
                }
            }
        }
        panel.child(rows).child(div().flex_none().border_t_1().border_color(rgb(palette().line))
            .child(message(if snapshot.app.cpu.is_none() || snapshot.browser.is_some_and(|u| u.cpu.is_none())
                || snapshot.sessions.iter().any(|(_, u)| u.cpu.is_none()) {
                "CPU: aguardando a próxima amostra (—)."
            } else {
                "CPU: % do sistema. WS: memória residente."
            }, palette().muted)))
    }
}
