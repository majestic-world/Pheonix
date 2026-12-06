#![windows_subsystem = "windows"]
mod changes;
mod document;
mod chrome;
mod explorer;
mod files;
mod input;
mod patch_view;
mod modal;
mod repository;
mod review;
mod session;
mod surface;
mod tabs;
mod theme;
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
actions!(terminal, [ForwardTab, BackwardTab, NewPowerShellTab]);

const TOOLS: [(&str, &str); 4] = [
    ("PowerShell", "pwsh"),
    ("Codex", "codex"),
    ("Claude Code", "claude"),
    ("Oh My Pi", "omp"),
];
struct Phoenix {
    focus: FocusHandle,
    directory: PathBuf,
    workspace_focus: FocusHandle,
    size: Size,
    composing: String,
    origin: Point<Pixels>,
    advance: f32,
    prefs: workspace::Preferences,
    tabs: Vec<tabs::Tab>,
    parked: BTreeMap<PathBuf, tabs::ProjectTabs>,
    active: u64,
    next: u64,
    settings: bool,
    notice: String,
    review: Option<Entity<review::Review>>,
    explorer: Option<Entity<explorer::Explorer>>,
    context_folder: Option<PathBuf>,
    git_tab: bool,
    show_nav: Option<bool>,
    show_inspector: Option<bool>,
    /// Projects whose worktrees are listed in the rail.
    expanded_projects: HashSet<PathBuf>,
    /// Last worktree listing per expanded project, or why Git could not list it.
    project_trees: HashMap<PathBuf, Result<Vec<worktrees::Tree>, String>>,
    launcher_open: bool,
    removing: Option<PathBuf>,
}
impl Phoenix {
    fn launch(&mut self, index: usize, cx: &mut Context<Self>) {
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
        let program = self.prefs.programs[index]
            .as_ref()
            .map(|p| p.as_os_str())
            .unwrap_or(default.as_ref());
        let opened = Session::open(program, &self.directory, self.size);
        self.notice.clear();
        match opened {
            Ok(session) => {
                self.launcher_open = false;
                self.composing.clear();
                self.next += 1;
                let id = self.next;
                self.active = id;
                let updates = session.updates.clone();
                let exit = session.exit.clone();
                self.tabs.push(tabs::Tab::terminal(id, name, session));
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
        if event.prefer_character_input && k.key_char.is_some() {
            return;
        }
        if k.modifiers.control
            && let Some(i) = ["1", "2", "3", "4"].iter().position(|v| *v == k.key)
        {
            self.launch(i, cx);
            return;
        }
        let Some(s) = self.session() else {
            return;
        };
        if k.modifiers.control && k.modifiers.shift && k.key == "c" {
            if let Some(text) = s.grid.lock().unwrap().selection_to_string() {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
            }
            cx.stop_propagation();
            return;
        }
        let mode = *s.grid.lock().unwrap().mode();
        let text = if k.modifiers.control && k.key == "v" {
            let Some(mut text) = cx.read_from_clipboard().and_then(|i| i.text()) else {
                return;
            };
            text = text.replace("\r\n", "\n");
            if mode.contains(TermMode::BRACKETED_PASTE) {
                format!("\x1b[200~{}\x1b[201~", text.replace('\x1b', ""))
            } else {
                text.replace('\n', "\r")
            }
        } else if k.modifiers.control
            && !k.modifiers.alt
            && k.key.len() == 1
            && k.key.as_bytes()[0].is_ascii_alphabetic()
        {
            char::from(k.key.as_bytes()[0].to_ascii_uppercase() - 64).to_string()
        } else {
            match k.key.as_str() {
                "enter" => "\r".into(),
                "backspace" => "\x7f".into(),
                "escape" => "\x1b".into(),
                "delete" => "\x1b[3~".into(),
                "home" => "\x1b[H".into(),
                "end" => "\x1b[F".into(),
                "pageup" => "\x1b[5~".into(),
                "pagedown" => "\x1b[6~".into(),
                "up" | "down" | "right" | "left" => format!(
                    "\x1b{}{}",
                    if mode.contains(TermMode::APP_CURSOR) {
                        'O'
                    } else {
                        '['
                    },
                    match k.key.as_str() {
                        "up" => 'A',
                        "down" => 'B',
                        "right" => 'C',
                        _ => 'D',
                    }
                ),
                _ => return,
            }
        };
        s.send(text.into_bytes());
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
                    && let Some(index) = ["1", "2", "3", "4"].iter().position(|key| *key == k.key)
                {
                    v.launch(index, cx);
                    if v.session().is_some() && !v.launcher_open {
                        w.focus(&v.focus, cx);
                    }
                    cx.stop_propagation();
                }
            }))
            .capture_action(cx.listener(|v, _: &NewPowerShellTab, w, cx| {
                if modal::is_open(cx) {
                    cx.stop_propagation();
                    return;
                }
                v.launch(0, cx);
                if v.session().is_some() && !v.launcher_open {
                    w.focus(&v.focus, cx);
                }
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
                KeyBinding::new("ctrl-t", NewPowerShellTab, None),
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
                    Phoenix {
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
                        git_tab: false,
                        show_nav: None,
                        show_inspector: None,
                        expanded_projects: HashSet::new(),
                        project_trees: HashMap::new(),
                        launcher_open: false,
                        tabs: Vec::new(),
                        parked: BTreeMap::new(),
                        active: 0,
                        next: 0,
                        settings: false,
                        notice,
                        size: Size(80, 24),
                        composing: String::new(),
                        origin: Point::default(),
                        advance: 8.,
                    }
                })
            })
            .expect("open Phoenix window");
            cx.activate(true);
        });
}
