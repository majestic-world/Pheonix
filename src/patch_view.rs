use crate::{
    repository::{self, Change, Patch, Side},
    theme::palette,
};
use gpui::{prelude::*, *};
use gpui_kit::component::diff::{
    Diff, DiffFile, DiffFileStatus, DiffHunkSeparator, DiffMode, DiffState,
};
use std::{path::PathBuf, sync::Arc};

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
    generation: u64,
}

impl PatchView {
    pub fn new(root: PathBuf, change: Change, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            root,
            change: None,
            columns: None,
            body: Body::Notice("Carregando comparação…".into()),
            bytes: None,
            generation: 0,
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
        let task = cx.background_spawn(async move {
            repository::patch(&root, &change, cached.as_deref().map(Vec::as_slice))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                match result {
                    Ok(None) => return, // Keep the exact selection, folds and scroll handles.
                    Ok(Some(Patch { bytes, files })) => {
                        view.bytes = Some(Arc::new(bytes));
                        view.install(files, cx);
                    }
                    Err(error) => {
                        view.bytes = None;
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

impl Render for PatchView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                panel.child(columns.render())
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
            Body::Code(state) => panel.child(
                div().flex_1().min_w_0().min_h_0().overflow_hidden().child(
                    Diff::new(state)
                        .header_visible(state.read(cx).files().len() > 1)
                        .hunk_separator(DiffHunkSeparator::LineInfo)
                        .size_full(),
                ),
            ),
        }
    }
}
