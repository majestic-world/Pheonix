use std::{ops::Range, rc::Rc};

use crate::theme::palette;
use gpui::{prelude::*, *};
use gpui_kit::component::scroll::Scrollbar;

pub(super) struct RequestText {
    pub summary: SharedString,
    source: Rc<String>,
    details: Option<(Rc<Vec<Range<usize>>>, ListState)>,
}

impl RequestText {
    pub fn new(source: String) -> Self {
        let (heading, rest) = source.split_once('\n').unwrap_or((&source, ""));
        let heading = heading.trim_end_matches('\r');
        // Short headings wrap and scroll; the full text of abbreviated headings stays in the details.
        let cutoff = heading.char_indices().nth(96).map(|(offset, _)| offset);
        let summary = if let Some(end) = cutoff {
            SharedString::from(format!("{}…", &heading[..end]))
        } else {
            SharedString::from(heading)
        };
        let detail_start = if cutoff.is_some() {
            0
        } else {
            source.len() - rest.len()
        };
        let mut pages = Vec::new();
        let mut pos = detail_start;
        while pos < source.len() {
            // Bound shaping work even for a minified file with no line breaks.
            let limit = source.floor_char_boundary(pos.saturating_add(2048).min(source.len()));
            let chunk = &source[pos..limit];
            let cut = chunk
                .match_indices('\n')
                .take(12)
                .last()
                .map(|(i, _)| pos + i);
            if let Some(end) = cut {
                pages.push(pos..end);
                pos = end + 1;
            } else {
                pages.push(pos..limit);
                pos = limit;
            }
        }
        let details = (!pages.is_empty()).then(|| {
            let list = ListState::new(pages.len(), ListAlignment::Top, px(100.));
            (Rc::new(pages), list)
        });
        Self {
            summary,
            source: Rc::new(source),
            details,
        }
    }

    pub fn full(&self) -> &str {
        &self.source
    }

    pub fn details_view(&self) -> Option<Div> {
        let (pages, state) = self.details.as_ref()?;
        let pages = pages.clone();
        let source = self.source.clone();
        Some(
            div()
                .relative()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .child(
                    list(state.clone(), move |i, _, _| {
                        div()
                            .pr(px(12.))
                            .text_size(px(12.))
                            .line_height(px(17.))
                            .text_color(rgb(palette().muted))
                            .child(SharedString::from(&source[pages[i].clone()]))
                            .into_any_element()
                    })
                    .with_sizing_behavior(ListSizingBehavior::Infer)
                    .w_full()
                    .max_h(px(102.)),
                )
                .child(Scrollbar::vertical(state)),
        )
    }
}
