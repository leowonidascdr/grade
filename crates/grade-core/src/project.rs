use std::collections::HashMap;
use std::num::NonZeroU64;

use crate::catalog::{Catalog, CatalogError, GarmentId, SectionId};
use crate::import::{
    ColumnTarget, ImportConflictPolicy, ImportError, ImportOutcome, ImportSession,
};
use crate::parse_quantity;
use crate::records::{
    ProductionRecord, ProjectGarmentRemovalConfirmation, RecordDeletionConfirmation, RecordError,
    RecordId, RecordIssue, UnresolvedGarmentBucket, Variation, VariationDeletionConfirmation,
    VariationId,
};
use crate::sizing::{DemandEntry, DemandLine, SizeEntry, SizeGroupId, SizeId, normalize_key};

#[derive(Debug, Eq, PartialEq)]
pub struct MissingProjectName;

#[derive(Debug, Eq, PartialEq)]
pub enum GarmentSelectionError {
    UnknownGarment,
    AlreadyIncluded,
}

pub struct ProjectDraft {
    name: String,
    garments: Vec<GarmentId>,
}

impl ProjectDraft {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            garments: Vec::new(),
        }
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn garments(&self) -> &[GarmentId] {
        &self.garments
    }

    pub fn toggle_garment(
        &mut self,
        catalog: &Catalog,
        id: &GarmentId,
    ) -> Result<(), GarmentSelectionError> {
        if !catalog.contains_garment(id) {
            return Err(GarmentSelectionError::UnknownGarment);
        }
        if !self.remove_garment(id) {
            self.garments.push(id.clone());
        }
        Ok(())
    }

    pub fn remove_garment(&mut self, id: &GarmentId) -> bool {
        let previous_count = self.garments.len();
        self.garments.retain(|selected| selected != id);
        self.garments.len() != previous_count
    }

    /// Contextually creates a new garment in the shared catalog and selects it in the draft (CAT-04).
    ///
    /// # Errors
    ///
    /// Propagates [`CatalogError`] without mutating the draft if creation fails.
    pub fn create_garment_and_select(
        &mut self,
        catalog: &mut Catalog,
        parent: &SectionId,
        name: impl Into<String>,
    ) -> Result<GarmentId, CatalogError> {
        let id = catalog.create_garment(parent, name)?;
        self.garments.push(id.clone());
        Ok(id)
    }

    pub fn confirm(&self) -> Result<Project, MissingProjectName> {
        if self.name.trim().is_empty() {
            return Err(MissingProjectName);
        }
        Ok(Project {
            name: self.name.clone(),
            garments: self.garments.clone(),
            variations: HashMap::new(),
            records: Vec::new(),
            next_record_seq: 1,
            next_variation_seq: 1,
        })
    }
}

#[derive(Debug)]
pub struct Project {
    name: String,
    garments: Vec<GarmentId>,
    variations: HashMap<GarmentId, Vec<Variation>>,
    records: Vec<ProductionRecord>,
    next_record_seq: u64,
    next_variation_seq: u64,
}

impl Project {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn garments(&self) -> &[GarmentId] {
        &self.garments
    }

    pub fn records(&self) -> &[ProductionRecord] {
        &self.records
    }

    pub fn record(&self, id: &RecordId) -> Option<&ProductionRecord> {
        self.records.iter().find(|r| &r.id == id)
    }

    pub fn record_count(&self) -> usize {
        self.records.len()
    }

    /// Sums valid positive quantities across all project records, including pending ones (LIS-02).
    pub fn total_units(&self) -> u64 {
        self.records
            .iter()
            .filter_map(|r| r.quantity.map(NonZeroU64::get))
            .fold(0u64, u64::saturating_add)
    }

    pub fn add_garment(
        &mut self,
        catalog: &Catalog,
        id: &GarmentId,
    ) -> Result<(), GarmentSelectionError> {
        if !catalog.contains_garment(id) {
            return Err(GarmentSelectionError::UnknownGarment);
        }
        if self.garments.contains(id) {
            return Err(GarmentSelectionError::AlreadyIncluded);
        }
        self.garments.push(id.clone());
        Ok(())
    }

    /// Removes a garment from the project while preserving any records for reassociation (LIS-03).
    pub fn remove_garment(&mut self, id: &GarmentId) -> bool {
        let previous_count = self.garments.len();
        self.garments.retain(|selected| selected != id);
        if self.garments.len() == previous_count {
            return false;
        }
        self.detach_records_from_garment(None, id);
        self.variations.remove(id);
        true
    }

    /// Previews removing a garment from the project before confirmation (LIS-03, U04).
    ///
    /// # Errors
    ///
    /// Returns [`RecordError::GarmentNotInProject`] if the garment is not part of this project.
    pub fn request_remove_garment(
        &self,
        catalog: &Catalog,
        garment_id: &GarmentId,
    ) -> Result<ProjectGarmentRemovalConfirmation, RecordError> {
        if !self.garments.contains(garment_id) {
            return Err(RecordError::GarmentNotInProject);
        }
        let garment_name = catalog
            .garment(garment_id)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| garment_id.as_str().to_owned());
        let affected_record_count = self
            .records
            .iter()
            .filter(|r| r.garment_id.as_ref() == Some(garment_id))
            .count();
        let variation_count = self.variations_for(garment_id).len();
        Ok(ProjectGarmentRemovalConfirmation {
            garment_id: garment_id.clone(),
            garment_name,
            affected_record_count,
            variation_count,
        })
    }

    /// Removes a garment from the project while preserving its records for batch association (LIS-03, U04).
    ///
    /// # Errors
    ///
    /// Returns [`RecordError::GarmentNotInProject`] if the garment is no longer in the project.
    pub fn confirm_remove_garment(
        &mut self,
        catalog: &Catalog,
        confirmation: ProjectGarmentRemovalConfirmation,
    ) -> Result<usize, RecordError> {
        if !self.garments.contains(&confirmation.garment_id) {
            return Err(RecordError::GarmentNotInProject);
        }
        self.garments.retain(|g| g != &confirmation.garment_id);
        let detached = self.detach_records_from_garment(Some(catalog), &confirmation.garment_id);
        self.variations.remove(&confirmation.garment_id);
        Ok(detached)
    }

    /// Registers a project-scoped variation on one garment of the project (LIS-04, U05).
    ///
    /// # Errors
    ///
    /// Rejects garments outside the project, blank names, and duplicate variation names on that garment.
    pub fn add_variation(
        &mut self,
        garment_id: &GarmentId,
        name: impl Into<String>,
    ) -> Result<VariationId, RecordError> {
        if !self.garments.contains(garment_id) {
            return Err(RecordError::GarmentNotInProject);
        }
        let name = name.into().trim().to_owned();
        if name.is_empty() {
            return Err(RecordError::EmptyName);
        }
        let key = normalize_key(&name);
        if self
            .variations_for(garment_id)
            .iter()
            .any(|v| normalize_key(&v.name) == key)
        {
            return Err(RecordError::DuplicateVariationName);
        }
        let id = self.allocate_variation_id();
        self.variations
            .entry(garment_id.clone())
            .or_default()
            .push(Variation {
                id: id.clone(),
                name,
            });
        Ok(id)
    }

    pub fn variations_for(&self, garment_id: &GarmentId) -> &[Variation] {
        self.variations.get(garment_id).map_or(&[], Vec::as_slice)
    }

    /// Prepares removing a variation and reports how many records will need review (LIS-04).
    ///
    /// # Errors
    ///
    /// Rejects garments not in project or unknown variations.
    pub fn request_delete_variation(
        &self,
        garment_id: &GarmentId,
        variation_id: &VariationId,
    ) -> Result<VariationDeletionConfirmation, RecordError> {
        if !self.garments.contains(garment_id) {
            return Err(RecordError::GarmentNotInProject);
        }
        let variation = self
            .variations_for(garment_id)
            .iter()
            .find(|v| &v.id == variation_id)
            .ok_or(RecordError::UnknownVariation)?;
        let affected_record_count = self
            .records
            .iter()
            .filter(|r| r.variation_id.as_ref() == Some(variation_id))
            .count();
        Ok(VariationDeletionConfirmation {
            garment_id: garment_id.clone(),
            variation_id: variation.id.clone(),
            variation_name: variation.name.clone(),
            affected_record_count,
        })
    }

    /// Removes a variation and flags affected records for review preserving the removed name (LIS-04).
    ///
    /// # Errors
    ///
    /// Rejects if the garment or variation no longer exists.
    pub fn confirm_delete_variation(
        &mut self,
        confirmation: VariationDeletionConfirmation,
    ) -> Result<Variation, RecordError> {
        let list = self
            .variations
            .get_mut(&confirmation.garment_id)
            .ok_or(RecordError::UnknownVariation)?;
        let pos = list
            .iter()
            .position(|v| v.id == confirmation.variation_id)
            .ok_or(RecordError::UnknownVariation)?;
        let removed = list.remove(pos);
        for record in &mut self.records {
            if record.variation_id.as_ref() == Some(&removed.id) {
                record.variation_id = None;
                record.source_variation = Some(removed.name.clone());
            }
        }
        Ok(removed)
    }

    /// Appends a new record inheriting `garment_id` with default quantity 1 (LIS-01, U05).
    ///
    /// # Errors
    ///
    /// Rejects garments absent from the catalog or not yet added to the project.
    pub fn add_record(
        &mut self,
        catalog: &Catalog,
        garment_id: &GarmentId,
    ) -> Result<RecordId, RecordError> {
        let garment = catalog
            .garment(garment_id)
            .ok_or(RecordError::UnknownGarment)?;
        if !self.garments.contains(garment_id) {
            return Err(RecordError::GarmentNotInProject);
        }
        let id = self.allocate_record_id();
        self.records.push(ProductionRecord {
            id: id.clone(),
            garment_id: Some(garment_id.clone()),
            source_garment: Some(garment.name.clone()),
            group_id: None,
            source_group: None,
            size_id: None,
            source_size: None,
            variation_id: None,
            source_variation: None,
            name: None,
            number: None,
            quantity: NonZeroU64::new(1),
            source_quantity: None,
        });
        Ok(id)
    }

    pub fn set_record_name(
        &mut self,
        record_id: &RecordId,
        name: Option<String>,
    ) -> Result<(), RecordError> {
        let record = self.record_mut(record_id)?;
        record.name = name.and_then(|v| {
            let trimmed = v.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        Ok(())
    }

    pub fn set_record_number(
        &mut self,
        record_id: &RecordId,
        number: Option<String>,
    ) -> Result<(), RecordError> {
        let record = self.record_mut(record_id)?;
        record.number = number.and_then(|v| {
            let trimmed = v.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        });
        Ok(())
    }

    /// Validates and sets a positive integer quantity on a record (LIS-01).
    ///
    /// # Errors
    ///
    /// Rejects unknown records or zero/negative/non-integer strings.
    pub fn set_record_quantity(
        &mut self,
        record_id: &RecordId,
        raw: &str,
    ) -> Result<NonZeroU64, RecordError> {
        let qty = parse_quantity(raw.trim()).map_err(|_| RecordError::InvalidQuantity)?;
        let record = self.record_mut(record_id)?;
        record.quantity = Some(qty);
        record.source_quantity = None;
        Ok(qty)
    }

    /// Lists sizes currently available for a record based on its selected garment and group (LIS-01, U05).
    ///
    /// # Errors
    ///
    /// Rejects unknown records or records missing a valid garment or group.
    pub fn available_sizes_for_record<'a>(
        &self,
        catalog: &'a Catalog,
        record_id: &RecordId,
    ) -> Result<Vec<&'a SizeEntry>, RecordError> {
        let record = self.record(record_id).ok_or(RecordError::UnknownRecord)?;
        let garment_id = record
            .garment_id
            .as_ref()
            .ok_or(RecordError::RecordMissingGarment)?;
        let group_id = record
            .group_id
            .as_ref()
            .ok_or(RecordError::RecordMissingGroup)?;
        let group = catalog
            .size_group(garment_id, group_id)
            .ok_or(RecordError::GroupNotInGarment)?;
        Ok(group.sizes().iter().collect())
    }

    /// Sets the size group of a record; returns `true` when changing groups clears a previous size for review (LIS-01, U05).
    ///
    /// # Errors
    ///
    /// Rejects unknown records, missing garments, or groups that do not belong to the record's garment.
    pub fn set_record_group(
        &mut self,
        catalog: &Catalog,
        record_id: &RecordId,
        group_id: &SizeGroupId,
    ) -> Result<bool, RecordError> {
        let record = self.record(record_id).ok_or(RecordError::UnknownRecord)?;
        let garment_id = record
            .garment_id
            .clone()
            .ok_or(RecordError::RecordMissingGarment)?;
        let group = catalog
            .size_group(&garment_id, group_id)
            .ok_or(RecordError::GroupNotInGarment)?;
        let group_name = group.name.clone();
        let prev_size_label = record
            .group_id
            .as_ref()
            .zip(record.size_id.as_ref())
            .and_then(|(gid, sid)| {
                catalog
                    .size_group(&garment_id, gid)
                    .and_then(|g| g.size(sid))
                    .map(|s| s.label.clone())
            });

        let record = self.record_mut(record_id)?;
        let changed = record.group_id.as_ref() != Some(group_id);
        let cleared_previous_size = changed && record.size_id.is_some();
        record.group_id = Some(group_id.clone());
        record.source_group = Some(group_name);
        if cleared_previous_size {
            if let Some(label) = prev_size_label {
                record.source_size = Some(label);
            }
            record.size_id = None;
        }
        Ok(cleared_previous_size)
    }

    /// Assigns a size belonging to the record's active size group (LIS-01, U05).
    ///
    /// # Errors
    ///
    /// Rejects sizes that do not belong to the record's active group.
    pub fn set_record_size(
        &mut self,
        catalog: &Catalog,
        record_id: &RecordId,
        size_id: &SizeId,
    ) -> Result<(), RecordError> {
        let record = self.record(record_id).ok_or(RecordError::UnknownRecord)?;
        let garment_id = record
            .garment_id
            .as_ref()
            .ok_or(RecordError::RecordMissingGarment)?;
        let group_id = record
            .group_id
            .as_ref()
            .ok_or(RecordError::RecordMissingGroup)?;
        let group = catalog
            .size_group(garment_id, group_id)
            .ok_or(RecordError::GroupNotInGarment)?;
        let label = group
            .size(size_id)
            .ok_or(RecordError::SizeNotInGroup)?
            .label
            .clone();

        let record = self.record_mut(record_id)?;
        record.size_id = Some(size_id.clone());
        record.source_size = Some(label);
        Ok(())
    }

    /// Assigns or clears a project-scoped variation on a record (LIS-04, U05).
    ///
    /// # Errors
    ///
    /// Rejects variations not registered on the record's garment inside this project.
    pub fn set_record_variation(
        &mut self,
        record_id: &RecordId,
        variation_id: Option<&VariationId>,
    ) -> Result<(), RecordError> {
        let garment_id = self
            .record(record_id)
            .ok_or(RecordError::UnknownRecord)?
            .garment_id
            .clone();
        match variation_id {
            None => {
                let record = self.record_mut(record_id)?;
                record.variation_id = None;
                record.source_variation = None;
                Ok(())
            }
            Some(vid) => {
                let garment_id = garment_id.ok_or(RecordError::RecordMissingGarment)?;
                let var_name = self
                    .variations_for(&garment_id)
                    .iter()
                    .find(|v| &v.id == vid)
                    .ok_or(RecordError::VariationNotInProjectGarment)?
                    .name
                    .clone();
                let record = self.record_mut(record_id)?;
                record.variation_id = Some(vid.clone());
                record.source_variation = Some(var_name);
                Ok(())
            }
        }
    }

    /// Requests explicit confirmation before deleting a record (LIS-01).
    ///
    /// # Errors
    ///
    /// Returns [`RecordError::UnknownRecord`] if the record does not exist.
    pub fn request_delete_record(
        &self,
        record_id: &RecordId,
    ) -> Result<RecordDeletionConfirmation, RecordError> {
        if self.record(record_id).is_none() {
            return Err(RecordError::UnknownRecord);
        }
        Ok(RecordDeletionConfirmation {
            record_id: record_id.clone(),
        })
    }

    /// Permanently removes a previously confirmed record (LIS-01).
    ///
    /// # Errors
    ///
    /// Returns [`RecordError::UnknownRecord`] if the record no longer exists.
    pub fn confirm_delete_record(
        &mut self,
        confirmation: RecordDeletionConfirmation,
    ) -> Result<ProductionRecord, RecordError> {
        let pos = self
            .records
            .iter()
            .position(|r| r.id == confirmation.record_id)
            .ok_or(RecordError::UnknownRecord)?;
        Ok(self.records.remove(pos))
    }

    /// Lists all pending validation issues for one record (LIS-01, LIS-02, LIS-04, IMP-03).
    ///
    /// # Errors
    ///
    /// Returns [`RecordError::UnknownRecord`] if the record does not exist.
    pub fn record_issues(
        &self,
        catalog: &Catalog,
        record_id: &RecordId,
    ) -> Result<Vec<RecordIssue>, RecordError> {
        let record = self.record(record_id).ok_or(RecordError::UnknownRecord)?;
        Ok(self.compute_record_issues(catalog, record))
    }

    /// Returns `true` only when a record has zero pending issues (LIS-02).
    ///
    /// # Errors
    ///
    /// Returns [`RecordError::UnknownRecord`] if the record does not exist.
    pub fn is_record_ready(
        &self,
        catalog: &Catalog,
        record_id: &RecordId,
    ) -> Result<bool, RecordError> {
        Ok(self.record_issues(catalog, record_id)?.is_empty())
    }

    /// Groups records without a resolved garment by their source label for batch association (LIS-02).
    pub fn unresolved_garment_buckets(&self) -> Vec<UnresolvedGarmentBucket> {
        let mut buckets: Vec<UnresolvedGarmentBucket> = Vec::new();
        let mut idx_by_key: HashMap<String, usize> = HashMap::new();

        for record in &self.records {
            if record.garment_id.is_some() {
                continue;
            }
            let label = record
                .source_garment
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("(Sem vestimenta)");
            let key = normalize_key(label);
            let qty = record.quantity.map_or(0, NonZeroU64::get);
            if let Some(&idx) = idx_by_key.get(&key) {
                buckets[idx].record_ids.push(record.id.clone());
                buckets[idx].total_quantity = buckets[idx].total_quantity.saturating_add(qty);
            } else {
                let idx = buckets.len();
                idx_by_key.insert(key, idx);
                buckets.push(UnresolvedGarmentBucket {
                    source_label: label.to_owned(),
                    record_ids: vec![record.id.clone()],
                    total_quantity: qty,
                });
            }
        }
        buckets
    }

    /// Associates a batch of records to a project garment, preserving source values and clearing
    /// incompatible selections while re-resolving exact unambiguous matches (LIS-02, U04, G).
    ///
    /// # Errors
    ///
    /// Rejects unknown garments, garments not in the project, or unknown record IDs.
    pub fn associate_records_to_garment(
        &mut self,
        catalog: &Catalog,
        record_ids: &[RecordId],
        target_garment: &GarmentId,
    ) -> Result<usize, RecordError> {
        let garment = catalog
            .garment(target_garment)
            .ok_or(RecordError::UnknownGarment)?;
        if !self.garments.contains(target_garment) {
            return Err(RecordError::GarmentNotInProject);
        }
        for id in record_ids {
            if self.record(id).is_none() {
                return Err(RecordError::UnknownRecord);
            }
        }

        let variations = self.variations_for(target_garment).to_vec();
        let mut updated = 0usize;
        for id in record_ids {
            let record = self.record_mut(id)?;
            record.garment_id = Some(target_garment.clone());
            record.group_id = None;
            record.size_id = None;
            record.variation_id = None;

            if let Some(src_group) = record.source_group.as_deref() {
                let key = normalize_key(src_group.trim());
                if let Some(group) = garment
                    .size_groups
                    .iter()
                    .find(|g| normalize_key(&g.name) == key)
                {
                    record.group_id = Some(group.id.clone());
                    if let Some(src_size) = record.source_size.as_deref()
                        && let Some(size) = group.find_size_by_label(src_size)
                    {
                        record.size_id = Some(size.id.clone());
                    }
                }
            }

            if let Some(src_var) = record.source_variation.as_deref() {
                let key = normalize_key(src_var.trim());
                if let Some(var) = variations.iter().find(|v| normalize_key(&v.name) == key) {
                    record.variation_id = Some(var.id.clone());
                }
            }
            updated += 1;
        }
        Ok(updated)
    }

    /// Batch-assigns a size group to records belonging to the same garment and resolves matching sizes (G).
    ///
    /// # Errors
    ///
    /// Rejects unknown records, records missing a garment, or a group that does not belong to that garment.
    pub fn associate_records_to_group(
        &mut self,
        catalog: &Catalog,
        record_ids: &[RecordId],
        group_id: &SizeGroupId,
    ) -> Result<usize, RecordError> {
        for id in record_ids {
            let record = self.record(id).ok_or(RecordError::UnknownRecord)?;
            let garment_id = record
                .garment_id
                .as_ref()
                .ok_or(RecordError::RecordMissingGarment)?;
            if catalog.size_group(garment_id, group_id).is_none() {
                return Err(RecordError::GroupNotInGarment);
            }
        }

        let mut updated = 0usize;
        for id in record_ids {
            let garment_id = self
                .record(id)
                .ok_or(RecordError::UnknownRecord)?
                .garment_id
                .clone()
                .ok_or(RecordError::RecordMissingGarment)?;
            let group = catalog
                .size_group(&garment_id, group_id)
                .ok_or(RecordError::GroupNotInGarment)?;
            let group_name = group.name.clone();
            let resolved_size = self
                .record(id)
                .and_then(|r| r.source_size.as_deref())
                .and_then(|label| group.find_size_by_label(label))
                .map(|s| (s.id.clone(), s.label.clone()));

            let record = self.record_mut(id)?;
            record.group_id = Some(group_id.clone());
            record.source_group = Some(group_name);
            if let Some((sid, label)) = resolved_size {
                record.size_id = Some(sid);
                record.source_size = Some(label);
            } else {
                record.size_id = None;
            }
            updated += 1;
        }
        Ok(updated)
    }

    /// Applies a validated [`ImportSession`] into the project (IMP-03, U07, G).
    ///
    /// # Errors
    ///
    /// Validates mapping first and requires an explicit [`ImportConflictPolicy`] whenever
    /// the project already contains records.
    pub fn apply_import(
        &mut self,
        catalog: &Catalog,
        session: &ImportSession,
        policy: Option<ImportConflictPolicy>,
    ) -> Result<ImportOutcome, ImportError> {
        session.validate_mapping()?;
        if !self.records.is_empty() && policy.is_none() {
            return Err(ImportError::ExistingRecordsRequireDecision);
        }
        if policy == Some(ImportConflictPolicy::Cancel) {
            return Ok(ImportOutcome {
                imported_records: Vec::new(),
                added_project_garments: Vec::new(),
                records_needing_review: self
                    .records
                    .iter()
                    .filter(|r| !self.compute_record_issues(catalog, r).is_empty())
                    .count(),
                demand: self.infer_demand(catalog),
                cancelled: true,
            });
        }

        let col_name = session.column_for(ColumnTarget::Name);
        let col_number = session.column_for(ColumnTarget::Number);
        let col_garment = session.column_for(ColumnTarget::Garment);
        let col_group = session.column_for(ColumnTarget::Group);
        let col_size = session.column_for(ColumnTarget::Size);
        let col_variation = session.column_for(ColumnTarget::Variation);
        let col_quantity = session.column_for(ColumnTarget::Quantity);

        let mut added_project_garments = Vec::new();
        let mut staged_records = Vec::new();
        let mut next_seq = self.next_record_seq;

        let cell_text =
            |row: &[crate::import::SpreadsheetCell], idx: Option<usize>| -> Option<String> {
                let text = idx.and_then(|i| row.get(i))?.effective_text();
                (!text.is_empty()).then_some(text)
            };

        for row in session.active_rows() {
            let id = loop {
                let candidate = RecordId::new(format!("record-{next_seq}"));
                next_seq = next_seq.saturating_add(1);
                if !self.records.iter().any(|r| r.id == candidate)
                    && !staged_records
                        .iter()
                        .any(|r: &ProductionRecord| r.id == candidate)
                {
                    break candidate;
                }
            };

            let name = cell_text(row, col_name);
            let number = cell_text(row, col_number);
            let source_garment = cell_text(row, col_garment);
            let source_group = cell_text(row, col_group);
            let source_size = cell_text(row, col_size);
            let source_variation = cell_text(row, col_variation);

            let (quantity, source_quantity) = if let Some(qty_idx) = col_quantity {
                let raw = row
                    .get(qty_idx)
                    .map(crate::import::SpreadsheetCell::effective_text)
                    .unwrap_or_default();
                match parse_quantity(&raw) {
                    Ok(q) => (Some(q), None),
                    Err(_) => (None, Some(raw)),
                }
            } else {
                (NonZeroU64::new(1), None)
            };

            let garment_id = source_garment.as_deref().and_then(|label| {
                let matches = catalog.find_garments_by_name(label);
                (matches.len() == 1).then(|| matches[0].id.clone())
            });

            if let Some(ref gid) = garment_id
                && !self.garments.contains(gid)
                && !added_project_garments.contains(gid)
            {
                added_project_garments.push(gid.clone());
            }

            let group_id =
                garment_id
                    .as_ref()
                    .zip(source_group.as_deref())
                    .and_then(|(gid, grp_label)| {
                        let key = normalize_key(grp_label);
                        catalog
                            .garment(gid)?
                            .size_groups
                            .iter()
                            .find(|g| normalize_key(&g.name) == key)
                            .map(|g| g.id.clone())
                    });

            let size_id = garment_id
                .as_ref()
                .zip(group_id.as_ref())
                .zip(source_size.as_deref())
                .and_then(|((gid, grpid), sz_label)| {
                    catalog
                        .size_group(gid, grpid)?
                        .find_size_by_label(sz_label)
                        .map(|s| s.id.clone())
                });

            let variation_id = garment_id
                .as_ref()
                .zip(source_variation.as_deref())
                .and_then(|(gid, var_label)| {
                    let key = normalize_key(var_label);
                    self.variations_for(gid)
                        .iter()
                        .find(|v| normalize_key(&v.name) == key)
                        .map(|v| v.id.clone())
                });

            staged_records.push(ProductionRecord {
                id,
                garment_id,
                source_garment,
                group_id,
                source_group,
                size_id,
                source_size,
                variation_id,
                source_variation,
                name,
                number,
                quantity,
                source_quantity,
            });
        }

        if policy == Some(ImportConflictPolicy::Replace) {
            self.records.clear();
        }
        for gid in &added_project_garments {
            if !self.garments.contains(gid) {
                self.garments.push(gid.clone());
            }
        }
        self.next_record_seq = next_seq;
        let imported_records: Vec<_> = staged_records.iter().map(|r| r.id.clone()).collect();
        self.records.extend(staged_records);

        let records_needing_review = self
            .records
            .iter()
            .filter(|r| !self.compute_record_issues(catalog, r).is_empty())
            .count();
        let demand = self.infer_demand(catalog);

        Ok(ImportOutcome {
            imported_records,
            added_project_garments,
            records_needing_review,
            demand,
            cancelled: false,
        })
    }

    /// Converts project records with garment, size label, and valid quantity into contextual demand lines (TAM-04).
    pub fn demand_lines(&self) -> Vec<DemandLine> {
        self.records
            .iter()
            .filter_map(|r| {
                let garment_id = r.garment_id.clone()?;
                let quantity = r.quantity?;
                let size_label = r
                    .source_size
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())?
                    .to_owned();
                Some(DemandLine {
                    garment_id,
                    group_id: r.group_id.clone(),
                    size_label,
                    quantity,
                })
            })
            .collect()
    }

    /// Infers contextual production demand for this project against `catalog` (TAM-04, U07).
    pub fn infer_demand(&self, catalog: &Catalog) -> Vec<DemandEntry> {
        catalog.infer_demand(&self.demand_lines())
    }

    fn compute_record_issues(
        &self,
        catalog: &Catalog,
        record: &ProductionRecord,
    ) -> Vec<RecordIssue> {
        let mut issues = Vec::new();
        match record.garment_id.as_ref() {
            None => issues.push(RecordIssue::UnresolvedGarment),
            Some(gid) => {
                if !self.garments.contains(gid) {
                    issues.push(RecordIssue::GarmentNotInProject);
                }
                match record.group_id.as_ref() {
                    None => issues.push(RecordIssue::UnresolvedGroup),
                    Some(grpid) => match catalog.size_group(gid, grpid) {
                        None => issues.push(RecordIssue::UnresolvedGroup),
                        Some(group) => match record.size_id.as_ref() {
                            Some(sid) if group.size(sid).is_some() => {}
                            _ => issues.push(RecordIssue::UnresolvedSize),
                        },
                    },
                }
                let has_unresolved_variation = match (
                    record.variation_id.as_ref(),
                    record.source_variation.as_deref(),
                ) {
                    (Some(vid), _) => !self.variations_for(gid).iter().any(|v| &v.id == vid),
                    (None, Some(src)) => !src.trim().is_empty(),
                    (None, None) => false,
                };
                if has_unresolved_variation {
                    issues.push(RecordIssue::UnresolvedVariation);
                }
            }
        }
        if record.quantity.is_none() {
            issues.push(RecordIssue::InvalidOrMissingQuantity);
        }
        issues
    }

    fn detach_records_from_garment(
        &mut self,
        catalog: Option<&Catalog>,
        garment_id: &GarmentId,
    ) -> usize {
        let garment_name = catalog
            .and_then(|c| c.garment(garment_id))
            .map(|g| g.name.clone());
        let variations = self.variations_for(garment_id).to_vec();
        let mut detached = 0usize;

        for record in &mut self.records {
            if record.garment_id.as_ref() != Some(garment_id) {
                continue;
            }
            if record.source_garment.is_none() {
                record.source_garment = garment_name.clone();
            }
            if let Some(grpid) = record.group_id.as_ref()
                && let Some(group) = catalog.and_then(|c| c.size_group(garment_id, grpid))
            {
                record.source_group = Some(group.name.clone());
                if let Some(sid) = record.size_id.as_ref()
                    && let Some(size) = group.size(sid)
                {
                    record.source_size = Some(size.label.clone());
                }
            }
            if let Some(vid) = record.variation_id.as_ref()
                && let Some(var) = variations.iter().find(|v| &v.id == vid)
            {
                record.source_variation = Some(var.name.clone());
            }
            record.garment_id = None;
            record.group_id = None;
            record.size_id = None;
            record.variation_id = None;
            detached += 1;
        }
        detached
    }

    fn record_mut(&mut self, id: &RecordId) -> Result<&mut ProductionRecord, RecordError> {
        self.records
            .iter_mut()
            .find(|r| &r.id == id)
            .ok_or(RecordError::UnknownRecord)
    }

    fn allocate_record_id(&mut self) -> RecordId {
        loop {
            let candidate = RecordId::new(format!("record-{}", self.next_record_seq));
            self.next_record_seq = self.next_record_seq.saturating_add(1);
            if !self.records.iter().any(|r| r.id == candidate) {
                return candidate;
            }
        }
    }

    fn allocate_variation_id(&mut self) -> VariationId {
        loop {
            let candidate = VariationId::new(format!("variation-{}", self.next_variation_seq));
            self.next_variation_seq = self.next_variation_seq.saturating_add(1);
            let exists = self
                .variations
                .values()
                .any(|list| list.iter().any(|v| v.id == candidate));
            if !exists {
                return candidate;
            }
        }
    }
}
