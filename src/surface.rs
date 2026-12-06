use crate::{Phoenix, Size};
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point as CellPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{TermMode, cell::Flags};
use alacritty_terminal::vte::ansi::{Color, NamedColor};
use gpui::{prelude::*, *};

const ANSI: [u32; 16] = [
    0x15222c, 0xde797b, 0x83b69a, 0xe2c887, 0x8ab6df, 0xb59acb, 0x82c4c2, 0xd9e2e9, 0x62798a,
    0xff9699, 0xa0d6a7, 0xf1da98, 0xa3cdff, 0xd6b7ee, 0xa5e6e2, 0xffffff,
];
fn color(c: Color) -> u32 {
    let i = match c {
        Color::Spec(s) => return (u32::from(s.r) << 16) | (u32::from(s.g) << 8) | u32::from(s.b),
        Color::Named(n) => n as usize,
        Color::Indexed(i) => i as usize,
    };
    match i {
        0..16 => ANSI[i],
        16..232 => {
            let v = [0, 95, 135, 175, 215, 255];
            let n = i - 16;
            v[n / 36] << 16 | v[n / 6 % 6] << 8 | v[n % 6]
        }
        232..=255 => ((8 + (i - 232) * 10) as u32) * 0x10101,
        257 => crate::chrome::CONSOLE,
        _ => 0xe6e5eb,
    }
}
const HEIGHT: f32 = 20.;
impl Phoenix {
    fn select_at(&mut self, p: Point<Pixels>, start: bool, cx: &mut Context<Self>) {
        let Some(s) = &self.session else { return };
        let mut t = s.grid.lock().unwrap();
        let col =
            ((f32::from(p.x - self.origin.x) / self.advance).floor() as usize).min(t.columns() - 1);
        let row =
            ((f32::from(p.y - self.origin.y) / HEIGHT).floor() as usize).min(t.screen_lines() - 1);
        let point = CellPoint::new(
            Line(row as i32 - t.grid().display_offset() as i32),
            Column(col),
        );
        if start {
            t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
        } else if let Some(sel) = &mut t.selection {
            sel.update(point, Side::Right);
        }
        cx.notify();
    }
    pub fn surface(&self, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        let focus = self.focus.clone();
        div()
            .track_focus(&self.focus)
            .key_context("PhoenixTerminal")
            .on_key_down(cx.listener(Self::key))
            .on_action(cx.listener(|v, _: &crate::BackwardTab, _, cx| {
                if let Some(s) = &v.session {
                    s.send(b"\x1b[9;15;9;1;16;1_\x1b[9;15;9;0;16;1_".to_vec());
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|v, _: &crate::ForwardTab, _, cx| {
                if let Some(s) = &v.session {
                    s.send(vec![b'\t']);
                }
                cx.stop_propagation();
            }))
            .on_scroll(cx.listener(|v, e: &ScrollEvent, _, cx| {
                if let Some(s) = &v.session {
                    let y = f32::from(e.delta.pixel_delta(px(20.)).y);
                    s.grid
                        .lock()
                        .unwrap()
                        .scroll_display(crate::Scroll::Delta((y / 20.).round() as i32));
                    cx.notify();
                }
            }))
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, w, cx| {
                    w.focus(&v.focus, cx);
                    v.select_at(e.position, true, cx)
                }),
            )
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    v.select_at(e.position, false, cx)
                }
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        w.handle_input(&focus, ElementInputHandler::new(b, view.clone()), cx);
                        view.update(cx, |v, cx| {
                            let face = font("Consolas");
                            let fs = px(15.);
                            let cw = w.text_system().layout_width(
                                w.text_system().resolve_font(&face),
                                fs,
                                'M',
                            );
                            v.origin = b.origin;
                            v.advance = cw.into();
                            let cols = (b.size.width / cw).floor().max(2.) as usize;
                            let rows = (b.size.height / px(HEIGHT)).floor().max(2.) as usize;
                            let size = Size(cols, rows);
                            let Some(s) = &v.session else {
                                v.size = size;
                                return;
                            };
                            if (cols, rows) != (v.size.0, v.size.1) {
                                if let Err(e) = s.resize(size) {
                                    v.notice = e.to_string();
                                    return;
                                }
                                v.size = size;
                            }
                            let t = s.grid.lock().unwrap();
                            let content = t.renderable_content();
                            for it in content.display_iter {
                                let cell = it.cell;
                                let col = it.point.column.0;
                                let row = it.point.line.0 + content.display_offset as i32;
                                let origin =
                                    b.origin + point(cw * col as f32, px(HEIGHT) * row as f32);
                                let selected =
                                    content.selection.is_some_and(|r| r.contains(it.point));
                                let cursor = content.mode.contains(TermMode::SHOW_CURSOR)
                                    && it.point == content.cursor.point;
                                let (mut fg, mut bg) = (color(cell.fg), color(cell.bg));
                                if cell.flags.contains(Flags::INVERSE) {
                                    std::mem::swap(&mut fg, &mut bg);
                                }
                                if selected {
                                    bg = 0x4b4668;
                                }
                                if cursor {
                                    fg = 0x16151b;
                                    bg = 0xd0c8ea;
                                }
                                if bg != color(Color::Named(NamedColor::Background)) {
                                    w.paint_quad(fill(
                                        Bounds::new(origin, gpui::size(cw, px(HEIGHT))),
                                        rgb(bg),
                                    ));
                                }
                                if cell.c == ' '
                                    || cell
                                        .flags
                                        .intersects(Flags::WIDE_CHAR_SPACER | Flags::HIDDEN)
                                {
                                    continue;
                                }
                                let mut text = cell.c.to_string();
                                if let Some(extra) = cell.zerowidth() {
                                    text.extend(extra);
                                }
                                let mut font = face.clone();
                                if cell.flags.contains(Flags::BOLD) {
                                    font = font.bold();
                                }
                                if cell.flags.contains(Flags::ITALIC) {
                                    font = font.italic();
                                }
                                let run = TextRun {
                                    len: text.len(),
                                    font,
                                    color: rgb(fg).into(),
                                    background_color: None,
                                    underline: None,
                                    strikethrough: None,
                                };
                                let line =
                                    w.text_system().shape_line(text.into(), fs, &[run], None);
                                let _ =
                                    line.paint(origin, px(HEIGHT), TextAlign::Left, None, w, cx);
                            }
                        });
                    },
                )
                .size_full(),
            )
    }
}
