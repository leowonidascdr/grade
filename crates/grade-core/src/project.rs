use crate::catalog::{Catalog, CatalogError, GarmentId, SectionId};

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
        })
    }
}

#[derive(Debug)]
pub struct Project {
    name: String,
    garments: Vec<GarmentId>,
}

impl Project {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn garments(&self) -> &[GarmentId] {
        &self.garments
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

    /// Removes a garment from the project without deleting it from the shared catalog (LIS-03).
    pub fn remove_garment(&mut self, id: &GarmentId) -> bool {
        let previous_count = self.garments.len();
        self.garments.retain(|selected| selected != id);
        self.garments.len() != previous_count
    }
}
