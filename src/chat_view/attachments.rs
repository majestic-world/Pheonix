use super::ChatView;
use crate::{
    browser::Capture,
    chat::{Kind, Prompt, PromptPart},
    chat_image::{self, ChatImage, MAX_PROMPT_IMAGE_BYTES},
};
use gpui::{prelude::*, App, ClipboardEntry, ClipboardItem, Context, Div, EntityInputHandler, Image, Role, Window, div, px};
use gpui_kit::component::input::{InlineToken, InlineTokenSpan, RopeExt};
use std::{rc::Rc, sync::Arc};

enum Slot {
    Preparing,
    Ready(ChatImage),
    Failed,
    Element(Capture),
}

#[derive(Default)]
pub(super) struct Attachments {
    // Retain removed resources until submission so native undo/redo can restore their tokens.
    // Only the editor's live token spans participate in previews and delivery.
    slots: Vec<Slot>,
    visible: Vec<usize>,
    generation: u64,
    expanded: Option<usize>,
}

fn token(id: usize) -> InlineToken {
    InlineToken::new(id.to_string(), format!("[Imagem #{id}]"))
}

fn attachment_id(span: &InlineTokenSpan) -> Option<usize> {
    span.token().id().parse().ok()
}

// Returning None delegates to the native editor, preserving its selection and paste undo.
fn clipboard_images(item: &ClipboardItem) -> Option<impl Iterator<Item = &Image>> {
    if item.entries.iter().any(|e| matches!(e, ClipboardEntry::String(s) if !s.text.is_empty())) {
        return None;
    }
    let mut images = item.entries.iter().filter_map(|entry| match entry {
        ClipboardEntry::Image(image) => Some(image),
        _ => None,
    }).peekable();
    images.peek()?;
    Some(images)
}

impl Attachments {
    pub(super) fn sync(&mut self, spans: &[InlineTokenSpan]) -> bool {
        let ids = spans.iter().filter_map(attachment_id);
        if ids.clone().eq(self.visible.iter().copied()) {
            return false;
        }
        self.visible.clear();
        self.visible.extend(ids);
        true
    }

    fn image(&self, id: usize) -> Result<Option<&ChatImage>, &'static str> {
        match &self.slots[id - 1] {
            Slot::Ready(image) => Ok(Some(image)),
            Slot::Element(_) => Ok(None),
            Slot::Preparing => Err("Preparando imagem…"),
            Slot::Failed => Err("Imagem inválida. Apague a referência e cole novamente."),
        }
    }

    pub(super) fn problem(&self, support: Option<bool>) -> Option<&'static str> {
        if self.visible.iter().any(|&id| !matches!(self.slots[id - 1], Slot::Element(_))) {
            match support {
                Some(false) => return Some("O agente não aceita imagens. Remova os anexos."),
                None => return Some("Aguarde a conexão para enviar imagens."),
                Some(true) => {}
            }
        }
        self.visible.iter().find_map(|&id| self.image(id).err())
    }

    pub(super) fn prompt(
        &self,
        text: &str,
        spans: &[InlineTokenSpan],
    ) -> Result<Prompt, &'static str> {
        let mut parts = Vec::with_capacity(self.visible.len() * 2 + 1);
        let mut start = 0;
        let mut remaining = MAX_PROMPT_IMAGE_BYTES;
        for span in spans {
            let Some(id) = attachment_id(span) else { continue };
            let range = span.range();
            if start < range.start {
                parts.push(PromptPart::Text(text[start..range.start].to_owned()));
            }
            match &self.slots[id-1] {
                Slot::Element(capture) => parts.push(PromptPart::PageContext(capture.text.clone())),
                _ => {
                    let image = self.image(id)?.expect("image slot");
                    remaining = remaining.checked_sub(image.bytes.len()).ok_or(
                        "As imagens da mensagem ultrapassam 5 MiB. Remova uma imagem e tente novamente.",
                    )?;
                    parts.push(PromptPart::Image { mime: image.mime, bytes: image.bytes.clone() });
                }
            }
            start = range.end;
        }
        if start < text.len() {
            parts.push(PromptPart::Text(text[start..].to_owned()));
        }
        Ok(Prompt(parts))
    }

    fn previews(&self) -> impl Iterator<Item = (usize, &Arc<Image>)> {
        self.visible
            .iter()
            .filter_map(|&id| Some((id, &self.image(id).ok()??.thumbnail)))
    }

    pub(super) fn take_previews(&mut self) -> Vec<(usize, Arc<Image>)> {
        let previews = self
            .previews()
            .map(|(id, image)| (id, image.clone()))
            .collect();
        self.reset();
        previews
    }

    pub(super) fn preparing(&self) -> bool {
        self.slots.iter().any(|slot| matches!(slot, Slot::Preparing))
    }

    pub(super) fn take_for_recovery(&mut self) -> Self {
        let draft = std::mem::take(self);
        self.generation = draft.generation + 1;
        draft
    }

    pub(super) fn reset(&mut self) {
        // set_value clears the editor's undo history, so even deleted tokens are unreachable.
        self.generation += 1;
        self.visible.clear();
        self.slots.clear();
        self.expanded = None;
    }

    fn decode_slot(&mut self, generation: u64, id: usize) -> Option<&mut Slot> {
        (self.generation == generation).then(|| &mut self.slots[id - 1])
    }
}

impl ChatView {
    pub(crate) fn attach_element(&mut self, capture: Capture, w: &mut Window, cx: &mut Context<Self>) -> anyhow::Result<()> {
        anyhow::ensure!(!self.draft_locked(), "O rascunho não está disponível para edição.");
        let id = self.attachments.slots.len() + 1;
        let reference = InlineToken::new(id.to_string(), format!("[{}]",capture.title));
        self.composer.update(cx, |s,cx| s.replace_with_token(reference,w,cx))?;
        self.attachments.slots.push(Slot::Element(capture));
        self.attachments.sync(self.composer.read(cx).tokens());
        self.focus(w,cx);
        cx.notify();
        Ok(())
    }

    pub(super) fn element_strip(&self, cx: &Context<Self>) -> Option<gpui::Stateful<Div>> {
        let mut elements = self.attachments.visible.iter().filter_map(|&id| match &self.attachments.slots[id-1] {
            Slot::Element(element) => Some((id,element)), _ => None,
        }).peekable();
        elements.peek()?;
        Some(div().id("selected-elements").flex().flex_col().max_h(px(160.)).overflow_y_scroll().children(elements.map(|(id,el)| {
            let expanded = self.attachments.expanded == Some(id);
            div().flex().flex_col().child(div().flex().items_center().gap_2()
                .child(div().id(("review-element",id)).role(Role::Button).tab_index(0).cursor_pointer()
                    .aria_label(format!("Seleção: {}",el.title)).aria_expanded(expanded).child(el.title.clone())
                    .on_click(cx.listener(move |v,_,_,cx| { v.attachments.expanded = (!expanded).then_some(id); cx.notify(); })))
                .when(!self.draft_locked(), |row| row.child(div().id(("remove-element",id)).role(Role::Button)
                    .aria_label(format!("Remover elemento #{id}")).tab_index(0).cursor_pointer().child("×")
                    .on_click(cx.listener(move |v,_,w,cx| { v.delete_attachment_token(id,w,cx); v.focus(w,cx); })))))
                .when(expanded, |d| d.child(div().id(("element-text",id)).role(Role::Group)
                    .aria_label("Contexto do elemento").child(div().id(("element-content",id)).role(Role::Paragraph)
                        .aria_label(el.text.clone()).child(el.text.clone()))))
        })))
    }

    pub(super) fn paste_clipboard(
        &mut self,
        item: &ClipboardItem,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.draft_locked() { return true; }
        let Some(images) = clipboard_images(item) else { return false; };
        let refusal = match self.image_support {
            None => Some("Aguarde a conexão com o agente antes de colar imagens."),
            Some(false) => Some("Este agente não aceita imagens."),
            Some(true) => None,
        };
        if let Some(reason) = refusal {
            self.timeline
                .text(Kind::Error, String::new(), reason, false);
            cx.notify();
            return true;
        }

        // Reserve each ordinal and edit the selection now, not after background decoding.
        let generation = self.attachments.generation;
        for image in images {
            let id = self.attachments.slots.len() + 1;
            if let Err(err) = self
                .composer
                .update(cx, |s, cx| s.replace_with_token(token(id), w, cx))
            {
                self.timeline.text(
                    Kind::Error,
                    String::new(),
                    &format!("Não foi possível inserir a imagem: {err}"),
                    false,
                );
                break;
            }
            self.attachments.slots.push(Slot::Preparing);
            // The toolkit lends the clipboard payload to the hook. Copy it once to move it off-thread.
            let image = image.clone();
            let task = cx
                .background_executor()
                .spawn(async move { ChatImage::prepare(image) });
            cx.spawn_in(w, async move |this, cx| {
                let result = task.await;
                let _ = this.update_in(cx, |v, w, cx| {
                    let Some(slot) = v.attachments.decode_slot(generation, id) else { return; };
                    match result {
                        Ok(image) => *slot = Slot::Ready(image),
                        Err(err) => {
                            *slot = Slot::Failed;
                            if v.delete_attachment_token(id, w, cx) {
                                v.timeline.text(
                                    Kind::Error,
                                    String::new(),
                                    &format!("Não foi possível preparar a imagem #{id}: {err}"),
                                    false,
                                );
                            }
                        }
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        self.attachments.sync(self.composer.read(cx).tokens());
        cx.notify();
        true
    }

    pub(super) fn attachment_strip(&self, cx: &Context<Self>) -> Option<Div> {
        let mut previews = self.attachments.previews().peekable();
        let removable = !self.draft_locked();
        previews.peek()?;
        let view = cx.weak_entity();
        Some(chat_image::strip(
            previews,
            removable.then(|| Rc::new(move |id, w: &mut Window, cx: &mut App| {
                let _ = view.update(cx, |v, cx| {
                    if v.draft_locked() { return; }
                    v.delete_attachment_token(id, w, cx);
                    v.focus(w, cx);
                });
            }) as _),
        ))
    }

    fn delete_attachment_token(
        &mut self,
        target: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.composer.update(cx, |s, cx| {
            let Some(span) = s.tokens().iter().find(|span| attachment_id(span) == Some(target)) else {
                return false;
            };
            let range = span.range();
            let selection = s.selected_range();
            let reversed = s.is_selection_reversed();
            let after = |pos: usize| pos - pos.saturating_sub(range.start).min(range.len());
            let utf16 = s.text().offset_to_offset_utf16(range.start)
                ..s.text().offset_to_offset_utf16(range.end);
            s.replace_text_in_range(Some(utf16), "", w, cx);
            s.set_selected_range_with_direction(
                after(selection.start)..after(selection.end),
                reversed,
                cx,
            );
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::ImageFormat;
    use gpui_kit::component::input::InputContent;

    fn ready(bytes: Arc<[u8]>) -> Slot {
        Slot::Ready(ChatImage {
            thumbnail: Arc::new(Image::from_bytes(ImageFormat::Png, Vec::new())),
            mime: "image/png",
            bytes,
        })
    }

    #[test]
    fn selections_and_images_follow_live_editor_spans() {
        let element = |s: &str| Slot::Element(Capture {title:s.into(),text:format!("snapshot {s}")});
        let mut draft = Attachments {slots:vec![element("first"),ready(Arc::from([7])),element("last")],..Default::default()};
        let content = InputContent::new("aCbIcA")
            .with_token(1..2,InlineToken::new("3","C")).unwrap()
            .with_token(3..4,InlineToken::new("2","I")).unwrap()
            .with_token(5..6,InlineToken::new("1","A")).unwrap();
        draft.sync(content.tokens());
        let Prompt(parts)=draft.prompt("aCbIcA",content.tokens()).unwrap();
        assert!(matches!(parts.as_slice(),[PromptPart::Text(a),PromptPart::PageContext(c),PromptPart::Text(b),PromptPart::Image{..},PromptPart::Text(d),PromptPart::PageContext(e)] if a=="a" && c=="snapshot last" && b=="b" && d=="c" && e=="snapshot first"));
        let only=InputContent::new("C").with_token(0..1,InlineToken::new("3","C")).unwrap();
        draft.sync(only.tokens());
        assert_eq!(draft.problem(Some(false)),None);
        assert!(matches!(draft.prompt("C",only.tokens()).unwrap().0.as_slice(),[PromptPart::PageContext(s)] if s=="snapshot last"));
    }

    #[test]
    fn mixed_clipboard_delegates_text_in_either_order() {
        let image = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]);
        let mut item = ClipboardItem::new_string(" \n".into());
        item.entries.push(ClipboardEntry::Image(image.clone()));
        assert!(clipboard_images(&item).is_none());
        item.entries.reverse();
        assert!(clipboard_images(&item).is_none());
        let mut item = ClipboardItem::new_string(String::new());
        item.entries.push(ClipboardEntry::Image(image.clone()));
        assert!(clipboard_images(&item).unwrap().eq([&image]));
    }

    #[test]
    fn deleted_token_can_be_restored_until_editor_history_resets() {
        let t = token(1);
        let content = InputContent::new(t.text().clone())
            .with_token(0..t.text().len(), t).unwrap();
        let mut draft = Attachments::default();
        let generation = draft.generation;
        draft.slots.push(Slot::Preparing);
        draft.sync(content.tokens());
        draft.sync(&[]);
        *draft.decode_slot(generation, 1).unwrap() = ready(Arc::from([42]));
        draft.sync(content.tokens());
        assert_eq!(draft.previews().count(), 1);
        draft.sync(&[]);
        draft.reset();
        assert!(draft.slots.is_empty());
        draft.slots.push(Slot::Preparing);
        assert!(draft.decode_slot(generation, 1).is_none());
        assert!(matches!(draft.decode_slot(draft.generation, 1), Some(Slot::Preparing)));
    }

    #[test]
    fn editor_order_drives_delivery_and_literal_marker_text_is_not_an_image() {
        let first: Arc<[u8]> = Arc::from([1]);
        let second: Arc<[u8]> = Arc::from([2]);
        let mut draft = Attachments {
            slots: vec![ready(first.clone()), ready(second.clone())],
            ..Default::default()
        };
        let text = "/skill:teste @arquivo 📎 [Imagem #1]: [Imagem #2] e [Imagem #1]!";
        let one = token(1);
        let two = token(2);
        let a = text.rfind(one.text().as_ref()).unwrap();
        let b = text.find(two.text().as_ref()).unwrap();
        let content = InputContent::new(text)
            .with_token(0..12, InlineToken::new("/skill:teste", "/skill:teste").with_label("teste"))
            .unwrap()
            .with_token(13..21, InlineToken::new("@arquivo", "@arquivo"))
            .unwrap()
            .with_token(a..a + one.text().len(), one)
            .unwrap()
            .with_token(b..b + two.text().len(), two)
            .unwrap();

        draft.sync(content.tokens());
        let Prompt(parts) = draft.prompt(text, content.tokens()).unwrap();
        assert!(matches!(parts.as_slice(),
            [PromptPart::Text(before), PromptPart::Image { bytes: b, .. }, PromptPart::Text(between),
             PromptPart::Image { bytes: a, .. }, PromptPart::Text(after)]
                if before == "/skill:teste @arquivo 📎 [Imagem #1]: " && Arc::ptr_eq(b, &second) && between == " e "
                    && Arc::ptr_eq(a, &first) && after == "!"
        ));
        assert!(draft.take_previews().iter().map(|(id, _)| *id).eq([2, 1]));
    }

    #[test]
    fn removing_a_pending_reference_unblocks_the_remaining_image_only_prompt() {
        let image: Arc<[u8]> = Arc::from([7]);
        let mut draft = Attachments {
            slots: vec![Slot::Preparing, ready(image.clone())],
            ..Default::default()
        };
        let a = token(1);
        let b = token(2);
        let len = a.text().len();
        let both = InputContent::new(format!("{}{}", a.text(), b.text()))
            .with_token(0..len, a)
            .unwrap()
            .with_token(len..len + b.text().len(), b.clone())
            .unwrap();
        draft.sync(both.tokens());
        assert!(draft.prompt(both.text(), both.tokens()).is_err());

        let remaining = InputContent::new(b.text().clone())
            .with_token(0..b.text().len(), b)
            .unwrap();
        draft.sync(remaining.tokens());
        assert_eq!(draft.problem(Some(true)), None);
        let Prompt(parts) = draft.prompt(remaining.text(), remaining.tokens()).unwrap();
        assert!(
            matches!(parts.as_slice(), [PromptPart::Image { bytes, .. }] if Arc::ptr_eq(bytes, &image))
        );
        assert!(draft.take_previews().iter().map(|(id, _)| *id).eq([2]));
    }

    #[test]
    fn payload_limit_counts_each_occurrence_not_unique_images() {
        let draft = Attachments {
            slots: vec![ready(vec![0; MAX_PROMPT_IMAGE_BYTES / 2].into())],
            ..Default::default()
        };
        let t = token(1);
        let n = t.text().len();
        let text = t.text().repeat(3);
        let mut content = InputContent::new(text);
        for i in 0..3 {
            content = content.with_token(i * n..(i + 1) * n, t.clone()).unwrap();
        }
        assert!(
            draft
                .prompt(&content.text()[..2 * n], &content.tokens()[..2])
                .is_ok()
        );
        assert!(draft.prompt(content.text(), content.tokens()).is_err());
    }
}
