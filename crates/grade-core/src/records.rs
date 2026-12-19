use std::num::NonZeroU64;

use crate::catalog::GarmentId;
use crate::sizing::{SizeGroupId, SizeId};

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RecordId(String);

impl RecordId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct VariationId(String);

impl VariationId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Project-scoped garment variation (for example, "Raglan" on a specific garment; LIS-04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Variation {
    pub id: VariationId,
    pub name: String,
}

/// One personalization record inside a project (LIS-01–04, IMP-03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProductionRecord {
    pub id: RecordId,
    pub garment_id: Option<GarmentId>,
    pub source_garment: Option<String>,
    pub group_id: Option<SizeGroupId>,
    pub source_group: Option<String>,
    pub size_id: Option<SizeId>,
    pub source_size: Option<String>,
    pub variation_id: Option<VariationId>,
    pub source_variation: Option<String>,
    pub name: Option<String>,
    /// Stored verbatim as text so leading zeros like `"07"` are never lost (LIS-01, G).
    pub number: Option<String>,
    /// `None` only when imported with a mapped quantity column whose cell was blank or invalid.
    pub quantity: Option<NonZeroU64>,
    pub source_quantity: Option<String>,
}

/// Explicit pending issue that prevents a record from being marked ready for production (LIS-02).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecordIssue {
    UnresolvedGarment,
    GarmentNotInProject,
    UnresolvedGroup,
    UnresolvedSize,
    UnresolvedVariation,
    InvalidOrMissingQuantity,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecordError {
    EmptyName,
    DuplicateVariationName,
    UnknownGarment,
    GarmentNotInProject,
    UnknownRecord,
    UnknownGroup,
    GroupNotInGarment,
    RecordMissingGarment,
    RecordMissingGroup,
    SizeNotInGroup,
    UnknownVariation,
    VariationNotInProjectGarment,
    InvalidQuantity,
}

/// Grouped bucket of unresolved records sharing the same source garment label (LIS-02).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UnresolvedGarmentBucket {
    pub source_label: String,
    pub record_ids: Vec<RecordId>,
    pub total_quantity: u64,
}

/// Explicit confirmation required before deleting a production record (LIS-01).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordDeletionConfirmation {
    pub(crate) record_id: RecordId,
}

impl RecordDeletionConfirmation {
    pub fn record_id(&self) -> &RecordId {
        &self.record_id
    }

    pub fn is_irreversible(&self) -> bool {
        true
    }

    pub fn cancel(self) {}
}

/// Explicit confirmation required before removing a project garment variation (LIS-04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VariationDeletionConfirmation {
    pub(crate) garment_id: GarmentId,
    pub(crate) variation_id: VariationId,
    pub(crate) variation_name: String,
    pub(crate) affected_record_count: usize,
}

impl VariationDeletionConfirmation {
    pub fn garment_id(&self) -> &GarmentId {
        &self.garment_id
    }

    pub fn variation_id(&self) -> &VariationId {
        &self.variation_id
    }

    pub fn variation_name(&self) -> &str {
        &self.variation_name
    }

    pub fn affected_record_count(&self) -> usize {
        self.affected_record_count
    }

    pub fn is_irreversible(&self) -> bool {
        true
    }

    pub fn cancel(self) {}
}

/// Explicit confirmation required before removing a garment from a project (LIS-03, U04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectGarmentRemovalConfirmation {
    pub(crate) garment_id: GarmentId,
    pub(crate) garment_name: String,
    pub(crate) affected_record_count: usize,
    pub(crate) variation_count: usize,
}

impl ProjectGarmentRemovalConfirmation {
    pub fn garment_id(&self) -> &GarmentId {
        &self.garment_id
    }

    pub fn garment_name(&self) -> &str {
        &self.garment_name
    }

    pub fn affected_record_count(&self) -> usize {
        self.affected_record_count
    }

    pub fn variation_count(&self) -> usize {
        self.variation_count
    }

    pub fn cancel(self) {}
}
