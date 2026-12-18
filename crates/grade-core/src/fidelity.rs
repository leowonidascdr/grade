//! Graphical fidelity policies, ICC preservation rules, transparency/effect compatibility checks,
//! and cross-editor equivalence evaluation (PLG-02, D05, Acceptance L).
//!
//! This module is completely editor-agnostic: it models color models, ICC profiles, transparency
//! constructs, live/raster effects, output format capabilities, and visual comparison metrics
//! without importing any editor crate or performing I/O.
//!
//! Core invariants:
//! - Original colors and ICC profiles are preserved by default (`ColorConversionPolicy::PreserveOriginal`).
//! - Any implicit color space conversion, ICC profile drop, spot/registration downgrade, or
//!   transparency flattening/drop is blocked unless explicitly authorized with a non-empty reason.
//! - Corrupted ICC profiles and unprepared/stale raster effects always block both preview and output.
//! - Cross-editor equivalence is NEVER presumed: without explicitly approved tolerances (`D05`) and
//!   two distinct editors with valid dimensions and metrics, equivalence remains `Unverified`.

use std::collections::BTreeSet;

use crate::geometry::Size;

/// Editor-agnostic color model present in a document or targeted by conversion.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ColorModel {
    Rgb,
    Cmyk,
    Gray,
    Spot,
    Lab,
    Hsb,
    Hsl,
    Yiq,
    Registration,
    Other,
}

/// Device color space declared by an embedded ICC profile.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum IccColorSpace {
    Rgb,
    Cmyk,
    Gray,
    Lab,
    Other,
}

/// Metadata describing an ICC profile embedded in a document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IccProfileInfo {
    pub name: String,
    pub color_space: IccColorSpace,
    pub sha256: String,
    pub valid: bool,
}

/// Metadata describing a named spot ink declared in a document.
#[derive(Clone, Debug, PartialEq)]
pub struct SpotInkInfo {
    pub name: String,
    pub cmyk_fallback: [f32; 4],
}

/// Transparency or compositing feature detected in a document.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum TransparencyFeatureKind {
    UniformOpacity,
    NonUniformMask,
    BlendMode(String),
    OpacityMask,
    GroupIsolationOrKnockout,
    Overprint,
}

/// Single transparency feature tied to an optional object identifier.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TransparencyFeature {
    pub object_id: Option<String>,
    pub kind: TransparencyFeatureKind,
}

/// Support state of an effect in the active headless connector.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum EffectSupport {
    /// Non-destructive live/vector effect preserved natively by the engine.
    PreservedLive,
    /// Raster/bitmap effect rendered and up to date with its source geometry (or supported by headless prep).
    PreparedRaster,
    /// Raster/bitmap effect missing its rendered cache, stale, or unsupported in the headless engine.
    UnpreparedOrStaleRaster,
}

/// Single visual effect present on an object.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EffectFeature {
    pub object_id: Option<String>,
    /// Canonical lowercase kind descriptor (e.g. `"drop_shadow"`, `"lens:brighten"`, `"raster:sharpen"`, `"blend_if"`).
    pub kind: String,
    pub support: EffectSupport,
}

/// Editor-agnostic summary of color, ICC, transparency, and effect features in a document.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DocumentFidelityProfile {
    pub color_models: BTreeSet<ColorModel>,
    pub icc_profiles: Vec<IccProfileInfo>,
    pub spot_inks: Vec<SpotInkInfo>,
    pub transparencies: Vec<TransparencyFeature>,
    pub effects: Vec<EffectFeature>,
}

impl DocumentFidelityProfile {
    pub fn has_valid_icc(&self) -> bool {
        self.icc_profiles.iter().any(|p| p.valid)
    }

    pub fn has_valid_cmyk_icc(&self) -> bool {
        self.icc_profiles
            .iter()
            .any(|p| p.valid && p.color_space == IccColorSpace::Cmyk)
    }

    pub fn has_invalid_icc(&self) -> bool {
        self.icc_profiles.iter().any(|p| !p.valid)
    }

    pub fn has_cmyk(&self) -> bool {
        self.color_models.contains(&ColorModel::Cmyk)
    }

    pub fn has_cmyk_or_spot_or_lab(&self) -> bool {
        self.color_models.contains(&ColorModel::Cmyk)
            || self.color_models.contains(&ColorModel::Spot)
            || self.color_models.contains(&ColorModel::Lab)
            || self.color_models.contains(&ColorModel::Registration)
            || self.color_models.contains(&ColorModel::Other)
            || !self.spot_inks.is_empty()
    }

    pub fn has_rgb_or_lab(&self) -> bool {
        self.color_models.contains(&ColorModel::Rgb)
            || self.color_models.contains(&ColorModel::Lab)
            || self.color_models.contains(&ColorModel::Hsb)
            || self.color_models.contains(&ColorModel::Hsl)
            || self.color_models.contains(&ColorModel::Yiq)
            || self.color_models.contains(&ColorModel::Other)
    }

    pub fn has_extended_color_models(&self) -> bool {
        self.color_models.contains(&ColorModel::Lab)
            || self.color_models.contains(&ColorModel::Hsb)
            || self.color_models.contains(&ColorModel::Hsl)
            || self.color_models.contains(&ColorModel::Yiq)
            || self.color_models.contains(&ColorModel::Other)
    }

    pub fn has_spot_or_registration_inks(&self) -> bool {
        self.color_models.contains(&ColorModel::Spot)
            || self.color_models.contains(&ColorModel::Registration)
            || !self.spot_inks.is_empty()
    }

    pub fn has_transparency_requiring_alpha(&self) -> bool {
        self.transparencies
            .iter()
            .any(|t| !matches!(t.kind, TransparencyFeatureKind::Overprint))
    }
}

/// Explicit user request authorizing specific color or transparency conversions (PLG-02, D05).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ColorConversionRequest {
    pub target_color_space: Option<ColorModel>,
    pub allow_icc_drop: bool,
    pub allow_spot_fallback: bool,
    pub allow_transparency_flattening: bool,
    pub allow_overprint_drop: bool,
    pub reason: String,
}

/// Policy governing color, ICC, and transparency preservation during export (PLG-02, D05).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ColorConversionPolicy {
    /// Mandatory default: preserve original colors, ICC profiles, spot inks, and live transparency.
    #[default]
    PreserveOriginal,
    /// Allow only the conversions explicitly requested and justified by the user.
    ExplicitConversion(ColorConversionRequest),
}

/// Honest capability matrix for a target output format in a given connector.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OutputFormatCapabilities {
    pub format_name: String,
    pub preserves_cmyk: bool,
    pub preserves_spot: bool,
    pub preserves_lab: bool,
    pub preserves_icc_profile: bool,
    pub preserves_transparency: bool,
    pub preserves_opacity_mask: bool,
    pub preserves_group_isolation: bool,
    pub preserves_overprint: bool,
    pub preserves_lenses: bool,
    pub preserves_blend_if: bool,
    /// `None` means all standard engine blend modes are preserved natively;
    /// `Some(set)` lists the exact blend mode names preserved natively (matched case-insensitively).
    pub supported_blend_modes: Option<BTreeSet<String>>,
    pub flattens_transparency: bool,
    pub forces_rgb: bool,
    pub forces_cmyk: bool,
}

/// Context in which a fidelity report was produced.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FidelityContext {
    Preview,
    Output { format: String },
}

/// Overall verdict of graphical fidelity evaluation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FidelityStatus {
    /// All original colors, ICC profiles, transparencies, and supported effects are preserved.
    Preserved,
    /// Output required conversions that were explicitly authorized and audited.
    ConvertedExplicitly,
    /// One or more blocking fidelity violations prevent silent continuation.
    Blocked,
}

/// Severity level of a fidelity finding.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum FidelitySeverity {
    Info,
    Warning,
    Blocking,
}

/// Machine-readable classification of a graphical fidelity finding.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum FidelityFindingCode {
    InvalidIccProfile,
    UnpreparedOrStaleEffect,
    ImplicitColorConversion,
    IccProfileDropped,
    SpotInkDropped,
    TransparencyFlatteningBlocked,
    IncompatibleEffect,
    IncompatibleBlendMode,
    IncompatibleTransparency,
    InvalidConversionRequest,
    PreviewScreenRgbApproximation,
    ActiveTransparencyOrEffectNotice,
}

/// Single diagnostic item in a [`FidelityReport`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FidelityFinding {
    pub severity: FidelitySeverity,
    pub code: FidelityFindingCode,
    pub object_id: Option<String>,
    pub detail: String,
}

/// Audited conversion performed only under [`ColorConversionPolicy::ExplicitConversion`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AppliedConversion {
    ColorSpaceConverted { to: ColorModel },
    IccProfileDropped,
    SpotInkFallbackToProcess,
    TransparencyFlattened,
    OverprintDropped,
}

/// Full fidelity report attached to a preview or output artifact (PLG-02, D05, Acceptance L).
#[derive(Clone, Debug, PartialEq)]
pub struct FidelityReport {
    pub context: FidelityContext,
    pub status: FidelityStatus,
    pub icc_preserved: bool,
    pub applied_conversions: Vec<AppliedConversion>,
    pub findings: Vec<FidelityFinding>,
    pub equivalence: CrossEditorEquivalence,
}

impl FidelityReport {
    pub fn is_blocked(&self) -> bool {
        self.status == FidelityStatus::Blocked
            || self
                .findings
                .iter()
                .any(|f| f.severity == FidelitySeverity::Blocking)
    }

    pub fn blocking_findings(&self) -> Vec<FidelityFinding> {
        self.findings
            .iter()
            .filter(|f| f.severity == FidelitySeverity::Blocking)
            .cloned()
            .collect()
    }
}

/// Approved numeric tolerances for cross-editor visual equivalence (D05, Acceptance L).
///
/// Fields are private so invalid bounds (`NaN`, negative, or missing approval reference) are
/// structurally unrepresentable.
#[derive(Clone, Debug, PartialEq)]
pub struct VisualTolerances {
    max_delta_e00: f64,
    max_mean_delta_e00: f64,
    max_rgb_channel_diff: u8,
    max_alpha_diff: u8,
    approval_ref: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ToleranceConfigError {
    InvalidNumericBound,
    MissingApprovalReference,
}

impl VisualTolerances {
    /// Constructs formally approved cross-editor visual tolerances.
    ///
    /// # Errors
    ///
    /// Returns [`ToleranceConfigError`] if any numeric bound is non-finite/negative, if
    /// `max_mean_delta_e00 > max_delta_e00`, or if `approval_ref` is empty/whitespace.
    pub fn new(
        max_delta_e00: f64,
        max_mean_delta_e00: f64,
        max_rgb_channel_diff: u8,
        max_alpha_diff: u8,
        approval_ref: impl Into<String>,
    ) -> Result<Self, ToleranceConfigError> {
        if !max_delta_e00.is_finite()
            || !max_mean_delta_e00.is_finite()
            || max_delta_e00 < 0.0
            || max_mean_delta_e00 < 0.0
            || max_mean_delta_e00 > max_delta_e00
        {
            return Err(ToleranceConfigError::InvalidNumericBound);
        }
        let approval_ref = approval_ref.into();
        if approval_ref.trim().is_empty() {
            return Err(ToleranceConfigError::MissingApprovalReference);
        }
        Ok(Self {
            max_delta_e00,
            max_mean_delta_e00,
            max_rgb_channel_diff,
            max_alpha_diff,
            approval_ref,
        })
    }

    pub fn max_delta_e00(&self) -> f64 {
        self.max_delta_e00
    }

    pub fn max_mean_delta_e00(&self) -> f64 {
        self.max_mean_delta_e00
    }

    pub fn max_rgb_channel_diff(&self) -> u8 {
        self.max_rgb_channel_diff
    }

    pub fn max_alpha_diff(&self) -> u8 {
        self.max_alpha_diff
    }

    pub fn approval_ref(&self) -> &str {
        &self.approval_ref
    }
}

/// Governance policy for cross-editor visual tolerances (D05).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum VisualTolerancePolicy {
    /// Active D05 default until tolerances are formally homologated across reference editors.
    #[default]
    Unapproved,
    /// Explicitly approved tolerances referencing a formal homologation record.
    Approved(VisualTolerances),
}

/// Pixel-level color/alpha comparison metrics between two rendered images.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VisualComparisonMetrics {
    pub compared_pixels: u64,
    pub differing_pixels: u64,
    pub mean_delta_e00: f64,
    pub max_delta_e00: f64,
    pub max_rgb_channel_diff: u8,
    pub max_alpha_diff: u8,
}

impl VisualComparisonMetrics {
    pub fn is_valid(&self) -> bool {
        let base_ok = self.compared_pixels > 0
            && self.differing_pixels <= self.compared_pixels
            && self.mean_delta_e00.is_finite()
            && self.max_delta_e00.is_finite()
            && self.mean_delta_e00 >= 0.0
            && self.max_delta_e00 >= 0.0
            && self.mean_delta_e00 <= self.max_delta_e00 + 1e-9;
        if !base_ok {
            return false;
        }
        if self.differing_pixels == 0 {
            self.max_rgb_channel_diff == 0
                && self.max_alpha_diff == 0
                && self.max_delta_e00 == 0.0
                && self.mean_delta_e00 == 0.0
        } else {
            self.max_rgb_channel_diff > 0 || self.max_alpha_diff > 0
        }
    }
}

/// Evidence captured from one editor/connector for a single operation (Acceptance L).
#[derive(Clone, Debug, PartialEq)]
pub struct EditorReferenceEvidence {
    pub editor_name: String,
    pub engine_version: String,
    pub operation: String,
    pub capability_available: bool,
    pub capability_note: Option<String>,
    pub icc_preserved: bool,
    pub output_dimensions_mm: Option<Size>,
    pub pixel_dimensions: Option<(u32, u32)>,
    pub fidelity_blocked: bool,
}

/// Reason why cross-editor equivalence cannot be certified as verified.
#[derive(Clone, Debug, PartialEq)]
pub enum EquivalenceUnverifiedReason {
    /// Only one editor was executed; no independent reference editor was compared.
    SingleEditorOnly,
    /// Both evidence records belong to the same editor (never counts as cross-editor equivalence).
    SameEditorOnly,
    /// The two records executed different operations.
    OperationMismatch,
    /// Formal D05 visual tolerances have not yet been approved; measured metrics are kept for inspection.
    TolerancesNotApproved {
        measured: Option<VisualComparisonMetrics>,
    },
    /// Visual comparison metrics or editor identifiers were missing or invalid.
    MissingOrInvalidMetrics,
}

/// Concrete divergence discovered when comparing two editors under approved tolerances.
#[derive(Clone, Debug, PartialEq)]
pub enum EquivalenceViolation {
    FidelityBlocked { editor: String },
    IccPreservationMismatch,
    PhysicalDimensionsMismatch,
    PixelDimensionsMismatch,
    MaxDeltaE00Exceeded { observed: f64, allowed: f64 },
    MeanDeltaE00Exceeded { observed: f64, allowed: f64 },
    MaxRgbChannelDiffExceeded { observed: u8, allowed: u8 },
    MaxAlphaDiffExceeded { observed: u8, allowed: u8 },
}

/// Verdict of cross-editor visual and functional equivalence (PLG-02, D05, Acceptance L).
#[derive(Clone, Debug, PartialEq)]
pub enum CrossEditorEquivalence {
    /// Required capability is unavailable in one of the editors; operation must block with explanation.
    CapabilityUnavailable {
        editor: String,
        operation: String,
        reason: String,
    },
    /// Equivalence has NOT been verified (never simulated as success).
    Unverified(EquivalenceUnverifiedReason),
    /// Formally verified equivalent between two distinct editors within approved D05 tolerances.
    Equivalent {
        reference_editor: String,
        candidate_editor: String,
        tolerance_ref: String,
        metrics: VisualComparisonMetrics,
    },
    /// Formally evaluated under approved tolerances and found divergent.
    Divergent {
        reference_editor: String,
        candidate_editor: String,
        tolerance_ref: String,
        violations: Vec<EquivalenceViolation>,
    },
}

/// Evaluates graphical fidelity for a calibrated screen preview (VAL-01, PLG-02, D05).
///
/// Corrupted ICC profiles and unprepared/stale raster effects always block preview approval.
/// Screen sRGB rendering of CMYK/Spot/Lab artwork is explicitly surfaced as informational notice,
/// and cross-editor equivalence always remains `Unverified(SingleEditorOnly)`.
pub fn evaluate_preview_fidelity(profile: &DocumentFidelityProfile) -> FidelityReport {
    let mut findings = Vec::new();

    check_intrinsic_blockers(profile, &mut findings);

    if profile.has_cmyk_or_spot_or_lab() {
        let detail = if profile.has_valid_cmyk_icc() {
            "screen sRGB preview rendered using embedded CMYK ICC profile; does not replace print proofing"
        } else {
            "screen sRGB preview rendered with built-in color fallback (no embedded CMYK ICC profile); does not replace print proofing"
        };
        findings.push(FidelityFinding {
            severity: FidelitySeverity::Info,
            code: FidelityFindingCode::PreviewScreenRgbApproximation,
            object_id: None,
            detail: detail.into(),
        });
    }

    if !profile.transparencies.is_empty() || !profile.effects.is_empty() {
        findings.push(FidelityFinding {
            severity: FidelitySeverity::Info,
            code: FidelityFindingCode::ActiveTransparencyOrEffectNotice,
            object_id: None,
            detail: format!(
                "preview includes {} transparency feature(s) and {} effect(s) for visual inspection",
                profile.transparencies.len(),
                profile.effects.len()
            ),
        });
    }

    let blocked = findings
        .iter()
        .any(|f| f.severity == FidelitySeverity::Blocking);
    let icc_preserved = !profile.has_invalid_icc();

    FidelityReport {
        context: FidelityContext::Preview,
        status: if blocked {
            FidelityStatus::Blocked
        } else {
            FidelityStatus::Preserved
        },
        icc_preserved,
        applied_conversions: Vec::new(),
        findings,
        equivalence: CrossEditorEquivalence::Unverified(
            EquivalenceUnverifiedReason::SingleEditorOnly,
        ),
    }
}

/// Evaluates graphical fidelity for exporting a document to `target` under `policy` (PLG-02, D05).
pub fn evaluate_output_fidelity(
    profile: &DocumentFidelityProfile,
    target: &OutputFormatCapabilities,
    policy: &ColorConversionPolicy,
) -> FidelityReport {
    let mut findings = Vec::new();
    let mut applied = Vec::new();

    check_intrinsic_blockers(profile, &mut findings);

    let explicit = match policy {
        ColorConversionPolicy::PreserveOriginal => None,
        ColorConversionPolicy::ExplicitConversion(req) => {
            if req.reason.trim().is_empty() {
                findings.push(FidelityFinding {
                    severity: FidelitySeverity::Blocking,
                    code: FidelityFindingCode::InvalidConversionRequest,
                    object_id: None,
                    detail: "explicit color conversion requires a non-empty reason".into(),
                });
                None
            } else {
                Some(req)
            }
        }
    };

    // 1. Implicit color space conversion checks.
    if target.forces_rgb && profile.has_cmyk_or_spot_or_lab() {
        if explicit.is_some_and(|r| r.target_color_space == Some(ColorModel::Rgb)) {
            push_unique_conversion(
                &mut applied,
                AppliedConversion::ColorSpaceConverted {
                    to: ColorModel::Rgb,
                },
            );
        } else {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::ImplicitColorConversion,
                object_id: None,
                detail: format!(
                    "format '{}' converts non-RGB colors to RGB without explicit conversion request",
                    target.format_name
                ),
            });
        }
    }

    if !target.preserves_cmyk && !target.forces_rgb && profile.has_cmyk() {
        if explicit.is_some_and(|r| r.target_color_space == Some(ColorModel::Rgb)) {
            push_unique_conversion(
                &mut applied,
                AppliedConversion::ColorSpaceConverted {
                    to: ColorModel::Rgb,
                },
            );
        } else {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::ImplicitColorConversion,
                object_id: None,
                detail: format!(
                    "format '{}' does not preserve CMYK colors without explicit conversion request",
                    target.format_name
                ),
            });
        }
    }

    if target.forces_cmyk && profile.has_rgb_or_lab() {
        if explicit.is_some_and(|r| r.target_color_space == Some(ColorModel::Cmyk)) {
            push_unique_conversion(
                &mut applied,
                AppliedConversion::ColorSpaceConverted {
                    to: ColorModel::Cmyk,
                },
            );
        } else {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::ImplicitColorConversion,
                object_id: None,
                detail: format!(
                    "format '{}' converts RGB/Lab colors to CMYK without explicit conversion request",
                    target.format_name
                ),
            });
        }
    }

    if profile.has_extended_color_models()
        && !target.preserves_lab
        && !target.forces_rgb
        && !target.forces_cmyk
    {
        // Exporters that do not preserve Lab/HSB/HSL/YIQ natively convert them to RGB (or CMYK if forced).
        if explicit.is_some_and(|r| r.target_color_space == Some(ColorModel::Rgb)) {
            push_unique_conversion(
                &mut applied,
                AppliedConversion::ColorSpaceConverted {
                    to: ColorModel::Rgb,
                },
            );
        } else {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::ImplicitColorConversion,
                object_id: None,
                detail: format!(
                    "format '{}' converts Lab/HSB/HSL/YIQ/Other colors to RGB without explicit RGB conversion request",
                    target.format_name
                ),
            });
        }
    }

    // 2. ICC profile preservation check.
    let mut icc_preserved = !profile.has_invalid_icc();
    if profile.has_valid_icc() && !target.preserves_icc_profile {
        icc_preserved = false;
        if explicit.is_some_and(|r| r.allow_icc_drop) {
            push_unique_conversion(&mut applied, AppliedConversion::IccProfileDropped);
        } else {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::IccProfileDropped,
                object_id: None,
                detail: format!(
                    "format '{}' cannot preserve embedded ICC profile without explicit authorization",
                    target.format_name
                ),
            });
        }
    }

    // 3. Spot / registration ink preservation check.
    if profile.has_spot_or_registration_inks() && !target.preserves_spot {
        if explicit.is_some_and(|r| r.allow_spot_fallback) {
            push_unique_conversion(&mut applied, AppliedConversion::SpotInkFallbackToProcess);
        } else {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::SpotInkDropped,
                object_id: None,
                detail: format!(
                    "format '{}' does not preserve named spot/registration inks without explicit fallback authorization",
                    target.format_name
                ),
            });
        }
    }

    // 4. Transparency flattening vs. unsupported drop check.
    let mut flattened_explicitly = false;
    if profile.has_transparency_requiring_alpha() {
        if target.flattens_transparency {
            if explicit.is_some_and(|r| r.allow_transparency_flattening) {
                flattened_explicitly = true;
                push_unique_conversion(&mut applied, AppliedConversion::TransparencyFlattened);
            } else {
                findings.push(FidelityFinding {
                    severity: FidelitySeverity::Blocking,
                    code: FidelityFindingCode::TransparencyFlatteningBlocked,
                    object_id: None,
                    detail: format!(
                        "format '{}' flattens transparency without explicit authorization",
                        target.format_name
                    ),
                });
            }
        } else if !target.preserves_transparency {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::IncompatibleTransparency,
                object_id: None,
                detail: format!(
                    "format '{}' drops transparency without flattening",
                    target.format_name
                ),
            });
        }
    }

    // 5. Individual transparency feature compatibility checks.
    for feature in &profile.transparencies {
        match &feature.kind {
            TransparencyFeatureKind::OpacityMask if !target.preserves_opacity_mask => {
                if !flattened_explicitly {
                    findings.push(FidelityFinding {
                        severity: FidelitySeverity::Blocking,
                        code: FidelityFindingCode::IncompatibleTransparency,
                        object_id: feature.object_id.clone(),
                        detail: format!(
                            "format '{}' does not preserve opacity mask natively",
                            target.format_name
                        ),
                    });
                }
            }
            TransparencyFeatureKind::GroupIsolationOrKnockout
                if !target.preserves_group_isolation =>
            {
                if !flattened_explicitly {
                    findings.push(FidelityFinding {
                        severity: FidelitySeverity::Blocking,
                        code: FidelityFindingCode::IncompatibleTransparency,
                        object_id: feature.object_id.clone(),
                        detail: format!(
                            "format '{}' does not preserve group isolation/knockout compositing",
                            target.format_name
                        ),
                    });
                }
            }
            TransparencyFeatureKind::Overprint if !target.preserves_overprint => {
                if explicit.is_some_and(|r| r.allow_overprint_drop) {
                    push_unique_conversion(&mut applied, AppliedConversion::OverprintDropped);
                    findings.push(FidelityFinding {
                        severity: FidelitySeverity::Warning,
                        code: FidelityFindingCode::IncompatibleTransparency,
                        object_id: feature.object_id.clone(),
                        detail: format!(
                            "overprint attribute dropped for format '{}' under explicit authorization",
                            target.format_name
                        ),
                    });
                } else {
                    findings.push(FidelityFinding {
                        severity: FidelitySeverity::Blocking,
                        code: FidelityFindingCode::IncompatibleTransparency,
                        object_id: feature.object_id.clone(),
                        detail: format!(
                            "format '{}' does not support overprint attributes",
                            target.format_name
                        ),
                    });
                }
            }
            TransparencyFeatureKind::BlendMode(mode) => {
                let normalized = mode.trim().to_ascii_lowercase();
                if normalized != "normal"
                    && let Some(supported) = &target.supported_blend_modes
                    && !supported
                        .iter()
                        .any(|s| s.trim().eq_ignore_ascii_case(&normalized))
                    && !flattened_explicitly
                {
                    findings.push(FidelityFinding {
                        severity: FidelitySeverity::Blocking,
                        code: FidelityFindingCode::IncompatibleBlendMode,
                        object_id: feature.object_id.clone(),
                        detail: format!(
                            "blend mode '{}' is not natively supported by format '{}'",
                            mode, target.format_name
                        ),
                    });
                }
            }
            _ => {}
        }
    }

    // 6. Effect compatibility checks (e.g. Lenses and BlendIf in formats without native support).
    for effect in &profile.effects {
        let lower = effect.kind.to_ascii_lowercase();
        if lower.starts_with("lens:") && !target.preserves_lenses {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::IncompatibleEffect,
                object_id: effect.object_id.clone(),
                detail: format!(
                    "effect '{}' has no faithful native equivalent in format '{}'",
                    effect.kind, target.format_name
                ),
            });
        } else if lower == "blend_if" && !target.preserves_blend_if {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::IncompatibleEffect,
                object_id: effect.object_id.clone(),
                detail: format!(
                    "effect 'blend_if' is discarded by format '{}'",
                    target.format_name
                ),
            });
        }
    }

    let blocked = findings
        .iter()
        .any(|f| f.severity == FidelitySeverity::Blocking);
    let status = if blocked {
        FidelityStatus::Blocked
    } else if !applied.is_empty() {
        FidelityStatus::ConvertedExplicitly
    } else {
        FidelityStatus::Preserved
    };

    FidelityReport {
        context: FidelityContext::Output {
            format: target.format_name.clone(),
        },
        status,
        icc_preserved,
        applied_conversions: applied,
        findings,
        equivalence: CrossEditorEquivalence::Unverified(
            EquivalenceUnverifiedReason::SingleEditorOnly,
        ),
    }
}

fn push_unique_conversion(applied: &mut Vec<AppliedConversion>, item: AppliedConversion) {
    if !applied.contains(&item) {
        applied.push(item);
    }
}

fn check_intrinsic_blockers(
    profile: &DocumentFidelityProfile,
    findings: &mut Vec<FidelityFinding>,
) {
    for icc in &profile.icc_profiles {
        if !icc.valid {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::InvalidIccProfile,
                object_id: None,
                detail: format!(
                    "embedded ICC profile '{}' ({:?}) is invalid or incompatible",
                    icc.name, icc.color_space
                ),
            });
        }
    }

    for effect in &profile.effects {
        if effect.support == EffectSupport::UnpreparedOrStaleRaster {
            findings.push(FidelityFinding {
                severity: FidelitySeverity::Blocking,
                code: FidelityFindingCode::UnpreparedOrStaleEffect,
                object_id: effect.object_id.clone(),
                detail: format!(
                    "effect '{}' is unsupported, missing its rendered cache, or stale in headless engine",
                    effect.kind
                ),
            });
        }
    }
}

/// Evaluates cross-editor visual and functional equivalence (PLG-02, D05, Acceptance L).
///
/// Guarantees:
/// - Missing required capability in either editor returns `CapabilityUnavailable`.
/// - Missing/empty editor or operation identifiers return `Unverified(MissingOrInvalidMetrics)`.
/// - Comparing the same editor against itself returns `Unverified(SameEditorOnly)`.
/// - Under `VisualTolerancePolicy::Unapproved`, returns `Unverified(TolerancesNotApproved)`
///   preserving the measured metrics without ever certifying equivalence.
/// - Under `VisualTolerancePolicy::Approved`, requires valid physical and pixel dimensions on both
///   sides consistent with `metrics.compared_pixels`.
pub fn evaluate_cross_editor_equivalence(
    reference: &EditorReferenceEvidence,
    candidate: &EditorReferenceEvidence,
    metrics: Option<VisualComparisonMetrics>,
    policy: &VisualTolerancePolicy,
) -> CrossEditorEquivalence {
    if !reference.capability_available {
        return CrossEditorEquivalence::CapabilityUnavailable {
            editor: reference.editor_name.clone(),
            operation: reference.operation.clone(),
            reason: reference
                .capability_note
                .clone()
                .unwrap_or_else(|| "required capability unavailable in reference editor".into()),
        };
    }
    if !candidate.capability_available {
        return CrossEditorEquivalence::CapabilityUnavailable {
            editor: candidate.editor_name.clone(),
            operation: candidate.operation.clone(),
            reason: candidate
                .capability_note
                .clone()
                .unwrap_or_else(|| "required capability unavailable in candidate editor".into()),
        };
    }

    if reference.editor_name.trim().is_empty()
        || candidate.editor_name.trim().is_empty()
        || reference.operation.trim().is_empty()
        || candidate.operation.trim().is_empty()
    {
        return CrossEditorEquivalence::Unverified(
            EquivalenceUnverifiedReason::MissingOrInvalidMetrics,
        );
    }

    if reference
        .editor_name
        .trim()
        .eq_ignore_ascii_case(candidate.editor_name.trim())
    {
        return CrossEditorEquivalence::Unverified(EquivalenceUnverifiedReason::SameEditorOnly);
    }

    if reference.operation.trim() != candidate.operation.trim() {
        return CrossEditorEquivalence::Unverified(EquivalenceUnverifiedReason::OperationMismatch);
    }

    let VisualTolerancePolicy::Approved(tol) = policy else {
        return CrossEditorEquivalence::Unverified(
            EquivalenceUnverifiedReason::TolerancesNotApproved {
                measured: metrics.filter(VisualComparisonMetrics::is_valid),
            },
        );
    };

    let Some(measured) = metrics.filter(VisualComparisonMetrics::is_valid) else {
        return CrossEditorEquivalence::Unverified(
            EquivalenceUnverifiedReason::MissingOrInvalidMetrics,
        );
    };

    let mut violations = Vec::new();
    if reference.fidelity_blocked {
        violations.push(EquivalenceViolation::FidelityBlocked {
            editor: reference.editor_name.clone(),
        });
    }
    if candidate.fidelity_blocked {
        violations.push(EquivalenceViolation::FidelityBlocked {
            editor: candidate.editor_name.clone(),
        });
    }
    if reference.icc_preserved != candidate.icc_preserved || !candidate.icc_preserved {
        violations.push(EquivalenceViolation::IccPreservationMismatch);
    }

    match (
        reference.output_dimensions_mm,
        candidate.output_dimensions_mm,
    ) {
        (Some(a), Some(b))
            if a.is_valid()
                && b.is_valid()
                && (a.width - b.width).abs() <= crate::geometry::D03_TOLERANCES.dimension_mm
                && (a.height - b.height).abs() <= crate::geometry::D03_TOLERANCES.dimension_mm => {}
        _ => violations.push(EquivalenceViolation::PhysicalDimensionsMismatch),
    }

    match (reference.pixel_dimensions, candidate.pixel_dimensions) {
        (Some((aw, ah)), Some((bw, bh)))
            if aw > 0
                && ah > 0
                && (aw, ah) == (bw, bh)
                && u64::from(aw).checked_mul(u64::from(ah)) == Some(measured.compared_pixels) => {}
        _ => violations.push(EquivalenceViolation::PixelDimensionsMismatch),
    }

    if measured.max_delta_e00 > tol.max_delta_e00 {
        violations.push(EquivalenceViolation::MaxDeltaE00Exceeded {
            observed: measured.max_delta_e00,
            allowed: tol.max_delta_e00,
        });
    }
    if measured.mean_delta_e00 > tol.max_mean_delta_e00 {
        violations.push(EquivalenceViolation::MeanDeltaE00Exceeded {
            observed: measured.mean_delta_e00,
            allowed: tol.max_mean_delta_e00,
        });
    }
    if measured.max_rgb_channel_diff > tol.max_rgb_channel_diff {
        violations.push(EquivalenceViolation::MaxRgbChannelDiffExceeded {
            observed: measured.max_rgb_channel_diff,
            allowed: tol.max_rgb_channel_diff,
        });
    }
    if measured.max_alpha_diff > tol.max_alpha_diff {
        violations.push(EquivalenceViolation::MaxAlphaDiffExceeded {
            observed: measured.max_alpha_diff,
            allowed: tol.max_alpha_diff,
        });
    }

    if violations.is_empty() {
        CrossEditorEquivalence::Equivalent {
            reference_editor: reference.editor_name.clone(),
            candidate_editor: candidate.editor_name.clone(),
            tolerance_ref: tol.approval_ref.clone(),
            metrics: measured,
        }
    } else {
        CrossEditorEquivalence::Divergent {
            reference_editor: reference.editor_name.clone(),
            candidate_editor: candidate.editor_name.clone(),
            tolerance_ref: tol.approval_ref.clone(),
            violations,
        }
    }
}
