//! Only handles locally generated baseline 4:4:4 scans.
//! Each independent scan starts with zero DC predictors, as after a restart.
use super::Result;
use turbojpeg::{Compressor, Image};
pub(super) const ROWS: usize = 128;

fn interval(width: usize) -> Result<u16> {
    Ok((width.div_ceil(8) * (ROWS / 8)).try_into()?)
}

fn split(bytes: &[u8], width: usize, rows: usize, height: usize) -> Result<(Vec<u8>, &[u8])> {
    if !bytes.starts_with(&[255, 216]) || !bytes.ends_with(&[255, 217]) {
        return Err("invalid JPEG".into());
    }
    let mut pos = 2;
    let mut sof = None;
    while pos + 4 <= bytes.len() - 2 {
        let marker = bytes[pos + 1];
        let len = u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
        let end = pos + 2 + len;
        if bytes[pos] != 255 || len < 2 || end > bytes.len() - 2 {
            return Err("invalid segment".into());
        }
        match marker {
            0xe0 | 0xdb | 0xc4 => {}
            0xc0 if sof.is_none()
                && len == 17
                && bytes[pos + 4] == 8
                && bytes[pos + 9] == 3
                && bytes[pos + 5..pos + 7] == u16::try_from(rows)?.to_be_bytes()
                && bytes[pos + 7..pos + 9] == u16::try_from(width)?.to_be_bytes()
                && [11, 14, 17].iter().all(|i| bytes[pos + i] == 0x11) =>
            {
                sof = Some(pos + 5)
            }
            0xda if len == 12 && bytes[pos + 4] == 3 && end < bytes.len() - 2 => {
                let offset = sof.ok_or("missing frame")?;
                let mut header = bytes[..pos].to_vec();
                header[offset..offset + 2].copy_from_slice(&u16::try_from(height)?.to_be_bytes());
                header.extend([255, 0xdd, 0, 4]);
                header.extend(interval(width)?.to_be_bytes());
                header.extend_from_slice(&bytes[pos..end]);
                return Ok((header, &bytes[end..bytes.len() - 2]));
            }
            _ => return Err("unsupported JPEG layout".into()),
        }
        pos = end;
    }
    Err("missing scan".into())
}

// Only restart markers may differ from the full encoder before the scan.
// An unexpected ICC, color transform, density or quantizer must fail closed.
pub(super) fn check_reference(
    full: &[u8],
    segmented: &[u8],
    width: usize,
    height: usize,
) -> Result<()> {
    let (header, _) = split(full, width, height, height)?;
    if !segmented.starts_with(&header) {
        return Err("JPEG reference header mismatch".into());
    }
    Ok(())
}

// Scoped to a single job with fixed geometry, encoder and tables.
#[derive(Default)]
pub(super) struct Strips {
    use_rgb_encoder: bool,
    header: Vec<u8>,
    scans: Vec<Vec<u8>>,
    pub hits: usize,
    pub misses: usize,
}

// Match the pinned desktop RGB JPEG path (image 0.25.10, default quality 90).
// The caller has already composited onto white and checked opacity.
pub(super) fn encode_rgb(frame: Image<&[u8]>) -> Result<Vec<u8>> {
    let mut rgb = Vec::with_capacity(frame.width * frame.height * 3);
    for pixel in frame.pixels.as_chunks::<4>().0 {
        rgb.extend_from_slice(&pixel[..3]);
    }
    let image = image::RgbImage::from_raw(frame.width.try_into()?, frame.height.try_into()?, rgb)
        .ok_or("RGB layout")?;
    let mut bytes = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90).encode_image(&image)?;
    Ok(bytes)
}

impl Strips {
    pub fn tracedraw() -> Self {
        Self {
            use_rgb_encoder: true,
            ..Self::default()
        }
    }

    pub fn encode(
        &mut self,
        codec: &mut Compressor,
        image: Image<&[u8]>,
        dirty: impl Fn(usize, usize) -> bool,
    ) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        for (i, start) in (0..image.height).step_by(ROWS).enumerate() {
            let end = (start + ROWS).min(image.height);
            let strip = Image {
                pixels: &image.pixels[start * image.pitch..end * image.pitch],
                height: end - start,
                ..image
            };
            self.append(
                codec,
                image.height,
                i,
                (i == self.scans.len() || dirty(start, end)).then_some(strip),
                &mut output,
            )?;
        }
        output.extend([255, 217]);
        Ok(output)
    }

    pub(super) fn append(
        &mut self,
        codec: &mut Compressor,
        height: usize,
        i: usize,
        strip: Option<Image<&[u8]>>,
        output: &mut Vec<u8>,
    ) -> Result<()> {
        if i > self.scans.len() || (i == self.scans.len() && strip.is_none()) {
            return Err("missing JPEG strip".into());
        }
        if let Some(image) = strip {
            if image.height != (height - i * ROWS).min(ROWS) {
                return Err("wrong strip height".into());
            }
            let bytes = if self.use_rgb_encoder {
                encode_rgb(image)?
            } else {
                codec.compress_to_vec(image)?
            };
            let (header, scan) = split(&bytes, image.width, image.height, height)?;
            if self.header.is_empty() {
                self.header = header;
            } else if self.header != header {
                return Err("incompatible JPEG tables".into());
            }
            if i == self.scans.len() {
                self.scans.push(Vec::new());
            }
            self.scans[i].clear();
            self.scans[i].extend_from_slice(scan);
            self.misses += 1;
        } else {
            self.hits += 1;
        }
        if i == 0 {
            output.extend_from_slice(&self.header);
        } else {
            output.extend([255, 0xd0 + ((i - 1) % 8) as u8]);
        }
        output.extend_from_slice(&self.scans[i]);
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use turbojpeg::{Compressor, PixelFormat, Subsamp, decompress};

    #[test]
    fn restart_wrap_partial_mcus_and_reuse() -> Result<()> {
        let mut codec = Compressor::new()?;
        codec.set_quality(90)?;
        codec.set_subsamp(Subsamp::None)?;
        let (w, h) = (47, 128 * 10 + 3);
        let mut pixels: Vec<u8> = (0..4 * w * h).map(|i| (i * 37 + i / 11) as u8).collect();
        let mut cache = Strips::default();
        for change in [None, Some(128), None] {
            if let Some(y) = change {
                pixels[y * w * 4..(y + 1) * w * 4].fill(0);
            }
            let image = turbojpeg::Image {
                pixels: &pixels[..],
                width: w,
                height: h,
                pitch: 4 * w,
                format: PixelFormat::RGBA,
            };
            let full = codec.compress_to_vec(image.clone())?;
            let jpeg = cache.encode(&mut codec, image, |start, end| {
                change.is_some_and(|y| (start..end).contains(&y))
            })?;
            assert_eq!(
                decompress(&full, PixelFormat::RGB)?.pixels,
                decompress(&jpeg, PixelFormat::RGB)?.pixels
            );
            assert!(jpeg.windows(2).any(|p| p == [255, 215]));
        }
        assert_eq!((cache.hits, cache.misses), (21, 12));
        Ok(())
    }

    #[test]
    fn rgb_matches_tracedraw_encoder_with_restarts() -> Result<()> {
        let (w, h) = (47, 128 * 9 + 5);
        let mut pixels = vec![255u8; w * h * 4];
        for (i, p) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            p[..3].copy_from_slice(&[(i * 79) as u8, (i / 17) as u8, (i * 7) as u8]);
        }
        let mut cache = Strips::tracedraw();
        let mut codec = Compressor::new()?;
        let image = Image {
            pixels: &pixels[..],
            width: w,
            height: h,
            pitch: w * 4,
            format: PixelFormat::RGBA,
        };
        let full = encode_rgb(image)?;
        let jpeg = cache.encode(&mut codec, image, |_, _| true)?;
        assert_eq!(
            decompress(&full, PixelFormat::RGB)?.pixels,
            decompress(&jpeg, PixelFormat::RGB)?.pixels
        );
        assert!(jpeg.windows(2).any(|p| p == [255, 215]));
        check_reference(&full, &jpeg, w, h)?;
        let mut tagged = full.clone();
        tagged.splice(20..20, [255, 226, 0, 2]);
        assert!(check_reference(&tagged, &jpeg, w, h).is_err());
        let mut changed = jpeg.clone();
        changed[14] ^= 1;
        assert!(check_reference(&full, &changed, w, h).is_err());
        assert!(!jpeg.windows(12).any(|p| p == b"ICC_PROFILE\0"));
        let repeated = cache.encode(&mut codec, image, |_, _| false)?;
        assert_eq!(jpeg, repeated);
        Ok(())
    }

    #[test]
    fn reject_invalid_layout() {
        assert!(interval(32761).is_err());
        assert_eq!(interval(32760).unwrap(), 65520);
        for bytes in [
            &[255, 216, 255, 194, 0, 2, 255, 217][..],
            &[255, 216, 255, 219, 255, 255, 255, 217],
            &[],
        ] {
            assert!(split(bytes, 8, 8, 8).is_err());
        }
    }
}
