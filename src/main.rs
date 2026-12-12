#![windows_subsystem = "windows"]
mod art;
mod browser;
mod attention;
mod changes;
mod chat;
mod chat_image;
mod chat_view;
mod dialog;
mod document;
mod chrome;
mod explorer;
mod file_icons;
mod files;
mod input;
mod installer;
mod panes;
mod paste;
mod patch_view;
mod modal;
mod keys;
mod repository;
mod resource_panel;
mod quota;
mod resources;
mod review;
mod search;
mod session;
mod settings;
mod shell;
mod surface;
mod tabs;
mod theme;
mod update_notice;
mod updater;
mod usage;
mod run;
mod workspace;
mod worktrees;
#[cfg(windows)]
mod title_bar;
use alacritty_terminal::term::TermMode;
use gpui::{prelude::*, *};
use gpui_kit::component::color_picker::ColorPickerState;
use session::{Session, Size};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
};
actions!(terminal, [ForwardTab, BackwardTab, NewPowerShellTab, ToggleSettings, RunProject, SplitRight, SplitDown]);

const TOOLS: &[(&str, &str)] = &[
    ("PowerShell", "pwsh"),
    ("Codex", "codex"),
    ("Claude Code", "claude"),
    ("Oh My Pi", "omp"),
    ("OpenCode", "opencode2"),
];

fn is_agent_tool(tool: &str) -> bool {
    TOOLS.iter().any(|&(name, command)| name == tool && chat::Agent::for_command(command).is_some())
}

#[derive(Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
enum InspectorMode {
    #[default]
    Files,
    Git,
    Split,
}

struct Phoenix {
    browser: Option<std::rc::Rc<browser::Browser>>,
    focus: FocusHandle,
    /// The pane whose program was last told it has keyboard focus.
    focused_terminal: Option<u64>,
    directory: PathBuf,
    workspace_focus: FocusHandle,
    size: Size,
    composing: input::TerminalComposition,
    /// Width of one terminal cell, the same in every pane.
    advance: f32,
    terminal_links: surface::TerminalLinks,
    terminal_drag: Option<surface::TerminalDrag>,
    /// Wheel motion accumulated per pane.
    wheel: surface::WheelAccumulator,
    /// Visible terminal cells copied each frame, kept to reuse the allocation.
    terminal_frame: Vec<alacritty_terminal::grid::Indexed<alacritty_terminal::term::cell::Cell>>,
    prefs: workspace::Profile,
    tabs: Vec<tabs::Tab>,
    parked: BTreeMap<PathBuf, tabs::ProjectTabs>,
    active: u64,
    next: u64,
    /// The preferences page replaces the center panel's content while open.
    settings: bool,
    /// The preferences section shown, kept while the app runs.
    settings_tab: settings::SettingsTab,
    settings_scroll: [ScrollHandle; 4],
    font_picker: settings::fonts::FontPicker,
    accent_pickers: Option<[Entity<ColorPickerState>; 2]>,
    /// One color picker per listed project, behind its swatch in the rail.
    project_pickers: HashMap<PathBuf, Entity<ColorPickerState>>,
    workspace_rail: Entity<workspace::WorkspacePart>,
    terminal_surface: Entity<workspace::WorkspacePart>,
    footer_popover: Option<resources::FooterPopover>,
    /// Subscription limits of the agents, measured in the background.
    quotas: quota::Quotas,
    /// Installed PowerShell families, read on demand in Terminal preferences.
    shells: Option<Vec<shell::Installed>>,
    settings_shell_survey: Option<Task<()>>,
    notice: String,
    update_notice: update_notice::UpdateNotice,
    review: Option<Entity<review::Review>>,
    parked_reviews: HashMap<PathBuf, Entity<review::Review>>,
    git_results: HashMap<PathBuf, String>,
    explorer: Option<Entity<explorer::Explorer>>,
    context_folder: Option<PathBuf>,
    show_nav: Option<bool>,
    show_inspector: Option<bool>,
    /// Share of the available inspector space given to Files, kept only in this window.
    inspector_files_share: f32,
    /// Projects whose worktrees are hidden in the rail; the rest show them.
    collapsed_projects: HashSet<PathBuf>,
    /// Workspaces whose projects are hidden in the rail, by name.
    collapsed_workspaces: HashSet<String>,
    /// The open "Criar worktree" dialog.
    creator: Option<worktrees::Creator>,
    /// Last worktree listing per project, or why Git could not list it.
    project_trees: HashMap<PathBuf, worktrees::ProjectListing>,
    launcher_open: bool,
    /// Whether the terminal held keyboard focus when the window was last deactivated.
    terminal_focus_on_return: bool,
    removing: Option<PathBuf>,
    /// The last run of a project's run configuration, by the folder it ran in.
    runs: HashMap<PathBuf, run::Run>,
    /// The project search tab used last; the search opens on it again.
    search_scope: search::Scope,
}
impl Phoenix {
    fn launch(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        self.launch_mode(index, self.prefs.agent_chat, w, cx);
    }

    /// Whether the open folder is a worktree being removed; nothing new may start in it.
    pub(crate) fn removing_here(&mut self, cx: &mut Context<Self>) -> bool {
        let removing = self.removing.as_ref().is_some_and(|p| {
            self.directory
                .ancestors()
                .any(|a| same_file::is_same_file(a, p).unwrap_or(true))
        });
        if removing {
            self.notice = "Aguarde a remoção da worktree.".into();
            cx.notify();
        }
        removing
    }

    /// The executable for `TOOLS[index]`, and a notice when PowerShell fell back to the
    /// other family.
    pub(crate) fn program(&self, index: usize) -> (std::ffi::OsString, Option<String>) {
        let (_, default) = TOOLS[index];
        match &self.prefs.programs[index] {
            Some(path) => (path.clone().into(), None),
            // The PowerShell tab follows the chosen family, found again at every launch.
            None if index == 0 => match shell::resolve(self.prefs.powershell) {
                Some((family, exe)) => {
                    let fallback = self.prefs.powershell.filter(|c| *c != family).map(|chosen| {
                        format!("{} não foi encontrado; usando {}.", chosen.title(), family.title())
                    });
                    (exe.into(), fallback)
                }
                None => (default.into(), None),
            },
            None => (default.into(), None),
        }
    }

    fn launch_mode(&mut self, index: usize, chat: bool, w: &mut Window, cx: &mut Context<Self>) {
        self.start_agent_or_shell(index, chat, None, w, cx);
    }

    fn start_agent_or_shell(&mut self, index: usize, chat: bool, resume: Option<&str>, w: &mut Window, cx: &mut Context<Self>) -> Option<u64> {
        if self.removing_here(cx) {
            return None;
        }
        let (name, default) = TOOLS[index];
        let (program, fallback) = self.program(index);
        let agent = chat::Agent::for_command(default);
        let full_access = self.prefs.has_full_access(default);
        if chat && let Some(agent) = agent {
            // The preference is terminal-only when the agent has no native chat mode for it.
            let opened = chat::ChatSession::open_resuming(
                agent, &program, &self.directory, full_access && agent.supports_full_chat(), resume.map(str::to_owned),
            );
            match opened {
                Ok(session) => {
                    let view = cx.new(|cx| chat_view::ChatView::new(name, session, w, cx));
                    let closed = cx.subscribe_in(&view, w, move |v, source, event: &chat_view::ChatLifecycle, w, cx| {
                        match event {
                            chat_view::ChatLifecycle::Closed => cx.notify(),
                            chat_view::ChatLifecycle::RecoverDraft if v.active_chat() == Some(source) => {
                                v.launch_mode(index, true, w, cx);
                                if let Some(target) = v.active_chat().filter(|target| *target != source) {
                                    source.update(cx, |s, cx| s.recover_draft_into(target, w, cx));
                                }
                            }
                            chat_view::ChatLifecycle::RecoverDraft => {}
                        }
                    });
                    let access = cx.subscribe_in(&view, w, move |v, source, event: &chat_view::ChangeAccess, w, cx| {
                        if v.active_chat() == Some(&source) {
                            v.change_agent_access(index, event.0, true, w, cx);
                        }
                    });
                    let cwd = self.directory.clone();
                    let limits = cx.subscribe(&view, move |v, _, event: &chat_view::LiveLimits, cx| {
                        v.limits_live(event.0, &event.1, &cwd, cx);
                    });
                    self.next += 1;
                    self.tabs.push(tabs::Tab {
                        id: self.next,
                        content: tabs::Content::Chat { tool: name, view, _closed: closed, _access: access, _limits: limits },
                    });
                    self.activate_tab(self.next, w, cx);
                    return Some(self.next);
                }
                Err(error) => self.notice = format!("{name}: {error:#}"),
            }
            cx.notify();
            return None;
        }
        let size = self.size;
        let history = self.prefs.terminal_history;
        let opened = if self.prefs.resume_agents && let Some(agent) = agent {
            Session::open_agent(&program, &self.directory, size, agent, full_access, history, resume)
        } else {
            Session::open(&program, &self.directory, size, agent.filter(|_| full_access), history)
        };
        match opened {
            Ok(session) => {
                self.next += 1;
                let id = self.next;
                self.watch_terminal(id, name, &session, true, w, cx);
                self.tabs.push(tabs::Tab::terminal(id, name, session, size));
                self.activate_tab(id, w, cx);
                if let Some(message) = fallback { self.notice = message; }
                return Some(id);
            }
            Err(error) => {
                self.notice = format!("{name}: {error:#}. Check CLI paths or the project folder.")
            }
        }
        cx.notify();
        None
    }

    /// Repaint pane `id` as its terminal changes. With `alert`, an unattended exit or a
    /// bell asks for the user's attention.
    pub(crate) fn watch_terminal(
        &self, id: u64, name: &'static str, session: &Session, alert: bool,
        w: &mut Window, cx: &mut Context<Self>,
    ) {
        let updates = session.updates.clone();
        let exit = session.exit.clone();
        let bell = session.bell.clone();
        cx.spawn_in(w, async move |this, cx| {
            let mut announced_exit = false;
            while updates.recv().await.is_ok() {
                if this
                    .update_in(cx, |v, window, cx| {
                        let visible = !v.settings && !v.launcher_open
                            && v.current_terminal().is_some_and(|t| t.pane(id).is_some());
                        let just_exited = !announced_exit && exit.lock().unwrap().is_some();
                        announced_exit |= just_exited;
                        let rang = bell.swap(false, std::sync::atomic::Ordering::Relaxed);
                        if alert && (just_exited || rang) && v.find_pane(id).is_some() {
                            // Closing a tab or pane stops its process; that is not an unattended exit.
                            let event = if just_exited { attention::Attention::Exited } else { attention::Attention::Bell };
                            attention::notify(window, name, event);
                        }
                        if visible || just_exited {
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
    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            return;
        }
        let k = &event.keystroke;
        let m = &k.modifiers;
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
        match text {
            Some(text) => paste::TerminalText::Clipboard(text).deliver(self, s, window, cx),
            // Unhandled clipboard formats leave the shortcut to the foreground program.
            None => match keys::encode(k, event.prefer_character_input) {
                Some(bytes) => s.send(bytes),
                None => return,
            },
        }
        cx.stop_propagation();
    }
}
impl Render for Phoenix {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hover_link(window.mouse_position(), window.modifiers().control, cx);
        self.render_workspace(window, cx)
            .track_focus(&self.workspace_focus)
            .capture_any_mouse_down(cx.listener(|v, _, w, _| {
                if v.browser.is_some() { browser::Browser::focus_host(w); }
            }))
            .capture_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" && v.browser.as_ref().is_some_and(|b| b.cancel_selection()) {
                    cx.stop_propagation(); cx.notify();
                }
            }))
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
                if !modal::is_open(cx) && v.creator.is_none() && v.footer_popover.is_none() {
                    v.toggle_settings(w, cx);
                }
            }))
            .capture_action(cx.listener(|v, _: &RunProject, w, cx| {
                if !modal::is_open(cx) && v.creator.is_none() && v.footer_popover.is_none() {
                    v.run_project(w, cx);
                }
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|v, _: &search::ToggleSearch, w, cx| {
                v.toggle_search(w, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|v, _: &NewPowerShellTab, w, cx| {
                if modal::is_open(cx) || v.creator.is_some() || v.footer_popover.is_some() {
                    cx.stop_propagation();
                    return;
                }
                v.launch(0, w, cx);
                cx.stop_propagation();
            }))
    }
}
fn main() {
    session::initialize_environment();
    gpui_platform::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(modal::Modal::default());
            let loaded = workspace::Profile::load();
            let notice = loaded.as_ref().err()
                .map(|error| format!("Preferências indisponíveis: {error}"))
                .unwrap_or_default();
            let prefs = loaded.unwrap_or_default();
            prefs.apply_appearance(cx);
            let font_picker = settings::fonts::init(&prefs.ui_font, cx);
            cx.bind_keys([
                // Inside the terminal Ctrl+T belongs to the program; Ctrl+Shift+T works anywhere.
                KeyBinding::new("ctrl-t", NewPowerShellTab, Some("!PhoenixTerminal")),
                KeyBinding::new("ctrl-shift-t", NewPowerShellTab, None),
                KeyBinding::new("ctrl-,", ToggleSettings, None),
                KeyBinding::new("f1", RunProject, None),
                KeyBinding::new("ctrl-s", document::SaveDocument, Some("PhoenixDocument")),
                KeyBinding::new("tab", ForwardTab, Some("PhoenixTerminal")),
                KeyBinding::new("shift-tab", BackwardTab, Some("PhoenixTerminal")),
                // Orca's split chords, with Ctrl for Cmd.
                KeyBinding::new("ctrl-\\", SplitRight, Some("PhoenixTerminal")),
                KeyBinding::new("ctrl-shift-\\", SplitDown, Some("PhoenixTerminal")),
                KeyBinding::new("ctrl-|", SplitDown, Some("PhoenixTerminal")),
            ]);
            search::bind_keys(cx);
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
            gpui_kit::open_window(options, cx, move |window, cx| {
                window.set_window_title("Phoenix IDE");
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    let workspace_focus = cx.focus_handle();
                    window.focus(&workspace_focus, cx);
                    cx.on_focus(&focus, window, |v: &mut Phoenix, w, cx| v.sync_terminal_focus(w, cx)).detach();
                    cx.on_blur(&focus, window, |v: &mut Phoenix, w, cx| v.sync_terminal_focus(w, cx)).detach();
                    cx.observe_window_bounds(window, |v: &mut Phoenix, _, _| {
                        if let Some(browser) = &v.browser { browser.parent_moved(); }
                    }).detach();
                    let weak: WeakEntity<Phoenix> = cx.weak_entity();
                    window.on_window_should_close(cx, move |w, cx| {
                        weak.upgrade()
                            .is_none_or(|e| e.update(cx, |v, cx| v.may_exit(w, cx)))
                    });
                    // Worktrees created or removed outside the IDE show up on return.
                    cx.observe_window_activation(window, |v: &mut Phoenix, w, cx| {
                        if w.is_window_active() {
                            v.restore_terminal_focus(w, cx);
                            v.load_all_trees(cx);
                            v.limits_activated(cx);
                        } else {
                            v.terminal_focus_on_return = v.focus.is_focused(w);
                        }
                        v.sync_terminal_focus(w, cx);
                    })
                    .detach();
                    let quotas = quota::Quotas::new([prefs.claude_limits, prefs.codex_limits]);
                    let owner = cx.entity();
                    let workspace_rail = cx.new(|cx| workspace::WorkspacePart::new(&owner, Phoenix::workspace_bar, cx));
                    let terminal_surface = cx.new(|cx| workspace::WorkspacePart::new(&owner, |v, w, cx| v.surface(w, cx), cx));
                    let mut phoenix = Phoenix {
                        browser: None,
                        focus,
                        focused_terminal: None,
                        terminal_focus_on_return: false,
                        workspace_focus,
                        removing: None,
                        runs: HashMap::new(),
                        search_scope: search::Scope::default(),
                        directory: prefs
                            .current
                            .clone()
                            .unwrap_or_else(|| std::env::current_dir().unwrap_or_default()),
                        prefs,
                        review: None,
                        parked_reviews: HashMap::new(),
                        git_results: HashMap::new(),
                        explorer: None,
                        context_folder: None,
                        show_nav: None,
                        show_inspector: None,
                        inspector_files_share: 0.5,
                        collapsed_projects: HashSet::new(),
                        collapsed_workspaces: HashSet::new(),
                        creator: None,
                        project_trees: HashMap::new(),
                        launcher_open: false,
                        tabs: Vec::new(),
                        parked: BTreeMap::new(),
                        active: 0,
                        next: 0,
                        settings: false,
                        settings_tab: settings::SettingsTab::default(),
                        settings_scroll: std::array::from_fn(|_| ScrollHandle::new()),
                        font_picker,
                        accent_pickers: None,
                        workspace_rail,
                        terminal_surface,
                        footer_popover: None,
                        quotas,
                        shells: None,
                        settings_shell_survey: None,
                        notice,
                        update_notice: Default::default(),
                        size: Size(80, 24),
                        composing: Default::default(),
                        project_pickers: HashMap::new(),
                        advance: 8.,
                        terminal_links: surface::TerminalLinks::default(),
                        terminal_drag: None,
                        wheel: Default::default(),
                        terminal_frame: Vec::new(),
                    };
                    phoenix.load_all_trees(cx);
                    phoenix.check_for_update(cx);
                    phoenix.start_limits(window, cx);
                    if phoenix.prefs.resume_agents && phoenix.prefs.pending_agents.contains_key(&phoenix.directory) {
                        cx.defer_in(window, |v, w, cx| v.resume_current(w, cx));
                    }
                    phoenix
                })
            })
            .expect("open Phoenix window");
            cx.activate(true);
        });
}
