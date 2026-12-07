use super::{
    ChangeAccess, ChatView, Question, effort,
    model_identity::ModelIdentity,
    model_palette::{self, ModelCatalog},
};
use crate::{
    chat::{Action, Agent, Kind, Setting},
    chrome::agent_logo,
    theme::palette,
    workspace::action,
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon, Side, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputState},
    list::{ListEvent, ListState},
    menu::{DropdownMenu, PopupMenuItem},
    popover::Popover,
    scroll::ScrollableElement,
};

use std::rc::Rc;

pub(super) struct ModelPicker {
    state: Entity<ListState<ModelCatalog>>,
    open: bool,
    confirmed_title: SharedString,
    _selection: Subscription,
}

/// Resolve selection names once per provider snapshot, not on every streamed frame.
#[derive(Default)]
pub(super) struct Options {
    items: Rc<[(Setting, SharedString)]>,
    model: Option<usize>,
    reasoning: Option<usize>,
    fast: Option<(usize, effort::Fast)>,
}

impl Options {
    pub(super) fn new(settings: Vec<Setting>) -> Self {
        let mut model = None;
        let mut reasoning = None;
        let mut fast = None;
        let items = settings
            .into_iter()
            .enumerate()
            .map(|(index, s)| {
                let selected = s
                    .choices
                    .iter()
                    .find(|c| c.id == s.value)
                    .map(|c| c.label.as_str())
                    .filter(|label| !label.trim().is_empty())
                    .unwrap_or(&s.value);
                let named = |names: &[&str]| {
                    names.iter().any(|name| {
                        s.key.eq_ignore_ascii_case(name) || s.label.eq_ignore_ascii_case(name)
                    })
                };
                if named(&["model", "modelId", "model_id", "modelo"]) {
                    model = Some(index);
                } else if named(&[
                    "effort",
                    "effortLevel",
                    "thought_level",
                    "thought level",
                    "thinkingLevel",
                    "thinking_level",
                    "thinking level",
                    "reasoningLevel",
                    "reasoning_level",
                    "reasoningEffort",
                    "reasoning_effort",
                    "reasoning effort",
                ]) || (named(&["thinking", "reasoning", "raciocínio"])
                    && !s.choices.is_empty())
                {
                    reasoning = Some(index);
                } else if let Some(speed) = effort::Fast::from_setting(&s) {
                    fast = Some((index, speed));
                }
                let selected = if reasoning == Some(index) && !s.choices.is_empty() {
                    effort::level_label(&s.value, selected)
                } else {
                    selected
                };
                let label = SharedString::from(
                    if selected.is_empty() {
                        "Não definido"
                    } else {
                        selected
                    }
                    .to_owned(),
                );
                (s, label)
            })
            .collect();
        Self {
            items,
            model,
            reasoning,
            fast,
        }
    }

    pub(super) fn model_id(&self) -> Option<&str> {
        self.model.map(|i| self.items[i].0.value.as_str())
    }

    pub(super) fn levels(&self) -> Option<&(Setting, SharedString)> {
        self.reasoning
            .map(|i| &self.items[i])
            .filter(|(setting, _)| !setting.choices.is_empty())
    }

    pub(super) fn speed(&self) -> Option<(&Setting, effort::Fast)> {
        self.fast.map(|(i, speed)| (&self.items[i].0, speed))
    }

    pub(super) fn has_advanced(&self) -> bool {
        self.items.len() > usize::from(self.model.is_some())
            + usize::from(self.reasoning.is_some())
            + usize::from(self.fast.is_some())
    }
}

impl ChatView {
    pub(super) fn close_pickers(&mut self) {
        self.effort_picker.close();
        if let Some(picker) = &mut self.model_picker {
            picker.open = false;
        }
    }

    pub(super) fn configurable(&self) -> bool {
        self.live && self.ready && !self.busy && !self.draft_locked() && self.questions.is_empty()
    }

    pub(super) fn set(&mut self, key: &str, value: String, cx: &mut Context<Self>) {
        if !self.configurable() {
            return;
        }
        let Some((setting, _)) = self.options.items.iter().find(|(s, _)| s.key == key) else {
            return;
        };
        if !setting.choices.is_empty() && !setting.choices.iter().any(|c| c.id == value) {
            return;
        }
        // The adapter's next Options snapshot is authoritative, not the click.
        if self.dispatch(
            Action::Set {
                key: key.to_owned(),
                value,
            },
            cx,
        ) {
            self.editing = None;
            cx.notify();
        }
    }

    fn begin_edit(&mut self, key: &str, w: &mut Window, cx: &mut Context<Self>) {
        if !self.configurable() {
            return;
        }
        let Some((s, _)) = self
            .options
            .items
            .iter()
            .find(|(s, _)| s.key == key && s.choices.is_empty())
        else {
            return;
        };
        let input = cx.new(|cx| InputState::new(w, cx).default_value(s.value.clone()));
        input.update(cx, |s, cx| s.focus(w, cx));
        self.editing = Some((key.to_owned(), input));
        cx.notify();
    }

    pub(super) fn new_model_picker(
        &self,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<ModelPicker> {
        let i = self.options.model?;
        let (s, fallback_title) = &self.options.items[i];
        if s.choices.is_empty() {
            return None;
        }
        let confirmed = s.choices.iter().position(|c| c.id == s.value);
        let qualified = matches!(self.session.agent, Agent::Omp | Agent::OpenCode);
        let entries: Vec<_> = s
            .choices
            .iter()
            .map(|c| ModelIdentity::new(&c.id, &c.label, qualified))
            .collect();
        let confirmed_title = confirmed
            .map(|ix| entries[ix].title.clone())
            .unwrap_or_else(|| fallback_title.clone());
        let state = cx.new(|cx| {
            ListState::new(ModelCatalog::new(entries, confirmed), w, cx).searchable(true)
        });
        let snapshot = self.options.items.clone();
        let selection = cx.subscribe_in(&state, w, move |view, list, event, _, cx| {
            if !Rc::ptr_eq(&snapshot, &view.options.items) {
                return;
            }
            let Some(picker) = view.model_picker.as_mut().filter(|p| p.open) else {
                return;
            };
            let row = match event {
                ListEvent::Select(_) => return,
                ListEvent::Cancel => {
                    picker.open = false;
                    cx.notify();
                    return;
                }
                ListEvent::Confirm(ix) => ix.row,
            };
            let Some(index) = list.read(cx).delegate().source(row) else {
                return;
            };
            picker.open = false;
            cx.notify();
            let (s, _) = &snapshot[i];
            let Some(choice) = s.choices.get(index) else {
                return;
            };
            let (key, value) = (s.key.clone(), choice.id.clone());
            view.set(&key, value, cx);
        });
        Some(ModelPicker {
            state,
            open: false,
            confirmed_title,
            _selection: selection,
        })
    }

    pub(super) fn access_control(&self, cx: &Context<Self>) -> impl IntoElement {
        let supports_full = self.session.agent.supports_full_chat();
        let current = supports_full && self.session.full_access;
        let title = if current {
            "Acesso: completo"
        } else {
            "Acesso: padrão do agente"
        };
        let view = cx.weak_entity();
        Button::new("chat-access")
            .small()
            .ghost()
            .rounded(px(7.))
            .h(px(26.))
            .px(px(7.))
            .text_color(rgb(if current { palette().git_modified } else { palette().muted }))
            .icon(Icon::empty().path(if current { "icons/shield-alert.svg" } else { "icons/shield.svg" }))
            .label(if current { "Acesso completo" } else { "Acesso padrão" })
            .dropdown_caret(true)
            .accessibility_label(title)
            .tooltip(title)
            .dropdown_menu_with_anchor(Anchor::BottomLeft, move |menu, _, _| {
                let mut menu = menu.min_w(px(290.)).label("Permissões do agente").check_side(Side::Right).separator();
                for (full, label, glyph, description) in [
                    (false, "Padrão do agente", "icons/shield.svg", "Segue as regras de aprovação do agente."),
                    (true, "Acesso completo", "icons/shield-alert.svg", if supports_full {
                        "Pode agir sem pedir aprovação."
                    } else { "Disponível somente no terminal deste agente." }),
                ] {
                    let item = PopupMenuItem::element(move |_, _| {
                        div().flex().items_center().gap(px(10.)).py(px(5.))
                            .child(svg().path(glyph).size(px(16.)).flex_none()
                                .text_color(rgb(if full && supports_full { palette().git_modified } else { palette().muted })))
                            .child(div().flex().flex_col()
                                .child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(label))
                                .child(div().text_size(px(11.)).text_color(rgb(palette().muted)).child(description)))
                    }).accessibility_label(label).checked(full == current);
                    menu = menu.item(if full && !supports_full {
                        item.disabled(true)
                    } else if full != current {
                        let view = view.clone();
                        item.on_click(move |_, _, cx| {
                            let _ = view.update(cx, |_, cx| cx.emit(ChangeAccess(full)));
                        })
                    } else {
                        item
                    });
                }
                if !supports_full {
                    return menu;
                }
                menu.separator().label("Trocar salva a escolha e abre outro chat.")
            })
    }

    pub(super) fn advanced_toggle(&self, cx: &Context<Self>) -> impl IntoElement {
        let label = if self.options_open {
            "Fechar opções"
        } else {
            "Mais opções"
        };
        Button::new("chat-options")
            .small()
            .ghost()
            .icon(Icon::empty().path("icons/sliders-horizontal.svg"))
            .accessibility_label(label)
            .tooltip(label)
            .on_click(cx.listener(|v, _, _, cx| {
                v.options_open = !v.options_open;
                v.editing = None;
                cx.notify();
            }))
    }

    pub(super) fn profile_controls(&self, scale: f32, cx: &Context<Self>) -> Div {
        let opts = &self.options;
        let panel = opts.levels().is_some() || opts.fast.is_some();
        let freeform = opts.reasoning.filter(|_| opts.levels().is_none());
        let width = if panel || freeform.is_some() { 285. } else { 330. };
        div()
            .flex()
            .min_w_0()
            .max_w(relative(0.75))
            .items_center()
            .gap(px(2.))
            .child(
                div()
                    .flex_none()
                    .pr(px(3.))
                    .child(agent_logo(self.tool, 17., scale)),
            )
            .when_some(opts.model, |d, i| {
                d.child(self.setting_control(i, width, cx))
            })
            .when(opts.model.is_none(), |d| {
                d.child(div().truncate().text_size(px(13.)).child(self.tool))
            })
            .when(panel || freeform.is_some(), |d| {
                d.child(
                    div()
                        .w(px(1.))
                        .h(px(13.))
                        .mx(px(2.))
                        .flex_none()
                        .bg(rgb(palette().line)),
                )
            })
            .when_some(freeform, |d, i| d.child(self.setting_control(i, 115., cx)))
            .when(panel, |d| d.child(self.effort_control(cx)))
    }

    pub(super) fn model_title(&self) -> Option<&SharedString> {
        self.model_picker.as_ref().map(|p| &p.confirmed_title)
            .or_else(|| self.options.model.map(|i| &self.options.items[i].1))
    }

    fn setting_control(&self, index: usize, width: f32, cx: &Context<Self>) -> AnyElement {
        let (setting, label) = &self.options.items[index];
        let picker = self
            .model_picker
            .as_ref()
            .filter(|_| self.options.model == Some(index));
        let label = picker.map_or(label, |p| &p.confirmed_title);
        let enabled = self.configurable();
        if !enabled {
            div()
                .min_w_0()
                .max_w(px(width))
                .truncate()
                .text_color(rgb(palette().muted))
                .text_size(px(13.))
                .child(label.clone())
                .into_any_element()
        } else if let Some(picker) = picker {
            let list = picker.state.clone();
            let view = cx.weak_entity();
            Popover::new(("chat-model-palette", list.entity_id()))
                .anchor(Anchor::BottomRight)
                .offset(px(9.))
                .appearance(false)
                .open(picker.open)
                .track_focus(&list.focus_handle(cx))
                .on_open_change(move |open, w, cx| {
                    let _ = view.update(cx, |v, cx| {
                        let Some(picker) = &mut v.model_picker else {
                            return;
                        };
                        picker.open = *open;
                        if *open {
                            picker
                                .state
                                .update(cx, |list, cx| ModelCatalog::reset(list, w, cx));
                        }
                        cx.notify();
                    });
                })
                .trigger(
                    Button::new("chat-model-trigger")
                        .small()
                        .ghost()
                        .min_w_0()
                        .max_w(px(width))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(palette().selected))
                        .label(label.clone())
                        .dropdown_caret(true)
                        .accessibility_label(format!("{}: {label}", setting.label)),
                )
                .content(move |_, w, cx| model_palette::panel(&list, w, cx))
                .into_any_element()
        } else if let Some((_, input)) =
            self.editing.as_ref().filter(|(key, _)| *key == setting.key)
        {
            let key = setting.key.clone();
            let input = input.clone();
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(Input::new(&input).small().aria_label(setting.label.clone())),
                )
                .child(action(
                    "chat-save-option",
                    "Aplicar",
                    cx.listener(move |v, _, _, cx| {
                        let text = input.read(cx).value().to_string();
                        v.set(&key, text, cx);
                    }),
                ))
                .into_any_element()
        } else if setting.choices.is_empty() {
            let key = setting.key.clone();
            action(
                format!("chat-edit-{index}"),
                label.clone(),
                cx.listener(move |v, _, w, cx| v.begin_edit(&key, w, cx)),
            )
            .aria_label(format!("Alterar {}", setting.label))
            .into_any_element()
        } else {
            let options = self.options.items.clone();
            let view = cx.weak_entity();
            Button::new(("chat-setting", index))
                .small()
                .ghost()
                .min_w_0()
                .max_w(px(width))
                .label(label.clone())
                .dropdown_caret(true)
                .accessibility_label(format!("{}: {label}", setting.label))
                .dropdown_menu_with_anchor(Anchor::BottomRight, move |menu, _, _| {
                    let (s, _) = &options[index];
                    let mut menu = menu
                        .label(s.label.clone())
                        .min_w(px(180.))
                        .max_h(px(310.))
                        .scrollable(true);
                    for c in &s.choices {
                        let (view, key, value) = (view.clone(), s.key.clone(), c.id.clone());
                        let label = if c.label.trim().is_empty() {
                            &c.id
                        } else {
                            &c.label
                        };
                        let entry = PopupMenuItem::new(label.clone()).checked(c.id == s.value);
                        menu = menu.item(entry.on_click(move |_, _, cx| {
                            let _ = view.update(cx, |v, cx| v.set(&key, value.clone(), cx));
                        }));
                    }
                    menu
                })
                .into_any_element()
        }
    }

    pub(super) fn settings(&self, cx: &Context<Self>) -> Div {
        let heading = if self.options.items.is_empty() {
            "Este agente não informou opções de configuração."
        } else if !self.options.has_advanced() {
            "Os controles disponíveis estão na barra de mensagem."
        } else {
            "Configurações da sessão"
        };
        let mut fields = div().flex().flex_col().gap(px(5.)).w_full().max_w(px(830.))
            .child(div().text_size(px(12.)).font_weight(FontWeight::MEDIUM).child(heading));
        for (index, (setting, _)) in self.options.items.iter().enumerate() {
            if self.options.model == Some(index) || self.options.reasoning == Some(index)
                || self.options.fast.is_some_and(|(i, _)| i == index)
            {
                continue;
            }
            let control = self.setting_control(index, 260., cx);
            fields = fields.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(12.))
                            .text_color(rgb(palette().muted))
                            .child(setting.label.clone()),
                    )
                    .child(control),
            );
        }
        div()
            .w_full()
            .flex_none()
            .border_b_1()
            .border_color(rgb(palette().line))
            .child(
                div()
                    .id("chat-setting-fields")
                    .max_h(px(176.))
                    .overflow_y_scrollbar()
                    .px(px(16.))
                    .py(px(6.))
                    .flex()
                    .justify_center()
                    .child(fields),
            )
    }

    // Only this explicit gesture sends an answer. A withdrawn, changed or already answered
    // question must not transfer an old click (or a draft answer) to the next question.
    fn answer(&mut self, serial: u64, choice: Option<usize>, cx: &mut Context<Self>) {
        let Some(q) = self.questions.front().filter(|q| q.serial == serial) else {
            return;
        };
        let (id, choice, shown) = match choice {
            Some(i) => {
                let Some(c) = q.choices.get(i) else { return };
                (q.id.clone(), c.id.clone(), c.label.clone())
            }
            None => {
                let Some(input) = &q.input else { return };
                let text = input.read(cx).value();
                if text.trim().is_empty() {
                    return;
                }
                (q.id.clone(), text.to_string(), text.to_string())
            }
        };
        if self.dispatch(Action::Reply { id, choice }, cx) {
            let q = self.questions.pop_front().unwrap();
            self.timeline.text(
                Kind::Info,
                String::new(),
                &format!("{}\nResposta: {shown}", q.text.full()),
                false,
            );
            cx.notify();
        }
    }

    pub(super) fn question(&self, cx: &Context<Self>) -> Option<Div> {
        let Question {
            serial,
            text,
            choices,
            input,
            ..
        } = self.questions.front()?;
        let serial = *serial;
        let mut actions = div().flex().items_center().flex_wrap().gap(px(7.));
        if let Some(input) = input {
            actions = actions
                .child(
                    div().flex_1().min_w(px(80.)).child(
                        Input::new(input)
                            .small()
                            .aria_label("Resposta à solicitação"),
                    ),
                )
                .child(action(
                    "chat-answer",
                    "Responder",
                    cx.listener(move |v, _, _, cx| v.answer(serial, None, cx)),
                ));
        } else {
            for (i, c) in choices.iter().enumerate() {
                // Equal weight: neither the first option nor a permissive answer is a default.
                actions = actions.child(
                    Button::new(("chat-answer-choice", i))
                        .small()
                        .label(c.label.clone())
                        .on_click(cx.listener(move |v, _, _, cx| v.answer(serial, Some(i), cx))),
                );
            }
        }
        let mut heading = div().flex().items_center().gap(px(10.)).child(
            div()
                .id(("chat-question-heading", serial as usize))
                .min_w_0()
                .max_h(px(60.))
                .flex_1()
                .overflow_y_scrollbar()
                .id(("chat-question-heading-scroll", serial as usize))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgb(palette().text))
                .child(text.summary.clone()),
        );
        if self.questions.len() > 1 {
            heading = heading.child(
                div()
                    .text_size(px(11.))
                    .text_color(rgb(palette().muted))
                    .child(format!("1 de {}", self.questions.len())),
            );
        }
        Some(
            div()
                .flex_none()
                .w_full()
                .border_t_1()
                .border_color(rgb(palette().line))
                .bg(rgb(palette().raised))
                .child(
                    div()
                        .id(("chat-question", serial as usize))
                        .role(Role::Group)
                        .aria_label("Solicitação do agente")
                        .min_w_0()
                        .flex()
                        .justify_center()
                        .px(px(16.))
                        .py(px(10.))
                        .child(
                            div()
                                .w_full()
                                .max_w(px(830.))
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .border_l_2()
                                .border_color(rgb(palette().git_modified))
                                .pl(px(12.))
                                .child(heading)
                                .when_some(text.details_view(), |panel, details| {
                                    panel.child(details)
                                })
                                .child(
                                    div()
                                        .id(("chat-question-actions", serial as usize))
                                        .w_full()
                                        .max_h(px(90.))
                                        .overflow_y_scrollbar()
                                        .id(("chat-question-actions-scroll", serial as usize))
                                        .child(actions),
                                ),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::Options;
    use crate::chat::{Choice, Setting};

    #[test]
    fn profile_shows_reported_names_without_guessing_a_reasoning_level_from_a_budget() {
        let setting = |key: &str, value: &str, choices| Setting {
            key: key.into(),
            label: key.into(),
            value: value.into(),
            choices,
        };
        let model = setting(
            "model",
            "m",
            vec![Choice {
                id: "m".into(),
                label: "Meu modelo".into(),
            }],
        );
        let profile = Options::new(vec![model, setting("thought_level", "alto", vec![])]);
        assert_eq!(
            profile.model.map(|i| profile.items[i].1.as_ref()),
            Some("Meu modelo")
        );
        assert_eq!(
            profile.reasoning.map(|i| profile.items[i].1.as_ref()),
            Some("alto")
        );

        let next = Options::new(vec![
            setting("model", "", vec![]),
            setting("thinking", "1024", vec![]),
        ]);
        assert_eq!(next.model, Some(0));
        assert!(next.reasoning.is_none());
    }
}
