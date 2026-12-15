//! Controlled roster benchmark. One compatible document and one export profile per run.
#[path = "support/checkpoint.rs"]
mod checkpoint;
#[path = "../src/economic_text.rs"]
mod economic_text;
mod support;
use grade_connector_ipc::{economy::Economy, sha256_hex};
use grade_core::roster::{Player, cost, schedule, text_lower_bound};
use rusqlite::{Connection, params};
use serde_json::json;
use std::time::Duration;
use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    time::Instant,
};
use tracedraw_core::{Affine, Command as Edit, Engine, ShapeKind, Size};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn roster() -> Vec<Player> {
    // 137 and 500 are coprime. Interleave the three populations reproducibly.
    (0..500)
        .map(|pos| {
            let i = pos * 137 % 500;
            let (name, number) = match i {
                0..48 => ("ÁVILA".into(), "007".into()),
                48..62 => ("MÁRIO".into(), "014".into()),
                62..108 => ("MÁRIO".into(), format!("{:03}", i + 100)),
                _ => (format!("ATLETA {i:03}"), format!("{:03}", i % 100)),
            };
            Player {
                name,
                number,
                size: ["P", "M", "G"][i % 3].into(),
            }
        })
        .collect()
}

#[derive(Default)]
struct Stages {
    resize: Duration,
    text: Duration,
    render: Duration,
    rgb: Duration,
    encode: Duration,
    decode: Duration,
    persist: Duration,
}

enum Codec {
    Native,
    Cli,
    #[cfg(feature = "lab-turbo")]
    Direct(turbojpeg::Compressor),
}

impl Codec {
    fn new(mode: &str) -> Result<Self> {
        match mode {
            "original" | "grouped" => Ok(Self::Native),
            "turbo" => Ok(Self::Cli),
            #[cfg(feature = "lab-turbo")]
            "direct" => {
                let mut compressor = turbojpeg::Compressor::new()?;
                compressor.set_quality(90)?;
                compressor.set_subsamp(turbojpeg::Subsamp::None)?;
                Ok(Self::Direct(compressor))
            }
            #[cfg(not(feature = "lab-turbo"))]
            "direct" => Err("direct requires --features lab-turbo".into()),
            _ => Err("invalid mode".into()),
        }
    }
}

fn encode_at(engine: &Engine, codec: &mut Codec, times: &mut Stages, dpi: f64) -> Result<Vec<u8>> {
    let start = Instant::now();
    let doc = engine.document();
    let pm = tracedraw_render::render_page_export_image(doc, doc.pages[0].id, dpi)
        .ok_or("render failed")?;
    times.render += start.elapsed();
    let start = Instant::now();
    let (w, h) = (pm.width(), pm.height());
    let mut rgb = pm.take();
    let mut dst = 0;
    for src in (0..rgb.len()).step_by(4) {
        let white = 255 - rgb[src + 3];
        for k in 0..3 {
            rgb[dst + k] = rgb[src + k] + white;
        }
        dst += 3;
    }
    rgb.truncate(dst);
    times.rgb += start.elapsed();
    let start = Instant::now();
    let mut bytes = Vec::new();
    match codec {
        #[cfg(feature = "lab-turbo")]
        Codec::Direct(compressor) => {
            bytes = compressor.compress_to_vec(turbojpeg::Image {
                pixels: &rgb,
                width: w as usize,
                height: h as usize,
                pitch: w as usize * 3,
                format: turbojpeg::PixelFormat::RGB,
            })?;
        }
        Codec::Cli => {
            let exe = PathBuf::from(env::var_os("CJPEG").ok_or("set CJPEG")?);
            if !exe.is_absolute() {
                return Err("absolute CJPEG required".into());
            }
            let mut child = Command::new(exe)
                .env_clear()
                .args(["-quality", "90", "-sample", "1x1", "-dct", "int"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()?;
            let mut input = child.stdin.take().ok_or("no input")?;
            let send = std::thread::spawn(move || -> std::io::Result<()> {
                write!(input, "P6\n{w} {h}\n255\n")?;
                input.write_all(&rgb)
            });
            let result = child.wait_with_output()?;
            send.join().map_err(|_| "encoder input thread")??;
            if !result.status.success() {
                return Err("cjpeg failed".into());
            }
            bytes = result.stdout;
        }
        Codec::Native => {
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 90).encode(
                &rgb,
                w,
                h,
                image::ExtendedColorType::Rgb8,
            )?;
        }
    }
    times.encode += start.elapsed();
    let start = Instant::now();
    let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg)?;
    if (decoded.width(), decoded.height()) != (w, h) {
        return Err("size mismatch".into());
    }
    times.decode += start.elapsed();
    Ok(bytes)
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    let dir = PathBuf::from(args.next().ok_or("output folder")?);
    let mode = args.next().ok_or("mode")?;
    let mut codec = Codec::new(&mode)?;
    let mut times = Stages::default();
    fs::create_dir(&dir)?;
    let dir = fs::canonicalize(dir)?;
    let rows = roster();
    let start = Instant::now();
    let order = if mode == "original" {
        (0..rows.len()).collect()
    } else {
        schedule(&rows)
    };
    let plan_us = start.elapsed().as_micros();
    let master = dir.join("master.tdraw");
    support::build_garment_fixture(&master, "Jersey", 300., 200., 45)?;
    let revision = sha256_hex(&fs::read(&master)?);
    tracedraw_text::install();
    tracedraw_io::emf::install();
    let mut engine = Engine::new(tracedraw_io::load_native(&master)?);
    engine.set_max_history(1);
    let db = Connection::open(dir.join("job.sqlite"))?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; CREATE TABLE units(id INTEGER PRIMARY KEY,digest TEXT,staging BLOB,position INTEGER UNIQUE,name TEXT,number TEXT,size TEXT);")?;
    let mut previous: Option<&Player> = None;
    let mut jpeg = Vec::new();
    let (mut names, mut numbers, mut sizes, mut renders) = (0, 0, 0, 0);
    for (pos, &index) in order.iter().enumerate() {
        if Economy::critical(Economy::available_pct()) {
            return Err("critical memory pressure".into());
        }
        let row = &rows[index];
        if previous != Some(row) {
            let start = Instant::now();
            if previous.is_none_or(|p| p.size != row.size) {
                let scale = match row.size.as_str() {
                    "P" => 0.9,
                    "M" => 1.,
                    _ => 1.1,
                };
                // Absolute transforms for the identity-based fixture avoid incremental drift.
                let mut doc = engine.document().clone();
                doc.pages[0].size = Size::new(300. * scale, 200. * scale);
                for shape in &mut doc.pages[0].layers[0].shapes {
                    shape.transform = Affine::scale(scale);
                }
                engine = Engine::new(doc);
                engine.set_max_history(1);
                sizes += 1;
            }
            times.resize += start.elapsed();
            let start = Instant::now();
            let mut edits = Vec::new();
            for (field, value, changed) in [
                (
                    "player_name",
                    &row.name,
                    previous.is_none_or(|p| p.name != row.name),
                ),
                (
                    "player_number",
                    &row.number,
                    previous.is_none_or(|p| p.number != row.number),
                ),
            ] {
                if !changed {
                    continue;
                }
                let shape = engine.document().pages[0].layers[0]
                    .shapes
                    .iter()
                    .find(|s| s.name.as_deref() == Some(field))
                    .ok_or("missing field")?;
                let mut kind = shape.kind.clone();
                let ShapeKind::Text { spans, .. } = &mut kind else {
                    return Err("not text".into());
                };
                spans[0].text = value.clone();
                edits.push(Edit::SetShapeKind {
                    shape: shape.id,
                    kind,
                });
                if field == "player_name" {
                    names += 1
                } else {
                    numbers += 1
                }
            }
            if !edits.is_empty() {
                engine.run_batch("personalize", &edits)?;
            }
            times.text += start.elapsed();
            jpeg = encode_at(&engine, &mut codec, &mut times, 96.)?;
            renders += 1;
        }
        let start = Instant::now();
        let id = (index + 1) as u32;
        let hash = sha256_hex(&jpeg);
        db.execute(
            "INSERT INTO units VALUES (?,?,?,?,?,?,?)",
            params![id, hash, jpeg, pos as i64, row.name, row.number, row.size],
        )?;
        checkpoint::commit(&db, &dir, "jpg", id, &hash, Some(&jpeg))?;
        times.persist += start.elapsed();
        previous = Some(row);
        if (pos + 1) % 80 == 0 {
            economic_text::reset_offline_caches();
        }
    }
    assert_eq!((names + numbers, sizes, renders), cost(&rows, &order));
    assert_eq!(revision, sha256_hex(&fs::read(master)?));
    println!(
        "{}",
        json!({"mode":mode,"count":rows.len(),"names":names,"numbers":numbers,"sizes":sizes,"renders":renders,"text_lower_bound":text_lower_bound(&rows),"plan_us":plan_us,
        "stages_us":{
            "resize":times.resize.as_micros(), "text":times.text.as_micros(),
            "render":times.render.as_micros(),"rgb":times.rgb.as_micros(),
            "encode":times.encode.as_micros(),"decode":times.decode.as_micros(),
            "persist":times.persist.as_micros()
        }})
    );
    Ok(())
}

#[test]
fn roster_reaches_text_bound_and_keeps_each_original_id() {
    let rows = roster();
    let mut ids = schedule(&rows);
    let score = cost(&rows, &ids);
    assert_eq!(score.0, text_lower_bound(&rows));
    assert_eq!(score.0, 540);
    assert_eq!(score.2, 444);
    ids.sort_unstable();
    assert_eq!(ids, (0..500).collect::<Vec<_>>());
    assert_eq!(
        rows.iter()
            .filter(|r| r.name == "ÁVILA" && r.number == "007")
            .count(),
        48
    );
    assert_eq!(rows.iter().filter(|r| r.name == "MÁRIO").count(), 60);
    assert_eq!(
        rows.iter()
            .filter(|r| r.name == "MÁRIO" && r.number == "014")
            .count(),
        14
    );
}

#[cfg(all(test, feature = "lab-turbo"))]
#[test]
#[ignore = "requires CJPEG and the system TurboJPEG library"]
fn compare_direct_with_cli_across_resolutions() -> Result<()> {
    let dir = env::temp_dir().join(format!("grade-codec-{}", std::process::id()));
    fs::create_dir(&dir)?;
    let master = dir.join("synthetic.tdraw");
    support::build_garment_fixture(&master, "Jersey", 300., 200., 245)?;
    tracedraw_text::install();
    tracedraw_io::emf::install();
    let engine = Engine::new(tracedraw_io::load_native(&master)?);
    let mut codec = Codec::new("direct")?;
    let mut times = Stages::default();
    for dpi in [96., 300., 96.] {
        let direct = encode_at(&engine, &mut codec, &mut times, dpi)?;
        let cli = encode_at(&engine, &mut Codec::Cli, &mut times, dpi)?;
        let decode =
            |data: &[u8]| image::load_from_memory_with_format(data, image::ImageFormat::Jpeg);
        let a = decode(&direct)?.into_rgb8();
        let b = decode(&cli)?.into_rgb8();
        assert_eq!(a.dimensions(), b.dimensions());
        assert!(
            a.as_raw() == b.as_raw(),
            "decoded RGB mismatch at {dpi} DPI"
        );
    }
    fs::remove_dir_all(dir)?;
    Ok(())
}
