use super::card;
use crate::{Phoenix, TOOLS, chat::Agent, chrome::agent_logo, theme::palette};
use gpui::{prelude::*, *};
use gpui_kit::component::{IconName, Sizable, button::{Button, ButtonVariants}, tooltip::Tooltip};
use rfd::AsyncFileDialog;

impl Phoenix {
    pub(super) fn tools_card(&self, scale: f32, cx: &Context<Self>) -> Div {
        let p = palette();
        let mut rows = div().flex().flex_col().rounded(px(9.)).border_1()
            .border_color(rgb(p.line)).bg(rgb(p.panel));
        for (row, i) in (1..TOOLS.len()).chain(std::iter::once(0)).enumerate() {
            let (name, command) = TOOLS[i];
            let agent = Agent::for_command(command);
            let custom = self.prefs.programs[i].as_deref();
            let path: SharedString = match custom {
                Some(path) => path.display().to_string().into(),
                None if agent.is_none() => "Automático · família de PowerShell".into(),
                None => format!("{command} · PATH").into(),
            };
            let pick_label: SharedString = format!("Escolher executável: {name}").into();
            let mut line = div().flex().items_center().gap(px(9.)).px(px(12.)).py(px(9.))
                .when(row > 0, |d| d.border_t_1().border_color(rgb(p.line)))
                .child(div().size(px(33.)).flex_none().flex().items_center().justify_center()
                    .rounded(px(8.)).bg(rgb(p.raised)).child(agent_logo(name, 18., scale)))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.))
                    .child(div().flex().items_center().gap(px(7.)).flex_wrap()
                        .child(div().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(name))
                        .when(agent.is_some_and(|a| !a.supports_full_chat()), |d| d.child(
                            div().text_size(px(11.)).text_color(rgb(p.muted)).child("Acesso só no terminal"))))
                    .child(div().id(("cli-path", i)).truncate().text_size(px(12.)).text_color(rgb(p.muted))
                        .child(path.clone())
                        .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))))
                .when(custom.is_some(), |d| {
                    let label = if agent.is_some() { "Usar PATH" } else { "Automático" };
                    d.child(Button::new(("reset-exe", i)).ghost().xsmall().label(label)
                        .accessibility_label(format!("{label}: {name}"))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.prefs.programs[i] = None;
                            v.persist();
                            cx.notify();
                        })))
                })
                .child(Button::new(("pick-exe", i)).ghost().small().icon(IconName::FolderOpen)
                    .accessibility_label(pick_label.clone()).tooltip(pick_label)
                    .on_click(cx.listener(move |_, _, window, cx| {
                        let picker = AsyncFileDialog::new().set_parent(window)
                            .set_title(format!("Escolher executável: {name}"));
                        cx.spawn(async move |this, cx| {
                            if let Some(file) = picker.pick_file().await {
                                let _ = this.update(cx, |v, cx| {
                                    v.prefs.programs[i] = Some(file.path().to_path_buf());
                                    v.persist();
                                    cx.notify();
                                });
                            }
                        }).detach();
                    })));
            let access = div().w(px(86.)).flex_none().flex().items_center().justify_center();
            if agent.is_some() {
                let on = self.prefs.full_access_agents.contains(command);
                line = line.child(access.child(div().id(("agent-access", i)).role(Role::Switch)
                    .aria_label(format!("Acesso completo: {name}"))
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .tab_index(0).cursor_pointer().px(px(5.)).py(px(5.)).rounded(px(7.))
                    .hover(|s| s.bg(rgb(palette().raised))).focus_visible(|s| s.bg(rgb(palette().focus)))
                    .on_click(cx.listener(move |v, _, w, cx| v.change_agent_access(i, !on, false, w, cx)))
                    .child(div().w(px(30.)).h(px(17.)).rounded_full().px(px(3.))
                        .flex().items_center().when(on, |s| s.justify_end())
                        .bg(rgb(if on { p.warning } else { p.selected }))
                        .child(div().size(px(11.)).rounded_full().bg(rgb(if on { p.panel } else { p.muted }))))));
            } else {
                line = line.child(access.text_color(rgb(p.faint)).child("—"));
            }
            rows = rows.child(line);
        }
        card("Agentes e ferramentas", "Escolha o executável de cada ferramenta. O acesso completo vale para novas sessões do agente em todos os projetos.")
            .child(div().flex().flex_col().gap(px(5.))
                .child(div().flex().items_center().justify_between().px(px(12.)).text_size(px(11.)).text_color(rgb(p.muted))
                    .child("Ferramenta / executável").child(div().w(px(86.)).text_center().child("Acesso completo")))
                .child(rows))
    }
}
