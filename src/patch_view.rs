use crate::{
    repository::{self, Change, Patch, Side},
    theme::palette,
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    ActiveTheme,
    diff::{Diff, DiffFile, DiffFileStatus, DiffHunkSeparator, DiffLinePosition, DiffMode, DiffSide, DiffState},
    tooltip::Tooltip,
};
use std::{cell::Cell, path::PathBuf, rc::Rc, sync::Arc};

/// What a group of consecutive changed lines does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Added,
    Deleted,
    Modified,
}

/// A group of consecutive changed lines: where it starts and on which display row.
#[derive(Clone, Debug)]
struct Group {
    position: DiffLinePosition,
    row: usize,
    rows: usize,
    kind: Kind,
}

/// The changes of a patch laid out over its display rows, for the overview ruler.
#[derive(Default)]
struct Overview {
    groups: Vec<Group>,
    rows: usize,
}

/// Read the change groups from the unified patch the view shows. `split` pairs deleted
/// and added lines on one row, as the split view draws them.
fn overview(bytes: &[u8], files: &[DiffFile], split: bool) -> Overview {
    struct Open {
        deleted: usize,
        added: usize,
        first_old: usize,
        first_new: usize,
        row: usize,
    }
    let mut out = Overview::default();
    let mut file: Option<usize> = None;
    let (mut old, mut new, mut in_hunk) = (0, 0, false);
    let mut open: Option<Open> = None;
    let flush = |open: &mut Option<Open>, out: &mut Overview, file: Option<usize>| {
        let (Some(group), Some(path)) = (open.take(), file.and_then(|ix| files.get(ix)).map(DiffFile::path)) else {
            return;
        };
        let rows = if split { group.deleted.max(group.added) } else { group.deleted + group.added };
        let (kind, position) = match (group.deleted, group.added) {
            (0, _) => (Kind::Added, DiffLinePosition::new(path.clone(), DiffSide::Modified, group.first_new)),
            (_, 0) => (Kind::Deleted, DiffLinePosition::new(path.clone(), DiffSide::Original, group.first_old)),
            _ => (Kind::Modified, DiffLinePosition::new(path.clone(), DiffSide::Modified, group.first_new)),
        };
        out.groups.push(Group { position, row: group.row, rows, kind });
        out.rows = group.row + rows;
    };
    for line in String::from_utf8_lossy(bytes).lines() {
        if line.starts_with("diff --git ") {
            flush(&mut open, &mut out, file);
            file = Some(file.map_or(0, |ix| ix + 1));
            in_hunk = false;
            // A file's header row shows when the patch holds several files.
            if files.len() > 1 {
                out.rows += 1;
            }
            continue;
        }
        if let Some(header) = line.strip_prefix("@@ ") {
            flush(&mut open, &mut out, file);
            let start = |sign: char| {
                header.split_whitespace().find_map(|part| part.strip_prefix(sign))
                    .and_then(|range| range.split(',').next()?.parse::<usize>().ok())
                    .unwrap_or(1)
            };
            (old, new, in_hunk) = (start('-'), start('+'), true);
            continue;
        }
        if !in_hunk {
            continue;
        }
        match line.as_bytes().first() {
            Some(b'-') | Some(b'+') => {
                let group = open.get_or_insert(Open { deleted: 0, added: 0, first_old: old, first_new: new, row: out.rows });
                if line.starts_with('-') {
                    group.deleted += 1;
                    old += 1;
                } else {
                    group.added += 1;
                    new += 1;
                }
            }
            Some(b'\\') => {}
            _ => {
                flush(&mut open, &mut out, file);
                out.rows += 1;
                old += 1;
                new += 1;
            }
        }
    }
    flush(&mut open, &mut out, file);
    out
}

struct Column {
    title: &'static str,
    detail: SharedString,
}

impl Column {
    fn render(&self) -> Stateful<Div> {
        div()
            .id(self.title)
            .role(Role::ColumnHeader)
            .aria_label(self.title)
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap_2()
            .px_3()
            .text_sm()
            .child(div().flex_none().child(self.title))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(rgb(palette().muted))
                    .child(self.detail.clone()),
            )
    }
}

enum Columns {
    One(Column),
    Two(Column, Column),
}

impl Columns {
    fn new(change: &Change) -> Self {
        let (old_source, new_source): (String, String) = match &change.side {
            Side::Index => ("HEAD".into(), "Índice".into()),
            Side::Worktree => ("Índice".into(), "Cópia de trabalho".into()),
            Side::Branch(fork) => (
                format!("Base {}", fork.get(..7).unwrap_or(fork)),
                "HEAD".into(),
            ),
            Side::Commit { parent, sha } => (
                format!("Pai {}", parent.get(..7).unwrap_or(parent)),
                format!("Commit {}", sha.get(..7).unwrap_or(sha)),
            ),
        };
        let old_path = change.previous.as_ref().unwrap_or(&change.path);
        match change.code {
            'A' | '?' => Self::One(Column {
                title: "Depois",
                detail: format!("Arquivo novo · {new_source}: {}", change.path).into(),
            }),
            'D' => Self::One(Column {
                title: "Antes",
                detail: format!("Arquivo excluído · {old_source}: {old_path}").into(),
            }),
            _ => Self::Two(
                Column {
                    title: "Antes",
                    detail: format!("{old_source}: {old_path}").into(),
                },
                Column {
                    title: "Depois",
                    detail: format!("{new_source}: {}", change.path).into(),
                },
            ),
        }
    }

    fn render(&self) -> Stateful<Div> {
        let row = div()
            .id("comparison-columns")
            .role(Role::Row)
            .w_full()
            .h(px(32.))
            .flex_none()
            .flex()
            .bg(rgb(palette().raised))
            .border_b_1()
            .border_color(rgb(palette().line));
        match self {
            Self::One(column) => row.child(column.render()),
            Self::Two(old, new) => row
                .child(old.render().border_r_1().border_color(rgb(palette().line)))
                .child(new.render()),
        }
    }
}

enum Body {
    Notice(SharedString),
    Code(Entity<DiffState>),
}

pub struct PatchView {
    root: PathBuf,
    change: Option<Change>,
    columns: Option<Columns>,
    body: Body,
    bytes: Option<Arc<Vec<u8>>>,
    overview: Overview,
    generation: u64,
    /// A newly shown comparison still has to scroll to its first change.
    reveal_first: bool,
    /// Height of the code area at the last paint; the first change is centered in it.
    height: Rc<Cell<Option<Pixels>>>,
}

impl PatchView {
    pub fn new(root: PathBuf, change: Change, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            root,
            change: None,
            columns: None,
            body: Body::Notice("Carregando comparação…".into()),
            bytes: None,
            overview: Overview::default(),
            generation: 0,
            reveal_first: false,
            height: Rc::default(),
        };
        view.reload(Some(change), cx);
        view
    }

    pub fn reload(&mut self, change: Option<Change>, cx: &mut Context<Self>) {
        if self.change != change {
            self.columns = change.as_ref().map(Columns::new);
            self.change = change.clone();
            self.bytes = None;
            self.body = Body::Notice(
                if change.is_some() {
                    "Carregando comparação…"
                } else {
                    "Esta alteração não existe mais."
                }
                .into(),
            );
            cx.notify();
        }
        self.generation += 1;
        let generation = self.generation;
        let Some(change) = change else { return };
        let root = self.root.clone();
        let cached = self.bytes.clone();
        let split = matches!(self.columns, Some(Columns::Two(..)));
        let task = cx.background_spawn(async move {
            repository::patch(&root, &change, cached.as_deref().map(Vec::as_slice)).map(|patch| {
                patch.map(|patch| {
                    let overview = overview(&patch.bytes, &patch.files, split);
                    (patch, overview)
                })
            })
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                match result {
                    Ok(None) => return, // Keep the exact selection, folds and scroll handles.
                    Ok(Some((Patch { bytes, files }, overview))) => {
                        view.bytes = Some(Arc::new(bytes));
                        view.overview = overview;
                        view.install(files, cx);
                    }
                    Err(error) => {
                        view.bytes = None;
                        view.overview = Overview::default();
                        view.body = Body::Notice(
                            format!("Não foi possível exibir a comparação. {error}").into(),
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn install(&mut self, files: Vec<DiffFile>, cx: &mut Context<Self>) {
        if let Some(notice) = patch_notice(&files) {
            self.body = Body::Notice(notice.into());
        } else if let Body::Code(state) = &self.body {
            state.update(cx, |diff, cx| diff.set_files(files, cx));
        } else {
            self.reveal_first = true;
            let split = matches!(self.columns, Some(Columns::Two(..)));
            self.body = Body::Code(cx.new(|cx| {
                let diff = DiffState::new(files, cx).with_context_lines(None);
                if split {
                    diff.with_mode(DiffMode::Split)
                } else {
                    diff
                }
            }));
        }
    }

    /// Scroll a newly shown comparison to its first change, with as many lines above it
    /// as keep it centered in the code area. Waits a frame when the area is not laid out yet.
    fn reveal_first_change(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Body::Code(state) = &self.body else { return };
        if !self.reveal_first {
            return;
        }
        let Some(height) = self.height.get() else {
            let this = cx.weak_entity();
            w.on_next_frame(move |_, cx| {
                let _ = this.update(cx, |_, cx| cx.notify());
            });
            return;
        };
        self.reveal_first = false;
        let Some(group) = self.overview.groups.first() else { return };
        // Diff rows are 1.6 times the code font, as the diff element lays them out.
        let row = f32::from(w.rem_size()) * f32::from(cx.theme().mono_font_size) / 16. * 1.6;
        let visible = (f32::from(height) / row) as usize;
        let margin = visible.saturating_sub(group.rows) / 2;
        let position = &group.position;
        let line = |line: usize| DiffLinePosition::new(position.path().clone(), position.side(), line);
        state.update(cx, |diff, cx| {
            // The patch may carry only a few lines of context above the change: start from
            // the earliest wanted line it holds.
            let first = position.line().saturating_sub(margin).max(1);
            let target = (first..position.line()).map(line).find(|above| diff.has_line(above)).unwrap_or_else(|| position.clone());
            diff.scroll_to_line(target, cx);
        });
    }

    /// Show the first change again, as when the comparison was opened.
    pub fn reveal_first_again(&mut self, cx: &mut Context<Self>) {
        if matches!(self.body, Body::Code(_)) {
            self.reveal_first = true;
            cx.notify();
        }
    }
}

fn patch_notice(files: &[DiffFile]) -> Option<&'static str> {
    let Some(file) = files.first() else {
        return Some("Não há diferenças para exibir.");
    };
    if files.iter().any(DiffFile::is_binary) {
        return Some("Arquivo binário. Não há comparação de texto disponível.");
    }
    if files
        .iter()
        .any(|file| file.additions() != 0 || file.deletions() != 0)
    {
        return None;
    }
    Some(match file.status() {
        DiffFileStatus::Added => "O novo arquivo está vazio.",
        DiffFileStatus::Deleted => "O arquivo excluído estava vazio.",
        DiffFileStatus::Renamed => "O arquivo foi renomeado sem alterações no conteúdo.",
        DiffFileStatus::Copied => "O arquivo foi copiado sem alterações no conteúdo.",
        _ => "Somente os metadados do arquivo mudaram. Não há diferenças de texto.",
    })
}

impl PatchView {
    /// The count of changes and the arrows that step through them.
    fn navigator(&self, state: &Entity<DiffState>) -> Div {
        let count = self.overview.groups.len();
        let step = |id: &'static str, label: &'static str, glyph: &'static str, next: bool| {
            let state = state.clone();
            div()
                .id(id)
                .role(Role::Button)
                .aria_label(label)
                .size(px(24.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .cursor_pointer()
                .hover(|s| s.bg(rgb(palette().selected)))
                .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
                .on_click(move |_, _, cx| {
                    state.update(cx, |diff, cx| if next { diff.next_change(cx) } else { diff.previous_change(cx) })
                })
                .child(svg().path(glyph).size(px(14.)).text_color(rgb(palette().muted)))
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(2.))
            .px(px(8.))
            .border_l_1()
            .border_color(rgb(palette().line))
            .child(
                div()
                    .pr(px(6.))
                    .text_xs()
                    .text_color(rgb(palette().muted))
                    .child(if count == 1 { "1 diferença".to_owned() } else { format!("{count} diferenças") }),
            )
            .child(step("previous-change", "Diferença anterior", "icons/arrow-up.svg", false))
            .child(step("next-change", "Próxima diferença", "icons/arrow-down.svg", true))
    }

    /// Marks where each change sits in the whole file; a click scrolls to it.
    fn ruler(&self, state: &Entity<DiffState>) -> Stateful<Div> {
        let total = self.overview.rows.max(1) as f32;
        let p = palette();
        div()
            .id("change-overview")
            .role(Role::Group)
            .aria_label("Mapa das diferenças")
            .relative()
            .flex_none()
            .w(px(12.))
            .h_full()
            .border_l_1()
            .border_color(rgb(p.line))
            .bg(rgb(p.raised))
            .children(self.overview.groups.iter().enumerate().map(|(ix, group)| {
                let color = match group.kind {
                    Kind::Added => p.git_added,
                    Kind::Deleted => p.git_deleted,
                    Kind::Modified => p.git_modified,
                };
                let (state, position) = (state.clone(), group.position.clone());
                div()
                    .id(("change-mark", ix))
                    .absolute()
                    .left(px(2.))
                    .right(px(2.))
                    .top(relative(group.row as f32 / total))
                    .h(relative(group.rows as f32 / total))
                    .min_h(px(3.))
                    .rounded(px(1.))
                    .bg(rgb(color))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| state.update(cx, |diff, cx| diff.scroll_to_line(position.clone(), cx)))
            }))
    }
}

impl Render for PatchView {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal_first_change(w, cx);
        let state = match &self.body {
            Body::Code(state) if !self.overview.groups.is_empty() => Some(state),
            _ => None,
        };
        let panel = div()
            .id("git-comparison")
            .role(Role::Group)
            .aria_label("Comparação Git")
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(rgb(palette().panel))
            .text_color(rgb(palette().text))
            .when_some(self.columns.as_ref(), |panel, columns| {
                panel.child(columns.render().when_some(state, |row, state| row.child(self.navigator(state))))
            });
        match &self.body {
            Body::Notice(text) => panel.child(
                div()
                    .id("comparison-status")
                    .role(Role::Status)
                    .aria_label(text.clone())
                    .p_3()
                    .text_sm()
                    .text_color(rgb(palette().muted))
                    .child(text.clone()),
            ),
            Body::Code(diff) => panel.child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .overflow_hidden()
                    .flex()
                    .child({
                        let height = self.height.clone();
                        canvas(move |bounds, _, _| height.set(Some(bounds.size.height)), |_, _, _, _| {})
                            .absolute()
                            .size_full()
                    })
                    .child(
                        div().flex_1().min_w_0().h_full().child(
                            Diff::new(diff)
                                .header_visible(diff.read(cx).files().len() > 1)
                                .hunk_separator(DiffHunkSeparator::LineInfo)
                                .size_full(),
                        ),
                    )
                    .when_some(state, |body, state| body.child(self.ruler(state))),
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, overview};
    use gpui_kit::component::diff::{DiffFile, DiffSide};

    #[test]
    fn change_groups_land_on_their_rows_and_lines() {
        let patch = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,6 +1,6 @@\n one\n-two\n+TWO\n three\n+new\n four\n-five\n six\n";
        let files = DiffFile::parse(patch).unwrap();
        let unified = overview(patch.as_bytes(), &files, false);
        let kinds: Vec<_> = unified.groups.iter().map(|g| (g.kind, g.row, g.rows)).collect();
        assert_eq!(kinds, [(Kind::Modified, 1, 2), (Kind::Added, 4, 1), (Kind::Deleted, 6, 1)]);
        assert_eq!(unified.rows, 8);
        let lines: Vec<_> = unified.groups.iter().map(|g| (g.position.side(), g.position.line())).collect();
        assert_eq!(lines, [(DiffSide::Modified, 2), (DiffSide::Modified, 4), (DiffSide::Original, 5)]);
        let split = overview(patch.as_bytes(), &files, true);
        assert_eq!(split.groups[0].rows, 1);
        assert_eq!(split.rows, 7);
    }
}
