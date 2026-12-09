use gpui::RenderImage;
use image::{DynamicImage, Frame, ImageDecoder, ImageError, ImageFormat, ImageReader, Limits};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};

const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_SIDE: u32 = 8192;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
const FILE_LIMIT: &str = "A imagem ultrapassa o limite de 32 MiB para visualização.";
const DECODE_LIMIT: &str = "As dimensões ou a memória necessária para decodificar a imagem excedem o limite de visualização.";
const INVALID: &str =
    "Não foi possível decodificar a imagem: o conteúdo é inválido ou está incompleto.";
const UNSUPPORTED: &str = "Este formato ou variante de imagem não tem suporte para visualização.";
const HEIF_CODEC: &str = "Para visualizar AVIF, HEIC ou HEIF, é necessário um codec compatível do Windows (extensões de imagem HEIF e de vídeo AV1 ou HEVC).";

type Preview = Result<Arc<RenderImage>, &'static str>;

// A seekable view of only the originally observed bytes. A decoder cannot read a growing file
// forever, or mistake a successful seek past EOF for a valid metadata block.
struct FileView<'a> {
    file: &'a mut File,
    start: u64,
    len: u64,
    pos: u64,
}

impl Read for FileView<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let count = (self.len - self.pos).min(buf.len() as u64) as usize;
        let n = self.file.read(&mut buf[..count])?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for FileView<'_> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let pos = match from {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::End(delta) => self.len.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        }
        .filter(|&pos| pos <= self.len)
        .ok_or(io::ErrorKind::InvalidInput)?;
        self.file.seek(SeekFrom::Start(self.start + pos))?;
        self.pos = pos;
        Ok(pos)
    }
}

fn signature(prefix: &[u8]) -> Option<ImageFormat> {
    let format = image::guess_format(prefix).ok()?;
    // Two printable bytes aren't enough to take a text document out of the editor.
    match format {
        ImageFormat::Bmp if prefix.get(6..10) != Some(&[0; 4]) => None,
        ImageFormat::Dds if prefix.get(4..8) != Some(&124u32.to_le_bytes()) => None,
        ImageFormat::Pnm => {
            let tail = &prefix[2..];
            let next = tail.iter().copied().find(|b| !b.is_ascii_whitespace());
            (tail.first().is_some_and(u8::is_ascii_whitespace)
                && next.is_some_and(|b| {
                    b.is_ascii_digit() || b == b'#' || (prefix[1] == b'7' && b == b'W')
                }))
            .then_some(format)
        }
        _ => Some(format),
    }
}

enum Codec {
    Raster(ImageFormat),
    Heif,
}

impl From<ImageFormat> for Codec {
    fn from(format: ImageFormat) -> Self {
        match format {
            ImageFormat::Avif => Self::Heif,
            _ => Self::Raster(format),
        }
    }
}

fn heif_brand(brand: &[u8]) -> bool {
    matches!(
        brand,
        b"avif"
            | b"avis"
            | b"heic"
            | b"heix"
            | b"hevc"
            | b"hevx"
            | b"heim"
            | b"heis"
            | b"hevm"
            | b"hevs"
            | b"mif1"
            | b"msf1"
    )
}

fn is_heif(prefix: &[u8]) -> bool {
    if prefix.len() < 16 || &prefix[4..8] != b"ftyp" {
        return false;
    }
    let size = u32::from_be_bytes(prefix[..4].try_into().unwrap()) as usize;
    size >= 16
        && (heif_brand(&prefix[8..12])
            || prefix[16..size.min(prefix.len())]
                .chunks_exact(4)
                .any(heif_brand))
}

fn codec(prefix: &[u8]) -> Option<Codec> {
    if is_heif(prefix) {
        Some(Codec::Heif)
    } else {
        signature(prefix).map(Codec::from)
    }
}

fn extension_codec(path: &Path) -> Option<Codec> {
    let ext = path.extension()?;
    if ["heic", "heif", "hif", "heics", "heifs", "avifs"]
        .iter()
        .any(|s| ext.eq_ignore_ascii_case(s))
    {
        Some(Codec::Heif)
    } else {
        ImageFormat::from_extension(ext).map(Codec::from)
    }
}

fn could_be_text(prefix: &[u8]) -> bool {
    let text = match std::str::from_utf8(prefix) {
        Ok(text) => text,
        Err(e) if e.error_len().is_none() => {
            std::str::from_utf8(&prefix[..e.valid_up_to()]).expect("valid UTF-8 prefix")
        }
        Err(_) => return false,
    };
    !super::is_binary(text)
}

/// Run on the file-loading worker. `None` leaves the handle at its original position.
/// The owner must release a displayed image via `App::drop_image` when replacing/closing it.
pub(super) fn load(file: &mut File, size: u64, path: &Path) -> io::Result<Option<Preview>> {
    let start = file.stream_position()?;
    let len = size.saturating_sub(start);
    let mut reader = BufReader::new(FileView {
        file,
        start,
        len,
        pos: 0,
    });
    let prefix = reader.fill_buf()?;
    let (format, text_fallback) = match codec(prefix) {
        Some(format) => {
            let fallback = could_be_text(prefix) && extension_codec(path).is_none();
            (format, fallback)
        }
        None => match extension_codec(path) {
            Some(format) => (format, false),
            None => {
                reader.rewind()?;
                return Ok(None);
            }
        },
    };
    // Unlike binary headers that happen to start with printable magic, a PNM
    // header really can be ordinary text even when its dimensions exceed the cap.
    let text_dimensions = matches!(format, Codec::Raster(ImageFormat::Pnm));
    let result = if len > MAX_FILE_BYTES {
        Err(FILE_LIMIT)
    } else {
        match format {
            // OpenEXR can decompress layers outside the bounded display window; the image crate's
            // decoder limits don't constrain those layers.
            Codec::Raster(ImageFormat::OpenExr) => Err(UNSUPPORTED),
            Codec::Raster(format) => decode(&mut reader, format),
            Codec::Heif => {
                #[cfg(windows)]
                {
                    let mut bytes = Vec::with_capacity(len as usize);
                    reader.read_to_end(&mut bytes)?;
                    wic::decode(&bytes)
                }
                #[cfg(not(windows))]
                {
                    Err(HEIF_CODEC)
                }
            }
        }
    };
    let ambiguous_header = match result {
        Err(INVALID | UNSUPPORTED) => true,
        Err(DECODE_LIMIT) => !text_dimensions,
        _ => false,
    };
    if text_fallback && ambiguous_header {
        reader.rewind()?;
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

fn notice(error: ImageError) -> &'static str {
    match error {
        ImageError::Limits(_) => DECODE_LIMIT,
        ImageError::Unsupported(_) => UNSUPPORTED,
        _ => INVALID,
    }
}

fn check_dimensions(w: u32, h: u32) -> Result<(), &'static str> {
    if w == 0 || h == 0 {
        return Err(INVALID);
    }
    if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err(DECODE_LIMIT);
    }
    Ok(())
}

fn decode(reader: impl BufRead + Seek, format: ImageFormat) -> Preview {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    let mut reader = ImageReader::with_format(reader, format);
    reader.limits(limits.clone());
    let mut decoder = reader.into_decoder().map_err(notice)?;
    let (w, h) = decoder.dimensions();
    check_dimensions(w, h)?;
    limits.reserve(decoder.total_bytes()).map_err(notice)?;
    decoder.set_limits(limits).map_err(notice)?;
    let orientation = decoder.orientation().map_err(notice)?;
    // Preview the primary image only; never expand a document into an unbounded list of frames.
    let image = DynamicImage::from_decoder(decoder).map_err(notice)?;
    let mut image = DynamicImage::ImageRgba8(image.into_rgba8());
    image.apply_orientation(orientation);
    let mut bgra = image.into_rgba8();
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Ok(Arc::new(RenderImage::new([Frame::new(bgra)])))
}

#[cfg(windows)]
mod wic {
    use super::{DECODE_LIMIT, Frame, HEIF_CODEC, INVALID, Preview, RenderImage, check_dimensions};
    use image::RgbaImage;
    use std::{ptr, sync::Arc};
    use windows::{
        Win32::{
            Foundation::{
                E_OUTOFMEMORY, RPC_E_CHANGED_MODE, WINCODEC_ERR_BADHEADER, WINCODEC_ERR_BADIMAGE,
                WINCODEC_ERR_BADSTREAMDATA,
            },
            Graphics::Imaging::{
                CLSID_WICImagingFactory, GUID_ContainerFormatHeif, GUID_WICPixelFormat32bppBGRA,
                IWICImagingFactory, WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
                WICDecodeMetadataCacheOnDemand,
            },
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
                CoUninitialize,
            },
        },
        core::Error,
    };

    struct Apartment;

    impl Drop for Apartment {
        fn drop(&mut self) {
            // SAFETY: constructed only for a successful CoInitializeEx on this worker thread.
            unsafe { CoUninitialize() };
        }
    }

    fn notice(error: Error) -> &'static str {
        match error.code() {
            E_OUTOFMEMORY => DECODE_LIMIT,
            WINCODEC_ERR_BADHEADER | WINCODEC_ERR_BADIMAGE | WINCODEC_ERR_BADSTREAMDATA => INVALID,
            _ => HEIF_CODEC,
        }
    }

    pub(super) fn decode(bytes: &[u8]) -> Preview {
        // SAFETY: all COM objects stay on this thread and drop before the apartment and the
        // borrowed stream buffer. WIC receives only memory, never a pathname or external URI.
        unsafe {
            let status = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _apartment = if status == RPC_E_CHANGED_MODE {
                None // This worker already has a usable COM apartment owned by its caller.
            } else {
                status.ok().map_err(notice)?;
                Some(Apartment)
            };
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(notice)?;
            let stream = factory.CreateStream().map_err(notice)?;
            stream.InitializeFromMemory(bytes).map_err(notice)?;
            let decoder = factory
                .CreateDecoder(&GUID_ContainerFormatHeif, ptr::null())
                .map_err(notice)?;
            decoder
                .Initialize(&stream, WICDecodeMetadataCacheOnDemand)
                .map_err(notice)?;
            let frame = decoder.GetFrame(0).map_err(notice)?;
            let (mut w, mut h) = (0, 0);
            frame.GetSize(&mut w, &mut h).map_err(notice)?;
            check_dimensions(w, h)?;
            let converter = factory.CreateFormatConverter().map_err(notice)?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(notice)?;
            let mut pixels = RgbaImage::new(w, h);
            converter
                .CopyPixels(ptr::null(), w * 4, pixels.as_mut())
                .map_err(notice)?;
            Ok(Arc::new(RenderImage::new([Frame::new(pixels)])))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};
    use std::io::{Cursor, Write};

    fn file(bytes: &[u8]) -> File {
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(bytes).unwrap();
        file.rewind().unwrap();
        file
    }

    fn preview(bytes: &[u8], name: &str) -> Preview {
        load(&mut file(bytes), bytes.len() as u64, Path::new(name))
            .unwrap()
            .unwrap()
    }

    #[test]
    fn common_formats_display_their_pixels_without_an_extension() {
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Bmp,
            ImageFormat::Gif,
            ImageFormat::WebP,
            ImageFormat::Tiff,
        ] {
            let image = RgbImage::from_pixel(3, 2, Rgb([220, 40, 10]));
            let mut encoded = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(image)
                .write_to(&mut encoded, format)
                .unwrap();
            let image = preview(encoded.get_ref(), "imagem").unwrap();
            let pixels = image.as_bytes(0).unwrap();
            assert_eq!(pixels.len(), 3 * 2 * 4, "{format:?}");
            assert!(
                pixels[0] < 20 && pixels[1].abs_diff(40) < 10 && pixels[2] > 210,
                "{format:?}: {pixels:?}"
            );
            assert_eq!(pixels[3], 255);
        }
    }

    #[test]
    fn signature_beats_extension_and_alpha_is_preserved() {
        let image = RgbaImage::from_pixel(1, 1, Rgba([80, 50, 30, 12]));
        let mut encoded = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image)
            .write_to(&mut encoded, ImageFormat::Png)
            .unwrap();
        let image = preview(encoded.get_ref(), "errada.jpg").unwrap();
        assert_eq!(image.as_bytes(0).unwrap(), &[30, 50, 80, 12]);
    }

    #[test]
    fn text_sharing_a_short_magic_remains_readable_from_its_original_position() {
        for text in [
            "BMX é um esporte",
            "P1: corrigir conteúdo",
            "DDS é uma sigla",
            "GIF89a é a assinatura do formato GIF",
            "farbfeld is an image format",
        ] {
            let mut file = file(format!("--{text}").as_bytes());
            file.seek(SeekFrom::Start(2)).unwrap();
            assert!(
                load(&mut file, text.len() as u64 + 2, Path::new("notas.txt"))
                    .unwrap()
                    .is_none()
            );
            let mut remaining = String::new();
            file.read_to_string(&mut remaining).unwrap();
            assert_eq!(remaining, text);
        }
    }

    #[test]
    fn invalid_images_are_not_opened_as_text() {
        assert_eq!(
            preview(b"nao e uma imagem", "foto.PNG").unwrap_err(),
            INVALID
        );
        assert_eq!(preview(b"GIF89a", "foto.gif").unwrap_err(), INVALID);
    }

    #[test]
    fn identifies_heif_brands_without_mistaking_video_files_for_images() {
        let image = b"\0\0\0\x18ftypiso8\0\0\0\0iso8heic";
        assert!(matches!(codec(image), Some(Codec::Heif)));
        let video = b"\0\0\0\x14ftypisom\0\0\0\0mp42avif";
        assert!(codec(video).is_none());
    }

    #[test]
    fn file_dimension_and_pixel_limits_precede_pixel_decoding() {
        let header = b"P6\n1 1\n255\n";
        let mut file = file(header);
        file.set_len(MAX_FILE_BYTES + 1).unwrap();
        let result = load(&mut file, MAX_FILE_BYTES + 1, Path::new("grande"))
            .unwrap()
            .unwrap();
        assert_eq!(result.unwrap_err(), FILE_LIMIT);
        assert_eq!(preview(b"P2\n8193 1\n255\n", "sem_extensao").unwrap_err(), DECODE_LIMIT);
        for header in ["P6\n8193 1\n255\n", "P6\n5000 5000\n255\n"] {
            assert_eq!(
                preview(header.as_bytes(), "imagem.ppm").unwrap_err(),
                DECODE_LIMIT
            );
        }
    }
}
