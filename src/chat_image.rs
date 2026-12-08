use crate::theme::palette;
use anyhow::{Context as _, Result, bail, ensure};
use gpui::{prelude::*, *};
use gpui_kit::component::{
    Icon, Sizable,
    button::{Button, ButtonVariants},
    scroll::ScrollableElement,
};
use image::{
    DynamicImage, ImageDecoder, ImageFormat as Codec, ImageReader,
    codecs::png::{CompressionType, FilterType, PngEncoder},
};
use std::{io::Cursor, rc::Rc, sync::Arc};

const PREVIEW_EDGE: u32 = 224;
const MAX_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_CLIPBOARD_BYTES: usize = 128 * 1024 * 1024;
pub(crate) const MAX_PROMPT_IMAGE_BYTES: usize = 5 * 1024 * 1024;

fn check_payload(size: usize) -> Result<()> {
    ensure!(size <= MAX_PROMPT_IMAGE_BYTES, "A imagem ultrapassa o limite de 5 MiB da mensagem.");
    Ok(())
}

#[derive(Clone)]
pub(crate) struct ChatImage {
    pub thumbnail: Arc<Image>,
    pub mime: &'static str,
    pub bytes: Arc<[u8]>,
}

fn png(image: &DynamicImage) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    image.write_with_encoder(PngEncoder::new_with_quality(
        &mut bytes,
        CompressionType::Fast,
        FilterType::Adaptive,
    ))?;
    Ok(bytes)
}

impl ChatImage {
    /// Run on the background executor. Only the small, encoded preview survives submission.
    pub fn prepare(image: Image) -> Result<Self> {
        let codec = match image.format {
            ImageFormat::Png => Codec::Png,
            ImageFormat::Jpeg => Codec::Jpeg,
            ImageFormat::Bmp => Codec::Bmp,
            ImageFormat::Webp => Codec::WebP,
            ImageFormat::Gif => Codec::Gif,
            _ => bail!("Formato não aceito. Copie a imagem como PNG, JPEG, BMP, GIF ou WebP."),
        };
        ensure!(
            image.bytes.len() <= MAX_CLIPBOARD_BYTES,
            "A imagem excede o limite de 128 MiB."
        );
        if matches!(codec, Codec::Png | Codec::Jpeg) {
            // These formats are delivered unchanged. No need to decode an unusable image.
            check_payload(image.bytes.len())?;
        }
        let mut decoder = ImageReader::with_format(Cursor::new(&image.bytes), codec)
            .into_decoder()
            .context("Imagem inválida")?;
        let (w, h) = decoder.dimensions();
        ensure!(
            w != 0 && h != 0 && u64::from(w) * u64::from(h) <= MAX_PIXELS,
            "A imagem deve ter no máximo 32 megapixels."
        );
        let orientation = decoder
            .orientation()
            .context("Orientação da imagem inválida")?;
        let mut pixels =
            DynamicImage::from_decoder(decoder).context("Não foi possível decodificar a imagem")?;
        pixels.apply_orientation(orientation);
        let small = w.max(h) <= PREVIEW_EDGE;
        let preview = if small {
            png(&pixels)?
        } else {
            png(&pixels.thumbnail(PREVIEW_EDGE, PREVIEW_EDGE))?
        };
        let (mime, bytes) = match codec {
            Codec::Png => ("image/png", image.bytes),
            Codec::Jpeg => ("image/jpeg", image.bytes),
            _ if small => ("image/png", preview.clone()),
            _ => {
                let encoded = png(&pixels)?;
                check_payload(encoded.len())?;
                ("image/png", encoded)
            }
        };
        Ok(Self {
            thumbnail: Arc::new(Image::from_bytes(ImageFormat::Png, preview)),
            mime,
            bytes: bytes.into(),
        })
    }
}

/// GPUI decodes `Image` sources into its process-wide asset cache and sprite atlas, with no
/// eviction. Release the previews a closed conversation can no longer show.
pub(crate) fn release<'a>(images: impl IntoIterator<Item = &'a Arc<Image>>, w: &mut Window, cx: &mut App) {
    for image in images {
        if let Some(render) = image.clone().get_render_image(w, cx) {
            cx.drop_image(render, Some(w));
        }
        image.clone().remove_asset(cx);
    }
}

type Remove = Rc<dyn Fn(usize, &mut Window, &mut App)>;

pub(crate) fn strip<'a>(
    images: impl Iterator<Item = (usize, &'a Arc<Image>)>,
    remove: Option<Remove>,
) -> Div {
    div().w_full().min_w_0().child(
        div()
            .id("chat-image-strip")
            .flex()
            .items_center()
            .gap(px(7.))
            .overflow_x_scrollbar()
            .py(px(4.))
            .children(images.map(|(id, image)| {
                let label = format!("Imagem #{id}");
                div()
                    .id(("chat-thumbnail", id))
                    .role(if remove.is_some() {
                        Role::Group
                    } else {
                        Role::Image
                    })
                    .aria_label(label)
                    .relative()
                    .flex_none()
                    .w(px(96.))
                    .h(px(72.))
                    .rounded(px(9.))
                    .overflow_hidden()
                    .bg(rgb(palette().panel))
                    .border_1()
                    .border_color(rgb(palette().line))
                    .child(
                        img(image.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(4.))
                            .bottom(px(4.))
                            .px(px(5.))
                            .rounded(px(4.))
                            .bg(rgb(palette().panel))
                            .text_color(rgb(palette().text))
                            .text_size(px(11.))
                            .child(format!("#{id}")),
                    )
                    .when_some(remove.as_ref(), |d, callback| {
                        let callback = callback.clone();
                        d.child(
                            div().absolute().top(px(3.)).right(px(3.)).child(
                                Button::new(("remove-image", id))
                                    .ghost()
                                    .xsmall()
                                    .size(px(19.))
                                    .rounded_full()
                                    .bg(rgb(palette().raised))
                                    .text_color(rgb(palette().text))
                                    .icon(Icon::empty().path("icons/x.svg"))
                                    .accessibility_label(format!("Remover imagem #{id}"))
                                    .tooltip("Remover imagem")
                                    .on_click(move |_, w, cx| callback(id, w, cx)),
                            ),
                        )
                    })
            })),
    )
}

#[cfg(test)]
mod tests {
    use super::{ChatImage, Codec, Cursor, Image, ImageFormat};
    use image::{GenericImageView as _, Rgb, RgbImage};

    #[test]
    fn chat_bitmap_preserves_full_resolution_and_preview_colors() {
        let original = RgbImage::from_pixel(900, 450, Rgb([245, 130, 42]));
        let mut buffer = Cursor::new(Vec::new());
        original.write_to(&mut buffer, Codec::Bmp).unwrap();
        let image =
            ChatImage::prepare(Image::from_bytes(ImageFormat::Bmp, buffer.into_inner())).unwrap();
        let sent = image::load_from_memory(&image.bytes).unwrap();
        let preview = image::load_from_memory(&image.thumbnail.bytes).unwrap();
        assert_eq!(image.mime, "image/png");
        assert_eq!(sent.to_rgb8(), original);
        assert_eq!(preview.dimensions(), (224, 112));
        assert_eq!(preview.to_rgb8().get_pixel(100, 50), &Rgb([245, 130, 42]));
        assert!(ChatImage::prepare(Image::from_bytes(ImageFormat::Png, vec![0; 24])).is_err());
    }

    #[test]
    fn image_budget_applies_to_the_delivered_encoding_not_the_clipboard_format() {
        let bitmap = RgbImage::from_pixel(1800, 1024, Rgb([3, 9, 27]));
        let mut buffer = Cursor::new(Vec::new());
        bitmap.write_to(&mut buffer, Codec::Bmp).unwrap();
        assert!(buffer.get_ref().len() > super::MAX_PROMPT_IMAGE_BYTES);
        let normalized = ChatImage::prepare(Image::from_bytes(ImageFormat::Bmp, buffer.into_inner())).unwrap();
        assert!(normalized.bytes.len() < super::MAX_PROMPT_IMAGE_BYTES);

        let mut oversized = normalized.bytes.to_vec();
        oversized.resize(super::MAX_PROMPT_IMAGE_BYTES + 1, 0);
        assert!(ChatImage::prepare(Image::from_bytes(ImageFormat::Png, oversized))
            .err().unwrap().to_string().contains("5 MiB"));
    }

    #[test]
    fn clipboard_bitmap_that_still_exceeds_the_budget_as_png_is_rejected() {
        let mut noise = 1u32;
        let bitmap = RgbImage::from_fn(1800, 1024, |_, _| {
            noise ^= noise << 13;
            noise ^= noise >> 17;
            noise ^= noise << 5;
            let [r, g, b, _] = noise.to_le_bytes();
            Rgb([r, g, b])
        });
        let mut buffer = Cursor::new(Vec::new());
        bitmap.write_to(&mut buffer, Codec::Bmp).unwrap();
        let error = ChatImage::prepare(Image::from_bytes(ImageFormat::Bmp, buffer.into_inner())).err().unwrap();
        assert!(error.to_string().contains("5 MiB"));
    }
}
