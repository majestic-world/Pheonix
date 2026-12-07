use crate::{Phoenix, Size, theme::{Palette, palette}};
use alacritty_terminal::grid::{Dimensions, Indexed};
use alacritty_terminal::index::{Column, Line, Point as CellPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{TermMode, cell::Cell, cell::Flags, color::Colors};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use alacritty_terminal::Term;
use gpui::{prelude::*, *};
use std::ops::Range;
use std::path::{Path, PathBuf};

fn packed(s: Rgb) -> u32 {
    u32::from_be_bytes([0, s.r, s.g, s.b])
}

fn color(c: Color, p: &Palette, overrides: &Colors) -> u32 {
    let i = match c {
        Color::Spec(s) => return packed(s),
        Color::Named(n) => n as usize,
        Color::Indexed(i) => i as usize,
    };
    if let Some(rgb) = overrides[i] {
        return packed(rgb);
    }
    match i {
        0..16 => p.ansi[i],
        16..232 => {
            let v = [0, 95, 135, 175, 215, 255];
            let n = i - 16;
            v[n / 36] << 16 | v[n / 6 % 6] << 8 | v[n % 6]
        }
        232..=255 => ((8 + (i - 232) * 10) as u32) * 0x10101,
        i if i == NamedColor::Background as usize => p.panel,
        i if i == NamedColor::Cursor as usize => p.cursor,
        i if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
            faint(p.ansi[i - NamedColor::DimBlack as usize], p.panel)
        }
        i if i == NamedColor::DimForeground as usize => faint(p.terminal_text, p.panel),
        _ => p.terminal_text,
    }
}

/// A shell asking for white text on its default paper still needs to be readable
/// on a light theme. On explicitly colored paper keep the program's ANSI pair.
fn cell_colors(fg: Color, bg: Color, p: &Palette, overrides: &Colors) -> (u32, u32) {
    let ink = if bg == Color::Named(NamedColor::Background) && overrides[NamedColor::Background].is_none() {
        match fg {
            Color::Named(NamedColor::White) | Color::Indexed(7)
                if p.light && overrides[7].is_none() => p.muted,
            Color::Named(NamedColor::BrightWhite) | Color::Indexed(15)
                if p.light && overrides[15].is_none() => p.terminal_text,
            Color::Named(NamedColor::Black) | Color::Indexed(0)
                if p.ansi[0] == p.frame && overrides[0].is_none() => p.faint,
            _ => color(fg, p, overrides),
        }
    } else {
        color(fg, p, overrides)
    };
    (ink, color(bg, p, overrides))
}
const HEIGHT: f32 = 20.;

/// Faint text (SGR 2) drawn halfway to its background, as Windows Terminal does. PowerShell
/// shows its inline suggestions this way.
fn faint(fg: u32, bg: u32) -> u32 {
    let mix = |shift: u32| ((fg >> shift & 0xff) + (bg >> shift & 0xff)) / 2 << shift;
    mix(16) | mix(8) | mix(0)
}
const FACE: &str = "Consolas";

/// Characters Consolas draws itself at one cell's advance, so a run of them shapes as one
/// line without drifting off the grid. Anything else is shaped on its own cell.
fn uniform(c: char) -> bool {
    matches!(c, '!'..='~' | '\u{a0}'..='\u{17f}' | '\u{2500}'..='\u{257f}')
}

/// Neighboring cells on one row with the same color and style, shaped as one line.
/// Blank cells inside the run become spaces; trailing ones are never shaped.
struct Batch {
    row: i32,
    start: usize,
    /// The column after the last cell the run has reached, blanks included.
    end: usize,
    /// Blank cells after the last character, written only if the run continues.
    gap: usize,
    fg: u32,
    style: Flags,
    text: String,
}

impl Batch {
    fn new(row: i32, col: usize, fg: u32, style: Flags, c: char) -> Self {
        Self { row, start: col, end: col + 1, gap: 0, fg, style, text: c.into() }
    }

    fn push(&mut self, c: char) {
        self.text.extend(std::iter::repeat_n(' ', self.gap));
        self.text.push(c);
        self.gap = 0;
        self.end += 1;
    }
}

/// Shape `text` in the terminal font and paint it from `origin`. `cell` pins each glyph to
/// its grid column when the text spans several cells.
#[allow(clippy::too_many_arguments)]
fn paint_text(
    text: String,
    origin: Point<Pixels>,
    fg: u32,
    style: Flags,
    size: Pixels,
    cell: Option<Pixels>,
    w: &mut Window,
    cx: &mut App,
) {
    let mut face = font(FACE);
    if style.contains(Flags::BOLD) {
        face = face.bold();
    }
    if style.contains(Flags::ITALIC) {
        face = face.italic();
    }
    let run = TextRun {
        len: text.len(),
        font: face,
        color: rgb(fg).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = w.text_system().shape_line(text.into(), size, &[run], cell);
    let _ = line.paint(origin, px(HEIGHT), TextAlign::Left, None, w, cx);
}

/// Emit the solid parts of a Unicode block element in eighths of a terminal cell.
/// Shaded blocks and ordinary text still use the font renderer.
fn block_rects(c: char, mut rect: impl FnMut(u8, u8, u8, u8)) -> bool {
    match c {
        '▀' => rect(0, 0, 8, 4),
        '▁'..='█' => rect(0, ('█' as u32 - c as u32) as u8, 8, 8),
        '▉'..='▏' => rect(0, 0, ('▏' as u32 + 1 - c as u32) as u8, 8),
        '▐' => rect(4, 0, 8, 8),
        '▔' => rect(0, 0, 8, 1),
        '▕' => rect(7, 0, 8, 8),
        '▖'..='▟' => {
            // Left/right masks for the top and bottom halves, in Unicode order.
            const HALVES: [(u8, u8); 10] = [
                (0, 1), (0, 2), (1, 0), (1, 3), (1, 2),
                (3, 1), (3, 2), (2, 0), (2, 1), (2, 3),
            ];
            let (top, bottom) = HALVES[c as usize - '▖' as usize];
            for (y, mask) in [(0, top), (4, bottom)] {
                if mask != 0 {
                    rect(if mask == 2 { 4 } else { 0 }, y, if mask == 1 { 4 } else { 8 }, y + 4);
                }
            }
        }
        _ => return false,
    }
    true
}

/// A file or folder path shown in the terminal, as a run of cells on one grid line.
#[derive(PartialEq)]
pub struct Link {
    line: i32,
    columns: Range<usize>,
    path: PathBuf,
}

/// Characters that end a path in terminal output, besides the spaces a path may contain.
fn delimiter(c: char) -> bool {
    c.is_whitespace() || "\"'`<>|()[]{},;".contains(c)
}

/// Drop what tools append to a path: punctuation and `:line:column`.
fn trim_location(text: &str) -> &str {
    let mut text = text.trim_end_matches(['.', ':', ',']);
    for _ in 0..2 {
        if let Some((head, tail)) = text.rsplit_once(':')
            && !tail.is_empty()
            && tail.bytes().all(|b| b.is_ascii_digit())
            && head.len() > 2
        {
            text = head;
        }
    }
    text
}

/// The longest existing path in `chars` that covers column `col`, resolved against `base`.
/// Paths may contain spaces, so candidates start and end at any word boundary.
fn find_link(chars: &[char], col: usize, base: &Path) -> Option<(Range<usize>, PathBuf)> {
    if chars.get(col).is_none_or(|&c| delimiter(c)) {
        return None;
    }
    let starts =
        (0..=col).filter(|&i| (i == 0 || delimiter(chars[i - 1])) && !delimiter(chars[i]));
    for start in starts {
        let ends = (col + 1..=chars.len())
            .rev()
            .filter(|&j| (j == chars.len() || delimiter(chars[j])) && !delimiter(chars[j - 1]));
        for end in ends {
            let text: String = chars[start..end].iter().collect();
            let trimmed = trim_location(&text);
            if trimmed.is_empty() {
                continue;
            }
            let path = base.join(trimmed);
            if path.exists() {
                return Some((start..start + trimmed.chars().count(), path));
            }
        }
    }
    None
}

impl Phoenix {
    fn cell_at(&self, p: Point<Pixels>, t: &Term<crate::session::Replies>) -> CellPoint {
        let col = ((f32::from(p.x - self.origin.x) / self.advance).floor().max(0.) as usize)
            .min(t.columns() - 1);
        let row = ((f32::from(p.y - self.origin.y) / HEIGHT).floor().max(0.) as usize)
            .min(t.screen_lines() - 1);
        CellPoint::new(
            Line(row as i32 - t.grid().display_offset() as i32),
            Column(col),
        )
    }

    fn link_at(&self, p: Point<Pixels>) -> Option<Link> {
        let s = self.session()?;
        let t = s.grid.lock().unwrap();
        let point = self.cell_at(p, &t);
        let row = &t.grid()[point.line];
        let chars: Vec<char> = (0..t.columns()).map(|c| row[Column(c)].c).collect();
        drop(t);
        let (columns, path) = find_link(&chars, point.column.0, &self.directory)?;
        Some(Link {
            line: point.line.0,
            columns,
            path,
        })
    }

    fn hover_link(&mut self, p: Point<Pixels>, held: bool, cx: &mut Context<Self>) {
        // Finding a link tests candidate paths on disk, and only another cell (or tab) can
        // change the answer, so moves within one cell skip the search.
        let cell = held
            .then(|| {
                let s = self.session()?;
                Some((self.active, self.cell_at(p, &s.grid.lock().unwrap())))
            })
            .flatten();
        if cell == self.link_cell {
            return;
        }
        self.link_cell = cell;
        let link = cell.and_then(|_| self.link_at(p));
        if link != self.link {
            self.link = link;
            cx.notify();
        }
    }

    fn select_at(&mut self, p: Point<Pixels>, start: bool, cx: &mut Context<Self>) {
        let Some(s) = self.session() else { return };
        let mut t = s.grid.lock().unwrap();
        let point = self.cell_at(p, &t);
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
                if let Some(s) = v.session() {
                    s.send(b"\x1b[9;15;9;1;16;1_\x1b[9;15;9;0;16;1_".to_vec());
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|v, _: &crate::ForwardTab, _, cx| {
                if let Some(s) = v.session() {
                    s.send(vec![b'\t']);
                }
                cx.stop_propagation();
            }))
            .on_scroll(cx.listener(|v, e: &ScrollEvent, _, cx| {
                if let Some(s) = v.session() {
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
            .when(self.link.is_some(), |d| d.cursor(CursorStyle::PointingHand))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, w, cx| {
                    w.focus(&v.focus, cx);
                    // Ctrl+click opens a path in File Explorer, as Windows Terminal opens links.
                    if e.modifiers.control
                        && let Some(link) = v.link_at(e.position)
                    {
                        let folder = link.path.is_dir();
                        if let Err(error) = crate::files::reveal(&link.path, !folder) {
                            v.notice =
                                format!("Não foi possível abrir {}: {error}", link.path.display());
                        }
                        cx.notify();
                        return;
                    }
                    v.select_at(e.position, true, cx)
                }),
            )
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                if e.pressed_button == Some(MouseButton::Left) {
                    v.select_at(e.position, false, cx)
                } else {
                    v.hover_link(e.position, e.modifiers.control, cx);
                }
            }))
            .on_modifiers_changed(cx.listener(|v, e: &ModifiersChangedEvent, w, cx| {
                v.hover_link(w.mouse_position(), e.modifiers.control, cx);
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        w.handle_input(&focus, ElementInputHandler::new(b, view.clone()), cx);
                        view.update(cx, |v, cx| {
                            let fs = px(15.);
                            let cw = w.text_system().layout_width(
                                w.text_system().resolve_font(&font(FACE)),
                                fs,
                                'M',
                            );
                            v.origin = b.origin;
                            v.advance = cw.into();
                            let cols = (b.size.width / cw).floor().max(2.) as usize;
                            let rows = (b.size.height / px(HEIGHT)).floor().max(2.) as usize;
                            let size = Size(cols, rows);
                            if (cols, rows) != (v.size.0, v.size.1) {
                                if let Some(s) = v.session()
                                    && let Err(e) = s.resize(size)
                                {
                                    v.notice = e.to_string();
                                    return;
                                }
                                v.size = size;
                            }
                            let Some(s) = v.session() else { return };
                            let t = s.grid.lock().unwrap();
                            let scale = w.scale_factor();
                            let snap = |p: Pixels| px((f32::from(p) * scale).round() / scale);
                            // Adjacent rectangles must share a physical pixel edge, even at
                            // fractional DPI. `x` counts cells and `y` eighths of the row.
                            let corner = |x: f32, row: i32, y: u8| {
                                point(
                                    snap(b.origin.x + cw * x),
                                    snap(b.origin.y + px(HEIGHT) * (row as f32 + f32::from(y) / 8.)),
                                )
                            };
                            let at = |col: usize, row: i32| {
                                b.origin + point(cw * col as f32, px(HEIGHT) * row as f32)
                            };
                            let content = t.renderable_content();
                            let p = palette();
                            let resolve = |c| color(c, &p, content.colors);
                            let offset = content.display_offset as i32;
                            let selection = content.selection;
                            let cursor = content
                                .mode
                                .contains(TermMode::SHOW_CURSOR)
                                .then_some(content.cursor.point);
                            let colors = |it: &Indexed<&Cell>| {
                                let (fg, bg) = if it.cell.flags.contains(Flags::INVERSE) {
                                    (it.cell.bg, it.cell.fg)
                                } else {
                                    (it.cell.fg, it.cell.bg)
                                };
                                let (mut fg, mut bg) = cell_colors(fg, bg, &p, content.colors);
                                if it.cell.flags.contains(Flags::DIM) {
                                    fg = faint(fg, bg);
                                }
                                if selection.is_some_and(|r| r.contains(it.point)) {
                                    bg = p.selection;
                                }
                                if cursor == Some(it.point) {
                                    fg = p.cursor_text;
                                    bg = resolve(Color::Named(NamedColor::Cursor));
                                }
                                (fg, bg)
                            };
                            // Backgrounds first, one rectangle per band of equal neighbors, so
                            // block glyphs and text always land on top of them.
                            let default_bg = p.panel;
                            let mut band: Option<(i32, usize, usize, u32)> = None;
                            let mut paint_band = |(row, start, end, bg): (i32, usize, usize, u32)| {
                                w.paint_quad(fill(
                                    Bounds::from_corners(
                                        corner(start as f32, row, 0),
                                        corner(end as f32, row, 8),
                                    ),
                                    rgb(bg),
                                ))
                            };
                            for it in content.display_iter {
                                let row = it.point.line.0 + offset;
                                let col = it.point.column.0;
                                let (_, bg) = colors(&it);
                                if let Some((r, _, end, c)) = &mut band
                                    && (*r, *end, *c) == (row, col, bg)
                                {
                                    *end += 1;
                                    continue;
                                }
                                if let Some(done) = band.take() {
                                    paint_band(done);
                                }
                                if bg != default_bg {
                                    band = Some((row, col, col + 1, bg));
                                }
                            }
                            if let Some(done) = band {
                                paint_band(done);
                            }
                            let mut batch: Option<Batch> = None;
                            let flush = |batch: Batch, w: &mut Window, cx: &mut App| {
                                paint_text(
                                    batch.text,
                                    at(batch.start, batch.row),
                                    batch.fg,
                                    batch.style,
                                    fs,
                                    Some(cw),
                                    w,
                                    cx,
                                )
                            };
                            for it in t.renderable_content().display_iter {
                                let cell = it.cell;
                                let col = it.point.column.0;
                                let row = it.point.line.0 + offset;
                                let (fg, _) = colors(&it);
                                if let Some(link) = &v.link
                                    && link.line == it.point.line.0
                                    && link.columns.contains(&col)
                                {
                                    w.paint_quad(fill(
                                        Bounds::new(
                                            at(col, row) + point(px(0.), px(HEIGHT - 3.)),
                                            gpui::size(cw, px(1.)),
                                        ),
                                        rgb(fg),
                                    ));
                                }
                                if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                                    continue;
                                }
                                let blank = cell.c == ' ' || cell.flags.contains(Flags::HIDDEN);
                                let solid = !blank
                                    && cell.zerowidth().is_none()
                                    && block_rects(cell.c, |x, y, right, bottom| {
                                        let left = col as f32 + f32::from(x) / 8.;
                                        let right = col as f32 + f32::from(right) / 8.;
                                        w.paint_quad(fill(
                                            Bounds::from_corners(
                                                corner(left, row, y),
                                                corner(right, row, bottom),
                                            ),
                                            rgb(fg),
                                        ));
                                    });
                                if blank || solid {
                                    // Nothing to shape here, but a run may continue past it.
                                    if let Some(run) = &mut batch
                                        && (run.row, run.end) == (row, col)
                                    {
                                        run.end += 1;
                                        run.gap += 1;
                                    }
                                    continue;
                                }
                                let style = cell.flags & (Flags::BOLD | Flags::ITALIC);
                                if cell.zerowidth().is_none()
                                    && !cell.flags.contains(Flags::WIDE_CHAR)
                                    && uniform(cell.c)
                                {
                                    if let Some(run) = &mut batch
                                        && (run.row, run.end, run.fg, run.style) == (row, col, fg, style)
                                    {
                                        run.push(cell.c);
                                    } else if let Some(done) =
                                        batch.replace(Batch::new(row, col, fg, style, cell.c))
                                    {
                                        flush(done, w, cx);
                                    }
                                    continue;
                                }
                                if let Some(done) = batch.take() {
                                    flush(done, w, cx);
                                }
                                // Wide, combined and fallback-font glyphs keep a cell of their own.
                                let mut text = cell.c.to_string();
                                if let Some(extra) = cell.zerowidth() {
                                    text.extend(extra);
                                }
                                paint_text(text, at(col, row), fg, style, fs, None, w, cx);
                            }
                            if let Some(done) = batch {
                                flush(done, w, cx);
                            }
                        });
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Color, Colors, NamedColor, Rgb, cell_colors, color, find_link};
    use crate::theme::AppearanceTheme;

    #[test]
    fn ansi_and_defaults_follow_the_theme_but_explicit_program_colors_survive() {
        let light = AppearanceTheme::PhoenixLight.colors();
        let dark = AppearanceTheme::PhoenixDark.colors();
        let mut overrides = Colors::default();
        for p in [light, dark] {
            assert_eq!(color(Color::Named(NamedColor::Foreground), p, &overrides), p.terminal_text);
            assert_eq!(color(Color::Named(NamedColor::Background), p, &overrides), p.panel);
            assert_eq!(color(Color::Named(NamedColor::Red), p, &overrides), p.ansi[1]);
            assert_eq!(color(Color::Indexed(1), p, &overrides), p.ansi[1]);
            assert_eq!(color(Color::Indexed(196), p, &overrides), 0xff0000);
            assert_eq!(color(Color::Indexed(240), p, &overrides), 0x585858);
            assert_eq!(color(Color::Spec(Rgb { r: 12, g: 34, b: 56 }), p, &overrides), 0x0c2238);
        }
        assert_ne!(light.ansi[1], dark.ansi[1]);
        let white = Color::Named(NamedColor::BrightWhite);
        let paper = Color::Named(NamedColor::Background);
        assert_eq!(cell_colors(white, paper, light, &overrides).0, light.terminal_text);
        assert_eq!(cell_colors(white, Color::Indexed(0), light, &overrides).0, light.ansi[15]);
        overrides[1] = Some(Rgb { r: 1, g: 2, b: 3 });
        assert_eq!(color(Color::Indexed(1), light, &overrides), 0x010203);
    }

    #[test]
    fn links_follow_paths_with_spaces_and_drop_prompt_and_locations() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Test Ide");
        std::fs::create_dir_all(folder.join("src")).unwrap();
        std::fs::write(folder.join("src").join("main.rs"), "").unwrap();
        let line = |text: String| text.chars().collect::<Vec<char>>();

        // A PowerShell prompt: the folder ends before `>` even though it holds a space.
        let prompt = line(format!("PS {}> ", folder.display()));
        let col = prompt.len() - 4;
        let (columns, path) = find_link(&prompt, col, root.path()).unwrap();
        assert_eq!(path, folder);
        assert_eq!(columns, 3..3 + folder.display().to_string().chars().count());
        assert!(find_link(&prompt, 0, root.path()).is_none());

        // Compiler output: a relative file with `:line:column`.
        let error = line("error at Test Ide\\src\\main.rs:12:5: boom".into());
        let (columns, path) = find_link(&error, 20, root.path()).unwrap();
        assert_eq!(path, root.path().join("Test Ide\\src\\main.rs"));
        assert_eq!(columns, 9..29);
    }
}
