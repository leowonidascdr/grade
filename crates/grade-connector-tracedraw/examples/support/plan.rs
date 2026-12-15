//! Calibrated adaptive parallelism selector for streaming band rendering.
use super::Result;
use grade_connector_ipc::economy::Economy;
use std::collections::HashSet;
use tracedraw_core::{Affine, Document, Fill, Rect, ShapeKind, document::Shape};

const FIXED_OVERHEAD_MIB: u64 = 180;
const HIGH_RES_FRAME_MIB: u64 = 128;
const LONG_BATCH_UNITS: usize = 50;
const SHORT_PERF_BATCH_UNITS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ArtMemory {
    pub bitmap_mib: u64,
    pub raster_coverage_pct: u8,
}

impl ArtMemory {
    pub(super) fn low_compressibility(self) -> bool {
        self.raster_coverage_pct >= 25
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ParallelismInput {
    pub width: u32,
    pub height: u32,
    pub band_step: u32,
    pub units: usize,
    pub cores: usize,
    pub available_mib: u64,
    pub available_pct: Option<f64>,
    pub art: ArtMemory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ParallelismPlan {
    pub concurrency: usize,
    pub estimated_peak_mib: u64,
    pub base_reserve_mib: u64,
    pub reason: &'static str,
}

fn overlap_area(a: Rect, b: Rect) -> f64 {
    let w = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
    let h = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
    w * h
}

fn shape_bounds_in_page(shape: &Shape, outer: Affine) -> Rect {
    if outer == Affine::IDENTITY {
        shape.bounds()
    } else {
        let mut placed = shape.clone();
        placed.transform = outer * placed.transform;
        placed.bounds()
    }
}

pub(super) fn inspect_art_memory(doc: &Document, panel: Rect) -> ArtMemory {
    let mut seen_bitmaps = HashSet::new();
    let mut decoded_bytes = 0u64;
    let mut covered_area = 0.0f64;

    fn visit(
        shape: &Shape,
        outer: Affine,
        panel: Rect,
        seen: &mut HashSet<(usize, usize)>,
        decoded_bytes: &mut u64,
        covered_area: &mut f64,
    ) {
        if !shape.visible {
            return;
        }
        let bounds = shape_bounds_in_page(shape, outer);
        let overlap = overlap_area(bounds, panel);
        if overlap > 0.0
            && matches!(
                shape.fill,
                Fill::Texture(_) | Fill::Mesh(_) | Fill::Procedural(_) | Fill::Pattern(_)
            )
        {
            *covered_area += overlap;
        }
        let child_outer = outer * shape.transform;
        match &shape.kind {
            ShapeKind::Bitmap {
                width_px,
                height_px,
                png,
                fx,
                ..
            } => {
                if overlap > 0.0 {
                    *covered_area += overlap;
                    let key = (png.as_ptr() as usize, png.len());
                    if seen.insert(key) {
                        *decoded_bytes = decoded_bytes
                            .saturating_add(4 * u64::from(*width_px) * u64::from(*height_px));
                    }
                    if let Some(stack) = fx {
                        let fx_key = (stack.png.as_ptr() as usize, stack.png.len());
                        if seen.insert(fx_key) {
                            *decoded_bytes = decoded_bytes.saturating_add(
                                4 * u64::from(stack.width_px) * u64::from(stack.height_px),
                            );
                        }
                    }
                }
            }
            ShapeKind::Group { children } => {
                for child in children {
                    visit(child, child_outer, panel, seen, decoded_bytes, covered_area);
                }
            }
            ShapeKind::ClipFrame { frame, contents } => {
                let clip_panel = {
                    let fb = shape_bounds_in_page(frame, child_outer);
                    Rect::new(
                        fb.x0.max(panel.x0),
                        fb.y0.max(panel.y0),
                        fb.x1.min(panel.x1),
                        fb.y1.min(panel.y1),
                    )
                };
                if clip_panel.x1 > clip_panel.x0 && clip_panel.y1 > clip_panel.y0 {
                    visit(
                        frame,
                        child_outer,
                        clip_panel,
                        seen,
                        decoded_bytes,
                        covered_area,
                    );
                    for child in contents {
                        visit(
                            child,
                            child_outer,
                            clip_panel,
                            seen,
                            decoded_bytes,
                            covered_area,
                        );
                    }
                }
            }
            _ => {}
        }
    }

    for page in &doc.pages {
        for layer in &page.layers {
            if !layer.visible {
                continue;
            }
            for shape in &layer.shapes {
                visit(
                    shape,
                    Affine::IDENTITY,
                    panel,
                    &mut seen_bitmaps,
                    &mut decoded_bytes,
                    &mut covered_area,
                );
            }
        }
    }

    let panel_area = (panel.width() * panel.height()).max(1.0);
    let raster_coverage_pct = ((covered_area / panel_area).clamp(0.0, 1.0) * 100.0).ceil() as u8;
    ArtMemory {
        bitmap_mib: decoded_bytes.div_ceil(1 << 20),
        raster_coverage_pct,
    }
}

pub(super) fn estimate_peak_mib(input: ParallelismInput, concurrency: usize) -> (u64, u64) {
    let pixels = u64::from(input.width).saturating_mul(u64::from(input.height));
    let raw_rgb_mib = pixels.saturating_mul(3).div_ceil(1 << 20);
    let band_count = u64::from(input.height.div_ceil(input.band_step.max(1)));
    let margin_rows = band_count.saturating_sub(1).saturating_mul(32);
    let stored_pixels =
        u64::from(input.width).saturating_mul(u64::from(input.height).saturating_add(margin_rows));
    // BandBase caps incompressible photographic bands at raw RGB (3 B/px) plus 16-px margins.
    let full_raw_band_rgb_mib = stored_pixels.saturating_mul(3).div_ceil(1 << 20);

    let vector_floor_mib = (raw_rgb_mib / 8).max(8);
    let coverage_reserve_mib = if input.art.raster_coverage_pct == 0 {
        0
    } else {
        let pct = u64::from(input.art.raster_coverage_pct)
            .saturating_add(15)
            .min(100);
        full_raw_band_rgb_mib.saturating_mul(pct).div_ceil(100)
    };
    let base_reserve_mib = vector_floor_mib.max(coverage_reserve_mib);

    let jpeg_cache_mib = if input.art.low_compressibility() {
        (raw_rgb_mib / 4).max(8)
    } else {
        (raw_rgb_mib / 16).max(4)
    };
    let band_rows = u64::from(input.band_step.saturating_add(32).min(input.height));
    let band_rgba_mib = u64::from(input.width)
        .saturating_mul(band_rows)
        .saturating_mul(4)
        .div_ceil(1 << 20);
    // Calibrated against master.cdr at 300 DPI (+525 MiB per concurrent band for 66.4 MiB band RGBA).
    let per_band_mib = band_rgba_mib.saturating_mul(8);
    let estimated_peak_mib = FIXED_OVERHEAD_MIB
        .saturating_add(base_reserve_mib)
        .saturating_add(input.art.bitmap_mib)
        .saturating_add(jpeg_cache_mib)
        .saturating_add(per_band_mib.saturating_mul(concurrency as u64));
    (estimated_peak_mib, base_reserve_mib)
}

pub(super) fn select_concurrency(input: ParallelismInput) -> Result<ParallelismPlan> {
    if input.width == 0 || input.height == 0 || input.band_step == 0 || input.units == 0 {
        return Err("invalid streaming parameters".into());
    }
    if Economy::critical(input.available_pct) {
        return Err("memory pressure".into());
    }
    let band_count = input.height.div_ceil(input.band_step) as usize;
    let hw_cap = input.cores.clamp(1, 4).min(band_count.max(1));
    let usable_mib = input.available_mib.saturating_mul(60) / 100;
    let hard_cap_mib = input.available_mib.saturating_mul(75) / 100;

    let (peak1, _) = estimate_peak_mib(input, 1);
    if peak1 > hard_cap_mib {
        return Err("insufficient memory for streaming".into());
    }

    let make = |concurrency: usize, reason: &'static str| {
        let (estimated_peak_mib, base_reserve_mib) = estimate_peak_mib(input, concurrency);
        ParallelismPlan {
            concurrency,
            estimated_peak_mib,
            base_reserve_mib,
            reason,
        }
    };

    if input.available_pct.is_some_and(|p| p <= 25.0) {
        return Ok(make(1, "attention_pressure"));
    }
    if hw_cap == 1 {
        return Ok(make(1, "single_worker_limit"));
    }

    let frame_rgba_mib = u64::from(input.width)
        .saturating_mul(u64::from(input.height))
        .saturating_mul(4)
        .div_ceil(1 << 20);
    let high_res = frame_rgba_mib >= HIGH_RES_FRAME_MIB;

    if high_res && input.units >= LONG_BATCH_UNITS {
        return Ok(make(1, "long_high_res_batch"));
    }

    let (peak4, _) = estimate_peak_mib(input, 4);
    let abundant_mib = input.available_mib.saturating_mul(35) / 100;
    if hw_cap >= 4
        && input.units <= SHORT_PERF_BATCH_UNITS
        && !input.art.low_compressibility()
        && peak4 <= abundant_mib
    {
        return Ok(make(4, "performance_abundant_ram"));
    }

    let (peak2, _) = estimate_peak_mib(input, 2);
    if hw_cap >= 2 && peak2 <= usable_mib {
        let reason = if high_res {
            "balanced_short_high_res"
        } else {
            "balanced_standard_res"
        };
        return Ok(make(2, reason));
    }

    Ok(make(1, "memory_capped"))
}

pub(super) fn validate_concurrency(
    input: ParallelismInput,
    requested: usize,
) -> Result<ParallelismPlan> {
    if !matches!(requested, 1..=4) {
        return Err("expected concurrency 1..4".into());
    }
    if input.width == 0 || input.height == 0 || input.band_step == 0 || input.units == 0 {
        return Err("invalid streaming parameters".into());
    }
    if Economy::critical(input.available_pct) {
        return Err("memory pressure".into());
    }
    let hard_cap_mib = input.available_mib.saturating_mul(75) / 100;
    let (estimated_peak_mib, base_reserve_mib) = estimate_peak_mib(input, requested);
    if estimated_peak_mib > hard_cap_mib {
        return Err("insufficient memory for streaming".into());
    }
    Ok(ParallelismPlan {
        concurrency: requested,
        estimated_peak_mib,
        base_reserve_mib,
        reason: "explicit",
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tracedraw_core::{ShapeId, SharedBytes, Size};

    fn base_300(units: usize, available_mib: u64, art: ArtMemory) -> ParallelismInput {
        ParallelismInput {
            width: 7113,
            height: 9629,
            band_step: 2416,
            units,
            cores: 4,
            available_mib,
            available_pct: Some(60.0),
            art,
        }
    }

    #[test]
    fn vector_300_dpi_prefers_two_bands_for_short_and_one_for_long_batches() {
        let vector = ArtMemory {
            bitmap_mib: 0,
            raster_coverage_pct: 0,
        };
        let short = select_concurrency(base_300(3, 6000, vector)).unwrap();
        assert_eq!(short.concurrency, 2);
        assert_eq!(short.reason, "balanced_short_high_res");
        assert!((1200..=1400).contains(&short.estimated_peak_mib));

        let long = select_concurrency(base_300(500, 6000, vector)).unwrap();
        assert_eq!(long.concurrency, 1);
        assert_eq!(long.reason, "long_high_res_batch");
        assert!((700..=850).contains(&long.estimated_peak_mib));
    }

    #[test]
    fn photographic_art_reserves_raw_rgb_base_and_drops_to_one_band_on_tight_ram() {
        let stress_photo = ArtMemory {
            bitmap_mib: 262,
            raster_coverage_pct: 100,
        };
        // On 8 GB host (~6000 MiB free), 2 bands still fit for a short 3-unit batch.
        let roomy = select_concurrency(base_300(3, 6000, stress_photo)).unwrap();
        assert_eq!(roomy.concurrency, 2);
        assert!(roomy.base_reserve_mib >= 196);

        // On 4 GB host (~2400 MiB free, 60% usable = 1440 MiB), stress photo drops to 1 band
        // while vector art (est. ~1288 MiB) can still run 2 bands.
        let tight_photo = select_concurrency(base_300(3, 2400, stress_photo)).unwrap();
        assert_eq!(tight_photo.concurrency, 1);
        assert_eq!(tight_photo.reason, "memory_capped");

        let tight_vector = select_concurrency(base_300(
            3,
            2400,
            ArtMemory {
                bitmap_mib: 0,
                raster_coverage_pct: 0,
            },
        ))
        .unwrap();
        assert_eq!(tight_vector.concurrency, 2);

        // Long batch (50+ units) on photographic art also chooses 1 band even on 8 GB host.
        let long_photo = select_concurrency(base_300(50, 6000, stress_photo)).unwrap();
        assert_eq!(long_photo.concurrency, 1);
        assert_eq!(long_photo.reason, "long_high_res_batch");
    }

    #[test]
    fn abundant_workstation_ram_enables_four_bands_for_very_short_vector_batches() {
        let vector = ArtMemory {
            bitmap_mib: 0,
            raster_coverage_pct: 0,
        };
        let ws = select_concurrency(base_300(3, 12000, vector)).unwrap();
        assert_eq!(ws.concurrency, 4);
        assert_eq!(ws.reason, "performance_abundant_ram");

        // Long batch still prioritizes 1 band even with 12 GiB free.
        let ws_long = select_concurrency(base_300(500, 12000, vector)).unwrap();
        assert_eq!(ws_long.concurrency, 1);
    }

    #[test]
    fn low_res_96_dpi_keeps_two_bands_even_on_long_batches() {
        let input = ParallelismInput {
            width: 2276,
            height: 3082,
            band_step: 784,
            units: 500,
            cores: 4,
            available_mib: 4000,
            available_pct: Some(50.0),
            art: ArtMemory {
                bitmap_mib: 0,
                raster_coverage_pct: 0,
            },
        };
        let plan = select_concurrency(input).unwrap();
        assert_eq!(plan.concurrency, 2);
        assert_eq!(plan.reason, "balanced_standard_res");
    }

    #[test]
    fn pressure_single_core_and_insufficient_memory_fail_safely() {
        let vector = ArtMemory {
            bitmap_mib: 0,
            raster_coverage_pct: 0,
        };
        let mut attention = base_300(3, 6000, vector);
        attention.available_pct = Some(24.0);
        let plan = select_concurrency(attention).unwrap();
        assert_eq!(plan.concurrency, 1);
        assert_eq!(plan.reason, "attention_pressure");

        let mut critical = base_300(3, 6000, vector);
        critical.available_pct = Some(14.9);
        assert!(select_concurrency(critical).is_err());

        let mut one_core = base_300(3, 12000, vector);
        one_core.cores = 1;
        assert_eq!(select_concurrency(one_core).unwrap().concurrency, 1);

        // Not enough RAM even for 1 band on stress photo (est ~1225 MiB vs 75% of 1200 = 900 MiB).
        let oom = base_300(
            3,
            1200,
            ArtMemory {
                bitmap_mib: 262,
                raster_coverage_pct: 100,
            },
        );
        assert!(select_concurrency(oom).is_err());
        assert!(validate_concurrency(oom, 1).is_err());
    }

    #[test]
    fn inspects_panel_scoped_bitmap_coverage_without_double_counting() {
        let panel = Rect::new(0.0, 0.0, 602.18, 815.25);
        let mut doc = Document::new("shared-bmp", Size::new(1400.0, 900.0));
        let shared: SharedBytes = vec![1u8, 2, 3, 4].into();
        let in_panel = |id: u64| {
            Shape::new(
                ShapeId(id),
                ShapeKind::Bitmap {
                    rect: panel,
                    width_px: 3557,
                    height_px: 4815,
                    png: shared.clone(),
                    fx: None,
                },
            )
        };
        // Bitmap on a sibling panel outside `panel` should not inflate this panel's budget.
        let other_panel = Shape::new(
            ShapeId(3),
            ShapeKind::Bitmap {
                rect: Rect::new(700.0, 0.0, 1300.0, 815.25),
                width_px: 7113,
                height_px: 9629,
                png: vec![9u8; 8].into(),
                fx: None,
            },
        );
        doc.pages[0].layers[0]
            .shapes
            .extend([in_panel(1), in_panel(2), other_panel]);
        let art = inspect_art_memory(&doc, panel);
        assert!(art.low_compressibility());
        assert_eq!(art.raster_coverage_pct, 100);
        // 3557 * 4815 * 4 bytes = 65.33 MiB -> ceil = 66 MiB (counted once for shared bytes).
        assert_eq!(art.bitmap_mib, 66);
    }
}
