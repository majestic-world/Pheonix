//! Application appearance. Render helpers read immutable palettes on GPUI's UI thread;
//! a terminal paint takes one reference for the whole grid.
use gpui::{App, SharedString, px, rgb, rgba};
use gpui_kit::component::{Theme, ThemeMode, scroll::ScrollbarMode};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, rc::Rc, sync::Arc};

/// GPUI's editor and diff views use the mono slot, independent of the UI slot.
pub(crate) fn set_app_font(theme: &mut Theme, family: SharedString) {
    theme.mono_font_family = family.clone();
    theme.font_family = family;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppearanceTheme {
    PhoenixDark,
    PhoenixLight,
    HighContrast,
    Atlantic,
    #[default]
    #[serde(alias = "grove")]
    Graphite,
    #[serde(alias = "ember")]
    DeepBlue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Palette {
    pub frame: u32,
    pub panel: u32,
    pub raised: u32,
    pub selected: u32,
    pub line: u32,
    pub focus: u32,
    pub text: u32,
    pub muted: u32,
    pub faint: u32,
    /// Solid primary control surface, hover surface and their shared label color.
    pub primary: u32,
    pub primary_hover: u32,
    pub primary_foreground: u32,
    button_text_override: Option<u32>,
    /// Accent ink for text and icons on the theme's surfaces (not a button fill).
    pub accent: u32,
    pub accent_hover: u32,
    pub accent_soft: u32,
    pub git_added: u32,
    pub git_modified: u32,
    pub git_deleted: u32,
    pub git_renamed: u32,
    pub git_conflict: u32,
    pub warning: u32,
    pub warning_fill: u32,
    pub warning_border: u32,
    pub danger_fill: u32,
    pub danger_hover: u32,
    pub danger_badge: u32,
    pub danger_ink: u32,
    pub unpushed: u32,
    pub commit_pushed: u32,
    pub commit_unpushed: u32,
    pub compare: u32,
    pub input: u32,
    pub ring: u32,
    pub composer_border: u32,
    pub selected_hover: u32,
    pub graph_line: u32,
    pub rail_dot: u32,
    pub scrim: u32,
    pub track: u32,
    pub thumb: u32,
    pub tick_on: u32,
    pub tick_off: u32,
    pub effort_border: u32,
    pub terminal_text: u32,
    pub cursor: u32,
    pub cursor_text: u32,
    pub selection: u32,
    pub ansi: [u32; 16],
    pub light: bool,
}

const DARK: Palette = Palette {
    frame: 0x0c0c0f, panel: 0x141519, raised: 0x1b1c21, selected: 0x26272e,
    line: 0x232429, focus: 0x353049, text: 0xededf1, muted: 0x9d9eaa, faint: 0x6c6d78,
    primary: 0xb8aaef, primary_hover: 0xcbbff7, primary_foreground: 0x141519,
    button_text_override: None,
    accent: 0xb8aaef, accent_hover: 0xcbbff7, accent_soft: 0x2a2639,
    git_added: 0x7fc99a, git_modified: 0xe2c08d, git_deleted: 0xf0857a,
    git_renamed: 0x7fb6f0, git_conflict: 0xd78bdf,
    warning: 0xeacb9e, warning_fill: 0x2b241c, warning_border: 0x3a2f22,
    danger_fill: 0xc94a3f, danger_hover: 0xd95b50, danger_badge: 0x3a1f1d,
    danger_ink: 0xf0907f, unpushed: 0xe8a35a, compare: 0x9bc6b4,
    commit_pushed: 0x77bafa, commit_unpushed: 0xb995f4,
    input: 0x2e2f37, ring: 0x4a4c58, composer_border: 0x33333b,
    selected_hover: 0x2f3038, graph_line: 0x3b3c48, rail_dot: 0x9496a8,
    scrim: 0x05050799,
    track: 0x42434b, thumb: 0xffffff, tick_on: 0x777880, tick_off: 0xa4a5ae,
    effort_border: 0x35363e, terminal_text: 0xe6e5eb, cursor: 0xd0c8ea,
    cursor_text: 0x16151b, selection: 0x4b4668, light: false,
    ansi: [
        0x15222c, 0xde797b, 0x83b69a, 0xe2c887, 0x8ab6df, 0xb59acb, 0x82c4c2, 0xd9e2e9,
        0x62798a, 0xff9699, 0xa0d6a7, 0xf1da98, 0xa3cdff, 0xd6b7ee, 0xa5e6e2, 0xffffff,
    ],
};

const LIGHT: Palette = harmonize(Palette {
    frame: 0xf0eff5, panel: 0xffffff, raised: 0xf5f4f9, selected: 0xe5e2ef,
    line: 0xcfcdd9, focus: 0xded8f1, text: 0x24212e, muted: 0x575264, faint: 0x6c6778,
    accent: 0x6346a4, accent_hover: 0x50328e, accent_soft: 0xece7f7,
    git_added: 0x206545, git_modified: 0x80560e, git_deleted: 0xa33841,
    git_renamed: 0x225b99, git_conflict: 0x8d3688,
    commit_pushed: 0x1f5b9f, commit_unpushed: 0x6942aa, light: true, ..DARK
});
const CONTRAST: Palette = harmonize(Palette {
    frame: 0x000000, panel: 0x080808, raised: 0x161616, selected: 0x333333,
    line: 0xb6b6b6, focus: 0x52441a, text: 0xffffff, muted: 0xeeeeee, faint: 0xc2c2c2,
    accent: 0xffd400, accent_hover: 0xffea78, accent_soft: 0x352e0a,
    git_added: 0x93f2ac, git_modified: 0xffda85, git_deleted: 0xff9a9a,
    git_renamed: 0x8ddaff, git_conflict: 0xffb0f2, ..DARK
});
const ATLANTIC: Palette = harmonize(Palette {
    frame: 0x0a1725, panel: 0x102437, raised: 0x193247, selected: 0x274459,
    line: 0x365567, focus: 0x255762, text: 0xe8f4fa, muted: 0xb0c6d4, faint: 0x90aabc,
    accent: 0x7be1d2, accent_hover: 0xa5f2e7, accent_soft: 0x183d48,
    git_added: 0x8ad7a6, git_modified: 0xf2c682, git_deleted: 0xff9a96,
    git_renamed: 0x8fcaf9, git_conflict: 0xe8a7e4, ..DARK
});
// Neutral graphite: a #2a2a2a frame around #171717 panels, with a soft white accent.
const GRAPHITE: Palette = harmonize(Palette {
    frame: 0x2a2a2a, panel: 0x171717, raised: 0x222222, selected: 0x333333,
    line: 0x333333, focus: 0x3a3a3a, text: 0xe6e6e6, muted: 0xb3b3b3, faint: 0x8c8c8c,
    accent: 0xd9d9d9, accent_hover: 0xf2f2f2, accent_soft: 0x2c2c2c,
    git_added: 0x82d99f, git_modified: 0xded47e, git_deleted: 0xf29d79,
    git_renamed: 0x80bbff, git_conflict: 0xb38cff, ..DARK
});
// Workbench colors from the Deep Blue variant of yanfeixin.trae-themes.
const DEEP_BLUE: Palette = harmonize(Palette {
    frame: 0x252a38, panel: 0x171b26, raised: 0x282b3a, selected: 0x343b4d,
    line: 0x343b4d, focus: 0x343b4d, text: 0xe0e3ee, muted: 0xb4bfd4, faint: 0x909db7,
    accent: 0x6caddf, accent_hover: 0x94c6ec, accent_soft: 0x233448,
    git_added: 0x82d99f, git_modified: 0xded47e, git_deleted: 0xf29d79,
    git_renamed: 0x80bbff, git_conflict: 0xb38cff, ..DARK
});

const fn blend(a: u32, b: u32, percent: u32) -> u32 {
    const fn channel(a: u32, b: u32, percent: u32, shift: u32) -> u32 {
        (((a >> shift & 255) * (100 - percent) + (b >> shift & 255) * percent) / 100) << shift
    }
    channel(a, b, percent, 16) | channel(a, b, percent, 8) | channel(a, b, percent, 0)
}

/// Derive the subsidiary control, status and terminal colors once at compile time.
const fn harmonize(mut p: Palette) -> Palette {
    p.primary = p.accent;
    p.primary_hover = p.accent_hover;
    p.primary_foreground = p.panel;
    p.warning = p.git_modified;
    p.warning_fill = blend(p.panel, p.warning, 9);
    p.warning_border = blend(p.panel, p.warning, 42);
    p.danger_fill = if p.light { p.git_deleted } else { blend(0x6c161e, p.git_deleted, 28) };
    p.danger_hover = blend(p.danger_fill, 0x000000, 12);
    p.danger_badge = blend(p.panel, p.git_deleted, 14);
    p.danger_ink = p.git_deleted;
    p.unpushed = p.warning;
    p.compare = p.git_added;
    p.input = p.line;
    p.ring = p.accent;
    p.composer_border = p.line;
    p.selected_hover = p.focus;
    p.graph_line = p.line;
    p.rail_dot = p.muted;
    p.scrim = if p.light { p.text << 8 | 0x70 } else { 0x000000b0 };
    p.track = p.line;
    p.thumb = p.text;
    p.tick_on = p.panel;
    p.tick_off = p.text;
    p.effort_border = p.line;
    p.terminal_text = p.text;
    p.cursor = p.accent;
    p.cursor_text = p.panel;
    p.selection = blend(p.panel, p.accent, 22);
    let cyan = blend(p.git_added, p.git_renamed, 50);
    // Keep black/white distinguishable when programs use them as explicit backgrounds.
    p.ansi = [
        if p.light { 0x27282c } else { p.frame }, p.git_deleted, p.git_added, p.git_modified,
        p.git_renamed, p.git_conflict, cyan, if p.light { 0xc3c2bd } else { p.muted },
        p.faint, blend(p.git_deleted, p.text, 18), blend(p.git_added, p.text, 18),
        blend(p.git_modified, p.text, 18), blend(p.git_renamed, p.text, 18),
        blend(p.git_conflict, p.text, 18), blend(cyan, p.text, 18),
        if p.light { 0xefeeeb } else { p.text },
    ];
    p
}

fn luminance(rgb: u32) -> f64 {
    let channel = |shift: u32| {
        let v = f64::from(rgb >> shift & 255) / 255.;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
}

fn contrast_ratio(a: f64, b: f64) -> f64 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

impl Palette {
    pub fn button_text(&self) -> u32 {
        self.button_text_override.unwrap_or(self.primary_foreground)
    }

    fn set_primary(&mut self, primary: u32) {
        const WHITE: u32 = 0xffffff;
        const MIN_CONTRAST: f64 = 4.5;

        self.primary = primary;
        let lum = luminance(primary);
        self.primary_foreground = if contrast_ratio(lum, 0.) >= contrast_ratio(lum, 1.) { 0 } else { WHITE };
        // Prefer a visible hover change even at pure white or black. If that
        // would hurt label contrast, move away from the label color instead.
        let hover = blend(primary, if lum > 0.5 { 0 } else { WHITE }, 15);
        self.primary_hover = if contrast_ratio(luminance(hover), luminance(self.primary_foreground)) >= MIN_CONTRAST {
            hover
        } else {
            blend(primary, WHITE ^ self.primary_foreground, 15)
        };

        self.accent_soft = blend(self.panel, primary, 10);
        self.focus = blend(self.panel, primary, 16);
        self.selected_hover = self.focus;
        // The selected surface or tinted focus background is the toughest
        // case on each theme. Keep the exact ink when it already works;
        // otherwise find the smallest mix toward black/white that passes.
        let (extreme, surface) = if self.light {
            (0, luminance(self.selected).min(luminance(self.focus)).min(luminance(self.accent_soft)))
        } else {
            (WHITE, luminance(self.selected).max(luminance(self.focus)).max(luminance(self.accent_soft)))
        };
        self.accent = if contrast_ratio(lum, surface) >= MIN_CONTRAST {
            primary
        } else {
            let (mut low, mut high) = (0, 100);
            while high - low > 1 {
                let mid = (low + high) / 2;
                if contrast_ratio(luminance(blend(primary, extreme, mid)), surface) >= MIN_CONTRAST {
                    high = mid;
                } else {
                    low = mid;
                }
            }
            blend(primary, extreme, high)
        };
        self.accent_hover = if contrast_ratio(luminance(self.primary_hover), surface) >= MIN_CONTRAST {
            self.primary_hover
        } else {
            blend(self.accent, extreme, 18)
        };
        self.ring = self.accent;
        self.cursor = self.accent;
        self.cursor_text = self.panel;
        self.selection = blend(self.panel, self.accent, 22);
    }
}

thread_local! { static ACTIVE: RefCell<Rc<Palette>> = RefCell::new(Rc::new(DARK)); }

pub fn palette() -> Rc<Palette> {
    ACTIVE.with_borrow(Rc::clone)
}

impl AppearanceTheme {
    pub const ALL: [Self; 6] = [
        Self::PhoenixDark, Self::PhoenixLight, Self::HighContrast,
        Self::Atlantic, Self::Graphite, Self::DeepBlue,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::PhoenixDark => "Phoenix Escuro",
            Self::PhoenixLight => "Phoenix Claro",
            Self::HighContrast => "Alto contraste",
            Self::Atlantic => "Atlântico",
            Self::Graphite => "Grafite",
            Self::DeepBlue => "Deep Blue",
        }
    }

    pub fn colors(self) -> &'static Palette {
        match self {
            Self::PhoenixDark => &DARK,
            Self::PhoenixLight => &LIGHT,
            Self::HighContrast => &CONTRAST,
            Self::Atlantic => &ATLANTIC,
            Self::Graphite => &GRAPHITE,
            Self::DeepBlue => &DEEP_BLUE,
        }
    }

    pub fn preview(self) -> [u32; 4] {
        let p = self.colors();
        [p.frame, p.panel, p.accent, p.muted]
    }

    fn activate(self, accent: Option<u32>, button_text: Option<u32>) -> Rc<Palette> {
        ACTIVE.with_borrow_mut(|active| {
            let p = Rc::make_mut(active);
            p.clone_from(self.colors());
            if let Some(primary) = accent {
                p.set_primary(primary);
            }
            p.button_text_override = button_text;
            Rc::clone(active)
        })
    }

    pub fn apply(self, accent: Option<u32>, button_text: Option<u32>, cx: &mut App) {
        let p = self.activate(accent, button_text);
        let font = Theme::global(cx).font_family.clone();
        Theme::change(if p.light { ThemeMode::Light } else { ThemeMode::Dark }, None, cx);
        Theme::update(cx, |t| {
            set_app_font(t, font);
            t.radius = px(7.);
            t.focus_ring = false;
            // Scroll areas show their bar even while Windows hides scrollbars until hovered.
            t.scrollbar_mode = ScrollbarMode::Always;
            t.background = rgb(p.panel).into();
            t.foreground = rgb(p.text).into();
            t.muted = rgb(p.raised).into();
            t.muted_foreground = rgb(p.muted).into();
            t.border = rgb(p.line).into();
            t.input = rgb(p.input).into();
            // A translucent ring: still clear on focus, never a hard white edge on light accents.
            t.ring = rgba(p.ring << 8 | 0x8c).into();
            t.selection = rgba(p.accent << 8 | 0x38).into();
            t.popover = rgb(p.raised).into();
            t.popover_foreground = rgb(p.text).into();
            t.list_hover = rgb(p.raised).into();
            t.primary = rgb(p.primary).into();
            t.primary_foreground = rgb(p.primary_foreground).into();
            // With no override, Phoenix Escuro keeps the kit's stock dark controls.
            if self != Self::PhoenixDark || accent.is_some() {
                t.accent = rgb(p.accent_soft).into();
                t.accent_foreground = rgb(p.accent).into();
                t.primary_active = rgb(p.primary_hover).into();
                t.primary_hover = rgb(p.primary_hover).into();
                t.button_primary = rgb(p.primary).into();
                t.button_primary_hover = rgb(p.primary_hover).into();
                t.button_primary_active = rgb(p.primary_hover).into();
                t.list_active_border = rgb(p.accent).into();
                t.list_highlight_foreground = rgb(p.accent).into();
                t.caret = rgb(p.cursor).into();
                t.link = rgb(p.accent).into();
                t.link_hover = rgb(p.accent_hover).into();
                t.link_active = rgb(p.accent_hover).into();
                let highlight = Arc::make_mut(&mut t.highlight_theme);
                highlight.style.editor_active_line_number = Some(rgb(p.accent).into());
            }
            if self != Self::PhoenixDark || accent.is_some() || button_text.is_some() {
                t.button_primary_foreground = rgb(p.button_text()).into();
            }
            if accent.is_some() {
                t.progress_bar = rgb(p.primary).into();
                t.slider_bar = rgb(p.primary).into();
                t.sidebar_primary = rgb(p.primary).into();
                t.sidebar_primary_foreground = rgb(p.primary_foreground).into();
                t.drag_border = rgb(p.accent).into();
                t.table_active_border = rgb(p.accent).into();
            }
            if self != Self::PhoenixDark {
                t.button = rgb(p.raised).into();
                t.button_hover = rgb(p.selected).into();
                t.button_active = rgb(p.focus).into();
                t.button_foreground = rgb(p.text).into();
                t.colors.list = rgb(p.panel).into();
                t.list_active = rgb(p.selected).into();
                t.success = rgb(p.git_added).into();
                t.danger = rgb(p.git_deleted).into();
                t.warning = rgb(p.warning).into();
                t.info = rgb(p.git_renamed).into();
                let highlight = Arc::make_mut(&mut t.highlight_theme);
                highlight.style.editor_background = Some(rgb(p.panel).into());
                highlight.style.editor_gutter_background = Some(rgb(p.panel).into());
                highlight.style.editor_foreground = Some(rgb(p.text).into());
                highlight.style.editor_active_line = Some(rgb(p.raised).into());
                highlight.style.editor_line_number = Some(rgb(p.faint).into());
            }
        });
    }
}

/// The tint and badge letter for a Git status code.
pub fn git_status(code: char) -> (u32, char) {
    let p = palette();
    match code {
        '?' => (p.git_added, 'U'),
        'A' => (p.git_added, 'A'),
        'D' => (p.git_deleted, 'D'),
        'R' => (p.git_renamed, 'R'),
        'C' => (p.git_renamed, 'C'),
        'U' => (p.git_conflict, '!'),
        _ => (p.git_modified, 'M'),
    }
}

#[cfg(test)]
mod tests {
    use super::{AppearanceTheme, contrast_ratio, luminance, palette};
    use std::rc::Rc;

    fn contrast(a: u32, b: u32) -> f64 {
        contrast_ratio(luminance(a), luminance(b))
    }

    #[test]
    fn legacy_ember_selection_migrates_to_deep_blue() {
        let theme: AppearanceTheme = serde_json::from_str(r#""ember""#).unwrap();
        assert_eq!(theme, AppearanceTheme::DeepBlue);
        assert_eq!(serde_json::to_string(&theme).unwrap(), r#""deep_blue""#);
    }

    #[test]
    fn control_labels_commit_subjects_and_terminal_text_remain_legible() {
        for theme in AppearanceTheme::ALL {
            let p = theme.colors();
            for (fg, bg) in [
                (p.muted, p.raised), (p.accent, p.accent_soft), (p.panel, p.accent),
                (p.text, p.focus), (p.terminal_text, p.panel), (p.cursor_text, p.cursor),
                (p.terminal_text, p.selection), (p.warning, p.warning_fill),
                (p.commit_pushed, p.panel), (p.commit_pushed, p.raised),
                (p.commit_unpushed, p.panel), (p.commit_unpushed, p.raised),
            ] {
                assert!(contrast(fg, bg) >= 4.5, "{theme:?}: #{fg:06x} on #{bg:06x}");
            }
        }
    }

    #[test]
    fn custom_primary_keeps_exact_fill_and_readable_controls() {
        for theme in AppearanceTheme::ALL {
            for primary in [0, 0xffffff, 0x777777, 0x0000ff, 0xff0000, 0x00ff00] {
                let mut p = theme.colors().clone();
                p.set_primary(primary);
                assert_eq!(p.primary, primary);
                assert_ne!(p.primary_hover, primary);
                for bg in [primary, p.primary_hover] {
                    assert!(contrast(p.primary_foreground, bg) >= 4.5);
                }
                for bg in [p.frame, p.panel, p.raised, p.selected, p.focus, p.accent_soft] {
                    assert!(contrast(p.accent, bg) >= 4.5, "{theme:?}: #{primary:06x} on #{bg:06x}");
                    assert!(contrast(p.accent_hover, bg) >= 4.5);
                }
                assert!(contrast(p.terminal_text, p.selection) >= 4.5);
                assert!(contrast(p.cursor_text, p.cursor) >= 4.5);
                assert_eq!(p.ansi, theme.colors().ansi);
                assert_eq!(p.danger_fill, theme.colors().danger_fill);
            }
        }
    }

    #[test]
    fn white_on_orange_only_overrides_primary_button_labels() {
        let theme = AppearanceTheme::PhoenixLight;
        let orange = Some(0xee743d);
        let automatic = theme.activate(orange, None);
        let custom = theme.activate(orange, Some(0xffffff));
        assert_eq!(automatic.button_text(), 0);
        assert_eq!(custom.button_text(), 0xffffff);
        let mut expected = automatic.as_ref().clone();
        expected.button_text_override = Some(0xffffff);
        assert_eq!(custom.as_ref(), &expected);
        assert_eq!(theme.activate(orange, None), automatic);
    }

    #[test]
    fn reset_restores_the_selected_theme_without_retaining_custom_snapshots() {
        for theme in AppearanceTheme::ALL {
            theme.activate(Some(0x123456), None);
            let previous = palette();
            let weak = Rc::downgrade(&previous);
            theme.activate(None, None);
            assert_eq!(palette().as_ref(), theme.colors());
            assert_eq!(previous.primary, 0x123456);
            drop(previous);
            assert!(weak.upgrade().is_none());
        }
    }
}
