//! Digital sRGB differences only. No printer transform, proofing or RIP simulation.
use super::Result;
use std::{fs, path::Path};
use tracedraw_core::Color;

fn load(path: &Path) -> Result<(usize, usize, Vec<u8>)> {
    let bytes = fs::read(path)?;
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        let pm = tiny_skia::Pixmap::decode_png(&bytes)?;
        return Ok((pm.width() as usize, pm.height() as usize, pm.take()));
    }
    let im = turbojpeg::decompress(&bytes, turbojpeg::PixelFormat::RGBA)?;
    Ok((im.width, im.height, im.pixels))
}

pub(super) fn compare(first: &Path, second: &Path) -> Result<()> {
    let (w, h, a) = load(first)?;
    let (width, height, b) = load(second)?;
    if (w, h) != (width, height) {
        return Err("dimensions differ".into());
    }
    println!("{}", measure(&a, &b)?);
    Ok(())
}

fn measure(a: &[u8], b: &[u8]) -> Result<serde_json::Value> {
    if a.is_empty() || a.len() != b.len() || !a.len().is_multiple_of(4) {
        return Err("invalid raster lengths".into());
    }
    let count = a.len() / 4;
    let mut different = 0usize;
    let mut above_two = 0usize;
    let mut total = 0f64;
    let mut worst = 0f32;
    let mut max_rgb = [0u8; 3];
    let mut sum_rgb = [0u64; 3];
    for (x, y) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
        if x[3] != 255 || y[3] != 255 {
            return Err("non-opaque pixels".into());
        }
        if x == y {
            continue;
        }
        different += 1;
        for i in 0..3 {
            let error = x[i].abs_diff(y[i]);
            max_rgb[i] = max_rgb[i].max(error);
            sum_rgb[i] += u64::from(error);
        }
        let delta = Color::rgb8(x[0], x[1], x[2]).delta_e2000(Color::rgb8(y[0], y[1], y[2]));
        if !delta.is_finite() {
            return Err("invalid color difference".into());
        }
        total += f64::from(delta);
        worst = worst.max(delta);
        above_two += usize::from(delta > 2.);
    }
    Ok(serde_json::json!({
        "pixels":count,
        "different":different,
        "mae_rgb":sum_rgb.map(|v|v as f64/count as f64),
        "max_rgb":max_rgb,
        "mean_de00":total/count as f64,
        "max_de00":worst,
        "above_2":above_two
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_and_extreme_colors() -> Result<()> {
        let black = [0, 0, 0, 255];
        let white = [255; 4];
        assert_eq!(measure(&black, &black)?["different"], 0);
        let stats = measure(&black, &white)?;
        assert_eq!(stats["above_2"], 1);
        assert!((stats["mean_de00"].as_f64().unwrap() - 100.).abs() < 0.01);
        assert!(measure(&black, &[0; 4]).is_err());
        assert!(measure(&black, &[]).is_err());
        Ok(())
    }
}
