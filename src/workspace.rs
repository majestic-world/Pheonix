use crate::{Phoenix, TOOLS, theme::*};
use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use gpui_kit::{assets::IconName, component::tooltip::Tooltip};
use rfd::{AsyncFileDialog, AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// Letter-tile tints for projects: (letter, tile).
const AVATARS: [(u32, u32); 6] = [
    (ACCENT, ACCENT_SOFT),
    (0x9bc7ed, 0x1d2a35),
    (0x9cd1bd, 0x1c2c26),
    (0xe4ad95, 0x312521),
    (0xe0c68e, 0x2e291c),
    (0xd6a3c8, 0x2e212b),
];

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub folders: Vec<PathBuf>,
    pub current: Option<PathBuf>,
    pub programs: [Option<PathBuf>; 4],
}
impl Preferences {
    fn path() -> Result<PathBuf> {
        Ok(
            PathBuf::from(env::var_os("LOCALAPPDATA").context("LOCALAPPDATA indisponível")?)
                .join("Phoenix IDE")
                .join("projects.json"),
        )
    }
    pub fn load() -> Result<Self> {
        match fs::read(Self::path()?) {
            Ok(b) => Ok(serde_json::from_slice(&b)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }
    fn save(&self) -> Result<()> {
        let path = Self::path()?;
        let dir = path.parent().unwrap();
        fs::create_dir_all(dir)?;
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(temp.as_file_mut(), self)?;
        temp.persist(path)?;
        Ok(())
    }
}
pub fn confirm<T: 'static>(
    title: &str,
    detail: &str,
    window: &mut Window,
    cx: &mut Context<T>,
    accepted: impl FnOnce(&mut T, &mut Window, &mut Context<T>) + 'static,
) {
    let dialog = AsyncMessageDialog::new()
        .set_parent(window)
        .set_level(MessageLevel::Warning)
        .set_title(title)
        .set_description(detail)
        .set_buttons(MessageButtons::YesNo);
    cx.spawn_in(window, async move |this, cx| {
        if dialog.show().await == MessageDialogResult::Yes {
            let _ = this.update_in(cx, accepted);
        }
    })
    .detach();
}
fn button(id: impl Into<SharedString>, label: impl Into<SharedString>) -> Stateful<Div> {
    let id = id.into();
    div()
        .id(ElementId::Name(id.clone()))
        .accessibility_id(id)
        .role(Role::Button)
        .aria_label(label)
        .tab_index(0)
        .flex()
        .items_center()
        .min_w_0()
        .border_1()
        .border_color(transparent_black())
        .rounded(px(8.))
        .font_family(UI_FONT)
        .text_size(px(14.))
        .text_color(rgb(TEXT))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(RAISED)))
        .focus_visible(|s| s.border_color(rgb(ACCENT)))
}

pub fn action(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    button(id, label.clone())
        .justify_center()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(7.))
        .text_size(px(13.))
        .border_color(rgb(LINE))
        .bg(rgb(RAISED))
        .hover(|s| s.bg(rgb(SELECTED)))
        .on_click(on_click)
        .child(div().min_w_0().truncate().child(label))
}

fn nav_row(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    button(id, label)
        .w_full()
        .flex_shrink_0()
        .min_h(px(34.))
        .gap(px(10.))
        .px(px(8.))
        .py(px(5.))
        .text_color(rgb(if selected { TEXT } else { MUTED }))
        .when(selected, |r| r.bg(rgb(SELECTED)))
}

fn section_title(label: &'static str) -> Div {
    div()
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(13.))
        .text_color(rgb(FAINT))
        .child(label)
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn avatar(name: &str) -> Div {
    let hash = name
        .bytes()
        .fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b.into()));
    let (letter, tile) = AVATARS[hash % AVATARS.len()];
    let initial: String = name.chars().next().into_iter().flat_map(char::to_uppercase).collect();
    div()
        .size(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(rgb(tile))
        .text_color(rgb(letter))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(initial)
}

fn wordmark() -> Div {
    // A stepped pair of wings, joined at the breast and tapering into a tail.
    let mark = canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            for (x, y, width, height) in [
                (0, 0, 1, 3),
                (1, 2, 2, 2),
                (1, 4, 4, 1),
                (2, 5, 4, 1),
                (3, 6, 4, 1),
                (4, 7, 5, 1),
                (5, 8, 4, 1),
                (6, 9, 2, 1),
                (5, 10, 2, 1),
                (4, 11, 2, 1),
                (3, 12, 2, 1),
                (7, 5, 3, 2),
                (9, 4, 2, 1),
                (10, 3, 2, 1),
                (11, 2, 2, 1),
                (12, 1, 1, 1),
                (6, 4, 2, 2),
                (7, 3, 2, 1),
            ] {
                window.paint_quad(fill(
                    Bounds::new(
                        bounds.origin + point(px((x * 2) as f32), px((y * 2) as f32)),
                        size(px((width * 2) as f32), px((height * 2) as f32)),
                    ),
                    rgb(ACCENT),
                ));
            }
        },
    )
    .size(px(26.))
    .flex_shrink_0();

    div()
        .flex()
        .items_center()
        .flex_shrink_0()
        .h(px(56.))
        .px(px(12.))
        .gap(px(10.))
        .child(mark)
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Phoenix"),
        )
}

// Halftone dots across the rail, swelling into a soft iris bloom near its foot.
fn dot_field() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            const STEP: f32 = 8.;
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            let (bloom_x, bloom_y, reach) = (width * 0.15, height * 0.9, (height * 0.5).max(1.));
            let mut y = STEP / 2.;
            while y < height {
                let mut x = STEP / 2.;
                while x < width {
                    let distance = (x - bloom_x).hypot(y - bloom_y) / reach;
                    let wave = 0.75 + 0.25 * ((x * 0.9 + y * 0.6) / 37.).sin();
                    let bloom = ((1. - distance).max(0.) * wave).min(1.);
                    let side = 1.2 + 2.0 * bloom;
                    let tone = if bloom > 0.25 { ACCENT } else { 0x9496a8 };
                    let alpha = ((0.08 + 0.62 * bloom) * 255.) as u32;
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                bounds.origin + point(px(x - side / 2.), px(y - side / 2.)),
                                size(px(side), px(side)),
                            ),
                            rgba(tone << 8 | alpha),
                        )
                        .corner_radii(px(side / 2.)),
                    );
                    x += STEP;
                }
                y += STEP;
            }
        },
    )
    .absolute()
    .inset_0()
}

impl Phoenix {
    fn persist(&mut self) {
        if let Err(e) = self.prefs.save() {
            self.notice = format!("Não foi possível salvar as preferências: {e:#}");
        }
    }
    pub fn choose(&mut self, folder: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        if folder != self.directory {
            let previous = std::mem::replace(&mut self.directory, folder);
            if !self.tabs.is_empty() {
                self.parked.insert(
                    previous,
                    crate::tabs::ProjectTabs {
                        items: std::mem::take(&mut self.tabs),
                        active: self.active,
                    },
                );
            }
            let restored = self.parked.remove(&self.directory).unwrap_or_default();
            self.tabs = restored.items;
            self.active = restored.active;
            self.prefs.current = Some(self.directory.clone());
        }
        self.persist();
        self.activate_tab(self.active, w, cx);
    }
    pub fn may_exit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let active: Vec<_> = self
            .terminals()
            .filter(|(_, _, s)| s.running())
            .map(|(dir, name, _)| format!("{name} · {}", dir.display()))
            .collect();
        if active.is_empty() {
            return true;
        }
        confirm(
            "Sair do Phoenix e encerrar estas sessões?",
            &active.join("\n"),
            window,
            cx,
            |_, w, _| w.remove_window(),
        );
        false
    }
    fn projects(&self, cx: &Context<Self>) -> Div {
        let add = button("add", "Adicionar projeto")
            .size(px(26.))
            .justify_center()
            .child(IconName::Plus)
            .tooltip(|w, cx| Tooltip::new("Adicionar projeto").build(w, cx))
            .on_click(cx.listener(|_, _, w, cx| {
                let picker = AsyncFileDialog::new()
                    .set_parent(w)
                    .set_title("Adicionar projeto local");
                cx.spawn_in(w, async move |this, cx| {
                    if let Some(file) = picker.pick_folder().await {
                        let path = file.path().to_path_buf();
                        let _ = this.update_in(cx, |v, w, cx| {
                            if !v.prefs.folders.contains(&path) {
                                v.prefs.folders.push(path.clone());
                            }
                            v.choose(path, w, cx);
                        });
                    }
                })
                .detach();
            }));
        let mut projects = div().flex().flex_col().gap(px(2.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pl(px(8.))
                .pb(px(4.))
                .child(section_title("Projetos"))
                .child(add),
        );
        let mut running: HashMap<&Path, usize> = HashMap::new();
        for (dir, _, session) in self.terminals() {
            if session.running() {
                *running.entry(dir).or_default() += 1;
            }
        }
        let current_only =
            (!self.prefs.folders.contains(&self.directory)).then_some(&self.directory);
        let other_open = self
            .parked
            .keys()
            .filter(|path| !self.prefs.folders.contains(path));
        for (i, path) in self
            .prefs
            .folders
            .iter()
            .chain(current_only)
            .chain(other_open)
            .enumerate()
        {
            let selected = *path == self.directory;
            let name = folder_name(path);
            let full: SharedString = path.display().to_string().into();
            let sessions = running.get(path.as_path()).copied().unwrap_or(0);
            let description = match sessions {
                0 => full.to_string(),
                1 => format!("{full}\n1 sessão em execução"),
                n => format!("{full}\n{n} sessões em execução"),
            };
            let path = path.clone();
            projects = projects.child(
                nav_row(format!("folder-{i}"), format!("Projeto: {name}"), selected)
                    .aria_description(description)
                    .aria_selected(selected)
                    .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
                    .on_click(cx.listener(move |v, _, w, cx| v.choose(path.clone(), w, cx)))
                    .child(avatar(&name))
                    .child(div().flex_1().min_w_0().truncate().child(name))
                    .when(sessions > 0, |r| {
                        r.child(
                            div()
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(rgb(FAINT))
                                .child(sessions.to_string()),
                        )
                    }),
            );
        }
        projects
    }

    fn cli_paths(&self, cx: &Context<Self>) -> Stateful<Div> {
        let mut settings = div()
            .id("cli-paths")
            .max_h(relative(0.52))
            .overflow_y_scroll()
            .mx(px(8.))
            .mb(px(8.))
            .p(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(rgb(LINE))
            .bg(rgb(PANEL))
            .child(
                div()
                    .px(px(8.))
                    .py(px(6.))
                    .child(section_title("Caminhos CLI")),
            );
        for (i, &(name, _)) in TOOLS.iter().enumerate() {
            let full: SharedString = self.prefs.programs[i]
                .as_ref()
                .map_or_else(|| "PATH".into(), |p| p.display().to_string().into());
            let file: SharedString = self.prefs.programs[i]
                .as_ref()
                .map_or_else(|| "PATH".into(), |p| folder_name(p).into());
            let detail = div()
                .flex_1()
                .min_w_0()
                .child(div().truncate().text_color(rgb(TEXT)).child(name))
                .child(
                    div()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(rgb(FAINT))
                        .child(file),
                );
            let pick = nav_row(
                format!("exe-{i}"),
                format!("Escolher executável: {name}"),
                false,
            )
            .aria_description(full.clone())
            .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
            .child(detail)
            .child(IconName::FolderOpen)
            .on_click(cx.listener(move |_, _, w, cx| {
                let picker = AsyncFileDialog::new()
                    .set_parent(w)
                    .set_title(format!("Escolher executável: {name}"));
                cx.spawn(async move |this, cx| {
                    if let Some(file) = picker.pick_file().await {
                        let _ = this.update(cx, |v, cx| {
                            v.prefs.programs[i] = Some(file.path().to_path_buf());
                            v.persist();
                            cx.notify();
                        });
                    }
                })
                .detach();
            }));
            settings = settings.child(pick);
            if self.prefs.programs[i].is_some() {
                settings = settings.child(
                    div().px(px(8.)).child(
                        action(
                            format!("reset-{i}"),
                            "Usar PATH",
                            cx.listener(move |v, _, _, cx| {
                                v.prefs.programs[i] = None;
                                v.persist();
                                cx.notify();
                            }),
                        )
                        .aria_label(format!("Usar PATH: {name}")),
                    ),
                );
            }
        }
        settings
    }

    pub fn workspace_bar(&self, cx: &Context<Self>) -> Div {
        let settings = nav_row("settings", "Preferências", self.settings)
            .aria_expanded(self.settings)
            .child(IconName::Settings)
            .child(div().flex_1().child("Preferências"))
            .child(if self.settings {
                IconName::ChevronUp
            } else {
                IconName::ChevronDown
            })
            .on_click(cx.listener(|v, _, _, cx| {
                v.settings = !v.settings;
                cx.notify();
            }));
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(rgb(FRAME))
            .text_color(rgb(TEXT))
            .font_family(UI_FONT)
            .text_size(px(14.))
            .relative()
            .child(dot_field())
            .child(wordmark())
            .child(
                div()
                    .id("workspace-navigation")
                    .role(Role::Navigation)
                    .aria_label("Projetos")
                    .tab_group()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px(px(4.))
                    .py(px(8.))
                    .child(self.projects(cx)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .px(px(4.))
                    .py(px(8.))
                    .child(settings),
            )
            .when(self.settings, |bar| bar.child(self.cli_paths(cx)))
    }
}
