//! Render native bands, keeping only losslessly compressed backgrounds between units.
use super::{
    Document, Rect, Result, band_step, dimensions, dirty,
    jpeg_strips::{ROWS, Strips},
};
use flate2::{Compression, read::DeflateDecoder, write::DeflateEncoder};
use std::{
    io::{Read, Write},
    time::{Duration, Instant},
};
use tiny_skia::Pixmap;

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
        bases: &mut Vec<Vec<u8>>,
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
                            let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
                            encoder.write_all(base.data())?;
                            bases.push(encoder.finish()?);
                        } else {
                            let bytes = &bases[group * self.limit + j];
                            DeflateDecoder::new(bytes.as_slice()).read_exact(base.data_mut())?;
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
            eprintln!(
                "base_bytes={} concurrency={}",
                bases.iter().map(Vec::len).sum::<usize>(),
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
}
