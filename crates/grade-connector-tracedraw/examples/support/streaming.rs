//! Render native bands, keeping only losslessly compressed backgrounds between units.
use super::{
    Document, Rect, Result, band_step, dimensions, dirty,
    jpeg_strips::{ROWS, Strips},
};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use std::{
    io::{self, Read, Write},
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;

const CHUNK_PIXELS: usize = 16_384;

pub(super) enum BandBase {
    DeflateRgb(Vec<u8>),
    RawRgb(Vec<u8>),
}

struct BoundedWriter {
    buf: Vec<u8>,
    limit: usize,
    exceeded: bool,
}

impl BoundedWriter {
    fn new(limit: usize) -> Self {
        Self {
            buf: Vec::new(),
            limit,
            exceeded: false,
        }
    }
}

impl Write for BoundedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.limit {
            self.exceeded = true;
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "compression budget exceeded",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl BandBase {
    pub(super) fn from_opaque_rgba(rgba: &[u8]) -> Result<Self> {
        if !rgba.len().is_multiple_of(4) {
            return Err("invalid RGBA band length".into());
        }
        let pixels = rgba.len() / 4;
        let raw_rgb_len = pixels * 3;
        // Only keep DEFLATE when it reduces RGB storage by at least 12.5%.
        // Incompressible photographic bands stay raw RGB to bound RAM at 3 B/px
        // and skip repeated decompression CPU across the batch.
        let deflate_limit = raw_rgb_len * 7 / 8;
        let mut encoder =
            DeflateEncoder::new(BoundedWriter::new(deflate_limit), Compression::fast());
        let mut scratch = Vec::with_capacity(CHUNK_PIXELS.min(pixels) * 3);
        let mut exceeded = false;

        for chunk in rgba.chunks(CHUNK_PIXELS * 4) {
            scratch.clear();
            for p in chunk.as_chunks::<4>().0 {
                if p[3] != 255 {
                    return Err("non-opaque pixels".into());
                }
                scratch.extend_from_slice(&p[..3]);
            }
            if !exceeded && let Err(err) = encoder.write_all(&scratch) {
                if encoder.get_ref().exceeded {
                    exceeded = true;
                } else {
                    return Err(err.into());
                }
            }
        }

        if !exceeded {
            match encoder.finish() {
                Ok(writer) if !writer.exceeded => return Ok(Self::DeflateRgb(writer.buf)),
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::WriteZero => {}
                Err(err) => return Err(err.into()),
            }
        } else {
            drop(encoder);
        }

        let mut raw = Vec::with_capacity(raw_rgb_len);
        for p in rgba.as_chunks::<4>().0 {
            raw.extend_from_slice(&p[..3]);
        }
        Ok(Self::RawRgb(raw))
    }

    pub(super) fn restore_rgba(&self, out: &mut [u8]) -> Result<()> {
        if !out.len().is_multiple_of(4) {
            return Err("invalid RGBA destination length".into());
        }
        match self {
            Self::RawRgb(rgb) => {
                if rgb.len() != (out.len() / 4) * 3 {
                    return Err("band RGB length mismatch".into());
                }
                for (src, dst) in rgb
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(out.as_chunks_mut::<4>().0)
                {
                    dst[0] = src[0];
                    dst[1] = src[1];
                    dst[2] = src[2];
                    dst[3] = 255;
                }
                Ok(())
            }
            Self::DeflateRgb(bytes) => {
                let mut decoder = DeflateDecoder::new(bytes.as_slice());
                let mut scratch = vec![0u8; CHUNK_PIXELS * 3];
                for chunk in out.chunks_mut(CHUNK_PIXELS * 4) {
                    let rgb_len = (chunk.len() / 4) * 3;
                    decoder.read_exact(&mut scratch[..rgb_len])?;
                    for (src, dst) in scratch[..rgb_len]
                        .as_chunks::<3>()
                        .0
                        .iter()
                        .zip(chunk.as_chunks_mut::<4>().0)
                    {
                        dst[0] = src[0];
                        dst[1] = src[1];
                        dst[2] = src[2];
                        dst[3] = 255;
                    }
                }
                let mut trailing = [0u8; 1];
                if decoder.read(&mut trailing)? != 0 {
                    return Err("trailing deflated band bytes".into());
                }
                Ok(())
            }
        }
    }

    pub(super) fn byte_len(&self) -> usize {
        match self {
            Self::DeflateRgb(v) | Self::RawRgb(v) => v.len(),
        }
    }

    pub(super) fn is_deflate(&self) -> bool {
        matches!(self, Self::DeflateRgb(_))
    }
}

pub(super) struct Sink<'a> {
    pub cache: &'a mut Strips,
    pub codec: &'a mut turbojpeg::Compressor,
    pub encode_time: &'a mut Duration,
}

pub(super) struct Frame {
    pub area: Rect,
    pub dpi: u32,
    pub limit: usize,
    pub paper: bool,
    pub damage: Option<Rect>,
}

impl Frame {
    pub fn encode(
        &self,
        bases: &mut Vec<BandBase>,
        fixed: Option<&Document>,
        mut paint: impl FnMut(&mut Pixmap, u32) -> Result<()>,
        sink: &mut Sink<'_>,
    ) -> Result<Vec<u8>> {
        let (w, h) = dimensions(self.area, self.dpi)?;
        let step = band_step(h)?;
        let zoom = f64::from(self.dpi) / 25.4;
        let origin = f64::from(h) + self.area.y0 * zoom;
        let pitch = w as usize * 4;
        let mut pixels = vec![0; pitch * ROWS];
        let mut output = Vec::new();
        let bands: Vec<_> = (0..h)
            .step_by(step as usize)
            .map(|start| {
                let end = (start + step).min(h);
                let top = start.saturating_sub(16);
                (start as usize, end as usize, top, (end + 16).min(h) - top)
            })
            .collect();
        if fixed.is_none() && bases.len() != bands.len() {
            return Err("band layout changed".into());
        }
        let changed = |i: usize| {
            fixed.is_some()
                || self.damage.is_some_and(|r| {
                    dirty(
                        r,
                        origin,
                        zoom,
                        (i * ROWS) as u32,
                        ((i + 1) * ROWS).min(h as usize) as u32,
                    )
                })
        };
        for (group, batch) in bands.chunks(self.limit).enumerate() {
            std::thread::scope(|scope| -> Result<()> {
                let mut tasks = Vec::new();
                if let Some(doc) = fixed {
                    for &(_, _, top, height) in batch {
                        let opts = tracedraw_render::RenderOptions {
                            paper: self.paper,
                            width: w,
                            height,
                            view: tracedraw_render::ViewTransform {
                                zoom,
                                origin_x: -self.area.x0 * zoom,
                                origin_y: origin - f64::from(top),
                                stretch_y: 1.,
                            },
                            ..Default::default()
                        };
                        tasks.push(tracedraw_core::workers::spawn_scoped(scope, move || {
                            tracedraw_render::render_page_on_one_thread(doc, doc.pages[0].id, &opts)
                        }));
                    }
                }
                let mut tasks = tasks.into_iter();
                for (j, &(start, end, top, height)) in batch.iter().enumerate() {
                    let ranges = start / ROWS..end.div_ceil(ROWS);
                    let raster = if ranges.clone().any(changed) {
                        let mut base = Pixmap::new(w, height).ok_or("band allocation failed")?;
                        if let Some(task) = tasks.next() {
                            let objects = task
                                .join()
                                .map_err(|_| "renderer panicked")?
                                .ok_or("band failed")?;
                            base.fill(tiny_skia::Color::WHITE);
                            base.draw_pixmap(
                                0,
                                0,
                                objects.as_ref(),
                                &Default::default(),
                                tiny_skia::Transform::identity(),
                                None,
                            );
                            drop(objects);
                            bases.push(BandBase::from_opaque_rgba(base.data())?);
                        } else {
                            bases[group * self.limit + j].restore_rgba(base.data_mut())?;
                        }
                        paint(&mut base, top)?;
                        Some(base)
                    } else {
                        None
                    };
                    // A JPEG strip can straddle two or more native bands. Preserve its prefix.
                    for i in ranges {
                        let first = i * ROWS;
                        let last = (first + ROWS).min(h as usize);
                        let lo = start.max(first);
                        let hi = end.min(last);
                        if changed(i) {
                            let data = raster.as_ref().ok_or("missing band")?.data();
                            pixels[(lo - first) * pitch..(hi - first) * pitch].copy_from_slice(
                                &data[(lo - top as usize) * pitch..(hi - top as usize) * pitch],
                            );
                        }
                        if hi != last {
                            continue;
                        }
                        let now = Instant::now();
                        let strip = if changed(i) {
                            let data = &pixels[..(last - first) * pitch];
                            if data.as_chunks::<4>().0.iter().any(|p| p[3] != 255) {
                                return Err("non-opaque pixels".into());
                            }
                            Some(turbojpeg::Image {
                                pixels: data,
                                width: w as usize,
                                height: last - first,
                                pitch,
                                format: turbojpeg::PixelFormat::RGBA,
                            })
                        } else {
                            None
                        };
                        sink.cache
                            .append(sink.codec, h as usize, i, strip, &mut output)?;
                        *sink.encode_time += now.elapsed();
                    }
                }
                Ok(())
            })?;
        }
        if fixed.is_some() {
            tracedraw_render::clear_kept_memory();
            let deflate_bands = bases.iter().filter(|b| b.is_deflate()).count();
            let raw_bands = bases.len() - deflate_bands;
            eprintln!(
                "base_bytes={} deflate_bands={} raw_bands={} concurrency={}",
                bases.iter().map(BandBase::byte_len).sum::<usize>(),
                deflate_bands,
                raw_bands,
                self.limit
            );
        }
        output.extend([255, 217]);
        Ok(output)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracedraw_core::Size;
    #[test]
    fn cross_band_updates_and_repeated_frame() -> Result<()> {
        for height_mm in [19., 91., 217.] {
            check_height(height_mm)?;
        }
        Ok(())
    }

    fn check_height(height_mm: f64) -> Result<()> {
        let mut frame = Frame {
            area: Rect::new(0., 0., 13., height_mm),
            dpi: 96,
            limit: 2,
            paper: false,
            damage: None,
        };
        let (w, h) = dimensions(frame.area, frame.dpi)?;
        let doc = Document::new("base", Size::new(13., height_mm));
        let mut codec = turbojpeg::Compressor::new()?;
        codec.set_quality(90)?;
        codec.set_subsamp(turbojpeg::Subsamp::None)?;
        let mut elapsed = Duration::ZERO;
        let mut sink = Sink {
            cache: &mut Strips::default(),
            codec: &mut codec,
            encode_time: &mut elapsed,
        };
        let mut bases = Vec::new();
        let edge = 128.min(h as usize - 1);
        for (index, row) in [edge - 1, edge, edge].into_iter().enumerate() {
            let paint = |pix: &mut Pixmap, top: u32| -> Result<()> {
                for (y, line) in pix.data_mut().chunks_exact_mut(w as usize * 4).enumerate() {
                    let absolute = y + top as usize;
                    for pixel in line.chunks_exact_mut(4) {
                        pixel[0] = absolute as u8;
                        if absolute == row {
                            pixel[1] = 0;
                        }
                    }
                }
                Ok(())
            };
            let zoom = 96. / 25.4;
            frame.damage = (index == 1).then(|| {
                Rect::new(
                    0.,
                    (h as f64 - edge as f64 - 1.) / zoom,
                    13.,
                    (h as f64 - edge as f64 + 1.) / zoom,
                )
            });
            let actual =
                frame.encode(&mut bases, (index == 0).then_some(&doc), paint, &mut sink)?;
            let mut reference = Pixmap::new(w, h).unwrap();
            reference.fill(tiny_skia::Color::WHITE);
            paint(&mut reference, 0)?;
            let expected = Strips::default().encode(
                sink.codec,
                turbojpeg::Image {
                    pixels: reference.data(),
                    width: w as usize,
                    height: h as usize,
                    pitch: w as usize * 4,
                    format: turbojpeg::PixelFormat::RGBA,
                },
                |_, _| true,
            )?;
            assert_eq!(actual, expected);
        }
        let count = (h as usize).div_ceil(ROWS);
        assert_eq!(sink.cache.hits, count + count.saturating_sub(2));
        Ok(())
    }

    #[test]
    fn band_base_adapts_between_deflate_rgb_and_raw_rgb() -> Result<()> {
        let pixels = 64 * 64;
        let flat = vec![255u8; pixels * 4];
        let flat_base = BandBase::from_opaque_rgba(&flat)?;
        assert!(flat_base.is_deflate());
        assert!(flat_base.byte_len() < pixels * 3 / 20);
        let mut restored = vec![0u8; flat.len()];
        flat_base.restore_rgba(&mut restored)?;
        assert_eq!(restored, flat);

        let mut noisy = vec![255u8; pixels * 4];
        let mut state = 0x1234_5678_9abc_def0u64;
        for px in noisy.as_chunks_mut::<4>().0 {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            px[0] = (state >> 56) as u8;
            px[1] = (state >> 48) as u8;
            px[2] = (state >> 40) as u8;
            px[3] = 255;
        }
        let noisy_base = BandBase::from_opaque_rgba(&noisy)?;
        assert!(!noisy_base.is_deflate());
        assert_eq!(noisy_base.byte_len(), pixels * 3);
        let mut restored_noisy = vec![0u8; noisy.len()];
        noisy_base.restore_rgba(&mut restored_noisy)?;
        assert_eq!(restored_noisy, noisy);

        let mut non_opaque = vec![255u8; 16];
        non_opaque[7] = 254;
        assert!(BandBase::from_opaque_rgba(&non_opaque).is_err());
        Ok(())
    }
}
