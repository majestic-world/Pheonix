//! Materialize clipboard images before sending their paths to a terminal application.
use std::fs::File;
use std::io::{BufWriter, Cursor, Write};

use anyhow::{Context, Result};
use gpui::{Image, ImageFormat};
use image::{ImageFormat as Codec, ImageReader};
use tempfile::{Builder, TempPath};

pub(crate) struct ImagePaste {
    image: Image,
    file: File,
    input: Vec<u8>,
    failure: async_channel::Sender<String>,
}

impl ImagePaste {
    pub fn prepare(image: Image) -> Result<(Self, TempPath, async_channel::Receiver<String>)> {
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
        // A single bracketed paste, without Enter, even when the agent is running inside PowerShell.
        let input = format!("\x1b[200~{name}\x1b[201~").into_bytes();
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
        for (format, codec) in [(ImageFormat::Png, Codec::Png), (ImageFormat::Bmp, Codec::Bmp)] {
            let mut encoded = Cursor::new(Vec::new());
            pixels.write_to(&mut encoded, codec).unwrap();
            let image = Image { format, bytes: encoded.into_inner(), id: 0 };
            let (paste, guard, _) = ImagePaste::prepare(image).unwrap();
            let path = guard.to_path_buf();
            let input = paste.finish().unwrap();
            assert_eq!(input, format!("\x1b[200~{}\x1b[201~", path.display()).as_bytes());
            assert_eq!(path.extension().unwrap(), "png");
            let saved = image::load_from_memory_with_format(&fs::read(&path).unwrap(), Codec::Png).unwrap();
            assert_eq!(saved.to_rgb8(), pixels);
            drop(guard);
            assert!(!path.exists());
        }
    }

    #[test]
    fn unreadable_bitmap_reports_failure_without_pasting_a_path() {
        let invalid = Image { format: ImageFormat::Bmp, bytes: vec![], id: 0 };
        let (paste, _path, errors) = ImagePaste::prepare(invalid).unwrap();
        assert!(paste.finish().is_none());
        assert!(errors.try_recv().is_ok());
    }
}
