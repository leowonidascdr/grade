use std::collections::BTreeMap;
use std::num::NonZeroU64;

use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

use crate::catalog::GarmentId;

const WIDTH_DIMENSION_ID: &str = "dimension-width";
const HEIGHT_DIMENSION_ID: &str = "dimension-height";

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SizeGroupId(String);

impl SizeGroupId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct SizeId(String);

impl SizeId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct DimensionId(String);

impl DimensionId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Initial size preset when creating a new size group (TAM-01).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SizeGroupPreset {
    Empty,
    Standard,
}

/// Physical length display/input unit (MED-02). Canonical storage is always millimeters.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MeasurementUnit {
    #[default]
    Centimeters,
    Millimeters,
}

impl MeasurementUnit {
    /// Converts a finite, strictly positive value in this unit into millimeters.
    ///
    /// # Errors
    ///
    /// Returns [`SizingError::InvalidPhysicalValue`] on zero, negative, NaN, or infinite values.
    pub fn to_mm(self, value: f64) -> Result<f64, SizingError> {
        if !value.is_finite() || value <= 0.0 {
            return Err(SizingError::InvalidPhysicalValue);
        }
        let mm = match self {
            Self::Centimeters => value * 10.0,
            Self::Millimeters => value,
        };
        if !mm.is_finite() || mm <= 0.0 {
            return Err(SizingError::InvalidPhysicalValue);
        }
        Ok(mm)
    }

    /// Converts a canonical millimeter length into this display unit.
    pub fn from_mm(self, mm: f64) -> f64 {
        match self {
            Self::Centimeters => mm / 10.0,
            Self::Millimeters => mm,
        }
    }
}

/// A named measurement dimension shared by every size inside a size group (MED-01).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Dimension {
    pub id: DimensionId,
    pub name: String,
}

/// Stored configuration for one dimension of one size (MED-02).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DimensionValue {
    PhysicalMm(f64),
    PercentOfReference(f64),
}

/// Resolved measurement distinguishing configured, calculated, and missing-base states (MED-01–04).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResolvedMeasurement {
    Unset,
    Physical {
        mm: f64,
    },
    Calculated {
        mm: f64,
        percent: f64,
        reference_mm: f64,
    },
    AwaitingReference {
        percent: f64,
    },
}

impl ResolvedMeasurement {
    /// Returns the resolved length in millimeters, or `None` when unset or awaiting reference.
    pub fn mm(self) -> Option<f64> {
        match self {
            Self::Physical { mm } | Self::Calculated { mm, .. } => Some(mm),
            Self::Unset | Self::AwaitingReference { .. } => None,
        }
    }

    /// Returns the resolved length converted to `unit`, or `None` when unset or awaiting reference.
    pub fn in_unit(self, unit: MeasurementUnit) -> Option<f64> {
        self.mm().map(|mm| unit.from_mm(mm))
    }

    pub fn is_awaiting_reference(self) -> bool {
        matches!(self, Self::AwaitingReference { .. })
    }

    pub fn is_proportional(self) -> bool {
        matches!(
            self,
            Self::Calculated { .. } | Self::AwaitingReference { .. }
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SizingError {
    InvalidIdentification,
    EmptyName,
    DuplicateSizeLabel,
    DuplicateDimensionName,
    UnknownSize,
    UnknownDimension,
    InvalidPhysicalValue,
    InvalidPercentage,
    ReferenceCannotUsePercentage,
    ReferenceInUseByProportions,
    TargetHasActivePercentages,
    InvalidSnapshot,
}

/// Pure serializable snapshot of one size entry inside a size group (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct SizeEntrySnapshot {
    pub id: SizeId,
    pub label: String,
    pub values: BTreeMap<String, DimensionValue>,
}

/// Pure serializable snapshot of a [`SizeGroup`] (D01).
#[derive(Clone, Debug, PartialEq)]
pub struct SizeGroupSnapshot {
    pub id: SizeGroupId,
    pub name: String,
    pub prefix: String,
    pub suffix: String,
    pub display_unit: MeasurementUnit,
    pub dimensions: Vec<Dimension>,
    pub sizes: Vec<SizeEntrySnapshot>,
    pub reference_size: Option<SizeId>,
    pub revision: u64,
    pub next_size_seq: u64,
    pub next_dimension_seq: u64,
}

/// One size entry inside a size group (TAM-03).
#[derive(Clone, Debug, PartialEq)]
pub struct SizeEntry {
    pub id: SizeId,
    pub label: String,
    values: BTreeMap<String, DimensionValue>,
}

impl SizeEntry {
    pub fn configured_measurement(&self, dimension_id: &DimensionId) -> Option<DimensionValue> {
        self.values.get(dimension_id.as_str()).copied()
    }

    pub fn configured_measurement_count(&self) -> usize {
        self.values.len()
    }

    fn has_active_percentage(&self) -> bool {
        self.values
            .values()
            .any(|v| matches!(v, DimensionValue::PercentOfReference(_)))
    }
}

/// Explicit confirmation token required before deleting a size (TAM-03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SizeDeletionConfirmation {
    size_id: SizeId,
    size_label: String,
    configured_measurement_count: usize,
}

impl SizeDeletionConfirmation {
    pub fn size_id(&self) -> &SizeId {
        &self.size_id
    }

    pub fn size_label(&self) -> &str {
        &self.size_label
    }

    pub fn configured_measurement_count(&self) -> usize {
        self.configured_measurement_count
    }

    pub fn is_irreversible(&self) -> bool {
        true
    }

    pub fn cancel(self) {}
}

/// Explicit confirmation token required before deleting a size group (TAM-02).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SizeGroupDeletionConfirmation {
    pub(crate) garment_id: GarmentId,
    pub(crate) group_id: SizeGroupId,
    pub(crate) group_name: String,
    pub(crate) size_count: usize,
    pub(crate) configured_measurement_count: usize,
}

impl SizeGroupDeletionConfirmation {
    pub fn garment_id(&self) -> &GarmentId {
        &self.garment_id
    }

    pub fn group_id(&self) -> &SizeGroupId {
        &self.group_id
    }

    pub fn group_name(&self) -> &str {
        &self.group_name
    }

    pub fn size_count(&self) -> usize {
        self.size_count
    }

    pub fn configured_measurement_count(&self) -> usize {
        self.configured_measurement_count
    }

    pub fn is_irreversible(&self) -> bool {
        true
    }

    pub fn cancel(self) {}
}

/// Review token returned before swapping the group's reference size (MED-03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReferenceChangeConfirmation {
    previous_reference: Option<SizeId>,
    new_reference: SizeId,
    has_active_proportions: bool,
    affected_awaiting_dimensions: Vec<(SizeId, DimensionId)>,
}

impl ReferenceChangeConfirmation {
    pub fn previous_reference(&self) -> Option<&SizeId> {
        self.previous_reference.as_ref()
    }

    pub fn new_reference(&self) -> &SizeId {
        &self.new_reference
    }

    pub fn has_active_proportions(&self) -> bool {
        self.has_active_proportions
    }

    pub fn affected_awaiting_dimensions(&self) -> &[(SizeId, DimensionId)] {
        &self.affected_awaiting_dimensions
    }

    pub fn cancel(self) {}
}

/// Outcome of confirming a reference size change (MED-03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReferenceChangeOutcome {
    pub invalidated_dependents: bool,
    pub awaiting_review: Vec<(SizeId, DimensionId)>,
}

/// A named group of sizes and dimensions belonging to a garment (TAM-01–03, MED-01–03).
#[derive(Clone, Debug, PartialEq)]
pub struct SizeGroup {
    prefix: String,
    suffix: String,
    pub id: SizeGroupId,
    pub name: String,
    display_unit: MeasurementUnit,
    dimensions: Vec<Dimension>,
    sizes: Vec<SizeEntry>,
    reference_size: Option<SizeId>,
    revision: u64,
    next_size_seq: u64,
    next_dimension_seq: u64,
}

impl SizeGroup {
    /// Captures a complete, lossless snapshot of this size group for persistence (D01).
    pub fn snapshot(&self) -> SizeGroupSnapshot {
        SizeGroupSnapshot {
            id: self.id.clone(),
            name: self.name.clone(),
            prefix: self.prefix.clone(),
            suffix: self.suffix.clone(),
            display_unit: self.display_unit,
            dimensions: self.dimensions.clone(),
            sizes: self
                .sizes
                .iter()
                .map(|entry| SizeEntrySnapshot {
                    id: entry.id.clone(),
                    label: entry.label.clone(),
                    values: entry.values.clone(),
                })
                .collect(),
            reference_size: self.reference_size.clone(),
            revision: self.revision,
            next_size_seq: self.next_size_seq,
            next_dimension_seq: self.next_dimension_seq,
        }
    }

    /// Reconstructs a [`SizeGroup`] from a persisted snapshot after verifying every invariant (D01).
    ///
    /// # Errors
    ///
    /// Rejects blank, untrimmed, or duplicate identifiers/names, missing base dimensions, unknown
    /// references, percentages on the reference size, non-finite/non-positive values, or invalid
    /// sequence counters.
    pub fn restore(snapshot: SizeGroupSnapshot) -> Result<Self, SizingError> {
        let id_str = require_strict_non_empty(snapshot.id.as_str(), SizingError::InvalidSnapshot)?;
        let name = require_strict_non_empty(&snapshot.name, SizingError::EmptyName)?;
        if snapshot.prefix.trim() != snapshot.prefix
            || snapshot.suffix.trim() != snapshot.suffix
            || snapshot
                .prefix
                .chars()
                .chain(snapshot.suffix.chars())
                .any(char::is_control)
        {
            return Err(SizingError::InvalidIdentification);
        }
        const MAX_SAFE_SEQ: u64 = i64::MAX as u64 - 1;
        if snapshot.revision == 0
            || snapshot.revision > MAX_SAFE_SEQ
            || snapshot.next_size_seq == 0
            || snapshot.next_size_seq > MAX_SAFE_SEQ
            || snapshot.next_dimension_seq == 0
            || snapshot.next_dimension_seq > MAX_SAFE_SEQ
        {
            return Err(SizingError::InvalidSnapshot);
        }
        if snapshot.dimensions.len() < 2
            || snapshot.dimensions[0].id.as_str() != WIDTH_DIMENSION_ID
            || snapshot.dimensions[1].id.as_str() != HEIGHT_DIMENSION_ID
        {
            return Err(SizingError::InvalidSnapshot);
        }

        let mut seen_dim_ids = std::collections::HashSet::new();
        let mut seen_dim_names = std::collections::HashSet::new();
        let mut dimensions = Vec::with_capacity(snapshot.dimensions.len());
        for dim in snapshot.dimensions {
            let dim_id = require_strict_non_empty(dim.id.as_str(), SizingError::InvalidSnapshot)?;
            let dim_name = require_strict_non_empty(&dim.name, SizingError::EmptyName)?;
            if !seen_dim_ids.insert(dim_id.clone()) {
                return Err(SizingError::InvalidSnapshot);
            }
            if !seen_dim_names.insert(normalize_key(&dim_name)) {
                return Err(SizingError::DuplicateDimensionName);
            }
            dimensions.push(Dimension {
                id: DimensionId::new(dim_id),
                name: dim_name,
            });
        }

        let mut seen_size_ids = std::collections::HashSet::new();
        let mut seen_size_labels = std::collections::HashSet::new();
        let mut sizes = Vec::with_capacity(snapshot.sizes.len());
        for entry in snapshot.sizes {
            let size_id_str =
                require_strict_non_empty(entry.id.as_str(), SizingError::InvalidSnapshot)?;
            let label = require_strict_non_empty(&entry.label, SizingError::EmptyName)?;
            if !seen_size_ids.insert(size_id_str.clone()) {
                return Err(SizingError::InvalidSnapshot);
            }
            if !seen_size_labels.insert(normalize_key(&label)) {
                return Err(SizingError::DuplicateSizeLabel);
            }
            let size_id = SizeId::new(size_id_str);
            let is_ref = snapshot.reference_size.as_ref() == Some(&size_id);
            for (dim_key, val) in &entry.values {
                if !seen_dim_ids.contains(dim_key) {
                    return Err(SizingError::UnknownDimension);
                }
                match *val {
                    DimensionValue::PhysicalMm(mm) => {
                        if !mm.is_finite() || mm <= 0.0 {
                            return Err(SizingError::InvalidPhysicalValue);
                        }
                    }
                    DimensionValue::PercentOfReference(pct) => {
                        if !pct.is_finite() || pct <= 0.0 {
                            return Err(SizingError::InvalidPercentage);
                        }
                        if is_ref {
                            return Err(SizingError::ReferenceCannotUsePercentage);
                        }
                    }
                }
            }
            sizes.push(SizeEntry {
                id: size_id,
                label,
                values: entry.values,
            });
        }

        let reference_size = match snapshot.reference_size {
            Some(ref_id) => {
                if !seen_size_ids.contains(ref_id.as_str()) {
                    return Err(SizingError::UnknownSize);
                }
                Some(ref_id)
            }
            None => None,
        };

        Ok(Self {
            id: SizeGroupId::new(id_str),
            name,
            prefix: snapshot.prefix,
            suffix: snapshot.suffix,
            display_unit: snapshot.display_unit,
            dimensions,
            sizes,
            reference_size,
            revision: snapshot.revision,
            next_size_seq: snapshot.next_size_seq,
            next_dimension_seq: snapshot.next_dimension_seq,
        })
    }

    /// Creates an empty group with initial `"Largura"` and `"Altura"` dimensions (TAM-01, MED-01).
    pub fn new_empty(id: SizeGroupId, name: impl Into<String>) -> Self {
        Self {
            id,
            name: name.into(),
            prefix: String::new(),
            suffix: String::new(),
            display_unit: MeasurementUnit::Centimeters,
            dimensions: vec![
                Dimension {
                    id: DimensionId::new(WIDTH_DIMENSION_ID),
                    name: "Largura".into(),
                },
                Dimension {
                    id: DimensionId::new(HEIGHT_DIMENSION_ID),
                    name: "Altura".into(),
                },
            ],
            sizes: Vec::new(),
            reference_size: None,
            revision: 1,
            next_size_seq: 1,
            next_dimension_seq: 1,
        }
    }

    /// Creates a group initialized with `PP, P, M, G, GG` and `M` as the reference size (TAM-01).
    pub fn new_standard(id: SizeGroupId, name: impl Into<String>) -> Self {
        let mut group = Self::new_empty(id, name);
        let mut m_id = None;
        for label in ["PP", "P", "M", "G", "GG"] {
            if let Ok(size_id) = group.add_size(label)
                && label == "M"
            {
                m_id = Some(size_id);
            }
        }
        group.reference_size = m_id;
        group
    }

    /// Default group assigned to every newly created catalog garment (CAT-04, TAM-01).
    pub fn default_standard() -> Self {
        Self::new_standard(SizeGroupId::new("group-default"), "Padrão")
    }

    pub fn display_unit(&self) -> MeasurementUnit {
        self.display_unit
    }

    pub fn set_display_unit(&mut self, unit: MeasurementUnit) {
        self.display_unit = unit;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn reference_size(&self) -> Option<&SizeId> {
        self.reference_size.as_ref()
    }

    pub fn dimensions(&self) -> &[Dimension] {
        &self.dimensions
    }

    pub fn dimension_names(&self) -> Vec<&str> {
        self.dimensions.iter().map(|d| d.name.as_str()).collect()
    }

    pub fn width_dimension_id(&self) -> &DimensionId {
        &self.dimensions[0].id
    }

    pub fn height_dimension_id(&self) -> &DimensionId {
        &self.dimensions[1].id
    }

    pub fn sizes(&self) -> &[SizeEntry] {
        &self.sizes
    }

    /// Optional print affixes also form the import code for this group.
    pub fn set_identification(&mut self, prefix: &str, suffix: &str) -> Result<(), SizingError> {
        if prefix.chars().chain(suffix.chars()).any(char::is_control) {
            return Err(SizingError::InvalidIdentification);
        }
        let (prefix, suffix) = (prefix.trim(), suffix.trim());
        if self.prefix != prefix || self.suffix != suffix {
            self.prefix = prefix.to_owned();
            self.suffix = suffix.to_owned();
            self.revision = self.revision.saturating_add(1);
        }
        Ok(())
    }
    pub fn identification(&self) -> (&str, &str) {
        (&self.prefix, &self.suffix)
    }
    pub fn print_label(&self, id: &SizeId) -> Result<String, SizingError> {
        let size = self.size(id).ok_or(SizingError::UnknownSize)?;
        Ok(format!("{}{}{}", self.prefix, size.label, self.suffix))
    }
    pub(crate) fn has_identification(&self) -> bool {
        !self.prefix.is_empty() || !self.suffix.is_empty()
    }
    /// Never pick the first match if another size has the code as its literal label.
    pub(crate) fn import_matches<'a>(&'a self, raw: &str) -> impl Iterator<Item = &'a SizeEntry> {
        let key = normalize_key(raw.trim());
        self.sizes.iter().filter(move |s| {
            normalize_key(&s.label) == key
                || (self.has_identification()
                    && normalize_key(&format!("{}{}{}", self.prefix, s.label, self.suffix)) == key)
        })
    }
    pub(crate) fn imported_size(&self, raw: &str) -> Option<&SizeEntry> {
        let mut matches = self.import_matches(raw);
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }

    pub fn size_labels(&self) -> Vec<&str> {
        self.sizes.iter().map(|s| s.label.as_str()).collect()
    }

    pub fn size(&self, id: &SizeId) -> Option<&SizeEntry> {
        self.sizes.iter().find(|s| &s.id == id)
    }

    pub fn find_size_by_label(&self, label: &str) -> Option<&SizeEntry> {
        let key = normalize_key(label.trim());
        if key.is_empty() {
            return None;
        }
        self.sizes.iter().find(|s| normalize_key(&s.label) == key)
    }

    pub fn configured_measurement_count(&self) -> usize {
        self.sizes
            .iter()
            .map(SizeEntry::configured_measurement_count)
            .sum()
    }

    /// Adds a new size label to the group (TAM-03).
    ///
    /// # Errors
    ///
    /// Rejects blank labels or duplicates (ignoring case and accents) within the group.
    pub fn add_size(&mut self, label: impl Into<String>) -> Result<SizeId, SizingError> {
        let label = normalize_non_empty(&label.into())?;
        let key = normalize_key(&label);
        if self.sizes.iter().any(|s| normalize_key(&s.label) == key) {
            return Err(SizingError::DuplicateSizeLabel);
        }
        let id = self.allocate_size_id();
        self.sizes.push(SizeEntry {
            id: id.clone(),
            label,
            values: BTreeMap::new(),
        });
        Ok(id)
    }

    /// Renames an existing size, returning its previous label for line reconciliation (TAM-03).
    ///
    /// # Errors
    ///
    /// Rejects unknown sizes, blank names, or duplicates with other sizes in the group.
    pub fn rename_size(
        &mut self,
        size_id: &SizeId,
        new_label: impl Into<String>,
    ) -> Result<String, SizingError> {
        let new_label = normalize_non_empty(&new_label.into())?;
        let key = normalize_key(&new_label);
        if !self.sizes.iter().any(|s| &s.id == size_id) {
            return Err(SizingError::UnknownSize);
        }
        if self
            .sizes
            .iter()
            .any(|s| &s.id != size_id && normalize_key(&s.label) == key)
        {
            return Err(SizingError::DuplicateSizeLabel);
        }
        let entry = self
            .sizes
            .iter_mut()
            .find(|s| &s.id == size_id)
            .ok_or(SizingError::UnknownSize)?;
        let previous = std::mem::replace(&mut entry.label, new_label);
        Ok(previous)
    }

    /// Checks whether a size can be deleted before asking for confirmation (TAM-03, U06).
    ///
    /// # Errors
    ///
    /// Blocks deleting the group's reference size while any active proportional measurement exists.
    pub fn request_delete_size(
        &self,
        size_id: &SizeId,
    ) -> Result<SizeDeletionConfirmation, SizingError> {
        let entry = self.size(size_id).ok_or(SizingError::UnknownSize)?;
        if self.reference_size.as_ref() == Some(size_id) && self.has_any_active_proportions() {
            return Err(SizingError::ReferenceInUseByProportions);
        }
        Ok(SizeDeletionConfirmation {
            size_id: entry.id.clone(),
            size_label: entry.label.clone(),
            configured_measurement_count: entry.configured_measurement_count(),
        })
    }

    /// Permanently removes a previously confirmed size without altering production lines (TAM-03).
    ///
    /// # Errors
    ///
    /// Re-validates existence and reference-in-use guard before removing.
    pub fn confirm_delete_size(
        &mut self,
        confirmation: SizeDeletionConfirmation,
    ) -> Result<SizeEntry, SizingError> {
        self.request_delete_size(&confirmation.size_id)?;
        if self.reference_size.as_ref() == Some(&confirmation.size_id) {
            self.reference_size = None;
            self.revision = self.revision.saturating_add(1);
        }
        let pos = self
            .sizes
            .iter()
            .position(|s| s.id == confirmation.size_id)
            .ok_or(SizingError::UnknownSize)?;
        Ok(self.sizes.remove(pos))
    }

    /// Adds a new custom dimension available across every size in the group (MED-01).
    ///
    /// # Errors
    ///
    /// Rejects blank or duplicate dimension names (ignoring case and accents).
    pub fn add_dimension(&mut self, name: impl Into<String>) -> Result<DimensionId, SizingError> {
        let name = normalize_non_empty(&name.into())?;
        let key = normalize_key(&name);
        if self
            .dimensions
            .iter()
            .any(|d| normalize_key(&d.name) == key)
        {
            return Err(SizingError::DuplicateDimensionName);
        }
        let id = self.allocate_dimension_id();
        self.dimensions.push(Dimension {
            id: id.clone(),
            name,
        });
        Ok(id)
    }

    /// Sets an explicit finite, positive physical measurement in `unit` (MED-02).
    ///
    /// # Errors
    ///
    /// Rejects unknown size/dimension or non-positive/non-finite lengths.
    pub fn set_physical_measurement(
        &mut self,
        size_id: &SizeId,
        dimension_id: &DimensionId,
        value: f64,
        unit: MeasurementUnit,
    ) -> Result<f64, SizingError> {
        self.ensure_dimension(dimension_id)?;
        let mm = unit.to_mm(value)?;
        let entry = self
            .sizes
            .iter_mut()
            .find(|s| &s.id == size_id)
            .ok_or(SizingError::UnknownSize)?;
        entry.values.insert(
            dimension_id.as_str().to_owned(),
            DimensionValue::PhysicalMm(mm),
        );
        self.revision = self.revision.saturating_add(1);
        Ok(mm)
    }

    /// Sets a proportional percentage of the reference size for the same dimension (MED-02, U06).
    ///
    /// # Errors
    ///
    /// Rejects percentages on the reference size itself and non-positive/non-finite percentages.
    pub fn set_percentage_measurement(
        &mut self,
        size_id: &SizeId,
        dimension_id: &DimensionId,
        percent: f64,
    ) -> Result<(), SizingError> {
        self.ensure_dimension(dimension_id)?;
        if !percent.is_finite() || percent <= 0.0 {
            return Err(SizingError::InvalidPercentage);
        }
        if !self.sizes.iter().any(|s| &s.id == size_id) {
            return Err(SizingError::UnknownSize);
        }
        if self.reference_size.as_ref() == Some(size_id) {
            return Err(SizingError::ReferenceCannotUsePercentage);
        }
        let entry = self
            .sizes
            .iter_mut()
            .find(|s| &s.id == size_id)
            .ok_or(SizingError::UnknownSize)?;
        entry.values.insert(
            dimension_id.as_str().to_owned(),
            DimensionValue::PercentOfReference(percent),
        );
        self.revision = self.revision.saturating_add(1);
        Ok(())
    }

    /// Clears the measurement for a size and dimension (MED-02, U06).
    ///
    /// # Errors
    ///
    /// Rejects unknown size or dimension.
    pub fn clear_measurement(
        &mut self,
        size_id: &SizeId,
        dimension_id: &DimensionId,
    ) -> Result<bool, SizingError> {
        self.ensure_dimension(dimension_id)?;
        let entry = self
            .sizes
            .iter_mut()
            .find(|s| &s.id == size_id)
            .ok_or(SizingError::UnknownSize)?;
        let removed = entry.values.remove(dimension_id.as_str()).is_some();
        if removed {
            self.revision = self.revision.saturating_add(1);
        }
        Ok(removed)
    }

    /// Resolves a dimension value for a size, computing percentages from the reference size (MED-02).
    ///
    /// Never substitutes missing base values with zero.
    ///
    /// # Errors
    ///
    /// Rejects unknown size or dimension.
    pub fn resolve_measurement(
        &self,
        size_id: &SizeId,
        dimension_id: &DimensionId,
    ) -> Result<ResolvedMeasurement, SizingError> {
        self.ensure_dimension(dimension_id)?;
        let entry = self.size(size_id).ok_or(SizingError::UnknownSize)?;
        Ok(self.resolve_entry_value(entry, dimension_id, self.reference_size.as_ref()))
    }

    /// Lists every `(size_id, dimension_id)` currently awaiting a physical reference value (MED-02, MED-03).
    pub fn sizes_awaiting_reference(&self) -> Vec<(SizeId, DimensionId)> {
        self.awaiting_for_reference(self.reference_size.as_ref())
    }

    /// Prepares a reference-size swap for review before applying it (MED-03).
    ///
    /// # Errors
    ///
    /// Rejects unknown targets or targets that currently hold active percentage measurements.
    pub fn request_change_reference(
        &self,
        new_ref: &SizeId,
    ) -> Result<ReferenceChangeConfirmation, SizingError> {
        let target = self.size(new_ref).ok_or(SizingError::UnknownSize)?;
        if target.has_active_percentage() {
            return Err(SizingError::TargetHasActivePercentages);
        }
        let has_active_proportions = self.has_any_active_proportions();
        let affected_awaiting_dimensions = self.awaiting_for_reference(Some(new_ref));
        Ok(ReferenceChangeConfirmation {
            previous_reference: self.reference_size.clone(),
            new_reference: new_ref.clone(),
            has_active_proportions,
            affected_awaiting_dimensions,
        })
    }

    /// Applies a reviewed reference-size change and invalidates dependent calculations (MED-03).
    ///
    /// # Errors
    ///
    /// Re-validates that the target still exists and has no active percentage measurements.
    pub fn confirm_change_reference(
        &mut self,
        confirmation: ReferenceChangeConfirmation,
    ) -> Result<ReferenceChangeOutcome, SizingError> {
        let recheck = self.request_change_reference(&confirmation.new_reference)?;
        let changed = self.reference_size.as_ref() != Some(&confirmation.new_reference);
        self.reference_size = Some(confirmation.new_reference);
        let invalidated_dependents = changed && recheck.has_active_proportions;
        if changed {
            self.revision = self.revision.saturating_add(1);
        }
        let awaiting_review = self.sizes_awaiting_reference();
        Ok(ReferenceChangeOutcome {
            invalidated_dependents,
            awaiting_review,
        })
    }

    fn ensure_dimension(&self, dimension_id: &DimensionId) -> Result<(), SizingError> {
        if self.dimensions.iter().any(|d| &d.id == dimension_id) {
            Ok(())
        } else {
            Err(SizingError::UnknownDimension)
        }
    }

    fn has_any_active_proportions(&self) -> bool {
        self.sizes.iter().any(SizeEntry::has_active_percentage)
    }

    fn resolve_entry_value(
        &self,
        entry: &SizeEntry,
        dimension_id: &DimensionId,
        reference_id: Option<&SizeId>,
    ) -> ResolvedMeasurement {
        match entry.values.get(dimension_id.as_str()).copied() {
            None => ResolvedMeasurement::Unset,
            Some(DimensionValue::PhysicalMm(mm)) => ResolvedMeasurement::Physical { mm },
            Some(DimensionValue::PercentOfReference(percent)) => {
                let ref_mm = reference_id
                    .and_then(|id| self.size(id))
                    .and_then(|ref_entry| ref_entry.values.get(dimension_id.as_str()).copied())
                    .and_then(|v| match v {
                        DimensionValue::PhysicalMm(mm) => Some(mm),
                        DimensionValue::PercentOfReference(_) => None,
                    });
                match ref_mm {
                    Some(reference_mm) => ResolvedMeasurement::Calculated {
                        mm: reference_mm * percent / 100.0,
                        percent,
                        reference_mm,
                    },
                    None => ResolvedMeasurement::AwaitingReference { percent },
                }
            }
        }
    }

    fn awaiting_for_reference(&self, reference_id: Option<&SizeId>) -> Vec<(SizeId, DimensionId)> {
        let mut out = Vec::new();
        for entry in &self.sizes {
            for dim in &self.dimensions {
                if self
                    .resolve_entry_value(entry, &dim.id, reference_id)
                    .is_awaiting_reference()
                {
                    out.push((entry.id.clone(), dim.id.clone()));
                }
            }
        }
        out
    }

    fn allocate_size_id(&mut self) -> SizeId {
        loop {
            let candidate =
                SizeId::new(format!("{}:size-{}", self.id.as_str(), self.next_size_seq));
            self.next_size_seq = self.next_size_seq.saturating_add(1);
            if !self.sizes.iter().any(|s| s.id == candidate) {
                return candidate;
            }
        }
    }

    fn allocate_dimension_id(&mut self) -> DimensionId {
        loop {
            let candidate = DimensionId::new(format!("dimension-{}", self.next_dimension_seq));
            self.next_dimension_seq = self.next_dimension_seq.saturating_add(1);
            if !self.dimensions.iter().any(|d| d.id == candidate) {
                return candidate;
            }
        }
    }
}

/// Input line used to infer contextual production demand (TAM-04, U07).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DemandLine {
    pub garment_id: GarmentId,
    pub group_id: Option<SizeGroupId>,
    pub size_label: String,
    pub quantity: NonZeroU64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemandReviewReason {
    UnknownGarment,
    MissingOrUnknownGroup,
    UnknownSizeInGroup,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DemandStatus {
    Resolved { size_id: SizeId },
    NeedsReview(DemandReviewReason),
}

/// Aggregated demand grouped by garment, size group, and size label (TAM-04, U07).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DemandEntry {
    pub garment_id: GarmentId,
    pub group_id: Option<SizeGroupId>,
    pub size_label: String,
    pub line_count: usize,
    pub total_quantity: u64,
    pub status: DemandStatus,
}

/// One resolved dimension inside a graduation summary entry (MED-04).
#[derive(Clone, Debug, PartialEq)]
pub struct GraduationDimension {
    pub id: DimensionId,
    pub name: String,
    pub value: ResolvedMeasurement,
    pub in_display_unit: Option<f64>,
}

/// Contextual graduation summary for one demanded size of a garment (MED-04).
#[derive(Clone, Debug, PartialEq)]
pub struct GraduationSizeSummary {
    pub group_id: Option<SizeGroupId>,
    pub group_name: Option<String>,
    pub size_label: String,
    pub line_count: usize,
    pub total_quantity: u64,
    pub display_unit: Option<MeasurementUnit>,
    pub status: DemandStatus,
    pub dimensions: Vec<GraduationDimension>,
}

fn normalize_non_empty(raw: &str) -> Result<String, SizingError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SizingError::EmptyName);
    }
    Ok(trimmed.to_owned())
}

fn require_strict_non_empty(raw: &str, err: SizingError) -> Result<String, SizingError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed != raw {
        return Err(err);
    }
    Ok(raw.to_owned())
}

pub(crate) fn normalize_key(text: &str) -> String {
    text.nfd()
        .filter(|&character| !is_combining_mark(character))
        .flat_map(char::to_lowercase)
        .collect()
}
