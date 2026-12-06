use crate::{Phoenix, TOOLS, modal::confirm, theme::*};
use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use gpui_kit::{assets::IconName, component::tooltip::Tooltip};
use rfd::AsyncFileDialog;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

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
/// GPUI accepts one hover style per element, so each button names its hover fill here.
fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    hover: u32,
) -> Stateful<Div> {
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
        .hover(move |s| s.bg(rgb(hover)))
        .focus_visible(|s| s.border_color(rgb(ACCENT)))
}

fn action_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    (fill, text, hover): (u32, u32, u32),
) -> Stateful<Div> {
    let label = label.into();
    button(id, label.clone(), hover)
        .justify_center()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(7.))
        .text_size(px(13.))
        .border_color(rgb(LINE))
        .bg(rgb(fill))
        .text_color(rgb(text))
        .on_click(on_click)
        .child(div().min_w_0().truncate().child(label))
}

pub fn action(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    action_button(id, label, on_click, (RAISED, TEXT, SELECTED))
}

pub fn primary_action(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    action_button(id, label, on_click, (ACCENT, PANEL, ACCENT_HOVER))
}

fn nav_row(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    selected: bool,
) -> Stateful<Div> {
    button(id, label, RAISED)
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

fn project_icon() -> Div {
    div()
        .size(px(24.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(rgb(ACCENT_SOFT))
        .child(
            svg()
                .path("icons/folder-code.svg")
                .size(px(14.))
                .text_color(rgb(ACCENT)),
        )
}

fn described(path: &str, sessions: usize) -> String {
    match sessions {
        0 => path.to_owned(),
        1 => format!("{path}\n1 sessão em execução"),
        n => format!("{path}\n{n} sessões em execução"),
    }
}

fn count(sessions: usize) -> Div {
    div()
        .flex_none()
        .text_size(px(12.))
        .text_color(rgb(FAINT))
        .child(sessions.to_string())
}

// Halftone dots across the rail, swelling into a soft iris glow near its foot.
// The glow fades with a smoothstep and blends its color, so it has no hard edge.
fn dot_field() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            const STEP: f32 = 8.;
            const BASE: u32 = 0x9496a8;
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            let (glow_x, glow_y) = (width * 0.5, height * 0.82);
            let (reach_x, reach_y) = ((width * 0.75).max(1.), (height * 0.3).max(1.));
            let channel = |shift: u32, t: f32| {
                let a = (BASE >> shift & 0xff) as f32;
                let b = (ACCENT >> shift & 0xff) as f32;
                ((a + (b - a) * t) as u32) << shift
            };
            let mut y = STEP / 2.;
            while y < height {
                let mut x = STEP / 2.;
                while x < width {
                    let distance = ((x - glow_x) / reach_x).hypot((y - glow_y) / reach_y);
                    let t = (1. - distance).clamp(0., 1.);
                    let glow = t * t * (3. - 2. * t);
                    let side = 1.2 + 1.3 * glow;
                    let tone = channel(16, glow) | channel(8, glow) | channel(0, glow);
                    let alpha = ((0.08 + 0.55 * glow) * 255.) as u32;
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
        let unsaved = self.unsaved_documents(cx);
        if active.is_empty() && unsaved.is_empty() {
            return true;
        }
        let mut detail = Vec::new();
        if !active.is_empty() {
            detail.push(format!("Estas sessões serão encerradas:\n{}", active.join("\n")));
        }
        if !unsaved.is_empty() {
            let names: Vec<_> = unsaved.iter().map(|p| p.display().to_string()).collect();
            detail.push(format!("Estas alterações serão perdidas:\n{}", names.join("\n")));
        }
        confirm(
            "Sair do Phoenix?",
            &detail.join("\n\n"),
            if active.is_empty() {
                "Sair sem salvar"
            } else {
                "Sair e encerrar"
            },
            true,
            window,
            cx,
            |_, w, _| w.remove_window(),
        );
        false
    }
    fn projects(&self, cx: &Context<Self>) -> Div {
        let add = button("add", "Adicionar projeto", RAISED)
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
        // A worktree already listed under its expanded project needs no row of its own.
        let nested: Vec<&Path> = self
            .prefs
            .folders
            .iter()
            .filter(|root| self.expanded_projects.contains(*root))
            .filter_map(|root| self.project_trees.get(root)?.as_ref().ok())
            .flatten()
            .map(|tree| tree.path.as_path())
            .collect();
        let extra = |path: &&PathBuf| {
            !self.prefs.folders.contains(path) && !nested.contains(&path.as_path())
        };
        let current_only = Some(&self.directory).filter(extra);
        let other_open = self.parked.keys().filter(extra);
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
            let open = self.expanded_projects.contains(path);
            let root = path.clone();
            let toggle_path = path.clone();
            let path = path.clone();
            projects = projects.child(
                nav_row(format!("folder-{i}"), format!("Projeto: {name}"), selected)
                    .aria_description(described(&full, sessions))
                    .aria_selected(selected)
                    .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
                    .on_click(cx.listener(move |v, _, w, cx| v.choose(path.clone(), w, cx)))
                    .child(project_icon())
                    .child(div().flex_1().min_w_0().truncate().child(name.clone()))
                    .when(sessions > 0, |r| r.child(count(sessions)))
                    .child(
                        div()
                            .id(("trees-toggle", i))
                            .role(Role::Button)
                            .aria_label(format!("Worktrees de {name}"))
                            .aria_expanded(open)
                            .size(px(22.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .hover(|s| s.bg(rgb(LINE)))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                cx.stop_propagation();
                                v.toggle_trees(toggle_path.clone(), cx);
                            }))
                            .child(
                                svg()
                                    .path(if open {
                                        "icons/chevron-up.svg"
                                    } else {
                                        "icons/chevron-down.svg"
                                    })
                                    .size(px(14.))
                                    .text_color(rgb(if selected { MUTED } else { FAINT })),
                            ),
                    ),
            );
            if open {
                projects = projects.child(self.tree_rows(i, &root, &running, cx));
            }
        }
        projects
    }

    fn toggle_trees(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if self.expanded_projects.remove(&root) {
            cx.notify();
            return;
        }
        self.expanded_projects.insert(root.clone());
        let task = cx.background_spawn({
            let root = root.clone();
            async move { crate::worktrees::list(&root).map_err(|e| e.to_string()) }
        });
        cx.spawn(async move |this, cx| {
            let listing = task.await;
            let _ = this.update(cx, |v, cx| {
                v.project_trees.insert(root, listing);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The worktrees of an expanded project, each opening its own folder as the context.
    fn tree_rows(
        &self,
        project: usize,
        root: &Path,
        running: &HashMap<&Path, usize>,
        cx: &Context<Self>,
    ) -> Div {
        let list = div().flex().flex_col().gap(px(1.)).pl(px(20.));
        let note = |text: &'static str| {
            div()
                .h(px(28.))
                .flex()
                .items_center()
                .pl(px(26.))
                .text_size(px(12.))
                .text_color(rgb(FAINT))
                .child(text)
        };
        let trees = match self.project_trees.get(root) {
            None => return list.child(note("Carregando worktrees…")),
            Some(Err(_)) => return list.child(note("Sem repositório Git")),
            Some(Ok(trees)) => trees,
        };
        list.children(trees.iter().enumerate().map(|(j, tree)| {
            let selected = tree.path == self.directory;
            let branch = tree.branch.clone().unwrap_or_else(|| "HEAD destacado".into());
            let full: SharedString = tree.path.display().to_string().into();
            let sessions = running
                .iter()
                .filter(|(dir, _)| **dir == tree.path)
                .map(|(_, n)| n)
                .sum();
            let path = tree.path.clone();
            button(
                format!("tree-{project}-{j}"),
                format!("Worktree: {branch}"),
                RAISED,
            )
            .w_full()
            .h(px(30.))
            .gap(px(8.))
            .px(px(8.))
            .text_size(px(13.))
            .text_color(rgb(if selected { TEXT } else { MUTED }))
            .when(selected, |r| r.bg(rgb(SELECTED)))
            .aria_description(described(&full, sessions))
            .aria_selected(selected)
            .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
            .on_click(cx.listener(move |v, _, w, cx| v.choose(path.clone(), w, cx)))
            .child(
                svg()
                    .path("icons/git-branch.svg")
                    .size(px(13.))
                    .flex_none()
                    .text_color(rgb(if selected { ACCENT } else { FAINT })),
            )
            .child(div().flex_1().min_w_0().truncate().child(branch))
            .when(tree.primary, |r| {
                r.child(
                    div()
                        .flex_none()
                        .text_size(px(11.))
                        .text_color(rgb(FAINT))
                        .child("principal"),
                )
            })
            .when(sessions > 0, |r| r.child(count(sessions)))
        }))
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
            .text_color(rgb(TEXT))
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
                // Solid footer: the dot field would otherwise run behind the label.
                div()
                    .flex_shrink_0()
                    .bg(rgb(FRAME))
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .px(px(4.))
                    .py(px(8.))
                    .child(settings),
            )
            .when(self.settings, |bar| bar.child(self.cli_paths(cx)))
    }
}
