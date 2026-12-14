//! Isolated, synthetic TraceDraw experiment. No user documents or production IPC.
mod support;
use grade_connector_ipc::{MIB, sample_process_memory, sha256_hex};
use image::codecs::jpeg::JpegEncoder;
use serde_json::json;
use std::{env, fs, io, path::PathBuf, time::Instant};
use tracedraw_core::{Command, Engine, ShapeKind};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mode = args.next().ok_or("expected reuse, reload or fixed")?;
    if !matches!(mode.as_str(), "reuse" | "reload" | "fixed") {
        return Err("unknown mode".into());
    }
    let dir = PathBuf::from(args.next().ok_or("expected new output directory")?);
    let count = args
        .next()
        .unwrap_or("320".into())
        .parse::<std::num::NonZeroUsize>()?
        .get();
    let offset = args.next().unwrap_or("0".into()).parse::<usize>()?;
    offset.checked_add(count).ok_or("unit range overflow")?;
    fs::create_dir(&dir)?;
    tracedraw_text::install();
    tracedraw_io::emf::install();
    let master = dir.join("master.tdraw");
    let (objects, _) = support::build_garment_fixture(&master, "Jersey", 300., 200., 45)?;
    let hash = sha256_hex(&fs::read(&master)?);
    let open = || -> Result<_, Box<dyn std::error::Error>> {
        let mut engine = Engine::new(tracedraw_io::load_native(&master)?);
        engine.set_max_history(1);
        Ok(engine)
    };
    let mut engine = open()?;
    let mut samples = Vec::new();
    let mut hashes = Vec::new();
    let mut times = Vec::new();
    let mut rgb = Vec::new();
    let mut jpeg = Vec::new();
    let start = Instant::now();
    for unit in 1..=count {
        let t = Instant::now();
        if mode == "reload" && unit > 1 {
            drop(engine);
            engine = open()?;
        }
        let number = unit + offset;
        let id = if mode == "fixed" { 1 } else { number };
        let edit = |name: &str, text: String| -> Result<_, io::Error> {
            let shape = engine.document().pages[0].layers[0]
                .shapes
                .iter()
                .find(|s| s.name.as_deref() == Some(name))
                .ok_or_else(|| io::Error::other("missing field"))?;
            let mut kind = shape.kind.clone();
            let ShapeKind::Text { spans, .. } = &mut kind else {
                return Err(io::Error::other("not text"));
            };
            spans[0].text = text;
            Ok(Command::SetShapeKind {
                shape: shape.id,
                kind,
            })
        };
        let commands = [
            edit("player_name", format!("ATLETA {id:03} ÁVILA"))?,
            edit("player_number", format!("{id:03}"))?,
        ];
        engine.run_batch("personalize", &commands)?;
        let doc = engine.document();
        let pm = tracedraw_render::render_page_export_image(doc, doc.pages[0].id, 96.)
            .ok_or("render failed")?;
        rgb.clear();
        // Composite premultiplied RGBA over white for JPEG.
        for px in pm.data().as_chunks::<4>().0 {
            let white = 255 - px[3];
            rgb.extend_from_slice(&[px[0] + white, px[1] + white, px[2] + white]);
        }
        jpeg.clear();
        JpegEncoder::new_with_quality(&mut jpeg, 90).encode(
            &rgb,
            pm.width(),
            pm.height(),
            image::ExtendedColorType::Rgb8,
        )?;
        let out = dir.join(format!("{number:04}.jpg"));
        fs::write(&out, &jpeg)?;
        let saved = fs::read(out)?;
        if saved != jpeg || !saved.ends_with(&[255, 217]) {
            return Err("incomplete JPEG".into());
        }
        hashes.push(sha256_hex(&saved));
        times.push(t.elapsed().as_micros() as u64);
        if unit == 1 || unit % 20 == 0 || unit == count {
            let mem = sample_process_memory(std::process::id());
            let mib = |n: Option<u64>| n.map(|v| v as f64 / MIB as f64);
            samples.push(json!({"unit":unit,"rss":mib(mem.rss_bytes),"peak":mib(mem.peak_rss_bytes),"undo":engine.undo_len(),"width":pm.width(),"height":pm.height()}));
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    if sha256_hex(&fs::read(master)?) != hash {
        return Err("master changed".into());
    }
    times.sort_unstable();
    println!(
        "{}",
        serde_json::to_string_pretty(
            &json!({"mode":mode,"offset":offset,"count":count,"objects":objects,"seconds":elapsed,"p50_ms":times[(count-1)/2] as f64/1000.,"p95_ms":times[(95*count).div_ceil(100)-1] as f64/1000.,"samples":samples,"hashes":hashes,"master_intact":true})
        )?
    );
    Ok(())
}
