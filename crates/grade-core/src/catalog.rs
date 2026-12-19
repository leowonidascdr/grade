use std::collections::HashMap;

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::project::Project;
pub use crate::sizing::SizeGroup;
use crate::sizing::{
    DemandEntry, DemandLine, DemandReviewReason, DemandStatus, GraduationDimension,
    GraduationSizeSummary, SizeGroupDeletionConfirmation, SizeGroupId, SizeGroupPreset,
    SizeGroupSnapshot,
};

/// Maximum allowed byte size for custom catalog item images (CAT-05: 400 KB).
pub const MAX_REPRESENTATION_IMAGE_BYTES: usize = 400 * 1024;
/// Maximum allowed nesting depth for catalog sections on snapshot restore (guards against stack overflow).
pub const MAX_CATALOG_SECTION_DEPTH: usize = 64;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SectionId(String);

impl SectionId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct GarmentId(String);

impl GarmentId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Supported image formats for catalog item visual representations (CAT-05).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RepresentationError {
    InvalidIconName,
    EmptyImage,
    UnsupportedImageFormat,
    ImageTooLarge { size: usize, max: usize },
}

/// Validated custom image attached to a catalog section or garment (CAT-05).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogImage {
    format: ImageFormat,
    bytes: Vec<u8>,
}

impl CatalogImage {
    /// Validates image format (PNG, JPEG, or WebP) and maximum size (400 KB).
    ///
    /// # Errors
    ///
    /// Returns [`RepresentationError`] when bytes are empty, exceed
    /// [`MAX_REPRESENTATION_IMAGE_BYTES`], or do not match a supported magic header.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, RepresentationError> {
        if bytes.is_empty() {
            return Err(RepresentationError::EmptyImage);
        }
        if bytes.len() > MAX_REPRESENTATION_IMAGE_BYTES {
            return Err(RepresentationError::ImageTooLarge {
                size: bytes.len(),
                max: MAX_REPRESENTATION_IMAGE_BYTES,
            });
        }
        let format =
            detect_image_format(&bytes).ok_or(RepresentationError::UnsupportedImageFormat)?;
        Ok(Self { format, bytes })
    }

    pub fn format(&self) -> ImageFormat {
        self.format
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Visual representation for a catalog section or garment (CAT-05).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub enum ItemRepresentation {
    #[default]
    None,
    LucideIcon(String),
    Image(CatalogImage),
}

impl ItemRepresentation {
    /// Validates a Lucide icon identifier (lowercase ASCII letters, digits, single hyphens).
    ///
    /// # Errors
    ///
    /// Returns [`RepresentationError::InvalidIconName`] if blank or malformed.
    pub fn lucide_icon(name: impl Into<String>) -> Result<Self, RepresentationError> {
        let trimmed = name.into().trim().to_owned();
        if !is_valid_lucide_icon_name(&trimmed) {
            return Err(RepresentationError::InvalidIconName);
        }
        Ok(Self::LucideIcon(trimmed))
    }

    /// Validates an uploaded image (PNG, JPEG, or WebP up to 400 KB).
    ///
    /// # Errors
    ///
    /// Returns [`RepresentationError`] on empty, oversized, or unsupported image bytes.
    pub fn image(bytes: Vec<u8>) -> Result<Self, RepresentationError> {
        CatalogImage::from_bytes(bytes).map(Self::Image)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CatalogError {
    EmptyName,
    DuplicateName,
    UnknownSection,
    UnknownParentSection,
    UnknownGarment,
    UnknownSizeGroup,
    GarmentRequiresParentSection,
    CannotMoveIntoSelf,
    CannotMoveIntoDescendant,
    SectionNotEmpty,
    CannotDeleteLastGarment,
    GarmentInUseInProject,
    Representation(RepresentationError),
    InvalidSnapshot,
}

/// Pure serializable snapshot of a catalog garment (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct GarmentSnapshot {
    pub id: GarmentId,
    pub name: String,
    pub representation: ItemRepresentation,
    pub size_groups: Vec<SizeGroupSnapshot>,
}

/// Pure serializable snapshot of a catalog section subtree (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogSectionSnapshot {
    pub id: SectionId,
    pub name: String,
    pub representation: ItemRepresentation,
    pub garments: Vec<GarmentSnapshot>,
    pub sections: Vec<CatalogSectionSnapshot>,
}

/// Pure serializable snapshot of the shared [`Catalog`] (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct CatalogSnapshot {
    pub sections: Vec<CatalogSectionSnapshot>,
    pub next_section_seq: u64,
    pub next_garment_seq: u64,
    pub next_group_seq: u64,
}

impl From<RepresentationError> for CatalogError {
    fn from(error: RepresentationError) -> Self {
        Self::Representation(error)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Garment {
    pub id: GarmentId,
    pub name: String,
    pub representation: ItemRepresentation,
    pub size_groups: Vec<SizeGroup>,
}

impl Garment {
    pub fn new(id: GarmentId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            representation: ItemRepresentation::None,
            size_groups: vec![SizeGroup::default_standard()],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CatalogSection {
    pub id: SectionId,
    pub name: String,
    pub representation: ItemRepresentation,
    pub garments: Vec<Garment>,
    pub sections: Vec<CatalogSection>,
}

impl CatalogSection {
    pub fn new(id: SectionId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            representation: ItemRepresentation::None,
            garments: Vec::new(),
            sections: Vec::new(),
        }
    }

    fn contains_section(&self, id: &SectionId) -> bool {
        &self.id == id || self.sections.iter().any(|s| s.contains_section(id))
    }

    fn contains_size_group(&self, id: &SizeGroupId) -> bool {
        self.garments
            .iter()
            .any(|g| g.size_groups.iter().any(|grp| &grp.id == id))
            || self
                .sections
                .iter()
                .any(|section| section.contains_size_group(id))
    }

    fn collect_garments_by_name<'a>(&'a self, key: &str, out: &mut Vec<&'a Garment>) {
        for garment in &self.garments {
            if search_key(&garment.name) == key {
                out.push(garment);
            }
        }
        for section in &self.sections {
            section.collect_garments_by_name(key, out);
        }
    }

    fn contains_garment(&self, id: &GarmentId) -> bool {
        self.garments.iter().any(|garment| &garment.id == id)
            || self
                .sections
                .iter()
                .any(|section| section.contains_garment(id))
    }

    fn garment_count(&self) -> usize {
        self.garments.len()
            + self
                .sections
                .iter()
                .map(CatalogSection::garment_count)
                .sum::<usize>()
    }

    fn find_section(&self, id: &SectionId) -> Option<&CatalogSection> {
        if &self.id == id {
            return Some(self);
        }
        self.sections.iter().find_map(|s| s.find_section(id))
    }

    fn find_section_mut(&mut self, id: &SectionId) -> Option<&mut CatalogSection> {
        if &self.id == id {
            return Some(self);
        }
        self.sections
            .iter_mut()
            .find_map(|s| s.find_section_mut(id))
    }

    fn find_garment(&self, id: &GarmentId) -> Option<&Garment> {
        self.garments
            .iter()
            .find(|g| &g.id == id)
            .or_else(|| self.sections.iter().find_map(|s| s.find_garment(id)))
    }

    fn find_garment_mut(&mut self, id: &GarmentId) -> Option<&mut Garment> {
        if let Some(garment) = self.garments.iter_mut().find(|g| &g.id == id) {
            return Some(garment);
        }
        self.sections
            .iter_mut()
            .find_map(|s| s.find_garment_mut(id))
    }

    fn section_path<'a>(&'a self, id: &SectionId, out: &mut Vec<&'a CatalogSection>) -> bool {
        out.push(self);
        if &self.id == id {
            return true;
        }
        for child in &self.sections {
            if child.section_path(id, out) {
                return true;
            }
        }
        out.pop();
        false
    }

    fn garment_path<'a>(
        &'a self,
        id: &GarmentId,
        out: &mut Vec<&'a CatalogSection>,
    ) -> Option<&'a Garment> {
        out.push(self);
        if let Some(garment) = self.garments.iter().find(|g| &g.id == id) {
            return Some(garment);
        }
        for child in &self.sections {
            if let Some(found) = child.garment_path(id, out) {
                return Some(found);
            }
        }
        out.pop();
        None
    }

    fn find_section_parent(&self, target: &SectionId) -> Option<SectionId> {
        if self.sections.iter().any(|child| &child.id == target) {
            return Some(self.id.clone());
        }
        self.sections
            .iter()
            .find_map(|child| child.find_section_parent(target))
    }

    fn find_garment_parent(&self, target: &GarmentId) -> Option<SectionId> {
        if self.garments.iter().any(|g| &g.id == target) {
            return Some(self.id.clone());
        }
        self.sections
            .iter()
            .find_map(|child| child.find_garment_parent(target))
    }

    fn remove_child_section(&mut self, target: &SectionId) -> Option<CatalogSection> {
        if let Some(pos) = self.sections.iter().position(|s| &s.id == target) {
            return Some(self.sections.remove(pos));
        }
        self.sections
            .iter_mut()
            .find_map(|child| child.remove_child_section(target))
    }

    fn remove_garment(&mut self, target: &GarmentId) -> Option<Garment> {
        if let Some(pos) = self.garments.iter().position(|g| &g.id == target) {
            return Some(self.garments.remove(pos));
        }
        self.sections
            .iter_mut()
            .find_map(|child| child.remove_garment(target))
    }

    fn search_garments(&self, terms: &[&str]) -> Option<CatalogSearchSection<'_>> {
        let section_name = search_key(&self.name);
        let remaining_terms: Vec<_> = terms
            .iter()
            .copied()
            .filter(|term| !section_name.contains(term))
            .collect();
        let garments: Vec<_> = self
            .garments
            .iter()
            .filter(|garment| {
                if remaining_terms.is_empty() {
                    return true;
                }
                let garment_name = search_key(&garment.name);
                remaining_terms
                    .iter()
                    .all(|term| garment_name.contains(term))
            })
            .collect();
        let sections: Vec<_> = self
            .sections
            .iter()
            .filter_map(|section| section.search_garments(&remaining_terms))
            .collect();

        (!garments.is_empty() || !sections.is_empty()).then_some(CatalogSearchSection {
            section: self,
            garments,
            sections,
        })
    }
}

/// A catalog section and its matching garments and descendant branches.
pub struct CatalogSearchSection<'a> {
    pub section: &'a CatalogSection,
    pub garments: Vec<&'a Garment>,
    pub sections: Vec<CatalogSearchSection<'a>>,
}

/// Reversible draft for creating a new section (CAT-04, CAT-05).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SectionCreationDraft {
    parent: Option<SectionId>,
    name: String,
    representation: ItemRepresentation,
}

impl SectionCreationDraft {
    pub fn new(parent: Option<SectionId>, name: impl Into<String>) -> Self {
        Self {
            parent,
            name: name.into(),
            representation: ItemRepresentation::None,
        }
    }

    pub fn parent(&self) -> Option<&SectionId> {
        self.parent.as_ref()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn representation(&self) -> &ItemRepresentation {
        &self.representation
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn set_parent(&mut self, parent: Option<SectionId>) {
        self.parent = parent;
    }

    pub fn set_lucide_icon(&mut self, icon: impl Into<String>) -> Result<(), RepresentationError> {
        self.representation = ItemRepresentation::lucide_icon(icon)?;
        Ok(())
    }

    pub fn set_image(&mut self, bytes: Vec<u8>) -> Result<(), RepresentationError> {
        self.representation = ItemRepresentation::image(bytes)?;
        Ok(())
    }

    pub fn remove_representation(&mut self) {
        self.representation = ItemRepresentation::None;
    }

    pub fn cancel(self) {}
}

/// Reversible draft for creating a new garment under a parent section (CAT-04, CAT-05).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GarmentCreationDraft {
    parent: SectionId,
    name: String,
    representation: ItemRepresentation,
}

impl GarmentCreationDraft {
    pub fn new(parent: SectionId, name: impl Into<String>) -> Self {
        Self {
            parent,
            name: name.into(),
            representation: ItemRepresentation::None,
        }
    }

    pub fn parent(&self) -> &SectionId {
        &self.parent
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn representation(&self) -> &ItemRepresentation {
        &self.representation
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn set_parent(&mut self, parent: SectionId) {
        self.parent = parent;
    }

    pub fn try_set_parent(&mut self, parent: Option<SectionId>) -> Result<(), CatalogError> {
        let Some(parent) = parent else {
            return Err(CatalogError::GarmentRequiresParentSection);
        };
        self.parent = parent;
        Ok(())
    }

    pub fn set_lucide_icon(&mut self, icon: impl Into<String>) -> Result<(), RepresentationError> {
        self.representation = ItemRepresentation::lucide_icon(icon)?;
        Ok(())
    }

    pub fn set_image(&mut self, bytes: Vec<u8>) -> Result<(), RepresentationError> {
        self.representation = ItemRepresentation::image(bytes)?;
        Ok(())
    }

    pub fn remove_representation(&mut self) {
        self.representation = ItemRepresentation::None;
    }

    pub fn cancel(self) {}
}

/// Reversible draft for editing or moving an existing section (CAT-05, CAT-06, U03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SectionEditDraft {
    id: SectionId,
    parent: Option<SectionId>,
    name: String,
    representation: ItemRepresentation,
}

impl SectionEditDraft {
    pub fn id(&self) -> &SectionId {
        &self.id
    }

    pub fn parent(&self) -> Option<&SectionId> {
        self.parent.as_ref()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn representation(&self) -> &ItemRepresentation {
        &self.representation
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn set_parent(&mut self, parent: Option<SectionId>) {
        self.parent = parent;
    }

    pub fn set_lucide_icon(&mut self, icon: impl Into<String>) -> Result<(), RepresentationError> {
        self.representation = ItemRepresentation::lucide_icon(icon)?;
        Ok(())
    }

    pub fn set_image(&mut self, bytes: Vec<u8>) -> Result<(), RepresentationError> {
        self.representation = ItemRepresentation::image(bytes)?;
        Ok(())
    }

    pub fn remove_representation(&mut self) {
        self.representation = ItemRepresentation::None;
    }

    pub fn cancel(self) {}
}

/// Reversible draft for editing or moving an existing garment (CAT-05, CAT-06).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GarmentEditDraft {
    id: GarmentId,
    parent: SectionId,
    name: String,
    representation: ItemRepresentation,
}

impl GarmentEditDraft {
    pub fn id(&self) -> &GarmentId {
        &self.id
    }

    pub fn parent(&self) -> &SectionId {
        &self.parent
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn representation(&self) -> &ItemRepresentation {
        &self.representation
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn set_parent(&mut self, parent: SectionId) {
        self.parent = parent;
    }

    pub fn try_set_parent(&mut self, parent: Option<SectionId>) -> Result<(), CatalogError> {
        let Some(parent) = parent else {
            return Err(CatalogError::GarmentRequiresParentSection);
        };
        self.parent = parent;
        Ok(())
    }

    pub fn set_lucide_icon(&mut self, icon: impl Into<String>) -> Result<(), RepresentationError> {
        self.representation = ItemRepresentation::lucide_icon(icon)?;
        Ok(())
    }

    pub fn set_image(&mut self, bytes: Vec<u8>) -> Result<(), RepresentationError> {
        self.representation = ItemRepresentation::image(bytes)?;
        Ok(())
    }

    pub fn remove_representation(&mut self) {
        self.representation = ItemRepresentation::None;
    }

    pub fn cancel(self) {}
}

/// Explicit confirmation token required before permanently deleting a section (CAT-07, U04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SectionDeletionConfirmation {
    section_id: SectionId,
    section_name: String,
}

impl SectionDeletionConfirmation {
    pub fn section_id(&self) -> &SectionId {
        &self.section_id
    }

    pub fn section_name(&self) -> &str {
        &self.section_name
    }

    pub fn is_irreversible(&self) -> bool {
        true
    }

    pub fn cancel(self) {}
}

/// Explicit confirmation token required before permanently deleting a garment (CAT-07, U04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GarmentDeletionConfirmation {
    garment_id: GarmentId,
    garment_name: String,
    size_group_count: usize,
    size_count: usize,
}

impl GarmentDeletionConfirmation {
    pub fn garment_id(&self) -> &GarmentId {
        &self.garment_id
    }

    pub fn garment_name(&self) -> &str {
        &self.garment_name
    }

    pub fn size_group_count(&self) -> usize {
        self.size_group_count
    }

    pub fn size_count(&self) -> usize {
        self.size_count
    }

    pub fn is_irreversible(&self) -> bool {
        true
    }

    pub fn cancel(self) {}
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    sections: Vec<CatalogSection>,
    next_section_seq: u64,
    next_garment_seq: u64,
    next_group_seq: u64,
}

impl Catalog {
    pub fn empty() -> Self {
        Self::new(Vec::new())
    }

    pub fn new(sections: Vec<CatalogSection>) -> Self {
        Self {
            sections,
            next_section_seq: 1,
            next_garment_seq: 1,
            next_group_seq: 1,
        }
    }

    /// Captures a complete, lossless snapshot of this catalog for persistence (D01).
    pub fn snapshot(&self) -> CatalogSnapshot {
        CatalogSnapshot {
            sections: self.sections.iter().map(snapshot_section).collect(),
            next_section_seq: self.next_section_seq,
            next_garment_seq: self.next_garment_seq,
            next_group_seq: self.next_group_seq,
        }
    }

    /// Reconstructs a [`Catalog`] from a persisted snapshot after verifying every invariant (D01).
    ///
    /// # Errors
    ///
    /// Rejects invalid sequence counters, blank/untrimmed/duplicate IDs or sibling names,
    /// excessive nesting depth, invalid visual representations, or corrupted size groups.
    pub fn restore(snapshot: CatalogSnapshot) -> Result<Self, CatalogError> {
        const MAX_SAFE_SEQ: u64 = i64::MAX as u64 - 1;
        if snapshot.next_section_seq == 0
            || snapshot.next_section_seq > MAX_SAFE_SEQ
            || snapshot.next_garment_seq == 0
            || snapshot.next_garment_seq > MAX_SAFE_SEQ
            || snapshot.next_group_seq == 0
            || snapshot.next_group_seq > MAX_SAFE_SEQ
        {
            return Err(CatalogError::InvalidSnapshot);
        }
        let mut seen_sections = std::collections::HashSet::new();
        let mut seen_garments = std::collections::HashSet::new();
        let sections =
            restore_sections(snapshot.sections, &mut seen_sections, &mut seen_garments, 0)?;
        Ok(Self {
            sections,
            next_section_seq: snapshot.next_section_seq,
            next_garment_seq: snapshot.next_garment_seq,
            next_group_seq: snapshot.next_group_seq,
        })
    }

    pub fn sections(&self) -> &[CatalogSection] {
        &self.sections
    }

    pub fn section(&self, id: &SectionId) -> Option<&CatalogSection> {
        self.sections.iter().find_map(|s| s.find_section(id))
    }

    pub fn garment(&self, id: &GarmentId) -> Option<&Garment> {
        self.sections.iter().find_map(|s| s.find_garment(id))
    }

    pub fn garment_count(&self) -> usize {
        self.sections
            .iter()
            .map(CatalogSection::garment_count)
            .sum()
    }

    /// Returns the breadcrumb path from root to the requested section (CAT-02).
    pub fn section_path(&self, id: &SectionId) -> Option<Vec<&CatalogSection>> {
        let mut path = Vec::new();
        for root in &self.sections {
            if root.section_path(id, &mut path) {
                return Some(path);
            }
        }
        None
    }

    /// Returns the ancestor sections and the requested garment (CAT-02).
    pub fn garment_path(&self, id: &GarmentId) -> Option<(Vec<&CatalogSection>, &Garment)> {
        let mut path = Vec::new();
        for root in &self.sections {
            if let Some(garment) = root.garment_path(id, &mut path) {
                return Some((path, garment));
            }
        }
        None
    }

    /// Returns matching garments in catalog order, grouped under their original ancestors.
    /// Each whitespace-separated term can match the garment or any section on its path.
    /// Matching ignores case and diacritics. A blank query returns all garments.
    pub fn search_garments(&self, query: &str) -> Vec<CatalogSearchSection<'_>> {
        let query = search_key(query);
        let terms: Vec<_> = query.split_whitespace().collect();
        self.sections
            .iter()
            .filter_map(|section| section.search_garments(&terms))
            .collect()
    }

    /// Creates a new section at root (`None`) or under an existing section (CAT-04).
    ///
    /// # Errors
    ///
    /// Rejects blank names, missing parents, and duplicate section names under the same parent.
    pub fn create_section(
        &mut self,
        parent: Option<&SectionId>,
        name: impl Into<String>,
    ) -> Result<SectionId, CatalogError> {
        self.confirm_section_creation(SectionCreationDraft::new(parent.cloned(), name))
    }

    /// Commits a reversible section creation draft (CAT-04, CAT-05).
    ///
    /// # Errors
    ///
    /// Rejects blank names, missing parents, and duplicate section names under the same parent.
    pub fn confirm_section_creation(
        &mut self,
        draft: SectionCreationDraft,
    ) -> Result<SectionId, CatalogError> {
        let name = normalize_non_empty_name(&draft.name)?;
        let siblings = self.child_sections(draft.parent.as_ref())?;
        if has_duplicate_section_name(siblings, &name, None) {
            return Err(CatalogError::DuplicateName);
        }

        let id = self.allocate_section_id();
        let mut section = CatalogSection::new(id.clone(), name);
        section.representation = draft.representation;

        match draft.parent.as_ref() {
            None => self.sections.push(section),
            Some(parent_id) => {
                let parent = self
                    .find_section_mut(parent_id)
                    .ok_or(CatalogError::UnknownParentSection)?;
                parent.sections.push(section);
            }
        }
        Ok(id)
    }

    /// Creates a new garment under an existing parent section with the default `"Padrão"` size group (CAT-04).
    ///
    /// # Errors
    ///
    /// Rejects blank names, missing parent sections, and duplicate garment names in the same section.
    pub fn create_garment(
        &mut self,
        parent: &SectionId,
        name: impl Into<String>,
    ) -> Result<GarmentId, CatalogError> {
        self.confirm_garment_creation(GarmentCreationDraft::new(parent.clone(), name))
    }

    /// Commits a reversible garment creation draft (CAT-04, CAT-05).
    ///
    /// # Errors
    ///
    /// Rejects blank names, missing parent sections, and duplicate garment names in the same section.
    pub fn confirm_garment_creation(
        &mut self,
        draft: GarmentCreationDraft,
    ) -> Result<GarmentId, CatalogError> {
        let name = normalize_non_empty_name(&draft.name)?;
        let parent = self
            .section(&draft.parent)
            .ok_or(CatalogError::UnknownParentSection)?;
        if has_duplicate_garment_name(&parent.garments, &name, None) {
            return Err(CatalogError::DuplicateName);
        }

        let id = self.allocate_garment_id();
        let mut garment = Garment::new(id.clone(), name);
        garment.representation = draft.representation;

        let parent = self
            .find_section_mut(&draft.parent)
            .ok_or(CatalogError::UnknownParentSection)?;
        parent.garments.push(garment);
        Ok(id)
    }

    /// Opens a reversible edit draft for an existing section (CAT-05, CAT-06, U03).
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError::UnknownSection`] if the section does not exist.
    pub fn edit_section(&self, id: &SectionId) -> Result<SectionEditDraft, CatalogError> {
        let section = self.section(id).ok_or(CatalogError::UnknownSection)?;
        let parent = self.find_section_parent(id)?;
        Ok(SectionEditDraft {
            id: section.id.clone(),
            parent,
            name: section.name.clone(),
            representation: section.representation.clone(),
        })
    }

    /// Checks whether moving a section to `target_parent` is valid without mutating the catalog (CAT-06).
    ///
    /// # Errors
    ///
    /// Rejects unknown sections/parents, self-moves, descendant cycles, and destination name collisions.
    pub fn can_move_section(
        &self,
        id: &SectionId,
        target_parent: Option<&SectionId>,
    ) -> Result<(), CatalogError> {
        let section = self.section(id).ok_or(CatalogError::UnknownSection)?;
        self.validate_section_target(id, &section.name, target_parent)
    }

    /// Atomically validates and saves a section edit draft (CAT-05, CAT-06, U03).
    ///
    /// # Errors
    ///
    /// Leaves the catalog unchanged if validation fails.
    pub fn save_section_edit(&mut self, draft: SectionEditDraft) -> Result<(), CatalogError> {
        let name = normalize_non_empty_name(&draft.name)?;
        let current_parent = self.find_section_parent(&draft.id)?;
        self.validate_section_target(&draft.id, &name, draft.parent.as_ref())?;

        if draft.parent == current_parent {
            let section = self
                .find_section_mut(&draft.id)
                .ok_or(CatalogError::UnknownSection)?;
            section.name = name;
            section.representation = draft.representation;
            return Ok(());
        }

        let mut moved = self
            .detach_section(&draft.id)
            .ok_or(CatalogError::UnknownSection)?;
        moved.name = name;
        moved.representation = draft.representation;

        match draft.parent.as_ref() {
            None => self.sections.push(moved),
            Some(target_id) => {
                let target = self
                    .find_section_mut(target_id)
                    .ok_or(CatalogError::UnknownParentSection)?;
                target.sections.push(moved);
            }
        }
        Ok(())
    }

    /// Opens a reversible edit draft for an existing garment (CAT-05, CAT-06).
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError::UnknownGarment`] if the garment does not exist.
    pub fn edit_garment(&self, id: &GarmentId) -> Result<GarmentEditDraft, CatalogError> {
        let garment = self.garment(id).ok_or(CatalogError::UnknownGarment)?;
        let parent = self
            .find_garment_parent(id)
            .ok_or(CatalogError::UnknownGarment)?;
        Ok(GarmentEditDraft {
            id: garment.id.clone(),
            parent,
            name: garment.name.clone(),
            representation: garment.representation.clone(),
        })
    }

    /// Atomically validates and saves a garment edit draft, preserving identity and size groups (CAT-05, CAT-06).
    ///
    /// # Errors
    ///
    /// Leaves the catalog unchanged if validation fails.
    pub fn save_garment_edit(&mut self, draft: GarmentEditDraft) -> Result<(), CatalogError> {
        let name = normalize_non_empty_name(&draft.name)?;
        let current_parent = self
            .find_garment_parent(&draft.id)
            .ok_or(CatalogError::UnknownGarment)?;
        let target_section = self
            .section(&draft.parent)
            .ok_or(CatalogError::UnknownParentSection)?;
        if has_duplicate_garment_name(&target_section.garments, &name, Some(&draft.id)) {
            return Err(CatalogError::DuplicateName);
        }

        if draft.parent == current_parent {
            let garment = self
                .find_garment_mut(&draft.id)
                .ok_or(CatalogError::UnknownGarment)?;
            garment.name = name;
            garment.representation = draft.representation;
            return Ok(());
        }

        let mut moved = self
            .detach_garment(&draft.id)
            .ok_or(CatalogError::UnknownGarment)?;
        moved.name = name;
        moved.representation = draft.representation;

        let target = self
            .find_section_mut(&draft.parent)
            .ok_or(CatalogError::UnknownParentSection)?;
        target.garments.push(moved);
        Ok(())
    }

    /// Checks references before requesting confirmation to permanently delete a section (CAT-07, U04).
    ///
    /// # Errors
    ///
    /// Blocks deletion when the section does not exist or still contains subsections or garments.
    pub fn request_delete_section(
        &self,
        id: &SectionId,
    ) -> Result<SectionDeletionConfirmation, CatalogError> {
        let section = self.section(id).ok_or(CatalogError::UnknownSection)?;
        if !section.sections.is_empty() || !section.garments.is_empty() {
            return Err(CatalogError::SectionNotEmpty);
        }
        Ok(SectionDeletionConfirmation {
            section_id: section.id.clone(),
            section_name: section.name.clone(),
        })
    }

    /// Permanently removes a previously confirmed empty section (CAT-07, U04).
    ///
    /// # Errors
    ///
    /// Re-validates that the section still exists and remains empty before deleting.
    pub fn confirm_delete_section(
        &mut self,
        confirmation: SectionDeletionConfirmation,
    ) -> Result<CatalogSection, CatalogError> {
        self.request_delete_section(&confirmation.section_id)?;
        self.detach_section(&confirmation.section_id)
            .ok_or(CatalogError::UnknownSection)
    }

    /// Checks references before requesting confirmation to permanently delete a garment (CAT-07, U04).
    ///
    /// # Errors
    ///
    /// Blocks deletion when the garment is unknown, is the last garment in the catalog,
    /// or is currently referenced by any project.
    pub fn request_delete_garment(
        &self,
        id: &GarmentId,
        projects: &[&Project],
    ) -> Result<GarmentDeletionConfirmation, CatalogError> {
        let garment = self.garment(id).ok_or(CatalogError::UnknownGarment)?;
        if self.garment_count() <= 1 {
            return Err(CatalogError::CannotDeleteLastGarment);
        }
        if projects
            .iter()
            .any(|project| project.garments().contains(id))
        {
            return Err(CatalogError::GarmentInUseInProject);
        }
        let size_group_count = garment.size_groups.len();
        let size_count = garment.size_groups.iter().map(|g| g.sizes().len()).sum();
        Ok(GarmentDeletionConfirmation {
            garment_id: garment.id.clone(),
            garment_name: garment.name.clone(),
            size_group_count,
            size_count,
        })
    }

    /// Permanently removes a previously confirmed garment along with its size groups and sizes (CAT-07, U04).
    ///
    /// # Errors
    ///
    /// Re-validates that the garment still exists, is not the last garment, and is not used by any project.
    pub fn confirm_delete_garment(
        &mut self,
        confirmation: GarmentDeletionConfirmation,
        projects: &[&Project],
    ) -> Result<Garment, CatalogError> {
        self.request_delete_garment(&confirmation.garment_id, projects)?;
        self.detach_garment(&confirmation.garment_id)
            .ok_or(CatalogError::UnknownGarment)
    }

    /// Returns a read-only reference to a size group within a garment (TAM-01).
    pub fn size_group(&self, garment_id: &GarmentId, group_id: &SizeGroupId) -> Option<&SizeGroup> {
        self.garment(garment_id)?
            .size_groups
            .iter()
            .find(|g| &g.id == group_id)
    }

    /// Returns a mutable reference to a size group within a garment for editing sizes/measurements (TAM-01, MED-01–03).
    pub fn size_group_mut(
        &mut self,
        garment_id: &GarmentId,
        group_id: &SizeGroupId,
    ) -> Option<&mut SizeGroup> {
        self.find_garment_mut(garment_id)?
            .size_groups
            .iter_mut()
            .find(|g| &g.id == group_id)
    }

    /// Creates a new size group inside a garment, either empty or with `PP..GG` and `M` as reference (TAM-01).
    ///
    /// # Errors
    ///
    /// Rejects unknown garments, blank names, and duplicate group names within the same garment.
    pub fn create_size_group(
        &mut self,
        garment_id: &GarmentId,
        name: impl Into<String>,
        preset: SizeGroupPreset,
    ) -> Result<SizeGroupId, CatalogError> {
        let name = normalize_non_empty_name(&name.into())?;
        let garment = self
            .garment(garment_id)
            .ok_or(CatalogError::UnknownGarment)?;
        if has_duplicate_group_name(&garment.size_groups, &name, None) {
            return Err(CatalogError::DuplicateName);
        }
        let id = self.allocate_size_group_id();
        let group = match preset {
            SizeGroupPreset::Empty => SizeGroup::new_empty(id.clone(), name),
            SizeGroupPreset::Standard => SizeGroup::new_standard(id.clone(), name),
        };
        let garment = self
            .find_garment_mut(garment_id)
            .ok_or(CatalogError::UnknownGarment)?;
        garment.size_groups.push(group);
        Ok(id)
    }

    /// Renames an existing size group within its garment (TAM-01).
    ///
    /// # Errors
    ///
    /// Rejects unknown garment/group, blank names, and collisions with sibling groups.
    pub fn rename_size_group(
        &mut self,
        garment_id: &GarmentId,
        group_id: &SizeGroupId,
        new_name: impl Into<String>,
    ) -> Result<(), CatalogError> {
        let new_name = normalize_non_empty_name(&new_name.into())?;
        let garment = self
            .garment(garment_id)
            .ok_or(CatalogError::UnknownGarment)?;
        if !garment.size_groups.iter().any(|g| &g.id == group_id) {
            return Err(CatalogError::UnknownSizeGroup);
        }
        if has_duplicate_group_name(&garment.size_groups, &new_name, Some(group_id)) {
            return Err(CatalogError::DuplicateName);
        }
        let group = self
            .size_group_mut(garment_id, group_id)
            .ok_or(CatalogError::UnknownSizeGroup)?;
        group.name = new_name;
        Ok(())
    }

    /// Moves a size group to another garment preserving sizes, measurements, and reference (TAM-02).
    ///
    /// # Errors
    ///
    /// Rejects unknown garments/group or duplicate group names in the destination garment.
    pub fn move_size_group(
        &mut self,
        from_garment: &GarmentId,
        group_id: &SizeGroupId,
        to_garment: &GarmentId,
    ) -> Result<(), CatalogError> {
        let source = self
            .garment(from_garment)
            .ok_or(CatalogError::UnknownGarment)?;
        let group_name = source
            .size_groups
            .iter()
            .find(|g| &g.id == group_id)
            .ok_or(CatalogError::UnknownSizeGroup)?
            .name
            .clone();
        if from_garment == to_garment {
            return Ok(());
        }
        let target = self
            .garment(to_garment)
            .ok_or(CatalogError::UnknownGarment)?;
        if has_duplicate_group_name(&target.size_groups, &group_name, None) {
            return Err(CatalogError::DuplicateName);
        }

        let source_mut = self
            .find_garment_mut(from_garment)
            .ok_or(CatalogError::UnknownGarment)?;
        let pos = source_mut
            .size_groups
            .iter()
            .position(|g| &g.id == group_id)
            .ok_or(CatalogError::UnknownSizeGroup)?;
        let moved = source_mut.size_groups.remove(pos);

        let target_mut = self
            .find_garment_mut(to_garment)
            .ok_or(CatalogError::UnknownGarment)?;
        target_mut.size_groups.push(moved);
        Ok(())
    }

    /// Requests explicit confirmation before permanently deleting a size group (TAM-02).
    ///
    /// # Errors
    ///
    /// Rejects unknown garment or size group.
    pub fn request_delete_size_group(
        &self,
        garment_id: &GarmentId,
        group_id: &SizeGroupId,
    ) -> Result<SizeGroupDeletionConfirmation, CatalogError> {
        let garment = self
            .garment(garment_id)
            .ok_or(CatalogError::UnknownGarment)?;
        let group = garment
            .size_groups
            .iter()
            .find(|g| &g.id == group_id)
            .ok_or(CatalogError::UnknownSizeGroup)?;
        Ok(SizeGroupDeletionConfirmation {
            garment_id: garment_id.clone(),
            group_id: group.id.clone(),
            group_name: group.name.clone(),
            size_count: group.sizes().len(),
            configured_measurement_count: group.configured_measurement_count(),
        })
    }

    /// Permanently removes a previously confirmed size group, its sizes, and measurements (TAM-02).
    ///
    /// # Errors
    ///
    /// Rejects if the garment or size group no longer exists.
    pub fn confirm_delete_size_group(
        &mut self,
        confirmation: SizeGroupDeletionConfirmation,
    ) -> Result<SizeGroup, CatalogError> {
        let garment = self
            .find_garment_mut(&confirmation.garment_id)
            .ok_or(CatalogError::UnknownGarment)?;
        let pos = garment
            .size_groups
            .iter()
            .position(|g| g.id == confirmation.group_id)
            .ok_or(CatalogError::UnknownSizeGroup)?;
        Ok(garment.size_groups.remove(pos))
    }

    /// Aggregates contextual production demand by garment, size group, and size label (TAM-04, U07).
    pub fn infer_demand(&self, lines: &[DemandLine]) -> Vec<DemandEntry> {
        let mut entries: Vec<DemandEntry> = Vec::new();
        let mut index_by_key: HashMap<(GarmentId, Option<SizeGroupId>, String), usize> =
            HashMap::new();

        for line in lines {
            let trimmed_label = line.size_label.trim();
            let key = (
                line.garment_id.clone(),
                line.group_id.clone(),
                search_key(trimmed_label),
            );
            if let Some(&idx) = index_by_key.get(&key) {
                entries[idx].line_count += 1;
                entries[idx].total_quantity = entries[idx]
                    .total_quantity
                    .saturating_add(line.quantity.get());
                continue;
            }

            let (display_label, status) = match self.garment(&line.garment_id) {
                None => (
                    trimmed_label.to_owned(),
                    DemandStatus::NeedsReview(DemandReviewReason::UnknownGarment),
                ),
                Some(garment) => match line
                    .group_id
                    .as_ref()
                    .and_then(|gid| garment.size_groups.iter().find(|g| &g.id == gid))
                {
                    None => (
                        trimmed_label.to_owned(),
                        DemandStatus::NeedsReview(DemandReviewReason::MissingOrUnknownGroup),
                    ),
                    Some(group) => match group.find_size_by_label(trimmed_label) {
                        None => (
                            trimmed_label.to_owned(),
                            DemandStatus::NeedsReview(DemandReviewReason::UnknownSizeInGroup),
                        ),
                        Some(size) => (
                            size.label.clone(),
                            DemandStatus::Resolved {
                                size_id: size.id.clone(),
                            },
                        ),
                    },
                },
            };

            let idx = entries.len();
            index_by_key.insert(key, idx);
            entries.push(DemandEntry {
                garment_id: line.garment_id.clone(),
                group_id: line.group_id.clone(),
                size_label: display_label,
                line_count: 1,
                total_quantity: line.quantity.get(),
                status,
            });
        }

        entries
    }

    /// Consults demanded sizes and resolved measurements for a garment in graduation (MED-04).
    ///
    /// # Errors
    ///
    /// Returns [`CatalogError::UnknownGarment`] if `garment_id` is not in the catalog.
    pub fn graduation_summary(
        &self,
        garment_id: &GarmentId,
        lines: &[DemandLine],
    ) -> Result<Vec<GraduationSizeSummary>, CatalogError> {
        let garment = self
            .garment(garment_id)
            .ok_or(CatalogError::UnknownGarment)?;
        let demand = self.infer_demand(lines);
        let mut out = Vec::new();

        for entry in demand.into_iter().filter(|d| &d.garment_id == garment_id) {
            let group = entry
                .group_id
                .as_ref()
                .and_then(|gid| garment.size_groups.iter().find(|g| &g.id == gid));
            let group_name = group.map(|g| g.name.clone());
            let display_unit = group.map(SizeGroup::display_unit);
            let dimensions = match (&entry.status, group) {
                (DemandStatus::Resolved { size_id }, Some(grp)) => grp
                    .dimensions()
                    .iter()
                    .filter_map(|dim| {
                        let value = grp.resolve_measurement(size_id, &dim.id).ok()?;
                        Some(GraduationDimension {
                            id: dim.id.clone(),
                            name: dim.name.clone(),
                            value,
                            in_display_unit: value.in_unit(grp.display_unit()),
                        })
                    })
                    .collect(),
                _ => Vec::new(),
            };

            out.push(GraduationSizeSummary {
                group_id: entry.group_id,
                group_name,
                size_label: entry.size_label,
                line_count: entry.line_count,
                total_quantity: entry.total_quantity,
                display_unit,
                status: entry.status,
                dimensions,
            });
        }

        Ok(out)
    }

    pub(crate) fn find_garments_by_name(&self, name: &str) -> Vec<&Garment> {
        let key = search_key(name.trim());
        let mut out = Vec::new();
        if key.is_empty() {
            return out;
        }
        for section in &self.sections {
            section.collect_garments_by_name(&key, &mut out);
        }
        out
    }

    pub(crate) fn contains_garment(&self, id: &GarmentId) -> bool {
        self.sections
            .iter()
            .any(|section| section.contains_garment(id))
    }

    fn contains_section(&self, id: &SectionId) -> bool {
        self.sections
            .iter()
            .any(|section| section.contains_section(id))
    }

    fn find_section_mut(&mut self, id: &SectionId) -> Option<&mut CatalogSection> {
        self.sections
            .iter_mut()
            .find_map(|s| s.find_section_mut(id))
    }

    fn find_garment_mut(&mut self, id: &GarmentId) -> Option<&mut Garment> {
        self.sections
            .iter_mut()
            .find_map(|s| s.find_garment_mut(id))
    }

    fn child_sections(
        &self,
        parent: Option<&SectionId>,
    ) -> Result<&[CatalogSection], CatalogError> {
        match parent {
            None => Ok(&self.sections),
            Some(parent_id) => self
                .section(parent_id)
                .map(|s| s.sections.as_slice())
                .ok_or(CatalogError::UnknownParentSection),
        }
    }

    fn find_section_parent(&self, id: &SectionId) -> Result<Option<SectionId>, CatalogError> {
        if self.sections.iter().any(|s| &s.id == id) {
            return Ok(None);
        }
        self.sections
            .iter()
            .find_map(|s| s.find_section_parent(id))
            .map(Some)
            .ok_or(CatalogError::UnknownSection)
    }

    fn find_garment_parent(&self, id: &GarmentId) -> Option<SectionId> {
        self.sections.iter().find_map(|s| s.find_garment_parent(id))
    }

    fn validate_section_target(
        &self,
        id: &SectionId,
        name: &str,
        target_parent: Option<&SectionId>,
    ) -> Result<(), CatalogError> {
        let section = self.section(id).ok_or(CatalogError::UnknownSection)?;
        if let Some(target_id) = target_parent {
            if target_id == id {
                return Err(CatalogError::CannotMoveIntoSelf);
            }
            if !self.contains_section(target_id) {
                return Err(CatalogError::UnknownParentSection);
            }
            if section.contains_section(target_id) {
                return Err(CatalogError::CannotMoveIntoDescendant);
            }
        }
        let siblings = self.child_sections(target_parent)?;
        if has_duplicate_section_name(siblings, name, Some(id)) {
            return Err(CatalogError::DuplicateName);
        }
        Ok(())
    }

    fn detach_section(&mut self, id: &SectionId) -> Option<CatalogSection> {
        if let Some(pos) = self.sections.iter().position(|s| &s.id == id) {
            return Some(self.sections.remove(pos));
        }
        self.sections
            .iter_mut()
            .find_map(|s| s.remove_child_section(id))
    }

    fn detach_garment(&mut self, id: &GarmentId) -> Option<Garment> {
        self.sections.iter_mut().find_map(|s| s.remove_garment(id))
    }

    fn allocate_section_id(&mut self) -> SectionId {
        loop {
            let candidate = SectionId::new(format!("section-{}", self.next_section_seq));
            self.next_section_seq = self.next_section_seq.saturating_add(1);
            if !self.contains_section(&candidate) {
                return candidate;
            }
        }
    }

    fn allocate_garment_id(&mut self) -> GarmentId {
        loop {
            let candidate = GarmentId::new(format!("garment-{}", self.next_garment_seq));
            self.next_garment_seq = self.next_garment_seq.saturating_add(1);
            if !self.contains_garment(&candidate) {
                return candidate;
            }
        }
    }

    fn allocate_size_group_id(&mut self) -> SizeGroupId {
        loop {
            let candidate = SizeGroupId::new(format!("group-{}", self.next_group_seq));
            self.next_group_seq = self.next_group_seq.saturating_add(1);
            if !self
                .sections
                .iter()
                .any(|s| s.contains_size_group(&candidate))
            {
                return candidate;
            }
        }
    }
}

fn has_duplicate_group_name(
    groups: &[SizeGroup],
    candidate_name: &str,
    ignore_id: Option<&SizeGroupId>,
) -> bool {
    let key = search_key(candidate_name);
    groups
        .iter()
        .filter(|g| ignore_id != Some(&g.id))
        .any(|g| search_key(&g.name) == key)
}

fn normalize_non_empty_name(raw: &str) -> Result<String, CatalogError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(CatalogError::EmptyName);
    }
    Ok(trimmed.to_owned())
}

fn has_duplicate_section_name(
    siblings: &[CatalogSection],
    candidate_name: &str,
    ignore_id: Option<&SectionId>,
) -> bool {
    let key = search_key(candidate_name);
    siblings
        .iter()
        .filter(|s| ignore_id != Some(&s.id))
        .any(|s| search_key(&s.name) == key)
}

fn has_duplicate_garment_name(
    siblings: &[Garment],
    candidate_name: &str,
    ignore_id: Option<&GarmentId>,
) -> bool {
    let key = search_key(candidate_name);
    siblings
        .iter()
        .filter(|g| ignore_id != Some(&g.id))
        .any(|g| search_key(&g.name) == key)
}

fn detect_image_format(bytes: &[u8]) -> Option<ImageFormat> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(ImageFormat::Png);
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(ImageFormat::Jpeg);
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(ImageFormat::Webp);
    }
    None
}

fn is_valid_lucide_icon_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.ends_with('-')
        && !name.contains("--")
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Normalizes text for accent- and case-insensitive catalog, project, and model matching.
pub fn normalize_search_key(text: &str) -> String {
    search_key(text)
}

fn search_key(text: &str) -> String {
    text.nfd()
        .filter(|&character| !is_combining_mark(character))
        .flat_map(char::to_lowercase)
        .collect()
}

fn snapshot_section(section: &CatalogSection) -> CatalogSectionSnapshot {
    CatalogSectionSnapshot {
        id: section.id.clone(),
        name: section.name.clone(),
        representation: section.representation.clone(),
        garments: section
            .garments
            .iter()
            .map(|g| GarmentSnapshot {
                id: g.id.clone(),
                name: g.name.clone(),
                representation: g.representation.clone(),
                size_groups: g.size_groups.iter().map(SizeGroup::snapshot).collect(),
            })
            .collect(),
        sections: section.sections.iter().map(snapshot_section).collect(),
    }
}

fn validate_representation(rep: ItemRepresentation) -> Result<ItemRepresentation, CatalogError> {
    match rep {
        ItemRepresentation::None => Ok(ItemRepresentation::None),
        ItemRepresentation::LucideIcon(name) => {
            if name.trim() != name {
                return Err(CatalogError::Representation(
                    RepresentationError::InvalidIconName,
                ));
            }
            ItemRepresentation::lucide_icon(name).map_err(CatalogError::from)
        }
        ItemRepresentation::Image(image) => {
            ItemRepresentation::image(image.bytes().to_vec()).map_err(CatalogError::from)
        }
    }
}

fn require_strict_catalog_str(raw: &str, err: CatalogError) -> Result<String, CatalogError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw {
        return Err(err);
    }
    Ok(raw.to_owned())
}

fn restore_sections(
    sections: Vec<CatalogSectionSnapshot>,
    seen_sections: &mut std::collections::HashSet<String>,
    seen_garments: &mut std::collections::HashSet<String>,
    depth: usize,
) -> Result<Vec<CatalogSection>, CatalogError> {
    if depth >= MAX_CATALOG_SECTION_DEPTH && !sections.is_empty() {
        return Err(CatalogError::InvalidSnapshot);
    }
    let mut restored = Vec::with_capacity(sections.len());
    for section in sections {
        let id_str =
            require_strict_catalog_str(section.id.as_str(), CatalogError::InvalidSnapshot)?;
        if !seen_sections.insert(id_str.clone()) {
            return Err(CatalogError::InvalidSnapshot);
        }
        let name = require_strict_catalog_str(&section.name, CatalogError::InvalidSnapshot)?;
        if has_duplicate_section_name(&restored, &name, None) {
            return Err(CatalogError::DuplicateName);
        }
        let representation = validate_representation(section.representation)?;

        let mut garments = Vec::with_capacity(section.garments.len());
        for garment in section.garments {
            let gid_str =
                require_strict_catalog_str(garment.id.as_str(), CatalogError::InvalidSnapshot)?;
            if !seen_garments.insert(gid_str.clone()) {
                return Err(CatalogError::InvalidSnapshot);
            }
            let gname = require_strict_catalog_str(&garment.name, CatalogError::InvalidSnapshot)?;
            if has_duplicate_garment_name(&garments, &gname, None) {
                return Err(CatalogError::DuplicateName);
            }
            let grep = validate_representation(garment.representation)?;
            let mut size_groups = Vec::with_capacity(garment.size_groups.len());
            let mut seen_group_ids = std::collections::HashSet::new();
            for group_snap in garment.size_groups {
                let group =
                    SizeGroup::restore(group_snap).map_err(|_| CatalogError::InvalidSnapshot)?;
                if !seen_group_ids.insert(group.id.as_str().to_owned()) {
                    return Err(CatalogError::InvalidSnapshot);
                }
                if has_duplicate_group_name(&size_groups, &group.name, None) {
                    return Err(CatalogError::DuplicateName);
                }
                size_groups.push(group);
            }
            garments.push(Garment {
                id: GarmentId::new(gid_str),
                name: gname,
                representation: grep,
                size_groups,
            });
        }

        let children = restore_sections(section.sections, seen_sections, seen_garments, depth + 1)?;
        restored.push(CatalogSection {
            id: SectionId::new(id_str),
            name,
            representation,
            garments,
            sections: children,
        });
    }
    Ok(restored)
}
