//! The Commits pane at the bottom of the Git panel: the branch history, newest first, like
//! VS Code's graph. Opening a commit lists its files, each opening the usual comparison.
use super::{Review, Section};
use crate::{
    repository::{self, Commit, Snapshot},
    theme::*,
    workspace::{Entry, menu_entry, pill, wash},
};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon, IconName,
    menu::{ContextMenuExt, PopupMenu},
    scroll::ScrollableElement,
    tooltip::Tooltip,
};
use std::ops::Range;

/// File rows of an opened commit get ids clear of the commit rows.
const FILE_IDS: usize = 1 << 20;

enum HistoryRow {
    Commit(usize),
    File(usize, usize),
    Note(&'static str),
}

struct HistoryRows {
    commits: usize,
    open: Option<(usize, usize, Option<&'static str>)>,
}

impl HistoryRows {
    fn len(&self) -> usize {
        self.commits + self.open.map_or(0, |(_, children, _)| children)
    }

    fn get(&self, index: usize) -> Option<HistoryRow> {
        if index >= self.len() { return None; }
        if let Some((parent, children, note)) = self.open && index > parent {
            if index <= parent + children {
                return Some(match note {
                    Some(note) => HistoryRow::Note(note),
                    None => HistoryRow::File(parent, index - parent - 1),
                });
            }
            return Some(HistoryRow::Commit(index - children));
        }
        Some(HistoryRow::Commit(index))
    }
}

impl Review {
    fn history_rows(&self) -> HistoryRows {
        let history = self.repo.as_ref().map_or(&[][..], |repo| repo.history.as_slice());
        let open = self.open_commit.as_ref().and_then(|sha| {
            let index = history.iter().position(|commit| &commit.sha == sha)?;
            let (children, note) = match self.commit_files.get(sha) {
                None => (1, Some("Carregando arquivos…")),
                Some(Err(_)) => (1, Some("Não foi possível ler os arquivos deste commit.")),
                Some(Ok(files)) if files.is_empty() => (1, Some("Nenhum arquivo alterado.")),
                Some(Ok(files)) => (files.len(), None),
            };
            Some((index, children, note))
        });
        HistoryRows { commits: history.len(), open }
    }

    /// Open or close a commit; its files are read once, since a commit never changes.
    fn toggle_commit(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(repo) = &self.repo else { return };
        let Some(commit) = repo.history.get(index).cloned() else {
            return;
        };
        if self.open_commit.as_deref() == Some(commit.sha.as_str()) {
            self.open_commit = None;
            cx.notify();
            return;
        }
        self.open_commit = Some(commit.sha.clone());
        if !self.commit_files.contains_key(&commit.sha) {
            let root = repo.root.clone();
            let task = cx.background_spawn(async move {
                let files = repository::commit_changes(&root, &commit).map_err(|e| e.to_string());
                (commit.sha, files)
            });
            cx.spawn(async move |this, cx| {
                let (sha, files) = task.await;
                let _ = this.update(cx, |v, cx| {
                    v.commit_files.insert(sha, files);
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    fn history_list_rows(&self, range: Range<usize>, scale: f32, cx: &Context<Self>) -> Vec<AnyElement> {
        let Some(repo) = &self.repo else {
            return Vec::new();
        };
        let rows = self.history_rows();
        range
            .filter_map(|n| match rows.get(n)? {
                HistoryRow::Commit(i) => Some(self.commit_row(i, &repo.history, cx)),
                HistoryRow::File(i, j) => {
                    let commit = repo.history.get(i)?;
                    let change = self.commit_files.get(&commit.sha)?.as_ref().ok()?.get(j)?;
                    Some(self.change_row(FILE_IDS + n, Section::History, change, scale, cx))
                }
                HistoryRow::Note(text) => Some(
                    div()
                        .h(px(28.))
                        .pl(px(34.))
                        .flex()
                        .items_center()
                        .text_size(px(12.))
                        .text_color(rgb(palette().faint))
                        .child(text)
                        .into_any_element(),
                ),
            })
            .collect()
    }

    fn commit_row(&self, index: usize, history: &[Commit], cx: &Context<Self>) -> AnyElement {
        let commit = &history[index];
        let open = self.open_commit.as_deref() == Some(commit.sha.as_str());
        let (first, last) = (index == 0, index + 1 == history.len());
        let p = palette();
        let (tint, status) = if commit.local {
            (p.commit_unpushed, "Ainda não enviado")
        } else {
            (p.commit_pushed, "Enviado")
        };
        let tip: SharedString = format!(
            "{}\n{} <{}>\n{} · {}\n{status}",
            commit.subject,
            commit.author,
            commit.email,
            commit.short(),
            commit.date,
        )
        .into();
        // A rail through every commit, with a dot on each; HEAD's dot is a ring.
        let graph = div()
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(28.))
            .child(
                div()
                    .absolute()
                    .left(px(14.))
                    .w(px(1.))
                    .top(px(if first { 13. } else { 0. }))
                    .bottom(px(if last { 13. } else { 0. }))
                    .bg(rgb(palette().graph_line)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .top(px(9.))
                    .size(px(9.))
                    .rounded_full()
                    .border_2()
                    .border_color(rgb(tint))
                    .bg(rgb(if first { p.panel } else { tint })),
            );
        let refs = commit.refs.iter().take(2).map(|name| {
            let remote = name.contains('/') && !name.starts_with("tag: ");
            div()
                .flex_none()
                .max_w(px(110.))
                .truncate()
                .px(px(6.))
                .rounded_full()
                .text_size(px(11.))
                .bg(rgb(if remote { palette().raised } else { palette().accent_soft }))
                .text_color(rgb(if remote { palette().muted } else { palette().accent }))
                .child(name.clone())
        });
        let (sha, subject) = (commit.sha.clone(), commit.subject.clone());
        div()
            .id(("git-commit", index))
            .role(Role::Button)
            .aria_label(format!("Commit {}: {}. {status}", commit.short(), commit.subject))
            .aria_expanded(open)
            .relative()
            .w_full()
            .h(px(28.))
            .pl(px(30.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .cursor_pointer()
            .when(open, |d| d.bg(rgb(palette().raised)))
            .hover(|s| s.bg(rgb(palette().raised)))
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
            .on_click(cx.listener(move |v, _, _, cx| v.toggle_commit(index, cx)))
            .child(graph)
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .truncate()
                    .text_color(rgb(tint))
                    .when(first, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(commit.subject.clone()),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_shrink(1.)
                    .max_w(relative(0.35))
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(palette().faint))
                    .child(commit.author.clone()),
            )
            .child(div().flex_1())
            .children(refs)
            .when(commit.local, |d| {
                d.child(
                    svg()
                        .path("icons/arrow-up.svg")
                        .size(px(12.))
                        .flex_none()
                        .text_color(rgb(tint)),
                )
            })
            .context_menu(move |menu: PopupMenu, _, _| {
                let (hash, message) = (sha.clone(), subject.clone());
                menu.min_w(px(200.))
                    .item(menu_entry("Copiar hash", "icons/hash.svg", Entry::Normal).on_click(
                        move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(hash.clone())),
                    ))
                    .item(
                        menu_entry("Copiar mensagem", "icons/message-square.svg", Entry::Normal).on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(message.clone()))
                            },
                        ),
                    )
            })
            .into_any_element()
    }

    /// The pane under the changes: a header that folds it and the commit list.
    pub(super) fn history_pane(&self, repo: &Snapshot, cx: &Context<Self>) -> Option<Div> {
        if !repo.has_commits() {
            return None;
        }
        let collapsed = self.collapsed.contains(&Section::History);
        let local = repo.unpushed;
        let header = div()
            .id("git-history")
            .role(Role::Button)
            .aria_label(if repo.history_loaded {
                format!("Commits ({})", repo.history.len())
            } else {
                "Commits".to_owned()
            })
            .aria_expanded(!collapsed)
            .flex_none()
            .w_full()
            .h(px(32.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .border_t_1()
            .border_color(rgb(palette().line))
            .cursor_pointer()
            .hover(|s| s.bg(rgb(palette().raised)))
            .on_click(cx.listener(|v, _, _, cx| {
                if !v.collapsed.remove(&Section::History) {
                    v.collapsed.insert(Section::History);
                } else if v.repo.as_ref().is_some_and(|r| !r.history_loaded) {
                    // The list is read only while the pane is open.
                    v.refresh(cx);
                }
                cx.notify();
            }))
            .child(
                Icon::new(if collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size(px(13.))
                .text_color(rgb(palette().muted)),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(rgb(palette().muted))
                    .child(Section::History.title()),
            )
            .when(repo.history_loaded, |d| {
                d.child(
                    div()
                        .px(px(6.))
                        .rounded_full()
                        .bg(rgb(palette().selected))
                        .text_size(px(11.))
                        .text_color(rgb(palette().muted))
                        .child(match repo.history.len() {
                            n if n >= repository::HISTORY_LIMIT => format!("{n}+"),
                            n => n.to_string(),
                        }),
                )
            })
            .child(div().flex_1())
            .when(local > 0, |d| {
                let label = match local {
                    1 => "1 commit ainda não enviado".to_owned(),
                    n => format!("{n} commits ainda não enviados"),
                };
                let unpushed = palette().commit_unpushed;
                d.child(
                    pill(Some("icons/arrow-up.svg"), unpushed, wash(unpushed, 0.14))
                        .id("git-unpushed")
                        .font_weight(FontWeight::MEDIUM)
                        .aria_label(label.clone())
                        .tooltip(move |w, cx| Tooltip::new(label.clone()).build(w, cx))
                        .child(local.to_string()),
                )
            });
        let pane = div().flex().flex_col().min_h_0().child(header);
        if collapsed {
            return Some(pane.flex_none());
        }
        let count = self.history_rows().len();
        Some(
            pane.flex_1().child(
                div()
                    .relative()
                    .flex()
                    .w_full()
                    .min_h_0()
                    .flex_1()
                    .child(
                        uniform_list(
                            "git-history-list",
                            count,
                            cx.processor(|v, range, window, cx| v.history_list_rows(range, window.scale_factor(), cx)),
                        )
                        .track_scroll(&self.history_scroll)
                        .size_full(),
                    )
                    .vertical_scrollbar(&self.history_scroll),
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::{ChangeRows, Row};
    use super::{HistoryRow, HistoryRows, Section};

    #[test]
    fn scrolling_past_a_large_commit_keeps_the_next_commit_selectable() {
        let rows = HistoryRows { commits: 3, open: Some((1, 20_000, None)) };
        assert_eq!(rows.len(), 20_003);
        assert!(matches!(rows.get(1), Some(HistoryRow::Commit(1))));
        assert!(matches!(rows.get(2), Some(HistoryRow::File(1, 0))));
        assert!(matches!(rows.get(20_001), Some(HistoryRow::File(1, 19_999))));
        assert!(matches!(rows.get(20_002), Some(HistoryRow::Commit(2))));
        assert!(rows.get(20_003).is_none());
    }

    #[test]
    fn collapsed_and_empty_sections_do_not_offset_working_changes() {
        let rows = ChangeRows([
            (Section::Staged, 0..8_000, false),
            (Section::Changes, 8_000..18_000, true),
            (Section::Branch, 0..0, true),
        ]);
        assert_eq!(rows.len(), 10_002);
        assert!(matches!(rows.get(0), Some(Row::Header(Section::Staged, 8_000))));
        assert!(matches!(rows.get(1), Some(Row::Header(Section::Changes, 10_000))));
        assert!(matches!(rows.get(10_001), Some(Row::Change(Section::Changes, 17_999))));
        assert!(rows.get(10_002).is_none());
    }
}
