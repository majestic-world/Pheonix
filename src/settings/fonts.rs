use super::card;
use crate::{Phoenix, theme::set_app_font};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    ActiveTheme, Theme,
    searchable_list::{SearchableGroup, SearchableListDelegate, SearchableVec},
    select::{Select, SelectEvent, SelectState},
};
use std::{borrow::Cow, mem};

pub(crate) const DEFAULT_FAMILY: &str = "Inter";
const BUNDLED: [&str; 2] = [DEFAULT_FAMILY, "JetBrains Mono"];
// Inter 4.1 and JetBrains Mono 2.304 are redistributed under the OFL in assets/fonts.
const FONT_FILES: [&[u8]; 5] = [
    include_bytes!("../../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../../assets/fonts/JetBrainsMono-Variable.ttf"),
];

type Families = SearchableVec<SearchableGroup<SharedString>>;

#[derive(Default)]
pub(crate) enum FontPicker {
    #[default]
    Unloaded,
    Loading,
    Catalog(Vec<SharedString>),
    Ready(Entity<SelectState<Families>>),
}

fn bundled(name: &str) -> Option<&'static str> {
    BUNDLED.into_iter().find(|family| family.eq_ignore_ascii_case(name))
}

fn system_families(text: &TextSystem) -> Vec<SharedString> {
    // GPUI returns sorted, distinct names, including fonts we registered ourselves.
    text.all_font_names().into_iter()
        .filter(|name| !name.is_empty() && bundled(name).is_none())
        .map(Into::into)
        .collect()
}

fn restore(saved: &str, enumerate: impl FnOnce() -> Vec<SharedString>) -> (SharedString, FontPicker) {
    if let Some(family) = bundled(saved) {
        return (family.into(), FontPicker::Unloaded);
    }
    if saved.is_empty() {
        return (DEFAULT_FAMILY.into(), FontPicker::Unloaded);
    }
    // Validate a saved system family before the first frame; transfer the same
    // catalog to the picker later. A removed font never reaches the renderer.
    let system = enumerate();
    let family = system.iter().find(|family| family.eq_ignore_ascii_case(saved))
        .cloned().unwrap_or_else(|| DEFAULT_FAMILY.into());
    (family, FontPicker::Catalog(system))
}

pub(crate) fn init(saved: &str, cx: &mut App) -> FontPicker {
    cx.text_system().add_fonts(FONT_FILES.map(Cow::Borrowed).into())
        .expect("register bundled interface fonts");
    let (family, picker) = restore(saved, || system_families(cx.text_system()));
    Theme::update(cx, |theme| set_app_font(theme, family));
    picker
}

impl Phoenix {
    pub(super) fn prepare_font_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &mut self.font_picker {
            FontPicker::Ready(_) | FontPicker::Loading => return,
            FontPicker::Catalog(names) => {
                let names = mem::take(names);
                self.install_font_picker(names, window, cx);
                return;
            }
            FontPicker::Unloaded => {}
        }
        self.font_picker = FontPicker::Loading;
        let text = cx.text_system().clone();
        let catalog = cx.background_spawn(async move { system_families(&text) });
        cx.spawn_in(window, async move |this, cx| {
            let names = catalog.await;
            let _ = this.update_in(cx, |view, window, cx| view.install_font_picker(names, window, cx));
        }).detach();
    }

    fn install_font_picker(&mut self, names: Vec<SharedString>, window: &mut Window, cx: &mut Context<Self>) {
        let mut groups = vec![SearchableGroup::new("Incluídas no Phoenix").items(BUNDLED.map(SharedString::from))];
        if !names.is_empty() {
            groups.push(SearchableGroup { title: "Instaladas no sistema".into(), items: names });
        }
        let families = SearchableVec::new(groups);
        let selected = families.position(&cx.theme().font_family);
        let state = cx.new(|cx| SelectState::new(families, selected, window, cx).searchable(true));
        cx.subscribe(&state, |view, _, event: &SelectEvent<Families>, cx| {
            if let SelectEvent::Confirm(Some(family)) = event
                && view.prefs.ui_font.as_str() != &**family
            {
                view.prefs.ui_font = family.to_string();
                Theme::update(cx, |theme| set_app_font(theme, family.clone()));
                view.persist();
                cx.notify();
            }
        }).detach();
        self.font_picker = FontPicker::Ready(state);
        cx.notify();
    }

    pub(super) fn font_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut section = card("Fonte do app", "A fonte vale para a interface e o código. O terminal mantém a própria fonte para alinhar as colunas.");
        if let FontPicker::Ready(state) = &self.font_picker {
            section = section.child(Select::new(state)
                .accessibility_label("Fonte do app")
                .search_placeholder("Buscar fonte")
                .menu_max_h(px(290.)));
        } else {
            section = section.child("Carregando fontes…");
        }
        let effective = &cx.theme().font_family;
        if !self.prefs.ui_font.is_empty() && !effective.eq_ignore_ascii_case(&self.prefs.ui_font) {
            section = section.child(div().text_size(px(12.)).text_color(cx.theme().muted_foreground)
                .child(format!("A fonte {} não está disponível. Usando {effective}.", self.prefs.ui_font)));
        }
        section
    }
}

#[cfg(test)]
mod tests {
    use super::{FontPicker, restore};

    #[test]
    fn restores_installed_fonts_and_falls_back_after_removal() {
        let (font, picker) = restore("Source Sans 3", || vec!["Source Sans 3".into()]);
        assert_eq!(font, "Source Sans 3");
        assert!(matches!(picker, FontPicker::Catalog(_)));
        assert_eq!(restore("Source Sans 3", Vec::new).0, "Inter");
        assert_eq!(restore("JetBrains Mono", || panic!("unnecessary font scan")).0, "JetBrains Mono");
    }
}
