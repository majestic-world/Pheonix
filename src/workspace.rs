use crate::{Phoenix, Session, TOOLS};
use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use gpui_kit::{assets::IconName, component::tooltip::Tooltip};
use rfd::{AsyncFileDialog, AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};
use serde::{Deserialize, Serialize};
use std::{
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

const CHARCOAL: u32 = 0x101114;
const PANEL: u32 = 0x17181c;
const LINE: u32 = 0x303139;
const TEXT: u32 = 0xececf0;
const MUTED: u32 = 0xa5a6b2;
const ACCENT: u32 = 0xb8aaef;
const SELECTED: u32 = 0x292632;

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
pub struct Tab {
    pub id: u64,
    pub name: String,
    pub folder: PathBuf,
    pub session: Session,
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
        .rounded(px(5.))
        .font_family("Segoe UI")
        .text_size(px(13.))
        .text_color(rgb(TEXT))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(LINE)))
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
        .px(px(8.))
        .py(px(3.))
        .bg(rgb(0x222328))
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
        .gap(px(8.))
        .px(px(8.))
        .py(px(6.))
        .when(selected, |r| r.bg(rgb(SELECTED)).text_color(rgb(ACCENT)))
}

fn section_title(label: &'static str) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(13.))
        .text_color(rgb(MUTED))
        .child(label)
}

fn folder_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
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
        .h(px(62.))
        .px(px(16.))
        .gap(px(10.))
        .child(mark)
        .child(
            div()
                .text_size(px(21.))
                .font_weight(FontWeight::SEMIBOLD)
                .child("Phoenix"),
        )
}

impl Phoenix {
    pub fn park(&mut self) {
        if let Some(session) = self.session.take() {
            self.tabs.push(Tab {
                id: self.active,
                name: std::mem::take(&mut self.label),
                folder: self.directory.clone(),
                session,
            });
        }
        self.composing.clear();
    }
    fn persist(&mut self) {
        if let Err(e) = self.prefs.save() {
            self.notice = format!("Não foi possível salvar as preferências: {e:#}");
        }
    }
    pub fn choose(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.park();
        self.directory = folder;
        self.active = 0;
        self.label = "Escolha um terminal".into();
        self.notice.clear();
        self.prefs.current = Some(self.directory.clone());
        self.persist();
        cx.notify();
    }
    fn switch(&mut self, id: u64, cx: &mut Context<Self>) {
        self.launcher_open = false;
        let Some(index) = self.tabs.iter().position(|t| t.id == id) else {
            return;
        };
        let tab = self.tabs.swap_remove(index);
        self.park();
        self.active = id;
        self.label = tab.name;
        self.session = Some(tab.session);
        self.directory = tab.folder;
        self.notice.clear();
        if let Some(s) = &self.session {
            if let Err(e) = s.resize(self.size) {
                self.notice = e.to_string();
            }
        }
        cx.notify();
    }
    pub(crate) fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.as_ref().is_some_and(Session::running) {
            let id = self.active;
            confirm(
                "Fechar a sessão em execução?",
                &format!("Encerrar {} em {}?", self.label, self.directory.display()),
                window,
                cx,
                move |v, _, cx| {
                    if v.active == id {
                        v.drop_active(cx);
                    }
                },
            );
        } else {
            self.drop_active(cx);
        }
    }
    fn drop_active(&mut self, cx: &mut Context<Self>) {
        self.session = None;
        self.active = 0;
        self.label = "Escolha um terminal".into();
        self.composing.clear();
        cx.notify();
    }
    pub fn may_exit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let mut active: Vec<_> = self
            .tabs
            .iter()
            .filter(|t| t.session.running())
            .map(|t| format!("{} · {}", t.name, t.folder.display()))
            .collect();
        if self.session.as_ref().is_some_and(Session::running) {
            active.push(format!("{} · {}", self.label, self.directory.display()));
        }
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
                cx.spawn(async move |this, cx| {
                    if let Some(file) = picker.pick_folder().await {
                        let path = file.path().to_path_buf();
                        let _ = this.update(cx, |v, cx| {
                            if !v.prefs.folders.contains(&path) {
                                v.prefs.folders.push(path.clone());
                            }
                            v.choose(path, cx);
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
                .child(section_title("Projetos"))
                .child(add),
        );
        let current_only =
            (!self.prefs.folders.contains(&self.directory)).then_some(&self.directory);
        for (i, path) in self.prefs.folders.iter().chain(current_only).enumerate() {
            let selected = *path == self.directory;
            let name = folder_name(path);
            let full: SharedString = path.display().to_string().into();
            let path = path.clone();
            projects = projects.child(
                nav_row(format!("folder-{i}"), format!("Projeto: {name}"), selected)
                    .aria_description(full.clone())
                    .aria_selected(selected)
                    .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
                    .on_click(cx.listener(move |v, _, _, cx| v.choose(path.clone(), cx)))
                    .child(if selected {
                        IconName::FolderOpen
                    } else {
                        IconName::Folder
                    })
                    .child(div().min_w_0().truncate().child(name)),
            );
        }
        projects
    }

    fn cli_paths(&self, cx: &Context<Self>) -> Stateful<Div> {
        let mut settings = div()
            .id("cli-paths")
            .max_h(relative(0.52))
            .overflow_y_scroll()
            .px(px(10.))
            .pb(px(8.))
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
                .child(div().truncate().child(name))
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(rgb(MUTED))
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

    fn sessions(&self, cx: &Context<Self>) -> Div {
        let mut rows = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().px(px(8.)).py(px(6.)).child(section_title("Sessões")));
        let mut ordered: Vec<_> = self
            .tabs
            .iter()
            .map(|t| (t.id, t.name.as_str(), &t.folder, t.session.running()))
            .collect();
        if let Some(s) = &self.session {
            ordered.push((self.active, &self.label, &self.directory, s.running()));
        }
        if ordered.is_empty() {
            return rows.child(
                div()
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child("Nenhuma sessão aberta"),
            );
        }
        ordered.sort_unstable_by_key(|t| t.0);
        for (id, name, folder, running) in ordered {
            let selected = id == self.active;
            let state = if !running {
                "Encerrada"
            } else if selected {
                "Ativa"
            } else {
                "Em execução"
            };
            let description: SharedString = format!("{state} · {}", folder.display()).into();
            rows = rows.child(
                nav_row(
                    format!("tab-{id}"),
                    format!("Sessão {id}: {name}"),
                    selected,
                )
                .aria_description(description.clone())
                .aria_selected(selected)
                .tooltip(move |w, cx| Tooltip::new(description.clone()).build(w, cx))
                .on_click(cx.listener(move |v, _, w, cx| {
                    w.focus(&v.focus, cx);
                    v.switch(id, cx);
                }))
                .child(IconName::Terminal)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(div().truncate().child(format!("{name}  #{id}")))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(rgb(MUTED))
                                .child(state),
                        ),
                ),
            );
        }
        rows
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
            .bg(rgb(CHARCOAL))
            .text_color(rgb(TEXT))
            .font_family("Segoe UI")
            .text_size(px(13.))
            .relative()
            .child(
                div()
                    .absolute()
                    .bottom(px(40.))
                    .left_0()
                    .right_0()
                    .h(px(154.))
                    .child(
                        canvas(
                            |_, _, _| (),
                            |bounds, _, w, _| {
                                // A sparse band of halftone ink; no texture behind the terminal grid.
                                for x in 0..(f32::from(bounds.size.width) as usize / 9) {
                                    let ridge = 13 - (x as i32 / 3);
                                    for y in 0..17 {
                                        let depth = (y - ridge).abs();
                                        if depth > 6 || (depth > 3 && (x + y as usize) % 2 == 0) {
                                            continue;
                                        }
                                        let (tone, side) = if depth < 2 {
                                            (0x48415c, 2.)
                                        } else {
                                            (0x302e3d, 1.5)
                                        };
                                        w.paint_quad(fill(
                                            Bounds::new(
                                                bounds.origin
                                                    + point(
                                                        px(x as f32 * 9. + 3.),
                                                        px(y as f32 * 9.),
                                                    ),
                                                size(px(side), px(side)),
                                            ),
                                            rgb(tone),
                                        ));
                                    }
                                }
                            },
                        )
                        .size_full(),
                    ),
            )
            .child(wordmark())
            .child(
                div()
                    .id("workspace-navigation")
                    .role(Role::Navigation)
                    .aria_label("Projetos e sessões")
                    .tab_group()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .px(px(8.))
                    .py(px(12.))
                    .child(self.projects(cx))
                    .child(div().mt(px(18.)).child(self.sessions(cx))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .bg(rgb(PANEL))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .px(px(8.))
                    .py(px(7.))
                    .child(settings),
            )
            .when(self.settings, |bar| {
                bar.child(self.cli_paths(cx).bg(rgb(PANEL)))
            })
    }
}
