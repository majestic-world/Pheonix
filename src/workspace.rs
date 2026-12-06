use crate::{Phoenix, Session, TOOLS};
use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use rfd::{AsyncFileDialog, AsyncMessageDialog, MessageButtons, MessageDialogResult, MessageLevel};
use serde::{Deserialize, Serialize};
use std::{env, fs, io::ErrorKind, path::PathBuf};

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
            PathBuf::from(env::var_os("LOCALAPPDATA").context("LOCALAPPDATA unavailable")?)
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
pub fn action(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .px_2()
        .py_1()
        .rounded_sm()
        .bg(rgb(0x233846))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(0x39576b)))
        .on_click(on_click)
        .child(label.into())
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
            self.notice = format!("Cannot save preferences: {e:#}");
        }
    }
    pub fn choose(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.park();
        self.directory = folder;
        self.active = 0;
        self.label = "Choose a terminal".into();
        self.notice.clear();
        self.prefs.current = Some(self.directory.clone());
        self.persist();
        cx.notify();
    }
    fn switch(&mut self, id: u64, cx: &mut Context<Self>) {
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
    fn close_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.session.as_ref().is_some_and(Session::running) {
            let id = self.active;
            confirm(
                "Close running session?",
                &format!("Stop {} · {}?", self.label, self.directory.display()),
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
        self.label = "Choose a terminal".into();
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
            "Exit Phoenix and stop these sessions?",
            &active.join("\n"),
            window,
            cx,
            |_, w, _| w.remove_window(),
        );
        false
    }
    pub fn workspace_bar(&self, cx: &Context<Self>) -> Div {
        let mut projects = div()
            .flex()
            .gap_1()
            .flex_wrap()
            .items_center()
            .child(action(
                "add",
                "+ Project",
                cx.listener(|_, _, w, cx| {
                    let picker = AsyncFileDialog::new()
                        .set_parent(w)
                        .set_title("Add a local project");
                    cx.spawn(async move |this, cx| {
                        if let Some(file) = picker.pick_folder().await {
                            let p = file.path().to_path_buf();
                            let _ = this.update(cx, |v, cx| {
                                if !v.prefs.folders.contains(&p) {
                                    v.prefs.folders.push(p.clone());
                                }
                                v.choose(p, cx);
                            });
                        }
                    })
                    .detach();
                }),
            ));
        for (i, p) in self.prefs.folders.iter().enumerate() {
            let path = p.clone();
            projects = projects.child(action(
                format!("folder-{i}"),
                p.file_name()
                    .unwrap_or(p.as_os_str())
                    .to_string_lossy()
                    .into_owned(),
                cx.listener(move |v, _, _, cx| v.choose(path.clone(), cx)),
            ));
        }
        projects = projects.child(action(
            "settings",
            "CLI paths",
            cx.listener(|v, _, _, cx| {
                v.settings = !v.settings;
                cx.notify()
            }),
        ));
        let mut bar = div().flex().flex_col().gap_1().child(projects);
        if self.settings {
            let mut settings = div().flex().gap_1().flex_wrap();
            for (i, (name, _)) in TOOLS.iter().enumerate() {
                let label = format!(
                    "{name}: {}",
                    self.prefs.programs[i]
                        .as_ref()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "PATH".into())
                );
                settings = settings.child(action(
                    format!("exe-{i}"),
                    label,
                    cx.listener(move |_, _, w, cx| {
                        let picker = AsyncFileDialog::new()
                            .set_parent(w)
                            .set_title("Choose a CLI executable");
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
                    }),
                ));
                if self.prefs.programs[i].is_some() {
                    settings = settings.child(action(
                        format!("reset-{i}"),
                        "Use PATH",
                        cx.listener(move |v, _, _, cx| {
                            v.prefs.programs[i] = None;
                            v.persist();
                            cx.notify();
                        }),
                    ));
                }
            }
            bar = bar.child(settings);
        }
        let mut tabs = div().flex().gap_1().flex_wrap().items_center();
        let mut ordered: Vec<_> = self
            .tabs
            .iter()
            .map(|t| {
                (
                    t.id,
                    t.name.as_str(),
                    t.session.exit.lock().unwrap().is_some(),
                )
            })
            .collect();
        if let Some(s) = &self.session {
            ordered.push((self.active, &self.label, s.exit.lock().unwrap().is_some()));
        }
        ordered.sort_by_key(|t| t.0);
        for (id, name, exited) in ordered {
            let marker = if id == self.active { "› " } else { "" };
            let state = if exited { " · exited" } else { "" };
            tabs = tabs.child(action(
                format!("tab-{id}"),
                format!("{marker}{id} {name}{state}"),
                cx.listener(move |v, _, w, cx| {
                    w.focus(&v.focus, cx);
                    v.switch(id, cx)
                }),
            ));
        }
        if self.session.is_some() {
            tabs = tabs.child(action(
                "close-session",
                "Close session",
                cx.listener(|v, _, w, cx| v.close_active(w, cx)),
            ));
        }
        bar.child(tabs)
    }
}
