#![forbid(unsafe_code)]
//! Bundled free Lucide icon catalog and off-UI-thread bounded custom image decoding (`CAT-05`).
//!
//! All PNG/JPEG/WebP decoding runs strictly on the `grade-workspace-io` worker thread with strict
//! dimension and memory limits (`2048×2048`, `24 MiB`), returning compact `<= 48×48` RGBA
//! thumbnails that the UI thread wraps into cached `slint::Image` handles in O(1).

use std::collections::HashMap;
use std::io::Cursor;

use grade_core::catalog::{
    Catalog, CatalogImage, CatalogSection, GarmentId, ImageFormat as CoreImageFormat,
    ItemRepresentation, RepresentationError, SectionId, normalize_search_key,
};
use image::{ImageFormat, ImageReader, Limits};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

/// Maximum pixel dimension accepted when decoding a custom catalog thumbnail.
const MAX_DECODE_DIMENSION: u32 = 2048;
/// Maximum heap allocation allowed inside `image` during thumbnail decoding (24 MiB — covers
/// 2048×2048 RGBA8 = 16 MiB plus decoder row-filter scratch buffers while blocking bombs).
const MAX_DECODE_ALLOC_BYTES: u64 = 24 * 1024 * 1024;
/// Maximum thumbnail edge length stored in RAM for UI rows and previews.
const THUMBNAIL_MAX_EDGE: u32 = 48;
/// Default number of Lucide icons shown before the user clicks "Ampliar resultados" (`CAT-05`).
pub const DEFAULT_ICON_RESULT_LIMIT: usize = 8;

/// Pre-decoded compact RGBA thumbnail safe to send across thread boundaries (`worker -> UI`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedThumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl DecodedThumbnail {
    /// Converts this pre-decoded compact thumbnail (`<= 48×48`) into a `slint::Image` on the UI thread.
    pub fn to_slint_image(&self) -> Image {
        let expected = (self.width as usize)
            .saturating_mul(self.height as usize)
            .saturating_mul(4);
        if self.width == 0 || self.height == 0 || self.rgba.len() != expected {
            return Image::default();
        }
        let buffer =
            SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&self.rgba, self.width, self.height);
        Image::from_rgba8(buffer)
    }
}

/// Cache key for a section's pre-decoded thumbnail.
pub fn section_thumb_key(id: &SectionId) -> String {
    format!("sec:{}", id.as_str())
}

/// Cache key for a garment's pre-decoded thumbnail.
pub fn garment_thumb_key(id: &GarmentId) -> String {
    format!("gar:{}", id.as_str())
}

/// Descriptor for one bundled free Lucide icon.
#[derive(Clone, Copy, Debug)]
pub struct LucideIconMeta {
    pub slug: &'static str,
    pub label: &'static str,
    pub keywords: &'static str,
}

/// Curated free Lucide icons tailored to apparel, teams, and garment catalog organization.
pub const LUCIDE_ICON_CATALOG: &[LucideIconMeta] = &[
    LucideIconMeta {
        slug: "shirt",
        label: "Camisa",
        keywords: "camisa camiseta uniforme blusa regata top vestimenta superior",
    },
    LucideIconMeta {
        slug: "tag",
        label: "Etiqueta",
        keywords: "etiqueta categoria tipo marca referencia catalogo",
    },
    LucideIconMeta {
        slug: "folder",
        label: "Pasta",
        keywords: "pasta secao grupo colecao arquivo diretorio",
    },
    LucideIconMeta {
        slug: "layers",
        label: "Camadas",
        keywords: "camadas conjunto kit kit completo partes",
    },
    LucideIconMeta {
        slug: "shield",
        label: "Escudo",
        keywords: "escudo goleiro protecao clube time brasao",
    },
    LucideIconMeta {
        slug: "trophy",
        label: "Troféu",
        keywords: "trofeu campeonato torneio esportiva competicao copa",
    },
    LucideIconMeta {
        slug: "award",
        label: "Medalha",
        keywords: "medalha premio destaque campeonato liga",
    },
    LucideIconMeta {
        slug: "star",
        label: "Estrela",
        keywords: "estrela titular favorito destaque especial",
    },
    LucideIconMeta {
        slug: "flame",
        label: "Chama",
        keywords: "chama esporte performance corrida treino energia",
    },
    LucideIconMeta {
        slug: "zap",
        label: "Raio",
        keywords: "raio treino rapido atletismo futebol futsal",
    },
    LucideIconMeta {
        slug: "crown",
        label: "Coroa",
        keywords: "coroa capitao premium especial linha nobre",
    },
    LucideIconMeta {
        slug: "heart",
        label: "Coração",
        keywords: "coracao feminino infantil baby look casual",
    },
    LucideIconMeta {
        slug: "sun",
        label: "Sol",
        keywords: "sol verao praia regata volei fresco",
    },
    LucideIconMeta {
        slug: "snowflake",
        label: "Inverno",
        keywords: "inverno frio jaqueta agasalho moletom manga longa",
    },
    LucideIconMeta {
        slug: "wind",
        label: "Vento",
        keywords: "vento corta vento ciclismo corrida dry fit",
    },
    LucideIconMeta {
        slug: "users",
        label: "Equipe",
        keywords: "equipe time coletivo masculino elenco jogadores",
    },
    LucideIconMeta {
        slug: "user",
        label: "Atleta",
        keywords: "atleta individual pessoa jogador goleiro",
    },
    LucideIconMeta {
        slug: "package",
        label: "Pacote",
        keywords: "pacote kit entrega conjunto lote",
    },
    LucideIconMeta {
        slug: "scissors",
        label: "Corte",
        keywords: "corte modelagem costura molde alfaiataria",
    },
    LucideIconMeta {
        slug: "palette",
        label: "Paleta",
        keywords: "paleta cores sublimacao estampa arte",
    },
    LucideIconMeta {
        slug: "bookmark",
        label: "Coleção",
        keywords: "colecao linha temporada serie marcador",
    },
    LucideIconMeta {
        slug: "grid",
        label: "Grade",
        keywords: "grade tamanhos tabela medidas padrao",
    },
    LucideIconMeta {
        slug: "sparkles",
        label: "Especial",
        keywords: "especial personalizado edicao comemorativa",
    },
    LucideIconMeta {
        slug: "ruler",
        label: "Régua",
        keywords: "regua medidas dimensoes graduacao molde",
    },
];

/// Filters bundled Lucide icons by slug, Portuguese label, or keywords (case/accent insensitive).
///
/// Returns `(visible_matches, has_more, total_match_count)`.
pub fn search_lucide_icons(query: &str, expanded: bool) -> (Vec<LucideIconMeta>, bool, usize) {
    let normalized = normalize_search_key(query);
    let terms: Vec<&str> = normalized.split_whitespace().collect();

    let all_matches: Vec<LucideIconMeta> = LUCIDE_ICON_CATALOG
        .iter()
        .copied()
        .filter(|meta| {
            if terms.is_empty() {
                return true;
            }
            let haystack =
                normalize_search_key(&format!("{} {} {}", meta.slug, meta.label, meta.keywords));
            terms.iter().all(|term| haystack.contains(term))
        })
        .collect();

    let total = all_matches.len();
    if expanded || total <= DEFAULT_ICON_RESULT_LIMIT {
        (all_matches, false, total)
    } else {
        (
            all_matches
                .into_iter()
                .take(DEFAULT_ICON_RESULT_LIMIT)
                .collect(),
            true,
            total,
        )
    }
}

/// Validates uploaded image bytes against `grade-core` (`CAT-05` PNG/JPEG/WebP <= 400 KB)
/// AND decodes a bounded `<= 48×48` RGBA thumbnail strictly off the UI thread.
///
/// # Errors
///
/// Returns a clear Portuguese error message explaining format, 400 KB limit, or decode failure.
pub fn validate_and_decode_uploaded_image(
    bytes: Vec<u8>,
) -> Result<(CatalogImage, DecodedThumbnail), String> {
    let image = CatalogImage::from_bytes(bytes).map_err(representation_error_message)?;
    let thumb = decode_rgba_thumbnail(&image).ok_or_else(|| {
        "A imagem está corrompida, excede 2048×2048 px ou não pôde ser decodificada como PNG, JPEG ou WebP (CAT-05)."
            .to_string()
    })?;
    Ok((image, thumb))
}

/// Pre-decodes all persisted custom catalog thumbnails off the UI thread (`§7.3`).
pub fn build_catalog_thumbnail_map(catalog: &Catalog) -> HashMap<String, DecodedThumbnail> {
    let mut out = HashMap::new();
    for section in catalog.sections() {
        collect_section_thumbnails(section, &mut out);
    }
    out
}

fn collect_section_thumbnails(
    section: &CatalogSection,
    out: &mut HashMap<String, DecodedThumbnail>,
) {
    if let ItemRepresentation::Image(ref img) = section.representation
        && let Some(thumb) = decode_rgba_thumbnail(img)
    {
        out.insert(section_thumb_key(&section.id), thumb);
    }
    for garment in &section.garments {
        if let ItemRepresentation::Image(ref img) = garment.representation
            && let Some(thumb) = decode_rgba_thumbnail(img)
        {
            out.insert(garment_thumb_key(&garment.id), thumb);
        }
    }
    for child in &section.sections {
        collect_section_thumbnails(child, out);
    }
}

/// Decodes a validated [`CatalogImage`] into a compact `<= 48×48` RGBA buffer with strict limits.
pub fn decode_rgba_thumbnail(image: &CatalogImage) -> Option<DecodedThumbnail> {
    let format = match image.format() {
        CoreImageFormat::Png => ImageFormat::Png,
        CoreImageFormat::Jpeg => ImageFormat::Jpeg,
        CoreImageFormat::Webp => ImageFormat::WebP,
    };

    let mut reader = ImageReader::with_format(Cursor::new(image.bytes()), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DECODE_DIMENSION);
    limits.max_image_height = Some(MAX_DECODE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    reader.limits(limits);

    let decoded = reader.decode().ok()?;
    let thumb = if decoded.width() > THUMBNAIL_MAX_EDGE || decoded.height() > THUMBNAIL_MAX_EDGE {
        decoded.thumbnail(THUMBNAIL_MAX_EDGE, THUMBNAIL_MAX_EDGE)
    } else {
        decoded
    };
    let rgba = thumb.to_rgba8();
    let (width, height) = rgba.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    Some(DecodedThumbnail {
        width,
        height,
        rgba: rgba.into_raw(),
    })
}

/// Projects an [`ItemRepresentation`] into UI display fields using an already-decoded
/// cached `slint::Image` (zero synchronous image decoding on the UI thread — `§7.3`).
///
/// Returns `(rep_kind, icon_name, cached_image, human_label)`.
/// `rep_kind`: `0 = None`, `1 = LucideIcon`, `2 = CustomImage`.
pub fn project_representation_cached(
    rep: &ItemRepresentation,
    cached_thumb: Option<&Image>,
) -> (i32, String, Image, String) {
    match rep {
        ItemRepresentation::None => (
            0,
            String::new(),
            Image::default(),
            "Padrão do catálogo (sem ícone personalizado)".to_string(),
        ),
        ItemRepresentation::LucideIcon(slug) => (
            1,
            slug.clone(),
            Image::default(),
            format!("Ícone Lucide: {slug}"),
        ),
        ItemRepresentation::Image(img) => {
            let fmt = match img.format() {
                CoreImageFormat::Png => "PNG",
                CoreImageFormat::Jpeg => "JPEG",
                CoreImageFormat::Webp => "WebP",
            };
            let kb = (img.bytes().len() as f64) / 1024.0;
            (
                2,
                String::new(),
                cached_thumb.cloned().unwrap_or_default(),
                format!("Imagem {fmt} · {kb:.1} KB"),
            )
        }
    }
}

pub fn representation_error_message(err: RepresentationError) -> String {
    match err {
        RepresentationError::InvalidIconName => {
            "Nome de ícone Lucide inválido (use letras minúsculas, números e hífens).".to_string()
        }
        RepresentationError::EmptyImage => "O arquivo de imagem está vazio (CAT-05).".to_string(),
        RepresentationError::UnsupportedImageFormat => {
            "Formato de imagem não suportado. Envie um arquivo PNG, JPEG ou WebP (CAT-05)."
                .to_string()
        }
        RepresentationError::ImageTooLarge { size, max } => {
            let size_kb = (size as f64) / 1024.0;
            let max_kb = max / 1024;
            format!(
                "Imagem excede o limite de {max_kb} KB (arquivo atual: {size_kb:.1} KB · CAT-05)."
            )
        }
    }
}
