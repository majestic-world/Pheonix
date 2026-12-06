//! The preferences page, shown in the center panel: PowerShell family, where new
//! worktrees go, CLI paths and (later) the theme.
use crate::{
    Phoenix, TOOLS, modal::confirm,
    shell::{self, Family},
    theme::*,
    workspace::action,
};
use gpui::{prelude::*, *};
use rfd::AsyncFileDialog;

const INSTALL_URL: &str =
    "https://learn.microsoft.com/powershell/scripting/install/installing-powershell-on-windows";
const WINGET: &str = "winget install --id Microsoft.PowerShell --source winget";
const WARNING: u32 = 0xeacb9e;

fn card(title: &'static str, description: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(14.))
        .p(px(20.))
        .rounded(px(12.))
        .border_1()
        .border_color(rgb(LINE))
        .bg(rgb(RAISED))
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
                        .text_color(rgb(MUTED))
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
        .border_color(rgb(if selected { ACCENT } else { LINE }))
        .bg(rgb(if selected { ACCENT_SOFT } else { PANEL }))
        .when(enabled, |d| d.cursor_pointer())
        .when(enabled && !selected, |d| d.hover(|d| d.bg(rgb(SELECTED))))
        .child(
            div()
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(rgb(if selected { ACCENT } else { FAINT }))
                .when(selected, |d| {
                    d.child(div().size(px(6.)).rounded_full().bg(rgb(ACCENT)))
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
                        .text_color(rgb(if enabled { TEXT } else { FAINT }))
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(FAINT))
                        .child(detail),
                ),
        )
}

impl Phoenix {
    pub fn open_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.settings = true;
        self.launcher_open = false;
        w.focus(&self.workspace_focus, cx);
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
        let supports_chat = crate::chat::Agent::for_command(command).is_some_and(|a| a.supports_full_chat());
        let apply = move |v: &mut Phoenix, w: &mut Window, cx: &mut Context<Phoenix>| {
            match v.prefs.set_full_access(command, enabled) {
                Ok(()) if open_chat => v.launch_mode(index, true, w, cx),
                Ok(()) => {}
                Err(error) => v.notice = format!("Não foi possível salvar as permissões de {name}: {error:#}"),
            }
            cx.notify();
        };
        if enabled {
            let next = if open_chat { "Uma nova conversa será aberta. A atual não muda. " } else { "" };
            let scope = if supports_chat { "no terminal e no chat" } else { "somente no terminal" };
            confirm(
                &format!("Ativar acesso completo para {name}?"),
                &format!("{next}Novas sessões de {name} em qualquer projeto, {scope}, poderão executar comandos e acessar arquivos e rede com as permissões da sua conta, sem pedir aprovação. Use apenas em projetos de confiança."),
                "Ativar acesso completo", true, w, cx, apply,
            );
        } else {
            apply(self, w, cx);
        }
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
                    .hover(|s| s.bg(rgb(SELECTED))).focus_visible(|s| s.bg(rgb(SELECTED)))
                    .on_click(cx.listener(move |v, _, w, cx| v.change_agent_access(index, !on, false, w, cx)))
                    .child(div().flex().items_center().gap(px(8.))
                        .child(div().text_size(px(13.)).child(name))
                        .when(terminal_only, |d| d.child(div().text_size(px(11.)).text_color(rgb(MUTED)).child("Somente no terminal"))))
                    .child(div().w(px(30.)).h(px(17.)).rounded_full().px(px(3.))
                        .flex().items_center().when(on, |s| s.justify_end())
                        .bg(rgb(if on { WARNING } else { SELECTED }))
                        .child(div().size(px(11.)).rounded_full().bg(rgb(if on { PANEL } else { MUTED })))),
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
                    .border_color(rgb(0x3a2f22))
                    .bg(rgb(0x2b241c))
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(
                                svg()
                                    .path("icons/triangle-alert.svg")
                                    .size(px(16.))
                                    .flex_none()
                                    .text_color(rgb(WARNING)),
                            )
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(rgb(WARNING))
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
                    .text_color(rgb(WARNING))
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
                .border_color(rgb(LINE))
                .bg(rgb(PANEL))
                .child(
                    svg()
                        .path("icons/folder.svg")
                        .size(px(15.))
                        .flex_none()
                        .text_color(rgb(MUTED)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .font_family("Consolas")
                        .text_size(px(13.))
                        .child(base.display().to_string()),
                )
                .when(!custom, |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(12.))
                            .text_color(rgb(FAINT))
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

    // TODO(themes): make themes selectable. Only the dark theme exists today; the other
    // cards show the planned choices.
    fn theme_card(&self) -> Div {
        let theme = |name: &'static str, colors: [u32; 4], current: bool| {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(10.))
                .rounded(px(10.))
                .border_1()
                .border_color(rgb(if current { ACCENT } else { LINE }))
                .bg(rgb(PANEL))
                .when(!current, |d| d.opacity(0.55))
                .child(
                    div()
                        .h(px(54.))
                        .rounded(px(6.))
                        .bg(rgb(colors[0]))
                        .flex()
                        .gap(px(4.))
                        .p(px(6.))
                        .child(div().w(px(18.)).h_full().rounded(px(3.)).bg(rgb(colors[1])))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(div().h(px(6.)).w(relative(0.7)).rounded(px(3.)).bg(rgb(colors[2])))
                                .child(div().h(px(6.)).w(relative(0.45)).rounded(px(3.)).bg(rgb(colors[3]))),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(13.))
                        .child(name)
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgb(if current { ACCENT } else { FAINT }))
                                .child(if current { "Em uso" } else { "Em breve" }),
                        ),
                )
        };
        card("Tema", "Aparência da janela, dos painéis e do terminal.").child(
            div()
                .flex()
                .gap(px(12.))
                .child(theme("Phoenix Escuro", [FRAME, PANEL, ACCENT, MUTED], true))
                .child(theme("Phoenix Claro", [0xf4f3f8, 0xffffff, 0x7b68c9, 0xa8a6b5], false))
                .child(theme("Alto contraste", [0x000000, 0x0d0d0d, 0xffd400, 0xffffff], false)),
        )
    }

    pub fn settings_page(&self, cx: &Context<Self>) -> Stateful<Div> {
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
                                    .text_color(rgb(MUTED))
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
                    .child(self.theme_card()),
            )
    }
}
