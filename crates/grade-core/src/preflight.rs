//! Local list and piece checks (VAL-02). No editor or output checks, no production approval.
use crate::{
    art::{ArtError, PieceId, PiecePlan},
    catalog::Catalog,
    elements::{ElementError, ResolvedText, SceneObject, TextFitStatus},
    project::{PendingRecordIssue, Project, ProjectId, ProjectStage},
    records::RecordId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountError {
    Incomplete,
    Overflow,
}

/// Each variant identifies the source to correct before repeating the check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Blocker {
    EmptyList,
    Record(RecordId, PendingRecordIssue),
    MissingPieces(RecordId),
    Piece(RecordId, PieceId, ArtError),
    CountOverflow,
}

impl Blocker {
    pub fn destination(&self) -> ProjectStage {
        match self {
            Self::EmptyList | Self::CountOverflow => ProjectStage::List,
            Self::Record(_, issue) => issue.destination,
            Self::MissingPieces(_) => ProjectStage::PiecesAndSizes,
            Self::Piece(_, _, error) => match error {
                ArtError::MissingMold
                | ArtError::UnresolvedSource
                | ArtError::MissingBackground
                | ArtError::UnknownRevision => ProjectStage::ModelsAndBindings,
                ArtError::Geometry(_)
                | ArtError::MissingLayout
                | ArtError::ClipUnsupported
                | ArtError::NoAdaptation => ProjectStage::CoverageAndCrop,
                ArtError::Area(_) | ArtError::AreaNeedsReview => ProjectStage::SmartAreas,
                ArtError::Element(_) => ProjectStage::Personalization,
                _ => ProjectStage::PiecesAndSizes,
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalPreflight {
    pub project_id: ProjectId,
    pub records: usize,
    pub units: Result<u64, CountError>,
    /// Required physical pieces, including those still missing a valid mold.
    pub physical_pieces: Result<u64, CountError>,
    pub blockers: Vec<Blocker>,
}

// Keep summing known contributions even after missing input, so overflow is order independent.
#[derive(Default)]
struct Count {
    known: u64,
    error: Option<CountError>,
}

impl Count {
    fn add(&mut self, quantity: Option<u64>, multiplier: Option<u64>) {
        let Some((units, factor)) = quantity.zip(multiplier) else {
            self.error.get_or_insert(CountError::Incomplete);
            return;
        };
        match units
            .checked_mul(factor)
            .and_then(|n| self.known.checked_add(n))
        {
            Some(total) => self.known = total,
            None => self.error = Some(CountError::Overflow),
        }
    }

    fn result(self) -> Result<u64, CountError> {
        self.error.map_or(Ok(self.known), Err)
    }
}

impl Project {
    /// Recompute from current project and catalog data. Never expand individual units.
    pub fn local_preflight(&self, catalog: &Catalog) -> LocalPreflight {
        let mut blockers = Vec::new();
        if self.records().is_empty() {
            blockers.push(Blocker::EmptyList);
        }
        let mut units = Count::default();
        let mut physical_pieces = Count::default();
        for row in self.records() {
            let quantity = row.quantity.map(|q| q.get());
            units.add(quantity, Some(1));
            let issues = self.compute_record_issues(catalog, row);
            let art = row
                .garment_id
                .as_ref()
                .and_then(|id| self.artwork(id))
                .filter(|art| !art.pieces().is_empty());
            physical_pieces.add(quantity, art.map(|a| a.pieces().len() as u64));
            let ready = issues.is_empty();
            blockers.extend(issues.into_iter().map(|issue| {
                Blocker::Record(row.id.clone(), PendingRecordIssue::new(catalog, row, issue))
            }));
            let Some(art) = art else {
                if row
                    .garment_id
                    .as_ref()
                    .is_some_and(|id| self.garments().contains(id))
                {
                    blockers.push(Blocker::MissingPieces(row.id.clone()));
                }
                continue;
            };
            if !ready {
                continue;
            }
            for piece in art.pieces() {
                if let Err(error) = art.prepare_ready_piece(catalog, row, piece) {
                    blockers.push(Blocker::Piece(row.id.clone(), piece.id(), error));
                }
            }
        }
        let units = units.result();
        let physical_pieces = physical_pieces.result();
        if [units, physical_pieces].contains(&Err(CountError::Overflow)) {
            blockers.push(Blocker::CountOverflow);
        }
        LocalPreflight {
            project_id: self.id().clone(),
            records: self.record_count(),
            units,
            physical_pieces,
            blockers,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextReviewState {
    NoReviewNeeded,
    Warning,
    PreviewRequired,
    Blocked,
    CorrectionRequested,
    Accepted,
}

/// A single measured object. Decisions are confined to this local result, never to the project.
#[derive(Debug)]
pub struct TextReview<'a> {
    piece: &'a crate::art::Piece,
    text: ResolvedText,
    correction_requested: bool,
}

impl TextReview<'_> {
    pub fn piece_id(&self) -> PieceId {
        self.piece.id()
    }

    pub fn text(&self) -> &ResolvedText {
        &self.text
    }

    pub fn state(&self) -> TextReviewState {
        if self.text.is_blocked() {
            return TextReviewState::Blocked;
        }
        if self.correction_requested {
            return TextReviewState::CorrectionRequested;
        }
        if self.text.preview_approved {
            return TextReviewState::Accepted;
        }
        match self.text.status {
            TextFitStatus::AdjustedNeedsPreview => TextReviewState::PreviewRequired,
            TextFitStatus::OverflowWarning => TextReviewState::Warning,
            _ => TextReviewState::NoReviewNeeded,
        }
    }

    /// Content for the variable object in a working copy (D05).
    /// An empty string explicitly clears its placeholder. This grants no production rights.
    pub fn reviewed_content(&self) -> Result<&str, TextReviewState> {
        match self.state() {
            TextReviewState::NoReviewNeeded if self.text.status == TextFitStatus::EmptyField => {
                Ok("")
            }
            TextReviewState::NoReviewNeeded | TextReviewState::Accepted => {
                self.text.text.as_deref().ok_or(TextReviewState::Blocked)
            }
            pending => Err(pending),
        }
    }

    /// Record the user's explicit decision after inspecting the preview (ELE-04).
    pub fn accept_preview(&mut self) -> Result<(), ElementError> {
        if self.state() != TextReviewState::NoReviewNeeded {
            self.text.approve_preview()?;
            self.correction_requested = false;
        }
        Ok(())
    }

    pub fn request_correction(&mut self) {
        if matches!(
            self.state(),
            TextReviewState::Warning | TextReviewState::PreviewRequired | TextReviewState::Accepted
        ) {
            self.text.preview_approved = false;
            self.correction_requested = true;
        }
    }
}

impl<'a> PiecePlan<'a> {
    /// Each measurement starts a fresh review. Adaptation-only pieces have no variables.
    pub fn review_text<F: Fn(&str, &str, f64, f64) -> Option<f64>>(
        &self,
        objects: &[SceneObject],
        measure_width_mm: F,
    ) -> Result<Option<Vec<TextReview<'a>>>, ElementError> {
        self.review_text_by_object(objects, |_, font, text, h, t| {
            measure_width_mm(font, text, h, t)
        })
    }

    /// Reviews variable text objects using per-object measurements keyed by `object_id`.
    pub fn review_text_by_object<F: Fn(&str, &str, &str, f64, f64) -> Option<f64>>(
        &self,
        objects: &[SceneObject],
        measure_width_mm: F,
    ) -> Result<Option<Vec<TextReview<'a>>>, ElementError> {
        let Some(record) = self.variables else {
            return Ok(None);
        };
        let measured = self.piece.elements.resolve_personalization_by_object(
            objects,
            record,
            measure_width_mm,
        )?;
        Ok(Some(
            measured
                .into_iter()
                .map(|text| TextReview {
                    piece: self.piece,
                    text,
                    correction_requested: false,
                })
                .collect(),
        ))
    }
}
