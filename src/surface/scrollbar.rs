use super::Pane;
use alacritty_terminal::grid::Scroll;
use gpui::{Bounds, Pixels, Point, Window, fill, point, px, rgb, size};

/// Width kept free at the right of the grid for the scrollback thumb.
pub(super) const GUTTER: f32 = 12.;
const THUMB_WIDTH: f32 = 6.;
const THUMB_MARGIN: f32 = 3.;
const MIN_THUMB: f32 = 24.;

/// Thumb top and height within a `track` tall gutter, `offset` lines back into `history`.
fn thumb(track: f32, rows: usize, history: usize, offset: usize) -> (f32, f32) {
    let height = (track * rows as f32 / (rows + history) as f32).max(MIN_THUMB).min(track);
    (((track - height) * (history - offset) as f32 / history as f32), height)
}

/// The scrollback offset that puts the thumb top at `top`, or `None` when the thumb fills the track.
fn offset_at(track: f32, height: f32, history: usize, top: f32) -> Option<usize> {
    let free = track - height;
    (free > 0.).then(|| history - ((top / free).clamp(0., 1.) * history as f32).round() as usize)
}

#[derive(Clone, Copy)]
struct Shown {
    track: Bounds<Pixels>,
    top: f32,
    height: f32,
    history: usize,
}

#[derive(Default)]
pub(crate) struct TerminalScrollbar {
    /// What the last frame painted; absent without scrollback.
    shown: Option<Shown>,
}

impl TerminalScrollbar {
    pub(super) fn hide(&mut self) {
        self.shown = None;
    }

    /// Paint the thumb in the gutter at the right of `bounds`, as Orca's terminal shows it.
    pub(super) fn paint(&mut self, bounds: Bounds<Pixels>, rows: usize, history: usize, offset: usize, color: u32, w: &mut Window) {
        if history == 0 {
            self.shown = None;
            return;
        }
        let track = Bounds::new(
            point(bounds.right() - px(GUTTER), bounds.origin.y),
            size(px(GUTTER), bounds.size.height),
        );
        let (top, height) = thumb(f32::from(track.size.height), rows, history, offset.min(history));
        self.shown = Some(Shown { track, top, height, history });
        let x = track.right() - px(THUMB_MARGIN + THUMB_WIDTH);
        let thumb = Bounds::new(point(x, track.origin.y + px(top)), size(px(THUMB_WIDTH), px(height)));
        w.paint_quad(fill(thumb, rgb(color)).corner_radii(px(THUMB_WIDTH / 2.)));
    }

    /// Return the pointer's distance below the thumb top, centering it on track presses.
    pub(super) fn grab(&self, p: Point<Pixels>) -> Option<f32> {
        let shown = self.shown.filter(|shown| shown.track.contains(&p))?;
        let y = f32::from(p.y - shown.track.origin.y);
        let on_thumb = (shown.top..shown.top + shown.height).contains(&y);
        Some(if on_thumb { y - shown.top } else { shown.height / 2. })
    }
}

/// Scroll the pane that captured this pointer, not whichever one now has focus.
pub(super) fn drag(pane: &Pane, p: Point<Pixels>, grab: f32) -> bool {
    let Some(shown) = pane.scrollbar.shown else { return false };
    let top = f32::from(p.y - shown.track.origin.y) - grab;
    let Some(target) = offset_at(f32::from(shown.track.size.height), shown.height, shown.history, top) else { return false };
    let mut t = pane.session.grid.lock().unwrap();
    let current = t.grid().display_offset();
    if target == current { return false; }
    t.scroll_display(Scroll::Delta(target as i32 - current as i32));
    true
}

#[cfg(test)]
mod tests {
    use super::{offset_at, thumb};

    #[test]
    fn thumb_spans_the_track_from_oldest_line_to_live_output_and_drags_back_to_the_same_offset() {
        let (track, rows, history) = (400., 20, 180);
        assert_eq!(thumb(track, rows, history, history), (0., 40.));
        assert_eq!(thumb(track, rows, history, 0), (360., 40.));
        for offset in [0, 1, 90, 179, 180] {
            let (top, height) = thumb(track, rows, history, offset);
            assert_eq!(offset_at(track, height, history, top), Some(offset));
        }
        assert_eq!(offset_at(track, 40., history, -50.), Some(history));
        assert_eq!(offset_at(track, 40., history, 900.), Some(0));
    }

    #[test]
    fn long_scrollback_keeps_a_grabbable_thumb_and_a_full_thumb_cannot_drag() {
        assert_eq!(thumb(400., 20, 100_000, 0).1, 24.);
        assert_eq!(offset_at(20., 20., 5, 0.), None);
    }
}
