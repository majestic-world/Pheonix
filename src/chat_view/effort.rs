use crate::theme::{ACCENT, FOCUS, MUTED, TEXT};
use gpui::{prelude::*, *};
use gpui_kit::component::menu::PopupMenuItem;

// Use semantics from the provider, never its menu order: automatic and custom modes have no rank.
fn scale(id: &str) -> Option<(usize, &'static str)> {
    match id.trim().to_lowercase().as_str() {
        "off" | "none" | "desativado" | "nenhum" => Some((0, "Sem raciocínio adicional")),
        "minimal" | "mínimo" => Some((1, "Análise mínima")),
        "low" | "baixo" => Some((2, "Análise breve e direta")),
        "medium" | "médio" => Some((3, "Equilíbrio entre rapidez e profundidade")),
        "high" | "alto" => Some((4, "Análise mais aprofundada")),
        "xhigh" | "muito alto" | "max" | "máximo" => Some((5, "Análise de maior profundidade")),
        _ => None,
    }
}

pub(super) fn option(id: &str, label: &str, active: bool) -> PopupMenuItem {
    let level = scale(id);
    let label = SharedString::from(label.to_owned());
    let name = label.clone();
    PopupMenuItem::element(move |_, _| {
        let indicator = div().w(px(29.)).flex_none().flex().gap(px(2.)).items_end();
        let indicator = if let Some((rank, _)) = level {
            indicator.children((0..5).map(|i| {
                div()
                    .w(px(4.))
                    .h(px(5. + 2.5 * i as f32))
                    .rounded(px(1.5))
                    .bg(rgb(if i < rank {
                        if active { ACCENT } else { MUTED }
                    } else {
                        FOCUS
                    }))
            }))
        } else {
            indicator.child(
                svg()
                    .path("icons/brain.svg")
                    .size(px(16.))
                    .text_color(rgb(if active { ACCENT } else { MUTED })),
            )
        };
        div()
            .flex_1()
            .min_w_0()
            .h(px(45.))
            .flex()
            .items_center()
            .gap(px(10.))
            .child(indicator)
            .child(
                div()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(if active { ACCENT } else { TEXT }))
                            .child(name.clone()),
                    )
                    .when_some(level, |d, (_, description)| {
                        d.child(
                            div()
                                .text_size(px(11.))
                                .line_height(px(15.))
                                .text_color(rgb(MUTED))
                                .child(description),
                        )
                    }),
            )
    })
    .accessibility_label(label)
    .checked(active)
}
