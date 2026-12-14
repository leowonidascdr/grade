//! Emit exact RGB samples for independent JPEG comparisons in a fresh directory.
#[path = "support/jersey.rs"]
mod jersey;
mod support;
use std::{fs, io::Write, path::PathBuf};
use tracedraw_core::Engine;
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = PathBuf::from(std::env::args_os().nth(1).ok_or("missing output folder")?);
    fs::create_dir(&root)?;
    tracedraw_text::install();
    tracedraw_io::emf::install();
    for dpi in [96, 300] {
        let d = root.join(dpi.to_string());
        fs::create_dir(&d)?;
        let master = d.join("master.tdraw");
        support::build_garment_fixture(
            &master,
            "Jersey",
            300.,
            200.,
            if dpi == 96 { 45 } else { 245 },
        )?;
        let mut engine = Engine::new(tracedraw_io::load_native(&master)?);
        engine.set_max_history(1);
        let (mut pixels, mut jpeg) = (Vec::new(), Vec::new());
        for i in 1..=3 {
            let (w, h, _) =
                jersey::render(&mut engine, i, dpi.into(), Some(&mut pixels), &mut jpeg)?;
            let mut ppm = fs::File::create_new(d.join(format!("{i:04}.ppm")))?;
            write!(ppm, "P6\n{w} {h}\n255\n")?;
            ppm.write_all(&pixels)?;
            fs::write(d.join(format!("{i:04}.jpg")), &jpeg)?;
        }
    }
    Ok(())
}
