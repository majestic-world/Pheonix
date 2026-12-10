use super::{HEIGHT, Phoenix, viewport_cell};
use crate::panes::Pane;
use alacritty_terminal::{grid::{Dimensions, Scroll}, term::TermMode};
use gpui::{Context, Modifiers, ScrollDelta, ScrollEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Local,
    Sgr,
    Legacy { utf8: bool },
    Arrows { application: bool },
    Transcript,
}

impl Route {
    fn for_mode(mode: TermMode, shift: bool, omp: bool) -> Self {
        if !shift && mode.intersects(TermMode::MOUSE_MODE) {
            if mode.contains(TermMode::SGR_MOUSE) { Self::Sgr }
            else { Self::Legacy { utf8: mode.contains(TermMode::UTF8_MOUSE) } }
        } else if !shift && mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
            // Plain arrows in OMP recall prompt history. Its fullscreen transcript uses Ctrl+arrows.
            if omp { Self::Transcript } else { Self::Arrows { application: mode.contains(TermMode::APP_CURSOR) } }
        } else {
            Self::Local
        }
    }

    /// One-based coordinates within the viewport, never absolute scrollback coordinates.
    fn bytes(self, lines: i32, x: usize, y: usize, mods: Modifiers) -> Vec<u8> {
        let up = lines > 0;
        let button = 64 + u8::from(!up) + 8 * u8::from(mods.alt) + 16 * u8::from(mods.control);
        let count = (lines.unsigned_abs() as usize).min(128);
        match self {
            Self::Local => Vec::new(),
            Self::Sgr => {
                let mut data = format!("\x1b[<{button};{x};{y}M").into_bytes();
                let len = data.len();
                data.reserve(len * count.saturating_sub(1));
                for _ in 1..count { data.extend_from_within(..len); }
                data
            }
            Self::Legacy { utf8 } => {
                // X10 holds one byte per coordinate; DECSET 1005 extends it to two UTF-8 bytes.
                let limit = if utf8 { 2015 } else { 223 };
                if x > limit || y > limit { return Vec::new(); }
                let mut data = [0x1b, b'[', b'M', 32 + button, 0, 0, 0, 0];
                let mut len = 4;
                for coord in [x + 32, y + 32] {
                    if utf8 && coord >= 128 {
                        data[len] = 0xc0 | (coord >> 6) as u8;
                        data[len + 1] = 0x80 | (coord as u8 & 0x3f);
                        len += 2;
                    } else {
                        data[len] = coord as u8;
                        len += 1;
                    }
                }
                data[..len].repeat(count)
            }
            Self::Arrows { application } => [0x1b, if application { b'O' } else { b'[' }, if up { b'A' } else { b'B' }].repeat(count),
            Self::Transcript => (if up { b"\x1b[1;5A" } else { b"\x1b[1;5B" }).repeat(count),
        }
    }
}

#[derive(Default)]
pub(crate) struct WheelAccumulator {
    owner: Option<(u64, Route)>,
    partial: f32,
}

impl WheelAccumulator {
    fn lines(&mut self, pane: u64, route: Route, event: &ScrollEvent, page: usize) -> i32 {
        let delta = match event.delta {
            ScrollDelta::Lines(p) => if event.modifiers.shift && p.y == 0. { p.x } else { p.y },
            ScrollDelta::Pixels(p) => {
                let y = f32::from(p.y);
                (if event.modifiers.shift && y == 0. { f32::from(p.x) } else { y }) / HEIGHT
            }
        };
        if self.owner != Some((pane, route)) {
            self.owner = Some((pane, route));
            self.partial = 0.;
        }
        // Windows' "one screen at a time" wheel setting can arrive as u32::MAX lines.
        let page = page as f32;
        let sum = (delta + self.partial).clamp(-page, page);
        self.partial = sum.fract();
        sum as i32
    }
}

impl Phoenix {
    /// The wheel scrolls the pane under the pointer, focused or not.
    pub(super) fn scroll_terminal(&mut self, id: u64, event: &ScrollEvent, cx: &mut Context<Self>) {
        let Some(pane) = self.tabs.iter().find(|tab| tab.id == self.active)
            .and_then(|tab| tab.as_terminal()).and_then(|terminal| terminal.pane(id)) else { return };
        let Pane { session, grid, tool, .. } = pane;
        // Trackpad fragments below one row still belong to this pane, not the outer viewport.
        cx.stop_propagation();
        let mut term = session.grid.lock().unwrap();
        let route = Route::for_mode(*term.mode(), event.modifiers.shift, *tool == "Oh My Pi");
        let lines = self.wheel.lines(id, route, event, term.screen_lines());
        if lines == 0 { return; }
        if route == Route::Local {
            let offset = term.grid().display_offset();
            term.scroll_display(Scroll::Delta(lines));
            if term.grid().display_offset() != offset { cx.notify(); }
        } else {
            // A wheel tick over the header or margins reports the nearest actual grid cell.
            let cell = viewport_cell(event.position, grid.origin, self.advance, term.columns(), term.screen_lines());
            drop(term); // send follows the live cursor and takes the grid lock itself.
            session.send(route.bytes(lines, cell.column.0 + 1, cell.line + 1, event.modifiers));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px};

    #[test]
    fn negotiated_wheel_reports_use_terminal_relative_cells_in_both_directions() {
        let cell = viewport_cell(point(px(69.), px(93.)), point(px(50.), px(30.)), 8., 80, 24);
        let mouse = TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE;
        for screen in [TermMode::empty(), TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL] {
            let route = Route::for_mode(screen | mouse, false, true);
            let mods = Modifiers { alt: true, control: true, ..Default::default() };
            assert_eq!(route.bytes(2, cell.column.0 + 1, cell.line + 1, mods), b"\x1b[<88;3;4M\x1b[<88;3;4M");
            assert_eq!(route.bytes(-1, 1, 1, Default::default()), b"\x1b[<65;1;1M");
            assert_eq!(Route::for_mode(screen | mouse, true, true), Route::Local);
        }
    }

    #[test]
    fn wheel_reports_clamp_header_and_margin_to_the_nearest_grid_cell() {
        let origin = point(px(50.), px(40.));
        let route = Route::Sgr;
        let wheel = |position| {
            let cell = viewport_cell(position, origin, 8., 8, 3);
            route.bytes(1, cell.column.0 + 1, cell.line + 1, Default::default())
        };
        assert_eq!(wheel(point(px(69.), px(10.))), b"\x1b[<64;3;1M");
        assert_eq!(wheel(point(px(49.), px(65.))), b"\x1b[<64;1;2M");
        assert_eq!(wheel(point(px(124.), px(102.))), b"\x1b[<64;8;3M");
    }

    #[test]
    fn legacy_coordinates_use_the_negotiated_encoding_without_wrapping() {
        let mouse = TermMode::MOUSE_REPORT_CLICK;
        let route = Route::for_mode(mouse, false, false);
        assert_eq!(route.bytes(1, 96, 223, Default::default()), b"\x1b[M`\x80\xff");
        assert!(route.bytes(1, 224, 1, Default::default()).is_empty());
        let utf8 = Route::for_mode(mouse | TermMode::UTF8_MOUSE, false, false);
        assert_eq!(utf8.bytes(-1, 96, 2015, Default::default()), b"\x1b[Ma\xc2\x80\xdf\xbf");
        assert!(utf8.bytes(-1, 1, 2016, Default::default()).is_empty());
    }

    #[test]
    fn alternate_scroll_requires_both_modes_and_never_recalls_omp_prompt_history() {
        let alt = TermMode::ALT_SCREEN;
        let scroll = TermMode::ALTERNATE_SCROLL;
        for mode in [TermMode::empty(), alt, scroll, TermMode::SGR_MOUSE] {
            assert_eq!(Route::for_mode(mode, false, false), Route::Local);
        }
        let normal = Route::for_mode(alt | scroll, false, false);
        assert_eq!(normal.bytes(-2, 1, 1, Default::default()), b"\x1b[B\x1b[B");
        let app = Route::for_mode(alt | scroll | TermMode::APP_CURSOR, false, false);
        assert_eq!(app.bytes(1, 1, 1, Default::default()), b"\x1bOA");
        let omp = Route::for_mode(alt | scroll, false, true);
        assert_eq!(omp.bytes(1, 1, 1, Default::default()), b"\x1b[1;5A");
        assert_eq!(omp.bytes(-1, 1, 1, Default::default()), b"\x1b[1;5B");
        assert_eq!(normal.bytes(i32::MIN, 1, 1, Default::default()).len(), 3 * 128);
    }

    #[test]
    fn precision_deltas_accumulate_per_target_and_shift_wheel_uses_windows_horizontal_delta() {
        let mut wheel = WheelAccumulator::default();
        let mut event = ScrollEvent { delta: ScrollDelta::Pixels(point(px(0.), px(8.))), ..Default::default() };
        let mut step = |id, route, e: &ScrollEvent| wheel.lines(id, route, e, 24);
        assert_eq!(step(1, Route::Local, &event), 0);
        assert_eq!(step(1, Route::Local, &event), 0);
        assert_eq!(step(2, Route::Local, &event), 0);
        assert_eq!(step(2, Route::Sgr, &event), 0);
        assert_eq!(step(2, Route::Sgr, &event), 0);
        assert_eq!(step(2, Route::Sgr, &event), 1);
        event.modifiers.shift = true;
        event.delta = ScrollDelta::Lines(point(-3., 0.));
        assert_eq!(step(2, Route::Local, &event), -3);
        event.delta = ScrollDelta::Lines(point(0., u32::MAX as f32));
        assert_eq!(step(2, Route::Local, &event), 24);
    }
}
