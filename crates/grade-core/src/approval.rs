//! Session-local preview approval, text decision binding, and scoped auto-invalidation (VAL-01–03, M, O).
//!
//! Approving a preview binds a verified editor render and explicit text decisions to the exact
//! project, catalog, model, area, rule, and binding configuration captured when the preview was
//! rendered. It never substitutes for output profile verification (SAI-01) or commercial
//! production authorization (VAL-04).

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::{
    areas::{Anchor, AreaSet, FitMode, Placement as AreaPlacement, SmartArea},
    art::{ArtError, Layout, Operation, Origin, PieceId, Revision, SizeKey},
    bindings::{Binding, BindingRole, BindingStatus, MasterSource, MasterStatus},
    catalog::Catalog,
    elements::{
        AdaptiveSizing, ElementRule, ElementSet, ElementSetSnapshot, FixedSize, OverflowPolicy,
        PlacementRule, TextFitStatus, VariableRule,
    },
    fidelity::{
        CrossEditorEquivalence, EquivalenceUnverifiedReason, EquivalenceViolation, FidelityContext,
        FidelityFinding, FidelityFindingCode, FidelityReport, FidelitySeverity, FidelityStatus,
    },
    geometry::{Align, Coverage, CoverageSnapshot, Insets, Point, Rect, Size},
    grading::GradedPattern,
    preflight::{Blocker, LocalPreflight, TextReview, TextReviewState},
    project::{PendingRecordIssue, Project, ProjectId, ProjectStage},
    records::{ProductionRecord, RecordId},
    sizing::{DimensionId, ResolvedMeasurement, normalize_key},
};

/// Editor-agnostic adaptation choice bound to an approved preview (COB-01–04, C, D, O).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AdaptationMode {
    /// Integral rectangle positioned on the page with nominal lower-left `origin` in millimetres.
    Full { origin: Point },
    /// Clipped to the bound vector mold contour.
    ClipToMold,
}

/// Verified text decision for one variable object on one piece and record (ELE-03–04, VAL-01, H).
#[derive(Clone, Debug, PartialEq)]
pub struct TextDecisionEvidence {
    pub object_id: String,
    pub record_id: RecordId,
    pub piece_id: PieceId,
    pub content: String,
    pub status: TextFitStatus,
    pub preview_approved: bool,
    pub applied_height_mm: f64,
    pub applied_tracking_mm: f64,
    pub measured_width_mm: Option<f64>,
}

impl TextDecisionEvidence {
    /// Extracts verified approval evidence from a [`TextReview`].
    ///
    /// # Errors
    ///
    /// Fails with [`ApprovalError::UnresolvedTextReview`] unless the object requires no review
    /// (`NoReviewNeeded`) or was explicitly accepted after inspecting a preview (`Accepted`).
    pub fn from_review(review: &TextReview<'_>) -> Result<Self, ApprovalError> {
        let state = review.state();
        let content =
            review
                .reviewed_content()
                .map_err(|pending| ApprovalError::UnresolvedTextReview {
                    object_id: review.text().object_id.clone(),
                    state: pending,
                })?;
        let text = review.text();
        Ok(Self {
            object_id: text.object_id.clone(),
            record_id: text.record_id.clone(),
            piece_id: review.piece_id(),
            content: content.to_owned(),
            status: text.status,
            preview_approved: text.preview_approved || state == TextReviewState::Accepted,
            applied_height_mm: text.applied_height_mm,
            applied_tracking_mm: text.applied_tracking_mm,
            measured_width_mm: text.measured_width_mm,
        })
    }
}

/// Opaque snapshot of the exact configuration rendered into a preview (VAL-01, VAL-03).
///
/// Captured when a preview is rendered so subsequent edits to the record, catalog, layout,
/// smart areas, element rules, master source, or bindings prevent approving a stale preview.
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedPieceState {
    key: PieceApprovalKey,
    snapshot: PieceStateSnapshot,
}

impl RenderedPieceState {
    /// Captures the exact validated configuration of `(record_id, piece_id)` at render time.
    ///
    /// # Errors
    ///
    /// Returns [`ArtError`] if the record or piece is currently not ready for rendering.
    pub fn capture(
        project: &Project,
        catalog: &Catalog,
        record_id: &RecordId,
        piece_id: PieceId,
    ) -> Result<Self, ArtError> {
        let plan = project.prepare_piece(catalog, record_id, piece_id)?;
        let record = project.record(record_id).ok_or(ArtError::UnknownRecord)?;
        let garment = record.garment_id.as_ref().ok_or(ArtError::PendingRecord)?;
        let artwork = project.artwork(garment).ok_or(ArtError::UnknownPiece)?;
        let snapshot = capture_snapshot(catalog, record, garment, artwork, &plan)?;
        Ok(Self {
            key: PieceApprovalKey {
                project_id: project.id().clone(),
                record_id: record_id.clone(),
                piece_id,
            },
            snapshot,
        })
    }

    pub fn project_id(&self) -> &ProjectId {
        &self.key.project_id
    }

    pub fn record_id(&self) -> &RecordId {
        &self.key.record_id
    }

    pub fn piece_id(&self) -> PieceId {
        self.key.piece_id
    }

    /// Returns every difference or blocker that invalidates this rendered state against live data.
    pub fn invalidation_reasons(
        &self,
        project: &Project,
        catalog: &Catalog,
    ) -> Vec<InvalidationReason> {
        diff_reasons(project, catalog, &self.key, &self.snapshot)
    }

    /// Returns `true` only when `project` and `catalog` still match this rendered state exactly.
    pub fn is_current(&self, project: &Project, catalog: &Catalog) -> bool {
        self.invalidation_reasons(project, catalog).is_empty()
    }
}

/// Editor-agnostic preview evidence produced by rendering one record and piece (VAL-01).
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewEvidence {
    pub project_id: ProjectId,
    pub record_id: RecordId,
    pub piece_id: PieceId,
    pub rendered_state: RenderedPieceState,
    pub adaptation: Option<AdaptationMode>,
    pub master_sha256: String,
    pub composition_sha256: String,
    pub preview_sha256: String,
    pub dpi: f64,
    pub text_decisions: Vec<TextDecisionEvidence>,
}

/// Stable key identifying one `(project, record, piece)` approval slot.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct PieceApprovalKey {
    pub project_id: ProjectId,
    pub record_id: RecordId,
    pub piece_id: PieceId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApprovalError {
    ProjectMismatch,
    InvalidEvidence,
    StalePreview {
        reasons: Vec<InvalidationReason>,
    },
    Preparation(ArtError),
    AdaptationMismatch,
    MissingMold,
    MasterMismatch,
    UnresolvedTextReview {
        object_id: String,
        state: TextReviewState,
    },
    MissingTextDecision {
        object_id: String,
    },
    DuplicateTextDecision {
        object_id: String,
    },
    UnexpectedTextDecision {
        object_id: String,
    },
    StaleTextDecision {
        object_id: String,
    },
    FidelityBlocked(Vec<FidelityFinding>),
    InvalidSnapshot,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InvalidationReason {
    ProjectMismatch,
    RecordRemoved,
    PieceRemoved,
    RecordChanged,
    RecordBlocked,
    CatalogSizeChanged,
    ModelRevisionChanged,
    PieceConfigurationChanged,
    LayoutChanged,
    AreasChanged,
    ElementRulesChanged,
    MasterSourceChanged,
    BindingChanged,
    PreflightBlocked(ArtError),
}

#[derive(Clone, Debug, PartialEq)]
pub enum PieceApprovalStatus {
    /// Approved for the exact current configuration and rendered preview.
    Approved {
        adaptation: Option<AdaptationMode>,
        master_sha256: String,
        composition_sha256: String,
        preview_sha256: String,
    },
    /// Ready for preview inspection, but not yet approved by the user.
    PendingPreview,
    /// Previously approved, but invalidated by subsequent changes in scope (VAL-03).
    Invalidated { reasons: Vec<InvalidationReason> },
    /// Blocked by local preflight issues before a preview can be approved.
    Blocked { stage: ProjectStage },
}

#[derive(Clone, Debug, PartialEq)]
pub struct PieceSummaryStatus {
    pub piece_id: PieceId,
    pub piece_name: String,
    pub origin: Origin,
    pub operation: Operation,
    pub status: PieceApprovalStatus,
}

/// Per-record validation rollup tracking mixed pieces under the same unit (VAL-01–03, O).
#[derive(Clone, Debug, PartialEq)]
pub struct UnitValidationStatus {
    pub record_id: RecordId,
    pub quantity: Option<u64>,
    pub pieces: Vec<PieceSummaryStatus>,
    pub all_pieces_approved: bool,
    pub has_invalidated_pieces: bool,
    pub has_blockers: bool,
}

/// Combined local preflight and editor-preview approval report for a project (VAL-01–03).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectValidationReport {
    pub project_id: ProjectId,
    pub preflight: LocalPreflight,
    pub units: Vec<UnitValidationStatus>,
    /// True only when local preflight has zero blockers and every piece of every unit is approved.
    pub editor_previews_complete: bool,
    /// Always false in this layer: output profile validation belongs to SAI-01.
    pub output_profile_verified: bool,
    /// Always false in this layer: commercial authorization belongs to VAL-04 / licensing.
    pub commercial_authorization_verified: bool,
}

/// Pure serializable snapshot of one smart area scoped to a single size (`VAL-03`, `D01`).
#[derive(Clone, Debug, PartialEq)]
pub struct ScopedAreaSnapshot {
    pub id: String,
    pub rect: Rect,
    pub margin: Insets,
    pub align_x: Align,
    pub align_y: Align,
    pub fit: FitMode,
    pub vector_objects: Vec<String>,
    pub placement: AreaPlacement,
    pub size_override: Option<Rect>,
    pub needs_review: bool,
}

/// Pure serializable snapshot of anchors and smart areas scoped to a single size (`VAL-03`, `D01`).
#[derive(Clone, Debug, PartialEq)]
pub struct ScopedAreasSnapshot {
    pub anchors: BTreeMap<String, Anchor>,
    pub areas: BTreeMap<String, ScopedAreaSnapshot>,
}

/// Pure serializable snapshot of adaptive element sizing scoped to a single size (`VAL-03`, `D01`).
#[derive(Clone, Debug, PartialEq)]
pub enum ScopedAdaptiveSizing {
    Proportional {
        reference_id: String,
        by_height: bool,
        ratio: f64,
        min_mm: Option<f64>,
        max_mm: Option<f64>,
    },
    SizeTableEntry(Option<FixedSize>),
}

/// Pure serializable snapshot of an element rule scoped to a single size (`VAL-03`, `D01`).
#[derive(Clone, Debug, PartialEq)]
pub enum ScopedElementRule {
    BaseArt,
    Protected {
        size: FixedSize,
        placement: Option<PlacementRule>,
    },
    Adaptive {
        sizing: ScopedAdaptiveSizing,
        placement: Option<PlacementRule>,
    },
    Variable(VariableRule),
}

/// Pure serializable snapshot of [`RenderedPieceState`] (`VAL-01`, `VAL-03`, `D01`).
#[derive(Clone, Debug, PartialEq)]
pub struct RenderedPieceStateSnapshot {
    pub key: PieceApprovalKey,
    pub record: ProductionRecord,
    pub size_key: SizeKey,
    pub catalog_print_label: String,
    pub catalog_measurements: Vec<(DimensionId, ResolvedMeasurement)>,
    pub artwork_revision: Option<Revision>,
    pub piece_name: String,
    pub origin: Origin,
    pub operation: Operation,
    pub target: Size,
    pub graded: Option<GradedPattern>,
    pub coverage: Option<CoverageSnapshot>,
    pub layout: Option<Layout>,
    pub areas: ScopedAreasSnapshot,
    pub elements: BTreeMap<String, ScopedElementRule>,
    pub master: Option<MasterSource>,
    pub master_status: MasterStatus,
    pub size_bindings: Vec<Binding>,
}

/// Pure serializable snapshot of [`PreviewEvidence`] (`VAL-01`, `VAL-03`, `D01`).
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewEvidenceSnapshot {
    pub project_id: ProjectId,
    pub record_id: RecordId,
    pub piece_id: PieceId,
    pub rendered_state: RenderedPieceStateSnapshot,
    pub adaptation: Option<AdaptationMode>,
    pub master_sha256: String,
    pub composition_sha256: String,
    pub preview_sha256: String,
    pub dpi: f64,
    pub text_decisions: Vec<TextDecisionEvidence>,
}

/// Pure serializable snapshot of one approved entry in [`ApprovalBook`] (`VAL-01`, `VAL-03`, `D01`).
#[derive(Clone, Debug, PartialEq)]
pub struct ApprovedEntrySnapshot {
    pub evidence: PreviewEvidenceSnapshot,
    pub fidelity: Option<FidelityReport>,
}

/// Pure serializable snapshot of [`ApprovalBook`] (`VAL-01`, `VAL-03`, `D01`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ApprovalBookSnapshot {
    pub entries: Vec<ApprovedEntrySnapshot>,
}

#[derive(Clone, Debug, PartialEq)]
struct PieceStateSnapshot {
    record: ProductionRecord,
    size_key: SizeKey,
    catalog_print_label: String,
    catalog_measurements: Vec<(DimensionId, ResolvedMeasurement)>,
    artwork_revision: Option<Revision>,
    piece_name: String,
    origin: Origin,
    operation: Operation,
    target: Size,
    graded: Option<GradedPattern>,
    coverage: Option<Coverage>,
    layout: Option<Layout>,
    areas: ScopedAreasSnapshot,
    elements: BTreeMap<String, ScopedElementRule>,
    master: Option<MasterSource>,
    master_status: MasterStatus,
    size_bindings: Vec<Binding>,
}

#[derive(Clone, Debug)]
struct ApprovedEntry {
    evidence: PreviewEvidence,
    snapshot: PieceStateSnapshot,
    fidelity: Option<FidelityReport>,
}

/// In-memory registry of preview approvals with automatic structural invalidation (VAL-01, VAL-03).
#[derive(Clone, Debug, Default)]
pub struct ApprovalBook {
    entries: HashMap<PieceApprovalKey, ApprovedEntry>,
}

impl ApprovalBook {
    pub fn new() -> Self {
        Self::default()
    }

    /// Captures all stored approvals in deterministic key order for local persistence (`D01`).
    pub fn snapshot(&self) -> ApprovalBookSnapshot {
        let mut entries: Vec<ApprovedEntrySnapshot> = self
            .entries
            .values()
            .map(|entry| {
                let snap = &entry.snapshot;
                let rendered_state = RenderedPieceStateSnapshot {
                    key: entry.evidence.rendered_state.key.clone(),
                    record: snap.record.clone(),
                    size_key: snap.size_key.clone(),
                    catalog_print_label: snap.catalog_print_label.clone(),
                    catalog_measurements: snap.catalog_measurements.clone(),
                    artwork_revision: snap.artwork_revision.clone(),
                    piece_name: snap.piece_name.clone(),
                    origin: snap.origin,
                    operation: snap.operation,
                    target: snap.target,
                    graded: snap.graded.clone(),
                    coverage: snap.coverage.map(Coverage::snapshot),
                    layout: snap.layout,
                    areas: snap.areas.clone(),
                    elements: snap.elements.clone(),
                    master: snap.master.clone(),
                    master_status: snap.master_status.clone(),
                    size_bindings: snap.size_bindings.clone(),
                };
                ApprovedEntrySnapshot {
                    evidence: PreviewEvidenceSnapshot {
                        project_id: entry.evidence.project_id.clone(),
                        record_id: entry.evidence.record_id.clone(),
                        piece_id: entry.evidence.piece_id,
                        rendered_state,
                        adaptation: entry.evidence.adaptation,
                        master_sha256: entry.evidence.master_sha256.clone(),
                        composition_sha256: entry.evidence.composition_sha256.clone(),
                        preview_sha256: entry.evidence.preview_sha256.clone(),
                        dpi: entry.evidence.dpi,
                        text_decisions: entry.evidence.text_decisions.clone(),
                    },
                    fidelity: entry.fidelity.clone(),
                }
            })
            .collect();
        entries.sort_by(|a, b| {
            a.evidence
                .project_id
                .as_str()
                .cmp(b.evidence.project_id.as_str())
                .then_with(|| {
                    a.evidence
                        .record_id
                        .as_str()
                        .cmp(b.evidence.record_id.as_str())
                })
                .then_with(|| a.evidence.piece_id.cmp(&b.evidence.piece_id))
        });
        ApprovalBookSnapshot { entries }
    }

    /// Reconstructs an [`ApprovalBook`] from a persisted snapshot verifying every invariant (`D01`).
    pub fn restore(snapshot: ApprovalBookSnapshot) -> Result<Self, ApprovalError> {
        let mut entries = HashMap::with_capacity(snapshot.entries.len());
        for raw in snapshot.entries {
            let (key, entry) = restore_approved_entry(raw)?;
            if entries.insert(key, entry).is_some() {
                return Err(ApprovalError::InvalidSnapshot);
            }
        }
        Ok(Self { entries })
    }

    /// Records a user-confirmed preview approval bound to the exact rendered state (VAL-01, VAL-03).
    ///
    /// # Errors
    ///
    /// Rejects mismatched projects, stale previews whose state changed after rendering, invalid
    /// hashes/DPI, preflight blockers, master mismatches, adaptation mismatches, and missing,
    /// stale, blocked, or unaccepted text reviews.
    pub fn approve_piece(
        &mut self,
        project: &Project,
        catalog: &Catalog,
        evidence: PreviewEvidence,
    ) -> Result<PieceApprovalKey, ApprovalError> {
        self.approve_piece_inner(project, catalog, evidence, None)
    }

    /// Records a user-confirmed preview approval bound to both the rendered state and a verified
    /// preview graphical-fidelity report (VAL-01, VAL-03, PLG-02, D05).
    ///
    /// # Errors
    ///
    /// Returns [`ApprovalError::InvalidEvidence`] if `fidelity` is not a preview report,
    /// [`ApprovalError::FidelityBlocked`] if `fidelity` contains any blocking finding, or any
    /// standard [`ApprovalError`] from state/text validation.
    pub fn approve_piece_with_fidelity(
        &mut self,
        project: &Project,
        catalog: &Catalog,
        evidence: PreviewEvidence,
        fidelity: FidelityReport,
    ) -> Result<PieceApprovalKey, ApprovalError> {
        if fidelity.context != FidelityContext::Preview {
            return Err(ApprovalError::InvalidEvidence);
        }
        if fidelity.is_blocked() {
            return Err(ApprovalError::FidelityBlocked(fidelity.blocking_findings()));
        }
        if fidelity.status != FidelityStatus::Preserved
            || !fidelity.icc_preserved
            || !fidelity.applied_conversions.is_empty()
        {
            return Err(ApprovalError::InvalidEvidence);
        }
        self.approve_piece_inner(project, catalog, evidence, Some(fidelity))
    }

    /// Returns the graphical fidelity report stored with a currently valid approved
    /// `(project, record, piece)` — returning `None` if the approval has been invalidated (VAL-03).
    pub fn approved_fidelity(
        &self,
        project: &Project,
        catalog: &Catalog,
        record_id: &RecordId,
        piece_id: PieceId,
    ) -> Option<&FidelityReport> {
        let key = PieceApprovalKey {
            project_id: project.id().clone(),
            record_id: record_id.clone(),
            piece_id,
        };
        let entry = self.entries.get(&key)?;
        if !diff_reasons(project, catalog, &key, &entry.snapshot).is_empty() {
            return None;
        }
        entry.fidelity.as_ref()
    }

    fn approve_piece_inner(
        &mut self,
        project: &Project,
        catalog: &Catalog,
        evidence: PreviewEvidence,
        fidelity: Option<FidelityReport>,
    ) -> Result<PieceApprovalKey, ApprovalError> {
        if &evidence.project_id != project.id() {
            return Err(ApprovalError::ProjectMismatch);
        }
        if evidence.rendered_state.project_id() != &evidence.project_id
            || evidence.rendered_state.record_id() != &evidence.record_id
            || evidence.rendered_state.piece_id() != evidence.piece_id
        {
            return Err(ApprovalError::InvalidEvidence);
        }
        if !evidence.dpi.is_finite()
            || evidence.dpi <= 0.0
            || evidence.master_sha256.trim().is_empty()
            || evidence.composition_sha256.trim().is_empty()
            || evidence.preview_sha256.trim().is_empty()
        {
            return Err(ApprovalError::InvalidEvidence);
        }
        if let Some(AdaptationMode::Full { origin }) = evidence.adaptation
            && !origin.is_valid()
        {
            return Err(ApprovalError::InvalidEvidence);
        }

        let plan = project
            .prepare_piece(catalog, &evidence.record_id, evidence.piece_id)
            .map_err(ApprovalError::Preparation)?;
        if plan.coverage.is_some() != evidence.adaptation.is_some() {
            return Err(ApprovalError::AdaptationMismatch);
        }
        // Graded destinations derive the mold contour from the base pattern instead of a binding.
        if evidence.adaptation == Some(AdaptationMode::ClipToMold) && plan.graded.is_none() {
            let mold = plan
                .piece
                .bindings
                .valid_binding(&plan.key, BindingRole::Mold)
                .map_err(|_| ApprovalError::MissingMold)?;
            if mold.object.dimensions != plan.target {
                return Err(ApprovalError::MissingMold);
            }
        }
        if plan.piece.bindings.master_status() != &MasterStatus::Valid
            || plan
                .piece
                .bindings
                .master()
                .is_none_or(|m| m.fingerprint != evidence.master_sha256)
        {
            return Err(ApprovalError::MasterMismatch);
        }

        let stale_reasons = evidence
            .rendered_state
            .invalidation_reasons(project, catalog);
        if !stale_reasons.is_empty() {
            return Err(ApprovalError::StalePreview {
                reasons: stale_reasons,
            });
        }

        validate_text_decisions(&plan, &evidence)?;

        let key = evidence.rendered_state.key.clone();
        let snapshot = evidence.rendered_state.snapshot.clone();
        self.entries.insert(
            key.clone(),
            ApprovedEntry {
                evidence,
                snapshot,
                fidelity,
            },
        );
        Ok(key)
    }

    /// Removes any stored approval for `(project_id, record_id, piece_id)`.
    pub fn revoke_piece(
        &mut self,
        project_id: &ProjectId,
        record_id: &RecordId,
        piece_id: PieceId,
    ) -> bool {
        self.entries
            .remove(&PieceApprovalKey {
                project_id: project_id.clone(),
                record_id: record_id.clone(),
                piece_id,
            })
            .is_some()
    }

    /// Removes stored approvals belonging to `project` that are currently invalidated.
    /// Entries belonging to other projects are never touched.
    pub fn prune_invalidated(&mut self, project: &Project, catalog: &Catalog) -> usize {
        let stale: Vec<PieceApprovalKey> = self
            .entries
            .iter()
            .filter(|(k, entry)| {
                &k.project_id == project.id()
                    && !diff_reasons(project, catalog, k, &entry.snapshot).is_empty()
            })
            .map(|(k, _)| k.clone())
            .collect();
        let count = stale.len();
        for key in stale {
            self.entries.remove(&key);
        }
        count
    }

    /// Returns the live status of one `(record, piece)` pair without mutating stored approvals.
    ///
    /// Refreshing status without an editor never converts pending or invalidated items into approved.
    pub fn piece_status(
        &self,
        project: &Project,
        catalog: &Catalog,
        record_id: &RecordId,
        piece_id: PieceId,
    ) -> PieceApprovalStatus {
        let key = PieceApprovalKey {
            project_id: project.id().clone(),
            record_id: record_id.clone(),
            piece_id,
        };
        if let Some(entry) = self.entries.get(&key) {
            let reasons = diff_reasons(project, catalog, &key, &entry.snapshot);
            if reasons.is_empty() {
                return PieceApprovalStatus::Approved {
                    adaptation: entry.evidence.adaptation,
                    master_sha256: entry.evidence.master_sha256.clone(),
                    composition_sha256: entry.evidence.composition_sha256.clone(),
                    preview_sha256: entry.evidence.preview_sha256.clone(),
                };
            }
            return PieceApprovalStatus::Invalidated { reasons };
        }

        if let Some(record) = project.record(record_id) {
            let issues = project.compute_record_issues(catalog, record);
            if let Some(first) = issues.into_iter().next() {
                let stage = PendingRecordIssue::new(catalog, record, first).destination;
                return PieceApprovalStatus::Blocked { stage };
            }
        }
        match project.prepare_piece(catalog, record_id, piece_id) {
            Ok(_) => PieceApprovalStatus::PendingPreview,
            Err(error) => PieceApprovalStatus::Blocked {
                stage: Blocker::Piece(record_id.clone(), piece_id, error).destination(),
            },
        }
    }

    /// Lists every previously approved `(record, piece)` in `project` currently invalidated (VAL-03).
    pub fn affected_scope(
        &self,
        project: &Project,
        catalog: &Catalog,
    ) -> Vec<(RecordId, PieceId, Vec<InvalidationReason>)> {
        let mut out = Vec::new();
        for record in project.records() {
            if let Some(garment) = &record.garment_id
                && let Some(art) = project.artwork(garment)
            {
                for piece in art.pieces() {
                    let key = PieceApprovalKey {
                        project_id: project.id().clone(),
                        record_id: record.id.clone(),
                        piece_id: piece.id(),
                    };
                    if let Some(entry) = self.entries.get(&key) {
                        let reasons = diff_reasons(project, catalog, &key, &entry.snapshot);
                        if !reasons.is_empty() {
                            out.push((record.id.clone(), piece.id(), reasons));
                        }
                    }
                }
            }
        }
        // Include orphaned approvals for this project whose record or piece was removed.
        let mut seen: HashSet<(String, PieceId)> = out
            .iter()
            .map(|(r, p, _)| (r.as_str().to_owned(), *p))
            .collect();
        let mut extras: Vec<_> = self
            .entries
            .iter()
            .filter(|(k, _)| &k.project_id == project.id())
            .filter_map(|(k, entry)| {
                if seen.contains(&(k.record_id.as_str().to_owned(), k.piece_id)) {
                    return None;
                }
                let reasons = diff_reasons(project, catalog, k, &entry.snapshot);
                if reasons.is_empty() {
                    return None;
                }
                seen.insert((k.record_id.as_str().to_owned(), k.piece_id));
                Some((k.record_id.clone(), k.piece_id, reasons))
            })
            .collect();
        extras.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()).then_with(|| a.1.cmp(&b.1)));
        out.extend(extras);
        out
    }

    /// Evaluates one record's pieces together under the same unit (VAL-01–03, O).
    pub fn unit_status(
        &self,
        project: &Project,
        catalog: &Catalog,
        record_id: &RecordId,
    ) -> Option<UnitValidationStatus> {
        let record = project.record(record_id)?;
        let record_has_issues = !project.compute_record_issues(catalog, record).is_empty();
        let pieces: Vec<PieceSummaryStatus> = record
            .garment_id
            .as_ref()
            .and_then(|g| project.artwork(g))
            .map(|art| {
                art.pieces()
                    .iter()
                    .map(|piece| PieceSummaryStatus {
                        piece_id: piece.id(),
                        piece_name: piece.name().to_owned(),
                        origin: piece.origin,
                        operation: piece.operation,
                        status: self.piece_status(project, catalog, &record.id, piece.id()),
                    })
                    .collect()
            })
            .unwrap_or_default();
        let has_invalidated_pieces = pieces
            .iter()
            .any(|p| matches!(p.status, PieceApprovalStatus::Invalidated { .. }));
        let has_blockers = record_has_issues
            || pieces.is_empty()
            || pieces.iter().any(|p| match &p.status {
                PieceApprovalStatus::Blocked { .. } => true,
                PieceApprovalStatus::Invalidated { reasons } => reasons.iter().any(|r| {
                    matches!(
                        r,
                        InvalidationReason::PreflightBlocked(_) | InvalidationReason::RecordBlocked
                    )
                }),
                _ => false,
            });
        let all_pieces_approved = !has_blockers
            && !pieces.is_empty()
            && pieces
                .iter()
                .all(|p| matches!(p.status, PieceApprovalStatus::Approved { .. }));
        Some(UnitValidationStatus {
            record_id: record.id.clone(),
            quantity: record.quantity.map(|q| q.get()),
            pieces,
            all_pieces_approved,
            has_invalidated_pieces,
            has_blockers,
        })
    }

    /// Evaluates the full project combining local preflight and preview approvals (VAL-01–03).
    pub fn evaluate(&self, project: &Project, catalog: &Catalog) -> ProjectValidationReport {
        let preflight = project.local_preflight(catalog);
        let units: Vec<UnitValidationStatus> = project
            .records()
            .iter()
            .filter_map(|r| self.unit_status(project, catalog, &r.id))
            .collect();
        let editor_previews_complete = preflight.blockers.is_empty()
            && !units.is_empty()
            && units.iter().all(|u| u.all_pieces_approved);
        ProjectValidationReport {
            project_id: project.id().clone(),
            preflight,
            units,
            editor_previews_complete,
            output_profile_verified: false,
            commercial_authorization_verified: false,
        }
    }
}

fn validate_text_decisions(
    plan: &crate::art::PiecePlan<'_>,
    evidence: &PreviewEvidence,
) -> Result<(), ApprovalError> {
    let mut expected_vars = HashMap::new();
    for (uid, rule) in plan.piece.elements.rules() {
        if let ElementRule::Variable(var) = rule {
            expected_vars.insert(uid, var);
        }
    }
    validate_text_decisions_core(
        plan.variables,
        &expected_vars,
        &evidence.record_id,
        evidence.piece_id,
        &evidence.text_decisions,
    )
}

fn validate_text_decisions_core(
    variables_record: Option<&ProductionRecord>,
    expected_vars: &HashMap<&str, &VariableRule>,
    record_id: &RecordId,
    piece_id: PieceId,
    decisions: &[TextDecisionEvidence],
) -> Result<(), ApprovalError> {
    let Some(record) = variables_record else {
        if let Some(extra) = decisions.first() {
            return Err(ApprovalError::UnexpectedTextDecision {
                object_id: extra.object_id.clone(),
            });
        }
        return Ok(());
    };
    let mut seen = HashSet::new();
    for decision in decisions {
        if !seen.insert(decision.object_id.as_str()) {
            return Err(ApprovalError::DuplicateTextDecision {
                object_id: decision.object_id.clone(),
            });
        }
        let Some(rule) = expected_vars.get(decision.object_id.as_str()) else {
            return Err(ApprovalError::UnexpectedTextDecision {
                object_id: decision.object_id.clone(),
            });
        };
        if &decision.record_id != record_id || decision.piece_id != piece_id {
            return Err(ApprovalError::StaleTextDecision {
                object_id: decision.object_id.clone(),
            });
        }
        let expected_content = rule.content(record);
        if decision.content != expected_content {
            return Err(ApprovalError::StaleTextDecision {
                object_id: decision.object_id.clone(),
            });
        }
        let h = decision.applied_height_mm;
        let t = decision.applied_tracking_mm;
        let min_t = rule.min_tracking_mm.unwrap_or(rule.tracking_mm);
        if !h.is_finite() || !t.is_finite() {
            return Err(ApprovalError::StaleTextDecision {
                object_id: decision.object_id.clone(),
            });
        }
        let nominal_style =
            (h - rule.height_mm).abs() <= 1e-9 && (t - rule.tracking_mm).abs() <= 1e-9;
        let within_limits = h >= rule.min_height_mm - 1e-9
            && h <= rule.height_mm + 1e-9
            && t >= min_t - 1e-9
            && t <= rule.tracking_mm + 1e-9;
        let width_valid = decision
            .measured_width_mm
            .is_none_or(|w| w.is_finite() && w >= 0.0);
        if !width_valid {
            return Err(ApprovalError::StaleTextDecision {
                object_id: decision.object_id.clone(),
            });
        }

        match decision.status {
            TextFitStatus::EmptyField => {
                if !expected_content.is_empty()
                    || decision.measured_width_mm.is_some()
                    || !nominal_style
                {
                    return Err(ApprovalError::StaleTextDecision {
                        object_id: decision.object_id.clone(),
                    });
                }
            }
            TextFitStatus::Fits => {
                let fits_width = decision
                    .measured_width_mm
                    .is_some_and(|w| w <= rule.max_width_mm + 1e-9);
                if expected_content.is_empty() || !fits_width || !nominal_style {
                    return Err(ApprovalError::StaleTextDecision {
                        object_id: decision.object_id.clone(),
                    });
                }
            }
            TextFitStatus::OverflowWarning => {
                if !decision.preview_approved {
                    return Err(ApprovalError::UnresolvedTextReview {
                        object_id: decision.object_id.clone(),
                        state: TextReviewState::Warning,
                    });
                }
                let overflows = decision
                    .measured_width_mm
                    .is_some_and(|w| w > rule.max_width_mm - 1e-9);
                if expected_content.is_empty()
                    || rule.overflow_policy != OverflowPolicy::WarnAndReview
                    || !overflows
                    || !nominal_style
                {
                    return Err(ApprovalError::StaleTextDecision {
                        object_id: decision.object_id.clone(),
                    });
                }
            }
            TextFitStatus::AdjustedNeedsPreview => {
                if !decision.preview_approved {
                    return Err(ApprovalError::UnresolvedTextReview {
                        object_id: decision.object_id.clone(),
                        state: TextReviewState::PreviewRequired,
                    });
                }
                let fits_width = decision
                    .measured_width_mm
                    .is_some_and(|w| w <= rule.max_width_mm + 1e-9);
                if expected_content.is_empty()
                    || rule.overflow_policy != OverflowPolicy::FitWithinLimits
                    || !fits_width
                    || !within_limits
                {
                    return Err(ApprovalError::StaleTextDecision {
                        object_id: decision.object_id.clone(),
                    });
                }
            }
            _ => {
                return Err(ApprovalError::UnresolvedTextReview {
                    object_id: decision.object_id.clone(),
                    state: TextReviewState::Blocked,
                });
            }
        }
    }
    for uid in expected_vars.keys() {
        if !seen.contains(uid) {
            return Err(ApprovalError::MissingTextDecision {
                object_id: (*uid).to_owned(),
            });
        }
    }
    Ok(())
}

fn catalog_measurements_for_size(
    catalog: &Catalog,
    garment: &crate::catalog::GarmentId,
    key: &SizeKey,
) -> Option<(String, Vec<(DimensionId, ResolvedMeasurement)>)> {
    let group = catalog.size_group(garment, &key.group)?;
    let label = group.print_label(&key.size).ok()?;
    let mut measurements = Vec::with_capacity(group.dimensions().len());
    for dim in group.dimensions() {
        let resolved = group.resolve_measurement(&key.size, &dim.id).ok()?;
        measurements.push((dim.id.clone(), resolved));
    }
    Some((label, measurements))
}

fn bindings_for_size(bindings: &crate::bindings::Bindings, key: &SizeKey) -> Vec<Binding> {
    let mut list: Vec<Binding> = bindings
        .all()
        .iter()
        .filter(|b| &b.size == key)
        .cloned()
        .collect();
    list.sort_by_key(|b| b.id);
    list
}

fn areas_for_size(areas: &AreaSet, key: &SizeKey) -> ScopedAreasSnapshot {
    ScopedAreasSnapshot {
        anchors: areas.anchors().clone(),
        areas: areas
            .areas()
            .iter()
            .map(|(k, area)| {
                (
                    k.clone(),
                    ScopedAreaSnapshot {
                        id: area.id.clone(),
                        rect: area.rect,
                        margin: area.margin,
                        align_x: area.align_x,
                        align_y: area.align_y,
                        fit: area.fit,
                        vector_objects: area.vector_objects.clone(),
                        placement: area.placement.clone(),
                        size_override: area.overrides.get(key).copied(),
                        needs_review: area.needs_review,
                    },
                )
            })
            .collect(),
    }
}

fn elements_for_size(elements: &ElementSet, key: &SizeKey) -> BTreeMap<String, ScopedElementRule> {
    elements
        .rules()
        .map(|(id, rule)| {
            let scoped = match rule {
                ElementRule::BaseArt => ScopedElementRule::BaseArt,
                ElementRule::Protected { size, placement } => ScopedElementRule::Protected {
                    size: *size,
                    placement: placement.clone(),
                },
                ElementRule::Adaptive { sizing, placement } => ScopedElementRule::Adaptive {
                    sizing: match sizing {
                        AdaptiveSizing::Proportional {
                            reference_id,
                            by_height,
                            ratio,
                            min_mm,
                            max_mm,
                        } => ScopedAdaptiveSizing::Proportional {
                            reference_id: reference_id.clone(),
                            by_height: *by_height,
                            ratio: *ratio,
                            min_mm: *min_mm,
                            max_mm: *max_mm,
                        },
                        AdaptiveSizing::SizeTable(table) => {
                            ScopedAdaptiveSizing::SizeTableEntry(table.get(key).copied())
                        }
                    },
                    placement: placement.clone(),
                },
                ElementRule::Variable(var) => ScopedElementRule::Variable(var.clone()),
            };
            (id.to_owned(), scoped)
        })
        .collect()
}

fn capture_snapshot(
    catalog: &Catalog,
    record: &ProductionRecord,
    garment: &crate::catalog::GarmentId,
    artwork: &crate::art::Artwork,
    plan: &crate::art::PiecePlan<'_>,
) -> Result<PieceStateSnapshot, ArtError> {
    let (catalog_print_label, catalog_measurements) =
        catalog_measurements_for_size(catalog, garment, &plan.key).ok_or(ArtError::UnknownSize)?;
    Ok(PieceStateSnapshot {
        record: record.clone(),
        size_key: plan.key.clone(),
        catalog_print_label,
        catalog_measurements,
        artwork_revision: artwork.revision().cloned(),
        piece_name: plan.piece.name().to_owned(),
        origin: plan.piece.origin,
        operation: plan.piece.operation,
        target: plan.target,
        graded: plan.graded.clone(),
        coverage: plan.coverage,
        layout: plan.piece.layouts.get(&plan.key).copied(),
        areas: areas_for_size(&plan.piece.areas, &plan.key),
        elements: elements_for_size(&plan.piece.elements, &plan.key),
        master: plan.piece.bindings.master().cloned(),
        master_status: plan.piece.bindings.master_status().clone(),
        size_bindings: bindings_for_size(&plan.piece.bindings, &plan.key),
    })
}

fn push_unique(out: &mut Vec<InvalidationReason>, reason: InvalidationReason) {
    if !out.contains(&reason) {
        out.push(reason);
    }
}

fn diff_reasons(
    project: &Project,
    catalog: &Catalog,
    key: &PieceApprovalKey,
    snap: &PieceStateSnapshot,
) -> Vec<InvalidationReason> {
    let mut reasons = Vec::new();
    if project.id() != &key.project_id {
        reasons.push(InvalidationReason::ProjectMismatch);
        return reasons;
    }
    let Some(record) = project.record(&key.record_id) else {
        reasons.push(InvalidationReason::RecordRemoved);
        return reasons;
    };
    if record != &snap.record {
        push_unique(&mut reasons, InvalidationReason::RecordChanged);
    }
    if !project.compute_record_issues(catalog, record).is_empty() {
        push_unique(&mut reasons, InvalidationReason::RecordBlocked);
    }
    let Some(garment) = &record.garment_id else {
        push_unique(&mut reasons, InvalidationReason::RecordBlocked);
        return reasons;
    };
    let Some(artwork) = project.artwork(garment) else {
        push_unique(&mut reasons, InvalidationReason::PieceRemoved);
        return reasons;
    };
    let Some(piece) = artwork.piece(key.piece_id) else {
        push_unique(&mut reasons, InvalidationReason::PieceRemoved);
        return reasons;
    };

    let current_size_key = record
        .group_id
        .as_ref()
        .zip(record.size_id.as_ref())
        .map(|(g, s)| SizeKey {
            group: g.clone(),
            size: s.clone(),
        });
    let inspect_key = current_size_key.as_ref().unwrap_or(&snap.size_key);

    match catalog_measurements_for_size(catalog, garment, inspect_key) {
        Some((label, measurements))
            if label == snap.catalog_print_label && measurements == snap.catalog_measurements => {}
        _ => push_unique(&mut reasons, InvalidationReason::CatalogSizeChanged),
    }

    if artwork.revision() != snap.artwork_revision.as_ref() {
        push_unique(&mut reasons, InvalidationReason::ModelRevisionChanged);
    }
    if piece.name() != snap.piece_name
        || piece.origin != snap.origin
        || piece.operation != snap.operation
    {
        push_unique(&mut reasons, InvalidationReason::PieceConfigurationChanged);
    }
    if piece.layouts.get(inspect_key).copied() != snap.layout {
        push_unique(&mut reasons, InvalidationReason::LayoutChanged);
    }
    if areas_for_size(&piece.areas, inspect_key) != snap.areas {
        push_unique(&mut reasons, InvalidationReason::AreasChanged);
    }
    if elements_for_size(&piece.elements, inspect_key) != snap.elements {
        push_unique(&mut reasons, InvalidationReason::ElementRulesChanged);
    }
    let master_fp_changed = piece.bindings.master().map(|m| m.fingerprint.as_str())
        != snap.master.as_ref().map(|m| m.fingerprint.as_str());
    if master_fp_changed || piece.bindings.master_status() != &snap.master_status {
        push_unique(&mut reasons, InvalidationReason::MasterSourceChanged);
    }
    if bindings_for_size(&piece.bindings, inspect_key) != snap.size_bindings {
        push_unique(&mut reasons, InvalidationReason::BindingChanged);
    }

    match project.prepare_piece(catalog, &key.record_id, key.piece_id) {
        Ok(plan) => {
            if plan.target != snap.target
                || plan.graded != snap.graded
                || plan.coverage != snap.coverage
            {
                push_unique(&mut reasons, InvalidationReason::PieceConfigurationChanged);
            }
        }
        Err(err) => {
            push_unique(&mut reasons, InvalidationReason::PreflightBlocked(err));
        }
    }
    reasons
}

fn is_strict_id(raw: &str) -> bool {
    !raw.trim().is_empty() && raw.trim() == raw && !raw.chars().any(char::is_control)
}

fn restore_approved_entry(
    raw: ApprovedEntrySnapshot,
) -> Result<(PieceApprovalKey, ApprovedEntry), ApprovalError> {
    let ev = raw.evidence;
    if !is_strict_id(ev.project_id.as_str())
        || !is_strict_id(ev.record_id.as_str())
        || PieceId::from_raw(ev.piece_id.raw()).is_none()
    {
        return Err(ApprovalError::InvalidSnapshot);
    }
    let expected_key = PieceApprovalKey {
        project_id: ev.project_id.clone(),
        record_id: ev.record_id.clone(),
        piece_id: ev.piece_id,
    };
    if ev.rendered_state.key != expected_key {
        return Err(ApprovalError::InvalidSnapshot);
    }
    if !ev.dpi.is_finite()
        || ev.dpi <= 0.0
        || ev.master_sha256.trim().is_empty()
        || ev.composition_sha256.trim().is_empty()
        || ev.preview_sha256.trim().is_empty()
    {
        return Err(ApprovalError::InvalidSnapshot);
    }
    if let Some(AdaptationMode::Full { origin }) = ev.adaptation
        && !origin.is_valid()
    {
        return Err(ApprovalError::InvalidSnapshot);
    }

    let rs = ev.rendered_state;
    if rs.record.id != expected_key.record_id
        || !is_strict_id(rs.size_key.group.as_str())
        || !is_strict_id(rs.size_key.size.as_str())
        || rs.catalog_print_label.trim().is_empty()
        || rs.catalog_print_label.trim() != rs.catalog_print_label
        || rs.piece_name.trim().is_empty()
        || rs.piece_name.trim() != rs.piece_name
        || !rs.target.is_valid()
    {
        return Err(ApprovalError::InvalidSnapshot);
    }

    // Validate the snapshotted production record matches a ready, approvable record for size_key.
    if rs
        .record
        .garment_id
        .as_ref()
        .is_none_or(|g| !is_strict_id(g.as_str()))
        || rs.record.group_id.as_ref() != Some(&rs.size_key.group)
        || rs.record.size_id.as_ref() != Some(&rs.size_key.size)
        || rs.record.quantity.is_none()
        || rs.record.source_quantity.is_some()
        || rs
            .record
            .variation_id
            .as_ref()
            .is_some_and(|v| !is_strict_id(v.as_str()))
        || rs
            .record
            .name
            .as_deref()
            .is_some_and(|n| n.trim().is_empty() || n.trim() != n)
        || rs
            .record
            .number
            .as_deref()
            .is_some_and(|n| n.trim().is_empty() || n.trim() != n)
    {
        return Err(ApprovalError::InvalidSnapshot);
    }

    if let Some(rev) = &rs.artwork_revision
        && (rev.name.trim().is_empty()
            || rev.name.trim() != rev.name
            || normalize_key(&rev.name).is_empty()
            || rev.version == 0)
    {
        return Err(ApprovalError::InvalidSnapshot);
    }

    // Validate catalog measurements snapshot.
    let mut seen_dims = HashSet::with_capacity(rs.catalog_measurements.len());
    for (dim_id, meas) in &rs.catalog_measurements {
        if !is_strict_id(dim_id.as_str()) || !seen_dims.insert(dim_id.as_str()) {
            return Err(ApprovalError::InvalidSnapshot);
        }
        let ok = match *meas {
            ResolvedMeasurement::Unset => true,
            ResolvedMeasurement::Physical { mm } => mm.is_finite() && mm > 0.0,
            ResolvedMeasurement::Calculated {
                mm,
                percent,
                reference_mm,
            } => {
                mm.is_finite()
                    && mm > 0.0
                    && percent.is_finite()
                    && percent > 0.0
                    && reference_mm.is_finite()
                    && reference_mm > 0.0
            }
            ResolvedMeasurement::AwaitingReference { percent } => {
                percent.is_finite() && percent > 0.0
            }
        };
        if !ok {
            return Err(ApprovalError::InvalidSnapshot);
        }
    }

    // Validate origin <-> graded parity and graded pattern geometry.
    match (rs.origin, &rs.graded) {
        (Origin::BaseGrading, Some(graded)) => {
            let scaled_w = graded.source.dimensions.width * graded.scale;
            let scaled_h = graded.source.dimensions.height * graded.scale;
            let dim_tol = 1e-6_f64.max(rs.target.width.max(rs.target.height) * 1e-9);
            if graded.source.page_id.trim().is_empty()
                || graded.source.layer_id.trim().is_empty()
                || graded.source.object_id.trim().is_empty()
                || !graded.source.dimensions.is_valid()
                || !graded.scale.is_finite()
                || graded.scale <= 0.0
                || graded.label.trim().is_empty()
                || graded.label.trim() != graded.label
                || !graded.mark_position.is_valid()
                || !graded.mark_height_mm.is_finite()
                || graded.mark_height_mm <= 0.0
                || graded.mark_position.x < 0.0
                || graded.mark_position.y < 0.0
                || graded.mark_position.x >= rs.target.width
                || graded.mark_position.y + graded.mark_height_mm > rs.target.height
                || (scaled_w - rs.target.width).abs() > dim_tol
                || (scaled_h - rs.target.height).abs() > dim_tol
            {
                return Err(ApprovalError::InvalidSnapshot);
            }
        }
        (Origin::ReadyMold | Origin::Rectangle, None) => {}
        _ => return Err(ApprovalError::InvalidSnapshot),
    }

    // Validate operation <-> coverage <-> adaptation <-> layout consistency.
    if let Some(layout) = rs.layout
        && (!layout.bleed.is_valid() || !layout.offset.is_valid())
    {
        return Err(ApprovalError::InvalidSnapshot);
    }
    let coverage = match rs.coverage {
        Some(cov_snap) => {
            Some(Coverage::restore(cov_snap).map_err(|_| ApprovalError::InvalidSnapshot)?)
        }
        None => None,
    };
    let expects_adaptation = matches!(rs.operation, Operation::Adapt | Operation::Both);
    if coverage.is_some() != expects_adaptation || ev.adaptation.is_some() != expects_adaptation {
        return Err(ApprovalError::InvalidSnapshot);
    }
    if let Some(cov) = coverage {
        let Some(layout) = rs.layout else {
            return Err(ApprovalError::InvalidSnapshot);
        };
        if cov.target() != rs.target || cov.bleed() != layout.bleed {
            return Err(ApprovalError::InvalidSnapshot);
        }
    }

    // Validate scoped areas through AreaSet::restore and forbid unreviewed areas.
    {
        let mut area_map = BTreeMap::new();
        for (area_key, area) in &rs.areas.areas {
            if area.needs_review {
                return Err(ApprovalError::InvalidSnapshot);
            }
            let mut overrides = HashMap::new();
            if let Some(ov) = area.size_override {
                overrides.insert(rs.size_key.clone(), ov);
            }
            area_map.insert(
                area_key.clone(),
                SmartArea {
                    id: area.id.clone(),
                    rect: area.rect,
                    margin: area.margin,
                    align_x: area.align_x,
                    align_y: area.align_y,
                    fit: area.fit,
                    vector_objects: area.vector_objects.clone(),
                    placement: area.placement.clone(),
                    overrides,
                    needs_review: area.needs_review,
                },
            );
        }
        AreaSet::restore(rs.areas.anchors.clone(), area_map)
            .map_err(|_| ApprovalError::InvalidSnapshot)?;
    }

    // Validate scoped element rules through ElementSet::restore so all invariants stay unified.
    {
        let mut rules = BTreeMap::new();
        for (id, scoped) in &rs.elements {
            let rule = match scoped {
                ScopedElementRule::BaseArt => ElementRule::BaseArt,
                ScopedElementRule::Protected { size, placement } => ElementRule::Protected {
                    size: *size,
                    placement: placement.clone(),
                },
                ScopedElementRule::Adaptive { sizing, placement } => ElementRule::Adaptive {
                    sizing: match sizing {
                        ScopedAdaptiveSizing::Proportional {
                            reference_id,
                            by_height,
                            ratio,
                            min_mm,
                            max_mm,
                        } => AdaptiveSizing::Proportional {
                            reference_id: reference_id.clone(),
                            by_height: *by_height,
                            ratio: *ratio,
                            min_mm: *min_mm,
                            max_mm: *max_mm,
                        },
                        ScopedAdaptiveSizing::SizeTableEntry(entry) => {
                            let mut map = HashMap::new();
                            if let Some(sz) = *entry {
                                map.insert(rs.size_key.clone(), sz);
                            }
                            AdaptiveSizing::SizeTable(map)
                        }
                    },
                    placement: placement.clone(),
                },
                ScopedElementRule::Variable(var) => ElementRule::Variable(var.clone()),
            };
            rules.insert(id.clone(), rule);
        }
        ElementSet::restore(ElementSetSnapshot { rules })
            .map_err(|_| ApprovalError::InvalidSnapshot)?;
    }

    // Validate master & bindings at approval time: an approved preview MUST have a Valid master
    // whose fingerprint equals `evidence.master_sha256`, sorted unique bindings with no duplicate
    // singleton roles or duplicate element locations, and a valid Mold binding for ClipToMold.
    let Some(ref master) = rs.master else {
        return Err(ApprovalError::InvalidSnapshot);
    };
    if master.reference.trim().is_empty()
        || master.fingerprint.trim().is_empty()
        || master.fingerprint != ev.master_sha256
        || rs.master_status != MasterStatus::Valid
    {
        return Err(ApprovalError::InvalidSnapshot);
    }

    let mut prev_binding_id: Option<u64> = None;
    let mut mold_binding: Option<&Binding> = None;
    let mut has_background = false;
    let mut element_locs: HashSet<(&str, &str, &str)> = HashSet::new();
    for b in &rs.size_bindings {
        if b.id.0 == 0
            || prev_binding_id.is_some_and(|prev| b.id.0 <= prev)
            || b.size != rs.size_key
            || b.object.page_id.trim().is_empty()
            || b.object.layer_id.trim().is_empty()
            || b.object.object_id.trim().is_empty()
            || !b.object.dimensions.is_valid()
            || b.status != BindingStatus::Valid
        {
            return Err(ApprovalError::InvalidSnapshot);
        }
        prev_binding_id = Some(b.id.0);
        match b.role {
            BindingRole::Mold => {
                if mold_binding.is_some() {
                    return Err(ApprovalError::InvalidSnapshot);
                }
                mold_binding = Some(b);
            }
            BindingRole::Background => {
                if has_background {
                    return Err(ApprovalError::InvalidSnapshot);
                }
                has_background = true;
            }
            BindingRole::Element => {
                let loc = (
                    b.object.page_id.as_str(),
                    b.object.layer_id.as_str(),
                    b.object.object_id.as_str(),
                );
                if !element_locs.insert(loc) {
                    return Err(ApprovalError::InvalidSnapshot);
                }
            }
        }
    }
    if ev.adaptation == Some(AdaptationMode::ClipToMold)
        && rs.graded.is_none()
        && mold_binding.is_none_or(|m| m.object.dimensions != rs.target)
    {
        return Err(ApprovalError::InvalidSnapshot);
    }

    // Validate text decisions with the exact same 1-to-1 contract enforced at approval time.
    let variables_record = match rs.operation {
        Operation::Personalize | Operation::Both => Some(&rs.record),
        Operation::Adapt => None,
    };
    let mut expected_vars = HashMap::new();
    for (uid, rule) in &rs.elements {
        if let ScopedElementRule::Variable(var) = rule {
            expected_vars.insert(uid.as_str(), var);
        }
    }
    validate_text_decisions_core(
        variables_record,
        &expected_vars,
        &expected_key.record_id,
        expected_key.piece_id,
        &ev.text_decisions,
    )
    .map_err(|_| ApprovalError::InvalidSnapshot)?;

    // Validate optional preview fidelity report.
    if let Some(ref fidelity) = raw.fidelity {
        validate_preview_fidelity_snapshot(fidelity)?;
    }

    let snapshot = PieceStateSnapshot {
        record: rs.record,
        size_key: rs.size_key,
        catalog_print_label: rs.catalog_print_label,
        catalog_measurements: rs.catalog_measurements,
        artwork_revision: rs.artwork_revision,
        piece_name: rs.piece_name,
        origin: rs.origin,
        operation: rs.operation,
        target: rs.target,
        graded: rs.graded,
        coverage,
        layout: rs.layout,
        areas: rs.areas,
        elements: rs.elements,
        master: rs.master,
        master_status: rs.master_status,
        size_bindings: rs.size_bindings,
    };
    let rendered_state = RenderedPieceState {
        key: expected_key.clone(),
        snapshot: snapshot.clone(),
    };
    let evidence = PreviewEvidence {
        project_id: ev.project_id,
        record_id: ev.record_id,
        piece_id: ev.piece_id,
        rendered_state,
        adaptation: ev.adaptation,
        master_sha256: ev.master_sha256,
        composition_sha256: ev.composition_sha256,
        preview_sha256: ev.preview_sha256,
        dpi: ev.dpi,
        text_decisions: ev.text_decisions,
    };
    Ok((
        expected_key,
        ApprovedEntry {
            evidence,
            snapshot,
            fidelity: raw.fidelity,
        },
    ))
}

fn validate_preview_fidelity_snapshot(fidelity: &FidelityReport) -> Result<(), ApprovalError> {
    if fidelity.context != FidelityContext::Preview
        || fidelity.is_blocked()
        || fidelity.status != FidelityStatus::Preserved
        || !fidelity.icc_preserved
        || !fidelity.applied_conversions.is_empty()
    {
        return Err(ApprovalError::InvalidSnapshot);
    }
    for finding in &fidelity.findings {
        if finding.detail.trim().is_empty()
            || finding
                .object_id
                .as_deref()
                .is_some_and(|o| o.trim().is_empty() || o.trim() != o)
        {
            return Err(ApprovalError::InvalidSnapshot);
        }
        // Only informational preview notices are valid on a non-blocked Preserved preview report.
        if finding.severity != FidelitySeverity::Info
            || !matches!(
                finding.code,
                FidelityFindingCode::PreviewScreenRgbApproximation
                    | FidelityFindingCode::ActiveTransparencyOrEffectNotice
            )
        {
            return Err(ApprovalError::InvalidSnapshot);
        }
    }
    match &fidelity.equivalence {
        CrossEditorEquivalence::CapabilityUnavailable {
            editor,
            operation,
            reason,
        } => {
            if editor.trim().is_empty() || operation.trim().is_empty() || reason.trim().is_empty() {
                return Err(ApprovalError::InvalidSnapshot);
            }
        }
        CrossEditorEquivalence::Unverified(
            EquivalenceUnverifiedReason::TolerancesNotApproved {
                measured: Some(metrics),
            },
        ) => {
            if !metrics.is_valid() {
                return Err(ApprovalError::InvalidSnapshot);
            }
        }
        CrossEditorEquivalence::Unverified(_) => {}
        CrossEditorEquivalence::Equivalent {
            reference_editor,
            candidate_editor,
            tolerance_ref,
            metrics,
        } => {
            if reference_editor.trim().is_empty()
                || candidate_editor.trim().is_empty()
                || tolerance_ref.trim().is_empty()
                || reference_editor.eq_ignore_ascii_case(candidate_editor)
                || !metrics.is_valid()
            {
                return Err(ApprovalError::InvalidSnapshot);
            }
        }
        CrossEditorEquivalence::Divergent {
            reference_editor,
            candidate_editor,
            tolerance_ref,
            violations,
        } => {
            if reference_editor.trim().is_empty()
                || candidate_editor.trim().is_empty()
                || tolerance_ref.trim().is_empty()
                || reference_editor.eq_ignore_ascii_case(candidate_editor)
                || violations.is_empty()
            {
                return Err(ApprovalError::InvalidSnapshot);
            }
            for v in violations {
                match v {
                    EquivalenceViolation::FidelityBlocked { editor }
                        if editor.trim().is_empty() =>
                    {
                        return Err(ApprovalError::InvalidSnapshot);
                    }
                    EquivalenceViolation::MaxDeltaE00Exceeded { observed, allowed }
                    | EquivalenceViolation::MeanDeltaE00Exceeded { observed, allowed }
                        if !observed.is_finite()
                            || !allowed.is_finite()
                            || *observed < 0.0
                            || *allowed < 0.0
                            || *observed <= *allowed =>
                    {
                        return Err(ApprovalError::InvalidSnapshot);
                    }
                    EquivalenceViolation::MaxRgbChannelDiffExceeded { observed, allowed }
                    | EquivalenceViolation::MaxAlphaDiffExceeded { observed, allowed }
                        if *observed <= *allowed =>
                    {
                        return Err(ApprovalError::InvalidSnapshot);
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(())
}
