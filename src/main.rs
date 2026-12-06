#![windows_subsystem = "windows"]
mod art;
mod changes;
mod chat;
mod chat_image;
mod chat_view;
mod document;
mod chrome;
mod explorer;
mod files;
mod input;
mod paste;
mod patch_view;
mod modal;
mod keys;
mod repository;
mod resource_panel;
mod resources;
mod review;
mod session;
mod settings;
mod shell;
mod surface;
mod tabs;
mod theme;
mod usage;
mod workspace;
mod worktrees;
#[cfg(windows)]
mod title_bar;
use alacritty_terminal::grid::Scroll;
use alacritty_terminal::term::TermMode;
use gpui::{prelude::*, *};
use session::{Session, Size};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};
use theme::{ACCENT, LINE, MUTED, PANEL, RAISED, TEXT, UI_FONT, UI_FONT_FILES};
actions!(terminal, [ForwardTab, BackwardTab, NewPowerShellTab, ToggleSettings]);

const TOOLS: &[(&str, &str)] = &[
    ("PowerShell", "pwsh"),
    ("Codex", "codex"),
    ("Claude Code", "claude"),
    ("Oh My Pi", "omp"),
    ("OpenCode", "opencode2"),
];

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum InspectorMode {
    #[default]
    Files,
    Git,
    Split,
}

struct Phoenix {
    focus: FocusHandle,
    directory: PathBuf,
    workspace_focus: FocusHandle,
    size: Size,
    composing: String,
    origin: Point<Pixels>,
    advance: f32,
    /// The file or folder path under the pointer while Ctrl is held.
    link: Option<surface::Link>,
    /// The tab and cell `link` was last looked up for.
    link_cell: Option<(u64, alacritty_terminal::index::Point)>,
    prefs: workspace::Preferences,
    tabs: Vec<tabs::Tab>,
    parked: BTreeMap<PathBuf, tabs::ProjectTabs>,
    active: u64,
    next: u64,
    /// The preferences page replaces the center panel's content while open.
    settings: bool,
    resources: Option<resources::ResourcePopover>,
    /// Installed PowerShell families, read while the preferences page is open.
    shells: Option<Vec<shell::Installed>>,
    notice: String,
    review: Option<Entity<review::Review>>,
    explorer: Option<Entity<explorer::Explorer>>,
    context_folder: Option<PathBuf>,
    show_nav: Option<bool>,
    show_inspector: Option<bool>,
    /// Projects whose worktrees are hidden in the rail; the rest show them.
    collapsed_projects: HashSet<PathBuf>,
    /// The open "Criar worktree" dialog.
    creator: Option<worktrees::Creator>,
    /// Last worktree listing per project, or why Git could not list it.
    project_trees: HashMap<PathBuf, Result<Vec<worktrees::Tree>, String>>,
    launcher_open: bool,
    removing: Option<PathBuf>,
}
impl Phoenix {
    fn launch(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.launch_mode(index, self.prefs.agent_chat, w, cx);
    }

    fn launch_mode(&mut self, index: usize, chat: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.removing.as_ref().is_some_and(|p| {
            self.directory
                .ancestors()
                .any(|a| same_file::is_same_file(a, p).unwrap_or(true))
        }) {
            self.notice = "Worktree removal in progress".into();
            cx.notify();
            return;
        }
        let (name, default) = TOOLS[index];
        let mut fallback = None;
        let program: std::ffi::OsString = match &self.prefs.programs[index] {
            Some(path) => path.clone().into(),
            // The PowerShell tab follows the chosen family, found again at every launch.
            None if index == 0 => match shell::resolve(self.prefs.powershell) {
                Some((family, exe)) => {
                    if let Some(chosen) = self.prefs.powershell.filter(|c| *c != family) {
                        fallback = Some(format!(
                            "{} não foi encontrado; usando {}.",
                            chosen.title(),
                            family.title()
                        ));
                    }
                    exe.into()
                }
                None => default.into(),
            },
            None => default.into(),
        };
        let agent = chat::Agent::for_command(default);
        let full_access = self.prefs.full_access_agents.contains(default);
        if chat && let Some(agent) = agent {
            // The preference is terminal-only when the agent has no native chat mode for it.
            match chat::ChatSession::open(agent, &program, &self.directory, full_access && agent.supports_full_chat()) {
                Ok(session) => {
                    let view = cx.new(|cx| chat_view::ChatView::new(name, session, w, cx));
                    let closed = cx.subscribe(&view, |_, _, _: &chat_view::ChatClosed, cx| cx.notify());
                    let access = cx.subscribe_in(&view, w, move |v, source, event: &chat_view::ChangeAccess, w, cx| {
                        if v.active_chat() == Some(&source) {
                            v.change_agent_access(index, event.0, true, w, cx);
                        }
                    });
                    self.next += 1;
                    self.tabs.push(tabs::Tab {
                        id: self.next,
                        content: tabs::Content::Chat { tool: name, view, _closed: closed, _access: access },
                    });
                    self.activate_tab(self.next, w, cx);
                }
                Err(error) => self.notice = format!("{name}: {error:#}"),
            }
            cx.notify();
            return;
        }
        let opened = Session::open(&program, &self.directory, self.size, agent.filter(|_| full_access));
        self.notice = fallback.unwrap_or_default();
        match opened {
            Ok(session) => {
                self.launcher_open = false;
                self.settings = false;
                self.composing.clear();
                self.next += 1;
                let id = self.next;
                self.active = id;
                let updates = session.updates.clone();
                let exit = session.exit.clone();
                self.tabs.push(tabs::Tab::terminal(id, name, session));
                w.focus(&self.focus, cx);
                cx.spawn(async move |this, cx| {
                    while updates.recv().await.is_ok() {
                        if this
                            .update(cx, |v, cx| {
                                if v.active == id || exit.lock().unwrap().is_some() {
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => {
                self.notice = format!("{name}: {error:#}. Check CLI paths or the project folder.")
            }
        }
        cx.notify();
    }
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return;
        }
        let k = &event.keystroke;
        let m = &k.modifiers;
        // Plain and AltGr characters arrive as text input; Ctrl or Alt combinations are keys.
        if event.prefer_character_input && k.key_char.is_some() && m.control == m.alt {
            return;
        }
        if m.control
            && !m.alt
            && !m.shift
            && let Ok(number) = k.key.parse::<usize>()
            && (1..=TOOLS.len()).contains(&number)
        {
            self.launch(number - 1, window, cx);
            return;
        }
        let Some(s) = self.session() else {
            return;
        };
        let copy = m.control && !m.alt && k.key == "c";
        let selection = copy.then(|| s.grid.lock().unwrap().selection_to_string()).flatten();
        if copy && (m.shift || selection.is_some()) {
            // Like Windows Terminal: Ctrl+C copies a selection, otherwise it interrupts.
            if let Some(text) = selection {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            s.grid.lock().unwrap().selection = None;
            cx.notify();
            cx.stop_propagation();
            return;
        }
        let paste = (m.control && !m.alt && k.key == "v") || (m.shift && k.key == "insert");
        let clipboard = paste.then(|| cx.read_from_clipboard()).flatten();
        let text = clipboard.as_ref().and_then(ClipboardItem::text);
        if text.is_none()
            && let Some(image) = clipboard.into_iter().flat_map(ClipboardItem::into_entries)
                .find_map(|entry| match entry {
                    ClipboardEntry::Image(image) => Some(image),
                    _ => None,
                })
        {
            match s.paste_image(image) {
                Ok(errors) => cx.spawn(async move |this, cx| {
                    if let Ok(error) = errors.recv().await {
                        let _ = this.update(cx, |v, cx| {
                            v.notice = format!("Não foi possível colar a imagem: {error}");
                            cx.notify();
                        });
                    }
                }).detach(),
                Err(error) => {
                    self.notice = format!("Não foi possível colar a imagem: {error}");
                    cx.notify();
                }
            }
            cx.stop_propagation();
            return;
        }
        let bytes = match text {
            Some(text) => {
                let text = text.replace("\r\n", "\n");
                let mode = *s.grid.lock().unwrap().mode();
                if mode.contains(TermMode::BRACKETED_PASTE) {
                    format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', "")).into_bytes()
                } else {
                    text.replace('\n', "\r").into_bytes()
                }
            }
            // Unhandled clipboard formats leave the shortcut to the foreground program.
            None => match keys::encode(k) {
                Some(bytes) => bytes,
                None => return,
            },
        };
        s.send(bytes);
        cx.stop_propagation();
    }
}
impl Render for Phoenix {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_workspace(window, cx)
            .track_focus(&self.workspace_focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let k = &e.keystroke;
                if v.workspace_focus.is_focused(w)
                    && (v.active == 0 || v.launcher_open)
                    && k.modifiers.control
                    && !k.modifiers.alt
                    && !k.modifiers.shift
                    && let Ok(number) = k.key.parse::<usize>()
                    && (1..=TOOLS.len()).contains(&number)
                {
                    v.launch(number - 1, w, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|v, _: &ToggleSettings, w, cx| {
                if !modal::is_open(cx) && v.creator.is_none() && v.resources.is_none() {
                    v.toggle_settings(w, cx);
                }
            }))
            .capture_action(cx.listener(|v, _: &NewPowerShellTab, w, cx| {
                if modal::is_open(cx) || v.creator.is_some() || v.resources.is_some() {
                    cx.stop_propagation();
                    return;
                }
                v.launch(0, w, cx);
                cx.stop_propagation();
            }))
    }
}
fn main() {
    gpui_platform::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(modal::Modal::default());
            cx.text_system()
                .add_fonts(UI_FONT_FILES.map(Cow::Borrowed).into())
                .expect("register embedded Inter fonts");
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
            gpui_kit::component::Theme::update(cx, |t| {
                t.font_family = UI_FONT.into();
                t.radius = px(7.);
                t.background = rgb(PANEL).into();
                t.foreground = rgb(TEXT).into();
                t.muted = rgb(RAISED).into();
                t.muted_foreground = rgb(MUTED).into();
                t.border = rgb(LINE).into();
                t.input = rgb(0x2e2f37).into();
                // Focused fields only brighten their border; no accent halo.
                t.ring = rgb(0x4a4c58).into();
                t.focus_ring = false;
                t.selection = rgba(0xb8aaef38).into();
                t.popover = rgb(RAISED).into();
                t.popover_foreground = rgb(TEXT).into();
                t.list_hover = rgb(RAISED).into();
                t.primary = rgb(ACCENT).into();
                t.primary_foreground = rgb(PANEL).into();
            });
            cx.bind_keys([
                // Inside the terminal Ctrl+T belongs to the program; Ctrl+Shift+T works anywhere.
                KeyBinding::new("ctrl-t", NewPowerShellTab, Some("!PhoenixTerminal")),
                KeyBinding::new("ctrl-shift-t", NewPowerShellTab, None),
                KeyBinding::new("ctrl-,", ToggleSettings, None),
                KeyBinding::new("ctrl-s", document::SaveDocument, Some("PhoenixDocument")),
                KeyBinding::new("tab", ForwardTab, Some("PhoenixTerminal")),
                KeyBinding::new("shift-tab", BackwardTab, Some("PhoenixTerminal")),
            ]);
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let options = WindowOptions {
                // The caption is drawn by title_bar.rs.
                #[cfg(windows)]
                titlebar: Some(TitlebarOptions {
                    title: Some("Phoenix IDE".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                window.set_window_title("Phoenix IDE");
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    let workspace_focus = cx.focus_handle();
                    window.focus(&workspace_focus, cx);
                    let loaded = workspace::Preferences::load();
                    let notice = loaded
                        .as_ref()
                        .err()
                        .map(|e| format!("Preferences unavailable: {e}"))
                        .unwrap_or_default();
                    let prefs = loaded.unwrap_or_default();
                    let weak: WeakEntity<Phoenix> = cx.weak_entity();
                    window.on_window_should_close(cx, move |w, cx| {
                        weak.upgrade()
                            .is_none_or(|e| e.update(cx, |v, cx| v.may_exit(w, cx)))
                    });
                    // Worktrees created or removed outside the IDE show up on return.
                    cx.observe_window_activation(window, |v: &mut Phoenix, w, cx| {
                        if w.is_window_active() {
                            v.load_all_trees(cx);
                        }
                    })
                    .detach();
                    let mut phoenix = Phoenix {
                        focus,
                        workspace_focus,
                        removing: None,
                        directory: prefs
                            .current
                            .clone()
                            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
                        prefs,
                        review: None,
                        explorer: None,
                        context_folder: None,
                        show_nav: None,
                        show_inspector: None,
                        collapsed_projects: HashSet::new(),
                        creator: None,
                        project_trees: HashMap::new(),
                        launcher_open: false,
                        tabs: Vec::new(),
                        parked: BTreeMap::new(),
                        active: 0,
                        next: 0,
                        settings: false,
                        resources: None,
                        shells: None,
                        notice,
                        size: Size(80, 24),
                        composing: String::new(),
                        origin: Point::default(),
                        advance: 8.,
                        link: None,
                        link_cell: None,
                    };
                    phoenix.load_all_trees(cx);
                    phoenix
                })
            })
            .expect("open Phoenix window");
            cx.activate(true);
        });
}
