//! Piece configuration and immutable, session-local model revisions (MOD-01–02, GEO-01–04).
use crate::areas::{Anchor, AreaSet, SmartArea};
use crate::bindings::{
    BindingError, BindingRole, Bindings, BindingsSnapshot, EditorObject, EditorSession,
    MasterRelinkOutcome, MasterSource,
};
use crate::catalog::{Catalog, GarmentId};
use crate::elements::{ElementSet, ElementSetSnapshot};
use crate::geometry::{Align, Coverage, GeometryError, Insets, Placement, Point, Size};
use crate::grading::{Pattern, PatternSnapshot};
use crate::project::{Project, ProjectId};
use crate::sizing::{DemandEntry, DemandStatus, SizeGroupId, SizeId, normalize_key};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_PIECE: AtomicUsize = AtomicUsize::new(1);

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub struct SizeKey {
    pub group: SizeGroupId,
    pub size: SizeId,
}
impl SizeKey {
    pub fn from_demand(entry: &DemandEntry) -> Option<Self> {
        let DemandStatus::Resolved { size_id } = &entry.status else {
            return None;
        };
        Some(Self {
            group: entry.group_id.clone()?,
            size: size_id.clone(),
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    ReadyMold,
    Rectangle,
    BaseGrading,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Personalize,
    Adapt,
    Both,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Layout {
    pub bleed: Insets,
    pub horizontal: Align,
    pub vertical: Align,
    pub offset: Point,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtError {
    EmptyName,
    DuplicatePiece,
    GarmentNotSelected,
    UnknownRevision,
    MissingRectangle,
    MissingMold,
    GradingUnavailable,
    InvalidGrade,
    UnknownSize,
    ExistingPattern,
    Geometry(GeometryError),
    MissingBackground,
    ClipUnsupported,
    NoAdaptation,
    EmptyModel,
    MissingLayout,
    UnknownPiece,
    PendingRecord,
    UnknownRecord,
    UnresolvedSource,
    Area(crate::areas::AreaError),
    AreaNeedsReview,
    Element(crate::elements::ElementError),
    RevisionInUse,
    InvalidSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PieceId(usize);

impl PieceId {
    pub fn raw(self) -> usize {
        self.0
    }

    /// Reconstructs a [`PieceId`] from a persisted valid raw identifier (`1..usize::MAX`) (D01).
    pub fn from_raw(raw: usize) -> Option<Self> {
        (raw > 0 && raw < usize::MAX).then_some(Self(raw))
    }
}

pub(crate) fn advance_piece_id_floor(max_piece_id: usize) {
    if max_piece_id > 0 && max_piece_id < usize::MAX {
        NEXT_PIECE.fetch_max(max_piece_id + 1, Ordering::Relaxed);
    }
}

/// Pure serializable snapshot of one configured [`Piece`] (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct PieceSnapshot {
    pub id: PieceId,
    pub name: String,
    pub origin: Origin,
    pub operation: Operation,
    pub bindings: BindingsSnapshot,
    pub anchors: BTreeMap<String, Anchor>,
    pub areas: BTreeMap<String, SmartArea>,
    pub elements: ElementSetSnapshot,
    pub patterns: Vec<(SizeKey, PatternSnapshot)>,
    pub rectangles: Vec<(SizeKey, Size)>,
    pub layouts: Vec<(SizeKey, Layout)>,
}

/// Pure serializable snapshot of an [`Artwork`] configuration (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct ArtworkSnapshot {
    pub revision: Option<Revision>,
    pub pieces: Vec<PieceSnapshot>,
}

/// Pure serializable snapshot of the reusable model [`Library`] (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct LibrarySnapshot {
    pub revisions: Vec<(Revision, ArtworkSnapshot)>,
    pub next_version_by_model: BTreeMap<String, usize>,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    id: PieceId,
    pub bindings: Bindings,
    pub areas: AreaSet,
    pub elements: ElementSet,
    name: String,
    pub origin: Origin,
    pub operation: Operation,
    pub(crate) patterns: HashMap<SizeKey, crate::grading::Pattern>,
    rectangles: HashMap<SizeKey, Size>,
    pub layouts: HashMap<SizeKey, Layout>,
}
impl Piece {
    pub fn id(&self) -> PieceId {
        self.id
    }
    fn background_size(&self, key: &SizeKey) -> Result<Size, ArtError> {
        self.bindings
            .valid_binding(key, BindingRole::Background)
            .map(|b| b.object.dimensions)
            .map_err(|_| ArtError::MissingBackground)
    }
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Captures a complete snapshot of this piece configuration (D01).
    pub fn snapshot(&self) -> PieceSnapshot {
        let (anchors, areas) = self.areas.snapshot();
        let mut patterns: Vec<_> = self
            .patterns
            .iter()
            .map(|(k, p)| (k.clone(), p.snapshot()))
            .collect();
        patterns.sort_by(|(a, _), (b, _)| {
            a.group
                .as_str()
                .cmp(b.group.as_str())
                .then_with(|| a.size.as_str().cmp(b.size.as_str()))
        });
        let mut rectangles: Vec<_> = self
            .rectangles
            .iter()
            .map(|(k, s)| (k.clone(), *s))
            .collect();
        rectangles.sort_by(|(a, _), (b, _)| {
            a.group
                .as_str()
                .cmp(b.group.as_str())
                .then_with(|| a.size.as_str().cmp(b.size.as_str()))
        });
        let mut layouts: Vec<_> = self.layouts.iter().map(|(k, l)| (k.clone(), *l)).collect();
        layouts.sort_by(|(a, _), (b, _)| {
            a.group
                .as_str()
                .cmp(b.group.as_str())
                .then_with(|| a.size.as_str().cmp(b.size.as_str()))
        });
        PieceSnapshot {
            id: self.id,
            name: self.name.clone(),
            origin: self.origin,
            operation: self.operation,
            bindings: self.bindings.snapshot(),
            anchors,
            areas,
            elements: self.elements.snapshot(),
            patterns,
            rectangles,
            layouts,
        }
    }

    /// Reconstructs a [`Piece`] from a persisted snapshot verifying every invariant (D01).
    pub fn restore(snapshot: PieceSnapshot) -> Result<Self, ArtError> {
        let piece = Self::restore_without_advancing(snapshot)?;
        NEXT_PIECE.fetch_max(piece.id.0 + 1, Ordering::Relaxed);
        Ok(piece)
    }

    /// Relinks a moved or missing master source strictly by content fingerprint (`MOD-04`, `D01`).
    ///
    /// When the candidate's real SHA-256 matches the currently linked master, updates both the
    /// binding master path and any graded pattern master references bound to that fingerprint.
    /// When the SHA-256 differs, refuses silent replacement and invalidates bindings/previews.
    pub fn relink_master_candidate(
        &mut self,
        candidate: MasterSource,
    ) -> Result<MasterRelinkOutcome, BindingError> {
        let outcome = self.bindings.relink_master_candidate(candidate)?;
        if let MasterRelinkOutcome::SameContentRelinked {
            ref updated_reference,
            ref fingerprint,
            ..
        } = outcome
        {
            for pattern in self.patterns.values_mut() {
                pattern.update_master_reference(updated_reference, fingerprint);
            }
        }
        Ok(outcome)
    }

    fn restore_without_advancing(snapshot: PieceSnapshot) -> Result<Self, ArtError> {
        if snapshot.id.raw() == 0 || snapshot.id.raw() == usize::MAX {
            return Err(ArtError::InvalidSnapshot);
        }
        let name = snapshot.name.trim();
        if name.is_empty() || name != snapshot.name {
            return Err(ArtError::InvalidSnapshot);
        }
        let bindings =
            Bindings::restore(snapshot.bindings).map_err(|_| ArtError::InvalidSnapshot)?;
        let areas = AreaSet::restore(snapshot.anchors, snapshot.areas).map_err(ArtError::Area)?;
        let elements = ElementSet::restore(snapshot.elements).map_err(ArtError::Element)?;

        let mut patterns = HashMap::with_capacity(snapshot.patterns.len());
        for (key, pat_snap) in snapshot.patterns {
            if !is_strict_size_key(&key) {
                return Err(ArtError::InvalidSnapshot);
            }
            let pat = Pattern::restore(pat_snap)?;
            if patterns.insert(key, pat).is_some() {
                return Err(ArtError::InvalidSnapshot);
            }
        }

        let mut rectangles = HashMap::with_capacity(snapshot.rectangles.len());
        for (key, size) in snapshot.rectangles {
            if !is_strict_size_key(&key) {
                return Err(ArtError::InvalidSnapshot);
            }
            if !size.is_valid() {
                return Err(ArtError::Geometry(GeometryError::InvalidDimensions));
            }
            if rectangles.insert(key, size).is_some() {
                return Err(ArtError::InvalidSnapshot);
            }
        }

        let mut layouts = HashMap::with_capacity(snapshot.layouts.len());
        for (key, layout) in snapshot.layouts {
            if !is_strict_size_key(&key) {
                return Err(ArtError::InvalidSnapshot);
            }
            if !layout.bleed.is_valid() || !layout.offset.is_valid() {
                return Err(ArtError::Geometry(GeometryError::InvalidDimensions));
            }
            if layouts.insert(key, layout).is_some() {
                return Err(ArtError::InvalidSnapshot);
            }
        }

        Ok(Self {
            id: snapshot.id,
            bindings,
            areas,
            elements,
            name: snapshot.name,
            origin: snapshot.origin,
            operation: snapshot.operation,
            patterns,
            rectangles,
            layouts,
        })
    }
    /// Width and height describe the rectangle in its final print orientation.
    pub fn set_rectangle(&mut self, key: SizeKey, size: Size) -> Result<(), ArtError> {
        if !size.is_valid() {
            return Err(ArtError::Geometry(GeometryError::InvalidDimensions));
        }
        self.rectangles.insert(key, size);
        Ok(())
    }
    pub fn target(&self, key: &SizeKey) -> Result<Size, ArtError> {
        match self.origin {
            Origin::BaseGrading => self.graded_size(key),
            Origin::Rectangle => self
                .rectangles
                .get(key)
                .copied()
                .ok_or(ArtError::MissingRectangle),
            Origin::ReadyMold => self
                .bindings
                .valid_binding(key, BindingRole::Mold)
                .map(|b| b.object.dimensions)
                .map_err(|_| ArtError::MissingMold),
        }
    }
    /// Geometry preview, independent of editor availability.
    pub fn coverage(&self, key: &SizeKey, art: Size, layout: Layout) -> Result<Coverage, ArtError> {
        if self.operation == Operation::Personalize {
            return Err(ArtError::NoAdaptation);
        }
        Placement {
            art,
            target: self.target(key)?,
            bleed: layout.bleed,
            horizontal: layout.horizontal,
            vertical: layout.vertical,
            offset: layout.offset,
        }
        .cover()
        .map_err(ArtError::Geometry)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Artwork {
    revision: Option<Revision>,
    pieces: Vec<Piece>,
}
impl Artwork {
    pub fn revision(&self) -> Option<&Revision> {
        self.revision.as_ref()
    }

    /// Captures a complete snapshot of this artwork configuration (D01).
    pub fn snapshot(&self) -> ArtworkSnapshot {
        ArtworkSnapshot {
            revision: self.revision.clone(),
            pieces: self.pieces.iter().map(Piece::snapshot).collect(),
        }
    }

    /// Reconstructs an [`Artwork`] from a persisted snapshot verifying uniqueness invariants (D01).
    pub fn restore(snapshot: ArtworkSnapshot) -> Result<Self, ArtError> {
        let artwork = Self::restore_without_advancing(snapshot)?;
        if let Some(max_id) = artwork.pieces.iter().map(|p| p.id.0).max() {
            NEXT_PIECE.fetch_max(max_id + 1, Ordering::Relaxed);
        }
        Ok(artwork)
    }

    pub(crate) fn restore_without_advancing(snapshot: ArtworkSnapshot) -> Result<Self, ArtError> {
        let revision = match snapshot.revision {
            Some(rev) => {
                let trimmed = rev.name.trim();
                if trimmed.is_empty() || trimmed != rev.name || rev.version == 0 {
                    return Err(ArtError::InvalidSnapshot);
                }
                if normalize_key(trimmed).is_empty() {
                    return Err(ArtError::InvalidSnapshot);
                }
                Some(rev)
            }
            None => None,
        };
        let mut seen_ids = HashSet::new();
        let mut seen_names = HashSet::new();
        let mut pieces = Vec::with_capacity(snapshot.pieces.len());
        for piece_snap in snapshot.pieces {
            let piece = Piece::restore_without_advancing(piece_snap)?;
            if !seen_ids.insert(piece.id) {
                return Err(ArtError::InvalidSnapshot);
            }
            if !seen_names.insert(normalize_key(&piece.name)) {
                return Err(ArtError::DuplicatePiece);
            }
            pieces.push(piece);
        }
        Ok(Self { revision, pieces })
    }
    pub fn piece_id(&self, name: &str) -> Option<PieceId> {
        let key = normalize_key(name.trim());
        self.pieces
            .iter()
            .find(|p| normalize_key(p.name()) == key)
            .map(Piece::id)
    }
    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }
    pub fn piece(&self, id: PieceId) -> Option<&Piece> {
        self.pieces.iter().find(|piece| piece.id == id)
    }
    pub fn piece_mut(&mut self, id: PieceId) -> Option<&mut Piece> {
        self.pieces.iter_mut().find(|piece| piece.id == id)
    }
    pub fn add_piece(
        &mut self,
        name: &str,
        origin: Origin,
        operation: Operation,
    ) -> Result<PieceId, ArtError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ArtError::EmptyName);
        }
        let key = normalize_key(name);
        if self.pieces.iter().any(|p| normalize_key(&p.name) == key) {
            return Err(ArtError::DuplicatePiece);
        }
        let id = loop {
            let raw = NEXT_PIECE.fetch_add(1, Ordering::Relaxed);
            if raw > 0 && raw < usize::MAX && !self.pieces.iter().any(|p| p.id.0 == raw) {
                break PieceId(raw);
            }
        };
        self.pieces.push(Piece {
            id,
            bindings: Bindings::default(),
            areas: AreaSet::default(),
            elements: ElementSet::default(),
            name: name.to_owned(),
            origin,
            operation,
            patterns: HashMap::new(),
            rectangles: HashMap::new(),
            layouts: HashMap::new(),
        });
        Ok(id)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revision {
    pub name: String,
    pub version: usize,
}
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Library {
    revisions: Vec<(Revision, Artwork)>,
    next_version_by_model: BTreeMap<String, usize>,
}
impl Library {
    pub fn save(&mut self, name: &str, art: &Artwork) -> Result<Revision, ArtError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(ArtError::EmptyName);
        }
        if art.pieces.is_empty() {
            return Err(ArtError::EmptyModel);
        }
        let key = normalize_key(name);
        if key.is_empty() {
            return Err(ArtError::EmptyName);
        }
        let previous = self
            .revisions
            .iter()
            .rev()
            .find(|(r, _)| normalize_key(&r.name) == key);
        let canonical_name = previous.map_or_else(|| name.to_owned(), |(r, _)| r.name.clone());
        let max_existing = self
            .revisions
            .iter()
            .filter(|(r, _)| normalize_key(&r.name) == key)
            .map(|(r, _)| r.version)
            .max()
            .unwrap_or(0);
        let floor_next = self.next_version_by_model.get(&key).copied().unwrap_or(1);
        let version = floor_next.max(max_existing.saturating_add(1));
        let next_after = version.checked_add(1).ok_or(ArtError::InvalidSnapshot)?;
        self.next_version_by_model.insert(key, next_after);

        let revision = Revision {
            name: canonical_name,
            version,
        };
        let mut snapshot = art.clone();
        snapshot.revision = Some(revision.clone());
        self.revisions.push((revision.clone(), snapshot));
        Ok(revision)
    }
    pub fn search(&self, query: &str) -> impl Iterator<Item = &Revision> {
        let key = normalize_key(query.trim());
        self.revisions
            .iter()
            .map(|(r, _)| r)
            .filter(move |r| normalize_key(&r.name).contains(&key))
    }
    pub fn get(&self, revision: &Revision) -> Option<&Artwork> {
        self.revisions
            .iter()
            .find(|(r, _)| r == revision)
            .map(|(_, a)| a)
    }

    /// Lists all stored model revisions in insertion order (D01 Option 1 — full retention).
    pub fn revisions(&self) -> impl Iterator<Item = (&Revision, &Artwork)> {
        self.revisions.iter().map(|(r, a)| (r, a))
    }

    /// Manually deletes a model revision ONLY when no saved project depends on it (D01 Option 1).
    ///
    /// Deleted version numbers are never recycled by future saves of the same model family.
    ///
    /// # Errors
    ///
    /// Returns [`ArtError::RevisionInUse`] if `referenced_by_projects` is non-empty, or
    /// [`ArtError::UnknownRevision`] if `revision` does not exist.
    pub fn delete_revision(
        &mut self,
        revision: &Revision,
        referenced_by_projects: &[ProjectId],
    ) -> Result<Artwork, ArtError> {
        let pos = self
            .revisions
            .iter()
            .position(|(r, _)| r == revision)
            .ok_or(ArtError::UnknownRevision)?;
        if !referenced_by_projects.is_empty() {
            return Err(ArtError::RevisionInUse);
        }
        let key = normalize_key(&revision.name);
        let floor = revision
            .version
            .checked_add(1)
            .ok_or(ArtError::InvalidSnapshot)?;
        let entry = self.next_version_by_model.entry(key).or_insert(floor);
        if *entry < floor {
            *entry = floor;
        }
        Ok(self.revisions.remove(pos).1)
    }

    /// Captures all model revisions and monotonic version counters for persistence (D01).
    pub fn snapshot(&self) -> LibrarySnapshot {
        LibrarySnapshot {
            revisions: self
                .revisions
                .iter()
                .map(|(r, a)| (r.clone(), a.snapshot()))
                .collect(),
            next_version_by_model: self.next_version_by_model.clone(),
        }
    }

    /// Reconstructs a [`Library`] from a persisted snapshot after verifying every invariant (D01).
    pub fn restore(snapshot: LibrarySnapshot) -> Result<Self, ArtError> {
        let mut seen = HashSet::new();
        let mut canonical_names: HashMap<String, String> = HashMap::new();
        let mut next_version_by_model = BTreeMap::new();
        for (key, next_ver) in snapshot.next_version_by_model {
            if key.trim().is_empty()
                || key.trim() != key
                || key != normalize_key(&key)
                || next_ver == 0
            {
                return Err(ArtError::InvalidSnapshot);
            }
            next_version_by_model.insert(key, next_ver);
        }

        let mut revisions = Vec::with_capacity(snapshot.revisions.len());
        let mut max_piece_id = 0usize;
        for (rev, art_snap) in snapshot.revisions {
            let trimmed = rev.name.trim();
            if trimmed.is_empty() || trimmed != rev.name || rev.version == 0 {
                return Err(ArtError::InvalidSnapshot);
            }
            let key = normalize_key(trimmed);
            if key.is_empty() {
                return Err(ArtError::InvalidSnapshot);
            }
            if !seen.insert((key.clone(), rev.version)) {
                return Err(ArtError::InvalidSnapshot);
            }
            if let Some(existing_name) = canonical_names.get(&key) {
                if existing_name != &rev.name {
                    return Err(ArtError::InvalidSnapshot);
                }
            } else {
                canonical_names.insert(key.clone(), rev.name.clone());
            }

            let art = Artwork::restore_without_advancing(art_snap)?;
            if art.pieces.is_empty() {
                return Err(ArtError::EmptyModel);
            }
            if art.revision() != Some(&rev) {
                return Err(ArtError::InvalidSnapshot);
            }

            let min_next = rev
                .version
                .checked_add(1)
                .ok_or(ArtError::InvalidSnapshot)?;
            match next_version_by_model.get(&key).copied() {
                Some(existing_next) if existing_next < min_next => {
                    return Err(ArtError::InvalidSnapshot);
                }
                Some(_) => {}
                None => {
                    next_version_by_model.insert(key, min_next);
                }
            }
            for piece in &art.pieces {
                max_piece_id = max_piece_id.max(piece.id.0);
            }
            revisions.push((rev, art));
        }

        if max_piece_id > 0 {
            NEXT_PIECE.fetch_max(max_piece_id + 1, Ordering::Relaxed);
        }

        Ok(Self {
            revisions,
            next_version_by_model,
        })
    }
}

fn is_strict_size_key(key: &SizeKey) -> bool {
    !key.group.as_str().trim().is_empty()
        && key.group.as_str().trim() == key.group.as_str()
        && !key.size.as_str().trim().is_empty()
        && key.size.as_str().trim() == key.size.as_str()
}

impl Project {
    pub fn artwork(&self, garment: &GarmentId) -> Option<&Artwork> {
        self.artwork
            .get(garment)
            .filter(|_| self.garments().contains(garment))
    }
    pub fn artwork_mut(&mut self, garment: &GarmentId) -> Result<&mut Artwork, ArtError> {
        if !self.garments().contains(garment) {
            return Err(ArtError::GarmentNotSelected);
        }
        Ok(self.artwork.entry(garment.clone()).or_default())
    }
    pub fn piece_demand(
        &self,
        catalog: &Catalog,
        garment: &GarmentId,
    ) -> Result<Vec<DemandEntry>, ArtError> {
        if !self.garments().contains(garment) {
            return Err(ArtError::GarmentNotSelected);
        }
        Ok(self
            .infer_demand(catalog)
            .into_iter()
            .filter(|d| &d.garment_id == garment)
            .collect())
    }
    /// Explicitly replace this garment's configuration with an independent copy.
    pub fn apply_model(
        &mut self,
        garment: &GarmentId,
        library: &Library,
        revision: &Revision,
    ) -> Result<(), ArtError> {
        let snapshot = library.get(revision).ok_or(ArtError::UnknownRevision)?;
        let mut copy = snapshot.clone();
        for piece in &mut copy.pieces {
            piece.bindings.require_revalidation();
        }
        *self.artwork_mut(garment)? = copy;
        Ok(())
    }
}

/// Geometry and personalization inputs for one line. This is not a production approval.
#[derive(Debug)]
pub struct PiecePlan<'a> {
    pub print_label: String,
    pub graded: Option<crate::grading::GradedPattern>,
    pub piece: &'a Piece,
    pub revision: Option<&'a Revision>,
    pub key: SizeKey,
    pub target: Size,
    pub quantity: std::num::NonZeroU64,
    pub coverage: Option<Coverage>,
    pub variables: Option<&'a crate::records::ProductionRecord>,
}

impl Project {
    pub fn prepare_piece(
        &self,
        catalog: &Catalog,
        row: &crate::records::RecordId,
        id: PieceId,
    ) -> Result<PiecePlan<'_>, ArtError> {
        let record = self.record(row).ok_or(ArtError::UnknownRecord)?;
        if !self.compute_record_issues(catalog, record).is_empty() {
            return Err(ArtError::PendingRecord);
        }
        let garment = record.garment_id.as_ref().ok_or(ArtError::PendingRecord)?;
        let art = self.artwork(garment).ok_or(ArtError::UnknownPiece)?;
        let piece = art.piece(id).ok_or(ArtError::UnknownPiece)?;
        art.prepare_ready_piece(catalog, record, piece)
    }
}

impl Artwork {
    pub(crate) fn prepare_ready_piece<'a>(
        &'a self,
        catalog: &Catalog,
        record: &'a crate::records::ProductionRecord,
        piece: &'a Piece,
    ) -> Result<PiecePlan<'a>, ArtError> {
        let garment = record.garment_id.as_ref().ok_or(ArtError::PendingRecord)?;
        let key = SizeKey {
            group: record.group_id.clone().ok_or(ArtError::PendingRecord)?,
            size: record.size_id.clone().ok_or(ArtError::PendingRecord)?,
        };
        if piece.bindings.master().is_some()
            && (piece.bindings.master_status() != &crate::bindings::MasterStatus::Valid
                || piece.bindings.pending().iter().any(|b| b.size == key))
        {
            return Err(ArtError::UnresolvedSource);
        }
        let target = piece.target(&key)?;
        if !piece.areas.areas().is_empty() {
            let bounds = Some(crate::geometry::Rect {
                origin: Point::default(),
                size: target,
            });
            for id in piece.areas.areas().keys() {
                let resolved = piece
                    .areas
                    .resolve_area(id, &key, bounds)
                    .map_err(ArtError::Area)?;
                if resolved.needs_review {
                    return Err(ArtError::AreaNeedsReview);
                }
            }
        }
        let coverage = if piece.operation == Operation::Personalize {
            None
        } else {
            let layout = piece.layouts.get(&key).ok_or(ArtError::MissingLayout)?;
            let background = piece.background_size(&key)?;
            Some(piece.coverage(&key, background, *layout)?)
        };
        let group = catalog
            .size_group(garment, &key.group)
            .ok_or(ArtError::UnknownSize)?;
        let graded = if piece.origin == Origin::BaseGrading {
            Some(piece.graded_pattern(group, &key.size)?)
        } else {
            None
        };
        let print_label = match &graded {
            Some(pattern) => pattern.label.clone(),
            None => group
                .print_label(&key.size)
                .map_err(|_| ArtError::UnknownSize)?,
        };
        Ok(PiecePlan {
            print_label,
            graded,
            piece,
            revision: self.revision(),
            key,
            target,
            quantity: record.quantity.ok_or(ArtError::PendingRecord)?,
            coverage,
            variables: (piece.operation != Operation::Adapt).then_some(record),
        })
    }
}

/// Rectangular clip needed when a smart area uses `FitMode::Fill` and the fitted object overflows
/// the area's usable rectangle (ARE-04).
#[derive(Clone, Debug, PartialEq)]
pub struct AreaClipRequirement {
    pub area_id: String,
    pub object_id: String,
    pub clip_rect: crate::geometry::Rect,
}

/// Complete physical transform plan combining `ElementSet` rules and `SmartArea` insertions (ARE-04, ELE-01–02).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CompositionPlan {
    pub transforms: Vec<crate::elements::PlannedTransform>,
    pub alerts: Vec<crate::elements::ElementAlert>,
    pub area_clips: Vec<AreaClipRequirement>,
}

impl PiecePlan<'_> {
    /// Plans physical transforms for both element rules and objects attached to smart areas (ARE-04, F).
    pub fn plan_composition(
        &self,
        objects: &[crate::elements::SceneObject],
    ) -> Result<CompositionPlan, ArtError> {
        use crate::elements::{ElementAlert, ElementError, ObjectKind, PlannedTransform};
        use std::collections::{HashMap, HashSet};

        let ctx = self.transform_context()?;
        let mut by_id: HashMap<&str, &crate::elements::SceneObject> =
            HashMap::with_capacity(objects.len());
        for obj in objects {
            if obj.id.trim().is_empty() {
                return Err(ArtError::Element(ElementError::EmptyId));
            }
            if !obj.bounds.is_valid() {
                return Err(ArtError::Element(ElementError::InvalidGeometry));
            }
            if by_id.insert(obj.id.as_str(), obj).is_some() {
                return Err(ArtError::Element(ElementError::DuplicateObjectId));
            }
        }

        let bounds = Some(crate::geometry::Rect {
            origin: Point::default(),
            size: self.target,
        });
        let bg_id = self
            .piece
            .bindings
            .valid_binding(&self.key, BindingRole::Background)
            .ok()
            .map(|b| b.object.object_id.as_str());
        let mut area_owner: HashMap<&str, &str> = HashMap::new();
        let mut area_owned_set: HashSet<&str> = HashSet::new();
        let mut area_alerts = Vec::new();
        let mut pending_area_items: Vec<(
            &crate::areas::SmartArea,
            crate::areas::ResolvedArea,
            &str,
        )> = Vec::new();

        for area in self.piece.areas.areas().values() {
            if area.vector_objects.is_empty() {
                continue;
            }
            let resolved = self
                .piece
                .areas
                .resolve_area(&area.id, &self.key, bounds)
                .map_err(ArtError::Area)?;
            if resolved.needs_review {
                return Err(ArtError::AreaNeedsReview);
            }
            for obj_id in &area.vector_objects {
                if let Some(first_area) = area_owner.insert(obj_id.as_str(), area.id.as_str()) {
                    area_alerts.push(ElementAlert::NestedRuleConflict {
                        ancestor_id: first_area.to_owned(),
                        object_id: obj_id.clone(),
                    });
                    continue;
                }
                if bg_id == Some(obj_id.as_str()) {
                    area_alerts.push(ElementAlert::NestedRuleConflict {
                        ancestor_id: area.id.clone(),
                        object_id: obj_id.clone(),
                    });
                    continue;
                }
                area_owned_set.insert(obj_id.as_str());
                if !self.piece.elements.is_base_art(obj_id) {
                    area_alerts.push(ElementAlert::NestedRuleConflict {
                        ancestor_id: area.id.clone(),
                        object_id: obj_id.clone(),
                    });
                    continue;
                }
                pending_area_items.push((area, resolved, obj_id.as_str()));
            }
        }

        let mut plan = self
            .piece
            .elements
            .plan_transforms_with_external(objects, &ctx, &area_owned_set)
            .map_err(ArtError::Element)?;

        let mut area_transforms = Vec::new();
        let mut area_clips = Vec::new();
        for (area, resolved, obj_id) in pending_area_items {
            let Some(scene_obj) = by_id.get(obj_id) else {
                area_alerts.push(ElementAlert::MissingObject {
                    object_id: obj_id.to_owned(),
                });
                continue;
            };
            // Suppress child area transform/clip if any ancestor is non-base (already flagged as NestedRuleConflict).
            let mut cur = scene_obj.parent_id.as_deref();
            let mut owned_by_ancestor = false;
            while let Some(pid) = cur {
                if !self.piece.elements.is_base_art(pid) || area_owned_set.contains(pid) {
                    owned_by_ancestor = true;
                    break;
                }
                cur = by_id.get(pid).and_then(|p| p.parent_id.as_deref());
            }
            if owned_by_ancestor {
                continue;
            }
            if scene_obj.kind == ObjectKind::FlattenedRaster {
                area_alerts.push(ElementAlert::FlattenedRasterNotSeparable {
                    object_id: obj_id.to_owned(),
                });
                continue;
            }
            let fit = self
                .piece
                .areas
                .resolve_fit(&area.id, &self.key, bounds, scene_obj.bounds.size)
                .map_err(ArtError::Area)?;
            if fit.exceeds_usable {
                area_alerts.push(ElementAlert::UsableAreaConflict {
                    object_id: obj_id.to_owned(),
                    anchor_id: area.id.clone(),
                });
                continue;
            }
            if fit.clipped {
                area_clips.push(AreaClipRequirement {
                    area_id: area.id.clone(),
                    object_id: obj_id.to_owned(),
                    clip_rect: resolved.usable_rect,
                });
            }
            area_transforms.push(PlannedTransform {
                object_id: obj_id.to_owned(),
                target_bounds: fit.rect,
                uniform_scale: fit.scale,
            });
        }

        plan.transforms.extend(area_transforms);
        plan.alerts.extend(area_alerts);
        Ok(CompositionPlan {
            transforms: plan.transforms,
            alerts: plan.alerts,
            area_clips,
        })
    }

    /// Resolve anchored and proportional areas against this size before placing protected objects.
    pub fn transform_context(&self) -> Result<crate::elements::TransformContext, ArtError> {
        use crate::elements::{AnchorTarget, GlobalTransform, TransformContext};
        let coverage = self.coverage.ok_or(ArtError::NoAdaptation)?;
        let bounds = Some(crate::geometry::Rect {
            origin: Point::default(),
            size: self.target,
        });
        let mut anchors = HashMap::new();
        for (id, anchor) in self.piece.areas.anchors() {
            anchors.insert(
                id.clone(),
                AnchorTarget::Point(anchor.resolve(bounds).map_err(ArtError::Area)?),
            );
        }
        for id in self.piece.areas.areas().keys() {
            let area = self
                .piece
                .areas
                .resolve_area(id, &self.key, bounds)
                .map_err(ArtError::Area)?;
            if area.needs_review {
                return Err(ArtError::AreaNeedsReview);
            }
            if anchors
                .insert(id.clone(), AnchorTarget::Area(area.usable_rect))
                .is_some()
            {
                return Err(ArtError::Area(crate::areas::AreaError::DuplicateId));
            }
        }
        Ok(TransformContext {
            target_size: self.key.clone(),
            global: GlobalTransform {
                scale: coverage.scale(),
                translation: coverage.art().origin,
            },
            anchors,
            references_mm: HashMap::new(),
        })
    }

    /// Only the contour reported for this precise mold may trim the full artwork.
    pub fn clip(
        &self,
        session: &EditorSession,
        source: &EditorObject,
        vertices: &[Point],
    ) -> Result<crate::geometry::ClipMask, ArtError> {
        let coverage = self.coverage.ok_or(ArtError::NoAdaptation)?;
        session
            .validate(false, true)
            .map_err(|_| ArtError::ClipUnsupported)?;
        if !session.clip_to_mold {
            return Err(ArtError::ClipUnsupported);
        }
        if let Some(graded) = &self.graded {
            if source != &graded.source {
                return Err(ArtError::MissingMold);
            }
            let path = vertices
                .iter()
                .map(|&p| graded.transform(p))
                .collect::<Result<Vec<_>, _>>()?;
            return coverage.clip(&path).map_err(ArtError::Geometry);
        }
        let mold = self
            .piece
            .bindings
            .valid_binding(&self.key, BindingRole::Mold)
            .map_err(|_| ArtError::MissingMold)?;
        if &mold.object != source || source.dimensions != self.target {
            return Err(ArtError::MissingMold);
        }
        coverage.clip(vertices).map_err(ArtError::Geometry)
    }
}
