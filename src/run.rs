//! Run configurations, like an IDE's Run button: per project, a tool (Make, Cargo, npm,
//! Gradle…) and its task. F1 or the bug button runs the active one in a hidden
//! PowerShell whose terminal opens as a tab of its own without taking focus. Running
//! again stops the last run first, with the whole process tree it started.
use crate::{
    Phoenix, Session,
    chat::process::Job,
    modal, shell,
    tabs::{Content, Tab},
    theme::palette,
    workspace::{Entry, menu_entry},
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    IndexPath,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt, PopupMenu},
    searchable_list::SearchableVec,
    select::{Select, SelectEvent, SelectState},
    tooltip::Tooltip,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

/// The tool name of a run's terminal tab.
pub(crate) const TAB: &str = "Executar";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunTool {
    Make,
    Cargo,
    Npm,
    Gradle,
    Maven,
    Ant,
    /// Any PowerShell command line.
    Command,
}

impl RunTool {
    const ALL: [Self; 7] = [Self::Make, Self::Cargo, Self::Npm, Self::Gradle, Self::Maven, Self::Ant, Self::Command];

    fn title(self) -> &'static str {
        match self {
            Self::Make => "Make",
            Self::Cargo => "Cargo",
            Self::Npm => "npm",
            Self::Gradle => "Gradle",
            Self::Maven => "Maven",
            Self::Ant => "Ant",
            Self::Command => "Comando do PowerShell",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::Make => "Alvo, ex.: run (vazio usa o padrão)",
            Self::Cargo => "Ex.: run --release",
            Self::Npm => "Script, ex.: dev",
            Self::Gradle => "Tarefa, ex.: run",
            Self::Maven => "Objetivo, ex.: package",
            Self::Ant => "Alvo (vazio usa o padrão)",
            Self::Command => "Ex.: make run",
        }
    }

    /// Make and Ant fall back to the default target; the others need a task.
    fn needs_task(self) -> bool {
        !matches!(self, Self::Make | Self::Ant)
    }

    /// Tasks every project of this tool offers.
    fn common(self) -> &'static [&'static str] {
        match self {
            Self::Cargo => &["run", "build", "test", "run --release"],
            Self::Gradle => &["run", "build", "test", "bootRun"],
            Self::Maven => &["package", "test", "install", "spring-boot:run"],
            _ => &[],
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunConfig {
    pub name: String,
    pub tool: RunTool,
    #[serde(default)]
    pub task: String,
}

impl RunConfig {
    /// The PowerShell line that runs it; `has` tells which files the folder holds, so a
    /// Gradle or Maven wrapper wins over a global install.
    fn command_line(&self, has: impl Fn(&str) -> bool) -> String {
        let task = self.task.trim();
        let wrapper = |file: &str, global: &str| {
            if has(file) { format!(".\\{file}") } else { global.to_owned() }
        };
        let program = match self.tool {
            RunTool::Command => return task.to_owned(),
            RunTool::Make => "make".to_owned(),
            RunTool::Cargo => "cargo".to_owned(),
            RunTool::Npm => "npm run".to_owned(),
            RunTool::Gradle => wrapper("gradlew.bat", "gradle"),
            RunTool::Maven => wrapper("mvnw.cmd", "mvn"),
            RunTool::Ant => "ant".to_owned(),
        };
        if task.is_empty() { program } else { format!("{program} {task}") }
    }
}

/// A project's run configurations and the one F1 runs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunConfigs {
    pub active: Option<String>,
    pub items: Vec<RunConfig>,
}

impl RunConfigs {
    fn active(&self) -> Option<&RunConfig> {
        self.active
            .as_ref()
            .and_then(|name| self.items.iter().find(|c| &c.name == name))
            .or(self.items.first())
    }

    /// Add `config`, or replace the one named `editing`, and make it the active one.
    /// Names are unique in any letter case.
    fn save(&mut self, editing: Option<&str>, config: RunConfig) -> Result<(), &'static str> {
        let key = config.name.to_lowercase();
        if self.items.iter().any(|c| Some(c.name.as_str()) != editing && c.name.to_lowercase() == key) {
            return Err("Já existe uma configuração com esse nome.");
        }
        self.active = Some(config.name.clone());
        match editing.and_then(|old| self.items.iter_mut().find(|c| c.name == old)) {
            Some(slot) => *slot = config,
            None => self.items.push(config),
        }
        Ok(())
    }

    fn remove(&mut self, name: &str) {
        self.items.retain(|c| c.name != name);
        if self.active.as_deref() == Some(name) {
            self.active = self.items.first().map(|c| c.name.clone());
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum RunState {
    /// Building or starting: no window yet.
    Starting,
    /// A window of the run is up, or the command keeps running after showing one.
    Running,
    Finished,
    Failed(u32),
    Stopped,
}

/// The last run in a folder: its terminal tab and how it is going.
pub(crate) struct Run {
    tab: u64,
    state: RunState,
    _monitor: Task<()>,
}

/// What a folder offers to run: the tool its build files suggest and their tasks.
#[derive(Default)]
struct Detected {
    tool: Option<RunTool>,
    make: Vec<String>,
    npm: Vec<String>,
    ant: Vec<String>,
    gradle_wrapper: bool,
    maven_wrapper: bool,
}

impl Detected {
    fn read(dir: &Path) -> Self {
        let read = |name: &str| fs::read_to_string(dir.join(name)).ok();
        let exists = |name: &str| dir.join(name).is_file();
        let makefile = ["Makefile", "makefile", "GNUmakefile"].into_iter().find_map(read);
        let package = read("package.json");
        let build_xml = read("build.xml");
        let gradle = ["gradlew.bat", "build.gradle", "build.gradle.kts"].into_iter().any(exists);
        let maven = exists("pom.xml");
        let tool = if makefile.is_some() {
            Some(RunTool::Make)
        } else if exists("Cargo.toml") {
            Some(RunTool::Cargo)
        } else if package.is_some() {
            Some(RunTool::Npm)
        } else if gradle {
            Some(RunTool::Gradle)
        } else if maven {
            Some(RunTool::Maven)
        } else if build_xml.is_some() {
            Some(RunTool::Ant)
        } else {
            None
        };
        Self {
            tool,
            make: makefile.as_deref().map(make_targets).unwrap_or_default(),
            npm: package.as_deref().map(npm_scripts).unwrap_or_default(),
            ant: build_xml.as_deref().map(ant_targets).unwrap_or_default(),
            gradle_wrapper: exists("gradlew.bat"),
            maven_wrapper: exists("mvnw.cmd"),
        }
    }

    fn has(&self, file: &str) -> bool {
        match file {
            "gradlew.bat" => self.gradle_wrapper,
            "mvnw.cmd" => self.maven_wrapper,
            _ => false,
        }
    }

    fn tasks(&self, tool: RunTool) -> Vec<String> {
        match tool {
            RunTool::Make => self.make.clone(),
            RunTool::Npm => self.npm.clone(),
            RunTool::Ant => self.ant.clone(),
            other => other.common().iter().map(|&t| t.to_owned()).collect(),
        }
    }
}

/// Explicit targets of a Makefile, in order; special (`.PHONY`), pattern and variable
/// lines are left out.
fn make_targets(text: &str) -> Vec<String> {
    let mut targets: Vec<String> = Vec::new();
    for line in text.lines() {
        if line.starts_with(['\t', ' ', '#', '.']) {
            continue;
        }
        let Some((head, rest)) = line.split_once(':') else { continue };
        if rest.starts_with('=') || head.contains(['=', '$', '%']) {
            continue;
        }
        for name in head.split_whitespace() {
            if !targets.iter().any(|t| t == name) {
                targets.push(name.to_owned());
            }
        }
    }
    targets
}

fn npm_scripts(text: &str) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|package| package.get("scripts")?.as_object().map(|s| s.keys().cloned().collect()))
        .unwrap_or_default()
}

fn ant_targets(text: &str) -> Vec<String> {
    text.match_indices("<target")
        .filter_map(|(at, _)| {
            let tag = &text[at..];
            let tag = &tag[..tag.find('>')?];
            let name = &tag[tag.find("name=\"")? + 6..];
            Some(name[..name.find('"')?].to_owned())
        })
        .collect()
}

impl Phoenix {
    fn run_tab_open(&self, tab: u64) -> bool {
        self.tab_groups().any(|(_, tabs)| tabs.iter().any(|t| t.id == tab))
    }

    fn run_session(&self, tab: u64) -> Option<&Session> {
        self.tab_groups().flat_map(|(_, tabs)| tabs).find(|t| t.id == tab).and_then(|t| match &t.content {
            Content::Terminal { session, .. } => Some(session),
            _ => None,
        })
    }

    /// The open folder's last run, while its tab is open.
    fn current_run(&self) -> Option<&Run> {
        self.runs.get(&self.directory).filter(|run| self.run_tab_open(run.tab))
    }

    /// F1 and the run button: run the active configuration, stopping the last run first.
    /// Without a configuration, ask for one.
    pub(crate) fn run_project(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let project = self.project_of(&self.directory);
        let Some(config) = self.prefs.run_configs.get(&project).and_then(RunConfigs::active).cloned() else {
            return self.edit_run_config(false, w, cx);
        };
        let Some((_, shell)) = shell::resolve(self.prefs.powershell) else {
            self.notice = "Executar: o PowerShell não foi encontrado.".into();
            return cx.notify();
        };
        let dir = self.directory.clone();
        let line = config.command_line(|file| dir.join(file).is_file());
        // The last run's app may hold the files this build rewrites.
        let tab = self.runs.remove(&dir).map(|run| run.tab).filter(|&id| self.tabs.iter().any(|t| t.id == id));
        if let Some(session) = tab.and_then(|id| self.run_session(id)) {
            session.job.stop();
        }
        let args = [OsStr::new("-NoLogo"), OsStr::new("-NoProfile"), OsStr::new("-Command"), OsStr::new(&line)];
        let session = match Session::run(shell.as_os_str(), &args, &dir, self.size) {
            Ok(session) => session,
            Err(error) => {
                self.notice = format!("Executar {}: {error:#}", config.name);
                return cx.notify();
            }
        };
        let (job, code) = (session.job.clone(), session.exit_code.clone());
        let id = tab.unwrap_or_else(|| {
            self.next += 1;
            self.next
        });
        self.watch_terminal(id, TAB, &session, false, w, cx);
        match self.tabs.iter_mut().find(|t| t.id == id) {
            // The last run's session goes with its content.
            Some(tab) => tab.content = Content::Terminal { tool: TAB, session },
            None => {
                self.tabs.push(Tab::terminal(id, TAB, session));
                // The run opens in the background; with no tab in view, the launcher stays.
                if self.active == 0 {
                    self.launcher_open = true;
                }
            }
        }
        let monitor = self.monitor_run(dir.clone(), id, job, code, cx);
        self.runs.insert(dir, Run { tab: id, state: RunState::Starting, _monitor: monitor });
        self.notice.clear();
        cx.notify();
    }

    /// Follow a run until it ends: a window of its processes makes it running, its exit
    /// code finishes it.
    fn monitor_run(
        &self,
        dir: PathBuf,
        tab: u64,
        job: Arc<Job>,
        code: Arc<OnceLock<u32>>,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut shown = false;
            loop {
                cx.background_executor().timer(Duration::from_millis(300)).await;
                let probe = job.clone();
                let (window, active) = cx
                    .background_spawn(async move {
                        (probe.has_visible_window().unwrap_or(false), probe.has_active_members().unwrap_or(true))
                    })
                    .await;
                shown |= window;
                let state = match code.get() {
                    Some(&failure) if failure != 0 => RunState::Failed(failure),
                    Some(_) if !active => RunState::Finished,
                    _ if shown => RunState::Running,
                    _ => RunState::Starting,
                };
                let follow = this.update(cx, |v, cx| {
                    let open = v.run_tab_open(tab);
                    let Some(run) = v.runs.get_mut(&dir).filter(|run| run.tab == tab) else { return false };
                    if !open {
                        v.runs.remove(&dir);
                        cx.notify();
                        return false;
                    }
                    if run.state == RunState::Stopped {
                        return false;
                    }
                    if run.state != state {
                        run.state = state;
                        cx.notify();
                    }
                    matches!(state, RunState::Starting | RunState::Running)
                });
                if !follow.unwrap_or(false) {
                    break;
                }
            }
        })
    }

    fn stop_run(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.current_run().map(|run| run.tab) else { return };
        if let Some(session) = self.run_session(tab) {
            session.job.stop();
        }
        if let Some(run) = self.runs.get_mut(&self.directory) {
            run.state = RunState::Stopped;
        }
        cx.notify();
    }

    fn show_run_output(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(tab) = self.current_run().map(|run| run.tab) {
            self.activate_tab(tab, w, cx);
        }
    }

    fn choose_run_config(&mut self, name: String, cx: &mut Context<Self>) {
        let project = self.project_of(&self.directory);
        if let Some(configs) = self.prefs.run_configs.get_mut(&project) {
            configs.active = Some(name);
            self.persist();
            cx.notify();
        }
    }

    fn remove_run_config(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let project = self.project_of(&self.directory);
        let Some(name) = self.prefs.run_configs.get(&project).and_then(RunConfigs::active).map(|c| c.name.clone())
        else {
            return;
        };
        modal::confirm(
            &format!("Remover a configuração {name}?"),
            "Ela deixa de aparecer no botão de executar.",
            "Remover",
            true,
            w,
            cx,
            move |v, _, cx| {
                if let Some(configs) = v.prefs.run_configs.get_mut(&project) {
                    configs.remove(&name);
                    if configs.items.is_empty() {
                        v.prefs.run_configs.remove(&project);
                    }
                }
                v.persist();
                cx.notify();
            },
        );
    }

    /// Open the configuration dialog for the open folder's project: a new configuration,
    /// or the active one when `edit_active`.
    fn edit_run_config(&mut self, edit_active: bool, w: &mut Window, cx: &mut Context<Self>) {
        let project = self.project_of(&self.directory);
        let editing = edit_active
            .then(|| self.prefs.run_configs.get(&project)?.active().cloned())
            .flatten();
        let dir = self.directory.clone();
        let read = cx.background_spawn(async move { Detected::read(&dir) });
        cx.spawn_in(w, async move |this, cx| {
            let detected = read.await;
            let _ = this.update_in(cx, |v, w, cx| v.open_run_form(project, editing, detected, w, cx));
        })
        .detach();
    }

    fn open_run_form(
        &mut self,
        project: PathBuf,
        editing: Option<RunConfig>,
        detected: Detected,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tool = editing.as_ref().map(|c| c.tool).or(detected.tool).unwrap_or(RunTool::Command);
        let row = RunTool::ALL.iter().position(|&t| t == tool).unwrap_or_default();
        let titles: Vec<SharedString> = RunTool::ALL.iter().map(|t| t.title().into()).collect();
        let owner = cx.weak_entity();
        let form = cx.new(|cx| {
            let mut input = |value: &str, cx: &mut Context<RunForm>| {
                let value = value.to_owned();
                cx.new(|cx| {
                    let mut state = InputState::new(w, cx);
                    state.set_value(value, w, cx);
                    state
                })
            };
            let name = input(editing.as_ref().map_or("", |c| &c.name), cx);
            let task = input(editing.as_ref().map_or("", |c| &c.task), cx);
            let tool = cx.new(|cx| SelectState::new(SearchableVec::new(titles), Some(IndexPath::new(row)), w, cx));
            let subscriptions = vec![
                cx.subscribe_in(&task, w, |form: &mut RunForm, _, e: &InputEvent, w, cx| match e {
                    InputEvent::Change => cx.notify(),
                    InputEvent::PressEnter { .. } => form.submit(w, cx),
                    _ => {}
                }),
                cx.subscribe_in(&name, w, |form: &mut RunForm, _, e: &InputEvent, w, cx| {
                    if let InputEvent::PressEnter { .. } = e {
                        form.submit(w, cx);
                    }
                }),
                cx.subscribe(&tool, |_, _, _: &SelectEvent<SearchableVec<SharedString>>, cx| cx.notify()),
            ];
            RunForm {
                owner,
                project,
                editing: editing.map(|c| c.name),
                name,
                tool,
                task,
                detected,
                error: None,
                _subscriptions: subscriptions,
            }
        });
        let task = form.read(cx).task.clone();
        let initial = task.focus_handle(cx);
        let title = if form.read(cx).editing.is_some() { "Editar configuração" } else { "Nova configuração" };
        modal::form(title, px(500.), form.into(), &initial, &self.workspace_focus, w, cx);
        task.update(cx, |s, cx| s.focus(w, cx));
    }

    /// The bug button beside the session chooser; right-click manages the configurations.
    pub(crate) fn run_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let project = self.project_of(&self.directory);
        let configs = self.prefs.run_configs.get(&project).cloned().unwrap_or_default();
        let active = configs.active().map(|c| c.name.clone());
        let state = self.current_run().map(|run| run.state);
        let busy = matches!(state, Some(RunState::Starting | RunState::Running));
        let label = match (&active, state) {
            (None, _) => "Configurar execução (F1)".to_owned(),
            (Some(name), Some(RunState::Starting)) => format!("Iniciando {name} · F1 reinicia"),
            (Some(name), Some(RunState::Running)) => format!("Em execução: {name} · F1 reinicia"),
            (Some(name), Some(RunState::Failed(code))) => {
                format!("{name} falhou (código {code}) · F1 executa de novo")
            }
            (Some(name), _) => format!("Executar {name} (F1)"),
        };
        let p = palette();
        let glyph = |color: u32| svg().path("icons/bug.svg").size(px(16.)).flex_none().text_color(rgb(color));
        let icon = match state {
            Some(RunState::Starting) => svg()
                .path("icons/loader-circle.svg")
                .size(px(16.))
                .flex_none()
                .text_color(rgb(p.accent))
                .with_animation(
                    "run-spinner",
                    Animation::new(Duration::from_millis(900)).repeat(),
                    |svg, delta| svg.with_transformation(Transformation::rotate(percentage(delta))),
                )
                .into_any_element(),
            Some(RunState::Running) => glyph(p.git_added).into_any_element(),
            Some(RunState::Failed(_)) => glyph(p.git_deleted).into_any_element(),
            _ => glyph(p.muted).into_any_element(),
        };
        let tip: SharedString = label.clone().into();
        let has_output = state.is_some();
        div()
            .id("run-project")
            .role(Role::Button)
            .aria_label(label)
            .tab_index(0)
            .size(px(30.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|d| d.bg(rgb(palette().raised)))
            .focus_visible(|d| d.bg(rgb(palette().focus)))
            .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .on_click(cx.listener(|v, _, w, cx| v.run_project(w, cx)))
            .child(icon)
            .context_menu({
                let this = cx.weak_entity();
                let names: Vec<String> = configs.items.iter().map(|c| c.name.clone()).collect();
                move |menu: PopupMenu, _, _| {
                    let item = |label: &'static str,
                                glyph: &'static str,
                                entry: Entry,
                                run: fn(&mut Phoenix, &mut Window, &mut Context<Phoenix>)| {
                        let this = this.clone();
                        menu_entry(label, glyph, entry).on_click(move |_, w, cx| {
                            let _ = this.update(cx, |v, cx| run(v, w, cx));
                        })
                    };
                    let mut menu = menu.min_w(px(240.));
                    if !names.is_empty() {
                        menu = menu.label("Configurações");
                        for name in &names {
                            let (this, chosen) = (this.clone(), name.clone());
                            let glyph = if active.as_ref() == Some(name) { "icons/circle-dot.svg" } else { "icons/circle.svg" };
                            menu = menu.item(menu_entry(name.clone(), glyph, Entry::Normal).on_click(move |_, _, cx| {
                                let _ = this.update(cx, |v, cx| v.choose_run_config(chosen.clone(), cx));
                            }));
                        }
                        menu = menu.separator();
                    }
                    let ready = |enabled: bool| if enabled { Entry::Normal } else { Entry::Disabled };
                    menu.item(if busy {
                        item("Reiniciar (F1)", "icons/rotate-cw.svg", Entry::Normal, Phoenix::run_project)
                    } else {
                        item("Executar (F1)", "icons/play.svg", Entry::Normal, Phoenix::run_project)
                    })
                    .item(item("Parar", "icons/square.svg", ready(busy), Phoenix::stop_run))
                    .item(item("Ver saída", "icons/square-terminal.svg", ready(has_output), Phoenix::show_run_output))
                    .separator()
                    .item(item("Nova configuração…", "icons/plus.svg", Entry::Normal, |v, w, cx| {
                        v.edit_run_config(false, w, cx)
                    }))
                    .item(item("Editar configuração…", "icons/pencil.svg", ready(active.is_some()), |v, w, cx| {
                        v.edit_run_config(true, w, cx)
                    }))
                    .item(item("Remover configuração", "icons/trash.svg", ready(active.is_some()), Phoenix::remove_run_config))
                }
            })
    }
}

/// The dialog that adds or edits a run configuration.
struct RunForm {
    owner: WeakEntity<Phoenix>,
    project: PathBuf,
    /// The name of the configuration being edited; `None` adds one.
    editing: Option<String>,
    name: Entity<InputState>,
    tool: Entity<SelectState<SearchableVec<SharedString>>>,
    task: Entity<InputState>,
    detected: Detected,
    error: Option<&'static str>,
    _subscriptions: Vec<Subscription>,
}

impl RunForm {
    fn config(&self, cx: &App) -> RunConfig {
        let tool = self
            .tool
            .read(cx)
            .selected_index(cx)
            .and_then(|ix| RunTool::ALL.get(ix.row))
            .copied()
            .unwrap_or(RunTool::Command);
        let task = self.task.read(cx).value().trim().to_owned();
        let mut config = RunConfig { name: String::new(), tool, task };
        let name = self.name.read(cx).value().trim().to_owned();
        config.name = if name.is_empty() { config.command_line(|f| self.detected.has(f)) } else { name };
        config
    }

    fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let config = self.config(cx);
        if config.tool.needs_task() && config.task.is_empty() {
            self.error = Some("Informe a tarefa.");
            return cx.notify();
        }
        let (project, editing) = (self.project.clone(), self.editing.clone());
        let saved = self.owner.update(cx, |v, cx| {
            let result = v.prefs.run_configs.entry(project).or_default().save(editing.as_deref(), config);
            if result.is_ok() {
                v.persist();
                cx.notify();
            }
            result
        });
        match saved {
            Ok(Err(problem)) => {
                self.error = Some(problem);
                cx.notify();
            }
            Ok(Ok(())) | Err(_) => modal::cancel(w, cx),
        }
    }
}

impl Render for RunForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let config = self.config(cx);
        let label = |text: &'static str| div().text_size(px(12.)).text_color(rgb(p.muted)).child(text);
        let suggestions = self.detected.tasks(config.tool);
        let chips = div().flex().flex_wrap().gap(px(6.)).children(suggestions.into_iter().enumerate().map(|(ix, task)| {
            let chosen = task == config.task;
            div()
                .id(("run-task", ix))
                .role(Role::Button)
                .aria_label(format!("Usar a tarefa {task}"))
                .px(px(8.))
                .py(px(2.))
                .rounded(px(6.))
                .border_1()
                .bg(rgb(p.panel))
                .border_color(if chosen { rgb(p.accent).into() } else { transparent_black() })
                .text_size(px(12.))
                .text_color(rgb(if chosen { p.text } else { p.muted }))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(p.line)))
                .child(task.clone())
                .on_click(cx.listener(move |form, _, w, cx| {
                    form.task.update(cx, |s, cx| s.set_value(task.clone(), w, cx));
                    cx.notify();
                }))
        }));
        let line = config.command_line(|f| self.detected.has(f));
        let title = if self.editing.is_some() { "Editar configuração" } else { "Nova configuração" };
        div()
            .flex()
            .flex_col()
            .text_color(rgb(p.text))
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(p.muted))
                            .child("F1 executa a configuração ativa do projeto na pasta aberta."),
                    ),
            )
            .child(
                div()
                    .px(px(20.))
                    .pb(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(label("Ferramenta"))
                    .child(Select::new(&self.tool).menu_max_h(px(260.)).accessibility_label("Ferramenta"))
                    .child(div().h(px(8.)))
                    .child(label("Tarefa"))
                    // The modal's fill hides the fields' borders; the panel fill shows them.
                    .child(Input::new(&self.task).bg(rgb(p.panel)).aria_label("Tarefa"))
                    .child(chips)
                    .child(div().h(px(8.)))
                    .child(label("Nome"))
                    .child(Input::new(&self.name).bg(rgb(p.panel)).aria_label("Nome"))
                    .child(
                        div()
                            .pt(px(6.))
                            .text_size(px(12.))
                            .text_color(rgb(p.faint))
                            .child(if line.is_empty() {
                                config.tool.placeholder().to_owned()
                            } else {
                                format!("Executa: {line}")
                            }),
                    )
                    .when_some(self.error, |d, error| {
                        d.child(div().text_size(px(12.)).text_color(rgb(p.git_deleted)).child(error))
                    }),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(rgb(p.line))
                    .px(px(20.))
                    .py(px(12.))
                    .flex()
                    .justify_end()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("run-cancel")
                            .ghost()
                            .label("Cancelar")
                            .cursor_pointer()
                            .on_click(|_, w, cx| modal::cancel(w, cx)),
                    )
                    .child(
                        Button::new("run-save")
                            .primary()
                            .label("Salvar")
                            .cursor_pointer()
                            .on_click(cx.listener(|form, _, w, cx| form.submit(w, cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{RunConfig, RunConfigs, RunTool, ant_targets, make_targets, npm_scripts};

    #[test]
    fn build_files_offer_their_tasks() {
        let makefile = "INNO_DIR := C:\\Program Files\nVERSION := $(x)\n.PHONY: build run\n\nbuild:\n\tcargo build\nrun dev: build\n\tcargo run\n%.o: %.c\n";
        assert_eq!(make_targets(makefile), ["build", "run", "dev"]);
        assert_eq!(npm_scripts(r#"{"scripts":{"dev":"vite","build":"vite build"}}"#), ["dev", "build"]);
        assert_eq!(ant_targets(r#"<project><target name="jar" depends="x"><target name="clean"/></project>"#), ["jar", "clean"]);
    }

    #[test]
    fn each_tool_runs_its_task_and_prefers_the_project_wrapper() {
        let line = |tool, task: &str, wrapper: bool| {
            RunConfig { name: String::new(), tool, task: task.into() }.command_line(|_| wrapper)
        };
        assert_eq!(line(RunTool::Make, " run ", false), "make run");
        assert_eq!(line(RunTool::Make, "", false), "make");
        assert_eq!(line(RunTool::Npm, "dev", false), "npm run dev");
        assert_eq!(line(RunTool::Gradle, "run", true), ".\\gradlew.bat run");
        assert_eq!(line(RunTool::Gradle, "run", false), "gradle run");
        assert_eq!(line(RunTool::Maven, "package", true), ".\\mvnw.cmd package");
        assert_eq!(line(RunTool::Command, "make run", false), "make run");
    }

    #[test]
    fn configurations_keep_unique_names_and_the_active_one() {
        let config = |name: &str| RunConfig { name: name.into(), tool: RunTool::Make, task: "run".into() };
        let mut configs = RunConfigs::default();
        configs.save(None, config("App")).unwrap();
        configs.save(None, config("Testes")).unwrap();
        assert_eq!(configs.active().unwrap().name, "Testes");
        assert!(configs.save(None, config("app")).is_err());
        configs.save(Some("App"), config("APP")).unwrap();
        assert_eq!(configs.items.len(), 2);
        assert_eq!(configs.active.as_deref(), Some("APP"));
        configs.remove("APP");
        assert_eq!(configs.active.as_deref(), Some("Testes"));
    }
}
