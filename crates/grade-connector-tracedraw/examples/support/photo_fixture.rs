//! Synthetic photographic `.tdraw` fixture for low-compressibility DEFLATE calibration.
use super::{Result, dimensions};
use std::{fs, path::Path};
use tracedraw_core::{
    Color, Document, Fill, Point, Rect, ShapeKind, Size,
    document::{Shape, TDRAW_FORMAT_VERSION, TextSpan},
};

pub(super) const PANEL_NAME: &str = "COSTAS_FOTO";
pub(super) const PANEL_WIDTH_MM: f64 = 602.18;
pub(super) const PANEL_HEIGHT_MM: f64 = 815.25;

fn mix64(mut x: u64) -> u64 {
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d0_49bb_1331_11eb);
    x ^ (x >> 31)
}

fn photo_pixels(width: u32, height: u32, grain: i32) -> Result<Vec<u8>> {
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("photo canvas failed")?;
    let w = width as usize;
    let h = height as usize;
    let inv_w = 1.0 / (w.max(1) as f64);
    let inv_h = 1.0 / (h.max(1) as f64);
    let data = pixmap.data_mut();
    let span = (grain * 2 + 1).max(1) as u64;
    for y in 0..h {
        let ny = y as f64 * inv_h;
        let wave_y = (ny * std::f64::consts::TAU * 3.0).sin();
        let row = &mut data[y * w * 4..(y + 1) * w * 4];
        let row_seed = (y as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let nx = x as f64 * inv_w;
            let dx = nx - 0.52;
            let dy = ny - 0.44;
            let radial = (dx * dx + dy * dy).sqrt();
            let wave = ((nx * 7.0 + ny * 5.0) * std::f64::consts::TAU).sin() * 18.0
                + ((nx * 19.0 - ny * 13.0) * std::f64::consts::TAU).cos() * 11.0;
            let base_r = 28.0 + 175.0 * (1.0 - ny) + 32.0 * wave_y + wave - radial * 70.0;
            let base_g = 36.0 + 120.0 * nx + 65.0 * (1.0 - radial) - wave * 0.6;
            let base_b = 58.0 + 165.0 * ny + 40.0 * (1.0 - nx) + wave * 0.8;

            // Coarse texture + per-pixel sensor grain for realistic low DEFLATE compressibility.
            let cell = mix64(((x / 4) as u64) ^ (((y / 4) as u64) << 20) ^ 0x517c_c1b7);
            let tex = ((cell & 0xff) as i32 - 128) / 10;
            let noise = mix64(row_seed ^ (x as u64).wrapping_mul(0xd6e8_feb8_6659_fd93));
            let dr = (noise % span) as i32 - grain + tex;
            let dg = ((noise >> 16) % span) as i32 - grain + tex;
            let db = ((noise >> 32) % span) as i32 - grain + tex;

            px[0] = (base_r as i32 + dr).clamp(0, 255) as u8;
            px[1] = (base_g as i32 + dg).clamp(0, 255) as u8;
            px[2] = (base_b as i32 + db).clamp(0, 255) as u8;
            px[3] = 255;
        }
    }
    Ok(pixmap.encode_png()?)
}

pub(super) fn build_fixture(bitmap_dpi: u32, grain: i32) -> Result<Document> {
    let margin_x = 8.91;
    let margin_y = 12.375;
    let panel = Rect::new(
        margin_x,
        margin_y,
        margin_x + PANEL_WIDTH_MM,
        margin_y + PANEL_HEIGHT_MM,
    );
    let (width_px, height_px) = dimensions(panel, bitmap_dpi)?;
    let png = photo_pixels(width_px, height_px, grain)?;

    let mut doc = Document::new("PhotoFixture", Size::new(620.0, 840.0));
    let mut next_id = 1u64;
    let mut alloc_id = || {
        let id = tracedraw_core::ShapeId(next_id);
        next_id += 1;
        id
    };

    let mut bg = Shape::new(
        alloc_id(),
        ShapeKind::Bitmap {
            rect: panel,
            width_px,
            height_px,
            png: png.into(),
            fx: None,
        },
    );
    bg.name = Some(PANEL_NAME.to_string());
    bg.fill = Fill::None;
    bg.stroke = None;

    let mut name = Shape::new(
        alloc_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("NOME", "DejaVu Sans", 95.0)],
            origin: Point::new(panel.center().x - 55.0, margin_y + 610.0),
            frame: None,
            align: Default::default(),
            para: Default::default(),
            on_path: None,
        },
    );
    name.fill = Fill::Solid(Color::WHITE);
    name.stroke = None;

    let mut number = Shape::new(
        alloc_id(),
        ShapeKind::Text {
            spans: vec![TextSpan::new("07", "DejaVu Sans", 420.0)],
            origin: Point::new(panel.center().x - 105.0, margin_y + 290.0),
            frame: None,
            align: Default::default(),
            para: Default::default(),
            on_path: None,
        },
    );
    number.fill = Fill::Solid(Color::WHITE);
    number.stroke = None;

    doc.pages[0].layers[0].shapes.extend([bg, name, number]);
    doc.ids_mut().reserve(next_id);
    Ok(doc)
}

pub(super) fn generate(out: &Path, profile: &str) -> Result<()> {
    let (bitmap_dpi, grain) = match profile {
        "photo" | "150" => (150, 12),
        "stress" | "300" => (300, 32),
        _ => return Err("expected profile 'photo' (150 DPI) or 'stress' (300 DPI)".into()),
    };
    let doc = build_fixture(bitmap_dpi, grain)?;
    let mut bytes = Vec::new();
    doc.write_tdraw_version(&mut bytes, TDRAW_FORMAT_VERSION)?;
    fs::write(out, &bytes)?;
    let (w, h) = dimensions(
        Rect::new(0.0, 0.0, PANEL_WIDTH_MM, PANEL_HEIGHT_MM),
        bitmap_dpi,
    )?;
    eprintln!(
        "photo_fixture profile={profile} bitmap={w}x{h} dpi={bitmap_dpi} grain={grain} bytes={}",
        bytes.len()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine, field, fields};

    #[test]
    fn photo_fixture_roundtrip_and_fields() -> Result<()> {
        engine::init_engine();
        let doc = build_fixture(96, 12)?;
        let mut bytes = Vec::new();
        doc.write_tdraw_version(&mut bytes, TDRAW_FORMAT_VERSION)?;
        let mut loaded = Document::from_tdraw_bytes(&bytes)?;
        let mut warnings = Vec::new();
        engine::prepare_loaded_document(&mut loaded, &mut warnings);

        let area = loaded.pages[0].layers[0]
            .shapes
            .iter()
            .find(|s| s.name.as_deref() == Some(PANEL_NAME))
            .map(Shape::bounds)
            .ok_or("panel missing")?;
        assert_eq!(dimensions(area, 300)?, (7113, 9629));
        assert_eq!(fields(&loaded, false).count(), 1);
        assert_eq!(fields(&loaded, true).count(), 1);
        assert!(field(&loaded, area, false).is_ok());
        assert!(field(&loaded, area, true).is_ok());
        Ok(())
    }
}
