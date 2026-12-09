use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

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

/// A catalog section and its matching garments and descendant branches.
pub struct CatalogSearchSection<'a> {
    pub section: &'a CatalogSection,
    pub garments: Vec<&'a Garment>,
    pub sections: Vec<CatalogSearchSection<'a>>,
}

impl CatalogSection {
    fn contains_garment(&self, id: &GarmentId) -> bool {
        self.garments.iter().any(|garment| &garment.id == id)
            || self
                .sections
                .iter()
                .any(|section| section.contains_garment(id))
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

    pub(crate) fn contains_garment(&self, id: &GarmentId) -> bool {
        self.sections
            .iter()
            .any(|section| section.contains_garment(id))
    }
}

fn search_key(text: &str) -> String {
    text.nfd()
        .filter(|&character| !is_combining_mark(character))
        .flat_map(char::to_lowercase)
        .collect()
}
