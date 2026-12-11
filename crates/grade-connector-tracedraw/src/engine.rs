use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::sync::Once;

use flate2::read::GzDecoder;
use grade_connector_ipc::{
    BoundsMm, CapabilityDescriptor, CapabilityStatus, DocumentInspection, LayerInspection,
    MissingFontInfo, ObjectInspection, ObjectKind, PageInspection, RPC_ERR_DOCUMENT_PARSE,
    RPC_ERR_INTERNAL, RPC_ERR_REVISION_MISMATCH, RPC_ERR_SECURITY_VIOLATION,
    RPC_ERR_UNSUPPORTED_FORMAT, RawEngineBoundsMm, TextInspection, sha256_hex,
    validate_confined_file,
};
use tracedraw_core::document::{Shape, ShapeKind};
use tracedraw_core::{Affine, Document};

pub const CONNECTOR_NAME: &str = "grade-connector-tracedraw";
pub const CONNECTOR_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const ENGINE_NAME: &str = "tracedraw";
pub const ENGINE_VERSION: &str = "0.60.0";
pub const ENGINE_REVISION: &str = "03e60a940df1db0c940774d67c9dc8d1ef0cb3ef";

const MAX_SVGZ_DECOMPRESSED_BYTES: u64 = 128 * 1024 * 1024;
const MAX_SHAPE_NESTING_DEPTH: usize = 256;

static ENGINE_INIT: Once = Once::new();

/// Explicit error returned by engine inspection, mapped directly to JSON-RPC error codes.
#[derive(Debug)]
pub struct WorkerError {
    pub code: i64,
    pub message: String,
}

impl WorkerError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// Initializes the TraceDraw text and metafile hooks once per worker process.
pub fn init_engine() {
    ENGINE_INIT.call_once(|| {
        tracedraw_text::install();
        tracedraw_io::emf::install();
    });
}

/// Returns the Phase 1 capability manifest negotiated during `diagnose_session`.
pub fn capabilities() -> Vec<CapabilityDescriptor> {
    vec![
        CapabilityDescriptor {
            name: "diagnose_session".to_string(),
            status: CapabilityStatus::Verified,
            note: Some("Phase 1 read-only handshake and capability negotiation".to_string()),
        },
        CapabilityDescriptor {
            name: "inspect_working_copy".to_string(),
            status: CapabilityStatus::Verified,
            note: Some(
                "Phase 1 read-only inspection for .svg, .svgz, .tdraw, .cdr, .cdt, .cdrt, .cmx"
                    .to_string(),
            ),
        },
        CapabilityDescriptor {
            name: "close_session".to_string(),
            status: CapabilityStatus::Verified,
            note: Some("Phase 1 cooperative session shutdown".to_string()),
        },
        CapabilityDescriptor {
            name: "render_preview".to_string(),
            status: CapabilityStatus::Unverified,
            note: Some("Planned for Phase 2 homologation".to_string()),
        },
        CapabilityDescriptor {
            name: "apply_plan".to_string(),
            status: CapabilityStatus::Unverified,
            note: Some("Read-only Phase 1 worker; editing planned for Phase 2".to_string()),
        },
        CapabilityDescriptor {
            name: "export_unit".to_string(),
            status: CapabilityStatus::Unverified,
            note: Some("Read-only Phase 1 worker; export planned for Phase 3".to_string()),
        },
        CapabilityDescriptor {
            name: "clip_to_mold".to_string(),
            status: CapabilityStatus::Unverified,
            note: Some("Read-only Phase 1 worker; mold clipping planned for Phase 2".to_string()),
        },
        CapabilityDescriptor {
            name: "reconcile_artifacts".to_string(),
            status: CapabilityStatus::Unverified,
            note: Some("Planned for Phase 3 homologation".to_string()),
        },
    ]
}

/// Performs read-only inspection of a session-confined working copy after verifying SHA-256.
///
/// # Errors
///
/// Returns [`WorkerError`] with a specific JSON-RPC error code on confinement breach,
/// revision hash mismatch, unsupported extension, malformed document, or invalid geometry.
pub fn inspect_working_copy(
    session_dir: &Path,
    working_copy_path: &Path,
    expected_revision_sha256: &str,
) -> Result<(String, DocumentInspection), WorkerError> {
    let canonical_path = validate_confined_file(session_dir, working_copy_path)
        .map_err(|e| WorkerError::new(RPC_ERR_SECURITY_VIOLATION, e.to_string()))?;

    let bytes = fs::read(&canonical_path).map_err(|e| {
        WorkerError::new(
            RPC_ERR_INTERNAL,
            format!("failed to read working copy: {e}"),
        )
    })?;

    let actual_revision_sha256 = sha256_hex(&bytes);
    if actual_revision_sha256 != expected_revision_sha256 {
        return Err(WorkerError::new(
            RPC_ERR_REVISION_MISMATCH,
            "working copy SHA-256 does not match expected revision",
        ));
    }

    let ext = canonical_path
        .extension()
        .and_then(|s| s.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();

    let title = canonical_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document")
        .to_string();

    let (mut doc, format, mut warnings, skipped_objects) = load_document(&ext, &title, &bytes)?;

    if !doc.fonts.is_empty() {
        tracedraw_text::fonts().add_document_fonts(&doc.fonts);
    }
    doc.refresh_text_flow();

    if let Some(profile_data) = &doc.cmyk_profile {
        match tracedraw_core::icc::Profile::parse(&profile_data.data) {
            Ok(profile) if profile.color_space() == tracedraw_core::icc::ColorSpace::Cmyk => {
                tracedraw_core::color::engine::install(tracedraw_core::color::IccEngine::new(
                    None,
                    Some(profile),
                    tracedraw_core::icc::Intent::default(),
                    false,
                ));
            }
            _ => {
                warnings.push("embedded CMYK ICC profile could not be activated".to_string());
            }
        }
    }

    tracedraw_render::bitmap_effects::prepare(&mut doc);

    let fonts = tracedraw_text::fonts();
    let missing_fonts = collect_missing_fonts(fonts, &doc);

    let mut pages = Vec::with_capacity(doc.pages.len());
    for page in &doc.pages {
        let width_mm = page.size.width;
        let height_mm = page.size.height;
        if !width_mm.is_finite() || !height_mm.is_finite() || width_mm <= 0.0 || height_mm <= 0.0 {
            return Err(WorkerError::new(
                RPC_ERR_DOCUMENT_PARSE,
                "document page dimensions must be finite and positive",
            ));
        }

        let mut layers = Vec::with_capacity(page.layers.len());
        for layer in &page.layers {
            let mut objects = Vec::with_capacity(layer.shapes.len());
            for shape in &layer.shapes {
                objects.push(inspect_shape(shape, Affine::IDENTITY, height_mm, fonts, 0)?);
            }
            layers.push(LayerInspection {
                local_id: layer.id.raw(),
                name: layer.name.clone(),
                visible: layer.visible,
                locked: layer.locked,
                objects,
            });
        }

        pages.push(PageInspection {
            local_id: page.id.raw(),
            name: page.name.clone(),
            width_mm,
            height_mm,
            layers,
        });
    }

    let inspection = DocumentInspection {
        title: doc.title.clone(),
        format,
        pages,
        warnings,
        skipped_objects,
        missing_fonts,
    };

    Ok((actual_revision_sha256, inspection))
}

fn load_document(
    ext: &str,
    title: &str,
    bytes: &[u8],
) -> Result<(Document, String, Vec<String>, usize), WorkerError> {
    match ext {
        "svg" | "svgz" => {
            let text = decode_svg_text(bytes)?;
            let mut ids = tracedraw_core::id::IdSource::default();
            let imported = tracedraw_io::svg_import::parse(&text, &mut ids).map_err(|e| {
                WorkerError::new(RPC_ERR_DOCUMENT_PARSE, format!("SVG parse error: {e}"))
            })?;
            let mut doc = Document::new(title, imported.size);
            doc.pages[0].layers[0].shapes = imported.shapes;
            doc.set_ids(ids);
            Ok((doc, ext.to_string(), Vec::new(), 0))
        }
        "tdraw" => {
            let doc = Document::from_tdraw_bytes(bytes).map_err(|e| {
                WorkerError::new(RPC_ERR_DOCUMENT_PARSE, format!("TDRAW parse error: {e}"))
            })?;
            Ok((doc, "tdraw".to_string(), Vec::new(), 0))
        }
        "cdr" | "cdt" | "cdrt" | "cmx" => {
            let (doc, report) = tracedraw_cdr::open_bytes(bytes, title).map_err(|e| {
                WorkerError::new(RPC_ERR_DOCUMENT_PARSE, format!("CDR parse error: {e}"))
            })?;
            Ok((
                doc,
                ext.to_string(),
                report.warnings,
                report.skipped_objects,
            ))
        }
        _ => Err(WorkerError::new(
            RPC_ERR_UNSUPPORTED_FORMAT,
            format!("unsupported format extension for Phase 1 inspection: .{ext}"),
        )),
    }
}

fn decode_svg_text(bytes: &[u8]) -> Result<String, WorkerError> {
    if bytes.len() > 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        let mut decoder = GzDecoder::new(bytes).take(MAX_SVGZ_DECOMPRESSED_BYTES + 1);
        let mut raw = Vec::new();
        decoder.read_to_end(&mut raw).map_err(|e| {
            WorkerError::new(RPC_ERR_DOCUMENT_PARSE, format!("SVGZ decode error: {e}"))
        })?;
        if (raw.len() as u64) > MAX_SVGZ_DECOMPRESSED_BYTES {
            return Err(WorkerError::new(
                RPC_ERR_DOCUMENT_PARSE,
                "decompressed SVGZ exceeds safety limit",
            ));
        }
        String::from_utf8(raw)
            .map_err(|e| WorkerError::new(RPC_ERR_DOCUMENT_PARSE, format!("SVGZ UTF-8 error: {e}")))
    } else {
        String::from_utf8(bytes.to_vec())
            .map_err(|e| WorkerError::new(RPC_ERR_DOCUMENT_PARSE, format!("SVG UTF-8 error: {e}")))
    }
}

fn collect_missing_fonts(
    fonts: &tracedraw_text::FontSystem,
    doc: &Document,
) -> Vec<MissingFontInfo> {
    let mut by_family: BTreeMap<String, Option<String>> = BTreeMap::new();
    for family in doc.font_families_used() {
        if !fonts.has_family(&family) {
            by_family
                .entry(family.clone())
                .or_insert_with(|| fonts.substitute(&family));
        }
    }
    by_family
        .into_iter()
        .map(|(requested_family, substitute_family)| MissingFontInfo {
            requested_family,
            substitute_family,
        })
        .collect()
}

fn inspect_shape(
    shape: &Shape,
    outer: Affine,
    page_height_mm: f64,
    fonts: &tracedraw_text::FontSystem,
    depth: usize,
) -> Result<ObjectInspection, WorkerError> {
    if depth > MAX_SHAPE_NESTING_DEPTH {
        return Err(WorkerError::new(
            RPC_ERR_DOCUMENT_PARSE,
            "object nesting depth exceeds safety limit",
        ));
    }

    let raw_rect = if outer == Affine::IDENTITY {
        shape.bounds()
    } else {
        let mut placed = shape.clone();
        placed.transform = outer * placed.transform;
        placed.bounds()
    };

    let bounds_mm = BoundsMm::from_y_up(
        page_height_mm,
        raw_rect.x0,
        raw_rect.y0,
        raw_rect.x1,
        raw_rect.y1,
    )
    .map_err(|e| WorkerError::new(RPC_ERR_DOCUMENT_PARSE, e.to_string()))?;

    let raw_engine_bounds_mm = RawEngineBoundsMm {
        x0_mm: raw_rect.x0,
        y0_mm: raw_rect.y0,
        x1_mm: raw_rect.x1,
        y1_mm: raw_rect.y1,
    };

    let kind = map_shape_kind(&shape.kind);
    let text = extract_text_inspection(&shape.kind, fonts);

    let child_outer = outer * shape.transform;
    let children = match &shape.kind {
        ShapeKind::Group { children } => {
            let mut out = Vec::with_capacity(children.len());
            for child in children {
                out.push(inspect_shape(
                    child,
                    child_outer,
                    page_height_mm,
                    fonts,
                    depth + 1,
                )?);
            }
            out
        }
        ShapeKind::ClipFrame { contents, .. } => {
            let mut out = Vec::with_capacity(contents.len());
            for child in contents {
                out.push(inspect_shape(
                    child,
                    child_outer,
                    page_height_mm,
                    fonts,
                    depth + 1,
                )?);
            }
            out
        }
        _ => Vec::new(),
    };

    Ok(ObjectInspection {
        local_id: shape.id.raw(),
        persistent_uid: shape.uid.map(|uid| uid.to_string()),
        name: shape.name.clone(),
        kind,
        visible: shape.visible,
        locked: shape.locked,
        bounds_mm,
        raw_engine_bounds_mm,
        text,
        children,
    })
}

fn map_shape_kind(kind: &ShapeKind) -> ObjectKind {
    match kind {
        ShapeKind::Rect { .. } => ObjectKind::Rectangle,
        ShapeKind::Ellipse { .. } => ObjectKind::Ellipse,
        ShapeKind::Polygon { .. } => ObjectKind::Polygon,
        ShapeKind::Path { .. } => ObjectKind::Curve,
        ShapeKind::Text { .. } => ObjectKind::Text,
        ShapeKind::Group { .. } => ObjectKind::Group,
        ShapeKind::ClipFrame { .. } => ObjectKind::ClipGroup,
        ShapeKind::Table(_) => ObjectKind::Table,
        ShapeKind::SymbolInstance { .. } => ObjectKind::Symbol,
        ShapeKind::Bitmap { .. } => ObjectKind::Bitmap,
    }
}

fn extract_text_inspection(
    kind: &ShapeKind,
    fonts: &tracedraw_text::FontSystem,
) -> Option<TextInspection> {
    let ShapeKind::Text { spans, frame, .. } = kind else {
        return None;
    };

    let content: String = spans.iter().map(|sp| sp.text.as_str()).collect();
    let first = spans.first();
    let font_family = first.map(|sp| sp.font_family.clone());
    let size_pt = first.map(|sp| sp.size_pt);
    let bold = first.is_some_and(|sp| sp.bold);
    let italic = first.is_some_and(|sp| sp.italic);

    let first_missing = spans
        .iter()
        .map(|sp| sp.font_family.as_str())
        .find(|fam| !fam.is_empty() && !fonts.has_family(fam));
    let missing_font = first_missing.is_some();
    let missing_font_substitute = first_missing.and_then(|fam| fonts.substitute(fam));

    Some(TextInspection {
        content,
        font_family,
        size_pt,
        bold,
        italic,
        is_paragraph: frame.is_some(),
        missing_font,
        missing_font_substitute,
    })
}
