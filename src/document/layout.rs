use super::{Body, Document, DocumentBody, EDIT_BYTES, svg};
use crate::{chrome::{tool_button, toolbar}, theme::palette};
use gpui::{prelude::*, *};
use gpui_kit::component::{Rope, input::Editor, text::TextView};
use std::{cell::OnceCell, path::Path, sync::Arc, time::Duration};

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

    fn snapshot(self, text: &Rope, cached: &OnceCell<SharedString>) -> Result<SharedString, &'static str> {
        let materialize = || SharedString::new(text.to_string());
        match self {
            Self::Markdown if text.len() > EDIT_BYTES =>
                Err("O rascunho excede 1 MiB para a prévia Markdown. O código continua disponível."),
            Self::Svg if text.len() > svg::MAX_SOURCE_BYTES =>
                Err("O rascunho excede 2 MiB para a prévia SVG. O código continua disponível."),
            Self::Markdown => Ok(cached.get_or_init(materialize).clone()),
            // SVG rasterizes once per revision; it need not retain a second copy of the rope.
            Self::Svg => Ok(cached.get().cloned().unwrap_or_else(materialize)),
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

    fn source(&self, kind: PreviewKind, cx: &App) -> Result<SharedString, &'static str> {
        match &self.body {
            Body::Edit { state, preview_text, .. } => kind.snapshot(state.read(cx).text(), preview_text),
            Body::Read(DocumentBody::Text { text, .. }) => Ok(text.clone()),
            Body::Read(_) => unreachable!("only a text document can request a preview"),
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
                let Ok(Some(source)) = this.read_with(cx, |doc, cx| {
                    (doc.revision == revision).then(|| doc.source(PreviewKind::Svg, cx))
                }) else {
                    return;
                };
                let result = match source {
                    Ok(source) => cx.background_executor().spawn(async move { svg::render(&source) }).await,
                    Err(message) => Err(message),
                };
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
        toolbar().children(
            [
                (Layout::Code, "view-code", "Código", "icons/code.svg"),
                (Layout::Split, "view-split", "Dividido", "icons/columns-2.svg"),
                (Layout::Preview, "view-preview", "Prévia", "icons/eye.svg"),
            ]
            .map(|(mode, id, label, icon)| {
                tool_button(id, label, icon, self.layout == mode)
                    .aria_selected(self.layout == mode)
                    .on_click(cx.listener(move |doc, _, window, cx| {
                        if mode == Layout::Preview {
                            window.focus(&doc.focus, cx);
                        } else if doc.layout == Layout::Preview && let Body::Edit { state, .. } = &doc.body {
                            window.focus(&state.focus_handle(cx), cx);
                        }
                        doc.layout = mode;
                        cx.notify();
                    }))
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
                PreviewKind::Markdown => match self.source(kind, cx) {
                    Ok(text) => TextView::markdown(ElementId::View(cx.entity_id()), text)
                        .scrollable(true)
                        .selectable(true)
                        .size_full()
                        .px(px(28.))
                        .py(px(20.))
                        .text_size(px(14.))
                        .into_any_element(),
                    Err(message) => self.preview(&DocumentBody::Notice(message)),
                },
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

#[cfg(test)]
mod tests {
    use super::{EDIT_BYTES, OnceCell, PreviewKind, Rope};

    #[test]
    fn markdown_redraws_share_the_source_and_limit_drafts_by_utf8_bytes() {
        let cached = OnceCell::new();
        let source = Rope::from_str("# First heading and enough text to require an allocation");
        let first = PreviewKind::Markdown.snapshot(&source, &cached).unwrap();
        let next = PreviewKind::Markdown.snapshot(&source, &cached).unwrap();
        assert_eq!(first.as_ptr(), next.as_ptr());

        let large = Rope::from_str(&"é".repeat(EDIT_BYTES / 2 + 1));
        let cached = OnceCell::new();
        assert!(PreviewKind::Markdown.snapshot(&large, &cached).is_err());
        assert!(cached.get().is_none(), "reject before materializing the rope");
    }
}
