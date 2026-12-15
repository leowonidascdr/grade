use image::codecs::jpeg::JpegEncoder;
use std::{io, time::Instant};
use tracedraw_core::{Command, Engine, ShapeKind};

/// Render one synthetic player from the same two fields on every iteration.
pub fn render(
    engine: &mut Engine,
    id: usize,
    dpi: f64,
    separate_rgb: Option<&mut Vec<u8>>,
    jpeg: &mut Vec<u8>,
) -> Result<(u32, u32, [u128; 3]), Box<dyn std::error::Error>> {
    let started = Instant::now();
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
    let edit_us = started.elapsed().as_micros();
    let t = Instant::now();
    let doc = engine.document();
    let pm = tracedraw_render::render_page_export_image(doc, doc.pages[0].id, dpi)
        .ok_or("render failed")?;
    let render_us = t.elapsed().as_micros();
    let t = Instant::now();
    let (width, height) = (pm.width(), pm.height());
    let mut buffer;
    let rgb = if let Some(rgb) = separate_rgb {
        rgb.clear();
        for px in pm.data().as_chunks::<4>().0 {
            let white = 255 - px[3];
            rgb.extend_from_slice(&[px[0] + white, px[1] + white, px[2] + white]);
        }
        rgb.as_slice()
    } else {
        buffer = pm.take();
        pack_rgb(&mut buffer);
        buffer.as_slice()
    };
    jpeg.clear();
    JpegEncoder::new_with_quality(&mut *jpeg, 90).encode(
        rgb,
        width,
        height,
        image::ExtendedColorType::Rgb8,
    )?;
    Ok((width, height, [edit_us, render_us, t.elapsed().as_micros()]))
}

/// Convert premultiplied RGBA to opaque RGB over white. Each destination
/// ends before the next unread source pixel, including for overlapping slices.
fn pack_rgb(pixels: &mut Vec<u8>) {
    let mut dest = 0;
    for src in (0..pixels.len()).step_by(4) {
        let white = 255 - pixels[src + 3];
        let pixel = [
            pixels[src] + white,
            pixels[src + 1] + white,
            pixels[src + 2] + white,
        ];
        pixels[dest..dest + 3].copy_from_slice(&pixel);
        dest += 3;
    }
    pixels.truncate(dest);
}

#[cfg(test)]
mod tests {
    #[test]
    fn in_place_rgb_blends_over_white_without_damaging_unread_pixels() {
        let mut pixels = vec![
            7, 15, 68, 255, 0, 0, 0, 0, 40, 50, 60, 128, 120, 20, 110, 220,
        ];
        let ptr = pixels.as_ptr();
        super::pack_rgb(&mut pixels);
        assert_eq!(
            pixels,
            [7, 15, 68, 255, 255, 255, 167, 177, 187, 155, 55, 145]
        );
        assert_eq!(ptr, pixels.as_ptr());
    }
}
