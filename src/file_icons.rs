use crate::theme::palette;
use gpui::{AnyElement, App, Global, Image, ImageFormat, Img, IntoElement, ObjectFit, Styled, StyledImage, img, px, rgb, svg};
use gpui_kit::component::{Icon, IconName};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    cell::RefCell,
    collections::HashMap,
    hash::{Hash, Hasher},
    io::Write,
    path::Path,
    sync::{Arc, LazyLock},
};

type Id = usize;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Style {
    #[default]
    ByType,
    Classic,
}

impl Global for Style {}

pub(crate) enum FilePlace<'a> {
    Tree { selected: bool, ignored: bool },
    Tab,
    Document,
    Git { tint: u32, root: Option<&'a Path> },
}

const PACK: &str = include_str!("../assets/file-icons/icons.svgpack");
static CATALOG: LazyLock<Catalog<'static>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/file-icons/catalog.json"))
        .expect("valid bundled file icon catalog")
});
thread_local! {
    static IMAGES: RefCell<HashMap<(Id, u32), Arc<Image>>> = RefCell::default();
}

/// Keys borrow both the embedded JSON strings and the caller's basename or suffix.
/// Fold only during lookup, so even mixed-case names need no temporary string.
#[derive(Clone, Copy, Deserialize, Eq)]
#[serde(from = "&'a str")]
struct Name<'a> {
    parent: &'a str,
    base: &'a str,
}

impl<'a> From<&'a str> for Name<'a> {
    fn from(key: &'a str) -> Self {
        let (parent, base) = key.rsplit_once('/').unwrap_or(("", key));
        Self { parent, base }
    }
}

fn path_names<'a>(path: &'a Path, root: Option<&'a Path>) -> (Cow<'a, str>, Cow<'a, str>) {
    let component = |p: &'a Path| p.file_name().unwrap_or_default().to_string_lossy();
    // A repository-relative top-level path has an empty parent.
    let parent = path.parent().and_then(|p| if p.as_os_str().is_empty() { root } else { Some(p) });
    (parent.map_or(Cow::Borrowed(""), component), component(path))
}

fn folded(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars().flat_map(char::to_lowercase)
}

impl PartialEq for Name<'_> {
    fn eq(&self, other: &Self) -> bool {
        let equal = |a: &str, b: &str| a.eq_ignore_ascii_case(b) || folded(a).eq(folded(b));
        equal(self.parent, other.parent) && equal(self.base, other.base)
    }
}

impl Hash for Name<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        for part in [self.parent, self.base] {
            if part.is_ascii() {
                for byte in part.bytes() {
                    state.write_u8(byte.to_ascii_lowercase());
                }
            } else {
                for ch in folded(part) {
                    for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
                        state.write_u8(byte);
                    }
                }
            }
            state.write_u8(0xff);
        }
    }
}

#[derive(Deserialize)]
struct Catalog<'a> {
    icons: Vec<[usize; 2]>,
    #[serde(borrow)]
    files: HashMap<Name<'a>, Id>,
    #[serde(borrow)]
    extensions: HashMap<Name<'a>, Id>,
    #[serde(borrow)]
    folders: HashMap<Name<'a>, [Id; 2]>,
    file: Id,
    folder: [Id; 2],
    light: HashMap<Id, Id>,
}

impl Catalog<'_> {
    fn association<'a, V>(map: &'a HashMap<Name<'_>, V>, name: Name<'a>) -> Option<&'a V> {
        if !name.parent.is_empty() {
            if let Some(value) = map.get(&name) {
                return Some(value);
            }
        }
        map.get(&Name { parent: "", ..name })
    }

    fn file_id(&self, path: impl AsRef<Path>, root: Option<&Path>) -> Id {
        let (parent, base) = path_names(path.as_ref(), root);
        let name = Name { parent: &parent, base: &base };
        if let Some(&id) = Self::association(&self.files, name) {
            return id;
        }
        // Each successive dot removes one component, from longest suffix to shortest.
        for (dot, _) in name.base.match_indices('.') {
            if let Some(&id) = self.extensions.get(&Name::from(&name.base[dot + 1..])) {
                return id;
            }
        }
        self.file
    }

    fn folder_id(&self, path: impl AsRef<Path>, open: bool) -> Id {
        let (parent, base) = path_names(path.as_ref(), None);
        Self::association(&self.folders, Name { parent: &parent, base: &base }).unwrap_or(&self.folder)[usize::from(open)]
    }

    fn themed_id(&self, id: Id, light: bool) -> Id {
        if light {
            self.light.get(&id).copied().unwrap_or(id)
        } else {
            id
        }
    }
}

fn image(id: Id, size: f32, scale: f32) -> Arc<Image> {
    let device = (size * scale).round().max(1.) as u32;
    IMAGES.with_borrow_mut(|cache| {
        cache.entry((id, device)).or_insert_with(|| {
            let [offset, len] = CATALOG.icons[id];
            let svg = &PACK[offset..offset + len];
            // GPUI decodes ImageFormat::Svg at 1.0 with its smoothing multiplier applied.
            let intrinsic = device as f32 / gpui::SMOOTH_SVG_SCALE_FACTOR;
            let root = svg.find("<svg").expect("bundled SVG root") + "<svg".len();
            let mut bytes = Vec::with_capacity(len + 40);
            bytes.extend_from_slice(&svg.as_bytes()[..root]);
            write!(bytes, " width=\"{intrinsic}\" height=\"{intrinsic}\"").unwrap();
            bytes.extend_from_slice(&svg.as_bytes()[root..]);
            Arc::new(Image::from_bytes(ImageFormat::Svg, bytes))
        }).clone()
    })
}

fn render(id: Id, size: f32, scale: f32, ignored: bool) -> Img {
    img(image(CATALOG.themed_id(id, palette().light), size, scale))
        .size(px(size))
        .flex_none()
        .object_fit(ObjectFit::Contain)
        .grayscale(ignored)
        .opacity(if ignored { 0.55 } else { 1.0 })
}

pub(crate) fn file(path: &Path, place: FilePlace<'_>, scale: f32, cx: &App) -> AnyElement {
    if cx.try_global::<Style>() != Some(&Style::Classic) {
        let ignored = matches!(place, FilePlace::Tree { ignored: true, .. });
        let root = if let FilePlace::Git { root, .. } = place { root } else { None };
        return render(CATALOG.file_id(path, root), 16., scale, ignored).into_any_element();
    }
    let p = palette();
    let (size, color) = match place {
        FilePlace::Tree { selected, ignored } => (15., if ignored { p.faint } else if selected { p.text } else { p.muted }),
        FilePlace::Tab => return svg().path("icons/file-text.svg").size(px(14.)).text_color(rgb(p.accent)).into_any_element(),
        FilePlace::Document => (14., p.muted),
        FilePlace::Git { tint, .. } => (14., tint),
    };
    Icon::new(IconName::File).size(px(size)).text_color(rgb(color)).into_any_element()
}

pub(crate) fn folder(path: &Path, open: bool, ignored: bool, scale: f32, cx: &App) -> AnyElement {
    if cx.try_global::<Style>() != Some(&Style::Classic) {
        return render(CATALOG.folder_id(path, open), 16., scale, ignored).into_any_element();
    }
    Icon::new(if open { IconName::FolderOpen } else { IconName::FolderClosed })
        .size(px(15.)).text_color(rgb(if ignored { palette().faint } else { palette().accent }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::usvg::roxmltree::Document;
    #[cfg(windows)]
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};

    fn catalog() -> Catalog<'static> {
        serde_json::from_str(
            r#"{
            "icons": [], "file": 0, "folder": [1,2], "light": {"6":10},
            "files": {".gitignore":3, "reserved.d.ts":4},
            "extensions": {"ts":5, "d.ts":6, "client.d.ts":7},
            "folders": {"src":[8,9]}
        }"#,
        )
        .unwrap()
    }

    #[test]
    fn exact_names_then_longest_suffix_then_default() {
        let catalog = catalog();
        for (name, expected) in [
            (".GiTiGnOrE", 3),
            ("RESERVED.d.ts", 4),
            ("api.CLIENT.D.TS", 7),
            ("api.v2.D.TS", 6),
            ("café.Ts", 5),
            ("api.d.unknown", 0),
            ("ts", 0),
            ("api.", 0),
            (".unlisted", 0),
        ] {
            assert_eq!(catalog.file_id(name, None), expected, "{name}");
        }
    }

    #[test]
    fn folder_state_and_theme_choose_independently() {
        let catalog = catalog();
        assert_eq!(catalog.folder_id("Src", false), 8);
        assert_eq!(catalog.folder_id("SRC", true), 9);
        assert_eq!(catalog.folder_id("my-src", false), 1);
        assert_eq!(catalog.folder_id("my-src", true), 2);
        assert_eq!(catalog.themed_id(6, false), 6);
        assert_eq!(catalog.themed_id(6, true), 10);
        assert_eq!(catalog.themed_id(9, true), 9);
    }

    #[test]
    fn every_bundled_reference_points_to_a_complete_svg() {
        let catalog = &*CATALOG;
        for id in catalog
            .files
            .values()
            .chain(catalog.extensions.values())
            .chain(catalog.folders.values().flatten())
            .chain(&catalog.folder)
            .chain([&catalog.file])
            .chain(catalog.light.keys())
            .chain(catalog.light.values())
        {
            assert!(*id < catalog.icons.len(), "invalid icon ID {id}");
        }
        for id in 0..catalog.icons.len() {
            let cached = image(id, 16., 1.);
            let svg = std::str::from_utf8(&cached.bytes).unwrap();
            let doc = Document::parse(svg).unwrap_or_else(|err| panic!("invalid SVG {id}: {err}"));
            let root = doc.root_element();
            assert_eq!(root.tag_name().name(), "svg");
        }
    }

    #[test]
    fn immediate_parent_selects_files_and_folders_only_inside_it() {
        let file = CATALOG.file_id("project/.GitHub/FUNDING.yml", None);
        assert_eq!(CATALOG.file_id("FUNDING.yml", Some(Path::new("project/.github"))), file);
        assert_ne!(file, CATALOG.file_id("project/docs/FUNDING.yml", None));
        assert_eq!(CATALOG.file_id("project/.github/docs/FUNDING.yml", None), CATALOG.file_id("FUNDING.yml", None));
        for open in [false, true] {
            assert_ne!(CATALOG.folder_id(".GITHUB/workflows", open), CATALOG.folder_id("docs/workflows", open));
        }
    }

    #[cfg(windows)]
    #[test]
    fn unpaired_surrogate_preserves_compound_extension() {
        let name = OsString::from_wide(&[0xd800, 46, 100, 46, 116, 115]);
        assert_eq!(catalog().file_id(Path::new(&name), None), 6);
    }

    #[test]
    fn uppercase_cyrillic_extension_uses_the_catalog_icon() {
        let id = CATALOG.file_id("source.ц", None);
        assert_ne!(id, CATALOG.file);
        assert_eq!(CATALOG.file_id("source.Ц", None), id);
    }

    #[test]
    fn raster_matches_display_pixels_at_each_scale() {
        for (scale, pixels) in [(1., 16), (1.3125, 21), (2., 32), (3., 48)] {
            let raster = image(CATALOG.file, 16., scale)
                .to_image_data(gpui::SvgRenderer::new(Arc::new(()))).unwrap();
            let size = raster.size(0);
            assert_eq!((size.width.0, size.height.0), (pixels, pixels));
        }
    }

    #[test]
    fn project_files_and_folders_resolve_against_the_shipped_theme() {
        for name in [
            ".gitignore", "Makefile", "README.md", "Cargo.toml", "Cargo.lock",
            "build.rs", "CHART.SVG", "config.yaml", "index.ts", "main.py", "photo.jpg",
            "setup.iss", "script.ps1", "package.json", "bundle.zip",
        ] {
            assert_ne!(CATALOG.file_id(name, None), CATALOG.file, "{name} used the fallback");
        }
        assert_eq!(CATALOG.file_id("notes.unregistered-extension", None), CATALOG.file);
        assert_ne!(CATALOG.file_id("main.py", None), CATALOG.file_id("main.rs", None));
        for name in ["docs", "src", "my-folder"] {
            assert_ne!(CATALOG.folder_id(name, false), CATALOG.folder_id(name, true));
        }
    }

    #[test]
    fn differently_named_files_share_the_same_image_bytes() {
        let first = CATALOG.file_id("controller.rs", None);
        let second = CATALOG.file_id("módulo.RS", None);
        assert_ne!(first, CATALOG.file);
        assert!(Arc::ptr_eq(&image(first, 16., 2.), &image(second, 16., 2.)));
    }
}
