use super::{
    ChatView,
    timeline::{Face, Inline, Message, Passage},
};
use crate::{chat::Kind, chrome::agent_logo, theme::*};
use gpui::{prelude::*, *};

fn glyph(path: &'static str, color: u32, size: f32) -> Svg {
    svg()
        .path(path)
        .size(px(size))
        .flex_none()
        .text_color(rgb(color))
}

fn chevron(expanded: bool) -> Svg {
    glyph(
        if expanded {
            "icons/chevron-down.svg"
        } else {
            "icons/chevron-right.svg"
        },
        palette().muted,
        12.,
    )
}

fn disclosure(
    row: Stateful<Div>,
    id: usize,
    expanded: bool,
    cx: &mut Context<ChatView>,
) -> Stateful<Div> {
    row.role(Role::Button)
        .aria_expanded(expanded)
        .tab_index(0)
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette().raised)).text_color(rgb(palette().text)))
        .focus_visible(|s| s.bg(rgb(palette().focus)).text_color(rgb(palette().text)))
        .on_click(cx.listener(move |view, _, _, cx| {
            view.timeline.toggle(id);
            cx.notify();
        }))
}

fn passage((index, passage): (usize, &Passage)) -> Stateful<Div> {
    let line = div()
        .id(("chat-passage", index))
        .role(Role::Label)
        .aria_label(passage.text.clone())
        .min_w_0()
        .w_full();
    match passage.face {
        Face::Prose => line.text_size(px(14.)).line_height(px(22.)),
        Face::Heading => line
            .pt(px(6.))
            .pb(px(2.))
            .text_size(px(15.))
            .line_height(px(23.))
            .font_weight(FontWeight::SEMIBOLD),
        Face::Code | Face::Language => line
            .px(px(12.))
            .border_l_2()
            .border_color(rgb(palette().focus))
            .bg(rgb(palette().raised))
            .when(passage.face == Face::Language, |d| {
                d.pt(px(4.)).text_color(rgb(palette().accent)).text_size(px(11.))
            })
            .when(passage.face == Face::Code, |d| {
                d.text_size(px(13.)).line_height(px(20.))
            }),
    }
    .child(if passage.spans.is_empty() {
        passage.text.clone().into_any_element()
    } else {
        StyledText::new(passage.text.clone())
            .with_highlights(passage.spans.iter().map(|(span, style)| {
                let highlight = match style {
                    Inline::Strong => HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                    Inline::Code => HighlightStyle {
                        color: Some(rgb(palette().accent).into()),
                        background_color: Some(rgb(palette().raised).into()),
                        ..Default::default()
                    },
                };
                (span.clone(), highlight)
            }))
            .into_any_element()
    })
}

fn work_summary(message: &mut Message, id: usize, cx: &mut Context<ChatView>) -> Div {
    let label = message.part(0);
    let row = div()
        .id(("chat-work", id))
        .role(Role::Group)
        .aria_label(label.clone())
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(5.))
        .py(px(4.))
        .rounded(px(5.))
        .text_color(rgb(palette().muted))
        .text_size(px(13.))
        .font_weight(FontWeight::MEDIUM)
        .when(message.has_activity, |d| {
            disclosure(d, id, message.expanded, cx).child(chevron(message.expanded))
        })
        .child(label);
    div().pt(px(12.)).flex().child(row)
}

fn tool_status(raw: &str) -> Option<(&'static str, u32)> {
    Some(match raw {
        "pending" => ("Pendente", palette().git_modified),
        "in_progress" => ("Em andamento", palette().accent),
        "completed" => ("Concluído", palette().git_added),
        "failed" => ("Falhou", palette().git_deleted),
        "cancelled" => ("Cancelado", palette().muted),
        _ => return None,
    })
}

fn tool_header(line: &str) -> (SharedString, Option<(&'static str, u32)>, &'static str) {
    let line = line.trim();
    let (title, status) = if let Some((title, raw)) = line.rsplit_once(" · ")
        && let Some(status) = tool_status(raw)
    {
        (title, Some(status))
    } else {
        (line, None)
    };
    let (title, kind) = title
        .strip_suffix(']')
        .and_then(|s| s.rsplit_once(" ["))
        .filter(|(_, kind)| {
            matches!(
                *kind,
                "read"
                    | "edit"
                    | "delete"
                    | "move"
                    | "search"
                    | "execute"
                    | "think"
                    | "fetch"
                    | "switch_mode"
                    | "other"
            )
        })
        .unwrap_or((title, ""));
    let file_icon = "icons/file-text.svg";
    let (title, icon) = if let Some((verb, target)) = title.split_once(':')
        && let Some(action) = match verb.trim() {
            "read" => Some("Ler"),
            "write" => Some("Escrever"),
            "edit" => Some("Editar"),
            "search" => Some("Buscar"),
            "delete" => Some("Excluir"),
            "move" => Some("Mover"),
            _ => None,
        }
        && !target.trim().is_empty()
    {
        (
            format!("{action} {}", target.trim()).into(),
            if kind == "read" {
                file_icon
            } else {
                "icons/wrench.svg"
            },
        )
    } else if kind == "read" {
        (title.into(), file_icon)
    } else {
        (title.into(), "icons/wrench.svg")
    };
    (title, status, icon)
}

fn activity(message: &mut Message, id: usize, part: usize, cx: &mut Context<ChatView>) -> Div {
    let tool = message.kind == Kind::Tool;
    let expanded = message.expanded;
    let mut detail = tool.then(|| message.part(part));
    let mut trail = div()
        .ml(px(11.))
        .border_l_1()
        .border_color(rgb(palette().line))
        .pl(px(10.))
        .min_w_0()
        .flex()
        .flex_col();
    if part == 0 {
        let (title, status, icon) = if let Some(body) = detail.take() {
            let (header, rest) = body.split_once('\n').unwrap_or((&body, ""));
            if expanded && !rest.is_empty() {
                detail = Some(rest.into());
            }
            tool_header(header)
        } else {
            let preview: SharedString = message.preview().into();
            (preview, None, "icons/brain.svg")
        };
        let label = if tool { "Ferramenta" } else { "Raciocínio" };
        let description = status.map_or_else(
            || title.clone(),
            |(status, _)| format!("{title}, {status}").into(),
        );
        let row = div()
            .id(("chat-fold", id))
            .aria_label(format!(
                "{} {label}: {description}",
                if expanded { "Recolher" } else { "Expandir" }
            ))
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(5.))
            .py(px(4.))
            .rounded(px(4.))
            .text_color(rgb(palette().muted));
        let primary = if (!tool && expanded) || title.is_empty() {
            label.into()
        } else {
            title
        };
        trail = trail.child(
            disclosure(row, id, expanded, cx)
                .child(glyph(icon, palette().muted, 13.))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .when(!expanded, |d| d.truncate())
                        .child(primary),
                )
                .when(!tool && message.is_live(), |d| {
                    d.child(
                        div()
                            .text_size(px(11.))
                            .text_color(rgb(palette().accent))
                            .child("Ao vivo"),
                    )
                })
                .when_some(status, |d, (label, color)| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(rgb(color))
                            .child(label),
                    )
                })
                .child(chevron(expanded)),
        );
    }
    if expanded {
        let body = div()
            .min_w_0()
            .ml(px(25.))
            .text_color(rgb(palette().muted))
            .when(message.last_part(part), |d| d.pb(px(4.)));
        if tool {
            if let Some(text) = detail.filter(|s| !s.is_empty()) {
                trail = trail.child(
                    body.text_size(px(12.))
                        .line_height(px(18.))
                        .child(text!(id = "chat-tool-detail", text)),
                );
            }
        } else {
            trail = trail.child(
                body.flex()
                    .flex_col()
                    .children(message.passages(part).iter().enumerate().map(passage)),
            );
        }
    }
    trail
}

fn patch(message: &mut Message, id: usize, part: usize, cx: &mut Context<ChatView>) -> Div {
    let mut panel = div()
        .ml(px(11.))
        .min_w_0()
        .border_l_2()
        .border_color(rgb(palette().line));
    if part == 0 {
        let path = message
            .code_path
            .clone()
            .unwrap_or_else(|| "Alteração de código".into());
        let expanded = message.expanded;
        let row = div()
            .id(("chat-code", id))
            .aria_label(format!(
                "{} alteração: {path}",
                if expanded { "Recolher" } else { "Expandir" }
            ))
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(7.))
            .px(px(8.))
            .py(px(5.))
            .text_size(px(12.))
            .text_color(rgb(palette().text))
            .bg(rgb(palette().raised));
        panel = panel.child(
            disclosure(row, id, expanded, cx)
                .child(glyph("icons/file-text.svg", palette().muted, 13.))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .child(path),
                )
                .when(message.is_live(), |d| {
                    d.child(
                        div()
                            .flex_none()
                            .text_size(px(11.))
                            .text_color(rgb(palette().accent))
                            .child("Ao vivo"),
                    )
                })
                .child(chevron(expanded)),
        );
    }
    let compact = !message.expanded;
    let continuation = message.code_continuation(part);
    let block = message.part(part);
    // A fast tool can start and finish in the same paint. Leave a few real
    // lines visible, not just a filename. Inspect only this bounded block.
    let start = if compact {
        block
            .lines()
            .position(|s| {
                (s.starts_with('+') || s.starts_with('-'))
                    && !s.starts_with("--- ")
                    && !s.starts_with("+++ ")
            })
            .unwrap_or(0)
    } else {
        0
    };
    let lines = block
        .lines()
        .enumerate()
        .skip(start)
        .take(if compact { 3 } else { usize::MAX })
        .map(|(i, line)| {
            let carried = if i == 0 { continuation } else { None };
            let sign = carried.or_else(|| line.chars().next());
            let (marker, color) = match sign {
                Some('+') => ("+", palette().git_added),
                Some('-') => ("−", palette().git_deleted),
                _ => ("", palette().muted),
            };
            let code = if carried.is_none() && matches!(sign, Some('+' | '-' | ' ')) {
                &line[1..]
            } else {
                line
            };
            div()
                .flex()
                .items_start()
                .min_w_0()
                .when(!marker.is_empty(), |d| d.bg(rgba((color << 8) | 14)))
                .child(
                    div()
                        .w(px(25.))
                        .flex_none()
                        .text_center()
                        .text_color(rgb(color))
                        .child(if carried.is_none() { marker } else { "" }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pr(px(6.))
                        .when(compact, |d| d.truncate())
                        .text_color(rgb(if line.starts_with("@@") && carried.is_none() {
                            palette().accent
                        } else {
                            palette().text
                        }))
                        .child(SharedString::from(code)),
                )
        });
    panel.child(
        div()
            .text_size(px(12.))
            .line_height(px(18.))
            .children(lines),
    )
}

fn copy_surface(
    surface: Div,
    label: &'static str,
    area: &'static str,
    id: usize,
    row: usize,
    top: f32,
    cx: &mut Context<ChatView>,
) -> Stateful<Div> {
    const GROUP: &str = "chat-copy-surface";
    surface
        .id(("chat-copy-area", row))
        .role(Role::Group)
        .aria_label(area)
        .relative()
        .group(GROUP)
        .pr(px(32.))
        .child(
            div()
                .id(("chat-copy", row))
                .role(Role::Button)
                .aria_label(label)
                .absolute()
                .right(px(4.))
                .top(px(top))
                .size(px(24.))
                .rounded(px(5.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .invisible()
                .group_hover(GROUP, |s| s.visible())
                .hover(|s| s.bg(rgb(palette().line)))
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    if let Some(text) = view.timeline.copy_message(id) {
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    }
                }))
                .child(glyph("icons/copy.svg", palette().muted, 14.)),
        )
}

impl ChatView {
    pub(super) fn row(&mut self, row: usize, scale: f32, cx: &mut Context<Self>) -> AnyElement {
        let (id, part, message) = self.timeline.row(row);
        let first = part == 0;
        let last = message.last_part(part);
        let col = div().min_w_0().w_full().max_w(px(780.));
        let content = match message.kind {
            Kind::User => {
                // Short prompts size to their words. Multi-part bubbles keep one trailing edge
                // and one width, even if a subsequent virtual fragment contains just one word.
                let bubble =
                    div()
                        .min_w_0()
                        .max_w(relative(0.82))
                        .when(!first || !last, |d| d.w(relative(0.82)))
                        .px(px(14.))
                        .bg(rgb(palette().accent_soft))
                        .when(first, |d| {
                            d.pt(px(9.)).rounded_tl(px(14.)).rounded_tr(px(14.))
                        })
                        .when(last, |d| {
                            d.pb(px(9.)).rounded_bl(px(14.)).rounded_br(px(4.))
                        })
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .when(first && !message.images.is_empty(), |bubble| {
                            bubble.flex().flex_col().min_w(px(110.)).child(
                                crate::chat_image::strip(
                                    message.images.iter().map(|(id, image)| (*id, image)),
                                    None,
                                ),
                            )
                        })
                        .child(message.part(part));
                col.flex()
                    .items_center()
                    .justify_end()
                    .when(first, |d| d.pt(px(16.)))
                    .child(copy_surface(
                        bubble,
                        "Copiar prompt",
                        "Sua mensagem",
                        id,
                        row,
                        4.,
                        cx,
                    ))
                    .into_any_element()
            }
            Kind::Assistant => {
                let answer = col.flex().flex_col().when(first, |d| {
                    d.pt(px(16.)).child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.))
                            .pb(px(4.))
                            .child(agent_logo(self.tool, 16., scale))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.tool),
                            ),
                    )
                });
                let answer =
                    answer.children(message.passages(part).iter().enumerate().map(passage));
                if message.can_copy() {
                    copy_surface(
                        answer,
                        "Copiar resposta final",
                        "Resposta final",
                        id,
                        row,
                        if first { 14. } else { 0. },
                        cx,
                    )
                    .into_any_element()
                } else {
                    answer
                        .id(("chat-reply", row))
                        .role(Role::Group)
                        .aria_label("Mensagem do agente")
                        .into_any_element()
                }
            }
            Kind::Work => col.child(work_summary(message, id, cx)).into_any_element(),
            Kind::Code => col.child(patch(message, id, part, cx)).into_any_element(),
            Kind::Thought | Kind::Tool => col
                .child(activity(message, id, part, cx))
                .into_any_element(),
            Kind::Usage => col
                .id(("chat-usage", row))
                .role(Role::Group)
                .aria_label("Uso de tokens")
                .pt(px(6.))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(rgb(palette().muted))
                .text_size(px(11.))
                .line_height(px(16.))
                .child(glyph("icons/activity.svg", palette().muted, 12.))
                .child(div().min_w_0().child(message.part(part)))
                .into_any_element(),
            Kind::Info | Kind::Error => {
                let error = message.kind == Kind::Error;
                let text = message.part(part);
                col.id(("chat-notice", row))
                    .role(Role::Group)
                    .aria_label(text.clone())
                    .flex()
                    .items_start()
                    .gap(px(7.))
                    .when(first, |d| {
                        let icon = if error {
                            "icons/triangle-alert.svg"
                        } else {
                            "icons/info.svg"
                        };
                        d.pt(px(11.)).child(div().pt(px(3.)).child(glyph(
                            icon,
                            if error { palette().git_deleted } else { palette().muted },
                            13.,
                        )))
                    })
                    .when(!first, |d| d.pl(px(20.)))
                    .child(
                        div()
                            .min_w_0()
                            .text_size(px(12.))
                            .line_height(px(19.))
                            .text_color(rgb(if error { palette().git_deleted } else { palette().muted }))
                            .child(text),
                    )
                    .into_any_element()
            }
        };
        div()
            .id(("chat-row", row))
            .w_full()
            .px(px(16.))
            .flex()
            .justify_center()
            .child(content)
            .into_any_element()
    }
}
