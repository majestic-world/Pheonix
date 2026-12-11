mod scrollbar;
mod wheel;

pub(super) use scrollbar::TerminalScrollbar;
pub(super) use wheel::WheelAccumulator;
use crate::{
    Phoenix, Size, input::PaneInput,
    chat::process::Job,
    panes::{DIVIDER, PANE_BORDER, PANE_HEADER, PANE_PADDING, DividerDrag, DividerGhost, Layout, Pane, Terminal, divider_ratio, split_minimum},
    tabs::Tab,
    theme::{Palette, palette},
};
use alacritty_terminal::grid::{Dimensions, Indexed};
use alacritty_terminal::index::{Column, Line, Point as CellPoint, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::{TermMode, cell::Cell, cell::Flags, color::Colors};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use alacritty_terminal::Term;
use gpui::{prelude::*, *};
use gpui_kit::component::{scroll::{Scrollbar, ScrollbarAxis, ScrollbarMode}, tooltip::Tooltip};
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of_val;
use std::ops::Range;
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::{AsRawHandle, FromRawHandle}};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Arc, OnceLock, Weak};
use windows::{
    Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem::{FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile}},
    Win32::{
        Foundation::{HANDLE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, RtlNtStatusToDosError, UNICODE_STRING},
        Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE, GetDriveTypeW, SYNCHRONIZE},
        System::{IO::IO_STATUS_BLOCK, WindowsProgramming::{DRIVE_CDROM, DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE}},
    },
    core::{PCWSTR, PWSTR},
};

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

const LAYOUT_SCROLLBAR: Pixels = Scrollbar::width();
const FONT_SIZE: f32 = 15.;
pub(super) const ROW_HEIGHT: f32 = HEIGHT;
pub(super) const GRID_GUTTER: f32 = scrollbar::GUTTER;

const PANE_TOOL_SIZE: f32 = 20.;
const PANE_LOGO_SIZE: f32 = 13.;
const PANE_HEADER_GAP: f32 = 6.;
const PANE_HEADER_LEFT: f32 = 8.;
const PANE_HEADER_RIGHT: f32 = 3.;
const PANE_TITLE_SIZE: f32 = 12.;

fn pane_header_minimum(id: u64, id_advance: Pixels) -> Pixels {
    // Frame, padding, three tools, logo and the gaps in both header groups.
    let chrome = 2. * PANE_BORDER + PANE_HEADER_LEFT + PANE_HEADER_RIGHT
        + 3. * PANE_TOOL_SIZE + PANE_LOGO_SIZE + 5. * PANE_HEADER_GAP;
    let id_chars = id.checked_ilog10().unwrap_or_default() + 2; // Digits and '#'.
    px(chrome) + id_advance * id_chars as f32
}

fn grid_minimum(advance: f32) -> gpui::Size<Pixels> {
    size(px((2. * advance + GRID_GUTTER).ceil()), px(2. * HEIGHT))
}

pub(super) fn pane_minimum(advance: f32) -> gpui::Size<Pixels> {
    let grid = grid_minimum(advance);
    let frame = px(2. * (PANE_PADDING + PANE_BORDER));
    // Keep room for the toolbar even before the pane or its ID exists.
    size((grid.width + frame).max(px(145.)), grid.height + frame + px(PANE_HEADER))
}

pub(super) fn grid_size(bounds: gpui::Size<Pixels>, advance: f32) -> Size {
    Size(
        (f32::from(bounds.width - px(GRID_GUTTER)) / advance).floor() as usize,
        (f32::from(bounds.height) / HEIGHT).floor() as usize,
    )
}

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

fn run(len: usize, fg: u32, style: Flags) -> TextRun {
    let mut face = font(FACE);
    if style.contains(Flags::BOLD) {
        face = face.bold();
    }
    if style.contains(Flags::ITALIC) {
        face = face.italic();
    }
    TextRun {
        len,
        font: face,
        color: rgb(fg).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

/// Shape a run of `uniform` text in the terminal font and paint it from `origin`, each glyph
/// pinned to its grid column.
#[allow(clippy::too_many_arguments)]
fn paint_text(
    text: String,
    origin: Point<Pixels>,
    fg: u32,
    style: Flags,
    size: Pixels,
    cell: Pixels,
    w: &mut Window,
    cx: &mut App,
) {
    let runs = [run(text.len(), fg, style)];
    let line = w.text_system().shape_line(text.into(), size, &runs, Some(cell));
    let _ = line.paint(origin, px(HEIGHT), TextAlign::Left, None, w, cx);
}

/// Paint one cell's glyph, shrunk into its `span` when a fallback font draws it wider (Segoe UI
/// Emoji overflows two Consolas cells), so it never covers the next character.
#[allow(clippy::too_many_arguments)]
fn paint_glyph(
    text: String,
    origin: Point<Pixels>,
    fg: u32,
    style: Flags,
    size: Pixels,
    span: Pixels,
    w: &mut Window,
    cx: &mut App,
) {
    let text = SharedString::from(text);
    let runs = [run(text.len(), fg, style)];
    let mut line = w.text_system().shape_line(text.clone(), size, &runs, None);
    if line.width > span {
        line = w.text_system().shape_line(text, size * (span / line.width), &runs, None);
    }
    let _ = line.paint(origin, px(HEIGHT), TextAlign::Left, None, w, cx);
}

/// Weights (0 none, 1 light, 2 heavy) of the left, up, right and down arms of a box-drawing line.
fn box_arms(c: char) -> Option<[u8; 4]> {
    Some(match c {
        '─' => [1, 0, 1, 0],
        '━' => [2, 0, 2, 0],
        '│' => [0, 1, 0, 1],
        '┃' => [0, 2, 0, 2],
        '┌' | '╭' => [0, 0, 1, 1],
        '┏' => [0, 0, 2, 2],
        '┐' | '╮' => [1, 0, 0, 1],
        '┓' => [2, 0, 0, 2],
        '└' | '╰' => [0, 1, 1, 0],
        '┗' => [0, 2, 2, 0],
        '┘' | '╯' => [1, 1, 0, 0],
        '┛' => [2, 2, 0, 0],
        '├' => [0, 1, 1, 1],
        '┣' => [0, 2, 2, 2],
        '┤' => [1, 1, 0, 1],
        '┫' => [2, 2, 0, 2],
        '┬' => [1, 0, 1, 1],
        '┳' => [2, 0, 2, 2],
        '┴' => [1, 1, 1, 0],
        '┻' => [2, 2, 2, 0],
        '┼' => [1, 1, 1, 1],
        '╋' => [2, 2, 2, 2],
        '╴' => [1, 0, 0, 0],
        '╵' => [0, 1, 0, 0],
        '╶' => [0, 0, 1, 0],
        '╷' => [0, 0, 0, 1],
        '╸' => [2, 0, 0, 0],
        '╹' => [0, 2, 0, 0],
        '╺' => [0, 0, 2, 0],
        '╻' => [0, 0, 0, 2],
        _ => return None,
    })
}

/// Draw a box-drawing line across the whole `cell`, as xterm.js does, so borders stay
/// continuous: Consolas glyphs are shorter than the row and leave gaps between rows.
/// `cell` must already sit on device pixels; line bands are rounded to whole device pixels.
fn paint_box(c: char, cell: Bounds<Pixels>, scale: f32, color: u32, w: &mut Window) -> bool {
    let Some(arms) = box_arms(c) else { return false };
    let device = |p: Pixels| (f32::from(p) * scale).round();
    let logical = |x: f32, y: f32| point(px(x / scale), px(y / scale));
    let (left, top, right, bottom) = (device(cell.left()), device(cell.top()), device(cell.right()), device(cell.bottom()));
    let thick = |weight: u8| scale.round().max(1.) * f32::from(weight);
    let band = |mid: f32, t: f32| {
        let start = (mid - t / 2.).round();
        (start, start + t)
    };
    let (mx, my) = ((left + right) / 2., (top + bottom) / 2.);
    let ink = rgb(color);
    if matches!(c, '╭' | '╮' | '╯' | '╰') {
        // A quarter of a rounded outline whose center sits on the line bands, clipped to the cell.
        let t = thick(1);
        let (x0, x1) = band(mx, t);
        let (y0, y1) = band(my, t);
        let r = ((right - left) / 2.).min((bottom - top) / 2.).round();
        let (corner, edges, from, to) = match c {
            '╭' => (Corners { top_left: r, ..Default::default() }, Edges { top: t, left: t, ..Default::default() },
                (x0, y0), (right + r, bottom + r)),
            '╮' => (Corners { top_right: r, ..Default::default() }, Edges { top: t, right: t, ..Default::default() },
                (left - r, y0), (x1, bottom + r)),
            '╯' => (Corners { bottom_right: r, ..Default::default() }, Edges { bottom: t, right: t, ..Default::default() },
                (left - r, top - r), (x1, y1)),
            _ => (Corners { bottom_left: r, ..Default::default() }, Edges { bottom: t, left: t, ..Default::default() },
                (x0, top - r), (right + r, y1)),
        };
        let outline = quad(
            Bounds::from_corners(logical(from.0, from.1), logical(to.0, to.1)),
            corner.map(|v| px(*v / scale)),
            transparent_black(),
            edges.map(|v| px(*v / scale)),
            ink,
            BorderStyle::Solid,
        );
        w.with_content_mask(Some(ContentMask { bounds: cell }), |w| w.paint_quad(outline));
        return true;
    }
    let [l, u, r, d] = arms;
    // Every arm reaches across the heaviest crossing line, so junctions have no notch.
    let heavy = thick(arms.into_iter().max().unwrap_or(1));
    let (hx0, hx1) = band(mx, heavy);
    let (hy0, hy1) = band(my, heavy);
    let mut rect = |x0: f32, y0: f32, x1: f32, y1: f32| {
        w.paint_quad(fill(Bounds::from_corners(logical(x0, y0), logical(x1, y1)), ink))
    };
    if l > 0 {
        let (y0, y1) = band(my, thick(l));
        rect(left, y0, hx1, y1);
    }
    if r > 0 {
        let (y0, y1) = band(my, thick(r));
        rect(hx0, y0, right, y1);
    }
    if u > 0 {
        let (x0, x1) = band(mx, thick(u));
        rect(x0, top, x1, hy1);
    }
    if d > 0 {
        let (x0, x1) = band(mx, thick(d));
        rect(x0, hy0, x1, bottom);
    }
    true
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

struct Link {
    columns: Range<usize>,
    path: PathBuf,
    directory: bool,
}

struct LinkRow {
    chars: Box<[char]>,
    // Listing a large project for every word under the mouse would swamp the cell probes.
    names: OnceLock<Option<SpacedNames>>,
}

impl LinkRow {
    fn new(chars: impl IntoIterator<Item = char>) -> Arc<Self> {
        Arc::new(Self { chars: chars.into_iter().collect(), names: OnceLock::new() })
    }
}

#[derive(Clone)]
struct LinkCell {
    /// The terminal pane the cell was read from.
    pane: u64,
    /// A project run can replace its job without changing the pane ID.
    job: Weak<Job>,
    point: CellPoint,
    row: Arc<LinkRow>,
    group: Range<usize>,
}

impl LinkCell {
    fn new(pane: u64, job: Weak<Job>, point: CellPoint, row: Arc<LinkRow>) -> Self {
        // Within an unbroken word all cells have the same candidates. Location suffixes
        // and trailing punctuation can shrink a candidate, so split at those too.
        let column = point.column.0;
        let mut group = column..column + 1;
        let inside = |c| !delimiter(c) && !matches!(c, '.' | ':' | '\0');
        if inside(row.chars[column]) {
            while group.start > 0 && inside(row.chars[group.start - 1]) {
                group.start -= 1;
            }
            while group.end < row.chars.len() && inside(row.chars[group.end]) {
                group.end += 1;
            }
        }
        Self { pane, job, point, row, group }
    }

    fn at(&self, point: CellPoint) -> Self {
        if self.group.contains(&point.column.0) {
            Self { point, ..self.clone() }
        } else {
            Self::new(self.pane, self.job.clone(), point, self.row.clone())
        }
    }

    fn same_probe(&self, other: &Self) -> bool {
        self.group == other.group && Arc::ptr_eq(&self.row, &other.row)
    }

    fn belongs_to(&self, pane: u64, job: &Arc<Job>) -> bool {
        self.pane == pane && std::ptr::eq(self.job.as_ptr(), Arc::as_ptr(job))
    }

    fn matches<T>(&self, pane: u64, job: &Arc<Job>, line: Line, t: &Term<T>) -> bool {
        self.belongs_to(pane, job) && self.point.line == line && self.row.chars.len() == t.columns()
            && (t.topmost_line()..=t.bottommost_line()).contains(&line)
            && self.row.chars.iter().zip(&t.grid()[line][..]).all(|(a, b)| *a == b.c)
    }
}

#[derive(Default)]
struct Resolution {
    link: Option<Link>,
    // A click must retry if a higher-priority candidate was unsafe to inspect on hover.
    deferred: bool,
}

enum ClickOutcome<'a> {
    Link(&'a Link),
    Selection,
}

impl Resolution {
    fn apply_click<T>(
        &self, cell: &LinkCell, pane: u64, job: &Arc<Job>, t: &mut Term<T>, edge: Option<CellPoint>,
    ) -> Option<ClickOutcome<'_>> {
        if !cell.matches(pane, job, cell.point.line, t) { return None; }
        if let Some(link) = &self.link {
            return Some(ClickOutcome::Link(link));
        }
        let mut selection = Selection::new(SelectionType::Simple, cell.point, Side::Left);
        if let Some(edge) = edge {
            selection.update(edge, Side::Right);
        }
        t.selection = Some(selection);
        Some(ClickOutcome::Selection)
    }
}

struct LinkClick {
    cell: LinkCell,
    down: Point<Pixels>,
    edge: Option<CellPoint>,
}

impl LinkClick {
    fn new(cell: LinkCell, down: Point<Pixels>) -> Self {
        Self { cell, down, edge: None }
    }

    fn move_to(&mut self, position: Point<Pixels>, cell_at: impl FnOnce(&LinkCell) -> Option<CellPoint>) {
        if self.edge.is_some() || position != self.down {
            self.edge = cell_at(&self.cell).or(self.edge);
        }
    }
}

/// One filesystem job, one cached hit or miss, and independent pointer and click intents.
#[derive(Default)]
pub(super) struct TerminalLinks {
    hover: Option<LinkCell>,
    pointer: Point<Pixels>,
    tracking: bool,
    click: Option<LinkClick>,
    cache: Option<(LinkCell, Resolution)>,
    busy: bool,
}

impl TerminalLinks {
    fn cached(&self, cell: &LinkCell) -> Option<&Resolution> {
        self.cache.as_ref().filter(|(key, _)| key.same_probe(cell)).map(|(_, result)| result)
    }

    fn highlighted(&self) -> Option<(Line, &Link)> {
        let cell = self.hover.as_ref()?;
        Some((cell.point.line, self.cached(cell)?.link.as_ref()?))
    }

    /// The highlighted link, when it lies in `pane`.
    fn highlighted_in(&self, pane: &Pane) -> Option<(Line, &Link)> {
        self.highlighted()
            .filter(|_| self.hover.as_ref().is_some_and(|cell| cell.belongs_to(pane.id, &pane.session.job)))
    }

    fn highlight_key(&self) -> Option<(u64, Line, usize, usize)> {
        let (line, link) = self.highlighted()?;
        Some((self.hover.as_ref()?.pane, line, link.columns.start, link.columns.end))
    }

    fn snapshot<T>(pane: &Pane, point: CellPoint, t: &Term<T>) -> LinkCell {
        let grid_row = &t.grid()[point.line];
        LinkCell::new(pane.id, Arc::downgrade(&pane.session.job), point, LinkRow::new(grid_row[..].iter().map(|cell| cell.c)))
    }

    fn next(&self) -> Option<(LinkCell, bool)> {
        if self.busy { return None; }
        if let Some(cell) = &self.click {
            return Some((cell.cell.clone(), true));
        }
        let cell = self.hover.as_ref()?;
        self.cached(cell).is_none().then(|| (cell.clone(), false))
    }

    fn resolved_click(&mut self) -> Option<LinkClick> {
        if self.cached(&self.click.as_ref()?.cell)?.deferred { return None; }
        self.click.take()
    }

    fn finish(&mut self, cell: LinkCell, result: Resolution, current: bool, under_pointer: Option<(u64, CellPoint)>) {
        self.busy = false;
        // Scrolling can leave this logical line intact in history but move a different
        // cell under the stationary mouse. Only hover follows the viewport.
        if self.hover.as_ref().is_some_and(|h| Some((h.pane, h.point)) != under_pointer) {
            self.hover = None;
        }
        let hover = self.hover.as_ref().is_some_and(|h| h.same_probe(&cell));
        let click = self.click.as_ref().is_some_and(|c| c.cell.same_probe(&cell));
        if current && (hover || click) {
            self.cache = Some((cell, result));
        } else if !current {
            if hover { self.hover = None; }
            if click { self.click = None; }
        }
    }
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

/// Hover only opens ordinary entries relative to a known local volume. In particular a
/// mapped drive, device path or reparse in any component must not trigger network I/O.
#[derive(Default)]
struct LocalVolume {
    drive: Option<(u8, Option<File>)>,
    wide: Vec<u16>,
}

fn local_drive(path: &Path) -> Option<u8> {
    let Component::Prefix(prefix) = path.components().next()? else { return None };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else { return None };
    path.has_root().then_some(drive)
}

impl LocalVolume {
    fn open(&mut self, path: &Path) -> io::Result<File> {
        let unsupported = io::ErrorKind::Unsupported;
        let drive = local_drive(path).ok_or(unsupported)?;
        if self.drive.as_ref().is_none_or(|(key, _)| *key != drive) {
            let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
            let kind = unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) };
            let handle = matches!(kind, DRIVE_FIXED | DRIVE_RAMDISK | DRIVE_REMOVABLE | DRIVE_CDROM)
                .then(|| OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES.0 | FILE_TRAVERSE.0)
                    .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
                    .open(path.ancestors().last().unwrap()).ok()).flatten();
            self.drive = Some((drive, handle));
        }
        let root = self.drive.as_ref().and_then(|(_, f)| f.as_ref()).ok_or(unsupported)?;
        let absolute = std::path::absolute(path)?;
        let mut components = absolute.components();
        components.next(); // drive
        components.next(); // root
        let relative = components.as_path();
        if relative.as_os_str().is_empty() { return root.try_clone(); }
        self.wide.clear();
        self.wide.extend(relative.as_os_str().encode_wide().map(|c| if c == b'/' as u16 { b'\\' as u16 } else { c }));
        let len = size_of_val(&self.wide[..]).try_into().map_err(|_| io::ErrorKind::InvalidInput)?;
        let name = UNICODE_STRING { Length: len, MaximumLength: len, Buffer: PWSTR(self.wide.as_mut_ptr()) };
        let attrs = OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32, RootDirectory: HANDLE(root.as_raw_handle()),
            ObjectName: &name, Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE, ..Default::default()
        };
        let mut handle = HANDLE::default();
        let mut status = IO_STATUS_BLOCK::default();
        // The root and counted string stay live throughout this synchronous call. Never
        // re-open the name to check its attributes or enumerate the resulting directory.
        let rc = unsafe { NtOpenFile(&mut handle, (FILE_READ_ATTRIBUTES | SYNCHRONIZE).0, &attrs, &mut status,
            (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0, (FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT).0) };
        if rc.0 < 0 {
            return Err(io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(rc) } as i32));
        }
        Ok(unsafe { File::from_raw_handle(handle.0) })
    }
}

/// Ordinary prose can have quadratically many multiword substrings. Consult the base
/// directory once for ambiguous bare names; retain only names actually present on this row.
/// If the directory cannot be listed, individual paths can still be accessible.
struct SpacedNames {
    exact: HashMap<usize, Vec<String>>,
    lengths: HashSet<usize>,
}

fn spaced_names(base: &Path, chars: &[char], local: Option<&mut LocalVolume>) -> io::Result<SpacedNames> {
    let mut names = SpacedNames { exact: HashMap::new(), lengths: HashSet::new() };
    let mut folded_row: String = chars.iter().collect();
    folded_row.make_ascii_lowercase();
    let ascii_row = folded_row.is_ascii();
    let mut visit = |name: &OsStr| {
        let Some(name) = name.to_str().filter(|name| name.contains(' ')) else { return };
        if ascii_row && name.is_ascii() {
            let folded = name.to_ascii_lowercase();
            if folded_row.contains(&folded) {
                names.exact.entry(folded.len()).or_default().push(folded);
            }
        } else {
            // Windows performs ordinal case-insensitive comparison over UTF-16. For
            // non-ASCII, let metadata decide rather than presuming Rust's case folding.
            let len = name.encode_utf16().count();
            if len <= chars.len() * 2 {
                names.lengths.insert(len);
            }
        }
    };
    if let Some(local) = local {
        let folder = local.open(base)?;
        if crate::files::kind(&folder.metadata()?) != crate::files::Kind::Folder {
            return Err(io::ErrorKind::Unsupported.into());
        }
        crate::files::for_each_child(&folder, |name, _| { visit(name); Ok(()) })?;
    } else {
        for entry in base.read_dir()? { visit(&entry?.file_name()); }
    }
    Ok(names)
}

fn select_link(chars: &[char], column: usize, mut lookup: impl FnMut(&str) -> Option<(PathBuf, bool)>) -> Option<Link> {
    // Only this segment and substrings spanning this cell can contribute a link.
    let hard = |c: &char| "\"<>|\0".contains(*c);
    if hard(chars.get(column)?) { return None; }
    let from = chars[..column].iter().rposition(hard).map_or(0, |i| i + 1);
    let end = column + chars[column..].iter().position(hard).unwrap_or(chars.len() - column);
    let chars = &chars[from..end];
    let col = column - from;
    let ends: Vec<_> = (col + 1..=chars.len()).filter(|&i|
        !delimiter(chars[i - 1]) && (i == chars.len() || delimiter(chars[i]))).collect();
    if ends.is_empty() { return None; }
    let text: String = chars.iter().collect();
    let offsets: Vec<_> = text.char_indices().map(|(byte, _)| byte).chain([text.len()]).collect();
    for start in (0..=col).filter(|&i| !delimiter(chars[i]) && (i == 0 || delimiter(chars[i - 1]))) {
        for &stop in ends.iter().rev() {
            let raw = &text[offsets[start]..offsets[stop]];
            let name = trim_location(raw);
            // Removed punctuation and location suffixes are all ASCII.
            let stop = stop - (raw.len() - name.len());
            if stop > col && let Some((path, directory)) = lookup(name) {
                return Some(Link { columns: from + start..from + stop, path, directory });
            }
        }
    }
    None
}

fn resolve_at(row: &LinkRow, column: usize, base: &Path, click: bool) -> Resolution {
    let mut local = LocalVolume::default();
    let mut click_names = None;
    let mut deferred = false;
    let link = select_link(&row.chars, column, |name| {
        if name.contains(' ') && !name.contains(['\\', '/', ':']) {
            let names = row.names.get_or_init(|| spaced_names(base, &row.chars, Some(&mut local)).ok());
            let names = match names {
                Some(names) => Some(names),
                None if click => click_names.get_or_insert_with(|| spaced_names(base, &row.chars, None).ok()).as_ref(),
                None => None,
            };
            if names.is_some_and(|names|
                !names.exact.get(&name.len()).is_some_and(|set| set.iter().any(|s| s.eq_ignore_ascii_case(name)))
                    && (names.lengths.is_empty() || !names.lengths.contains(&name.encode_utf16().count()))) {
                return None;
            }
        }
        let path = base.join(name);
        let meta = if click {
            path.metadata().ok()?
        } else {
            match local.open(&path).and_then(|file| file.metadata()) {
                Ok(meta) if crate::files::kind(&meta) != crate::files::Kind::Link => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
                _ => { deferred = true; return None; }
            }
        };
        Some((path, meta.is_dir()))
    });
    Resolution { link, deferred }
}

fn viewport_cell(p: Point<Pixels>, origin: Point<Pixels>, advance: f32, columns: usize, rows: usize) -> CellPoint<usize> {
    let column = ((f32::from(p.x - origin.x) / advance).floor().max(0.) as usize).min(columns - 1);
    let row = ((f32::from(p.y - origin.y) / HEIGHT).floor().max(0.) as usize).min(rows - 1);
    CellPoint::new(row, Column(column))
}

/// Scrollback worth a scrollbar: the history without the blank rows at its oldest end,
/// which a shell's startup can push off screen before printing anything.
fn content_history<T>(t: &Term<T>) -> usize {
    let history = t.grid().history_size();
    let blank = (1..=history)
        .rev()
        .take_while(|&back| t.grid()[Line(-(back as i32))].is_clear())
        .count();
    history - blank
}

/// Pane `id` of the active terminal tab, borrowing only the tabs.
fn pane_in(tabs: &mut [Tab], active: u64, id: u64) -> Option<&mut Pane> {
    tabs.iter_mut().find(|t| t.id == active)?.as_terminal_mut()?.pane_mut(id)
}

/// The pane owns the complete gesture even if the pointer or keyboard focus moves away.
#[derive(Clone, Copy)]
pub(super) enum TerminalDrag {
    LinkPending { pane: u64 },
    Selection { pane: u64, edge: Option<CellPoint> },
    Scrollbar { pane: u64, grab: f32 },
}

impl TerminalDrag {
    pub(super) fn pane(self) -> u64 {
        match self {
            Self::LinkPending { pane } | Self::Selection { pane, .. } | Self::Scrollbar { pane, .. } => pane,
        }
    }
}

fn term_point<T>(p: Point<Pixels>, origin: Point<Pixels>, advance: f32, t: &Term<T>) -> CellPoint {
    alacritty_terminal::term::viewport_to_point(
        t.grid().display_offset(),
        viewport_cell(p, origin, advance, t.columns(), t.screen_lines()),
    )
}

fn link_point(pane: &Pane, p: Point<Pixels>, advance: f32) -> Option<CellPoint> {
    let x = f32::from(p.x - pane.grid.origin.x);
    let y = f32::from(p.y - pane.grid.origin.y);
    let Size(columns, rows) = pane.size;
    (pane.visible_grid.contains(&p) && x >= 0. && y >= 0.
        && x < advance * columns as f32 && y < HEIGHT * rows as f32).then(|| {
        alacritty_terminal::term::viewport_to_point(
            pane.display_offset, viewport_cell(p, pane.grid.origin, advance, columns, rows),
        )
    })
}

impl Phoenix {
    fn link_pane_at(&self, p: Point<Pixels>) -> Option<(&Pane, CellPoint)> {
        self.current_terminal()?.panes().iter()
            .find_map(|pane| link_point(pane, p, self.advance).map(|point| (pane, point)))
    }

    fn clicked_link(&self, id: u64, p: Point<Pixels>) -> Option<LinkCell> {
        let pane = self.current_terminal()?.pane(id)?;
        link_point(pane, p, self.advance)?;
        let t = pane.session.grid.lock().unwrap();
        let point = term_point(p, pane.grid.origin, self.advance, &t);
        let known = [
            self.terminal_links.hover.as_ref(),
            self.terminal_links.click.as_ref().map(|click| &click.cell),
            self.terminal_links.cache.as_ref().map(|(key, _)| key),
        ].into_iter().flatten().find(|cell| cell.matches(id, &pane.session.job, point.line, &t));
        Some(known.map_or_else(|| TerminalLinks::snapshot(pane, point, &t), |cell| cell.at(point)))
    }

    fn terminal_links_visible(&self, cx: &App) -> bool {
        !self.settings && !self.launcher_open && self.creator.is_none() && !crate::modal::is_open(cx)
    }

    fn link_owner(&self, cell: &LinkCell) -> Option<&Pane> {
        self.current_terminal()?.pane(cell.pane)
            .filter(|pane| cell.belongs_to(pane.id, &pane.session.job))
    }

    fn move_link_click(&mut self, pane: u64, position: Point<Pixels>) {
        if let Some(click) = &mut self.terminal_links.click
            && click.cell.pane == pane
        {
            click.move_to(position, |cell| {
                let pane = pane_in(&mut self.tabs, self.active, pane)?;
                if !cell.belongs_to(pane.id, &pane.session.job) { return None; }
                let t = pane.session.grid.lock().unwrap();
                Some(term_point(position, pane.grid.origin, self.advance, &t))
            });
        }
    }

    pub(super) fn hover_link(&mut self, p: Point<Pixels>, held: bool, cx: &mut Context<Self>) {
        let before = self.terminal_links.highlight_key();
        let visible = self.terminal_links_visible(cx);
        let tracking = held && visible && self.terminal_drag.is_none() && !cx.has_active_drag();
        self.terminal_links.pointer = p;
        self.terminal_links.tracking = tracking;
        if !visible || self.terminal_links.click.as_ref().is_some_and(|click| self.link_owner(&click.cell).is_none())
        {
            self.terminal_links.click = None;
            if matches!(self.terminal_drag, Some(TerminalDrag::LinkPending { .. })) {
                self.terminal_drag = None;
            }
        }
        let target = tracking.then(|| self.link_pane_at(p)).flatten();
        if let (Some((pane, point)), Some(previous)) = (target, self.terminal_links.hover.as_ref())
            && previous.belongs_to(pane.id, &pane.session.job) && previous.point == point
        {
            return;
        }
        self.terminal_links.hover = target.map(|(pane, point)| {
            if let Some(previous) = self.terminal_links.hover.as_ref().filter(|cell|
                cell.belongs_to(pane.id, &pane.session.job) && cell.point.line == point.line)
            {
                // Moving within this row uses the snapshot last checked while painting it.
                return previous.at(point);
            }
            let t = pane.session.grid.lock().unwrap();
            let point = term_point(p, pane.grid.origin, self.advance, &t);
            TerminalLinks::snapshot(pane, point, &t)
        });
        if self.terminal_links.hover.is_none() && self.terminal_links.click.is_none() {
            self.terminal_links.cache = None;
        }
        self.resolve_terminal_links(cx);
        let after = self.terminal_links.highlight_key();
        if before != after {
            cx.notify();
        }
    }

    fn resolve_terminal_links(&mut self, cx: &mut Context<Self>) {
        let visible = self.terminal_links_visible(cx);
        if self.terminal_links.click.as_ref().is_some_and(|click| !visible || self.link_owner(&click.cell).is_none()) {
            self.terminal_links.click = None;
        }
        if let Some(click) = self.terminal_links.resolved_click() {
            self.apply_link_click(&click, cx);
        }
        if self.terminal_links.click.is_none()
            && matches!(self.terminal_drag, Some(TerminalDrag::LinkPending { .. }))
        {
            self.terminal_drag = None;
        }
        let Some((cell, click)) = self.terminal_links.next() else { return };
        // A queued probe may have been waiting while the active project or session changed.
        if !visible || self.link_owner(&cell).is_none() { return; }
        self.terminal_links.busy = true;
        let base = self.directory.clone();
        let task = cx.background_spawn(async move {
            let result = resolve_at(&cell.row, cell.point.column.0, &base, click);
            (cell, result)
        });
        cx.spawn(async move |this, cx| {
            let (cell, result) = task.await;
            let _ = this.update(cx, |v, cx| {
                let current = v.terminal_links_visible(cx)
                    && v.link_owner(&cell).is_some_and(|pane| {
                        let t = pane.session.grid.lock().unwrap();
                        cell.matches(pane.id, &pane.session.job, cell.point.line, &t)
                    });
                let under_pointer = v.terminal_links.tracking.then(|| v.link_pane_at(v.terminal_links.pointer))
                    .flatten().map(|(pane, point)| (pane.id, point));
                let before = v.terminal_links.highlight_key();
                v.terminal_links.finish(cell, result, current, under_pointer);
                if before != v.terminal_links.highlight_key() {
                    cx.notify();
                }
                v.resolve_terminal_links(cx);
            });
        }).detach();
    }

    fn apply_link_click(&mut self, click: &LinkClick, cx: &mut Context<Self>) {
        // The caller checked visibility before consuming the click.
        let cell = &click.cell;
        let Some(pane) = self.link_owner(cell) else { return };
        let mut t = pane.session.grid.lock().unwrap();
        let result = self.terminal_links.cached(cell).expect("resolved click");
        let edge = click.edge;
        let outcome = result.apply_click(cell, pane.id, &pane.session.job, &mut t, edge);
        drop(t);
        let link = match outcome {
            Some(ClickOutcome::Link(link)) => link,
            Some(ClickOutcome::Selection) => {
                // A released gesture still gets its recorded selection, but never rearms a drag.
                if matches!(self.terminal_drag, Some(TerminalDrag::LinkPending { pane }) if pane == cell.pane) {
                    self.terminal_drag = Some(TerminalDrag::Selection { pane: cell.pane, edge });
                    self.terminal_links.hover = None;
                    self.terminal_links.tracking = false;
                }
                cx.notify();
                return;
            }
            None => return,
        };
        if let Err(error) = crate::files::reveal(&link.path, !link.directory) {
            self.notice = format!("Não foi possível abrir {}: {error}", link.path.display());
            cx.notify();
        }
    }

    fn select_at(&mut self, id: u64, p: Point<Pixels>, start: bool, cx: &mut Context<Self>) {
        let Some(pane) = self.current_terminal().and_then(|terminal| terminal.pane(id)) else { return };
        let mut t = pane.session.grid.lock().unwrap();
        let point = term_point(p, pane.grid.origin, self.advance, &t);
        let edge = if start {
            t.selection = Some(Selection::new(SelectionType::Simple, point, Side::Left));
            None
        } else {
            let Some(selection) = &mut t.selection else { return };
            if matches!(self.terminal_drag, Some(TerminalDrag::Selection { edge: Some(edge), .. }) if edge == point) {
                return;
            }
            selection.update(point, Side::Right);
            Some(point)
        };
        drop(t);
        self.terminal_drag = Some(TerminalDrag::Selection { pane: id, edge });
        cx.notify();
    }

    /// The terminal area of the active tab: its only pane, or its panes split side by side and
    /// stacked. Keys go to the focused pane.
    pub fn surface(&mut self, w: &Window, cx: &mut Context<Self>) -> Div {
        let scale = w.scale_factor();
        let text = w.text_system();
        let terminal_font = text.resolve_font(&font(FACE));
        self.advance = text.layout_width(terminal_font, px(FONT_SIZE), 'M').into();
        let content = self.current_terminal().map(|terminal| {
            let split = terminal.split_count() > 1;
            let (content, minimum) = if split {
                let id_advance = px(f32::from(text.layout_width(terminal_font, px(PANE_TITLE_SIZE), '#')).ceil());
                self.split_element(terminal, terminal.layout(), scale, id_advance, cx)
            } else {
                (self.grid(terminal.focused(), true, true, cx).into_any_element(), grid_minimum(self.advance))
            };
            // The end gutters make the last pane's grid, thumb and controls reachable
            // past the overlay tracks, even when both axes need to scroll.
            let gutter = if split { LAYOUT_SCROLLBAR } else { px(0.) };
            let sheet = div().flex_none().size_full().pr(gutter).pb(gutter)
                .min_w(minimum.width + gutter).min_h(minimum.height + gutter).child(content);
            div().size_full().relative()
                .child(div().id(("panes-viewport", self.active)).size_full().overflow_scroll()
                    .track_scroll(&terminal.layout_scroll).child(sheet))
                .child(div().absolute().inset_0().child(
                    Scrollbar::new(&terminal.layout_scroll).id(("panes-scrollbar", self.active))
                        .axis(ScrollbarAxis::Both).mode(ScrollbarMode::Always).viewport_from_layout()
                        .styles(|styles| styles.track(|track| track.width(LAYOUT_SCROLLBAR))),
                ))
        });
        let view = cx.entity();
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
            .on_action(cx.listener(|v, _: &crate::SplitRight, w, cx| {
                v.split_terminal(Axis::Horizontal, w, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|v, _: &crate::SplitDown, w, cx| {
                v.split_terminal(Axis::Vertical, w, cx);
                cx.stop_propagation();
            }))
            // GPUI lays out cached views as separate roots, without a flex parent.
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .overflow_hidden()
            .relative()
            .children(content)
            .child(canvas(|_, _, _| (), move |_, _, w, _| {
                let motion = view.clone();
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Capture { return; }
                    motion.update(cx, |v, cx| {
                        if e.pressed_button != Some(MouseButton::Left) {
                            v.terminal_drag = None;
                        }
                        match v.terminal_drag {
                            Some(TerminalDrag::LinkPending { pane }) => {
                                v.move_link_click(pane, e.position);
                                v.hover_link(e.position, e.modifiers.control, cx);
                            }
                            Some(TerminalDrag::Selection { pane, .. }) => v.select_at(pane, e.position, false, cx),
                            Some(TerminalDrag::Scrollbar { pane, grab }) => {
                                if v.current_terminal().and_then(|t| t.pane(pane))
                                    .is_some_and(|pane| scrollbar::drag(pane, e.position, grab))
                                {
                                    cx.notify();
                                }
                            }
                            None => v.hover_link(e.position, e.modifiers.control, cx),
                        }
                    });
                });
                let release = view.clone();
                w.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && e.button == MouseButton::Left {
                        release.update(cx, |v, cx| {
                            if let Some(TerminalDrag::LinkPending { pane }) = v.terminal_drag {
                                v.move_link_click(pane, e.position);
                            }
                            v.terminal_drag = None;
                            v.hover_link(e.position, e.modifiers.control, cx);
                        });
                    }
                });
            }).absolute().size_full())
            .on_modifiers_changed(cx.listener(|v, e: &ModifiersChangedEvent, w, cx| {
                v.hover_link(w.mouse_position(), e.modifiers.control, cx);
            }))
    }

    fn split_element(
        &self, terminal: &Terminal, layout: &Layout, scale: f32, id_advance: Pixels, cx: &mut Context<Self>,
    ) -> (AnyElement, gpui::Size<Pixels>) {
        match layout {
            Layout::Pane(id) => {
                let pane = terminal.pane(*id).expect("a pane in the layout is open");
                let mut minimum = pane_minimum(self.advance);
                minimum.width = minimum.width.max(pane_header_minimum(*id, id_advance));
                (self.pane_frame(pane, *id == terminal.focused().id, scale, cx).into_any_element(), minimum)
            }
            Layout::Split { id, axis, ratio, first, second } => {
                let (split, axis, tab) = (*id, *axis, self.active);
                let horizontal = axis == Axis::Horizontal;
                let (first, first_min) = self.split_element(terminal, first, scale, id_advance, cx);
                let (second, second_min) = self.split_element(terminal, second, scale, id_advance, cx);
                let child = |element: AnyElement, minimum: gpui::Size<Pixels>, share| {
                    div().flex_shrink(0.).flex_grow(share)
                        .flex_basis(if horizontal { minimum.width } else { minimum.height })
                        .min_w(minimum.width).min_h(minimum.height)
                        .child(element)
                };
                let divider = div()
                    .id(("pane-divider", split as usize))
                    .flex_none()
                    .when(horizontal, |d| d.w(px(DIVIDER)).h_full().cursor(CursorStyle::ResizeLeftRight))
                    .when(!horizontal, |d| d.h(px(DIVIDER)).w_full().cursor(CursorStyle::ResizeUpDown))
                    .on_drag(DividerDrag { split, tab }, |_, _, _, cx| cx.new(|_| DividerGhost));
                let element = div()
                    .size_full()
                    .flex()
                    .when(!horizontal, |d| d.flex_col())
                    .on_drag_move(cx.listener(move |v, e: &DragMoveEvent<DividerDrag>, _, cx| {
                        let drag = e.drag(cx);
                        if drag.tab == tab && drag.split == split
                            && let Some(ratio) = divider_ratio(axis, e.bounds, e.event.position, first_min, second_min)
                        {
                            v.resize_split(split, ratio, cx);
                        }
                    }))
                    .child(child(first, first_min, *ratio))
                    .child(divider)
                    .child(child(second, second_min, 1. - *ratio))
                    .into_any_element();
                (element, split_minimum(axis, first_min, second_min))
            }
        }
    }

    /// A pane among others: a header naming its program, with its split and close buttons,
    /// over its grid. The highlighted header identifies the pane that receives the keyboard.
    fn pane_frame(&self, pane: &Pane, focused: bool, scale: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = pane.id;
        let p = palette();
        let logo = if pane.tool == crate::run::TAB {
            svg().path("icons/play.svg").size(px(PANE_LOGO_SIZE)).flex_none().text_color(rgb(p.muted)).into_any_element()
        } else {
            crate::chrome::agent_logo(pane.tool, PANE_LOGO_SIZE, scale).into_any_element()
        };
        let button = |name: &'static str, label: &'static str, path: &'static str| {
            div()
                .id((name, id as usize))
                .role(Role::Button)
                .aria_label(label)
                .tab_index(0)
                .size(px(PANE_TOOL_SIZE))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, w, _| w.prevent_default())
                .hover(|d| d.bg(rgb(p.line)))
                .focus_visible(|d| d.bg(rgb(p.focus)))
                .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
                .child(svg().path(path).size(px(13.)).text_color(rgb(p.muted)))
        };
        // Focus reads in the header alone, like the selected tab: a lit header and title,
        // while the other panes fade their header back into the panel.
        let header = div()
            .h(px(PANE_HEADER))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(PANE_HEADER_GAP))
            .pl(px(PANE_HEADER_LEFT))
            .pr(px(PANE_HEADER_RIGHT))
            .text_size(px(PANE_TITLE_SIZE))
            .text_color(rgb(if focused { p.text } else { p.faint }))
            .border_b_1()
            .border_color(rgb(p.line))
            .bg(rgb(if focused { p.selected } else { p.panel }))
            .child(div().h_full().min_w_0().flex_1().flex().items_center().gap(px(PANE_HEADER_GAP))
                .on_mouse_down(MouseButton::Left, cx.listener(move |v, _, w, cx| v.focus_pane(id, w, cx)))
                .child(div().flex_none().flex().when(!focused, |d| d.opacity(0.5)).child(logo))
                .child(div().flex_none().whitespace_nowrap().font_family(FACE).child(format!("#{id}")))
                .child(div().min_w_0().truncate().child(
                    if pane.session.running() { SharedString::from(pane.tool) }
                    else { format!("{} · encerrada", pane.tool).into() })))
            .child(button("pane-split-right", "Dividir à direita (Ctrl+\\)", "icons/columns-2.svg")
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.focus_pane(id, w, cx);
                    v.split_terminal(Axis::Horizontal, w, cx);
                })))
            .child(button("pane-split-down", "Dividir abaixo (Ctrl+Shift+\\)", "icons/rows-2.svg")
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.focus_pane(id, w, cx);
                    v.split_terminal(Axis::Vertical, w, cx);
                })))
            .child(button("pane-close", "Fechar painel", "icons/x.svg")
                .on_click(cx.listener(move |v, _, w, cx| v.close_pane(id, w, cx))));
        div()
            .id(("terminal-pane", id as usize))
            .role(Role::Group)
            .aria_label(format!("Painel {} #{id}", pane.tool))
            .size_full()
            .flex()
            .flex_col()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .rounded(px(6.))
            .border_1()
            .border_color(rgb(p.line))
            .child(header)
            .on_scroll(cx.listener(move |v, e: &ScrollEvent, _, cx| v.scroll_terminal(id, e, cx)))
            .child(div().flex_1().min_h_0().flex().p(px(PANE_PADDING)).child(self.grid(pane, focused, false, cx)))
    }

    /// The cells of `pane`. `single` when it fills the tab, so new tabs open at its size.
    fn grid(&self, pane: &Pane, focused: bool, single: bool, cx: &mut Context<Self>) -> Div {
        let id = pane.id;
        let view = cx.entity();
        let focus = self.focus.clone();
        div()
            .size_full()
            .when(single, |d| d.on_scroll(cx.listener(move |v, e: &ScrollEvent, _, cx| v.scroll_terminal(id, e, cx))))
            .when(self.terminal_links.highlighted_in(pane).is_some(), |d| d.cursor(CursorStyle::PointingHand))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                    v.focus_pane(id, w, cx);
                    v.terminal_drag = None;
                    v.terminal_links.click = None;
                    if let Some(pane) = v.current_terminal().and_then(|t| t.pane(id))
                        && let Some(grab) = pane.scrollbar.grab(e.position)
                    {
                        let changed = scrollbar::drag(pane, e.position, grab);
                        v.terminal_drag = Some(TerminalDrag::Scrollbar { pane: id, grab });
                        v.hover_link(e.position, false, cx);
                        if changed { cx.notify(); }
                        return;
                    }
                    // Only an explicit Ctrl+click can look up a deferred network path.
                    v.terminal_links.pointer = e.position;
                    if e.modifiers.control && let Some(cell) = v.clicked_link(id, e.position) {
                        v.terminal_links.hover = Some(cell.clone());
                        v.terminal_links.click = Some(LinkClick::new(cell, e.position));
                        v.terminal_drag = Some(TerminalDrag::LinkPending { pane: id });
                        v.resolve_terminal_links(cx);
                        return;
                    }
                    v.select_at(id, e.position, true, cx);
                    v.hover_link(e.position, false, cx);
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        if focused && let Some(pane) = view.read(cx).current_terminal().and_then(|t| t.pane(id)) {
                            w.handle_input(&focus, PaneInput::new(view.clone(), b, id, &pane.session.job), cx);
                        }
                        view.update(cx, |v, cx| v.paint_pane(id, single, b, w, cx));
                    },
                )
                .size_full(),
            )
    }

    fn paint_pane(&mut self, id: u64, single: bool, b: Bounds<Pixels>, w: &mut Window, cx: &mut Context<Self>) {
        let fs = px(FONT_SIZE);
        let cw = px(self.advance);
        let size = grid_size(b.size, self.advance);
        let Size(cols, rows) = size;
        let Some(pane) = pane_in(&mut self.tabs, self.active, id) else { return };
        pane.grid = b;
        pane.visible_grid = b.intersect(&w.content_mask().bounds);
        pane.scrollbar.hide();
        if cols < 2 || rows < 2 { return; }
        if single {
            self.size = size;
        }
        if (cols, rows) != (pane.size.0, pane.size.1) {
            if let Err(e) = pane.session.resize(size) {
                self.notice = e.to_string();
                return;
            }
            pane.size = size;
        }
        if pane.visible_grid.size.width <= px(0.) || pane.visible_grid.size.height <= px(0.) {
            return;
        }
        let mut frame = std::mem::take(&mut self.terminal_frame);
        frame.clear();
        // Copy the visible cells and release the grid at once: the reader
        // thread parses program output under the same lock.
        let mut hover_changed = false;
        let links = &mut self.terminal_links;
        let (offset, selection, cursor, term_colors, screen, history) = {
            let t = pane.session.grid.lock().unwrap();
            let content = t.renderable_content();
            pane.display_offset = content.display_offset;
            if let Some(point) = links.tracking.then(|| link_point(pane, links.pointer, self.advance)).flatten() {
                let previous = links.hover.as_ref().filter(|cell| cell.matches(id, &pane.session.job, point.line, &t));
                if previous.is_none_or(|cell| cell.point != point) {
                    links.hover = Some(previous.map_or_else(|| TerminalLinks::snapshot(pane, point, &t), |cell| cell.at(point)));
                    hover_changed = true;
                }
            } else if links.hover.as_ref().is_some_and(|cell| cell.pane == id) {
                links.hover = None;
                hover_changed = true;
            }
            let state = (
                content.display_offset,
                content.selection,
                content.mode.contains(TermMode::SHOW_CURSOR).then_some(content.cursor.point),
                *content.colors,
                t.screen_lines(),
                content_history(&t),
            );
            frame.extend(content.display_iter.map(|it| Indexed { point: it.point, cell: it.cell.clone() }));
            state
        };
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
        let p = palette();
        let resolve = |c| color(c, &p, &term_colors);
        let offset = offset as i32;
        let colors = |it: &Indexed<Cell>| {
            let (fg, bg) = if it.cell.flags.contains(Flags::INVERSE) {
                (it.cell.bg, it.cell.fg)
            } else {
                (it.cell.fg, it.cell.bg)
            };
            let (mut fg, mut bg) = cell_colors(fg, bg, &p, &term_colors);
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
        for it in &frame {
            let row = it.point.line.0 + offset;
            let col = it.point.column.0;
            let (_, bg) = colors(it);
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
                cw,
                w,
                cx,
            )
        };
        let highlighted = self.terminal_links.highlighted_in(pane);
        for it in &frame {
            let cell = &it.cell;
            let col = it.point.column.0;
            let row = it.point.line.0 + offset;
            let (fg, _) = colors(it);
            if let Some((line, link)) = highlighted
                && line == it.point.line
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
                && (block_rects(cell.c, |x, y, right, bottom| {
                    let left = col as f32 + f32::from(x) / 8.;
                    let right = col as f32 + f32::from(right) / 8.;
                    w.paint_quad(fill(
                        Bounds::from_corners(
                            corner(left, row, y),
                            corner(right, row, bottom),
                        ),
                        rgb(fg),
                    ));
                }) || paint_box(
                    cell.c,
                    Bounds::from_corners(corner(col as f32, row, 0), corner(col as f32 + 1., row, 8)),
                    scale,
                    fg,
                    w,
                ));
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
            let span = if cell.flags.contains(Flags::WIDE_CHAR) { cw * 2. } else { cw };
            paint_glyph(text, at(col, row), fg, style, fs, span, w, cx);
        }
        if let Some(done) = batch {
            flush(done, w, cx);
        }
        self.terminal_frame = frame;
        pane.scrollbar.paint(b, screen, history, offset as usize, p.ring, w);
        if hover_changed {
            self.resolve_terminal_links(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CellPoint, ClickOutcome, Color, Colors, Column, Line, Link, LinkCell, LinkClick, LinkRow, NamedColor,
        Path, Resolution, Rgb, Size, Term, TerminalLinks, cell_colors, color, content_history, local_drive,
        resolve_at, select_link, term_point};
    use crate::{chat::process::Job, theme::AppearanceTheme};
    use alacritty_terminal::{event::VoidListener, grid::{Dimensions, Scroll}, term::{Config, viewport_to_point}};
    use gpui::{point as pixel_point, px};
    use std::sync::Arc;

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
        let line = |text: String| LinkRow::new(text.chars());

        // A PowerShell prompt: the folder ends before `>` even though it holds a space.
        let prompt = line(format!("PS {}> ", folder.display()));
        let col = prompt.chars.len() - 4;
        let link = resolve_at(&prompt, col, root.path(), false).link.unwrap();
        assert_eq!(link.path, folder);
        assert_eq!(link.columns, 3..3 + folder.display().to_string().chars().count());
        assert!(resolve_at(&prompt, 0, root.path(), false).link.is_none());

        // Compiler output: a relative file with `:line:column`.
        let error = line("error at Test Ide\\src\\main.rs:12:5: boom".into());
        let link = resolve_at(&error, 20, root.path(), false).link.unwrap();
        assert_eq!(link.path, root.path().join("Test Ide\\src\\main.rs"));
        assert_eq!(link.columns, 9..29);

        // Bare names need no slash, extension or quotes, and the space itself is clickable.
        std::fs::write(root.path().join("build log"), "").unwrap();
        let output = line("created BUILD LOG and Test Ide; missing file".into());
        let file = resolve_at(&output, 13, root.path(), false).link.unwrap();
        assert_eq!(file.columns, 8..17);
        assert!(!file.directory);
        let dir = resolve_at(&output, 26, root.path(), true).link.unwrap();
        assert_eq!(dir.columns, 22..30);
        assert!(dir.directory);
        assert!(resolve_at(&output, 35, root.path(), false).link.is_none());
    }

    #[test]
    fn lookup_only_sees_candidates_covering_the_requested_cell_after_trimming() {
        let chars: Vec<_> = "outside|one two.txt:12:4|else".chars().collect();
        let mut tried = Vec::new();
        select_link(&chars, 14, |name| { tried.push(name.to_owned()); None });
        assert_eq!(tried, ["one two.txt", "two.txt"]);
        for column in [7, 19, 23, 24] {
            select_link(&chars, column, |_| panic!("separator or location suffix reached lookup"));
        }
        let chosen = select_link(&chars, 14, |name| Some((name.into(), false))).unwrap();
        assert_eq!(chosen.path, Path::new("one two.txt"));
        assert_eq!(chosen.columns, 8..19);
    }

    #[test]
    fn hover_only_admits_absolute_disk_paths_to_the_volume_check() {
        for path in [r"\\fixture.invalid\share\entry", "//fixture.invalid/share/entry",
            r"\\?\UNC\fixture.invalid\share", r"\\.\pipe\fixture", r"D:relative"] {
            assert_eq!(local_drive(Path::new(path)), None);
        }
        for path in [r"D:\fixture", r"\\?\D:\fixture"] {
            assert_eq!(local_drive(Path::new(path)), Some(b'D'));
        }
    }

    #[test]
    fn moving_to_another_row_keeps_the_clicked_target_and_the_selection_anchor() {
        let mut t = Term::new(Config::default(), &Size(3, 2), VoidListener);
        let point = |row, col| CellPoint::new(Line(row), Column(col));
        let row = LinkRow::new(['a', 'b', 'c']);
        for (i, c) in row.chars.iter().enumerate() { t.grid_mut()[point(0, i)].c = *c; }
        let owner = Arc::new(Job::new().unwrap());
        let job = LinkCell::new(7, Arc::downgrade(&owner), point(0, 0), row.clone());
        let click = LinkCell::new(7, Arc::downgrade(&owner), point(0, 1), row);
        let moved = LinkCell::new(7, Arc::downgrade(&owner), point(1, 2), LinkRow::new([' '; 3]));
        let position = |x, y| pixel_point(px(x), px(y));
        let press = position(10., 0.);
        let release = position(20., 0.);
        for hit in [true, false] {
            let mut gesture = LinkClick::new(click.clone(), press);
            gesture.move_to(release, |_| Some(term_point(release, position(0., 0.), 10., &t)));
            let mut links = TerminalLinks {
                click: Some(gesture), hover: Some(moved.clone()), busy: true, ..Default::default()
            };
            let result = Resolution { link: hit.then(|| Link {
                columns: 0..3, path: "abc".into(), directory: false,
            }), deferred: false };
            links.finish(job.clone(), result, job.matches(7, &owner, job.point.line, &t), Some((7, moved.point)));
            let clicked = links.resolved_click().unwrap();
            let outcome = links.cached(&clicked.cell).unwrap().apply_click(&clicked.cell, 7, &owner, &mut t, clicked.edge);
            match outcome.unwrap() {
                ClickOutcome::Link(link) => {
                    assert!(hit);
                    assert_eq!(link.path, Path::new("abc"));
                    assert!(t.selection.is_none());
                }
                ClickOutcome::Selection => {
                    assert!(!hit);
                    let selection = t.selection.take().unwrap();
                    let range = selection.to_range(&t).unwrap();
                    assert_eq!((range.start, range.end), (point(0, 1), point(0, 2)));
                }
            }
            assert_eq!(links.next().unwrap().0.point, moved.point);
        }
        let mut links = TerminalLinks {
            click: Some(LinkClick::new(click.clone(), press)), hover: Some(moved.clone()), ..Default::default()
        };
        links.finish(job, Resolution { link: None, deferred: true }, true, Some((7, moved.point)));
        assert!(links.resolved_click().is_none());
        let (retry, explicit) = links.next().unwrap();
        assert!(explicit);
        assert_eq!(retry.point, click.point);
    }

    #[test]
    fn scrolling_an_intact_row_away_clears_hover_but_not_the_accepted_click() {
        let mut t = Term::new(Config::default(), &Size(2, 2), VoidListener);
        t.grid_mut()[Line(0)][Column(0)].c = 'a';
        t.grid_mut().scroll_up(&(Line(0)..Line(2)), 1);
        t.scroll_display(Scroll::Top);
        let mouse = CellPoint::new(0usize, Column(0));
        let point = viewport_to_point(t.grid().display_offset(), mouse);
        let owner = Arc::new(Job::new().unwrap());
        let cell = LinkCell::new(4, Arc::downgrade(&owner), point, LinkRow::new(['a', ' ']));
        let click = LinkClick::new(cell.clone(), pixel_point(px(0.), px(0.)));
        let mut links = TerminalLinks { hover: Some(cell.clone()), click: Some(click), ..Default::default() };
        t.scroll_display(Scroll::Bottom);
        let now = viewport_to_point(t.grid().display_offset(), mouse);
        assert_ne!(now, point);
        let result = Resolution { link: Some(Link { columns: 0..1, path: "a".into(), directory: false }), deferred: false };
        links.finish(cell.clone(), result, cell.matches(4, &owner, point.line, &t), Some((4, now)));
        assert!(links.highlighted().is_none());
        let click = links.resolved_click().unwrap();
        let Some(ClickOutcome::Link(link)) = links.cached(&click.cell).unwrap().apply_click(&click.cell, 4, &owner, &mut t, None)
        else { panic!("the accepted click must still resolve") };
        assert_eq!(link.path, Path::new("a"));
    }

    #[test]
    fn recycled_rows_and_other_sessions_never_apply_a_resolved_click() {
        let mut t = Term::new(Config::default(), &Size(2, 2), VoidListener);
        let point = CellPoint::new(Line(0), Column(1));
        let owner = Arc::new(Job::new().unwrap());
        let replacement = Arc::new(Job::new().unwrap());
        let cell = LinkCell::new(4, Arc::downgrade(&owner), point, LinkRow::new([' '; 2]));
        let result = Resolution { link: Some(Link { columns: 0..2, path: "old".into(), directory: false }), deferred: false };
        assert!(result.apply_click(&cell, 5, &owner, &mut t, None).is_none());
        assert!(result.apply_click(&cell, 4, &replacement, &mut t, None).is_none());
        t.grid_mut()[point].c = 'x';
        assert!(result.apply_click(&cell, 4, &owner, &mut t, None).is_none());
        assert!(t.selection.is_none());
    }

    #[test]
    fn blank_rows_a_shell_pushes_off_screen_at_startup_need_no_scrollbar() {
        let mut t = Term::new(Config::default(), &Size(2, 3), VoidListener);
        let all = Line(0)..Line(3);
        t.grid_mut().scroll_up(&all, 2);
        assert_eq!((t.grid().history_size(), content_history(&t)), (2, 0));
        t.grid_mut()[Line(0)][Column(0)].c = 'a';
        t.grid_mut().scroll_up(&all, 1);
        t.grid_mut().scroll_up(&all, 1);
        // Blank rows after real output still count: the user may scroll back to them.
        assert_eq!((t.grid().history_size(), content_history(&t)), (4, 2));
    }
}
