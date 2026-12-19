use std::collections::{HashMap, HashSet};
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};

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
use crate::sizing::{
    DemandEntry, DemandLine, DemandReviewReason, DemandStatus, SizeEntry, SizeGroupId, SizeId,
    normalize_key,
};

static NEXT_PROJECT_SEQ: AtomicU64 = AtomicU64::new(1);

/// Stable identity of a saved project preserved across renames and switches (PRJ-01).
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct ProjectId(String);

impl ProjectId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MissingProjectName;

/// Explicit errors for in-memory project space operations (PRJ-01–04).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectError {
    EmptyName,
    UnknownProject,
    DuplicateProjectId,
    NoActiveProject,
    StaleIssue,
    InvalidSnapshot,
}

impl From<MissingProjectName> for ProjectError {
    fn from(_: MissingProjectName) -> Self {
        Self::EmptyName
    }
}

/// Optional vector editor preference recorded without starting an automation session (PRJ-02, PLG-01).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum EditorPreference {
    TraceDraw,
    CorelDraw,
    AdobeIllustrator,
}

/// Optional project metadata captured at creation or edited later (PRJ-02).
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ProjectMetadata {
    client_reference: Option<String>,
    description: Option<String>,
    editor_preference: Option<EditorPreference>,
}

impl ProjectMetadata {
    pub fn client_reference(&self) -> Option<&str> {
        self.client_reference.as_deref()
    }

    pub fn set_client_reference(&mut self, value: Option<&str>) {
        self.client_reference = normalize_optional_text(value);
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub fn set_description(&mut self, value: Option<&str>) {
        self.description = normalize_optional_text(value);
    }

    pub fn editor_preference(&self) -> Option<EditorPreference> {
        self.editor_preference
    }

    pub fn set_editor_preference(&mut self, preference: Option<EditorPreference>) {
        self.editor_preference = preference;
    }
}

/// Stages in the project navigation map (PRJ-03, PRJ-04).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ProjectStage {
    Projects,
    Catalog,
    SizesAndGroups,
    List,
    Import,
    ColumnMapping,
    RecordReview,
    Diagnostics,
    Summary,
    PiecesAndSizes,
    ModelsAndBindings,
    CoverageAndCrop,
    SmartAreas,
    Personalization,
    Preview,
    Preflight,
    ProductionOutput,
}

impl ProjectStage {
    /// Returns `true` when this technical stage depends on at least one record with a size label (PRJ-03).
    pub fn requires_sized_record(self) -> bool {
        matches!(
            self,
            Self::PiecesAndSizes
                | Self::ModelsAndBindings
                | Self::CoverageAndCrop
                | Self::SmartAreas
                | Self::Personalization
                | Self::Preview
                | Self::Preflight
                | Self::ProductionOutput
        )
    }

    /// Returns `true` when opening this stage requires an active project.
    pub fn requires_active_project(self) -> bool {
        !matches!(
            self,
            Self::Projects | Self::Catalog | Self::SizesAndGroups | Self::Diagnostics
        )
    }
}

/// Reason a requested navigation destination was redirected (PRJ-03).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NavigationRedirectReason {
    RequiresRecordWithSize,
}

/// Explicit result of navigating within the project screen map (PRJ-03, PRJ-04).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NavigationOutcome {
    pub requested: ProjectStage,
    pub destination: ProjectStage,
    pub redirect_reason: Option<NavigationRedirectReason>,
}

impl NavigationOutcome {
    pub fn was_redirected(self) -> bool {
        self.redirect_reason.is_some()
    }
}

/// Aggregated size entry identified across project records (PRJ-04, TAM-04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct IdentifiedSizeSummary {
    pub garment_id: Option<GarmentId>,
    pub group_id: Option<SizeGroupId>,
    pub size_label: String,
    pub record_count: usize,
    pub total_units: u64,
    pub status: DemandStatus,
}

/// One pending validation issue on a record paired with its review origin stage (PRJ-04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PendingRecordIssue {
    pub issue: RecordIssue,
    pub destination: ProjectStage,
}

impl PendingRecordIssue {
    pub(crate) fn new(catalog: &Catalog, record: &ProductionRecord, issue: RecordIssue) -> Self {
        Self {
            destination: review_destination_for_issue(catalog, record, &issue),
            issue,
        }
    }
}

/// Per-record pending entry linking a record to the origin of each of its issues (PRJ-04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordPendingReview {
    pub record_id: RecordId,
    pub garment_id: Option<GarmentId>,
    pub group_id: Option<SizeGroupId>,
    pub issues: Vec<PendingRecordIssue>,
}

impl RecordPendingReview {
    /// Returns the origin stage of the first pending issue on this record.
    pub fn primary_destination(&self) -> ProjectStage {
        self.issues
            .first()
            .map_or(ProjectStage::RecordReview, |item| item.destination)
    }

    pub fn contains_issue(&self, issue: &RecordIssue) -> bool {
        self.issues.iter().any(|item| &item.issue == issue)
    }

    pub fn destination_for(&self, issue: &RecordIssue) -> Option<ProjectStage> {
        self.issues
            .iter()
            .find(|item| &item.issue == issue)
            .map(|item| item.destination)
    }
}

/// Dynamic project overview with safe totals, identified sizes, and per-record review links (PRJ-04).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectSummary {
    pub project_id: ProjectId,
    pub project_name: String,
    pub garment_count: usize,
    pub record_count: usize,
    pub ready_record_count: usize,
    pub pending_record_count: usize,
    pub total_units: u64,
    pub ready_units: u64,
    pub pending_units: u64,
    pub technical_context_unlocked: bool,
    pub identified_sizes: Vec<IdentifiedSizeSummary>,
    pub pending_records: Vec<RecordPendingReview>,
}

impl ProjectSummary {
    pub fn has_pending_issues(&self) -> bool {
        !self.pending_records.is_empty()
    }

    pub fn pending_issue_count(&self) -> usize {
        self.pending_records
            .iter()
            .map(|entry| entry.issues.len())
            .fold(0usize, usize::saturating_add)
    }

    pub fn pending_record(&self, record_id: &RecordId) -> Option<&RecordPendingReview> {
        self.pending_records
            .iter()
            .find(|entry| &entry.record_id == record_id)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GarmentSelectionError {
    UnknownGarment,
    AlreadyIncluded,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProjectDraft {
    name: String,
    metadata: ProjectMetadata,
    garments: Vec<GarmentId>,
}

impl ProjectDraft {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            metadata: ProjectMetadata::default(),
            garments: Vec::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn set_name(&mut self, name: impl Into<String>) {
        self.name = name.into();
    }

    pub fn client_reference(&self) -> Option<&str> {
        self.metadata.client_reference()
    }

    pub fn set_client_reference(&mut self, value: Option<&str>) {
        self.metadata.set_client_reference(value);
    }

    pub fn description(&self) -> Option<&str> {
        self.metadata.description()
    }

    pub fn set_description(&mut self, value: Option<&str>) {
        self.metadata.set_description(value);
    }

    pub fn editor_preference(&self) -> Option<EditorPreference> {
        self.metadata.editor_preference()
    }

    pub fn set_editor_preference(&mut self, preference: Option<EditorPreference>) {
        self.metadata.set_editor_preference(preference);
    }

    pub fn metadata(&self) -> &ProjectMetadata {
        &self.metadata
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
        let name = normalize_project_name(&self.name)?;
        Ok(Project {
            artwork: HashMap::new(),
            id: next_project_id(),
            name,
            metadata: self.metadata.clone(),
            garments: self.garments.clone(),
            variations: HashMap::new(),
            records: Vec::new(),
            next_record_seq: 1,
            next_variation_seq: 1,
        })
    }
}

/// In-memory space managing projects, name search, switching, renaming, and navigation (PRJ-01–04).
#[derive(Debug)]
pub struct ProjectSpace {
    projects: Vec<Project>,
    active_project_id: Option<ProjectId>,
    active_stage: ProjectStage,
}

impl Default for ProjectSpace {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectSpace {
    pub fn new() -> Self {
        Self {
            projects: Vec::new(),
            active_project_id: None,
            active_stage: ProjectStage::Projects,
        }
    }

    pub fn projects(&self) -> &[Project] {
        &self.projects
    }

    pub fn project(&self, id: &ProjectId) -> Option<&Project> {
        self.projects.iter().find(|p| &p.id == id)
    }

    pub fn project_mut(&mut self, id: &ProjectId) -> Option<&mut Project> {
        self.projects.iter_mut().find(|p| &p.id == id)
    }

    pub fn active_project_id(&self) -> Option<&ProjectId> {
        self.active_project_id.as_ref()
    }

    pub fn active_project(&self) -> Option<&Project> {
        let id = self.active_project_id.as_ref()?;
        self.project(id)
    }

    pub fn active_project_mut(&mut self) -> Option<&mut Project> {
        let id = self.active_project_id.clone()?;
        self.project_mut(&id)
    }

    pub fn active_stage(&self) -> ProjectStage {
        self.active_stage
    }

    /// Creates a project from `draft`, activates it, and opens the list entry stage (PRJ-02).
    ///
    /// # Errors
    ///
    /// Returns [`MissingProjectName`] when the draft name is blank, preserving draft and space.
    pub fn create_project(
        &mut self,
        draft: &ProjectDraft,
    ) -> Result<ProjectId, MissingProjectName> {
        let project = draft.confirm()?;
        let id = project.id.clone();
        self.projects.push(project);
        self.active_project_id = Some(id.clone());
        self.active_stage = ProjectStage::List;
        Ok(id)
    }

    /// Registers an existing standalone [`Project`] without changing the active project.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectError::DuplicateProjectId`] if a project with the same ID already exists.
    pub fn insert_project(&mut self, project: Project) -> Result<ProjectId, ProjectError> {
        if self.projects.iter().any(|p| p.id == project.id) {
            return Err(ProjectError::DuplicateProjectId);
        }
        let id = project.id.clone();
        self.projects.push(project);
        Ok(id)
    }

    /// Filters saved projects by partial name, ignoring case, diacritics, and term order (PRJ-01).
    ///
    /// A blank query returns all saved projects in insertion order.
    pub fn search_projects(&self, query: &str) -> Vec<&Project> {
        let normalized_query = normalize_key(query);
        let terms: Vec<_> = normalized_query.split_whitespace().collect();
        self.projects
            .iter()
            .filter(|project| {
                if terms.is_empty() {
                    return true;
                }
                let name = normalize_key(&project.name);
                terms.iter().all(|term| name.contains(term))
            })
            .collect()
    }

    /// Switches to a saved project, restoring its list and context on the list stage (PRJ-01).
    ///
    /// # Errors
    ///
    /// Returns [`ProjectError::UnknownProject`] without changing active project or stage.
    pub fn open_project(&mut self, id: &ProjectId) -> Result<&Project, ProjectError> {
        let index = self
            .projects
            .iter()
            .position(|p| &p.id == id)
            .ok_or(ProjectError::UnknownProject)?;
        self.active_project_id = Some(id.clone());
        self.active_stage = ProjectStage::List;
        Ok(&self.projects[index])
    }

    /// Renames a saved project while keeping its identity, records, and settings (PRJ-01).
    ///
    /// # Errors
    ///
    /// Returns [`ProjectError::UnknownProject`] or [`ProjectError::EmptyName`].
    pub fn rename_project(
        &mut self,
        id: &ProjectId,
        new_name: impl Into<String>,
    ) -> Result<(), ProjectError> {
        let Some(project) = self.project_mut(id) else {
            return Err(ProjectError::UnknownProject);
        };
        project.rename(new_name)?;
        Ok(())
    }

    /// Renames the active project while keeping its identity, records, and settings (PRJ-01).
    ///
    /// # Errors
    ///
    /// Returns [`ProjectError::NoActiveProject`] or [`ProjectError::EmptyName`].
    pub fn rename_active_project(
        &mut self,
        new_name: impl Into<String>,
    ) -> Result<(), ProjectError> {
        let Some(id) = self.active_project_id.clone() else {
            return Err(ProjectError::NoActiveProject);
        };
        self.rename_project(&id, new_name)
    }

    /// Navigates in the screen map respecting PRJ-03 entry rules without resolving issues (PRJ-03, PRJ-04).
    ///
    /// # Errors
    ///
    /// Returns [`ProjectError::NoActiveProject`] when a project-scoped stage has no open project.
    pub fn navigate_to(&mut self, stage: ProjectStage) -> Result<NavigationOutcome, ProjectError> {
        if let Some(project) = self.active_project() {
            let outcome = project.navigate_to(stage);
            self.active_stage = outcome.destination;
            return Ok(outcome);
        }
        if stage.requires_active_project() {
            return Err(ProjectError::NoActiveProject);
        }
        let outcome = NavigationOutcome {
            requested: stage,
            destination: stage,
            redirect_reason: None,
        };
        self.active_stage = outcome.destination;
        Ok(outcome)
    }

    /// Opens the current correction stage and returns the precise record to focus.
    /// A link from an obsolete summary cannot select a row in another project.
    pub fn open_issue(
        &mut self,
        catalog: &Catalog,
        project_id: &ProjectId,
        record_id: &RecordId,
        issue: &RecordIssue,
    ) -> Result<&ProductionRecord, ProjectError> {
        if self.active_project_id.as_ref() != Some(project_id) {
            return Err(ProjectError::StaleIssue);
        }
        let project = self
            .projects
            .iter()
            .find(|p| &p.id == project_id)
            .ok_or(ProjectError::UnknownProject)?;
        let record = project.record(record_id).ok_or(ProjectError::StaleIssue)?;
        if !project
            .compute_record_issues(catalog, record)
            .contains(issue)
        {
            return Err(ProjectError::StaleIssue);
        }
        self.active_stage = project
            .navigate_to(review_destination_for_issue(catalog, record, issue))
            .destination;
        Ok(record)
    }

    /// Computes the dynamic summary for the currently active project (PRJ-04).
    ///
    /// # Errors
    ///
    /// Returns [`ProjectError::NoActiveProject`] when no project is currently open.
    pub fn active_project_summary(
        &self,
        catalog: &Catalog,
    ) -> Result<ProjectSummary, ProjectError> {
        let Some(project) = self.active_project() else {
            return Err(ProjectError::NoActiveProject);
        };
        Ok(project.summary(catalog))
    }
}

/// Pure serializable snapshot of one [`Project`] (D01, PRJ-01–04, LIS-01–04, MOD-01–04).
#[derive(Clone, Debug, PartialEq)]
pub struct ProjectSnapshot {
    pub id: ProjectId,
    pub name: String,
    pub metadata: ProjectMetadata,
    pub garments: Vec<GarmentId>,
    pub variations: Vec<(GarmentId, Vec<Variation>)>,
    pub records: Vec<ProductionRecord>,
    pub artwork: Vec<(GarmentId, crate::art::ArtworkSnapshot)>,
    pub next_record_seq: u64,
    pub next_variation_seq: u64,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub(crate) artwork: HashMap<GarmentId, crate::art::Artwork>,
    id: ProjectId,
    name: String,
    metadata: ProjectMetadata,
    garments: Vec<GarmentId>,
    variations: HashMap<GarmentId, Vec<Variation>>,
    records: Vec<ProductionRecord>,
    next_record_seq: u64,
    next_variation_seq: u64,
}

impl Project {
    pub fn id(&self) -> &ProjectId {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn client_reference(&self) -> Option<&str> {
        self.metadata.client_reference()
    }

    pub fn set_client_reference(&mut self, value: Option<&str>) {
        self.metadata.set_client_reference(value);
    }

    pub fn description(&self) -> Option<&str> {
        self.metadata.description()
    }

    pub fn set_description(&mut self, value: Option<&str>) {
        self.metadata.set_description(value);
    }

    pub fn editor_preference(&self) -> Option<EditorPreference> {
        self.metadata.editor_preference()
    }

    pub fn set_editor_preference(&mut self, preference: Option<EditorPreference>) {
        self.metadata.set_editor_preference(preference);
    }

    pub fn metadata(&self) -> &ProjectMetadata {
        &self.metadata
    }

    /// Captures a complete, deterministic snapshot of this project for persistence (`D01`).
    pub fn snapshot(&self) -> ProjectSnapshot {
        let mut variations = Vec::new();
        for garment_id in &self.garments {
            if let Some(list) = self.variations.get(garment_id)
                && !list.is_empty()
            {
                variations.push((garment_id.clone(), list.clone()));
            }
        }
        let mut artwork = Vec::new();
        for garment_id in &self.garments {
            if let Some(art) = self.artwork.get(garment_id) {
                artwork.push((garment_id.clone(), art.snapshot()));
            }
        }
        ProjectSnapshot {
            id: self.id.clone(),
            name: self.name.clone(),
            metadata: self.metadata.clone(),
            garments: self.garments.clone(),
            variations,
            records: self.records.clone(),
            artwork,
            next_record_seq: self.next_record_seq,
            next_variation_seq: self.next_variation_seq,
        }
    }

    /// Reconstructs a [`Project`] from a persisted snapshot after verifying every invariant (`D01`).
    ///
    /// Global sequence allocators (`NEXT_PROJECT_SEQ`, piece IDs) are only advanced after full
    /// validation succeeds so corrupted snapshots can never pollute live state.
    pub fn restore(snapshot: ProjectSnapshot) -> Result<Self, ProjectError> {
        if !is_strict_id(snapshot.id.as_str()) {
            return Err(ProjectError::InvalidSnapshot);
        }
        let project_seq_floor = match snapshot.id.as_str().strip_prefix("project-") {
            Some(rest) if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) => {
                let parsed = rest
                    .parse::<u64>()
                    .map_err(|_| ProjectError::InvalidSnapshot)?;
                let next = parsed.checked_add(1).ok_or(ProjectError::InvalidSnapshot)?;
                Some(next)
            }
            _ => None,
        };

        let trimmed_name = snapshot.name.trim();
        if trimmed_name.is_empty() || trimmed_name != snapshot.name {
            return Err(ProjectError::InvalidSnapshot);
        }
        if let Some(client) = snapshot.metadata.client_reference()
            && (client.trim().is_empty() || client.trim() != client)
        {
            return Err(ProjectError::InvalidSnapshot);
        }
        if let Some(desc) = snapshot.metadata.description()
            && (desc.trim().is_empty() || desc.trim() != desc)
        {
            return Err(ProjectError::InvalidSnapshot);
        }
        if snapshot.next_record_seq == 0
            || snapshot.next_record_seq == u64::MAX
            || snapshot.next_variation_seq == 0
            || snapshot.next_variation_seq == u64::MAX
        {
            return Err(ProjectError::InvalidSnapshot);
        }

        let mut garment_set = HashSet::with_capacity(snapshot.garments.len());
        for garment_id in &snapshot.garments {
            if !is_strict_id(garment_id.as_str()) || !garment_set.insert(garment_id.clone()) {
                return Err(ProjectError::InvalidSnapshot);
            }
        }

        let mut variations = HashMap::with_capacity(snapshot.variations.len());
        let mut seen_var_garments = HashSet::with_capacity(snapshot.variations.len());
        let mut seen_variation_ids = HashSet::new();
        for (garment_id, list) in snapshot.variations {
            if !garment_set.contains(&garment_id)
                || !seen_var_garments.insert(garment_id.clone())
                || list.is_empty()
            {
                return Err(ProjectError::InvalidSnapshot);
            }
            let mut seen_names = HashSet::new();
            for var in &list {
                if !is_strict_id(var.id.as_str()) || !seen_variation_ids.insert(var.id.clone()) {
                    return Err(ProjectError::InvalidSnapshot);
                }
                if let Some(rest) = var.id.as_str().strip_prefix("variation-")
                    && !rest.is_empty()
                    && rest.bytes().all(|b| b.is_ascii_digit())
                {
                    let seq = rest
                        .parse::<u64>()
                        .map_err(|_| ProjectError::InvalidSnapshot)?;
                    if snapshot.next_variation_seq <= seq {
                        return Err(ProjectError::InvalidSnapshot);
                    }
                }
                let vname = var.name.trim();
                if vname.is_empty() || vname != var.name || !seen_names.insert(normalize_key(vname))
                {
                    return Err(ProjectError::InvalidSnapshot);
                }
            }
            variations.insert(garment_id, list);
        }

        let mut seen_record_ids = HashSet::with_capacity(snapshot.records.len());
        for record in &snapshot.records {
            if !is_strict_id(record.id.as_str()) || !seen_record_ids.insert(record.id.clone()) {
                return Err(ProjectError::InvalidSnapshot);
            }
            if let Some(rest) = record.id.as_str().strip_prefix("record-")
                && !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
            {
                let seq = rest
                    .parse::<u64>()
                    .map_err(|_| ProjectError::InvalidSnapshot)?;
                if snapshot.next_record_seq <= seq {
                    return Err(ProjectError::InvalidSnapshot);
                }
            }
            if let Some(gid) = &record.garment_id
                && !is_strict_id(gid.as_str())
            {
                return Err(ProjectError::InvalidSnapshot);
            }
            if let Some(grpid) = &record.group_id
                && !is_strict_id(grpid.as_str())
            {
                return Err(ProjectError::InvalidSnapshot);
            }
            if let Some(sid) = &record.size_id
                && !is_strict_id(sid.as_str())
            {
                return Err(ProjectError::InvalidSnapshot);
            }
            if let Some(vid) = &record.variation_id
                && !is_strict_id(vid.as_str())
            {
                return Err(ProjectError::InvalidSnapshot);
            }
            // Structural hierarchy invariants: size_id => group_id => garment_id,
            // and variation_id => garment_id with matching project variation.
            if record.garment_id.is_none()
                && (record.group_id.is_some()
                    || record.size_id.is_some()
                    || record.variation_id.is_some())
            {
                return Err(ProjectError::InvalidSnapshot);
            }
            if record.group_id.is_none() && record.size_id.is_some() {
                return Err(ProjectError::InvalidSnapshot);
            }
            if let Some(vid) = &record.variation_id {
                let Some(gid) = &record.garment_id else {
                    return Err(ProjectError::InvalidSnapshot);
                };
                let valid_variation = variations
                    .get(gid)
                    .is_some_and(|list| list.iter().any(|v| &v.id == vid));
                if !valid_variation {
                    return Err(ProjectError::InvalidSnapshot);
                }
            }
            if record.quantity.is_some() && record.source_quantity.is_some() {
                return Err(ProjectError::InvalidSnapshot);
            }
            if let Some(name) = &record.name
                && (name.trim().is_empty() || name.trim() != name)
            {
                return Err(ProjectError::InvalidSnapshot);
            }
            if let Some(number) = &record.number
                && (number.trim().is_empty() || number.trim() != number)
            {
                return Err(ProjectError::InvalidSnapshot);
            }
        }

        let mut artwork = HashMap::with_capacity(snapshot.artwork.len());
        let mut max_piece_id = 0usize;
        for (garment_id, art_snap) in snapshot.artwork {
            if !garment_set.contains(&garment_id) || artwork.contains_key(&garment_id) {
                return Err(ProjectError::InvalidSnapshot);
            }
            let restored_art = crate::art::Artwork::restore_without_advancing(art_snap)
                .map_err(|_| ProjectError::InvalidSnapshot)?;
            for piece in restored_art.pieces() {
                max_piece_id = max_piece_id.max(piece.id().raw());
            }
            artwork.insert(garment_id, restored_art);
        }

        // Validation succeeded completely: now advance global sequence floors safely.
        crate::art::advance_piece_id_floor(max_piece_id);
        if let Some(floor) = project_seq_floor {
            NEXT_PROJECT_SEQ.fetch_max(floor, Ordering::Relaxed);
        }

        Ok(Self {
            artwork,
            id: snapshot.id,
            name: snapshot.name,
            metadata: snapshot.metadata,
            garments: snapshot.garments,
            variations,
            records: snapshot.records,
            next_record_seq: snapshot.next_record_seq,
            next_variation_seq: snapshot.next_variation_seq,
        })
    }

    /// Returns the deduplicated, deterministically ordered set of model revisions currently
    /// referenced by active garments in this project (`D01` Option 1 guard).
    pub fn referenced_model_revisions(&self) -> Vec<crate::art::Revision> {
        let mut revisions: Vec<crate::art::Revision> = self
            .garments
            .iter()
            .filter_map(|g| self.artwork(g).and_then(|a| a.revision()).cloned())
            .collect();
        revisions.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.version.cmp(&b.version)));
        revisions.dedup();
        revisions
    }

    /// Renames the project while keeping its identity, records, and settings intact (PRJ-01).
    ///
    /// # Errors
    ///
    /// Returns [`MissingProjectName`] when `new_name` is blank, keeping the current name unchanged.
    pub fn rename(&mut self, new_name: impl Into<String>) -> Result<(), MissingProjectName> {
        let name = normalize_project_name(&new_name.into())?;
        self.name = name;
        Ok(())
    }

    /// Returns `true` when at least one record has a filled size label, unlocking technical stages (PRJ-03).
    ///
    /// Unlocking technical navigation does not validate records or authorize production.
    pub fn has_sized_records(&self) -> bool {
        self.records.iter().any(record_has_size_label)
    }

    /// Returns `true` when `stage` can be opened directly in the current project state (PRJ-03).
    pub fn can_access_stage(&self, stage: ProjectStage) -> bool {
        !stage.requires_sized_record() || self.has_sized_records()
    }

    /// Resolves navigation to `stage`, redirecting list-dependent technical stages back to `List` (PRJ-03, PRJ-04).
    ///
    /// Navigation never resolves pending record issues.
    pub fn navigate_to(&self, stage: ProjectStage) -> NavigationOutcome {
        if stage.requires_sized_record() && !self.has_sized_records() {
            NavigationOutcome {
                requested: stage,
                destination: ProjectStage::List,
                redirect_reason: Some(NavigationRedirectReason::RequiresRecordWithSize),
            }
        } else {
            NavigationOutcome {
                requested: stage,
                destination: stage,
                redirect_reason: None,
            }
        }
    }

    /// Computes a dynamic project overview in a single linear pass over project records (PRJ-04).
    ///
    /// Calls [`Self::compute_record_issues`] directly per record to avoid quadratic lookups and
    /// accumulates unit counts with saturating arithmetic so totals never overflow.
    pub fn summary(&self, catalog: &Catalog) -> ProjectSummary {
        let mut ready_record_count = 0usize;
        let mut pending_record_count = 0usize;
        let mut total_units = 0u64;
        let mut ready_units = 0u64;
        let mut pending_units = 0u64;
        let mut technical_context_unlocked = false;
        let mut identified_sizes: Vec<IdentifiedSizeSummary> = Vec::new();
        let mut size_index: HashMap<IdentifiedSizeKey, usize> = HashMap::new();
        let mut pending_records = Vec::new();

        for record in &self.records {
            let qty = record.quantity.map_or(0, NonZeroU64::get);
            total_units = total_units.saturating_add(qty);
            if record_has_size_label(record) {
                technical_context_unlocked = true;
            }

            if let Some((display_label, status)) = resolve_summary_size(catalog, record) {
                let key = IdentifiedSizeKey {
                    garment_id: record.garment_id.clone(),
                    group_id: record.group_id.clone(),
                    normalized_size: normalize_key(&display_label),
                };
                if let Some(&idx) = size_index.get(&key) {
                    let entry = &mut identified_sizes[idx];
                    entry.record_count = entry.record_count.saturating_add(1);
                    entry.total_units = entry.total_units.saturating_add(qty);
                } else {
                    let idx = identified_sizes.len();
                    size_index.insert(key, idx);
                    identified_sizes.push(IdentifiedSizeSummary {
                        garment_id: record.garment_id.clone(),
                        group_id: record.group_id.clone(),
                        size_label: display_label,
                        record_count: 1,
                        total_units: qty,
                        status,
                    });
                }
            }

            let issues = self.compute_record_issues(catalog, record);
            if issues.is_empty() {
                ready_record_count += 1;
                ready_units = ready_units.saturating_add(qty);
            } else {
                pending_record_count += 1;
                pending_units = pending_units.saturating_add(qty);
                let pending_issues = issues
                    .into_iter()
                    .map(|issue| PendingRecordIssue::new(catalog, record, issue))
                    .collect();
                pending_records.push(RecordPendingReview {
                    record_id: record.id.clone(),
                    garment_id: record.garment_id.clone(),
                    group_id: record.group_id.clone(),
                    issues: pending_issues,
                });
            }
        }

        ProjectSummary {
            project_id: self.id.clone(),
            project_name: self.name.clone(),
            garment_count: self.garments.len(),
            record_count: self.records.len(),
            ready_record_count,
            pending_record_count,
            total_units,
            ready_units,
            pending_units,
            technical_context_unlocked,
            identified_sizes,
            pending_records,
        }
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

            resolve_import_size(&garment.size_groups, record);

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
                .and_then(|label| group.imported_size(label))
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

        let (staged_records, added_project_garments, next_seq) =
            self.stage_import(catalog, session)?;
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

    /// Previews duplicate candidates without applying changes (IMP-04).
    /// D06 provisional rule: compare personalization and context, ignoring quantity.
    /// No match is inferred from size alone. Resolved IDs and raw labels stay distinct.
    pub fn suspected_duplicates(
        &self,
        catalog: &Catalog,
        session: &ImportSession,
        policy: ImportConflictPolicy,
    ) -> Result<Vec<crate::import::DuplicateSuspect>, ImportError> {
        if policy == ImportConflictPolicy::Cancel {
            return Ok(Vec::new());
        }
        session.validate_mapping()?;
        let (incoming, _, _) = self.stage_import(catalog, session)?;
        let mut groups = HashMap::<_, crate::import::DuplicateSuspect>::new();
        for (index, record) in incoming.iter().enumerate() {
            if let Some(key) = duplicate_key(record) {
                groups.entry(key).or_default().incoming_rows.push(index);
            }
        }
        if policy == ImportConflictPolicy::Append {
            for record in &self.records {
                if let Some(key) = duplicate_key(record)
                    && let Some(group) = groups.get_mut(&key)
                {
                    group.existing_records.push(record.id.clone());
                }
            }
        }
        let mut suspects: Vec<_> = groups
            .into_values()
            .filter(|g| g.incoming_rows.len() > 1 || !g.existing_records.is_empty())
            .collect();
        suspects.sort_unstable_by_key(|g| g.incoming_rows[0]);
        Ok(suspects)
    }

    fn stage_import(
        &self,
        catalog: &Catalog,
        session: &ImportSession,
    ) -> Result<(Vec<ProductionRecord>, Vec<GarmentId>, u64), ImportError> {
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
            // Both manual and imported records use the same monotonic sequence.
            let id = RecordId::new(format!("record-{next_seq}"));
            next_seq = next_seq
                .checked_add(1)
                .ok_or(ImportError::RecordIdExhausted)?;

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

            let mut record = ProductionRecord {
                id,
                garment_id,
                source_garment,
                group_id: None,
                source_group,
                size_id: None,
                source_size,
                variation_id,
                source_variation,
                name,
                number,
                quantity,
                source_quantity,
            };
            if let Some(garment) = record
                .garment_id
                .as_ref()
                .and_then(|id| catalog.garment(id))
            {
                resolve_import_size(&garment.size_groups, &mut record);
            }
            staged_records.push(record);
        }

        Ok((staged_records, added_project_garments, next_seq))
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

    pub(crate) fn compute_record_issues(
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

#[derive(Eq, Hash, PartialEq)]
struct IdentifiedSizeKey {
    garment_id: Option<GarmentId>,
    group_id: Option<SizeGroupId>,
    normalized_size: String,
}

fn next_project_id() -> ProjectId {
    let seq = NEXT_PROJECT_SEQ.fetch_add(1, Ordering::Relaxed);
    ProjectId::new(format!("project-{seq}"))
}

fn is_strict_id(raw: &str) -> bool {
    !raw.trim().is_empty() && raw.trim() == raw && !raw.chars().any(char::is_control)
}

fn normalize_project_name(raw: &str) -> Result<String, MissingProjectName> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(MissingProjectName);
    }
    Ok(trimmed.to_owned())
}

fn normalize_optional_text(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn record_has_size_label(record: &ProductionRecord) -> bool {
    record.size_id.is_some()
        || record
            .source_size
            .as_deref()
            .is_some_and(|label| !label.trim().is_empty())
}

fn resolve_summary_size(
    catalog: &Catalog,
    record: &ProductionRecord,
) -> Option<(String, DemandStatus)> {
    let garment_id = record.garment_id.as_ref();
    let group = garment_id
        .zip(record.group_id.as_ref())
        .and_then(|(gid, grpid)| catalog.size_group(gid, grpid));

    if let Some(grp) = group
        && let Some(sid) = record.size_id.as_ref()
        && let Some(size) = grp.size(sid)
    {
        return Some((
            size.label.clone(),
            DemandStatus::Resolved {
                size_id: size.id.clone(),
            },
        ));
    }

    let label = record
        .source_size
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?;

    let status = match garment_id.and_then(|gid| catalog.garment(gid)) {
        None => DemandStatus::NeedsReview(DemandReviewReason::UnknownGarment),
        Some(_) => match group {
            None => DemandStatus::NeedsReview(DemandReviewReason::MissingOrUnknownGroup),
            Some(grp) => match grp.find_size_by_label(label) {
                None => DemandStatus::NeedsReview(DemandReviewReason::UnknownSizeInGroup),
                Some(size) => {
                    return Some((
                        size.label.clone(),
                        DemandStatus::Resolved {
                            size_id: size.id.clone(),
                        },
                    ));
                }
            },
        },
    };
    Some((label.to_owned(), status))
}

fn review_destination_for_issue(
    catalog: &Catalog,
    record: &ProductionRecord,
    issue: &RecordIssue,
) -> ProjectStage {
    match issue {
        RecordIssue::UnresolvedGarment => ProjectStage::RecordReview,
        RecordIssue::GarmentNotInProject => ProjectStage::List,
        RecordIssue::UnresolvedGroup => {
            let no_groups = record
                .garment_id
                .as_ref()
                .and_then(|gid| catalog.garment(gid))
                .is_some_and(|garment| garment.size_groups.is_empty());
            if no_groups {
                ProjectStage::SizesAndGroups
            } else {
                ProjectStage::RecordReview
            }
        }
        RecordIssue::UnresolvedSize => {
            let group = record
                .garment_id
                .as_ref()
                .zip(record.group_id.as_ref())
                .and_then(|(gid, grpid)| catalog.size_group(gid, grpid));
            let label = record
                .source_size
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let unknown_in_group = label
                .zip(group)
                .is_some_and(|(lbl, grp)| grp.find_size_by_label(lbl).is_none());
            if unknown_in_group {
                ProjectStage::SizesAndGroups
            } else {
                ProjectStage::List
            }
        }
        RecordIssue::UnresolvedVariation | RecordIssue::InvalidOrMissingQuantity => {
            ProjectStage::List
        }
    }
}

#[derive(Hash, Eq, PartialEq)]
enum MatchValue {
    Id(String),
    Label(String),
}

fn duplicate_key(r: &ProductionRecord) -> Option<[MatchValue; 6]> {
    fn value(id: Option<&str>, raw: &Option<String>) -> MatchValue {
        match id {
            Some(id) => MatchValue::Id(id.to_owned()),
            None => MatchValue::Label(normalize_key(raw.as_deref().unwrap_or_default().trim())),
        }
    }
    if r.name.is_none() && r.number.is_none() {
        return None;
    }
    Some([
        value(None, &r.name),
        value(None, &r.number),
        value(
            r.garment_id.as_ref().map(GarmentId::as_str),
            &r.source_garment,
        ),
        value(
            r.group_id.as_ref().map(SizeGroupId::as_str),
            &r.source_group,
        ),
        value(r.size_id.as_ref().map(SizeId::as_str), &r.source_size),
        value(
            r.variation_id.as_ref().map(VariationId::as_str),
            &r.source_variation,
        ),
    ])
}

/// An explicit group always constrains the search. Without one only a
/// configured, unique print code can infer a group, never a bare size.
fn resolve_import_size(groups: &[crate::sizing::SizeGroup], record: &mut ProductionRecord) {
    let matched = if let Some(name) = record.source_group.as_deref() {
        let key = normalize_key(name.trim());
        let Some(group) = groups.iter().find(|g| normalize_key(&g.name) == key) else {
            return;
        };
        record.group_id = Some(group.id.clone());
        record
            .source_size
            .as_deref()
            .and_then(|raw| group.imported_size(raw))
            .map(|size| (group, size))
    } else {
        let Some(raw) = record.source_size.as_deref() else {
            return;
        };
        let mut matches = groups
            .iter()
            .flat_map(|group| group.import_matches(raw).map(move |size| (group, size)));
        let Some((group, size)) = matches.next() else {
            return;
        };
        if matches.next().is_some()
            || !group.has_identification()
            || normalize_key(&size.label) == normalize_key(raw.trim())
        {
            return;
        }
        Some((group, size))
    };
    if let Some((group, size)) = matched {
        record
            .source_group
            .get_or_insert_with(|| group.name.clone());
        record.group_id = Some(group.id.clone());
        record.size_id = Some(size.id.clone());
        record.source_size = Some(size.label.clone());
    }
}
