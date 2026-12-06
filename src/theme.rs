//! Shared palette: a graphite frame, floating panels and one iris accent.

/// Window frame and project rail.
pub const FRAME: u32 = 0x0c0c0f;
/// Floating panels, the terminal grid, documents and diffs.
pub const PANEL: u32 = 0x141519;
/// Hover fills, chips, inputs and nested cards.
pub const RAISED: u32 = 0x1b1c21;
/// Selected rows, tabs and segments.
pub const SELECTED: u32 = 0x26272e;
/// Panel borders and hairline dividers.
pub const LINE: u32 = 0x232429;
/// Keyboard focus fill.
pub const FOCUS: u32 = 0x353049;
pub const TEXT: u32 = 0xededf1;
pub const MUTED: u32 = 0x9d9eaa;
pub const FAINT: u32 = 0x6c6d78;
pub const ACCENT: u32 = 0xb8aaef;
pub const ACCENT_HOVER: u32 = 0xcbbff7;
/// Accent-tinted fill for selections that carry the accent text color.
pub const ACCENT_SOFT: u32 = 0x2a2639;
/// Git status tints shared by the file tree and the Git panel.
pub const GIT_ADDED: u32 = 0x7fc99a;
pub const GIT_MODIFIED: u32 = 0xe2c08d;
pub const GIT_DELETED: u32 = 0xf0857a;
pub const GIT_RENAMED: u32 = 0x7fb6f0;
pub const GIT_CONFLICT: u32 = 0xd78bdf;

/// The tint and badge letter for a Git status code.
pub fn git_status(code: char) -> (u32, char) {
    match code {
        '?' => (GIT_ADDED, 'U'),
        'A' => (GIT_ADDED, 'A'),
        'D' => (GIT_DELETED, 'D'),
        'R' => (GIT_RENAMED, 'R'),
        'C' => (GIT_RENAMED, 'C'),
        'U' => (GIT_CONFLICT, '!'),
        _ => (GIT_MODIFIED, 'M'),
    }
}
pub const UI_FONT: &str = "Inter";
/// Inter 4.1 (SIL OFL 1.1, assets/fonts/LICENSE.txt), embedded so the window never depends on an installed copy.
pub const UI_FONT_FILES: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    include_bytes!("../assets/fonts/Inter-Bold.ttf"),
];
