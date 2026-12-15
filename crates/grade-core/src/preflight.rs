//! Local list and piece checks (VAL-02). No editor or output checks, no production approval.
use crate::{
    art::{ArtError, PieceId},
    catalog::Catalog,
    project::{PendingRecordIssue, Project, ProjectId, ProjectStage},
    records::RecordId,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CountError {
    Incomplete,
    Overflow,
}

/// Each variant identifies the source to correct before repeating the check.
#[derive(Debug, PartialEq, Eq)]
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
                _ => ProjectStage::PiecesAndSizes,
            },
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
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
