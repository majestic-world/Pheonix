use super::{Body, Document, DocumentBody, svg};
use crate::{theme::palette, workspace::action};
use gpui::{prelude::*, *};
use gpui_kit::component::{input::Editor, text::TextView};
use std::{path::Path, sync::Arc, time::Duration};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PreviewKind {
    Markdown,
    Svg,
}

impl PreviewKind {
    pub(super) fn for_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?;
        if ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown") {
            Some(Self::Markdown)
        } else if ext.eq_ignore_ascii_case("svg") {
            Some(Self::Svg)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Layout {
    #[default]
    Split,
    Code,
    Preview,
}

#[derive(Default)]
pub(super) struct SvgPreview {
    revision: Option<u64>,
    task: Option<Task<()>>,
    result: Option<Result<Arc<RenderImage>, &'static str>>,
}

pub(super) fn picture(image: &Arc<RenderImage>, label: SharedString, fit: ObjectFit) -> AnyElement {
    div()
        .id("document-picture")
        .role(Role::Image)
        .aria_label(label)
        .size_full()
        .min_w_0()
        .min_h_0()
        .p_2()
        .child(
            img(image.clone())
                .size_full()
                .object_fit(fit),
        )
        .into_any_element()
}

impl Document {
    pub(super) fn release_images(&mut self, w: &mut Window, cx: &mut App) {
        if let Body::Read(DocumentBody::Image(image)) = &self.body {
            cx.drop_image(image.clone(), Some(w));
        }
        if let Some(Ok(image)) = std::mem::take(&mut self.svg_preview).result {
            cx.drop_image(image, Some(w));
        }
    }

    fn source(&self, cx: &App) -> Option<SharedString> {
        match &self.body {
            Body::Edit { state, .. } => Some(state.read(cx).value()),
            Body::Read(DocumentBody::Text { text, .. }) => Some(text.clone()),
            Body::Read(_) => None,
        }
    }

    fn svg_view(&mut self, w: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if matches!(
            self.body,
            Body::Read(DocumentBody::Text {
                truncated: true,
                ..
            })
        ) {
            return self.preview(&DocumentBody::Notice("A prévia SVG requer o arquivo completo; apenas os primeiros 16 KiB estão disponíveis."));
        }
        if self.svg_preview.revision != Some(self.revision) {
            self.svg_preview.revision = Some(self.revision);
            let revision = self.revision;
            self.svg_preview.task = Some(cx.spawn_in(w, async move |this, cx| {
                // Do not snapshot or rasterize intermediate keystrokes in a burst.
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                let Ok(Some(source)) = this.read_with(cx, |doc, cx| doc.source(cx)) else {
                    return;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { svg::render(&source) })
                    .await;
                let _ = this.update_in(cx, |doc, w, cx| {
                    if revision == doc.revision {
                        if let Some(Ok(old)) = doc.svg_preview.result.replace(result) {
                            cx.drop_image(old, Some(w));
                        }
                        cx.notify();
                    }
                });
            }));
        }
        match &self.svg_preview.result {
            Some(Ok(image)) => picture(image, "Prévia SVG".into(), ObjectFit::Contain),
            Some(Err(message)) => self.preview(&DocumentBody::Notice(message)),
            None => self.preview(&DocumentBody::Notice("Preparando prévia SVG…")),
        }
    }

    pub(super) fn mode_controls(&self, cx: &Context<Self>) -> Div {
        div().flex_none().flex().gap(px(2.)).children(
            [
                (Layout::Code, "view-code", "Código"),
                (Layout::Split, "view-split", "Dividido"),
                (Layout::Preview, "view-preview", "Prévia"),
            ]
            .map(|(mode, id, label)| {
                let selected = self.layout == mode;
                action(
                    id,
                    label,
                    cx.listener(move |doc, _, _, cx| {
                        doc.layout = mode;
                        cx.notify();
                    }),
                )
                .py(px(2.))
                .aria_selected(selected)
                .when(selected, |b| {
                    b.bg(rgb(palette().selected))
                        .border_color(rgb(palette().primary))
                })
            }),
        )
    }

    pub(super) fn content(
        &mut self,
        kind: Option<PreviewKind>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mode = if kind.is_some() {
            self.layout
        } else {
            Layout::Code
        };
        let mut row = div().flex().flex_1().min_h_0().min_w_0().overflow_hidden();
        if mode != Layout::Preview {
            let code = match &self.body {
                Body::Read(body) => self.preview(body),
                Body::Edit { state, .. } => Editor::new(state)
                    .bordered(false)
                    .text_size(px(14.))
                    .h_full()
                    .into_any_element(),
            };
            row = row.child(
                div()
                    .id("document-source")
                    .role(Role::Group)
                    .aria_label("Conteúdo do arquivo")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .child(code),
            );
        }
        if let Some(kind) = kind.filter(|_| mode != Layout::Code) {
            let preview = match kind {
                PreviewKind::Markdown => TextView::markdown(
                    ElementId::Name(format!("markdown:{}", self.path.display()).into()),
                    self.source(cx).expect("preview requires a text document"),
                )
                .scrollable(true)
                .selectable(true)
                .size_full()
                .px(px(28.))
                .py(px(20.))
                .text_size(px(14.))
                .into_any_element(),
                PreviewKind::Svg => self.svg_view(w, cx),
            };
            row = row.child(
                div()
                    .id("document-preview")
                    .role(Role::Group)
                    .aria_label("Prévia do documento")
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .when(mode == Layout::Split, |d| {
                        d.border_l_1().border_color(rgb(palette().line))
                    })
                    .child(preview),
            );
        }
        row.into_any_element()
    }
}
