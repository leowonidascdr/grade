//! Local lab only. One page, a named back panel, two top-level artistic text objects.
#[allow(dead_code)]
#[path = "../src/engine.rs"]
mod engine;
#[path = "support/jpeg_strips.rs"]
mod jpeg_strips;
#[cfg(target_os = "linux")]
#[path = "support/persistence.rs"]
mod lab;
#[path = "support/photo_fixture.rs"]
mod photo_fixture;
#[path = "support/plan.rs"]
mod plan;
#[path = "support/rgb_diff.rs"]
mod rgb_diff;
#[path = "support/streaming.rs"]
mod streaming;
use grade_connector_ipc::{economy::Economy, sha256_hex};
use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Instant,
};
use tracedraw_core::{Affine, Document, Rect, ShapeKind, document::Shape};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn set_density(jpeg: &mut [u8], dpi: u16) -> Result<()> {
    // JFIF APP0 immediately after SOI. Reject any other encoder layout.
    if jpeg.len() < 20 || !jpeg.starts_with(b"\xff\xd8\xff\xe0\x00\x10JFIF\x00") {
        return Err("unexpected JPEG header".into());
    }
    jpeg[13] = 1;
    jpeg[14..16].copy_from_slice(&dpi.to_be_bytes());
    jpeg[16..18].copy_from_slice(&dpi.to_be_bytes());
    Ok(())
}

fn dimensions(area: Rect, dpi: u32) -> Result<(u32, u32)> {
    if !matches!(dpi, 96 | 150 | 300) {
        return Err("expected 96, 150 or 300 DPI".into());
    }
    let pixels = |mm: f64| tracedraw_render::whole_pixels(mm * f64::from(dpi) / 25.4) as u32;
    let (w, h) = (pixels(area.width()), pixels(area.height()));
    if w == 0 || h == 0 || w > 65500 || h > 65500 {
        return Err("invalid JPEG dimensions".into());
    }
    Ok((w, h))
}

fn memory_plan(w: u32, h: u32, batch: usize, available_mib: u64) -> Result<usize> {
    if !(1..=8).contains(&batch) {
        return Err("invalid batch".into());
    }
    let frame = (4 * u64::from(w) * u64::from(h)).div_ceil(1 << 20);
    // Allow space for reference renders, bands and codec scratch; reserve host headroom.
    if frame * 10 + 384 > available_mib.saturating_mul(3) / 4 {
        return Err("insufficient memory for requested DPI".into());
    }
    Ok(batch.min((256 / frame).clamp(1, 8) as usize))
}

fn available() -> Result<u64> {
    let info = fs::read_to_string("/proc/meminfo")?;
    let kib = info
        .lines()
        .find_map(|s| s.strip_prefix("MemAvailable:"))
        .and_then(|v| v.split_whitespace().next())
        .ok_or("no memory telemetry")?
        .parse::<u64>()?;
    let actual = kib / 1024;
    match env::var("GRADE_LAB_AVAILABLE_MIB") {
        Ok(cap) => Ok(actual.min(cap.parse()?)),
        Err(env::VarError::NotPresent) => Ok(actual),
        Err(e) => Err(e.into()),
    }
}

fn memory_mark(stage: &str) {
    if let Ok(status) = fs::read_to_string("/proc/self/status") {
        let read = |prefix: &str| {
            status
                .lines()
                .find(|line| line.starts_with(prefix))
                .unwrap_or("")
        };
        eprintln!("phase={stage} {} {}", read("VmRSS:"), read("VmHWM:"));
    }
}

fn render(
    doc: &Document,
    area: Rect,
    dpi: u32,
    serial: bool,
    paper: bool,
) -> Result<tiny_skia::Pixmap> {
    let (width, height) = dimensions(area, dpi)?;
    let zoom = f64::from(dpi) / 25.4;
    memory_mark("before-render");
    let opts = tracedraw_render::RenderOptions {
        paper,
        width,
        height,
        view: tracedraw_render::ViewTransform {
            zoom,
            origin_x: -area.x0 * zoom,
            origin_y: f64::from(height) + area.y0 * zoom,
            stretch_y: 1.,
        },
        ..Default::default()
    };
    let page = doc.pages[0].id;
    let objects = if serial {
        let mut raster = tiny_skia::Pixmap::new(width, height).ok_or("canvas failed")?;
        let step = band_step(height)?;
        let stride = width as usize * 4;
        for y in (0..height).step_by(step as usize) {
            let end = (y + step).min(height);
            let top = y.saturating_sub(16);
            let mut band = opts.clone();
            band.height = (end + 16).min(height) - top;
            band.view.origin_y -= f64::from(top);
            let strip = tracedraw_render::render_page_on_one_thread(doc, page, &band)
                .ok_or("band failed")?;
            raster.data_mut()[y as usize * stride..end as usize * stride].copy_from_slice(
                &strip.data()[(y - top) as usize * stride..(end - top) as usize * stride],
            );
        }
        raster
    } else {
        tracedraw_render::render_page(doc, page, &opts).ok_or("render failed")?
    };
    memory_mark("after-render");
    let mut out = tiny_skia::Pixmap::new(width, height).ok_or("canvas failed")?;
    out.fill(tiny_skia::Color::WHITE);
    out.draw_pixmap(
        0,
        0,
        objects.as_ref(),
        &Default::default(),
        tiny_skia::Transform::identity(),
        None,
    );
    memory_mark("after-white");
    Ok(out)
}

fn band_step(h: u32) -> Result<u32> {
    let cores = std::thread::available_parallelism()?.get().min(16) as u32;
    Ok(h.div_ceil(cores).div_ceil(16) * 16)
}

fn dirty(rect: Rect, origin: f64, zoom: f64, start: u32, end: u32) -> bool {
    origin - rect.y1 * zoom - 2. < f64::from(end) && origin - rect.y0 * zoom + 2. > f64::from(start)
}

fn fields(doc: &Document, numeric: bool) -> impl Iterator<Item = &Shape> {
    doc.pages[0]
        .layers
        .iter()
        .filter(|l| l.visible && !l.locked)
        .flat_map(|l| &l.shapes)
        .filter(move |s| {
            if !s.visible || s.locked {
                return false;
            }
            let ShapeKind::Text { spans, .. } = &s.kind else {
                return false;
            };
            let [span] = spans.as_slice() else {
                return false;
            };
            let text = span.text.trim();
            if numeric {
                (1..=3).contains(&text.len()) && text.bytes().all(|c| c.is_ascii_digit())
            } else {
                text.eq_ignore_ascii_case("NOME")
            }
        })
}

fn field(doc: &Document, area: Rect, numeric: bool) -> Result<Shape> {
    let mut found = fields(doc, numeric).filter(|s| area.contains(s.bounds().center()));
    let shape = found.next().ok_or("missing editable text")?;
    if found.next().is_some() {
        return Err("ambiguous text".into());
    }
    if let ShapeKind::Text { spans, .. } = &shape.kind {
        if !tracedraw_text::fonts().has_family(&spans[0].font_family) {
            return Err("missing font".into());
        }
        eprintln!("field {:?} font {}", shape.id, spans[0].font_family);
    }
    Ok(shape.clone())
}

fn replace(doc: &mut Document, source: &Shape, value: &str, area: Rect) -> Result<()> {
    let shape = doc.find_shape_mut(source.id).ok_or("lost field")?;
    *shape = source.clone();
    let ShapeKind::Text { spans, .. } = &mut shape.kind else {
        return Err("wrong field".into());
    };
    spans[0].text = value.to_owned();
    let bounds = shape.bounds();
    let dx = source.bounds().center().x - bounds.center().x;
    shape.transform = Affine::translate((dx, 0.)) * source.transform;
    let b = shape.bounds();
    if b.width() <= 0. || !area.contains(b.center()) || b.width() > area.width() * 0.72 {
        return Err(format!("check fit: {value}").into());
    }
    Ok(())
}

fn open_master(path: &Path, bytes: &[u8]) -> Result<(Document, usize, Vec<String>)> {
    let is_tdraw = path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("tdraw"));
    if is_tdraw {
        let doc = Document::from_tdraw_bytes(bytes).map_err(|e| e.to_string())?;
        Ok((doc, 0, Vec::new()))
    } else {
        let (doc, report) =
            tracedraw_cdr::open_bytes(bytes, "Fixture").map_err(|e| e.to_string())?;
        Ok((doc, report.skipped_objects, report.warnings))
    }
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    #[cfg(target_os = "linux")]
    if args.len() == 2 && env::args_os().nth(1).is_some_and(|s| s == "recover") {
        return lab::recover(
            &PathBuf::from(args.nth(1).ok_or("directory required")?).canonicalize()?,
        );
    }
    if args.len() == 3 && env::args_os().nth(1).is_some_and(|s| s == "compare-rgb") {
        let first = PathBuf::from(args.nth(1).ok_or("reference required")?);
        let second = PathBuf::from(args.next().ok_or("candidate required")?);
        return rgb_diff::compare(&first, &second);
    }
    if matches!(args.len(), 2 | 3)
        && env::args_os()
            .nth(1)
            .is_some_and(|s| s == "make-photo-fixture")
    {
        let out = PathBuf::from(args.nth(1).ok_or("output path required")?);
        let profile = args
            .next()
            .map(|s| s.into_string().map_err(|_| "invalid profile"))
            .transpose()?
            .unwrap_or_else(|| "photo".to_string());
        return photo_fixture::generate(&out, &profile);
    }
    let master = PathBuf::from(args.next().ok_or("CDR required")?);
    let list = fs::read_to_string(args.next().ok_or("CSV required")?)?;
    let dir = PathBuf::from(args.next().ok_or("new directory required")?);
    let panel = args
        .next()
        .ok_or("panel name required")?
        .into_string()
        .map_err(|_| "invalid panel")?;
    let mode = args
        .next()
        .ok_or("blob or files required")?
        .into_string()
        .map_err(|_| "bad mode")?;
    let batch: usize = args
        .next()
        .ok_or("batch required")?
        .to_string_lossy()
        .parse()?;
    // External references are strict. Sampling is a separate lab experiment.
    let mut extra = args.next();
    let no_bpc = extra.as_deref() == Some(std::ffi::OsStr::new("--no-bpc"));
    if no_bpc {
        extra = args.next();
    }
    // Separate the desktop paper/merge-mode behavior from the JPEG encoder.
    let proof = extra.as_deref() == Some(std::ffi::OsStr::new("--proof-rgb"));
    let desktop = proof || extra.as_deref() == Some(std::ffi::OsStr::new("--tracedraw-rgb"));
    let paper = desktop || extra.as_deref() == Some(std::ffi::OsStr::new("--paper"));
    if paper {
        extra = args.next();
    }
    if no_bpc && !desktop {
        return Err("--no-bpc requires a desktop RGB mode".into());
    }
    let bpc = desktop && !no_bpc;
    let mut lines = list.lines();
    if lines.next() != Some("Nome;Numero") {
        return Err("expected Nome;Numero".into());
    }
    let bytes = fs::read(&master)?;
    let revision = sha256_hex(&bytes);
    engine::init_engine();
    let (mut doc, skipped_objects, mut warnings) = open_master(&master, &bytes)?;
    engine::prepare_with_black_point_compensation(&mut doc, &mut warnings, bpc);
    if paper {
        let active = tracedraw_core::color::engine::icc();
        if doc.cmyk_profile.is_some() {
            let engine = active.as_ref().ok_or("missing CMYK profile")?;
            if engine.black_point_compensation() != bpc || engine.rgb_profile().is_some() {
                return Err("unexpected RGB or black point setting".into());
            }
            let transform = tracedraw_core::icc::Transform::new(
                engine.cmyk_profile().ok_or("missing CMYK profile")?,
                engine.display_profile(),
                engine.intent(),
                bpc,
            )
            .ok_or("CMYK profile cannot convert to sRGB")?;
            eprintln!("cmyk_to_srgb_bpc={}", transform.has_bpc());
        }
        eprintln!(
            "paper=true desktop_rgb={desktop} cmyk_icc={} bpc={bpc}",
            doc.cmyk_profile.is_some()
        );
    }
    eprintln!("skipped {skipped_objects} warnings {warnings:?}");
    if skipped_objects != 0 || doc.pages.len() != 1 {
        return Err("review import".into());
    }
    let page = doc.pages[0].id;
    let all = doc.content_bounds(page)?.ok_or("empty document")?;
    let mut candidates = doc.pages[0]
        .layers
        .iter()
        .filter(|l| l.visible)
        .flat_map(|l| &l.shapes)
        .filter(|s| {
            s.visible && s.name.is_some() && (panel == "auto" || s.name.as_deref() == Some(&panel))
        })
        .map(Shape::bounds)
        .filter(|area| {
            fields(&doc, false).any(|s| area.contains(s.bounds().center()))
                && fields(&doc, true).any(|s| area.contains(s.bounds().center()))
        });
    let area = candidates.next().ok_or("panel missing")?;
    if candidates.any(|b| b != area)
        || !(1.0..=2100.).contains(&area.width())
        || !(1.0..=2100.).contains(&area.height())
    {
        return Err("review panel".into());
    }
    drop(candidates);
    let name = field(&doc, area, false)?;
    let number = field(&doc, area, true)?;
    let stamp = extra.as_deref() == Some(std::ffi::OsStr::new("--dpi"));
    let dpi = if stamp {
        let dpi = args
            .next()
            .ok_or("missing DPI")?
            .to_string_lossy()
            .parse::<u32>()?;
        extra = args.next();
        dpi
    } else {
        96
    };
    let (w, h) = dimensions(area, dpi)?;
    let sampled = extra.as_deref() == Some(std::ffi::OsStr::new("--sampled"));
    let reference = if sampled {
        None
    } else {
        extra.map(PathBuf::from)
    };
    let cached = sampled || reference.is_some();
    if proof && (cached || !stamp) {
        return Err("RGB proof requires --dpi and an uncached render".into());
    }
    let mut strips = false;
    let mut cache = if desktop {
        jpeg_strips::Strips::tracedraw()
    } else {
        jpeg_strips::Strips::default()
    };
    let mut serial = false;
    let mut stream_req: Option<Option<usize>> = None;
    let mut bases = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--stream" && reference.is_some() && stream_req.is_none() && !serial && !strips {
            let raw = args
                .next()
                .ok_or("missing concurrency")?
                .to_string_lossy()
                .into_owned();
            if raw == "auto" {
                stream_req = Some(None);
            } else {
                let limit = raw.parse::<usize>()?;
                if !matches!(limit, 1..=4) {
                    return Err("expected concurrency 1..4 or auto".into());
                }
                stream_req = Some(Some(limit));
            }
            strips = true;
            continue;
        }
        if arg == "--strips" && cached && !strips {
            strips = true;
            continue;
        }
        if arg == "--serial-bands" && reference.is_some() && !serial && stream_req.is_none() {
            serial = true;
            continue;
        }
        return Err("unexpected argument".into());
    }
    let rows: Vec<_> = lines.collect();
    let (batch, stream, stream_plan) = if let Some(req) = stream_req {
        if !(1..=8).contains(&batch) {
            return Err("invalid batch".into());
        }
        let art = plan::inspect_art_memory(&doc, area);
        let input = plan::ParallelismInput {
            width: w,
            height: h,
            band_step: band_step(h)?,
            units: rows.len(),
            cores: std::thread::available_parallelism()?.get(),
            available_mib: available()?,
            available_pct: Economy::available_pct(),
            art,
        };
        let chosen = match req {
            None => plan::select_concurrency(input)?,
            Some(limit) => plan::validate_concurrency(input, limit)?,
        };
        let frame_mib = (4 * u64::from(w) * u64::from(h)).div_ceil(1 << 20);
        let capped_batch = batch.min((256 / frame_mib).clamp(1, 8) as usize);
        eprintln!(
            "stream_plan mode={} concurrency={} est_peak_mib={} base_reserve_mib={} bitmap_mib={} raster_pct={} low_compress={} reason={}",
            if req.is_none() { "auto" } else { "fixed" },
            chosen.concurrency,
            chosen.estimated_peak_mib,
            chosen.base_reserve_mib,
            art.bitmap_mib,
            art.raster_coverage_pct,
            art.low_compressibility(),
            chosen.reason
        );
        (capped_batch, Some(chosen.concurrency), Some(chosen))
    } else {
        (memory_plan(w, h, batch, available()?)?, None, None)
    };
    eprintln!("{w}x{h} dpi={dpi} batch={batch}");
    let preview = |d: &Document, file: &str| -> Result<()> {
        tracedraw_render::render_area_image(d, page, all, 16.)
            .ok_or("preview failed")?
            .save_png(dir.join(file))?;
        Ok(())
    };

    let mut codec = turbojpeg::Compressor::new()?;
    codec.set_quality(90)?;
    codec.set_subsamp(turbojpeg::Subsamp::None)?;
    let start = Instant::now();
    // A single immutable base per document revision, panel and resolution.
    // No raster survives a change of job, font setup or color profile.
    let mut background = None;
    let mut frame = None;
    let mut previous: Option<(&str, &str)> = None;
    let (mut edits, mut repainted, mut checks) = (0, 0, 0);
    let mut check_time = std::time::Duration::ZERO;
    let mut render_time = std::time::Duration::ZERO;
    let mut encode_time = std::time::Duration::ZERO;
    let producer = |id: u32| -> Result<Vec<u8>> {
        let i = id as usize - 1;
        let line = rows[i];
        if i == 0 {
            preview(&doc, "before.png")?;
        }
        if Economy::critical(Economy::available_pct()) {
            return Err("memory pressure".into());
        }
        if let Some(chosen) = stream_plan {
            if available()? < chosen.base_reserve_mib.min(256) {
                return Err("insufficient memory for streaming".into());
            }
        } else {
            memory_plan(w, h, batch, available()?)?;
        }
        let (n, v) = line.split_once(';').ok_or("bad row")?;
        if n.is_empty() || v.is_empty() || !v.bytes().all(|c| c.is_ascii_digit()) {
            return Err("invalid player".into());
        }
        let mut damage: Option<Rect> = None;
        for (source, value, old) in [
            (&name, n, previous.map(|p| p.0)),
            (&number, v, previous.map(|p| p.1)),
        ] {
            if old == Some(value) {
                continue;
            }
            let before = doc.find_shape(source.id).ok_or("missing source")?.bounds();
            replace(&mut doc, source, value, area)?;
            let changed = before.union(doc.find_shape(source.id).ok_or("missing target")?.bounds());
            damage = Some(damage.map_or(changed, |r| r.union(changed)));
            edits += 1;
        }
        previous = Some((n, v));
        if i == 0 {
            preview(&doc, "after.png")?
        }
        let now = Instant::now();
        let zoom = f64::from(dpi) / 25.4;
        let mut paint_text = |strip: &mut tiny_skia::Pixmap, top: u32| -> Result<()> {
            repainted += 1;
            let view = tracedraw_render::ViewTransform {
                zoom,
                origin_x: -area.x0 * zoom,
                origin_y: f64::from(h) + area.y0 * zoom - f64::from(top),
                stretch_y: 1.,
            };
            for shape in doc.pages[0]
                .layers
                .iter()
                .flat_map(|l| &l.shapes)
                .filter(|s| s.id == name.id || s.id == number.id)
            {
                let tracedraw_core::Fill::Solid(color) = shape.fill else {
                    return Err("solid text required".into());
                };
                if shape.stroke.is_some() || !shape.effects.is_empty() || shape.opacity != 1.0 {
                    return Err("unsupported text effects".into());
                }
                let path = tracedraw_render::to_sk_path_in(view.affine(), &shape.page_path())
                    .ok_or("text outline missing")?;
                let mut paint = tiny_skia::Paint::default();
                paint.set_color(tracedraw_render::sk_color(color));
                strip.fill_path(
                    &path,
                    &paint,
                    tiny_skia::FillRule::Winding,
                    tiny_skia::Transform::identity(),
                    None,
                );
            }
            Ok(())
        };
        let mut fixed = (cached && i == 0).then(|| doc.clone());
        if let Some(base) = fixed.as_mut() {
            for layer in &mut base.pages[0].layers {
                layer
                    .shapes
                    .retain(|s| s.id != name.id && s.id != number.id);
            }
        }
        let mut jpeg = if let Some(limit) = stream {
            let mut sink = streaming::Sink {
                cache: &mut cache,
                codec: &mut codec,
                encode_time: &mut encode_time,
            };
            let before = *sink.encode_time;
            let bytes = streaming::Frame {
                paper,
                area,
                dpi,
                limit,
                damage,
            }
            .encode(&mut bases, fixed.as_ref(), paint_text, &mut sink)?;
            render_time += now.elapsed().saturating_sub(encode_time - before);
            bytes
        } else {
            if let Some(base_doc) = fixed {
                background = Some(render(&base_doc, area, dpi, serial, paper)?);
                frame = background.clone();
                memory_mark("frame-copy");
            }
            let full;
            let pm = if let Some(base) = &background {
                let out = frame.as_mut().ok_or("missing cached frame")?;
                let zoom = f64::from(dpi) / 25.4;
                // Match the pinned renderer's 16-row alignment and margins for
                // unblurred parallel bands. Different origins affect edge rounding.
                let (w, h) = (base.width(), base.height());
                let step = band_step(h)?;
                let stride = w as usize * 4;
                for y in (0..h).step_by(step as usize) {
                    let end = (y + step).min(h);
                    if i > 0
                        && !damage
                            .is_some_and(|r| dirty(r, f64::from(h) + area.y0 * zoom, zoom, y, end))
                    {
                        continue;
                    }
                    let top = y.saturating_sub(16);
                    let bottom = (end + 16).min(h);
                    let mut strip = base
                        .clone_rect(
                            tiny_skia::IntRect::from_xywh(0, top as i32, w, bottom - top)
                                .ok_or("band")?,
                        )
                        .ok_or("invalid strip")?;
                    paint_text(&mut strip, top)?;
                    out.data_mut()[y as usize * stride..end as usize * stride].copy_from_slice(
                        &strip.data()[(y - top) as usize * stride..(end - top) as usize * stride],
                    );
                }
                &*out
            } else {
                full = render(&doc, area, dpi, false, paper)?;
                &full
            };
            render_time += now.elapsed();
            if sampled && (i == 0 || id.is_multiple_of(100) || i + 1 == rows.len()) {
                let now = Instant::now();
                let baseline = render(&doc, area, dpi, false, paper)?;
                if pm.data() != baseline.data() {
                    return Err(format!("cached pixels diverged at {id}").into());
                }
                checks += 1;
                check_time += now.elapsed();
            }
            let now = Instant::now();
            let (width, height) = (pm.width() as usize, pm.height() as usize);
            let pixels = pm.data();
            if pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255) {
                return Err("non-opaque pixels".into());
            }
            let image = turbojpeg::Image {
                pixels,
                width,
                height,
                pitch: width * 4,
                format: turbojpeg::PixelFormat::RGBA,
            };
            if proof {
                // Diagnostics are separate from the durable output journal. Use the same
                // opaque raster to isolate the encoder from compositing and text layout.
                let samples = dir.join("diagnostics");
                if id == 1 {
                    fs::create_dir(&samples)?;
                    fs::create_dir(samples.join("turbo"))?;
                    fs::create_dir(samples.join("segmented"))?;
                }
                pm.save_png(samples.join(format!("{id:04}.png")))?;
                let mut turbo = codec.compress_to_vec(image)?;
                let mut segmented =
                    jpeg_strips::Strips::tracedraw().encode(&mut codec, image, |_, _| true)?;
                for (folder, data) in [("turbo", &mut turbo), ("segmented", &mut segmented)] {
                    set_density(data, dpi as u16)?;
                    fs::write(samples.join(folder).join(format!("{id:04}.jpg")), data)?;
                }
            }
            let bytes = if strips {
                let zoom = f64::from(dpi) / 25.4;
                cache.encode(&mut codec, image, |start, end| {
                    damage.is_some_and(|r| {
                        dirty(
                            r,
                            f64::from(h) + area.y0 * zoom,
                            zoom,
                            start as u32,
                            end as u32,
                        )
                    })
                })?
            } else if desktop {
                jpeg_strips::encode_rgb(image)?
            } else {
                codec.compress_to_vec(image)?
            };
            encode_time += now.elapsed();
            bytes
        };
        if stamp {
            set_density(&mut jpeg, dpi as u16)?;
        }

        if id == 1 {
            memory_mark("first-encode");
        }
        if let Some(root) = &reference {
            let expected = fs::read(root.join(format!("{id:04}.jpg")))?;
            let matches = if strips && stream.is_none() && jpeg != expected {
                jpeg_strips::check_reference(&expected, &jpeg, w as usize, h as usize)?;
                let rgb = turbojpeg::PixelFormat::RGB;
                let a = turbojpeg::decompress(&expected, rgb)?;
                let b = turbojpeg::decompress(&jpeg, rgb)?;
                (a.width, a.height, a.pixels) == (b.width, b.height, b.pixels)
            } else {
                expected == jpeg
            };
            if !matches {
                return Err(format!("cached rendering diverged at {id}").into());
            }
        }
        #[cfg(target_os = "linux")]
        if (id == 1 || id.is_multiple_of(50))
            && let Ok(status) = fs::read_to_string("/proc/self/status")
            && let Some(rss) = status.lines().find(|line| line.starts_with("VmRSS:"))
        {
            eprintln!("id={id} {rss}");
        }
        Ok(jpeg)
    };
    #[cfg(target_os = "linux")]
    lab::persist(&dir, &mode, batch, rows.len().try_into()?, producer)?;
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (producer, mode, batch);
        Err::<(), _>("Linux required")?;
    }
    if strips {
        eprintln!("jpeg_hits={} jpeg_misses={}", cache.hits, cache.misses);
    }
    eprintln!(
        "render and persist ms {} render {} encode {} cached {}",
        start.elapsed().as_millis(),
        render_time.as_millis(),
        encode_time.as_millis(),
        cached
    );
    eprintln!(
        "edits={edits} bands={repainted} exact_checks={checks} check_ms={}",
        check_time.as_millis()
    );
    if revision != sha256_hex(&fs::read(master)?) {
        return Err("source changed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn print_size_and_budget() {
        let area = Rect::new(0., 0., 602.18, 815.25);
        let (w, h) = dimensions(area, 300).unwrap();
        assert_eq!((w, h), (7113, 9629));
        assert!(memory_plan(w, h, 8, 200).is_err());
        assert!(memory_plan(w, h, 8, 3200).is_err());
        assert_eq!(memory_plan(w, h, 8, 4096).unwrap(), 1);
        assert_eq!(memory_plan(2276, 3082, 8, 4096).unwrap(), 8);
    }
    #[test]
    fn damage_covers_both_footprints() {
        let old = Rect::new(1., 5., 8., 12.);
        let new = Rect::new(2., 40., 9., 51.);
        let damage = old.union(new);
        assert!(dirty(damage, 64., 1., 0, 16));
        assert!(dirty(damage, 64., 1., 48, 64));
        assert!(!dirty(damage, 64., 1., 80, 96));
    }
    #[test]
    fn ambiguous_numbers_and_locked_layers() {
        use tracedraw_core::{Engine, Point, Size, document::TextSpan};
        let mut doc = Document::new("test", Size::new(200., 200.));
        let mut engine = Engine::new(doc.clone());
        for text in ["NOME", "07", "11", "G COSTAS"] {
            let shape = Shape::new(
                engine.new_shape_id(),
                ShapeKind::Text {
                    spans: vec![TextSpan::new(text, "Arial", 10.)],
                    origin: Point::new(30., 30.),
                    frame: None,
                    align: Default::default(),
                    para: Default::default(),
                    on_path: None,
                },
            );
            doc.pages[0].layers[0].shapes.push(shape);
        }
        assert_eq!(fields(&doc, false).count(), 1);
        assert_eq!(fields(&doc, true).count(), 2);
        assert_eq!(
            field(&doc, Rect::new(0., 0., 200., 200.), true)
                .unwrap_err()
                .to_string(),
            "ambiguous text"
        );
        doc.pages[0].layers[0].locked = true;
        assert_eq!(fields(&doc, true).count(), 0);
    }
    #[test]
    fn reject_unknown_encoder_metadata() {
        assert!(set_density(&mut [0; 20], 300).is_err());
    }
}
