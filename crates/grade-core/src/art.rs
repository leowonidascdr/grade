//! Piece configuration and immutable, session-local model revisions (MOD-01–02, GEO-01–04).
use crate::areas::AreaSet;
use crate::bindings::{BindingRole, Bindings, EditorObject, EditorSession};
use crate::catalog::{Catalog, GarmentId};
use crate::elements::ElementSet;
use crate::geometry::{Align, Coverage, GeometryError, Insets, Placement, Point, Size};
use crate::project::Project;
use crate::sizing::{DemandEntry, DemandStatus, SizeGroupId, SizeId, normalize_key};
use std::collections::HashMap;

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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PieceId(usize);

impl PieceId {
    pub fn raw(self) -> usize {
        self.0
    }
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
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT_PIECE: AtomicUsize = AtomicUsize::new(1);
        let id = PieceId(NEXT_PIECE.fetch_add(1, Ordering::Relaxed));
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
#[derive(Default)]
pub struct Library {
    revisions: Vec<(Revision, Artwork)>,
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
        let previous = self
            .revisions
            .iter()
            .rev()
            .find(|(r, _)| normalize_key(&r.name) == normalize_key(name));
        let revision = match previous {
            Some((r, _)) => Revision {
                name: r.name.clone(),
                version: r.version + 1,
            },
            None => Revision {
                name: name.to_owned(),
                version: 1,
            },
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
