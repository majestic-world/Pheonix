use crate::{
    chat::context_summary,
    theme::palette,
};
use gpui::{prelude::*, *};
use gpui_kit::component::{progress::ProgressCircle, tooltip::Tooltip};

const UNREPORTED: &str = "Uso de contexto não informado pelo agente";

pub(super) struct ContextMeter {
    counts: (Option<u64>, Option<u64>),
    percent: Option<f32>,
    detail: SharedString,
}

impl Default for ContextMeter {
    fn default() -> Self {
        Self {
            counts: (None, None),
            percent: None,
            detail: UNREPORTED.into(),
        }
    }
}

impl ContextMeter {
    pub(super) fn update(&mut self, used: Option<u64>, total: Option<u64>) {
        let total = total.filter(|&n| n > 0);
        if self.counts == (used, total) {
            return;
        }
        self.counts = (used, total);
        self.percent = used
            .zip(total)
            .map(|(used, total)| (used.min(total) as f64 / total as f64 * 100.) as f32);
        let summary = context_summary(used, total);
        self.detail = match self.percent {
            Some(pct) => {
                let label = if pct > 0. && pct < 1. {
                    "<1%".to_string()
                } else if pct < 100. {
                    format!("{}%", pct.round().min(99.) as u32)
                } else {
                    "100%".to_string()
                };
                format!("Contexto usado: {label} · {summary}").into()
            }
            None => match (used, total) {
                (Some(_), None) => format!("{summary} · Limite não informado").into(),
                (None, Some(_)) => format!("{summary} · Uso não informado").into(),
                _ => UNREPORTED.into(),
            },
        };
    }

    pub(super) fn render(&self) -> Stateful<Div> {
        let tip = self.detail.clone();
        let diameter = px(20.);
        let base = div()
            .id("context-meter")
            .absolute()
            .top_0()
            .right(px(7.))
            .size(px(28.))
            .rounded_full()
            .flex()
            .items_center()
            .justify_center()
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx));
        if let Some(pct) = self.percent {
            let color = if pct >= 95. {
                palette().git_deleted
            } else if pct >= 80. {
                palette().git_modified
            } else {
                palette().accent
            };
            base.child(
                ProgressCircle::new("context-occupancy")
                    .size(diameter)
                    .value(pct)
                    .color(rgb(color))
                    .accessibility_label(self.detail.clone()),
            )
        } else {
            base.role(Role::Group)
                .aria_label(self.detail.clone())
                .child(
                    div()
                        .size(diameter)
                        .rounded_full()
                        .border_2()
                        .border_color(rgb(palette().selected)),
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ContextMeter, UNREPORTED};

    #[test]
    fn distinguishes_unreported_zero_partial_and_reduced_context() {
        let mut meter = ContextMeter::default();
        meter.update(None, Some(100));
        assert!(meter.percent.is_none());
        assert!(meter.detail.contains("100 tokens"));
        meter.update(Some(0), Some(100));
        assert_eq!(meter.detail.as_str(), "Contexto usado: 0% · 0 / 100 tokens");
        meter.update(Some(125), Some(100));
        assert_eq!(meter.percent, Some(100.));
        assert!(meter.detail.contains("125 / 100 tokens"));
        meter.update(Some(1), Some(500_000));
        assert_eq!(
            meter.detail.as_str(),
            "Contexto usado: <1% · 1 / 500.000 tokens"
        );
        meter.update(Some(85), Some(0));
        assert!(meter.percent.is_none());
        assert!(meter.detail.contains("85 tokens"));
        meter.update(None, None);
        assert_eq!(meter.detail.as_str(), UNREPORTED);
    }
}
