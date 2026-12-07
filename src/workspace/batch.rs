//! "Adicionar vários projetos": pick a parent folder and register the subfolders the user
//! checks as projects, at the rail's root or in a workspace.
use crate::{Phoenix, modal, theme::palette};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Disableable, IndexPath,
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
    searchable_list::SearchableVec,
    scroll::ScrollableElement,
    select::{Select, SelectState},
    tooltip::Tooltip,
};
use rfd::AsyncFileDialog;
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// A first-level subfolder of the chosen parent.
struct Candidate {
    name: String,
    path: PathBuf,
    checked: bool,
    /// Already a project; it can't be added twice.
    listed: bool,
}

enum Listing {
    Unchosen,
    Loading,
    Ready(Vec<Candidate>),
    Failed(String),
}

struct BatchForm {
    owner: WeakEntity<Phoenix>,
    parent: Option<PathBuf>,
    listing: Listing,
    /// Row 0 is the rail's root; row `n` is `workspaces[n - 1]`.
    workspace: Entity<SelectState<SearchableVec<SharedString>>>,
    workspaces: Vec<String>,
    choose_focus: FocusHandle,
    _load: Option<Task<()>>,
}

/// Visible first-level subfolders by name, ignoring case. Dot folders and folders
/// Windows marks hidden or system are left out.
fn subfolders(parent: &Path) -> io::Result<Vec<(String, PathBuf)>> {
    let mut found: Vec<_> = fs::read_dir(parent)?
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()) && !hidden(entry))
        .map(|entry| (entry.file_name().to_string_lossy().into_owned(), entry.path()))
        .collect();
    found.sort_by_cached_key(|(name, _)| name.to_lowercase());
    Ok(found)
}

fn hidden(entry: &fs::DirEntry) -> bool {
    let dotted = entry.file_name().to_string_lossy().starts_with('.');
    #[cfg(windows)]
    let flagged = {
        const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
        entry.metadata().is_ok_and(|m| m.file_attributes() & HIDDEN_OR_SYSTEM != 0)
    };
    #[cfg(not(windows))]
    let flagged = false;
    dotted || flagged
}

impl BatchForm {
    fn choose(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let picker = AsyncFileDialog::new().set_parent(w).set_title("Pasta principal dos projetos");
        cx.spawn_in(w, async move |form, cx| {
            let Some(folder) = picker.pick_folder().await else { return };
            let _ = form.update(cx, |form, cx| form.list(folder.path().to_path_buf(), cx));
        })
        .detach();
    }

    /// Read `parent`'s subfolders in the background; a newer choice drops this read.
    fn list(&mut self, parent: PathBuf, cx: &mut Context<Self>) {
        let read = cx.background_spawn({
            let parent = parent.clone();
            async move { subfolders(&parent) }
        });
        self.parent = Some(parent);
        self.listing = Listing::Loading;
        self._load = Some(cx.spawn(async move |form, cx| {
            let result = read.await;
            let _ = form.update(cx, |form, cx| {
                let projects = form.owner.upgrade().map(|v| v.read(cx).prefs.folders.clone()).unwrap_or_default();
                form.listing = match result {
                    Ok(found) => Listing::Ready(
                        found
                            .into_iter()
                            .map(|(name, path)| Candidate {
                                listed: projects.contains(&path),
                                name,
                                path,
                                checked: false,
                            })
                            .collect(),
                    ),
                    Err(e) => Listing::Failed(format!("Não foi possível ler a pasta: {e}")),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn checked(&self) -> impl Iterator<Item = &Candidate> {
        let all = match &self.listing {
            Listing::Ready(all) => all.as_slice(),
            _ => &[],
        };
        all.iter().filter(|c| c.checked && !c.listed)
    }

    fn submit(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let roots: Vec<PathBuf> = self.checked().map(|c| c.path.clone()).collect();
        if roots.is_empty() {
            return;
        }
        let row = self.workspace.read(cx).selected_index(cx).map_or(0, |ix| ix.row);
        let workspace = row.checked_sub(1).and_then(|ix| self.workspaces.get(ix)).cloned();
        let _ = self.owner.update(cx, |v, cx| v.add_projects(roots, workspace, cx));
        modal::cancel(w, cx);
    }
}

impl Render for BatchForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let label = |text: &'static str| div().text_size(px(12.)).text_color(rgb(p.muted)).child(text);
        let note = |text: String| div().py(px(6.)).text_size(px(12.)).text_color(rgb(p.faint)).child(text);
        let folder = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(match &self.parent {
                Some(parent) => {
                    let path: SharedString = parent.display().to_string().into();
                    div()
                        .id("batch-parent")
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(super::folder_name(parent))
                        .tooltip(move |w, cx| Tooltip::new(path.clone()).build(w, cx))
                }
                None => div()
                    .id("batch-parent")
                    .flex_1()
                    .min_w_0()
                    .text_size(px(13.))
                    .text_color(rgb(p.faint))
                    .child("Nenhuma pasta escolhida"),
            })
            .child(
                Button::new("batch-choose")
                    .outline()
                    .label("Escolher…")
                    .cursor_pointer()
                    .track_focus(&self.choose_focus)
                    .on_click(cx.listener(|form, _, w, cx| form.choose(w, cx))),
            );
        let list = match &self.listing {
            Listing::Unchosen => note("Escolha a pasta para ver as subpastas dela.".into()).into_any_element(),
            Listing::Loading => note("Lendo subpastas…".into()).into_any_element(),
            Listing::Failed(error) => div()
                .py(px(6.))
                .text_size(px(12.))
                .text_color(rgb(p.git_deleted))
                .child(error.clone())
                .into_any_element(),
            Listing::Ready(all) if all.is_empty() => note("Nenhuma subpasta encontrada.".into()).into_any_element(),
            Listing::Ready(all) => {
                let open = all.iter().filter(|c| !c.listed).count();
                let marked = all.iter().filter(|c| c.checked && !c.listed).count();
                let toggle_all = Checkbox::new("batch-all")
                    .label("Marcar todas")
                    .checked(open > 0 && marked == open)
                    .indeterminate(marked > 0 && marked < open)
                    .disabled(open == 0)
                    .on_click(cx.listener(|form, checked: &bool, _, cx| {
                        if let Listing::Ready(all) = &mut form.listing {
                            for c in all.iter_mut().filter(|c| !c.listed) {
                                c.checked = *checked;
                            }
                        }
                        cx.notify();
                    }));
                let mut rows = div()
                    .id("batch-folders")
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .max_h(px(240.))
                    .overflow_y_scrollbar()
                    .py(px(4.));
                for (ix, candidate) in all.iter().enumerate() {
                    rows = rows.child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Checkbox::new(("batch-folder", ix))
                                    .label(candidate.name.clone())
                                    .checked(candidate.checked || candidate.listed)
                                    .disabled(candidate.listed)
                                    .on_click(cx.listener(move |form, checked: &bool, _, cx| {
                                        if let Listing::Ready(all) = &mut form.listing {
                                            all[ix].checked = *checked;
                                        }
                                        cx.notify();
                                    })),
                            )
                            .when(candidate.listed, |row| {
                                row.child(div().text_size(px(11.)).text_color(rgb(p.faint)).child("já na lista"))
                            }),
                    );
                }
                // The modal's fill hides unchecked boxes; the panel fill shows them.
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(10.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(p.line))
                    .bg(rgb(p.panel))
                    .child(toggle_all)
                    .child(div().h(px(1.)).bg(rgb(p.line)))
                    .child(rows)
                    .into_any_element()
            }
        };
        let count = self.checked().count();
        let action = match count {
            0 => "Adicionar".to_owned(),
            1 => "Adicionar 1 projeto".to_owned(),
            n => format!("Adicionar {n} projetos"),
        };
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
                    .child(div().text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).child("Adicionar vários projetos"))
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(rgb(p.muted))
                            .child("Cada subpasta marcada vira um projeto."),
                    ),
            )
            .child(
                div()
                    .px(px(20.))
                    .pb(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(label("Pasta principal"))
                    .child(folder)
                    .child(div().h(px(8.)))
                    .child(label("Workspace"))
                    .child(Select::new(&self.workspace).menu_max_h(px(240.)).accessibility_label("Workspace"))
                    .child(div().h(px(8.)))
                    .child(label("Subpastas"))
                    .child(list),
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
                        Button::new("batch-cancel")
                            .ghost()
                            .label("Cancelar")
                            .cursor_pointer()
                            .on_click(|_, w, cx| modal::cancel(w, cx)),
                    )
                    .child(
                        Button::new("batch-submit")
                            .primary()
                            .label(action)
                            .disabled(count == 0)
                            .when(count > 0, |b| b.cursor_pointer())
                            .on_click(cx.listener(|form, _, w, cx| form.submit(w, cx))),
                    ),
            )
    }
}

impl Phoenix {
    pub(super) fn open_batch_add(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let owner = cx.weak_entity();
        let workspaces = self.prefs.workspaces.clone();
        let rows: Vec<SharedString> = std::iter::once("Raiz da lista".into())
            .chain(workspaces.iter().map(|name| SharedString::from(name.clone())))
            .collect();
        let workspace = cx.new(|cx| SelectState::new(SearchableVec::new(rows), Some(IndexPath::new(0)), w, cx));
        let choose_focus = cx.focus_handle();
        let form = cx.new(|_| BatchForm {
            owner,
            parent: None,
            listing: Listing::Unchosen,
            workspace,
            workspaces,
            choose_focus: choose_focus.clone(),
            _load: None,
        });
        modal::form("Adicionar vários projetos", px(560.), form.into(), &choose_focus, &self.workspace_focus, w, cx);
    }

    /// Register `roots` as projects, in `workspace` if it still exists; the open folder stays.
    fn add_projects(&mut self, roots: Vec<PathBuf>, workspace: Option<String>, cx: &mut Context<Self>) {
        let workspace = workspace.filter(|name| self.prefs.workspaces.contains(name));
        for root in roots {
            if self.prefs.folders.contains(&root) {
                continue;
            }
            self.prefs.folders.push(root.clone());
            if let Some(name) = &workspace {
                self.prefs.move_project(&root, Some(name));
            }
            self.load_trees(root, cx);
        }
        if let Some(name) = &workspace {
            self.collapsed_workspaces.remove(name);
        }
        self.persist();
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::subfolders;
    use std::fs;

    #[test]
    fn only_visible_first_level_folders_are_offered_in_name_order() {
        let parent = tempfile::tempdir().unwrap();
        for dir in ["h5", "Interlude", ".git", "Fafurion/nested"] {
            fs::create_dir_all(parent.path().join(dir)).unwrap();
        }
        fs::write(parent.path().join("readme.txt"), "").unwrap();
        let names: Vec<_> = subfolders(parent.path()).unwrap().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["Fafurion", "h5", "Interlude"]);
    }
}
