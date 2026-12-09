#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GarmentId(String);

impl GarmentId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }
}

pub struct Garment {
    pub id: GarmentId,
    pub name: String,
}

pub struct CatalogSection {
    pub name: String,
    pub garments: Vec<Garment>,
    pub sections: Vec<CatalogSection>,
}

impl CatalogSection {
    fn contains_garment(&self, id: &GarmentId) -> bool {
        self.garments.iter().any(|garment| &garment.id == id)
            || self
                .sections
                .iter()
                .any(|section| section.contains_garment(id))
    }
}

pub struct Catalog {
    sections: Vec<CatalogSection>,
}

impl Catalog {
    pub fn new(sections: Vec<CatalogSection>) -> Self {
        Self { sections }
    }

    pub fn sections(&self) -> &[CatalogSection] {
        &self.sections
    }

    pub(crate) fn contains_garment(&self, id: &GarmentId) -> bool {
        self.sections
            .iter()
            .any(|section| section.contains_garment(id))
    }
}
