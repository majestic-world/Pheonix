mod conversion;

use std::sync::{Arc, LazyLock};

use gpui::{RenderImage, swap_rgba_pa_to_bgra};
use image::{Frame, RgbaImage};
use resvg::usvg::filter::Kind;
use resvg::{tiny_skia, usvg};
use usvg::roxmltree::{Document, ParsingOptions};

pub(super) const MAX_SOURCE_BYTES: usize = 2 * 1024 * 1024;
const MAX_SIDE: f32 = 2048.0;
const MAX_PIXELS: usize = 2 * 1024 * 1024;
const INVALID: &str = "SVG inválido ou sem dimensões válidas.";
const TOO_COMPLEX: &str = "O SVG excede os limites de complexidade da prévia.";
const SVG_NS: &str = "http://www.w3.org/2000/svg";

static FONTS: LazyLock<Arc<usvg::fontdb::Database>> = LazyLock::new(|| {
    let mut db = usvg::fontdb::Database::new();
    db.load_font_data(include_bytes!("../../assets/fonts/Inter-Regular.ttf").to_vec());
    db.set_sans_serif_family("Inter");
    db.set_serif_family("Inter");
    Arc::new(db)
});

// Charge intermediate surfaces cumulatively, including repeated pattern tiles
// and filter outputs. A tiny source can otherwise request enormous bitmaps.
fn charge(
    budget: &mut usize,
    width: f32,
    height: f32,
    surfaces: usize,
) -> Result<(), &'static str> {
    if !width.is_finite() || !height.is_finite() || width > 8192.0 || height > 8192.0 {
        return Err(TOO_COMPLEX);
    }
    let pixels = (width.ceil() as usize) * (height.ceil() as usize);
    *budget = budget
        .checked_sub(pixels.saturating_mul(surfaces))
        .ok_or(TOO_COMPLEX)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct Target {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    clip: bool,
}

impl Target {
    fn canvas(width: f32, height: f32) -> Self {
        Self { x: 0.0, y: 0.0, width, height, clip: false }
    }

    fn painted_pixels(self, bounds: tiny_skia::Rect) -> usize {
        let width = (bounds.right().ceil().min(self.x + self.width)
            - bounds.left().floor().max(self.x)).max(0.0) as usize;
        let height = (bounds.bottom().ceil().min(self.y + self.height)
            - bounds.top().floor().max(self.y)).max(0.0) as usize;
        width.saturating_mul(height)
    }
}

struct Budget {
    surfaces: usize,
    paint: usize,
}

fn bound_layers(
    group: &usvg::Group,
    transform: tiny_skia::Transform,
    target: Target,
    budget: &mut Budget,
    depth: usize,
) -> Result<(), &'static str> {
    if depth > 64 {
        return Err(TOO_COMPLEX);
    }
    for child in group.children() {
        budget.surfaces = budget.surfaces.checked_sub(128).ok_or(TOO_COMPLEX)?;
        match child {
            usvg::Node::Path(path) => {
                if !path.is_visible() { continue; }
                for (paint, bounds) in [
                    path.fill().map(|p| (p.paint(), path.bounding_box())),
                    path.stroke().filter(|_| !target.clip).map(|p| (p.paint(), path.stroke_bounding_box())),
                ]
                .into_iter()
                .flatten()
                {
                    let bounds = bounds.transform(transform).ok_or(TOO_COMPLEX)?;
                    let work = target.painted_pixels(bounds).saturating_add(path.data().len().saturating_mul(64));
                    budget.paint = budget.paint.checked_sub(work).ok_or(TOO_COMPLEX)?;
                    if let usvg::Paint::Pattern(pattern) = paint {
                        let (sx, sy) = transform.pre_concat(pattern.transform()).get_scale();
                        let tile = Target::canvas((pattern.rect().width() * sx).round(), (pattern.rect().height() * sy).round());
                        charge(&mut budget.surfaces, tile.width, tile.height, 1)?;
                        bound_layers(
                            pattern.root(),
                            tiny_skia::Transform::from_scale(sx, sy),
                            tile,
                            budget,
                            depth + 1,
                        )?;
                    }
                }
            }
            usvg::Node::Group(group) => {
                let mut ts = transform.pre_concat(group.transform());
                let mut surfaces = 1;
                let mut layer = target;
                if !group.filters().is_empty() {
                    // resvg applies rotation/skew after filtering its axis-aligned layer.
                    let sx = ts.sx.hypot(ts.ky);
                    let sy = ts.kx.hypot(ts.sy);
                    ts = tiny_skia::Transform::from_scale(sx, sy);
                    for primitive in group
                        .filters()
                        .iter()
                        .flat_map(|filter| filter.primitives())
                    {
                        surfaces += 2;
                        let work = match primitive.kind() {
                            Kind::GaussianBlur(p) => {
                                (p.std_dev_x().get() * sx).max(p.std_dev_y().get() * sy) / 256.0
                            }
                            Kind::DropShadow(p) => {
                                (p.std_dev_x().get() * sx).max(p.std_dev_y().get() * sy) / 256.0
                            }
                            Kind::Morphology(p) => {
                                (p.radius_x().get() * sx).max(p.radius_y().get() * sy) / 4.0
                            }
                            Kind::Turbulence(p) => p.num_octaves() as f32 / 8.0,
                            Kind::ConvolveMatrix(p) => {
                                p.matrix().rows().max(p.matrix().columns()) as f32 / 5.0
                            }
                            Kind::Merge(p) => p.inputs().len() as f32 / 16.0,
                            Kind::Image(_) => return Err(TOO_COMPLEX),
                            _ => 0.0,
                        };
                        if work > 1.0 || surfaces > 32 {
                            return Err(TOO_COMPLEX);
                        }
                    }
                }
                if !target.clip && group.should_isolate() {
                    let bounds = group.layer_bounding_box().transform(ts).ok_or(TOO_COMPLEX)?;
                    // Keep layer bounds in the same coordinate space as the paths.
                    // resvg rounds layers out and pads unfiltered layers on each side.
                    let pad = if group.filters().is_empty() { 2.0 } else { 0.0 };
                    layer = Target {
                        x: bounds.x().floor() - pad,
                        y: bounds.y().floor() - pad,
                        width: bounds.width().ceil().max(1.0) + 2.0 * pad,
                        height: bounds.height().ceil().max(1.0) + 2.0 * pad,
                        clip: false,
                    };
                }
                if let Some(mask) = group.mask() {
                    if mask.mask().is_some() {
                        return Err(TOO_COMPLEX);
                    }
                    surfaces += 2;
                    bound_layers(mask.root(), ts, layer, budget, depth + 1)?;
                }
                if let Some(clip) = group.clip_path() {
                    if clip.clip_path().is_some() {
                        return Err(TOO_COMPLEX);
                    }
                    surfaces += 2;
                    bound_layers(
                        clip.root(),
                        ts.pre_concat(clip.transform()),
                        Target { clip: true, ..layer },
                        budget,
                        depth + 1,
                    )?;
                }
                if (!target.clip && group.should_isolate()) || (target.clip && group.clip_path().is_some()) {
                    // A clipped child of a clipPath renders onto a copy of the
                    // enclosing clip canvas, not a layer sized to the child.
                    charge(&mut budget.surfaces, layer.width, layer.height, surfaces)?;
                }
                bound_layers(group, ts, layer, budget, depth + 1)?;
            }
            usvg::Node::Text(text) => bound_layers(
                text.flattened(),
                transform.pre_concat(text.flattened().transform()),
                target,
                budget,
                depth + 1,
            )?,
            usvg::Node::Image(_) => {}
        }
    }
    Ok(())
}

pub(super) fn render(source: &str) -> Result<Arc<RenderImage>, &'static str> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(TOO_COMPLEX);
    }
    let doc = Document::parse_with_options(
        source,
        ParsingOptions {
            allow_dtd: false,
            nodes_limit: 20_000,
            ..Default::default()
        },
    )
    .map_err(|_| INVALID)?;
    if !doc.root_element().has_tag_name((SVG_NS, "svg")) {
        return Err(INVALID);
    }
    let needs_fonts = conversion::preflight(&doc, source.len())?;
    let mut options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_string: Box::new(|_, _| None),
            resolve_data: Box::new(|_, _, _| None),
        },
        ..Default::default()
    };
    if needs_fonts {
        options.font_family = "Inter".into();
        options.fontdb = Arc::clone(&FONTS);
    }
    let tree = usvg::Tree::from_xmltree(&doc, &options).map_err(|_| INVALID)?;
    let size = tree.size();
    let (w, h) = (f64::from(size.width()), f64::from(size.height()));
    let longest = w.max(h);
    let scale = (longest.clamp(768.0, f64::from(MAX_SIDE)) / longest)
        .min((MAX_PIXELS as f64 / (w * h)).sqrt());
    let width = (w * scale).floor().max(1.0) as u32;
    let height = (h * scale).floor().max(1.0) as u32;
    let scale = scale as f32;
    if !scale.is_finite() {
        return Err(INVALID);
    }
    let transform = tiny_skia::Transform::from_scale(scale, scale);
    let mut budget = Budget { surfaces: MAX_PIXELS * 8, paint: MAX_PIXELS * 64 };
    let target = Target::canvas(width as f32, height as f32);
    bound_layers(tree.root(), transform, target, &mut budget, 0)?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or(INVALID)?;
    resvg::render(&tree, transform, &mut pixmap.as_mut());
    let mut buffer = RgbaImage::from_raw(width, height, pixmap.take()).ok_or(INVALID)?;
    for pixel in buffer.chunks_exact_mut(4) {
        swap_rgba_pa_to_bgra(pixel);
    }
    Ok(Arc::new(RenderImage::new([Frame::new(buffer)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview_budget(source: &str, surfaces: usize, paint: usize) -> Result<(), &'static str> {
        let tree = usvg::Tree::from_str(source, &usvg::Options::default()).unwrap();
        let target = Target::canvas(64.0, 64.0);
        bound_layers(tree.root(), tiny_skia::Transform::identity(), target, &mut Budget { surfaces, paint }, 0)
    }

    #[test]
    fn clipped_child_uses_the_parent_clip_canvas() {
        // The far corner keeps the outer clip's bounding box at 64x64.
        // usvg intersects the isolated layer with that box before rendering.
        let source = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><defs><clipPath id="inner"><circle cx="4" cy="4" r="4"/></clipPath><clipPath id="outer"><rect width="8" height="8" clip-path="url(#inner)"/><rect x="60" y="60" width="4" height="4"/></clipPath></defs><rect width="64" height="64" clip-path="url(#outer)"/></svg>"#;
        assert!(preview_budget(source, 40_000, 20_000).is_ok());
        assert_eq!(preview_budget(source, 20_000, 20_000), Err(TOO_COMPLEX));
    }

    #[test]
    fn charges_painted_area_and_geometry_per_pass() {
        let badge = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><rect width="64" height="64" fill="red" stroke="black"/></svg>"#;
        assert!(preview_budget(badge, 20_000, 12_000).is_ok());
        assert_eq!(preview_budget(badge, 20_000, 6_000), Err(TOO_COMPLEX));
        let spark = r#"<svg xmlns="http://www.w3.org/2000/svg" width="64" height="64"><path d="M1 1L2 2L3 1L4 2L5 1L6 2L7 1Z"/></svg>"#;
        assert_eq!(preview_budget(spark, 20_000, 300), Err(TOO_COMPLEX));
    }

    #[test]
    fn charges_only_the_painted_part_of_the_artboard() {
        let source = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect x="100" width="64" height="64"/><rect x="63" width="64" height="64"/></svg>"#;
        // Two simple geometries, but only a one-pixel strip reaches this artboard.
        assert!(preview_budget(source, 20_000, 1_000).is_ok());
        assert_eq!(preview_budget(source, 20_000, 500), Err(TOO_COMPLEX));
    }

    #[test]
    fn renders_css_on_a_reused_symbol() {
        let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8"><style>.dot { fill: red }</style><defs><g id="dot"><rect class="dot" width="8" height="8"/></g></defs><use href="#dot" x="8"/></svg>"##;
        let image = render(source).unwrap();
        let row = &image.as_bytes(0).unwrap()[192 * 768 * 4..];
        assert_eq!(row[100 * 4 + 3], 0);
        assert_eq!(&row[600 * 4..601 * 4], &[0, 0, 255, 255]);
    }

    #[test]
    fn rasterizes_large_vectors_proportionally_in_bgra() {
        let image = render(r#"<svg xmlns="http://www.w3.org/2000/svg" width="8192" height="32"><rect width="8192" height="32" fill="red"/></svg>"#).unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (2048, 8));
        assert!(
            image
                .as_bytes(0)
                .unwrap()
                .chunks_exact(4)
                .all(|px| px == [0, 0, 255, 255])
        );
    }

    #[test]
    fn small_masked_icon_has_sharp_preview_and_transparent_cutout() {
        let image = render(r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="8"><defs><mask id="left"><rect width="8" height="8" fill="white"/></mask></defs><rect width="16" height="8" fill="red" mask="url(#left)"/></svg>"#).unwrap();
        let size = image.size(0);
        assert_eq!((size.width.0, size.height.0), (768, 384));
        let row = &image.as_bytes(0).unwrap()[192 * 768 * 4..];
        assert_eq!(&row[200 * 4..201 * 4], &[0, 0, 255, 255]);
        assert_eq!(row[600 * 4 + 3], 0);
    }

    #[test]
    fn bounds_pattern_tiles_independently_of_the_canvas() {
        let source = r#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><defs><pattern id="tile" patternUnits="userSpaceOnUse" width="100000" height="100000"><rect width="1" height="1"/></pattern></defs><rect width="10" height="10" fill="url(#tile)"/></svg>"#;
        assert_eq!(render(source).err(), Some(TOO_COMPLEX));
    }

    #[test]
    fn rejects_malformed_svg_and_entity_declarations() {
        assert!(render("<svg").is_err());
        assert!(render(r#"<!DOCTYPE svg [<!ENTITY a 'test'>]><svg xmlns="http://www.w3.org/2000/svg"><text>&a;</text></svg>"#).is_err());
    }

    #[test]
    fn renders_text_with_bundled_font() {
        let image = render(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="30"><text x="3" y="22">Phoenix</text></svg>"#).unwrap();
        assert!(
            image
                .as_bytes(0)
                .unwrap()
                .chunks_exact(4)
                .any(|px| px[3] > 0)
        );
    }
}
