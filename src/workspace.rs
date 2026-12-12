use crate::{Phoenix, TOOLS, modal::confirm, search::{self, PlaceKind}, theme::*, worktrees::ProjectListing};
use anyhow::{Context as _, Result};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon,
    color_picker::{ColorPicker, ColorPickerEvent, ColorPickerState},
    menu::{ContextMenuExt, PopupMenu, PopupMenuItem},
    scroll::ScrollableElement,
    tooltip::Tooltip,
};
use rfd::AsyncFileDialog;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    env, fs,
    io::ErrorKind,
    ops::{Deref, DerefMut},
    path::{Path, PathBuf},
    sync::LazyLock,
};

mod batch;
mod groups;
mod resume;

/// Cache expensive workspace regions independently of sibling views such as the limits popover.
pub(crate) struct WorkspacePart {
    owner: WeakEntity<Phoenix>,
    render: fn(&mut Phoenix, &mut Window, &mut Context<Phoenix>) -> Div,
}

impl WorkspacePart {
    pub(crate) fn new(
        owner: &Entity<Phoenix>,
        render: fn(&mut Phoenix, &mut Window, &mut Context<Phoenix>) -> Div,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(owner, |_, _, cx| cx.notify()).detach();
        Self { owner: owner.downgrade(), render }
    }

    pub(crate) fn element(view: &Entity<Self>, w: &Window) -> impl IntoElement {
        // GPUI's paint cache does not reconstruct accessibility nodes for this frame.
        if w.is_a11y_active() {
            view.clone().into_element()
        } else {
            view.clone().cached(StyleRefinement::default().size_full())
        }
    }
}

impl Render for WorkspacePart {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.owner.update(cx, |owner, cx| (self.render)(owner, w, cx)).unwrap_or_else(|_| div())
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub folders: Vec<PathBuf>,
    pub current: Option<PathBuf>,
    /// New agent tabs use the structured chat instead of their terminal UI.
    pub agent_chat: bool,
    pub resume_agents: bool,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) pending_agents: BTreeMap<PathBuf, Vec<resume::SavedAgent>>,
    pub(super) inspector_mode: crate::InspectorMode,
    pub theme: AppearanceTheme,
    pub(crate) file_icon_style: crate::file_icons::Style,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_color: Option<Rgba>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_button_text: Option<Rgba>,
    pub ui_font: String,
    /// CLI identifiers, independent of display names and executable paths.
    pub full_access_agents: BTreeSet<String>,
    #[serde(deserialize_with = "read_programs")]
    pub programs: [Option<PathBuf>; TOOLS.len()],
    /// Folder that holds new worktrees as `<folder>\<project>\<name>`; `None` is
    /// `%USERPROFILE%\phoenix`.
    pub worktree_root: Option<PathBuf>,
    /// The PowerShell family PowerShell tabs start; `None` prefers 7 when installed.
    pub powershell: Option<crate::shell::Family>,
    /// Colors the user picked for projects, as `0xRRGGBB`; others use the theme's accent.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub project_colors: BTreeMap<PathBuf, u32>,
    /// Names the user gave projects in the rail; their folders keep their own.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub project_names: BTreeMap<PathBuf, String>,
    /// Rail groups of projects, in the order they show; names are unique in any case.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub workspaces: Vec<String>,
    /// The workspace each grouped project is in; the rest show at the rail's root.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub project_workspaces: BTreeMap<PathBuf, String>,
    /// Run configurations per project, for the run button and F1.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub run_configs: BTreeMap<PathBuf, crate::run::RunConfigs>,
    /// Projects the user starred in the rail.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub favorites: BTreeSet<PathBuf>,
    /// The rail lists only starred projects.
    pub favorites_only: bool,
    /// Scrollback lines each terminal keeps.
    pub terminal_history: usize,
    /// Query the Claude plan limits with the Claude Code login.
    pub claude_limits: bool,
    /// Query the Codex plan limits with the Codex CLI login.
    pub codex_limits: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            current: None,
            agent_chat: false,
            resume_agents: false,
            pending_agents: BTreeMap::new(),
            inspector_mode: Default::default(),
            theme: Default::default(),
            file_icon_style: Default::default(),
            primary_color: None,
            primary_button_text: None,
            ui_font: crate::settings::fonts::DEFAULT_FAMILY.into(),
            full_access_agents: BTreeSet::new(),
            programs: Default::default(),
            worktree_root: None,
            powershell: None,
            project_colors: BTreeMap::new(),
            project_names: BTreeMap::new(),
            workspaces: Vec::new(),
            project_workspaces: BTreeMap::new(),
            run_configs: BTreeMap::new(),
            favorites: BTreeSet::new(),
            favorites_only: false,
            terminal_history: crate::session::DEFAULT_HISTORY,
            claude_limits: true,
            codex_limits: true,
        }
    }
}

impl Preferences {
    pub fn apply_appearance(&self, cx: &mut App) {
        cx.set_global(self.file_icon_style);
        // Flatten translucent accents onto the current panel, not the panel of the
        // theme on which the color was originally picked.
        let flatten = |color: Rgba, background: u32| {
            let c = rgb(background).blend(color);
            let byte = |n: f32| (n * 255.).round() as u32;
            byte(c.r) << 16 | byte(c.g) << 8 | byte(c.b)
        };
        let base = self.theme.colors();
        let accent = self.primary_color.map(|c| flatten(c, base.panel));
        let ink = self.primary_button_text.map(|c| flatten(c, accent.unwrap_or(base.primary)));
        self.theme.apply(accent, ink, cx);
    }
}

// Tool slots are append-only: older profiles omit newer tools, which use PATH.
fn read_programs<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<[Option<PathBuf>; TOOLS.len()], D::Error> {
    let mut saved = Vec::<Option<PathBuf>>::deserialize(deserializer)?.into_iter();
    Ok(std::array::from_fn(|_| saved.next().flatten()))
}

static PROFILE: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let root = PathBuf::from(env::var_os("LOCALAPPDATA")?).join("Phoenix IDE");
    let exe = env::current_exe().ok()?;
    let dir = match build_profile(&exe, Path::new(env!("CARGO_MANIFEST_DIR"))) {
        Some(name) => root.join("builds").join(name),
        None => root,
    };
    Some(dir.join("projects.json"))
});

/// A build run from inside the checkout that compiled it (`make run`, `make dev`) gets a
/// profile of its own, named after the checkout and its build folder and keyed by the
/// executable's path, so its projects never mix with the installed Phoenix's or with other
/// builds'. Any executable elsewhere, such as the installed one, uses the main profile.
fn build_profile(exe: &Path, checkout: &Path) -> Option<String> {
    // Windows paths ignore case; the same build must not get two profiles.
    let lower = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
    let exe_key = lower(exe);
    if !exe_key.starts_with(lower(checkout)) {
        return None;
    }
    // FNV-1a: unlike `DefaultHasher`, stable across Rust releases.
    let hash = exe_key.as_os_str().as_encoded_bytes().iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3));
    let name = |p: &Path| p.file_name().map_or_else(|| "build".to_owned(), |n| n.to_string_lossy().into_owned());
    let build = exe.parent().map_or_else(|| "build".to_owned(), name);
    Some(format!("{}-{build}-{:08x}", name(checkout), hash as u32))
}

impl Preferences {
    pub fn worktree_base(&self) -> PathBuf {
        self.worktree_root.clone().unwrap_or_else(|| {
            env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join("phoenix")
        })
    }
    /// Where this executable keeps its preferences; see [`build_profile`].
    pub(crate) fn path() -> Result<&'static Path> {
        PROFILE.as_deref().context("LOCALAPPDATA ou o caminho do executável indisponível")
    }

    pub fn load() -> Result<Self> {
        Self::read(Self::path()?)
    }

    fn read(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(b) => Ok(serde_json::from_slice(&b)?),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Apply onto `latest` only what `self` changed since `base`, so a field another
    /// window changed meanwhile keeps that window's value. Sets and maps merge per entry.
    fn rebase(&self, base: &Self, latest: &mut Self) {
        fn field<T: PartialEq + Clone>(mine: &T, base: &T, latest: &mut T) {
            if mine != base {
                latest.clone_from(mine);
            }
        }
        /// Items keep this window's order unless another window changed the list too.
        fn list<T: PartialEq + Clone>(mine: &[T], base: &[T], latest: &mut Vec<T>) {
            if latest == base {
                *latest = mine.to_vec();
                return;
            }
            latest.retain(|item| mine.contains(item) || !base.contains(item));
            for item in mine {
                if !base.contains(item) && !latest.contains(item) {
                    latest.push(item.clone());
                }
            }
        }
        fn entries<K: Ord + Clone, V: PartialEq + Clone>(
            mine: &BTreeMap<K, V>,
            base: &BTreeMap<K, V>,
            latest: &mut BTreeMap<K, V>,
        ) {
            for key in mine.keys().chain(base.keys()) {
                match mine.get(key) {
                    value if value == base.get(key) => {}
                    Some(value) => {
                        latest.insert(key.clone(), value.clone());
                    }
                    None => {
                        latest.remove(key);
                    }
                }
            }
        }
        // Destructured so that a new field fails to compile until it merges here.
        let Self {
            folders,
            current,
            agent_chat,
            resume_agents,
            pending_agents,
            inspector_mode,
            theme,
            file_icon_style,
            primary_color,
            primary_button_text,
            ui_font,
            full_access_agents,
            programs,
            worktree_root,
            powershell,
            project_colors,
            project_names,
            workspaces,
            project_workspaces,
            run_configs,
            favorites,
            favorites_only,
            terminal_history,
            claude_limits,
            codex_limits,
        } = self;
        list(folders, &base.folders, &mut latest.folders);
        field(current, &base.current, &mut latest.current);
        field(agent_chat, &base.agent_chat, &mut latest.agent_chat);
        field(resume_agents, &base.resume_agents, &mut latest.resume_agents);
        if latest.resume_agents {
            entries(pending_agents, &base.pending_agents, &mut latest.pending_agents);
        } else {
            latest.pending_agents.clear();
        }
        field(inspector_mode, &base.inspector_mode, &mut latest.inspector_mode);
        field(theme, &base.theme, &mut latest.theme);
        field(file_icon_style, &base.file_icon_style, &mut latest.file_icon_style);
        field(primary_color, &base.primary_color, &mut latest.primary_color);
        field(primary_button_text, &base.primary_button_text, &mut latest.primary_button_text);
        field(ui_font, &base.ui_font, &mut latest.ui_font);
        for revoked in base.full_access_agents.difference(full_access_agents) {
            latest.full_access_agents.remove(revoked);
        }
        for granted in full_access_agents.difference(&base.full_access_agents) {
            latest.full_access_agents.insert(granted.clone());
        }
        for ((mine, base), latest) in programs.iter().zip(&base.programs).zip(&mut latest.programs) {
            field(mine, base, latest);
        }
        field(worktree_root, &base.worktree_root, &mut latest.worktree_root);
        field(powershell, &base.powershell, &mut latest.powershell);
        entries(project_colors, &base.project_colors, &mut latest.project_colors);
        entries(project_names, &base.project_names, &mut latest.project_names);
        list(workspaces, &base.workspaces, &mut latest.workspaces);
        entries(project_workspaces, &base.project_workspaces, &mut latest.project_workspaces);
        entries(run_configs, &base.run_configs, &mut latest.run_configs);
        for removed in base.favorites.difference(favorites) {
            latest.favorites.remove(removed);
        }
        for added in favorites.difference(&base.favorites) {
            latest.favorites.insert(added.clone());
        }
        field(favorites_only, &base.favorites_only, &mut latest.favorites_only);
        field(terminal_history, &base.terminal_history, &mut latest.terminal_history);
        field(claude_limits, &base.claude_limits, &mut latest.claude_limits);
        field(codex_limits, &base.codex_limits, &mut latest.codex_limits);
    }
}

/// The preferences one window shows, plus the profile as that window last loaded or saved
/// it. Several Phoenix instances share one profile: a save applies only this window's own
/// changes onto the latest file, so it never undoes what another instance changed, such as
/// a revoked full-access permission.
#[derive(Default)]
pub struct Profile {
    prefs: Preferences,
    saved: Preferences,
}

impl From<Preferences> for Profile {
    fn from(prefs: Preferences) -> Self {
        Self { saved: prefs.clone(), prefs }
    }
}

impl Deref for Profile {
    type Target = Preferences;
    fn deref(&self) -> &Preferences {
        &self.prefs
    }
}

impl DerefMut for Profile {
    fn deref_mut(&mut self) -> &mut Preferences {
        &mut self.prefs
    }
}

impl Profile {
    pub fn load() -> Result<Self> {
        Preferences::load().map(Self::from)
    }

    /// Whether `command` may start with full access, read from the profile as it is now:
    /// another instance may have revoked it. An unreadable profile grants nothing.
    pub(crate) fn has_full_access(&mut self, command: &str) -> bool {
        let Ok(latest) = Preferences::path().and_then(Preferences::read) else {
            return false;
        };
        self.adopt_full_access(latest.full_access_agents);
        self.prefs.full_access_agents.contains(command)
    }

    pub(crate) fn set_full_access(&mut self, command: &str, enabled: bool) -> Result<()> {
        if self.prefs.full_access_agents.contains(command) == enabled {
            return Ok(());
        }
        if enabled {
            self.prefs.full_access_agents.insert(command.to_owned());
        } else {
            self.prefs.full_access_agents.remove(command);
        }
        if let Err(error) = self.save() {
            if enabled {
                self.prefs.full_access_agents.remove(command);
            } else {
                self.prefs.full_access_agents.insert(command.to_owned());
            }
            return Err(error);
        }
        Ok(())
    }

    /// Permissions follow the profile, never this window's older view of it.
    fn adopt_full_access(&mut self, agents: BTreeSet<String>) {
        self.saved.full_access_agents.clone_from(&agents);
        self.prefs.full_access_agents = agents;
    }

    pub(crate) fn save(&mut self) -> Result<()> {
        self.save_with(|_| ())
    }

    fn save_with<T>(&mut self, update: impl FnOnce(&mut Preferences) -> T) -> Result<T> {
        let path = Preferences::path()?;
        let dir = path.parent().context("Perfil sem diretório")?;
        fs::create_dir_all(dir)?;
        // Held only while merging, so other instances wait for each other's writes.
        let lock = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path.with_extension("json.lock"))?;
        lock.lock()?;
        let mut latest = Preferences::read(&path)?;
        self.prefs.rebase(&self.saved, &mut latest);
        let result = update(&mut latest);
        let mut temp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer_pretty(temp.as_file_mut(), &latest)?;
        temp.persist(&path)?;
        self.adopt_full_access(latest.full_access_agents);
        self.saved = self.prefs.clone();
        Ok(result)
    }
}
/// How a context-menu entry reads.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Entry {
    Normal,
    /// Destructive: red label and icon.
    Danger,
    Disabled,
}

/// A context-menu row in the app's style: a muted icon and a roomier label than the
/// toolkit's default rows.
pub(crate) fn menu_entry(
    label: impl Into<SharedString>,
    glyph: &'static str,
    entry: Entry,
) -> PopupMenuItem {
    let label = label.into();
    let (text, tint) = match entry {
        Entry::Normal => (palette().text, palette().muted),
        Entry::Danger => (palette().git_deleted, palette().git_deleted),
        Entry::Disabled => (palette().faint, palette().faint),
    };
    let shown = label.clone();
    PopupMenuItem::element(move |_, _| {
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .py(px(5.))
            .pr(px(12.))
            .text_size(px(13.))
            .text_color(rgb(text))
            .child(svg().path(glyph).size(px(15.)).flex_none().text_color(rgb(tint)))
            .child(shown.clone())
    })
    .accessibility_label(label)
    .disabled(entry == Entry::Disabled)
}

/// Reserve a fixed slot for the folder icon in the Files heading.
pub(crate) fn icon_tile(glyph: impl IntoElement) -> Div {
    div()
        .flex_none()
        .size(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .child(glyph)
}

/// `color` at `alpha` opacity, for washes behind status text drawn in that color.
pub(crate) fn wash(color: u32, alpha: f32) -> Rgba {
    Rgba { a: alpha, ..rgb(color) }
}

/// A small rounded status label: an optional glyph and its text, tinted `ink` on `fill`.
pub(crate) fn pill(glyph: Option<&'static str>, ink: u32, fill: impl Into<Fill>) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(18.))
        .px(px(7.))
        .rounded_full()
        .bg(fill)
        .text_size(px(11.))
        .text_color(rgb(ink))
        .children(glyph.map(|g| svg().path(g).size(px(11.)).text_color(rgb(ink))))
}

/// A name that copies itself on click, as a web page lets one select it. A check shows
/// for a moment after copying.
pub(crate) fn copyable(id: &'static str, label: impl Into<SharedString>, copied: bool) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Button)
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(6.))
        .px(px(4.))
        .mx(px(-4.))
        .rounded(px(5.))
        // A text cursor tells it apart from buttons: the name is taken, as selectable text
        // would be. (GPUI on Windows has no copy cursor.)
        .cursor(CursorStyle::IBeam)
        .hover(|s| s.bg(rgb(palette().raised)))
        .child(div().min_w_0().truncate().font_weight(FontWeight::SEMIBOLD).child(label.into()))
        .when(copied, |d| {
            d.child(svg().path("icons/check.svg").size(px(13.)).flex_none().text_color(rgb(palette().git_added)))
        })
}

/// Put `text` on the clipboard and raise `view`'s `copied` flag for a moment, to show it.
pub(crate) fn copy_with_check<T: 'static>(
    view: &mut T,
    text: String,
    copied: fn(&mut T) -> &mut bool,
    cx: &mut Context<T>,
) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
    *copied(view) = true;
    cx.notify();
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(std::time::Duration::from_millis(1200)).await;
        let _ = this.update(cx, |v, cx| {
            *copied(v) = false;
            cx.notify();
        });
    })
    .detach();
}

/// GPUI accepts one hover style per element, so each button names its hover fill here.
fn button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    hover: Rgba,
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
        .text_size(px(14.))
        .text_color(rgb(palette().text))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .focus_visible(|s| s.border_color(rgb(palette().accent)))
}

fn action_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    (fill, text, hover): (u32, u32, u32),
) -> Stateful<Div> {
    let label = label.into();
    button(id, label.clone(), rgb(hover))
        .justify_center()
        .px(px(10.))
        .py(px(4.))
        .rounded(px(7.))
        .text_size(px(13.))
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
    action_button(id, label, on_click, (palette().raised, palette().text, palette().selected))
        .border_color(rgb(palette().line))
}

pub fn primary_action(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let p = palette();
    action_button(id, label, on_click, (p.primary, p.button_text(), p.primary_hover))
}

fn section_title(label: &'static str) -> Div {
    div()
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(13.))
        .text_color(rgb(palette().muted))
        .child(label)
}

pub(crate) fn folder_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

/// A square icon button inside a rail row.
fn small_button(id: String, label: String, glyph: &'static str) -> Stateful<Div> {
    div()
        .id(ElementId::Name(id.into()))
        .role(Role::Button)
        .aria_label(label)
        .size(px(22.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|s| s.bg(rgb(palette().line)))
        .child(svg().path(glyph).size(px(14.)).text_color(rgb(palette().muted)))
}

/// Ink for a project's initial on its tile: dark on light colors, white on dark ones.
fn tile_ink(color: u32) -> u32 {
    let channel = |shift: u32| f32::from((color >> shift & 255) as u8);
    let brightness = 0.299 * channel(16) + 0.587 * channel(8) + 0.114 * channel(0);
    if brightness > 150. { 0x1a1a1a } else { 0xffffff }
}

/// A project's initial on a tile of its color, as the rail and the project search show it.
pub(crate) fn project_tile(name: &str, tint: u32) -> Div {
    let initial: String = name.chars().find(|c| c.is_alphanumeric()).into_iter().flat_map(char::to_uppercase).collect();
    div()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(4.))
        .bg(rgb(tint))
        .text_size(px(10.))
        .font_weight(FontWeight::BOLD)
        .text_color(rgb(tile_ink(tint)))
        .child(initial)
}

/// An opaque `0xRRGGBB` for a picked color.
fn hex_color(color: Hsla) -> u32 {
    let c: Rgba = color.into();
    let byte = |n: f32| (n.clamp(0., 1.) * 255.).round() as u32;
    byte(c.r) << 16 | byte(c.g) << 8 | byte(c.b)
}

fn described(path: &str, sessions: usize) -> String {
    match sessions {
        0 => path.to_owned(),
        1 => format!("{path}\n1 sessão em execução"),
        n => format!("{path}\n{n} sessões em execução"),
    }
}

/// Running sessions: a green dot and their count.
fn live_count(sessions: usize) -> Div {
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(5.))
        .text_size(px(11.))
        .text_color(rgb(palette().muted))
        .child(div().size(px(6.)).rounded_full().bg(rgb(palette().git_added)))
        .child(sessions.to_string())
}

/// What a rail row opens; it picks the glyph and how the row names itself.
#[derive(Clone, Copy)]
enum Place {
    /// An open folder outside every project.
    Folder,
    /// A project folder without Git.
    Root,
    /// A project's main worktree.
    Primary,
    /// A linked worktree.
    Linked,
}

// Even halftone dots across the rail.
fn dot_field() -> impl IntoElement {
    canvas(
        |_, _, _| (),
        |bounds, _, window, _| {
            const STEP: f32 = 8.;
            const SIDE: f32 = 1.;
            let dot = rgba(palette().rail_dot << 8 | 0x2e);
            let width = f32::from(bounds.size.width);
            let height = f32::from(bounds.size.height);
            let mut y = STEP / 2.;
            while y < height {
                let mut x = STEP / 2.;
                while x < width {
                    window.paint_quad(
                        fill(
                            Bounds::new(
                                bounds.origin + point(px(x - SIDE / 2.), px(y - SIDE / 2.)),
                                size(px(SIDE), px(SIDE)),
                            ),
                            dot,
                        )
                        .corner_radii(px(SIDE / 2.)),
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

/// A registered folder is always an exact navigation target. Each worktree is listed by
/// the project's folder in it, so a subfolder project never lists its containing checkout.
fn project_places<'a>(
    root: &'a Path,
    trees: Option<&'a [crate::worktrees::Tree]>,
) -> impl Iterator<Item = (&'a Path, Option<&'a crate::worktrees::Tree>)> {
    let trees = trees.unwrap_or_default();
    (!trees.iter().any(|t| t.folder == root)).then_some((root, None)).into_iter()
        .chain(trees.iter().map(|t| (t.folder.as_path(), Some(t))))
}

/// The folders only `roots` list, so removing them all may close their tabs.
fn exclusive_contexts(
    roots: &[PathBuf],
    projects: &[PathBuf],
    listings: &HashMap<PathBuf, ProjectListing>,
) -> HashSet<PathBuf> {
    let mut owned = HashSet::new();
    for root in roots {
        let known = listings.get(root).filter(|list| list.current).map(|list| list.trees.as_slice());
        owned.extend(project_places(root, known).map(|(p, _)| p.to_owned()));
    }
    for other in projects.iter().filter(|folder| !roots.contains(folder)) {
        // A failed, pending or not-yet-started listing cannot disprove shared ownership,
        // even of the exact registered root. Unlist the project but keep its contexts.
        let Some(known) = listings.get(other).filter(|list| list.current) else { return HashSet::new(); };
        for (shared, _) in project_places(other, Some(&known.trees)) {
            owned.remove(shared);
        }
    }
    owned
}

impl Phoenix {
    fn remove_project(&mut self, root: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let title = format!("Remover {} da lista?", self.prefs.project_name(&root));
        self.remove_projects(vec![root], &title, |_| {}, w, cx);
    }

    /// Take projects and their worktrees off the rail; nothing on disk changes.
    /// Running sessions and unsaved files in their folders are confirmed first under `title`;
    /// `before` runs only once the removal goes ahead.
    fn remove_projects(
        &mut self,
        roots: Vec<PathBuf>,
        title: &str,
        before: impl FnOnce(&mut Self) + 'static,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let folders = exclusive_contexts(&roots, &self.prefs.folders, &self.project_trees);
        let losses = self.losses(cx, |dir| folders.contains(dir));
        let whose = if roots.len() == 1 { "do projeto" } else { "dos projetos" };
        let remove = move |v: &mut Self, w: &mut Window, cx: &mut Context<Self>| {
            before(v);
            v.forget_projects(&roots, &folders, w, cx);
        };
        if losses.is_empty() {
            return remove(self, w, cx);
        }
        confirm(
            title,
            &format!("Os arquivos {whose} não serão apagados. Isto será perdido:\n{}", losses.join("\n")),
            "Remover",
            true,
            w,
            cx,
            remove,
        );
    }

    /// Running sessions and unsaved files in the folders `includes` accepts, as a confirmation lists them.
    fn losses(&self, cx: &App, includes: impl Fn(&Path) -> bool) -> Vec<String> {
        let mut losses: Vec<String> = self
            .sessions_to_stop(cx, &includes)
            .map(|(dir, name)| format!("{name} · {}", dir.display()))
            .collect();
        losses.extend(
            self.tab_groups()
                .filter(|(dir, _)| includes(dir))
                .flat_map(|(_, tabs)| tabs.iter().filter_map(|t| t.unsaved_path(cx)))
                .map(|p| format!("{} (não salvo)", p.display())),
        );
        losses
    }

    /// Close an open folder outside every project, which the rail lists while it has tabs.
    /// Running sessions and unsaved files are confirmed first.
    fn close_folder(&mut self, folder: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        let losses = self.losses(cx, |dir| dir == folder);
        if losses.is_empty() {
            return self.forget_folder(&folder, w, cx);
        }
        confirm(
            &format!("Fechar {}?", folder_name(&folder)),
            &format!("Os arquivos da pasta não serão apagados. Isto será perdido:\n{}", losses.join("\n")),
            "Fechar",
            true,
            w,
            cx,
            move |v, w, cx| v.forget_folder(&folder, w, cx),
        );
    }

    fn forget_folder(&mut self, folder: &Path, w: &mut Window, cx: &mut Context<Self>) {
        self.git_results.remove(folder);
        self.prefs.pending_agents.remove(folder);
        if self.directory != folder {
            self.parked.remove(folder);
            self.persist();
            return cx.notify();
        }
        self.tabs.clear();
        self.active = 0;
        match self.prefs.folders.first().cloned() {
            Some(project) => self.choose_fallback(project, w, cx),
            // Nothing else to show: the folder stays current, off the rail, on the launcher.
            None => {
                self.activate_tab(0, w, cx);
                self.persist();
            }
        }
    }

    fn forget_projects(&mut self, roots: &[PathBuf], folders: &HashSet<PathBuf>, w: &mut Window, cx: &mut Context<Self>) {
        let still_owned = exclusive_contexts(roots, &self.prefs.folders, &self.project_trees);
        let inside = |dir: &Path| folders.contains(dir) && still_owned.contains(dir);
        self.prefs.folders.retain(|f| !roots.contains(f));
        for root in roots {
            self.project_trees.remove(root);
            self.collapsed_projects.remove(root);
            self.prefs.project_colors.remove(root);
            self.prefs.project_names.remove(root);
            self.prefs.favorites.remove(root);
            self.prefs.project_workspaces.remove(root);
            self.prefs.run_configs.remove(root);
            self.project_pickers.remove(root);
        }
        self.parked.retain(|dir, _| !inside(dir));
        self.prefs.pending_agents.retain(|dir, _| !inside(dir));
        self.git_results.retain(|dir, _| !inside(dir));
        if inside(&self.directory) {
            // The tabs go with the project; choosing another folder must not park them.
            self.tabs.clear();
            self.active = 0;
            let next = self
                .prefs
                .folders
                .first()
                .cloned()
                .or_else(|| env::var_os("USERPROFILE").map(PathBuf::from))
                .unwrap_or_default();
            self.choose_fallback(next, w, cx);
        } else {
            self.persist();
            cx.notify();
        }
    }

    pub(crate) fn persist(&mut self) {
        if let Err(e) = self.prefs.save() {
            self.notice = format!("Não foi possível salvar as preferências: {e:#}");
        }
    }

    /// The color the rail shows for a project: the user's pick, else the theme's accent,
    /// the same for every project until the user picks one.
    fn project_color(&self, root: &Path) -> u32 {
        self.prefs.project_colors.get(root).copied().unwrap_or_else(|| palette().accent)
    }

    pub(crate) fn project_palette_open(&self, cx: &App) -> bool {
        self.project_pickers.values().any(|picker| picker.read(cx).is_open())
    }

    /// Keep one color picker per listed project, showing its current color. A theme change
    /// moves default colors, so pickers follow without recording a pick.
    pub(crate) fn sync_project_pickers(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let folders = &self.prefs.folders;
        self.project_pickers.retain(|root, _| folders.contains(root));
        for root in self.prefs.folders.clone() {
            let color = self.project_color(&root);
            if let Some(picker) = self.project_pickers.get(&root) {
                if picker.read(cx).value().map(hex_color) != Some(color) {
                    picker.update(cx, |p, cx| p.set_value(rgb(color), w, cx));
                }
                continue;
            }
            let picker = cx.new(|cx| ColorPickerState::new(w, cx).default_value(rgb(color)));
            // The picker notifies for both its trigger and its menu command. Hide the
            // native page on open, before clicks in the popover can reach the child HWND.
            let mut was_open = false;
            cx.observe(&picker, move |v, picker, cx| {
                let open = picker.read(cx).is_open();
                if std::mem::replace(&mut was_open, open) != open && let Some(browser) = &v.browser {
                    if open { browser.hide(); }
                    cx.notify();
                }
            }).detach();
            let owner = root.clone();
            cx.subscribe_in(&picker, w, move |v, _, event: &ColorPickerEvent, _, cx| {
                let ColorPickerEvent::Change(Some(color)) = event else { return };
                v.prefs.project_colors.insert(owner.clone(), hex_color(*color));
                v.persist();
                cx.notify();
            })
            .detach();
            self.project_pickers.insert(root, picker);
        }
    }
    pub fn choose(&mut self, folder: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.select_folder(folder, w, cx);
        if self.prefs.resume_agents && self.prefs.pending_agents.contains_key(&self.directory) {
            self.resume_current(w, cx);
        } else {
            self.persist();
        }
    }

    pub(crate) fn choose_fallback(&mut self, folder: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        self.select_folder(folder, w, cx);
        self.persist();
    }

    fn select_folder(&mut self, folder: PathBuf, w: &mut Window, cx: &mut Context<Self>) {
        if folder != self.directory {
            crate::modal::cancel(w, cx);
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
            self.limits_workspace_changed(w, cx);
        }
        self.activate_tab(self.active, w, cx);
    }
    pub fn may_exit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some((detail, sessions)) = self.exit_warning(cx) else {
            self.remember_agents(cx);
            return true;
        };
        confirm("Sair do Phoenix?", &detail, if sessions { "Sair e encerrar" } else { "Sair sem salvar" },
            true, window, cx, |v, w, cx| {
                v.remember_agents(cx);
                w.remove_window();
            });
        false
    }

    pub(crate) fn confirm_exit_then(
        &mut self, w: &mut Window, cx: &mut Context<Self>,
        proceed: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) {
        if let Some((detail, _)) = self.exit_warning(cx) {
            confirm("Fechar o Phoenix e instalar a atualização?", &detail, "Fechar e instalar", true, w, cx, proceed);
        } else {
            proceed(self, w, cx);
        }
    }

    fn exit_warning(&self, cx: &App) -> Option<(String, bool)> {
        let active: Vec<_> = self
            .sessions_to_stop(cx, |_| true)
            .map(|(dir, name)| format!("{name} · {}", dir.display()))
            .collect();
        let unsaved = self.unsaved_documents(cx);
        if active.is_empty() && unsaved.is_empty() {
            return None;
        }
        let mut detail = Vec::new();
        if !active.is_empty() {
            detail.push(format!("Estas sessões serão encerradas:\n{}", active.join("\n")));
        }
        if !unsaved.is_empty() {
            let names: Vec<_> = unsaved.iter().map(|p| p.display().to_string()).collect();
            detail.push(format!("Estas alterações serão perdidas:\n{}", names.join("\n")));
        }
        Some((detail.join("\n\n"), !active.is_empty()))
    }
    /// Ask for a folder and add it to the rail as a project, in `workspace` if given.
    fn add_project(&mut self, workspace: Option<String>, w: &mut Window, cx: &mut Context<Self>) {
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
                    if let Some(name) = workspace.filter(|name| v.prefs.workspaces.contains(name)) {
                        v.prefs.move_project(&path, Some(&name));
                        v.collapsed_workspaces.remove(&name);
                    }
                    v.load_trees(path.clone(), cx);
                    v.choose(path, w, cx);
                });
            }
        })
        .detach();
    }

    fn projects(&self, cx: &Context<Self>) -> Div {
        let tool = |id: &'static str, label: &'static str, glyph: &'static str| {
            button(id, label, wash(palette().text, 0.06))
                .size(px(24.))
                .flex_none()
                .justify_center()
                .rounded(px(6.))
                .child(svg().path(glyph).size(px(14.)).text_color(rgb(palette().muted)))
                .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
        };
        let collapse = tool("collapse-all", "Recolher todos", "icons/chevrons-down-up.svg").on_click(
            cx.listener(|v, _, _, cx| {
                v.collapsed_projects.extend(v.prefs.folders.iter().cloned());
                v.collapsed_workspaces.extend(v.prefs.workspaces.iter().cloned());
                cx.notify();
            }),
        );
        let expand = tool("expand-all", "Expandir todos", "icons/chevrons-up-down.svg").on_click(
            cx.listener(|v, _, _, cx| {
                v.collapsed_projects.clear();
                v.collapsed_workspaces.clear();
                cx.notify();
            }),
        );
        let group = tool("add-workspace", "Novo workspace", "icons/layers-plus.svg")
            .on_click(cx.listener(|v, _, w, cx| v.ask_new_workspace(None, w, cx)));
        let batch = tool("add-many", "Adicionar vários projetos", "icons/folders.svg")
            .on_click(cx.listener(|v, _, w, cx| v.open_batch_add(w, cx)));
        let add = tool("add", "Adicionar projeto", "icons/plus.svg")
            .on_click(cx.listener(|v, _, w, cx| v.add_project(None, w, cx)));
        let only = self.prefs.favorites_only;
        let favorites = button(
            "favorites-only",
            if only { "Mostrar todos os projetos" } else { "Mostrar só os favoritos" },
            wash(palette().text, 0.06),
        )
        .size(px(24.))
        .flex_none()
        .justify_center()
        .rounded(px(6.))
        .aria_selected(only)
        // Active reads by color alone, like the header's toggles.
        .child(svg().path("icons/star.svg").size(px(14.)).text_color(rgb(if only {
            palette().git_modified
        } else {
            palette().muted
        })))
        .tooltip(move |w, cx| {
            Tooltip::new(if only { "Mostrar todos os projetos" } else { "Mostrar só os favoritos" }).build(w, cx)
        })
        .on_click(cx.listener(|v, _, _, cx| {
            v.prefs.favorites_only = !v.prefs.favorites_only;
            v.persist();
            cx.notify();
        }));
        let mut projects = div().flex().flex_col().gap(px(14.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .pl(px(10.))
                .pr(px(4.))
                .child(section_title("Projetos"))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .child(favorites)
                        .child(collapse)
                        .child(expand)
                        .child(group)
                        .child(batch)
                        .child(add),
                ),
        );
        if self.prefs.folders.is_empty() {
            projects = projects.child(
                button("add-first", "Adicionar projeto", rgb(palette().raised))
                    .w_full()
                    .h(px(32.))
                    .gap(px(9.))
                    .px(px(8.))
                    .rounded(px(7.))
                    .text_size(px(13.))
                    .text_color(rgb(palette().muted))
                    .on_click(cx.listener(|v, _, w, cx| v.add_project(None, w, cx)))
                    .child(
                        div()
                            .size(px(22.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(rgb(palette().line))
                            .child(
                                svg()
                                    .path("icons/folder-plus.svg")
                                    .size(px(13.))
                                    .text_color(rgb(palette().faint)),
                            ),
                    )
                    .child("Adicionar projeto"),
            );
        }
        let mut running: HashMap<&Path, usize> = HashMap::new();
        for (dir, ..) in self.live_sessions(cx) {
            *running.entry(dir).or_default() += 1;
        }
        let mut shown = 0;
        for (k, name) in self.prefs.workspaces.iter().enumerate() {
            let starred = self.prefs.folders.iter()
                .any(|root| self.prefs.workspace_of(root) == Some(name) && self.listed_in_rail(root));
            // With only favorites, a workspace without one stays out of the way.
            if only && !starred {
                continue;
            }
            shown += 1;
            projects = projects.child(self.workspace_group(k, name, &running, cx));
        }
        for (i, root) in self.prefs.folders.iter().enumerate() {
            if self.prefs.workspace_of(root).is_none() && self.listed_in_rail(root) {
                shown += 1;
                projects = projects.child(self.project_group(i, root, &running, cx));
            }
        }
        if only && shown == 0 && !self.prefs.folders.is_empty() {
            projects = projects.child(
                div()
                    .px(px(10.))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(rgb(palette().faint))
                    .child("Nenhum favorito. Marque projetos com a estrela pelo menu de contexto."),
            );
        }
        // Open folders outside every project's worktrees get a row while they hold tabs.
        let listed: Vec<&Path> = self
            .prefs
            .folders
            .iter()
            .filter_map(|root| self.project_trees.get(root).map(|listing| &listing.trees))
            .flatten()
            .map(|tree| tree.folder.as_path())
            .collect();
        let extra = |path: &&PathBuf| {
            !self.prefs.folders.contains(path) && !listed.contains(&path.as_path())
        };
        let current_only = Some(&self.directory).filter(extra).filter(|_| !self.tabs.is_empty());
        let pending = self.prefs.pending_agents.keys()
            .filter(|dir| **dir != self.directory && !self.parked.contains_key(*dir));
        let other_open = self.parked.keys().chain(pending).filter(extra);
        for (j, path) in current_only.into_iter().chain(other_open).enumerate() {
            let target = path.clone();
            projects = projects.child(
                self.place_row(
                    format!("folder-{j}"),
                    path,
                    folder_name(path),
                    None,
                    Place::Folder,
                    palette().accent,
                    &running,
                    cx,
                )
                .context_menu({
                    let this = cx.weak_entity();
                    move |menu: PopupMenu, _, _| {
                        let (this, target) = (this.clone(), target.clone());
                        menu.min_w(px(200.)).item(
                            menu_entry("Fechar pasta", "icons/folder-minus.svg", Entry::Danger).on_click(
                                move |_, w, cx| {
                                    let _ = this.update(cx, |v, cx| v.close_folder(target.clone(), w, cx));
                                },
                            ),
                        )
                    }
                }),
            );
        }
        projects
    }

    /// Every project and worktree in the rail, in its order, for the project search.
    /// Favorites-only hides nothing here: the search finds what the rail filters out.
    pub(crate) fn search_places(&self, cx: &App) -> Vec<search::Place> {
        let mut running: HashMap<&Path, usize> = HashMap::new();
        for (dir, ..) in self.live_sessions(cx) {
            *running.entry(dir).or_default() += 1;
        }
        let grouped = self.prefs.workspaces.iter().flat_map(|name| {
            self.prefs.folders.iter().filter(move |root| self.prefs.workspace_of(root) == Some(name))
        });
        let loose = self.prefs.folders.iter().filter(|root| self.prefs.workspace_of(root).is_none());
        let mut places = Vec::new();
        for root in grouped.chain(loose) {
            let project = self.prefs.project_name(root);
            let workspace = self.prefs.workspace_of(root).map(str::to_owned);
            let tint = self.project_color(root);
            let mut sessions = 0;
            let mut trees = Vec::new();
            for (path, tree) in project_places(root, self.known_trees(root)) {
                let live = running.get(path).copied().unwrap_or(0);
                sessions += live;
                if let Some(tree) = tree {
                    trees.push(search::Place {
                        kind: if tree.primary { PlaceKind::Primary } else { PlaceKind::Linked },
                        name: tree.branch.clone().unwrap_or_else(|| "HEAD destacado".into()),
                        project: project.clone(),
                        workspace: workspace.clone(),
                        root: root.clone(),
                        path: path.to_owned(),
                        tint,
                        sessions: live,
                    });
                }
            }
            places.push(search::Place {
                kind: PlaceKind::Project,
                name: project.clone(),
                project,
                workspace,
                root: root.clone(),
                path: root.clone(),
                tint,
                sessions,
            });
            places.extend(trees);
        }
        places
    }

    /// The registered project whose rail lists `dir`, else `dir` itself.
    pub(crate) fn project_of(&self, dir: &Path) -> PathBuf {
        self.prefs
            .folders
            .iter()
            .find(|root| project_places(root, self.known_trees(root)).any(|(place, _)| place == dir))
            .cloned()
            .unwrap_or_else(|| dir.to_owned())
    }

    /// A project's worktrees as last listed; `None` for a folder without Git.
    fn known_trees(&self, root: &Path) -> Option<&[crate::worktrees::Tree]> {
        self.project_trees.get(root).map(|listing| listing.trees.as_slice()).filter(|trees| !trees.is_empty())
    }

    /// Whether the rail lists `root`: always, or only when starred while showing favorites.
    pub(crate) fn listed_in_rail(&self, root: &Path) -> bool {
        !self.prefs.favorites_only || self.prefs.favorites.contains(root)
    }

    fn toggle_favorite(&mut self, root: &Path, cx: &mut Context<Self>) {
        if !self.prefs.favorites.remove(root) {
            self.prefs.favorites.insert(root.to_owned());
        }
        self.persist();
        cx.notify();
    }

    /// A project header (collapses its rows; `+` creates a worktree) and its worktrees,
    /// each opening its own folder. A folder without Git is its single row.
    fn project_group(
        &self,
        i: usize,
        root: &Path,
        running: &HashMap<&Path, usize>,
        cx: &Context<Self>,
    ) -> Div {
        let name = self.prefs.project_name(root);
        let renamed = self.prefs.project_names.contains_key(root);
        let favorite = self.prefs.favorites.contains(root);
        let open = !self.collapsed_projects.contains(root);
        let trees = self.known_trees(root);
        let tint = self.project_color(root);
        // The project holds the open folder, and how many sessions run in its folders.
        let (mut active, mut live) = (false, 0);
        for (path, _) in project_places(root, trees) {
            active |= path == self.directory;
            live += running.get(path).copied().unwrap_or(0);
        }
        let id = format!("project-{i}");
        let toggle = root.to_path_buf();
        let header = button(id.clone(), format!("Projeto: {name}"), wash(palette().text, 0.06))
            .group(id.clone())
            .aria_expanded(open)
            .w_full()
            .h(px(26.))
            .flex_shrink_0()
            .gap(px(8.))
            .px(px(8.))
            .rounded(px(7.))
            .text_size(px(12.))
            .on_click(cx.listener(move |v, _, _, cx| {
                if !v.collapsed_projects.remove(&toggle) {
                    v.collapsed_projects.insert(toggle.clone());
                }
                cx.notify();
            }))
            // The project's initial on a tile of its color; clicking it picks another color.
            .children(self.project_pickers.get(root).map(|picker| {
                div()
                    .id(format!("project-color-{i}"))
                    .relative()
                    .flex_none()
                    .size(px(16.))
                    // Choosing a color must not also fold the project.
                    .on_click(|_, _, cx| cx.stop_propagation())
                    // The picker's own trigger stays invisible underneath and takes the clicks;
                    // the tile drawn over it has no hitbox of its own.
                    .child(
                        div().absolute().inset_0().child(
                            ColorPicker::new(picker)
                                .icon(Icon::empty().size(px(16.)))
                                .accessibility_label(format!("Cor do projeto {name}")),
                        ),
                    )
                    .child(project_tile(&name, tint).absolute().inset_0())
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(if active { palette().text } else { palette().muted }))
                    .child(name.clone()),
            )
            .when(favorite, |r| {
                r.child(svg().path("icons/star.svg").size(px(11.)).flex_none().text_color(rgb(palette().git_modified)))
            })
            // A renamed project no longer shows its folder; the tooltip does.
            .when(renamed, |r| {
                let folder: SharedString = format!("Pasta: {}", root.display()).into();
                r.tooltip(move |w, cx| Tooltip::new(folder.clone()).build(w, cx))
            })
            // Collapsed rows hide their sessions, so the header carries the total.
            .when(!open && live > 0, |r| r.child(live_count(live)))
            .when(trees.is_some(), |r| {
                let project = root.to_path_buf();
                r.child(
                    small_button(
                        format!("new-tree-{i}"),
                        format!("Nova worktree em {name}"),
                        "icons/plus.svg",
                    )
                    .invisible()
                    .group_hover(id.clone(), |s| s.visible())
                    .tooltip(|w, cx| Tooltip::new("Nova worktree").build(w, cx))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();
                        v.open_creator(project.clone(), w, cx);
                    })),
                )
            })
            // The open list shows itself; only a collapsed one keeps its chevron in view.
            .child(
                div()
                    .flex_none()
                    .when(open, |c| c.invisible().group_hover(id.clone(), |s| s.visible()))
                    .child(
                        svg()
                            .path(if open {
                                "icons/chevron-down.svg"
                            } else {
                                "icons/chevron-right.svg"
                            })
                            .size(px(12.))
                            .text_color(rgb(palette().muted)),
                    ),
            );
        let header = header.context_menu({
            let (this, root, git) = (cx.weak_entity(), root.to_path_buf(), trees.is_some());
            let custom = self.prefs.project_colors.contains_key(root.as_path());
            let current = self.prefs.workspace_of(&root).map(str::to_owned);
            let targets: Vec<String> =
                self.prefs.workspaces.iter().filter(|w| Some(*w) != current.as_ref()).cloned().collect();
            move |menu: PopupMenu, _, _| {
                let item = |label: &'static str,
                            glyph: &'static str,
                            entry: Entry,
                            run: Box<dyn Fn(&mut Phoenix, &Path, &mut Window, &mut Context<Phoenix>)>| {
                    let (this, root) = (this.clone(), root.clone());
                    menu_entry(label, glyph, entry).on_click(move |_, w, cx| {
                        let _ = this.update(cx, |v, cx| run(v, &root, w, cx));
                    })
                };
                let menu = menu.min_w(px(220.));
                let menu = if git {
                    menu.item(item(
                        "Nova worktree",
                        "icons/git-branch-plus.svg",
                        Entry::Normal,
                        Box::new(|v, root, w, cx| v.open_creator(root.to_path_buf(), w, cx)),
                    ))
                    .separator()
                } else {
                    menu
                };
                menu.item(if favorite {
                    item(
                        "Remover dos favoritos",
                        "icons/star-off.svg",
                        Entry::Normal,
                        Box::new(|v, root, _, cx| v.toggle_favorite(root, cx)),
                    )
                } else {
                    item(
                        "Adicionar aos favoritos",
                        "icons/star.svg",
                        Entry::Normal,
                        Box::new(|v, root, _, cx| v.toggle_favorite(root, cx)),
                    )
                })
                .item(item(
                    "Renomear…",
                    "icons/pencil.svg",
                    Entry::Normal,
                    Box::new(|v, root, w, cx| v.ask_project_name(root.to_path_buf(), w, cx)),
                ))
                .when(renamed, |menu| {
                    menu.item(item(
                        "Restaurar nome da pasta",
                        "icons/rotate-ccw.svg",
                        Entry::Normal,
                        Box::new(|v, root, _, cx| v.restore_project_name(root, cx)),
                    ))
                })
                .item(item(
                    "Mostrar no Explorador",
                    "icons/folder-open.svg",
                    Entry::Normal,
                    Box::new(|v, root, _, cx| {
                        if let Err(e) = crate::files::reveal(root, false) {
                            v.notice = format!("Não foi possível abrir o Explorador: {e}");
                            cx.notify();
                        }
                    }),
                ))
                .item(item(
                    "Copiar caminho",
                    "icons/copy.svg",
                    Entry::Normal,
                    Box::new(|_, root, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(root.display().to_string()))
                    }),
                ))
                .item(item(
                    "Mudar cor…",
                    "icons/palette.svg",
                    Entry::Normal,
                    Box::new(|v, root, _, cx| {
                        if let Some(picker) = v.project_pickers.get(root) {
                            picker.update(cx, |p, cx| p.set_open(true, cx));
                        }
                    }),
                ))
                .when(custom, |menu| {
                    menu.item(item(
                        "Restaurar cor padrão",
                        "icons/rotate-ccw.svg",
                        Entry::Normal,
                        Box::new(|v, root, _, cx| {
                            if v.prefs.project_colors.remove(root).is_some() {
                                v.persist();
                                cx.notify();
                            }
                        }),
                    ))
                })
                .separator()
                .label("Mover para")
                .map(|mut menu| {
                    for target in &targets {
                        let (this, root, target) = (this.clone(), root.clone(), target.clone());
                        menu = menu.item(menu_entry(target.clone(), "icons/layers.svg", Entry::Normal).on_click(
                            move |_, _, cx| {
                                let _ = this.update(cx, |v, cx| v.move_project(&root, Some(&target), cx));
                            },
                        ));
                    }
                    menu
                })
                .when(current.is_some(), |menu| {
                    menu.item(item(
                        "Raiz da lista",
                        "icons/folder-output.svg",
                        Entry::Normal,
                        Box::new(|v, root, _, cx| v.move_project(root, None, cx)),
                    ))
                })
                .item(item(
                    "Novo workspace…",
                    "icons/layers-plus.svg",
                    Entry::Normal,
                    Box::new(|v, root, w, cx| v.ask_new_workspace(Some(root.to_path_buf()), w, cx)),
                ))
                .separator()
                .item(item(
                    "Remover da lista",
                    "icons/folder-minus.svg",
                    Entry::Danger,
                    Box::new(|v, root, w, cx| v.remove_project(root.to_path_buf(), w, cx)),
                ))
            }
        });
        let group = div().flex().flex_col().gap(px(1.)).child(header);
        if !open {
            return group;
        }
        // Worktree rows sit indented under their project's name.
        let mut rows = div().flex().flex_col().gap(px(1.)).pl(px(12.));
        for (j, (path, tree)) in project_places(root, trees).enumerate() {
            let place = match tree {
                None => Place::Root,
                Some(t) if t.primary => Place::Primary,
                Some(_) => Place::Linked,
            };
            // A worktree row is named by its checkout; a subfolder project shares its name in all.
            let title = folder_name(tree.map_or(path, |t| t.path.as_path()));
            let id = format!("tree-{i}-{j}");
            let mut row = self.place_row(
                id.clone(),
                path,
                title.clone(),
                tree.map(|t| t.branch.clone().unwrap_or_else(|| "HEAD destacado".into())),
                place,
                tint,
                running,
                cx,
            );
            if let Some(tree) = tree.filter(|t| !t.primary) {
                let (root, tree) = (root.to_path_buf(), tree.clone());
                row = row.child(
                    small_button(
                        format!("remove-tree-{i}-{j}"),
                        format!("Remover worktree: {title}"),
                        "icons/trash.svg",
                    )
                    .invisible()
                    .group_hover(id, |s| s.visible())
                    .tooltip(|w, cx| Tooltip::new("Remover worktree").build(w, cx))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();
                        v.remove_tree(root.clone(), tree.clone(), w, cx);
                    })),
                );
            }
            rows = rows.child(row);
        }
        group.child(rows)
    }

    /// A folder to open: a worktree, or an open folder outside every project. `name` is
    /// its folder (the project's, for the main worktree). The project header already names
    /// the project, so a worktree row shows its branch instead.
    #[allow(clippy::too_many_arguments)]
    fn place_row(
        &self,
        id: String,
        path: &Path,
        name: String,
        branch: Option<String>,
        place: Place,
        tint: u32,
        running: &HashMap<&Path, usize>,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let selected = path == self.directory;
        let sessions = running.get(path).copied().unwrap_or(0);
        let full: SharedString = match &branch {
            Some(branch) => format!("{}\nBranch: {branch}", path.display()),
            None => path.display().to_string(),
        }
        .into();
        let glyph = match place {
            Place::Folder | Place::Root => "icons/folder-closed.svg",
            Place::Primary => "icons/git-branch.svg",
            Place::Linked => "icons/git-fork.svg",
        };
        let (title, label) = match branch {
            Some(branch) => {
                let label = format!("Abrir: {name} ({branch})");
                (branch, label)
            }
            None => {
                let label = format!("Abrir: {name}");
                (name, label)
            }
        };
        let target = path.to_path_buf();
        button(id.clone(), label, wash(palette().text, 0.06))
            .group(id)
            .relative()
            .w_full()
            .h(px(28.))
            .flex_shrink_0()
            .gap(px(8.))
            .px(px(8.))
            .rounded(px(7.))
            .text_size(px(13.))
            .text_color(rgb(palette().text))
            .when(selected, |r| {
                r.bg(wash(tint, 0.14)).child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(7.))
                        .bottom(px(7.))
                        .w(px(2.))
                        .rounded_full()
                        .bg(rgb(tint)),
                )
            })
            .aria_description(described(&full, sessions))
            .aria_selected(selected)
            .tooltip(move |w, cx| Tooltip::new(full.clone()).build(w, cx))
            .on_click(cx.listener(move |v, _, w, cx| v.choose(target.clone(), w, cx)))
            .child(
                svg()
                    .path(glyph)
                    .size(px(13.))
                    .flex_none()
                    .text_color(rgb(if selected { tint } else { palette().muted })),
            )
            .child(div().flex_1().min_w_0().truncate().child(title))
            .when(sessions > 0, |r| r.child(live_count(sessions)))
    }

    pub fn toggle_settings(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.settings {
            self.activate_tab(self.active, w, cx);
        } else {
            self.open_settings(w, cx);
        }
    }

    pub(crate) fn workspace_bar(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Div {
        self.sync_project_pickers(w, cx);
        let open = self.settings;
        let settings = button("settings", "Preferências", rgb(palette().raised))
            .aria_selected(open)
            .aria_description("Atalho: Ctrl+,")
            .w_full()
            .h(px(30.))
            .gap(px(9.))
            .px(px(8.))
            .rounded(px(7.))
            .text_size(px(13.))
            .text_color(rgb(if open { palette().text } else { palette().muted }))
            .when(open, |r| r.bg(rgb(palette().selected)))
            .on_click(cx.listener(|v, _, w, cx| v.toggle_settings(w, cx)))
            .child(
                svg()
                    .path("icons/settings.svg")
                    .size(px(15.))
                    .flex_none()
                    .text_color(rgb(if open { palette().accent } else { palette().muted })),
            )
            .child(div().flex_1().child("Preferências"))
            .child(
                div()
                    .flex_none()
                    .px(px(5.))
                    .rounded(px(4.))
                    .border_1()
                    .border_color(rgb(palette().line))
                    .text_size(px(11.))
                    .text_color(rgb(palette().faint))
                    .child("Ctrl+,"),
            );
        div()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(rgb(palette().frame))
            .text_color(rgb(palette().text))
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
                    .overflow_y_scrollbar()
                    .px(px(4.))
                    .py(px(8.))
                    .child(self.projects(cx)),
            )
            .child(
                // Solid footer: the dot field would otherwise run behind the label.
                div()
                    .flex_shrink_0()
                    .bg(rgb(palette().frame))
                    .border_t_1()
                    .border_color(rgb(palette().line))
                    .px(px(6.))
                    // The window's 8px bottom margin sits below; this centers the button
                    // between the divider and the window edge.
                    .pt(px(12.))
                    .pb(px(0.))
                    .child(settings),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Preferences, ProjectListing, build_profile, exclusive_contexts, project_places};
    use crate::worktrees::Tree;
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};

    #[test]
    fn each_build_in_its_checkout_gets_its_own_profile_and_installed_ones_share_the_main() {
        let checkout = Path::new(r"C:\src\Phoenix IDE\dev");
        let fast = build_profile(&checkout.join(r"target\fast\phoenix.exe"), checkout).unwrap();
        let debug = build_profile(&checkout.join(r"target\debug\phoenix.exe"), checkout).unwrap();
        assert!(fast.starts_with("dev-fast-") && debug.starts_with("dev-debug-"));
        let other = Path::new(r"C:\src\Phoenix IDE\feature");
        let elsewhere = build_profile(&other.join(r"target\fast\phoenix.exe"), other).unwrap();
        assert_ne!(fast[fast.len() - 8..], elsewhere[elsewhere.len() - 8..]);
        let shouted = Path::new(r"C:\SRC\Phoenix IDE\DEV\target\fast\PHOENIX.exe");
        assert_eq!(build_profile(shouted, checkout).as_deref(), Some(fast.as_str()));
        let installed = Path::new(r"C:\Users\Dev\AppData\Local\Programs\Phoenix IDE\phoenix.exe");
        assert_eq!(build_profile(installed, checkout), None);
        assert_eq!(build_profile(Path::new(r"C:\src\Phoenix IDE\dev2\phoenix.exe"), checkout), None);
    }

    #[test]
    fn concurrent_instances_keep_each_others_changes_and_revocations() {
        let mut start: Preferences = serde_json::from_str(
            r#"{"folders":["a","b"],"full_access_agents":["codex","omp"],"programs":[null,"codex-a"],"project_colors":{"a":1}}"#,
        )
        .unwrap();
        start.theme = crate::theme::AppearanceTheme::ALL[0];
        let base = start.clone();

        // The other instance already saved: revoked codex, removed b, recolored a, changed theme.
        let mut latest = start.clone();
        latest.full_access_agents.remove("codex");
        latest.folders.retain(|f| f != Path::new("b"));
        latest.project_colors.insert("a".into(), 2);
        latest.theme = crate::theme::AppearanceTheme::ALL[1];

        // This instance, still holding the old profile, makes unrelated changes.
        let mut mine = start;
        mine.full_access_agents.insert("claude".into());
        mine.folders.push("c".into());
        mine.programs[3] = Some("omp-c".into());
        mine.agent_chat = true;
        mine.file_icon_style = crate::file_icons::Style::Classic;
        mine.codex_limits = false;
        mine.rebase(&base, &mut latest);

        assert_eq!(latest.full_access_agents, ["claude", "omp"].map(String::from).into());
        assert_eq!(latest.folders, [PathBuf::from("a"), "c".into()]);
        assert_eq!(latest.project_colors.get(Path::new("a")), Some(&2));
        assert_eq!(latest.theme, crate::theme::AppearanceTheme::ALL[1]);
        assert_eq!(latest.programs[1].as_deref(), Some(Path::new("codex-a")));
        assert_eq!(latest.programs[3].as_deref(), Some(Path::new("omp-c")));
        assert!(latest.agent_chat);
        assert!(latest.file_icon_style == crate::file_icons::Style::Classic);
        assert!(!latest.codex_limits, "turning a provider off reaches the shared profile");
        assert!(latest.claude_limits, "profiles from before the setting keep the limits on");
    }

    #[test]
    fn sibling_subfolders_of_one_checkout_never_share_a_row() {
        let repo = Path::new("repo");
        let a = repo.join("a");
        let b = repo.join("b");
        let child = a.join("child");
        let tree = |folder: &Path| Tree {
            path: repo.into(), folder: folder.into(), branch: Some("main".into()), primary: true, lock: None,
        };
        let own = [tree(&a)];
        let rows: Vec<_> = project_places(&a, Some(&own)).map(|(p, _)| p).collect();
        assert_eq!(rows, [a.as_path()]);
        let folders = vec![a.clone(), child.clone(), b.clone()];
        let listing = |rows| {
            let mut project = ProjectListing::default();
            project.finish(Some(rows));
            project
        };
        let listings = HashMap::from([
            (a.clone(), listing(vec![tree(&a)])), (child.clone(), listing(vec![tree(&child)])), (b.clone(), listing(vec![tree(&b)])),
        ]);
        assert_eq!(exclusive_contexts(std::slice::from_ref(&a), &folders, &listings), HashSet::from([a.clone()]));
    }

    #[test]
    fn an_inconclusive_listing_never_grants_exclusive_ownership_of_shared_tabs() {
        let repo = PathBuf::from("shared");
        let a = repo.join("a");
        let b = repo.join("b");
        let folders = [a.clone(), b.clone()];
        let tree = Tree { path: repo.clone(), folder: a.clone(), branch: None, primary: true, lock: None };
        let mut listings = HashMap::<_, ProjectListing>::new();
        listings.entry(a.clone()).or_default().finish(Some(vec![tree.clone()]));
        assert!(exclusive_contexts(std::slice::from_ref(&a), &folders, &listings).is_empty());
        assert_eq!(
            exclusive_contexts(&folders, &folders, &listings),
            HashSet::from([a.clone(), b.clone()]),
            "removing every project that lists a folder owns it",
        );
        let other = listings.entry(b.clone()).or_default();
        other.finish(Some(vec![tree]));
        other.finish(None);
        assert_eq!(other.trees[0].path, repo, "the last shared checkout stays navigable");
        assert!(exclusive_contexts(std::slice::from_ref(&a), &folders, &listings).is_empty());
        listings.get_mut(&b).unwrap().finish(Some(Vec::new()));
        assert_eq!(exclusive_contexts(std::slice::from_ref(&a), &folders, &listings), HashSet::from([a]));
    }

    #[test]
    fn appearance_survives_restarting_and_old_profiles_get_the_defaults() {
        let mut prefs: Preferences = serde_json::from_str(r#"{"agent_chat":true}"#).unwrap();
        assert_eq!(prefs.theme.name(), "Grafite");
        assert_eq!(prefs.ui_font, "Inter");
        assert!(prefs.file_icon_style == crate::file_icons::Style::ByType);
        prefs.file_icon_style = crate::file_icons::Style::Classic;
        assert!(prefs.primary_color.is_none());
        assert!(prefs.primary_button_text.is_none());
        prefs.primary_button_text = Some(gpui::rgb(0xffffff));
        prefs.primary_color = Some(gpui::rgba(0xf6802acc));
        for theme in crate::theme::AppearanceTheme::ALL {
            prefs.theme = theme;
            prefs.ui_font = "JetBrains Mono".into();
            let saved = serde_json::to_vec(&prefs).unwrap();
            let reopened: Preferences = serde_json::from_slice(&saved).unwrap();
            assert_eq!(reopened.theme, theme);
            assert!(reopened.file_icon_style == crate::file_icons::Style::Classic);
            assert_eq!(reopened.primary_color, prefs.primary_color);
            assert_eq!(reopened.primary_button_text, prefs.primary_button_text);
            assert_eq!(reopened.ui_font, "JetBrains Mono");
            assert!(reopened.agent_chat);
        }
    }

    #[test]
    fn chat_mode_is_opt_in_and_persists_for_new_sessions() {
        let mut prefs: Preferences = serde_json::from_str(r#"{"current":"project"}"#).unwrap();
        assert!(!prefs.agent_chat);
        prefs.agent_chat = true;
        let restored: Preferences = serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert!(restored.agent_chat);
        assert_eq!(restored.current, prefs.current);
    }

    #[test]
    fn full_access_is_opt_in_and_specific_to_the_agent() {
        let mut prefs: Preferences = serde_json::from_str(r#"{"agent_chat":true}"#).unwrap();
        assert!(prefs.full_access_agents.is_empty());
        prefs.full_access_agents.insert("omp".into());
        let restored: Preferences = serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert!(restored.full_access_agents.contains("omp"));
        assert!(!restored.full_access_agents.contains("codex"));
        assert_eq!(restored.full_access_agents.len(), 1);
    }

    #[test]
    fn existing_cli_paths_survive_adding_opencode() {
        let mut prefs: Preferences = serde_json::from_str(
            r#"{"current":"project","programs":[null,"custom-codex",null,"custom-omp"]}"#,
        )
        .unwrap();
        assert_eq!(prefs.current.as_deref(), Some(Path::new("project")));
        assert_eq!(prefs.programs[1].as_deref(), Some(Path::new("custom-codex")));
        assert_eq!(prefs.programs[3].as_deref(), Some(Path::new("custom-omp")));
        assert!(prefs.programs[4].is_none());

        prefs.programs[4] = Some(PathBuf::from("custom-opencode"));
        let saved = serde_json::to_vec(&prefs).unwrap();
        let restored: Preferences = serde_json::from_slice(&saved).unwrap();
        assert_eq!(restored.programs, prefs.programs);
    }
}
