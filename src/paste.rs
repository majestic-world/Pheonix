//! Materialize clipboard images before sending their paths to a terminal application.
use std::fs::File;
use std::io::{BufWriter, Cursor, Write};

use anyhow::{Context, Result};
use gpui::{Image, ImageFormat};
use image::{ImageFormat as Codec, ImageReader};
use tempfile::{Builder, TempPath};

/// Send a paste as one write, without submitting it. Only the foreground program opts
/// into bracketed paste; discard embedded escapes so the payload cannot close it early.
pub(crate) fn terminal_bytes(text: &str, bracketed: bool) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + if bracketed { 12 } else { 0 });
    if bracketed {
        bytes.extend_from_slice(b"\x1b[200~");
    }
    let mut input = text.bytes().peekable();
    while let Some(byte) = input.next() {
        if byte == b'\r' && input.peek() == Some(&b'\n') {
            continue;
        }
        match byte {
            b'\x1b' if bracketed => (),
            // ConPTY translates LF to Ctrl+Enter even between bracketed-paste markers.
            b'\n' => bytes.push(b'\r'),
            _ => bytes.push(byte),
        }
    }
    if bracketed {
        bytes.extend_from_slice(b"\x1b[201~");
    }
    bytes
}

pub(crate) struct ImagePaste {
    image: Image,
    file: File,
    input: Vec<u8>,
    failure: async_channel::Sender<String>,
}

impl ImagePaste {
    pub fn prepare(image: Image, bracketed: bool) -> Result<(Self, TempPath, async_channel::Receiver<String>)> {
        // Windows exposes plain clipboard bitmaps as BMP; agents accept PNG instead.
        let extension = match image.format {
            ImageFormat::Bmp => "png",
            format => format.extension(),
        };
        let (file, path) = Builder::new()
            .prefix("phoenix-paste-")
            .suffix(&format!(".{extension}"))
            .tempfile()?
            .into_parts();
        let name = path.to_str().context("Caminho temporário inválido")?;
        let input = terminal_bytes(name, bracketed);
        let (failure, errors) = async_channel::bounded(1);
        Ok((Self { image, file, input, failure }, path, errors))
    }

    /// Runs in the ordered PTY writer so later keystrokes cannot overtake the image.
    pub fn finish(mut self) -> Option<Vec<u8>> {
        match self.save() {
            Ok(()) => Some(self.input),
            Err(error) => {
                let _ = self.failure.try_send(error.to_string());
                None
            }
        }
    }

    fn save(&mut self) -> Result<()> {
        if self.image.format == ImageFormat::Bmp {
            let pixels = ImageReader::with_format(Cursor::new(&self.image.bytes), Codec::Bmp).decode()?;
            let mut out = BufWriter::new(&mut self.file);
            pixels.write_to(&mut out, Codec::Png)?;
            out.flush()?;
        } else {
            self.file.write_all(&self.image.bytes)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Codec, Image, ImageFormat, ImagePaste};
    use image::{Rgb, RgbImage};
    use std::{fs, io::Cursor};

    #[test]
    fn pasted_screenshots_are_readable_before_their_paths_reach_the_terminal() {
        let pixels = RgbImage::from_pixel(3, 2, Rgb([255, 128, 64]));
        for (format, codec, bracketed) in [(ImageFormat::Png, Codec::Png, false), (ImageFormat::Bmp, Codec::Bmp, true)] {
            let mut encoded = Cursor::new(Vec::new());
            pixels.write_to(&mut encoded, codec).unwrap();
            let image = Image { format, bytes: encoded.into_inner(), id: 0 };
            let (paste, guard, _) = ImagePaste::prepare(image, bracketed).unwrap();
            let path = guard.to_path_buf();
            let input = paste.finish().unwrap();
            let name = path.to_str().unwrap();
            if bracketed {
                assert_eq!(input, format!("\x1b[200~{name}\x1b[201~").as_bytes());
            } else {
                assert_eq!(input, name.as_bytes());
            }
            assert_eq!(path.extension().unwrap(), "png");
            let saved = image::load_from_memory_with_format(&fs::read(&path).unwrap(), Codec::Png).unwrap();
            assert_eq!(saved.to_rgb8(), pixels);
            drop(guard);
            assert!(!path.exists());
        }
    }

    #[test]
    fn text_paste_normalizes_newlines_and_cannot_close_its_own_frame() {
        assert_eq!(super::terminal_bytes("a\r\nb\nc", false), b"a\rb\rc");
        assert_eq!(super::terminal_bytes("a\r\nb\nc\rd\r\n\x1b[201~", true),
            b"\x1b[200~a\rb\rc\rd\r[201~\x1b[201~");
    }

    #[test]
    fn unreadable_bitmap_reports_failure_without_pasting_a_path() {
        let invalid = Image { format: ImageFormat::Bmp, bytes: vec![], id: 0 };
        let (paste, _path, errors) = ImagePaste::prepare(invalid, false).unwrap();
        assert!(paste.finish().is_none());
        assert!(errors.try_recv().is_ok());
    }
}
