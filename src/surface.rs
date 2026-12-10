mod scrollbar;
mod wheel;

pub(super) use scrollbar::TerminalScrollbar;
pub(super) use wheel::WheelAccumulator;
use crate::{
    Phoenix, Size,
    panes::{DividerDrag, DividerGhost, Layout, Pane, Terminal},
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
use gpui_kit::component::tooltip::Tooltip;
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::size_of_val;
use std::ops::Range;
use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::{AsRawHandle, FromRawHandle}};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::{Arc, OnceLock};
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
    point: CellPoint,
    row: Arc<LinkRow>,
    group: usize,
}

impl LinkCell {
    fn new(pane: u64, point: CellPoint, row: Arc<LinkRow>) -> Self {
        // Within an unbroken word all cells have the same candidates. Location suffixes
        // and trailing punctuation can shrink a candidate, so split at those too.
        let mut group = point.column.0;
        let inside = |c| !delimiter(c) && !matches!(c, '.' | ':' | '\0');
        if inside(row.chars[group]) {
            while group > 0 && inside(row.chars[group - 1]) {
                group -= 1;
            }
        }
        Self { pane, point, row, group }
    }

    fn same_probe(&self, other: &Self) -> bool {
        self.group == other.group && Arc::ptr_eq(&self.row, &other.row)
    }

    fn matches<T>(&self, pane: u64, line: Line, t: &Term<T>) -> bool {
        self.pane == pane && self.point.line == line && self.row.chars.len() == t.columns()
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

impl Resolution {
    fn apply_click<T>(&self, cell: &LinkCell, pane: u64, t: &mut Term<T>) -> Option<&Link> {
        if !cell.matches(pane, cell.point.line, t) { return None; }
        if self.link.is_none() {
            t.selection = Some(Selection::new(SelectionType::Simple, cell.point, Side::Left));
        }
        self.link.as_ref()
    }
}

/// One filesystem job, one cached hit or miss, and independent pointer and click intents.
#[derive(Default)]
pub(super) struct TerminalLinks {
    hover: Option<LinkCell>,
    pointer: Point<Pixels>,
    click: Option<LinkCell>,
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
    fn highlighted_in(&self, pane: u64) -> Option<(Line, &Link)> {
        self.highlighted().filter(|_| self.hover.as_ref().is_some_and(|cell| cell.pane == pane))
    }

    fn next(&self) -> Option<(LinkCell, bool)> {
        if self.busy { return None; }
        if let Some(cell) = &self.click {
            return Some((cell.clone(), true));
        }
        let cell = self.hover.as_ref()?;
        self.cached(cell).is_none().then(|| (cell.clone(), false))
    }

    fn resolved_click(&mut self) -> Option<LinkCell> {
        if self.cached(self.click.as_ref()?)?.deferred { return None; }
        self.click.take()
    }

    fn finish(&mut self, cell: LinkCell, result: Resolution, current: bool, under_pointer: Option<CellPoint>) {
        self.busy = false;
        // Scrolling can leave this logical line intact in history but move a different
        // cell under the stationary mouse. Only hover follows the viewport.
        if self.hover.as_ref().is_some_and(|h| Some(h.point) != under_pointer) {
            self.hover = None;
        }
        let hover = self.hover.as_ref().is_some_and(|h| h.same_probe(&cell));
        let click = self.click.as_ref().is_some_and(|c| c.same_probe(&cell));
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

impl Phoenix {
    /// The active terminal's focused pane, and where its grid was last painted.
    fn focused_grid(&self) -> Option<(u64, Point<Pixels>)> {
        let pane = self.current_terminal()?.focused();
        Some((pane.id, pane.origin))
    }

    fn cell_at(&self, p: Point<Pixels>, t: &Term<crate::session::Replies>) -> CellPoint {
        let origin = self.focused_grid().map_or_else(Point::default, |(_, origin)| origin);
        alacritty_terminal::term::viewport_to_point(
            t.grid().display_offset(),
            viewport_cell(p, origin, self.advance, t.columns(), t.screen_lines()),
        )
    }

    fn link_point(&self, p: Point<Pixels>, t: &Term<crate::session::Replies>) -> Option<CellPoint> {
        let (_, origin) = self.focused_grid()?;
        let x = f32::from(p.x - origin.x);
        let y = f32::from(p.y - origin.y);
        (x >= 0. && y >= 0. && x < self.advance * t.columns() as f32 && y < HEIGHT * t.screen_lines() as f32)
            .then(|| self.cell_at(p, t))
    }

    fn link_cell(&self, p: Point<Pixels>) -> Option<LinkCell> {
        let (pane, _) = self.focused_grid()?;
        let t = self.session()?.grid.lock().unwrap();
        let point = self.link_point(p, &t)?;
        let links = &self.terminal_links;
        let known = [links.hover.as_ref(), links.click.as_ref(), links.cache.as_ref().map(|(key, _)| key)]
            .into_iter().flatten().find(|cell| cell.matches(pane, point.line, &t));
        if let Some(cell) = known && cell.point == point { return Some(cell.clone()); }
        let row = known.map_or_else(|| {
            let grid_row = &t.grid()[point.line];
            LinkRow::new((0..t.columns()).map(|i| grid_row[Column(i)].c))
        }, |cell| cell.row.clone());
        Some(LinkCell::new(pane, point, row))
    }

    pub(super) fn hover_link(&mut self, p: Point<Pixels>, held: bool, cx: &mut Context<Self>) {
        let before = self.terminal_links.highlighted().map(|(line, link)| (line, link.columns.start));
        self.terminal_links.pointer = p;
        let visible = !self.settings && !self.launcher_open;
        let pane = self.focused_grid().map(|(id, _)| id);
        if !visible || self.terminal_links.click.as_ref().is_some_and(|c| Some(c.pane) != pane) {
            self.terminal_links.click = None;
        }
        self.terminal_links.hover = (held && visible).then(|| self.link_cell(p)).flatten();
        if self.terminal_links.hover.is_none() && self.terminal_links.click.is_none() {
            self.terminal_links.cache = None;
        }
        self.resolve_terminal_links(cx);
        let after = self.terminal_links.highlighted().map(|(line, link)| (line, link.columns.start));
        if before != after {
            cx.notify();
        }
    }

    fn resolve_terminal_links(&mut self, cx: &mut Context<Self>) {
        if let Some(cell) = self.terminal_links.resolved_click() {
            self.apply_link_click(&cell, cx);
        }
        let Some((cell, click)) = self.terminal_links.next() else { return };
        self.terminal_links.busy = true;
        let base = self.directory.clone();
        let task = cx.background_spawn(async move {
            let result = resolve_at(&cell.row, cell.point.column.0, &base, click);
            (cell, result)
        });
        cx.spawn(async move |this, cx| {
            let (cell, result) = task.await;
            let _ = this.update(cx, |v, cx| {
                let pane = v.focused_grid().map_or(0, |(id, _)| id);
                let (current, under_pointer) = if let Some(session) = v.session().filter(|_| !v.settings && !v.launcher_open) {
                    let t = session.grid.lock().unwrap();
                    (cell.matches(pane, cell.point.line, &t), v.link_point(v.terminal_links.pointer, &t))
                } else {
                    (false, None)
                };
                let had_hover = v.terminal_links.hover.is_some();
                v.terminal_links.finish(cell, result, current, under_pointer);
                if (had_hover && v.terminal_links.hover.is_none()) || v.terminal_links.highlighted().is_some() {
                    cx.notify();
                }
                v.resolve_terminal_links(cx);
            });
        }).detach();
    }

    fn apply_link_click(&mut self, cell: &LinkCell, cx: &mut Context<Self>) {
        if self.settings || self.launcher_open { return; }
        let Some((pane, _)) = self.focused_grid() else { return };
        let Some(s) = self.session() else { return };
        let mut t = s.grid.lock().unwrap();
        let result = self.terminal_links.cached(cell).expect("resolved click");
        let Some(link) = result.apply_click(cell, pane, &mut t) else {
            cx.notify();
            return;
        };
        drop(t);
        if let Err(error) = crate::files::reveal(&link.path, !link.directory) {
            self.notice = format!("Não foi possível abrir {}: {error}", link.path.display());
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

    /// The terminal area of the active tab: its only pane, or its panes split side by side and
    /// stacked. Keys go to the focused pane.
    pub fn surface(&self, scale: f32, cx: &mut Context<Self>) -> Div {
        let content = match self.current_terminal() {
            Some(terminal) if terminal.split_count() > 1 => self.split_element(terminal, terminal.layout(), scale, cx),
            Some(terminal) => self.grid(terminal.focused().id, true, true, cx).into_any_element(),
            None => Empty.into_any_element(),
        };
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
            .flex_1()
            .min_h_0()
            .flex()
            .overflow_hidden()
            .when(self.terminal_links.highlighted().is_some(), |d| d.cursor(CursorStyle::PointingHand))
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, _, cx| {
                if cx.has_active_drag() || v.scrollbar_dragging() {
                    // A divider drag resizes panes; the window-wide listener drives the thumb.
                } else if e.pressed_button == Some(MouseButton::Left) {
                    v.terminal_links.pointer = e.position;
                    v.select_at(e.position, false, cx)
                } else {
                    v.hover_link(e.position, e.modifiers.control, cx);
                }
            }))
            .on_modifiers_changed(cx.listener(|v, e: &ModifiersChangedEvent, w, cx| {
                v.hover_link(w.mouse_position(), e.modifiers.control, cx);
            }))
            .child(content)
    }

    fn split_element(&self, terminal: &Terminal, layout: &Layout, scale: f32, cx: &mut Context<Self>) -> AnyElement {
        match layout {
            Layout::Pane(id) => match terminal.pane(*id) {
                Some(pane) => self.pane_frame(pane, *id == terminal.focused().id, scale, cx).into_any_element(),
                None => Empty.into_any_element(),
            },
            Layout::Split { id, axis, ratio, first, second } => {
                let split = *id;
                let horizontal = *axis == Axis::Horizontal;
                let leading = div()
                    .flex_none()
                    .flex()
                    .min_w_0()
                    .min_h_0()
                    .when(horizontal, |d| d.h_full().w(relative(*ratio)))
                    .when(!horizontal, |d| d.w_full().h(relative(*ratio)))
                    .child(self.split_element(terminal, first, scale, cx));
                let trailing = div()
                    .flex_1()
                    .flex()
                    .min_w_0()
                    .min_h_0()
                    .child(self.split_element(terminal, second, scale, cx));
                let divider = div()
                    .id(("pane-divider", split as usize))
                    .flex_none()
                    .when(horizontal, |d| d.w(px(6.)).h_full().cursor(CursorStyle::ResizeLeftRight))
                    .when(!horizontal, |d| d.h(px(6.)).w_full().cursor(CursorStyle::ResizeUpDown))
                    .on_drag(DividerDrag { split }, |_, _, _, cx| cx.new(|_| DividerGhost));
                div()
                    .size_full()
                    .flex()
                    .when(!horizontal, |d| d.flex_col())
                    .min_w_0()
                    .min_h_0()
                    .on_drag_move(cx.listener(move |v, e: &DragMoveEvent<DividerDrag>, _, cx| {
                        if e.drag(cx).split != split { return; }
                        let (b, p) = (e.bounds, e.event.position);
                        let ratio = if horizontal {
                            (p.x - b.origin.x) / b.size.width
                        } else {
                            (p.y - b.origin.y) / b.size.height
                        };
                        v.resize_split(split, ratio, cx);
                    }))
                    .child(leading)
                    .child(divider)
                    .child(trailing)
                    .into_any_element()
            }
        }
    }

    /// A pane among others: a header naming its program, with its split and close buttons,
    /// over its grid. The focused pane is outlined in the accent color.
    fn pane_frame(&self, pane: &Pane, focused: bool, scale: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let id = pane.id;
        let p = palette();
        let logo = if pane.tool == crate::run::TAB {
            svg().path("icons/play.svg").size(px(13.)).flex_none().text_color(rgb(p.muted)).into_any_element()
        } else {
            crate::chrome::agent_logo(pane.tool, 13., scale).into_any_element()
        };
        let button = |name: &'static str, label: &'static str, path: &'static str| {
            div()
                .id((name, id as usize))
                .role(Role::Button)
                .aria_label(label)
                .tab_index(0)
                .size(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(4.))
                .cursor_pointer()
                .hover(|d| d.bg(rgb(p.line)))
                .focus_visible(|d| d.bg(rgb(p.focus)))
                .tooltip(move |w, cx| Tooltip::new(label).build(w, cx))
                .child(svg().path(path).size(px(13.)).text_color(rgb(p.muted)))
        };
        // Focus reads in the header alone, like the selected tab: a lit header and title,
        // while the other panes fade their header back into the panel.
        let header = div()
            .h(px(26.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(8.))
            .pr(px(3.))
            .text_size(px(12.))
            .border_b_1()
            .border_color(rgb(p.line))
            .bg(rgb(if focused { p.selected } else { p.panel }))
            .on_mouse_down(MouseButton::Left, cx.listener(move |v, _, w, cx| v.focus_pane(id, w, cx)))
            .child(div().flex_none().flex().when(!focused, |d| d.opacity(0.5)).child(logo))
            .child(div().min_w_0().truncate().text_color(rgb(if focused { p.text } else { p.faint })).child(pane.tool))
            .child(div().flex_none().text_color(rgb(p.faint)).child(format!("#{id}")))
            .when(!pane.session.running(), |d| d.child(div().flex_none().text_color(rgb(p.faint)).child("encerrada")))
            .child(div().flex_1())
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
            .child(div().flex_1().min_h_0().flex().p(px(4.)).child(self.grid(id, focused, false, cx)))
    }

    /// The cells of pane `id`. `single` when it fills the tab, so new tabs open at its size.
    fn grid(&self, id: u64, focused: bool, single: bool, cx: &mut Context<Self>) -> Div {
        let view = cx.entity();
        let focus = self.focus.clone();
        div()
            .size_full()
            .on_scroll(cx.listener(move |v, e: &ScrollEvent, w, cx| v.scroll_terminal(id, e, w, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, e: &MouseDownEvent, w, cx| {
                    v.focus_pane(id, w, cx);
                    if v.press_scrollbar(e.position, cx) {
                        return;
                    }
                    // Ctrl+click opens a path in File Explorer, as Windows Terminal opens links.
                    v.terminal_links.click = None;
                    v.terminal_links.pointer = e.position;
                    if e.modifiers.control && let Some(cell) = v.link_cell(e.position) {
                        v.terminal_links.hover = Some(cell.clone());
                        v.terminal_links.click = Some(cell);
                        v.resolve_terminal_links(cx);
                        return;
                    }
                    v.select_at(e.position, true, cx)
                }),
            )
            .child(
                canvas(
                    |_, _, _| (),
                    move |b, _, w, cx| {
                        if focused {
                            w.handle_input(&focus, ElementInputHandler::new(b, view.clone()), cx);
                            // Window-wide, so the thumb follows the pointer outside the terminal too.
                            let drag = view.clone();
                            w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                                if phase != DispatchPhase::Bubble { return; }
                                drag.update(cx, |v, cx| {
                                    if !v.scrollbar_dragging() { return; }
                                    if e.pressed_button == Some(MouseButton::Left) {
                                        v.drag_scrollbar(e.position, cx);
                                    } else {
                                        v.release_scrollbar();
                                    }
                                });
                            });
                            let release = view.clone();
                            w.on_mouse_event(move |e: &MouseUpEvent, phase, _, cx| {
                                if phase == DispatchPhase::Bubble && e.button == MouseButton::Left {
                                    release.update(cx, |v, _| v.release_scrollbar());
                                }
                            });
                        }
                        view.update(cx, |v, cx| v.paint_pane(id, single, b, w, cx));
                    },
                )
                .size_full(),
            )
    }

    fn paint_pane(&mut self, id: u64, single: bool, b: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
        let fs = px(15.);
        let cw = w.text_system().layout_width(w.text_system().resolve_font(&font(FACE)), fs, 'M');
        self.advance = cw.into();
        let cols = ((b.size.width - px(scrollbar::GUTTER)) / cw).floor().max(2.) as usize;
        let rows = (b.size.height / px(HEIGHT)).floor().max(2.) as usize;
        let size = Size(cols, rows);
        if single {
            self.size = size;
        }
        let Some(pane) = pane_in(&mut self.tabs, self.active, id) else { return };
        pane.origin = b.origin;
        pane.scrollbar.hide();
        if (cols, rows) != (pane.size.0, pane.size.1) {
            if let Err(e) = pane.session.resize(size) {
                self.notice = e.to_string();
                return;
            }
            pane.size = size;
        }
        let mut frame = std::mem::take(&mut self.terminal_frame);
        frame.clear();
        // Copy the visible cells and release the grid at once: the reader
        // thread parses program output under the same lock.
        let (offset, selection, cursor, term_colors, screen, history) = {
            let t = pane.session.grid.lock().unwrap();
            let content = t.renderable_content();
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
        let highlighted = self.terminal_links.highlighted_in(id);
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
    }
}

#[cfg(test)]
mod tests {
    use super::{CellPoint, Color, Colors, Column, Line, Link, LinkCell, LinkRow, NamedColor, Path, Resolution,
        Rgb, Side, Size, Term, TerminalLinks, cell_colors, color, content_history, local_drive, resolve_at, select_link};
    use alacritty_terminal::{event::VoidListener, grid::{Dimensions, Scroll}, term::{Config, viewport_to_point}};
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
        let job = LinkCell::new(7, point(0, 0), row.clone());
        let click = LinkCell::new(7, point(0, 1), row);
        let moved = LinkCell::new(7, point(1, 2), LinkRow::new([' '; 3]));
        for hit in [true, false] {
            let mut links = TerminalLinks {
                click: Some(click.clone()), hover: Some(moved.clone()), busy: true, ..Default::default()
            };
            let result = Resolution { link: hit.then(|| Link {
                columns: 0..3, path: "abc".into(), directory: false,
            }), deferred: false };
            links.finish(job.clone(), result, job.matches(7, job.point.line, &t), Some(moved.point));
            let clicked = links.resolved_click().unwrap();
            let open = links.cached(&clicked).unwrap().apply_click(&clicked, 7, &mut t);
            if hit {
                assert_eq!(open.unwrap().path, Path::new("abc"));
                assert!(t.selection.is_none());
            } else {
                assert!(open.is_none());
                let mut selection = t.selection.take().unwrap();
                selection.update(point(0, 2), Side::Right);
                assert_eq!(selection.to_range(&t).unwrap().start, point(0, 1));
            }
            assert_eq!(links.next().unwrap().0.point, moved.point);
        }
        let mut links = TerminalLinks { click: Some(click.clone()), hover: Some(moved.clone()), ..Default::default() };
        links.finish(job, Resolution { link: None, deferred: true }, true, Some(moved.point));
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
        let cell = LinkCell::new(4, point, LinkRow::new(['a', ' ']));
        let mut links = TerminalLinks { hover: Some(cell.clone()), click: Some(cell.clone()), ..Default::default() };
        t.scroll_display(Scroll::Bottom);
        let now = viewport_to_point(t.grid().display_offset(), mouse);
        assert_ne!(now, point);
        let result = Resolution { link: Some(Link { columns: 0..1, path: "a".into(), directory: false }), deferred: false };
        links.finish(cell.clone(), result, cell.matches(4, point.line, &t), Some(now));
        assert!(links.highlighted().is_none());
        let click = links.resolved_click().unwrap();
        let link = links.cached(&click).unwrap().apply_click(&click, 4, &mut t).unwrap();
        assert_eq!(link.path, Path::new("a"));
    }

    #[test]
    fn recycled_rows_and_other_sessions_never_apply_a_resolved_click() {
        let mut t = Term::new(Config::default(), &Size(2, 2), VoidListener);
        let point = CellPoint::new(Line(0), Column(1));
        let cell = LinkCell::new(4, point, LinkRow::new([' '; 2]));
        let result = Resolution { link: Some(Link { columns: 0..2, path: "old".into(), directory: false }), deferred: false };
        assert!(result.apply_click(&cell, 5, &mut t).is_none());
        t.grid_mut()[point].c = 'x';
        assert!(result.apply_click(&cell, 4, &mut t).is_none());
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
