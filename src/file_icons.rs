use crate::theme::palette;
use gpui::{AnyElement, App, Global, Image, ImageFormat, Img, IntoElement, ObjectFit, Styled, StyledImage, img, px, rgb, svg};
use gpui_kit::component::{Icon, IconName};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::{Arc, LazyLock, OnceLock},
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

pub(crate) enum FilePlace {
    Tree { selected: bool, ignored: bool },
    Tab,
    Document,
    Git(u32),
}

const PACK: &str = include_str!("../assets/file-icons/icons.svgpack");
static CATALOG: LazyLock<Catalog<'static>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/file-icons/catalog.json"))
        .expect("valid bundled file icon catalog")
});
static IMAGES: LazyLock<Vec<OnceLock<Arc<Image>>>> =
    LazyLock::new(|| (0..CATALOG.icons.len()).map(|_| OnceLock::new()).collect());

/// Keys borrow both the embedded JSON strings and the caller's basename or suffix.
/// Fold only during lookup, so even mixed-case names need no temporary string.
#[derive(Deserialize, Eq)]
#[serde(transparent)]
struct Name<'a>(&'a str);

impl PartialEq for Name<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.eq_ignore_ascii_case(other.0)
    }
}

impl Hash for Name<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.len().hash(state);
        for byte in self.0.bytes() {
            state.write_u8(byte.to_ascii_lowercase());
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
    fn file_id(&self, name: &str) -> Id {
        if let Some(&id) = self.files.get(&Name(name)) {
            return id;
        }
        // Each successive dot removes one component, from longest suffix to shortest.
        for (dot, _) in name.match_indices('.') {
            if let Some(&id) = self.extensions.get(&Name(&name[dot + 1..])) {
                return id;
            }
        }
        self.file
    }

    fn folder_id(&self, name: &str, open: bool) -> Id {
        self.folders.get(&Name(name)).unwrap_or(&self.folder)[usize::from(open)]
    }

    fn themed_id(&self, id: Id, light: bool) -> Id {
        if light {
            self.light.get(&id).copied().unwrap_or(id)
        } else {
            id
        }
    }
}

fn image(id: Id) -> Arc<Image> {
    IMAGES[id]
        .get_or_init(|| {
            let [offset, len] = CATALOG.icons[id];
            let svg = &PACK[offset..offset + len];
            // Upstream supplies a viewBox, not intrinsic dimensions. Rasterize every icon
            // at a consistent HiDPI size regardless of its original coordinate system.
            let root = svg.find("<svg").expect("bundled SVG root") + "<svg".len();
            let dimensions = b" width=\"32\" height=\"32\"";
            let mut bytes = Vec::with_capacity(len + dimensions.len());
            bytes.extend_from_slice(&svg.as_bytes()[..root]);
            bytes.extend_from_slice(dimensions);
            bytes.extend_from_slice(&svg.as_bytes()[root..]);
            Arc::new(Image::from_bytes(ImageFormat::Svg, bytes))
        })
        .clone()
}

fn render(id: Id, size: f32, ignored: bool) -> Img {
    img(image(CATALOG.themed_id(id, palette().light)))
        .size(px(size))
        .flex_none()
        .object_fit(ObjectFit::Contain)
        .grayscale(ignored)
        .opacity(if ignored { 0.55 } else { 1.0 })
}

pub(crate) fn file(name: &str, place: FilePlace, cx: &App) -> AnyElement {
    if cx.try_global::<Style>() != Some(&Style::Classic) {
        let ignored = matches!(place, FilePlace::Tree { ignored: true, .. });
        return render(CATALOG.file_id(name), 16., ignored).into_any_element();
    }
    let p = palette();
    let (size, color) = match place {
        FilePlace::Tree { selected, ignored } => (15., if ignored { p.faint } else if selected { p.text } else { p.muted }),
        FilePlace::Tab => return svg().path("icons/file-text.svg").size(px(14.)).text_color(rgb(p.accent)).into_any_element(),
        FilePlace::Document => (14., p.muted),
        FilePlace::Git(tint) => (14., tint),
    };
    Icon::new(IconName::File).size(px(size)).text_color(rgb(color)).into_any_element()
}

pub(crate) fn folder(name: &str, open: bool, ignored: bool, cx: &App) -> AnyElement {
    if cx.try_global::<Style>() != Some(&Style::Classic) {
        return render(CATALOG.folder_id(name, open), 16., ignored).into_any_element();
    }
    Icon::new(if open { IconName::FolderOpen } else { IconName::FolderClosed })
        .size(px(15.)).text_color(rgb(if ignored { palette().faint } else { palette().accent }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use resvg::usvg::roxmltree::Document;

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
            assert_eq!(catalog.file_id(name), expected, "{name}");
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
            let cached = image(id);
            let svg = std::str::from_utf8(&cached.bytes).unwrap();
            let doc = Document::parse(svg).unwrap_or_else(|err| panic!("invalid SVG {id}: {err}"));
            let root = doc.root_element();
            assert_eq!(root.tag_name().name(), "svg");
            assert_eq!(root.attribute("width"), Some("32"));
            assert_eq!(root.attribute("height"), Some("32"));
        }
    }

    #[test]
    fn project_files_and_folders_resolve_against_the_shipped_theme() {
        for name in [
            ".gitignore", "Makefile", "README.md", "Cargo.toml", "Cargo.lock",
            "build.rs", "CHART.SVG", "config.yaml", "index.ts", "main.py", "photo.jpg",
            "setup.iss", "script.ps1", "package.json", "bundle.zip",
        ] {
            assert_ne!(CATALOG.file_id(name), CATALOG.file, "{name} used the fallback");
        }
        assert_eq!(CATALOG.file_id("notes.unregistered-extension"), CATALOG.file);
        assert_ne!(CATALOG.file_id("main.py"), CATALOG.file_id("main.rs"));
        for name in ["docs", "src", "my-folder"] {
            assert_ne!(CATALOG.folder_id(name, false), CATALOG.folder_id(name, true));
        }
    }

    #[test]
    fn differently_named_files_share_the_same_image_bytes() {
        let first = CATALOG.file_id("controller.rs");
        let second = CATALOG.file_id("módulo.RS");
        assert_ne!(first, CATALOG.file);
        assert!(Arc::ptr_eq(&image(first), &image(second)));
    }
}
