//! Local lab only. One page, a named back panel, two top-level artistic text objects.
#[allow(dead_code)]
#[path = "../src/engine.rs"]
mod engine;
#[cfg(target_os = "linux")]
#[path = "support/persistence.rs"]
mod lab;
use grade_connector_ipc::{economy::Economy, sha256_hex};
use std::{env, fs, path::PathBuf, time::Instant};
use tracedraw_core::{Affine, Document, Rect, ShapeKind, document::Shape};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn field(doc: &Document, area: Rect, label: &str) -> Result<Shape> {
    let mut found = doc.pages[0].layers.iter().filter(|l|l.visible).flat_map(|l|&l.shapes).filter(|s| {
        s.visible && !s.locked && matches!(&s.kind,ShapeKind::Text{spans,..} if spans.len()==1 && spans[0].text==label) && area.contains(s.bounds().center())
    });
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

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    #[cfg(target_os = "linux")]
    if args.len() == 2 && env::args_os().nth(1).is_some_and(|s| s == "recover") {
        return lab::recover(
            &PathBuf::from(args.nth(1).ok_or("directory required")?).canonicalize()?,
        );
    }
    let master = PathBuf::from(args.next().ok_or("CDR required")?);
    let list = fs::read_to_string(args.next().ok_or("CSV required")?)?;
    let dir = PathBuf::from(args.next().ok_or("new directory required")?);
    let panel = args
        .next()
        .ok_or("panel name required")?
        .into_string()
        .map_err(|_| "invalid panel")?;
    let mut lines = list.lines();
    if lines.next() != Some("Nome;Numero") {
        return Err("expected Nome;Numero".into());
    }
    let bytes = fs::read(&master)?;
    let revision = sha256_hex(&bytes);
    engine::init_engine();
    let (mut doc, mut report) =
        tracedraw_cdr::open_bytes(&bytes, "Fixture").map_err(|e| e.to_string())?;
    engine::prepare_loaded_document(&mut doc, &mut report.warnings);
    eprintln!(
        "skipped {} warnings {:?}",
        report.skipped_objects, report.warnings
    );
    if report.skipped_objects != 0 || doc.pages.len() != 1 {
        return Err("review import".into());
    }
    let page = doc.pages[0].id;
    let all = doc.content_bounds(page)?.ok_or("empty document")?;
    let mut candidates = doc.pages[0]
        .layers
        .iter()
        .filter(|l| l.visible)
        .flat_map(|l| &l.shapes)
        .filter(|s| s.visible && s.name.as_deref() == Some(&panel))
        .map(Shape::bounds);
    let area = candidates.next().ok_or("panel missing")?;
    if candidates.any(|b| b != area)
        || !(1.0..=2100.).contains(&area.width())
        || !(1.0..=2100.).contains(&area.height())
    {
        return Err("review panel".into());
    }
    let name = field(&doc, area, "NOME")?;
    let number = field(&doc, area, "10")?;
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
    // A cached overlay changes compositing order. Only permit it as an
    // equivalence experiment with a full-render reference for every row.
    let reference = args.next().map(PathBuf::from);
    if args.next().is_some() {
        return Err("unexpected argument".into());
    }
    let rows: Vec<_> = lines.collect();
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
    let mut background = None;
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
        let (n, v) = line.split_once(';').ok_or("bad row")?;
        if n.is_empty() || v.is_empty() || !v.bytes().all(|c| c.is_ascii_digit()) {
            return Err("invalid player".into());
        }
        replace(&mut doc, &name, n, area)?;
        replace(&mut doc, &number, v, area)?;
        if i == 0 {
            preview(&doc, "after.png")?
        }
        let now = Instant::now();
        if reference.is_some() && background.is_none() {
            let is_text = |s: &Shape| s.id == name.id || s.id == number.id;
            let mut fixed = doc.clone();
            for layer in &mut fixed.pages[0].layers {
                layer.shapes.retain(|s| !is_text(s));
            }
            background = Some(
                tracedraw_render::render_area_image(&fixed, page, area, 96.)
                    .ok_or("background failed")?,
            );
            for layer in &mut doc.pages[0].layers {
                layer.shapes.retain(is_text);
            }
        }
        let pm = if let Some(base) = &background {
            let mut out = base.clone();
            let zoom = 96. / 25.4;
            // Match the pinned renderer's 16-row alignment and margins for
            // unblurred parallel bands. Different origins affect edge rounding.
            let (w, h) = (base.width(), base.height());
            let cores = std::thread::available_parallelism()?.get().min(16) as u32;
            let step = h.div_ceil(cores).div_ceil(16) * 16;
            let stride = w as usize * 4;
            for y in (0..h).step_by(step as usize) {
                let end = (y + step).min(h);
                let top = y.saturating_sub(16);
                let bottom = (end + 16).min(h);
                let mut strip = base
                    .clone_rect(
                        tiny_skia::IntRect::from_xywh(0, top as i32, w, bottom - top)
                            .ok_or("band")?,
                    )
                    .ok_or("invalid strip")?;
                let view = tracedraw_render::ViewTransform {
                    zoom,
                    origin_x: -area.x0 * zoom,
                    origin_y: f64::from(base.height()) + area.y0 * zoom - f64::from(top),
                    stretch_y: 1.,
                };
                for shape in doc.pages[0].layers.iter().flat_map(|l| &l.shapes) {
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
                out.data_mut()[y as usize * stride..end as usize * stride].copy_from_slice(
                    &strip.data()[(y - top) as usize * stride..(end - top) as usize * stride],
                );
            }
            out
        } else {
            tracedraw_render::render_area_image(&doc, page, area, 96.).ok_or("render failed")?
        };
        render_time += now.elapsed();
        let now = Instant::now();
        let (width, height) = (pm.width() as usize, pm.height() as usize);
        let pixels = pm.take();
        if pixels.as_chunks::<4>().0.iter().any(|p| p[3] != 255) {
            return Err("non-opaque pixels".into());
        }
        let jpeg = codec.compress_to_vec(turbojpeg::Image {
            pixels: &pixels,
            width,
            height,
            pitch: width * 4,
            format: turbojpeg::PixelFormat::RGBA,
        })?;
        encode_time += now.elapsed();
        if let Some(root) = &reference
            && fs::read(root.join(format!("{id:04}.jpg")))? != jpeg
        {
            return Err(format!("cached rendering diverged at {id}").into());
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
    eprintln!(
        "render and persist ms {} render {} encode {} cached {}",
        start.elapsed().as_millis(),
        render_time.as_millis(),
        encode_time.as_millis(),
        reference.is_some()
    );
    if revision != sha256_hex(&fs::read(master)?) {
        return Err("source changed".into());
    }
    Ok(())
}
