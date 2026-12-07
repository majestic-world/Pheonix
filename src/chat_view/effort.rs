use super::ChatView;
use crate::{
    chat::{Choice, Setting},
    theme::palette,
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Disableable, Icon, Sizable,
    button::{Button, ButtonVariants},
    popover::Popover,
    tooltip::Tooltip,
};

fn named(value: &str, names: &[&str]) -> bool {
    names.iter().any(|name| value.trim().eq_ignore_ascii_case(name))
}

const AUTO: &[&str] = &["auto", "automatic", "automático"];
const DEFAULT: &[&str] = &["default", "padrão"];

pub(super) fn level_label<'a>(id: &'a str, label: &'a str) -> &'a str {
    let labels: &[(&[&str], &str)] = &[
        (AUTO, "Auto"), (DEFAULT, "Padrão"),
        (&["off", "disabled", "desativado"], "Desativado"),
        (&["none", "nenhum"], "Nenhum"), (&["minimal", "mínimo"], "Mínimo"),
        (&["low", "baixo"], "Baixo"), (&["medium", "médio"], "Médio"),
        (&["high", "alto"], "Alto"), (&["xhigh", "extra high", "muito alto"], "Muito alto"),
        (&["max", "maximum", "máximo"], "Máximo"),
    ];
    labels.iter().find(|(ids, _)| named(id, ids))
        .or_else(|| labels.iter().find(|(ids, _)| named(label, ids)))
        .map(|(_, title)| *title)
        .unwrap_or(if label.trim().is_empty() { id } else { label })
}

#[derive(Clone, Copy)]
pub(super) struct Fast {
    on: bool,
    other: usize,
}

impl Fast {
    pub(super) fn from_setting(s: &Setting) -> Option<Self> {
        if !named(&s.key, &["fastMode", "fast_mode", "fast"]) {
            return None;
        }
        // No guessed tier/default, and never hide an additional provider choice.
        let [first, second] = s.choices.as_slice() else { return None };
        let polarity = |c: &Choice| {
            if named(&c.id, &["on", "true", "1", "enabled", "fast"]) {
                Some(true)
            } else if named(&c.id, &["off", "false", "0", "disabled", "normal"]) {
                Some(false)
            } else {
                None
            }
        };
        let (a, b) = (polarity(first)?, polarity(second)?);
        if a == b {
            None
        } else if s.value == first.id {
            Some(Self { on: a, other: 1 })
        } else if s.value == second.id {
            Some(Self { on: b, other: 0 })
        } else {
            None
        }
    }
}

pub(super) struct Picker {
    focus: FocusHandle,
    open: bool,
    preview: Option<usize>,
    revision: u64,
}

impl Picker {
    pub(super) fn new(cx: &App) -> Self {
        Self { focus: cx.focus_handle(), open: false, preview: None, revision: 0 }
    }

    pub(super) fn close(&mut self) {
        self.open = false;
        self.preview = None;
    }

    pub(super) fn replace_options(&mut self, close: bool) {
        self.revision += 1;
        self.preview = None;
        self.open &= !close;
    }

    fn accepts(&self, revision: u64) -> bool {
        self.open && self.revision == revision
    }
}

#[derive(Clone, Copy)]
enum Pick { Level(usize), Speed }

impl ChatView {
    fn pick(&mut self, revision: u64, pick: Pick, cx: &mut Context<Self>) {
        if !self.effort_picker.accepts(revision) {
            return;
        }
        let selection = match pick {
            Pick::Level(i) => self.options.levels().map(|(s, _)| (s, i)),
            Pick::Speed => self.options.speed().map(|(s, fast)| (s, fast.other)),
        };
        let Some((s, i)) = selection else { return };
        let choice = &s.choices[i];
        if s.value != choice.id {
            let (key, id) = (s.key.clone(), choice.id.clone());
            self.set(&key, id, cx);
        }
    }

    pub(super) fn effort_control(&self, cx: &Context<Self>) -> AnyElement {
        let speed = self.options.speed().map(|(_, fast)| fast.on);
        let levels = self.options.levels();
        let label = match levels {
            Some((_, label)) => label.clone(),
            None => SharedString::from(if speed == Some(true) { "Fast ativado" } else { "Fast desativado" }),
        };
        if !self.configurable() {
            return div().truncate().text_size(px(13.)).text_color(rgb(palette().muted)).child(label).into_any_element();
        }
        let name = match levels {
            Some((s, _)) => format!("{}: {label}", s.label),
            None if speed == Some(true) => "Modo Fast: ativado".into(),
            None => "Modo Fast: desativado".into(),
        };
        let content = cx.processor(|v, (), w, cx| v.effort_panel(w, cx));
        Popover::new("chat-effort")
            .anchor(Anchor::BottomRight)
            .offset(px(9.))
            .appearance(false)
            .open(self.effort_picker.open)
            .track_focus(&self.effort_picker.focus)
            .on_open_change(cx.listener(|v, open, _, cx| {
                v.effort_picker.open = *open;
                v.effort_picker.preview = None;
                cx.notify();
            }))
            .trigger(Button::new("chat-effort-trigger")
                .small().ghost().min_w_0().max_w(px(145.)).rounded(px(8.))
                .border_1().border_color(rgb(palette().selected))
                .icon(Icon::empty().path(if speed == Some(true) || levels.is_none() {
                    "icons/zap.svg"
                } else { "icons/brain.svg" }))
                .label(label).dropdown_caret(true).accessibility_label(name))
            .content(move |_, w, cx| content((), w, cx))
            .into_any_element()
    }

    fn effort_panel(&self, w: &Window, cx: &Context<Self>) -> impl IntoElement + use<> {
        let revision = self.effort_picker.revision;
        let levels = self.options.levels();
        let speed = self.options.speed().map(|(_, fast)| fast.on);
        let selected = levels.and_then(|(s, _)| s.choices.iter().position(|c| c.id == s.value));
        let display = self.effort_picker.preview.or(selected);
        let title = match levels {
            Some((s, confirmed)) => self.effort_picker.preview.map_or_else(
                || confirmed.clone(),
                |i| level_label(&s.choices[i].id, &s.choices[i].label).to_owned().into(),
            ),
            None => SharedString::from(if speed == Some(true) { "Fast ativado" } else { "Fast desativado" }),
        };
        let reset = levels.and_then(|(s, _)| s.choices.iter().enumerate().find_map(|(i, c)| {
            if named(&c.id, DEFAULT) || named(&c.label, DEFAULT) {
                Some((i, "Restaurar padrão"))
            } else if named(&c.id, AUTO) || named(&c.label, AUTO) {
                Some((i, "Restaurar automático"))
            } else {
                None
            }
        }));
        let fast = if let Some(on) = speed {
            div().id("chat-fast-mode").role(Role::Button).aria_label("Modo Fast")
                .aria_toggled(if on { Toggled::True } else { Toggled::False })
                .tab_index(0).size(px(30.)).flex().items_center().justify_center()
                .rounded(px(8.)).cursor_pointer().text_color(rgb(if on { palette().accent } else { palette().muted }))
                .when(on, |d| d.bg(rgb(palette().focus)))
                .hover(|d| d.bg(rgb(palette().selected))).focus_visible(|d| d.bg(rgb(palette().focus)))
                .tooltip(move |w, cx| Tooltip::new(if on {
                    "Desativar modo Fast · A velocidade extra pode ter custo adicional."
                } else {
                    "Ativar modo Fast · A velocidade extra pode ter custo adicional."
                }).build(w, cx))
                .on_click(cx.listener(move |v, _, _, cx| v.pick(revision, Pick::Speed, cx)))
                .child(Icon::empty().path("icons/zap.svg").size(px(16.))
                    .text_color(rgb(if on { palette().accent } else { palette().muted }))).into_any_element()
        } else {
            div().size(px(30.)).into_any_element()
        };
        let width = px(298.).min(w.viewport_size().width - px(20.));
        div().id("chat-effort-panel").role(Role::Group).aria_label("Nível de pensamento e velocidade")
            .track_focus(&self.effort_picker.focus)
            .on_key_down(cx.listener(move |v, e: &KeyDownEvent, _, cx| {
                if e.keystroke.modifiers != Modifiers::default() { return; }
                let Some((s, _)) = v.options.levels() else { return };
                let current = s.choices.iter().position(|c| c.id == s.value);
                let last = s.choices.len() - 1;
                let i = match e.keystroke.key.as_str() {
                    "left" | "down" => current.map_or(last, |i| i.saturating_sub(1)),
                    "right" | "up" => current.map_or(0, |i| (i + 1).min(last)),
                    "home" => 0,
                    "end" => last,
                    _ => return,
                };
                cx.stop_propagation();
                v.pick(revision, Pick::Level(i), cx);
            }))
            .w(width).px(px(12.)).pt(px(13.)).pb(px(12.))
            .flex().flex_col().gap(px(9.)).bg(rgb(palette().raised)).text_color(rgb(palette().text))
            .border_1().border_color(rgb(palette().effort_border)).rounded(px(17.)).shadow_lg()
            .child(div().flex().items_start().w_full()
                .child(fast)
                .child(div().flex_1().min_w_0().flex().flex_col().items_center().justify_center()
                    .child(div().max_w_full().truncate().text_size(px(16.)).line_height(px(23.))
                        .font_weight(FontWeight::SEMIBOLD).child(title))
                    .when_some(self.model_title(), |d, model|
                        d.child(div().max_w_full().truncate().text_size(px(13.)).line_height(px(17.))
                            .text_color(rgb(palette().muted)).child(model.clone()))))
                .child(div().size(px(30.)).when_some(reset, |d, (i, name)| {
                    d.child(Button::new("chat-effort-reset").ghost().small().size(px(30.))
                        .icon(Icon::empty().path("icons/rotate-ccw.svg"))
                        .disabled(Some(i) == selected).accessibility_label(name).tooltip(name)
                        .on_click(cx.listener(move |v, _, _, cx| v.pick(revision, Pick::Level(i), cx))))
                })))
            .when_some(levels, |d, (s, _)| {
                d.child(self.effort_track(s, selected, display, width - px(26.), cx))
            })
    }

    fn effort_track(&self, s: &Setting, selected: Option<usize>, display: Option<usize>,
        width: Pixels, cx: &Context<Self>) -> impl IntoElement + use<> {
        let revision = self.effort_picker.revision;
        let n = s.choices.len();
        let inset = px(15.);
        let span = width - inset * 2.;
        let x = |i: usize| if n == 1 { width / 2. } else { inset + span * (i as f32 / (n - 1) as f32) };
        let mut row = div().relative().w_full().h(px(34.))
            .on_mouse_up_out(MouseButton::Left, cx.listener(move |v, _, _, cx| {
                if v.effort_picker.accepts(revision) && v.effort_picker.preview.take().is_some() { cx.notify(); }
            }))
            .when(n > 1, |d| d.child(div().absolute().left(px(2.)).right(px(2.)).top(px(7.))
                .h(px(20.)).rounded_full().overflow_hidden().bg(rgb(palette().track))
                .when_some(display, |rail, i| rail.child(div().h_full().w(x(i) - px(2.))
                    .bg(rgb(palette().text))))));
        for (i, c) in s.choices.iter().enumerate() {
            let center = x(i);
            let left = if i == 0 { px(0.) } else { (center + x(i - 1)) / 2. };
            let right = if i + 1 == n { width } else { (center + x(i + 1)) / 2. };
            let thumb = display == Some(i);
            let marker = if thumb {
                // Give the antialiased circle a transparent gutter on every side of its mask.
                svg().data(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 28 28"><circle cx="14" cy="14" r="13"/></svg>"#)
                    .absolute().left(center - left - px(14.)).top(px(3.))
                    .size(px(28.)).text_color(rgb(palette().thumb)).into_any_element()
            } else {
                div().absolute().left(center - left - px(2.)).top(px(15.))
                    .size(px(4.)).rounded_full()
                    .bg(rgb(if display.is_some_and(|d| i < d) { palette().tick_on } else { palette().tick_off }))
                    .into_any_element()
            };
            let label = SharedString::from(level_label(&c.id, &c.label).to_owned());
            row = row.child(div().id(("chat-effort-level", i)).role(Role::Button)
                .aria_label(label.clone()).aria_selected(selected == Some(i)).tab_index(0)
                .absolute().left(left).w(right - left).h_full().cursor_pointer().rounded(px(8.))
                .focus_visible(|d| d.border_1().border_color(rgb(palette().accent)))
                .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                .on_mouse_down(MouseButton::Left, cx.listener(move |v, _, _, cx| {
                    if v.effort_picker.accepts(revision) {
                        v.effort_picker.preview = Some(i);
                        cx.notify();
                    }
                }))
                .on_mouse_move(cx.listener(move |v, e: &MouseMoveEvent, _, cx| {
                    if e.dragging() && v.effort_picker.accepts(revision)
                        && v.effort_picker.preview.is_some_and(|old| old != i)
                    {
                        v.effort_picker.preview = Some(i);
                        cx.notify();
                    }
                }))
                .on_mouse_up(MouseButton::Left, cx.listener(move |v, _, _, cx| {
                    if v.effort_picker.accepts(revision) && v.effort_picker.preview.take().is_some() {
                        v.pick(revision, Pick::Level(i), cx);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |v, e, _, cx| {
                    // Pointer release already committed, including drags between stops.
                    if !matches!(e, ClickEvent::Mouse(_)) { v.pick(revision, Pick::Level(i), cx); }
                }))
                .child(marker));
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::{Choice, Fast, Setting, level_label};

    fn speed(key: &str, current: &str, choices: &[&str]) -> Setting {
        Setting {
            key: key.into(), label: "Velocidade".into(), value: current.into(),
            choices: choices.iter().map(|&id| Choice { id: id.into(), label: id.into() }).collect(),
        }
    }

    #[test]
    fn fast_uses_the_other_native_id_not_a_reasoning_level_or_global_tier() {
        let s = speed("fast_mode", "FALSE", &["TRUE", "FALSE"]);
        let f = Fast::from_setting(&s).unwrap();
        assert!(!f.on);
        assert_eq!(s.choices[f.other].id, "TRUE");
        for s in [
            speed("thought_level", "low", &["low", "high"]),
            speed("serviceTier", "standard", &["standard", "priority"]),
            speed("fastMode", "auto", &["off", "auto", "on"]),
            speed("fastMode", "inherit", &["off", "on"]),
            speed("fastMode", "unknown", &["unknown", "enabled"]),
        ] {
            assert!(Fast::from_setting(&s).is_none());
        }
    }

    #[test]
    fn level_names_keep_max_distinct_from_xhigh_and_preserve_opaque_choices() {
        assert_eq!(level_label("xhigh", "Extra High"), "Muito alto");
        assert_eq!(level_label("max", "Maximum"), "Máximo");
        assert_eq!(level_label("route:42", "Criativo"), "Criativo");
        assert_eq!(level_label("experimental", ""), "experimental");
        assert_eq!(level_label("auto", ""), "Auto");
    }
}
