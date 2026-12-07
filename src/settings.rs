//! Application preferences displayed in the center panel.
pub(crate) mod fonts;

use crate::{
    Phoenix, TOOLS,
    shell::{self, Family},
    theme::*,
    workspace::action,
};
use gpui::{prelude::*, *};
use rfd::AsyncFileDialog;

const INSTALL_URL: &str =
    "https://learn.microsoft.com/powershell/scripting/install/installing-powershell-on-windows";
const WINGET: &str = "winget install --id Microsoft.PowerShell --source winget";

fn card(title: &'static str, description: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .p(px(20.))
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(palette().line))
        .bg(rgb(palette().raised))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(13.))
                        .text_color(rgb(palette().muted))
                        .child(description),
                ),
        )
}

/// A radio-style option: a ring that fills with the accent when chosen.
fn choice(
    id: &'static str,
    title: &'static str,
    detail: String,
    selected: bool,
    enabled: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::RadioButton)
        .aria_label(title)
        .aria_description(detail.clone())
        .aria_selected(selected)
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .py(px(12.))
        .rounded(px(10.))
        .border_1()
        .border_color(rgb(if selected { palette().accent } else { palette().line }))
        .bg(rgb(if selected { palette().accent_soft } else { palette().panel }))
        .when(enabled, |d| d.cursor_pointer())
        .when(enabled && !selected, |d| d.hover(|d| d.bg(rgb(palette().selected))))
        .child(
            div()
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(rgb(if selected { palette().accent } else { palette().faint }))
                .when(selected, |d| {
                    d.child(div().size(px(6.)).rounded_full().bg(rgb(palette().accent)))
                }),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(14.))
                        .text_color(rgb(if enabled { palette().text } else { palette().faint }))
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(palette().faint))
                        .child(detail),
                ),
        )
}

impl Phoenix {
    pub fn open_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.settings = true;
        self.launcher_open = false;
        w.focus(&self.workspace_focus, cx);
        self.prepare_font_picker(w, cx);
        self.shells = None;
        let task = cx.background_spawn(async { shell::survey() });
        cx.spawn(async move |this, cx| {
            let found = task.await;
            let _ = this.update(cx, |v, cx| {
                v.shells = Some(found);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn agent_mode_card(&self, cx: &Context<Self>) -> Div {
        let mut modes = card("Interface dos agentes", "Escolha como abrir novas sessões. As abas abertas não mudam e o PowerShell continua como terminal.");
        for (id, title, detail, chat) in [
            ("mode-terminal", "Terminal", "Interface original da CLI (padrão).", false),
            ("mode-chat", "Chat", "Conversa com controles do agente, raciocínio e ferramentas.", true),
        ] {
            modes = modes.child(choice(id, title, detail.into(), self.prefs.agent_chat == chat, true)
                .tab_index(0)
                .on_click(cx.listener(move |v, _, _, cx| {
                    if v.prefs.agent_chat != chat {
                        v.prefs.agent_chat = chat;
                        v.persist();
                        cx.notify();
                    }
                })));
        }
        modes
    }

    pub(crate) fn change_agent_access(
        &mut self, index: usize, enabled: bool, open_chat: bool, w: &mut Window, cx: &mut Context<Self>,
    ) {
        let (name, command) = TOOLS[index];
        match self.prefs.set_full_access(command, enabled) {
            Ok(()) if open_chat => self.launch_mode(index, true, w, cx),
            Ok(()) => {}
            Err(error) => self.notice = format!("Não foi possível salvar as permissões de {name}: {error:#}"),
        }
        cx.notify();
    }

    fn agent_access_card(&self, cx: &Context<Self>) -> Div {
        let mut rows = div().flex().flex_col();
        for (index, &(name, command)) in TOOLS.iter().enumerate().skip(1) {
            let on = self.prefs.full_access_agents.contains(command);
            let terminal_only = crate::chat::Agent::for_command(command).is_none_or(|a| !a.supports_full_chat());
            rows = rows.child(
                div().id(("agent-access", index)).role(Role::Switch)
                    .aria_label(format!("Acesso completo: {name}"))
                    .aria_toggled(if on { Toggled::True } else { Toggled::False })
                    .tab_index(0).flex().items_center().justify_between()
                    .px(px(10.)).py(px(7.)).rounded(px(6.)).cursor_pointer()
                    .hover(|s| s.bg(rgb(palette().selected))).focus_visible(|s| s.bg(rgb(palette().selected)))
                    .on_click(cx.listener(move |v, _, w, cx| v.change_agent_access(index, !on, false, w, cx)))
                    .child(div().flex().items_center().gap(px(8.))
                        .child(div().text_size(px(13.)).child(name))
                        .when(terminal_only, |d| d.child(div().text_size(px(11.)).text_color(rgb(palette().muted)).child("Somente no terminal"))))
                    .child(div().w(px(30.)).h(px(17.)).rounded_full().px(px(3.))
                        .flex().items_center().when(on, |s| s.justify_end())
                        .bg(rgb(if on { palette().warning } else { palette().selected }))
                        .child(div().size(px(11.)).rounded_full().bg(rgb(if on { palette().panel } else { palette().muted })))),
            );
        }
        card("Acesso completo", "Desligado: o agente segue suas próprias regras de aprovação. A escolha vale para novas sessões em todos os projetos. No chat, depende do suporte nativo do agente.").child(rows)
    }

    fn powershell_card(&self, cx: &Context<Self>) -> Div {
        let scanning = self.shells.is_none();
        let found = |family: Family| {
            self.shells
                .as_ref()
                .and_then(|all| all.iter().find(|s| s.family == family))
        };
        let effective = self
            .shells
            .as_ref()
            .and_then(|all| {
                let chosen = self.prefs.powershell.filter(|f| found(*f).is_some());
                chosen.or_else(|| all.first().map(|s| s.family))
            });
        let mut card = card(
            "PowerShell",
            "Versão usada pelas abas de PowerShell. A escolha vale para a família: atualizações como 7.5 → 7.6 continuam funcionando sem mudar nada aqui.",
        );
        for (id, family) in [("shell-7", Family::Core), ("shell-5", Family::Windows)] {
            let installed = found(family);
            let detail = match installed {
                _ if scanning => "Procurando…".to_owned(),
                Some(s) if s.version.is_empty() => s.path.display().to_string(),
                Some(s) => format!("{} · {}", s.version, s.path.display()),
                None => "Não instalado".to_owned(),
            };
            let enabled = installed.is_some();
            card = card.child(
                choice(id, family.title(), detail, effective == Some(family), enabled).when(
                    enabled,
                    |d| {
                        d.on_click(cx.listener(move |v, _, _, cx| {
                            v.prefs.powershell = Some(family);
                            v.persist();
                            cx.notify();
                        }))
                    },
                ),
            );
        }
        if !scanning && found(Family::Core).is_none() {
            card = card.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .p(px(14.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(palette().warning_border))
                    .bg(rgb(palette().warning_fill))
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(
                                svg()
                                    .path("icons/triangle-alert.svg")
                                    .size(px(16.))
                                    .flex_none()
                                    .text_color(rgb(palette().warning)),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(rgb(palette().warning))
                                    .child("O PowerShell 7 não está instalado. Ele inicia mais rápido, tem cores, autocompletar e edição de linha melhores e é o que os agentes esperam. Instale para extrair o melhor do terminal."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(action(
                                "install-pwsh",
                                "Baixar PowerShell 7",
                                cx.listener(|_, _, _, cx| cx.open_url(INSTALL_URL)),
                            ))
                            .child(action(
                                "copy-winget",
                                "Copiar comando winget",
                                cx.listener(|v, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(WINGET.into()));
                                    v.notice = format!("Copiado: {WINGET}");
                                    cx.notify();
                                }),
                            )),
                    ),
            );
        }
        if self.prefs.programs[0].is_some() {
            card = card.child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(palette().warning))
                    .child("Um executável próprio está definido em Caminhos CLI e tem prioridade sobre esta escolha."),
            );
        }
        card
    }

    fn worktree_card(&self, cx: &Context<Self>) -> Div {
        let base = self.prefs.worktree_base();
        let custom = self.prefs.worktree_root.is_some();
        card(
            "Worktrees",
            "Pasta onde novas worktrees são criadas, como <pasta>\\<projeto>\\<nome>. Cada worktree ainda pode ir para outro lugar na hora de criar.",
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(9.))
                .rounded(px(8.))
                .border_1()
                .border_color(rgb(palette().line))
                .bg(rgb(palette().panel))
                .child(
                    svg()
                        .path("icons/folder.svg")
                        .size(px(15.))
                        .flex_none()
                        .text_color(rgb(palette().muted)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .child(base.display().to_string()),
                )
                .when(!custom, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(rgb(palette().faint))
                            .child("padrão"),
                    )
                }),
        )
        .child(
            div()
                .flex()
                .gap(px(8.))
                .child(action(
                    "worktree-root",
                    "Escolher pasta…",
                    cx.listener(|_, _, w, cx| {
                        let picker = AsyncFileDialog::new()
                            .set_parent(w)
                            .set_title("Pasta das novas worktrees");
                        cx.spawn(async move |this, cx| {
                            if let Some(folder) = picker.pick_folder().await {
                                let _ = this.update(cx, |v, cx| {
                                    v.prefs.worktree_root = Some(folder.path().to_path_buf());
                                    v.persist();
                                    cx.notify();
                                });
                            }
                        })
                        .detach();
                    }),
                ))
                .when(custom, |d| {
                    d.child(action(
                        "worktree-root-reset",
                        "Restaurar padrão",
                        cx.listener(|v, _, _, cx| {
                            v.prefs.worktree_root = None;
                            v.persist();
                            cx.notify();
                        }),
                    ))
                }),
        )
    }

    fn theme_card(&self, cx: &Context<Self>) -> Div {
        let tiles = AppearanceTheme::ALL.into_iter().enumerate().map(|(index, theme)| {
            let selected = theme == self.prefs.theme;
            let [frame, panel, accent, muted] = theme.preview();
            let stroke = |width, color| div().w(relative(width)).h(px(3.)).rounded_full().bg(rgb(color));
            div()
                .id(("appearance-theme", index))
                .role(Role::RadioButton).aria_label(theme.name()).aria_selected(selected)
                .tab_index(0).cursor_pointer().flex().flex_col().flex_grow(1.)
                .flex_basis(relative(0.30)).min_w(px(126.))
                .p(px(6.)).gap(px(4.)).rounded(px(9.)).border_1()
                .bg(rgb(palette().panel)).border_color(rgb(if selected { palette().accent } else { palette().line }))
                .hover(|s| s.bg(rgb(palette().selected)))
                .focus_visible(|s| s.border_color(rgb(palette().accent)))
                .child(div().flex().h(px(46.)).gap(px(5.)).p(px(5.)).rounded(px(5.)).bg(rgb(frame))
                    .child(div().w(px(25.)).rounded(px(3.)).bg(rgb(panel)).p(px(4.))
                        .child(stroke(0.75, muted)))
                    .child(div().flex_1().flex().flex_col().justify_center().gap(px(4.))
                        .rounded(px(3.)).px(px(8.)).bg(rgb(panel))
                        .child(stroke(0.64, accent)).child(stroke(0.80, muted))
                        .child(stroke(0.43, muted))))
                .child(div().flex().items_center().justify_between()
                    .px(px(4.)).py(px(3.)).text_size(px(13.))
                    .child(theme.name())
                    .when(selected, |d| d.child(svg().path("icons/check.svg")
                        .size(px(14.)).flex_none().text_color(rgb(palette().accent)))))
                .on_click(cx.listener(move |view, _, _, cx| {
                    if view.prefs.theme != theme {
                        view.prefs.theme = theme;
                        theme.apply(cx);
                        view.persist();
                        cx.notify();
                    }
                }))
        });
        card("Tema", "Paleta da janela, dos painéis e do terminal.").child(
            div().flex().flex_wrap().gap(px(8.)).children(tiles),
        )
    }

    pub fn settings_page(&mut self, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("settings-page")
            .role(Role::Group)
            .aria_label("Preferências")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    .max_w(px(760.))
                    .mx_auto()
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .px(px(28.))
                    .py(px(28.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .pb(px(4.))
                            .child(
                                div()
                                    .text_size(px(24.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Preferências"),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(rgb(palette().muted))
                                    .child("Salvas automaticamente em %LOCALAPPDATA%\\Phoenix IDE\\projects.json."),
                            ),
                    )
                    .child(self.agent_mode_card(cx))
                    .child(self.agent_access_card(cx))
                    .child(self.powershell_card(cx))
                    .child(self.worktree_card(cx))
                    .child(
                        card(
                            "Caminhos CLI",
                            "Executável de cada ferramenta. Sem escolha, o Phoenix procura no PATH.",
                        )
                        .child(self.cli_paths(cx)),
                    )
                    .child(self.theme_card(cx))
                    .child(self.font_settings(cx)),
            )
    }
}
