//! Isolated, synthetic TraceDraw experiment. No user documents or production IPC.
#[path = "../src/economic_text.rs"]
mod economic_text;
mod support;
// Register once in a fresh headless process, before any standard text hooks.
use tracedraw_core::{document::text_outline, geometry::Shape};

fn install() {
    // Each player usually appears only once. Share recent layouts, without
    // admitting their paths to the much larger document-wide outline cache.
    text_outline::set(|req| tracedraw_text::fonts().layout_shared(req).path.clone());
    text_outline::set_bounds(|req| {
        let layout = tracedraw_text::fonts().layout_shared(req);
        (!layout.path.elements().is_empty()).then(|| layout.path.bounding_box())
    });
    // OnceLock leaves our two hooks intact. Keep the official glyph, index
    // and line callbacks (including linked-frame behavior).
    tracedraw_text::install();
}

use grade_connector_ipc::{MIB, sample_process_memory, sha256_hex};
#[path = "support/jersey.rs"]
mod jersey;
use serde_json::json;
use std::{env, fs, path::PathBuf, time::Instant};
use tracedraw_core::Engine;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mode = args
        .next()
        .ok_or("expected reset, layout, reuse, reload or fixed")?;
    if !matches!(
        mode.as_str(),
        "reset" | "layout" | "reuse" | "reload" | "fixed"
    ) {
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
    if mode == "layout" {
        install();
    } else {
        tracedraw_text::install();
    }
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
        if mode == "reset" && unit > 1 && (unit - 1).is_multiple_of(80) {
            economic_text::reset_offline_caches();
        }
        if mode == "reload" && unit > 1 {
            drop(engine);
            engine = open()?;
        }
        let number = unit + offset;
        let id = if mode == "fixed" { 1 } else { number };
        let (width, height, _) = jersey::render(&mut engine, id, 96., Some(&mut rgb), &mut jpeg)?;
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
            samples.push(json!({"unit":unit,"rss":mib(mem.rss_bytes),"peak":mib(mem.peak_rss_bytes),"undo":engine.undo_len(),"width":width,"height":height}));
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
