#![forbid(unsafe_code)]
//! UI-04 Shared Hierarchical Catalog & `GTreeSearchSelect` ViewModel logic (`CAT-01`–`CAT-07`,
//! `U02`–`U04`; `CAT-08` formally dispensed per 15/12/2026 product decision).
//!
//! Pure UI-thread projection and reversible draft management — all SQLite persistence and
//! PNG/JPEG/WebP image decoding run strictly on the background `grade-workspace-io` thread (§7.3).

use std::collections::HashMap;
use std::rc::Rc;

use grade_core::catalog::{
    Catalog, CatalogImage, CatalogSearchSection, CatalogSection, GarmentCreationDraft,
    GarmentEditDraft, GarmentId, ItemRepresentation, SectionCreationDraft, SectionEditDraft,
    SectionId,
};
use slint::{Image, Model, ModelRc, VecModel};

use crate::catalog_icons::{
    DecodedThumbnail, garment_thumb_key, project_representation_cached, search_lucide_icons,
    section_thumb_key,
};
use crate::editor_port::sanitize_metadata_field;
use crate::{
    AppBridge, CatalogBreadcrumbItem, CatalogEditorMode, CatalogGarmentListItem, CatalogLevelRow,
    CatalogMoveDestination, CatalogSectionListItem, LucideIconOption, TreeSearchRow,
};

#[derive(Default)]
pub(crate) struct TreeSearchState {
    pub(crate) open: bool,
    pub(crate) query: String,
    pub(crate) selected_garment_id: Option<GarmentId>,
    pub(crate) previous_selected_garment_id: Option<GarmentId>,
    pub(crate) highlighted_garment_id: Option<GarmentId>,
    pub(crate) visible_garment_ids: Vec<GarmentId>,
    /// Maps each garment ID in the current search list to `(row_index, y_offset_px)` for O(1)
    /// in-place highlight updates and `ListView` auto-scroll (`H4`).
    pub(crate) garment_row_positions: HashMap<GarmentId, (usize, i32)>,
}

#[derive(Clone, Debug)]
pub(crate) enum CatalogDraftState {
    None,
    CreateSection(SectionCreationDraft),
    CreateGarment(GarmentCreationDraft),
    EditSection {
        draft: SectionEditDraft,
        original_name: String,
        original_parent: Option<SectionId>,
        original_rep: ItemRepresentation,
    },
    EditGarment {
        draft: GarmentEditDraft,
        original_name: String,
        original_parent: SectionId,
        original_rep: ItemRepresentation,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum CatalogDeleteTarget {
    Section(SectionId),
    Garment(GarmentId),
}

pub(crate) struct CatalogUiState {
    pub(crate) section_stack: Vec<SectionId>,
    pub(crate) garment_usage_counts: HashMap<GarmentId, usize>,
    pub(crate) unreadable_project_count: usize,
    /// Pre-decoded `<= 48×48` Slint thumbnail handles populated from worker snapshots (`H1`).
    pub(crate) thumb_cache: HashMap<String, Image>,
    /// Pre-decoded thumbnail for a newly loaded (unsaved) draft image (`H1`).
    pub(crate) draft_image_thumb: Option<Image>,
    pub(crate) tree_search: TreeSearchState,
    pub(crate) draft: CatalogDraftState,
    pub(crate) rep_tab: i32,
    pub(crate) icon_search_query: String,
    pub(crate) icon_expanded: bool,
    pub(crate) unsaved_warning: bool,
    pub(crate) draft_gen: u64,
    pub(crate) delete_target: Option<CatalogDeleteTarget>,
    pub(crate) delete_gen: u64,
}

impl Default for CatalogUiState {
    fn default() -> Self {
        Self {
            section_stack: Vec::new(),
            garment_usage_counts: HashMap::new(),
            unreadable_project_count: 0,
            thumb_cache: HashMap::new(),
            draft_image_thumb: None,
            tree_search: TreeSearchState::default(),
            draft: CatalogDraftState::None,
            rep_tab: 0,
            icon_search_query: String::new(),
            icon_expanded: false,
            unsaved_warning: false,
            draft_gen: 0,
            delete_target: None,
            delete_gen: 0,
        }
    }
}

impl CatalogUiState {
    /// Replaces the UI thumbnail cache from pre-decoded worker thumbnails (zero image decoding
    /// on the UI thread — `H1`).
    pub(crate) fn install_worker_thumbnails(&mut self, decoded: HashMap<String, DecodedThumbnail>) {
        self.thumb_cache.clear();
        self.thumb_cache.reserve(decoded.len());
        for (key, thumb) in decoded {
            self.thumb_cache.insert(key, thumb.to_slint_image());
        }
    }

    pub(crate) fn cached_section_thumb(&self, id: &SectionId) -> Option<&Image> {
        self.thumb_cache.get(&section_thumb_key(id))
    }

    pub(crate) fn cached_garment_thumb(&self, id: &GarmentId) -> Option<&Image> {
        self.thumb_cache.get(&garment_thumb_key(id))
    }

    /// Recomputes `section_stack` from the authoritative catalog so moves or deletions keep
    /// breadcrumbs 100% consistent (`CAT-02`, `CAT-06`) and cleanly resets stale drafts (`H3`).
    pub(crate) fn reconcile_with_catalog(&mut self, bridge: &AppBridge<'_>, catalog: &Catalog) {
        if let Some(current_id) = self.section_stack.last().cloned() {
            if let Some(path) = catalog.section_path(&current_id) {
                self.section_stack = path.into_iter().map(|s| s.id.clone()).collect();
            } else {
                let mut surviving = Vec::new();
                for sid in self.section_stack.iter().rev() {
                    if let Some(path) = catalog.section_path(sid) {
                        surviving = path.into_iter().map(|s| s.id.clone()).collect();
                        break;
                    }
                }
                self.section_stack = surviving;
            }
        }

        if let Some(ref sel) = self.tree_search.selected_garment_id
            && catalog.garment(sel).is_none()
        {
            self.tree_search.selected_garment_id = None;
        }
        if let Some(ref prev) = self.tree_search.previous_selected_garment_id
            && catalog.garment(prev).is_none()
        {
            self.tree_search.previous_selected_garment_id = None;
        }

        let target_missing = match &self.draft {
            CatalogDraftState::EditSection { draft, .. } => catalog.section(draft.id()).is_none(),
            CatalogDraftState::EditGarment { draft, .. } => catalog.garment(draft.id()).is_none(),
            _ => false,
        };
        if target_missing {
            self.reset_draft_fields(bridge);
        }
    }

    fn reset_draft_fields(&mut self, bridge: &AppBridge<'_>) {
        self.draft_gen = self.draft_gen.wrapping_add(1);
        self.draft = CatalogDraftState::None;
        self.draft_image_thumb = None;
        self.unsaved_warning = false;
        self.rep_tab = 0;
        self.icon_search_query.clear();
        self.icon_expanded = false;
        bridge.set_catalog_draft_name("".into());
        bridge.set_catalog_draft_error("".into());
        bridge.set_catalog_draft_image_path("".into());
        bridge.set_catalog_icon_search_query("".into());
    }

    pub(crate) fn is_draft_dirty(&self) -> bool {
        match &self.draft {
            CatalogDraftState::None => false,
            CatalogDraftState::CreateSection(d) => {
                !d.name().trim().is_empty() || d.representation() != &ItemRepresentation::None
            }
            CatalogDraftState::CreateGarment(d) => {
                !d.name().trim().is_empty() || d.representation() != &ItemRepresentation::None
            }
            CatalogDraftState::EditSection {
                draft,
                original_name,
                original_parent,
                original_rep,
            } => {
                draft.name().trim() != original_name.as_str()
                    || draft.parent() != original_parent.as_ref()
                    || draft.representation() != original_rep
            }
            CatalogDraftState::EditGarment {
                draft,
                original_name,
                original_parent,
                original_rep,
            } => {
                draft.name().trim() != original_name.as_str()
                    || draft.parent() != original_parent
                    || draft.representation() != original_rep
            }
        }
    }

    pub(crate) fn active_representation(&self) -> &ItemRepresentation {
        match &self.draft {
            CatalogDraftState::None => &ItemRepresentation::None,
            CatalogDraftState::CreateSection(d) => d.representation(),
            CatalogDraftState::CreateGarment(d) => d.representation(),
            CatalogDraftState::EditSection { draft, .. } => draft.representation(),
            CatalogDraftState::EditGarment { draft, .. } => draft.representation(),
        }
    }

    pub(crate) fn active_draft_thumb(&self) -> Option<&Image> {
        if self.draft_image_thumb.is_some() {
            return self.draft_image_thumb.as_ref();
        }
        match &self.draft {
            CatalogDraftState::EditSection { draft, .. } => self.cached_section_thumb(draft.id()),
            CatalogDraftState::EditGarment { draft, .. } => self.cached_garment_thumb(draft.id()),
            _ => None,
        }
    }

    pub(crate) fn set_draft_name(&mut self, name: String) {
        match &mut self.draft {
            CatalogDraftState::None => {}
            CatalogDraftState::CreateSection(d) => d.set_name(name),
            CatalogDraftState::CreateGarment(d) => d.set_name(name),
            CatalogDraftState::EditSection { draft, .. } => draft.set_name(name),
            CatalogDraftState::EditGarment { draft, .. } => draft.set_name(name),
        }
    }

    pub(crate) fn set_draft_lucide_icon(&mut self, slug: &str) -> Result<(), String> {
        let res = match &mut self.draft {
            CatalogDraftState::None => return Ok(()),
            CatalogDraftState::CreateSection(d) => d.set_lucide_icon(slug),
            CatalogDraftState::CreateGarment(d) => d.set_lucide_icon(slug),
            CatalogDraftState::EditSection { draft, .. } => draft.set_lucide_icon(slug),
            CatalogDraftState::EditGarment { draft, .. } => draft.set_lucide_icon(slug),
        };
        res.map_err(crate::catalog_icons::representation_error_message)?;
        self.draft_image_thumb = None;
        Ok(())
    }

    pub(crate) fn set_draft_image(
        &mut self,
        image: CatalogImage,
        decoded_thumb: &DecodedThumbnail,
    ) -> Result<(), String> {
        let bytes = image.bytes().to_vec();
        let res = match &mut self.draft {
            CatalogDraftState::None => return Ok(()),
            CatalogDraftState::CreateSection(d) => d.set_image(bytes),
            CatalogDraftState::CreateGarment(d) => d.set_image(bytes),
            CatalogDraftState::EditSection { draft, .. } => draft.set_image(bytes),
            CatalogDraftState::EditGarment { draft, .. } => draft.set_image(bytes),
        };
        res.map_err(crate::catalog_icons::representation_error_message)?;
        self.draft_image_thumb = Some(decoded_thumb.to_slint_image());
        Ok(())
    }

    pub(crate) fn remove_draft_representation(&mut self) {
        match &mut self.draft {
            CatalogDraftState::None => {}
            CatalogDraftState::CreateSection(d) => d.remove_representation(),
            CatalogDraftState::CreateGarment(d) => d.remove_representation(),
            CatalogDraftState::EditSection { draft, .. } => draft.remove_representation(),
            CatalogDraftState::EditGarment { draft, .. } => draft.remove_representation(),
        }
        self.draft_image_thumb = None;
    }

    pub(crate) fn open_create_section(&mut self, bridge: &AppBridge<'_>, catalog: &Catalog) {
        self.reset_draft_fields(bridge);
        let parent = self.section_stack.last().cloned();
        self.draft = CatalogDraftState::CreateSection(SectionCreationDraft::new(parent, ""));
        project_catalog_view(bridge, catalog, self);
    }

    pub(crate) fn open_create_garment(
        &mut self,
        bridge: &AppBridge<'_>,
        catalog: &Catalog,
    ) -> Result<(), &'static str> {
        let Some(parent) = self.section_stack.last().cloned() else {
            return Err("Entre em uma seção antes de cadastrar uma vestimenta (CAT-04).");
        };
        self.reset_draft_fields(bridge);
        self.draft = CatalogDraftState::CreateGarment(GarmentCreationDraft::new(parent, ""));
        project_catalog_view(bridge, catalog, self);
        Ok(())
    }

    pub(crate) fn open_edit_section(
        &mut self,
        bridge: &AppBridge<'_>,
        catalog: &Catalog,
        id: &SectionId,
    ) {
        let Ok(draft) = catalog.edit_section(id) else {
            return;
        };
        self.reset_draft_fields(bridge);
        let original_name = draft.name().to_owned();
        let original_parent = draft.parent().cloned();
        let original_rep = draft.representation().clone();
        self.rep_tab = rep_tab_for(&original_rep);
        self.draft_image_thumb = self.cached_section_thumb(id).cloned();
        bridge.set_catalog_draft_name(original_name.clone().into());
        self.draft = CatalogDraftState::EditSection {
            draft,
            original_name,
            original_parent,
            original_rep,
        };
        project_catalog_view(bridge, catalog, self);
    }

    pub(crate) fn open_edit_garment(
        &mut self,
        bridge: &AppBridge<'_>,
        catalog: &Catalog,
        id: &GarmentId,
    ) {
        let Ok(draft) = catalog.edit_garment(id) else {
            return;
        };
        self.reset_draft_fields(bridge);
        let original_name = draft.name().to_owned();
        let original_parent = draft.parent().clone();
        let original_rep = draft.representation().clone();
        self.rep_tab = rep_tab_for(&original_rep);
        self.draft_image_thumb = self.cached_garment_thumb(id).cloned();
        bridge.set_catalog_draft_name(original_name.clone().into());
        self.draft = CatalogDraftState::EditGarment {
            draft,
            original_name,
            original_parent,
            original_rep,
        };
        project_catalog_view(bridge, catalog, self);
    }

    pub(crate) fn close_draft(&mut self, bridge: &AppBridge<'_>, catalog: &Catalog) {
        self.reset_draft_fields(bridge);
        project_catalog_view(bridge, catalog, self);
    }
}

fn rep_tab_for(rep: &ItemRepresentation) -> i32 {
    match rep {
        ItemRepresentation::None => 0,
        ItemRepresentation::LucideIcon(_) => 1,
        ItemRepresentation::Image(_) => 2,
    }
}

/// Projects the entire `CatalogView` + `GTreeSearchSelect` state into `AppBridge`.
pub(crate) fn project_catalog_view(
    bridge: &AppBridge<'_>,
    catalog: &Catalog,
    cat_ui: &mut CatalogUiState,
) {
    cat_ui.reconcile_with_catalog(bridge, catalog);
    project_tree_search(
        bridge,
        catalog,
        &cat_ui.thumb_cache,
        &mut cat_ui.tree_search,
    );
    project_level_listing(bridge, catalog, cat_ui);
    project_draft_panel(bridge, catalog, cat_ui);
}

/// Projects `GTreeSearchSelect` rows preserving every ancestor section ONCE per branch identity (`CAT-03`, `U02`).
pub(crate) fn project_tree_search(
    bridge: &AppBridge<'_>,
    catalog: &Catalog,
    thumb_cache: &HashMap<String, Image>,
    ts: &mut TreeSearchState,
) {
    let search_tree = catalog.search_garments(&ts.query);
    let mut rows = Vec::new();
    let mut visible_garments = Vec::new();
    let mut garment_positions = HashMap::new();
    let mut path_names = Vec::new();
    let mut y_px = 0i32;

    for sec in &search_tree {
        flatten_search_section(
            sec,
            0,
            &mut path_names,
            ts.selected_garment_id.as_ref(),
            thumb_cache,
            &mut rows,
            &mut visible_garments,
            &mut garment_positions,
            &mut y_px,
        );
    }

    let highlight_valid = ts
        .highlighted_garment_id
        .as_ref()
        .is_some_and(|hid| visible_garments.contains(hid));
    if !highlight_valid {
        ts.highlighted_garment_id = ts
            .selected_garment_id
            .as_ref()
            .filter(|sid| visible_garments.contains(sid))
            .cloned()
            .or_else(|| visible_garments.first().cloned());
    }
    ts.visible_garment_ids = visible_garments;
    ts.garment_row_positions = garment_positions;

    let mut highlighted_path = String::new();
    let mut highlighted_index = -1i32;
    let mut highlighted_y_px = 0i32;
    if let Some(ref hid) = ts.highlighted_garment_id
        && let Some(&(row_idx, row_y)) = ts.garment_row_positions.get(hid)
        && let Some(row) = rows.get_mut(row_idx)
    {
        row.is_highlighted = true;
        highlighted_path = row.full_path.to_string();
        highlighted_index = i32::try_from(row_idx).unwrap_or(-1);
        highlighted_y_px = row_y;
    }

    let selected_label = ts
        .selected_garment_id
        .as_ref()
        .and_then(|gid| catalog.garment_path(gid))
        .map(|(ancestors, garment)| format_garment_path(&ancestors, &garment.name))
        .unwrap_or_default();

    bridge.set_catalog_tree_search_open(ts.open);
    bridge.set_catalog_tree_search_query(ts.query.clone().into());
    bridge.set_catalog_tree_search_selected_id(
        ts.selected_garment_id
            .as_ref()
            .map(|id| id.as_str())
            .unwrap_or("")
            .into(),
    );
    bridge.set_catalog_tree_search_selected_label(selected_label.into());
    bridge.set_catalog_tree_search_highlighted_id(
        ts.highlighted_garment_id
            .as_ref()
            .map(|id| id.as_str())
            .unwrap_or("")
            .into(),
    );
    bridge.set_catalog_tree_search_highlighted_path(highlighted_path.into());
    bridge.set_catalog_tree_search_highlighted_index(highlighted_index);
    bridge.set_catalog_tree_search_highlighted_y_px(highlighted_y_px);
    bridge.set_catalog_tree_search_rows(ModelRc::from(Rc::new(VecModel::from(rows))));
}

/// Updates ONLY the previous and new highlighted rows in place via `set_row_data` without
/// replacing the `ListView` model, preserving scroll offset and triggering auto-scroll (`H4`).
pub(crate) fn move_tree_search_highlight_in_place(
    bridge: &AppBridge<'_>,
    ts: &mut TreeSearchState,
    delta: i32,
) {
    if ts.visible_garment_ids.is_empty() {
        return;
    }
    let old_id = ts.highlighted_garment_id.clone();
    let current_idx = old_id
        .as_ref()
        .and_then(|hid| ts.visible_garment_ids.iter().position(|id| id == hid))
        .unwrap_or(0);
    let max_idx = ts.visible_garment_ids.len().saturating_sub(1);
    let next_idx = if delta < 0 {
        current_idx.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        current_idx.saturating_add(delta as usize).min(max_idx)
    };
    let new_id = ts.visible_garment_ids[next_idx].clone();
    if old_id.as_ref() == Some(&new_id) {
        return;
    }
    ts.highlighted_garment_id = Some(new_id.clone());

    let model = bridge.get_catalog_tree_search_rows();
    if let Some(ref prev) = old_id
        && let Some(&(prev_row_idx, _)) = ts.garment_row_positions.get(prev)
        && let Some(mut row) = model.row_data(prev_row_idx)
    {
        row.is_highlighted = false;
        model.set_row_data(prev_row_idx, row);
    }

    if let Some(&(new_row_idx, new_y_px)) = ts.garment_row_positions.get(&new_id)
        && let Some(mut row) = model.row_data(new_row_idx)
    {
        row.is_highlighted = true;
        let path = row.full_path.clone();
        model.set_row_data(new_row_idx, row);
        bridge.set_catalog_tree_search_highlighted_id(new_id.as_str().into());
        bridge.set_catalog_tree_search_highlighted_path(path);
        bridge.set_catalog_tree_search_highlighted_y_px(new_y_px);
        // Set index last so `changed highlighted-index` in Slint sees updated `highlighted-y-px`.
        bridge.set_catalog_tree_search_highlighted_index(i32::try_from(new_row_idx).unwrap_or(-1));
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten_search_section(
    node: &CatalogSearchSection<'_>,
    depth: i32,
    path_names: &mut Vec<String>,
    selected_garment: Option<&GarmentId>,
    thumb_cache: &HashMap<String, Image>,
    rows: &mut Vec<TreeSearchRow>,
    visible_garments: &mut Vec<GarmentId>,
    garment_positions: &mut HashMap<GarmentId, (usize, i32)>,
    y_px: &mut i32,
) {
    let sec_name = sanitize_metadata_field(&node.section.name);
    path_names.push(sec_name.clone());
    let sec_full_path = path_names.join(" / ");
    let (rep_kind, icon_name, thumb, _) = project_representation_cached(
        &node.section.representation,
        thumb_cache.get(&section_thumb_key(&node.section.id)),
    );

    rows.push(TreeSearchRow {
        id: node.section.id.as_str().into(),
        label: sec_name.into(),
        full_path: sec_full_path.into(),
        depth,
        is_section: true,
        is_selected: false,
        is_highlighted: false,
        rep_kind,
        icon_name: icon_name.into(),
        image: thumb,
        size_summary: "".into(),
    });
    *y_px = y_px.saturating_add(28);

    for garment in &node.garments {
        let g_name = sanitize_metadata_field(&garment.name);
        let full_path = format!("{} / {g_name}", path_names.join(" / "));
        let (g_rep_kind, g_icon_name, g_thumb, _) = project_representation_cached(
            &garment.representation,
            thumb_cache.get(&garment_thumb_key(&garment.id)),
        );
        let row_idx = rows.len();
        visible_garments.push(garment.id.clone());
        garment_positions.insert(garment.id.clone(), (row_idx, *y_px));
        rows.push(TreeSearchRow {
            id: garment.id.as_str().into(),
            label: g_name.into(),
            full_path: full_path.into(),
            depth: depth + 1,
            is_section: false,
            is_selected: selected_garment == Some(&garment.id),
            is_highlighted: false,
            rep_kind: g_rep_kind,
            icon_name: g_icon_name.into(),
            image: g_thumb,
            size_summary: plural(garment.size_groups.len() as u64, "grupo", "grupos").into(),
        });
        *y_px = y_px.saturating_add(34);
    }

    for child in &node.sections {
        flatten_search_section(
            child,
            depth + 1,
            path_names,
            selected_garment,
            thumb_cache,
            rows,
            visible_garments,
            garment_positions,
            y_px,
        );
    }

    path_names.pop();
}

fn project_level_listing(bridge: &AppBridge<'_>, catalog: &Catalog, cat_ui: &CatalogUiState) {
    // Build full ancestor list, collapsing deep middle segments so `< Voltar` never clips (M5).
    let mut full_names = vec!["Raiz".to_string()];
    let mut resolved_stack: Vec<(SectionId, String)> = Vec::new();
    for sid in &cat_ui.section_stack {
        if let Some(sec) = catalog.section(sid) {
            let name = sanitize_metadata_field(&sec.name);
            full_names.push(name.clone());
            resolved_stack.push((sid.clone(), name));
        }
    }
    bridge.set_catalog_full_path_label(full_names.join(" / ").into());

    let mut crumbs = vec![CatalogBreadcrumbItem {
        id: "".into(),
        label: "Raiz".into(),
        is_current: resolved_stack.is_empty(),
    }];
    if resolved_stack.len() <= 3 {
        for (idx, (sid, name)) in resolved_stack.iter().enumerate() {
            crumbs.push(CatalogBreadcrumbItem {
                id: sid.as_str().into(),
                label: name.clone().into(),
                is_current: idx + 1 == resolved_stack.len(),
            });
        }
    } else {
        // Collapse middle levels into an ellipsis jumping to grandparent + last 2 levels.
        let grandparent = &resolved_stack[resolved_stack.len() - 3];
        let parent = &resolved_stack[resolved_stack.len() - 2];
        let current = &resolved_stack[resolved_stack.len() - 1];
        crumbs.push(CatalogBreadcrumbItem {
            id: grandparent.0.as_str().into(),
            label: "…".into(),
            is_current: false,
        });
        crumbs.push(CatalogBreadcrumbItem {
            id: parent.0.as_str().into(),
            label: parent.1.clone().into(),
            is_current: false,
        });
        crumbs.push(CatalogBreadcrumbItem {
            id: current.0.as_str().into(),
            label: current.1.clone().into(),
            is_current: true,
        });
    }
    bridge.set_catalog_breadcrumbs(ModelRc::from(Rc::new(VecModel::from(crumbs))));
    bridge.set_catalog_can_go_back(!resolved_stack.is_empty());

    let (title, sections, garments) = match resolved_stack.last() {
        Some((sid, _)) => match catalog.section(sid) {
            Some(sec) => (
                format!(
                    "Filhos imediatos de \"{}\"",
                    sanitize_metadata_field(&sec.name)
                ),
                sec.sections.as_slice(),
                sec.garments.as_slice(),
            ),
            None => (
                "Seções na raiz do catálogo".to_string(),
                catalog.sections(),
                &[][..],
            ),
        },
        None => (
            "Seções na raiz do catálogo".to_string(),
            catalog.sections(),
            &[][..],
        ),
    };
    bridge.set_catalog_current_level_title(title.into());
    bridge.set_catalog_level_summary(
        format!(
            "{} · {}",
            plural(sections.len() as u64, "seção", "seções"),
            plural(
                garments.len() as u64,
                "vestimenta imediata",
                "vestimentas imediatas"
            ),
        )
        .into(),
    );

    let editing_sec_id = match &cat_ui.draft {
        CatalogDraftState::EditSection { draft, .. } => Some(draft.id()),
        _ => None,
    };
    let editing_gar_id = match &cat_ui.draft {
        CatalogDraftState::EditGarment { draft, .. } => Some(draft.id()),
        _ => None,
    };

    let mut level_rows: Vec<CatalogLevelRow> = Vec::with_capacity(sections.len() + garments.len());

    let sec_rows: Vec<CatalogSectionListItem> = sections
        .iter()
        .map(|sec| {
            let (rep_kind, icon_name, thumb, _) = project_representation_cached(
                &sec.representation,
                cat_ui.cached_section_thumb(&sec.id),
            );
            let name = sanitize_metadata_field(&sec.name);
            let child_summary = format!(
                "{} · {}",
                plural(sec.sections.len() as u64, "subseção", "subseções"),
                plural(sec.garments.len() as u64, "vestimenta", "vestimentas"),
            );
            let is_editing = editing_sec_id == Some(&sec.id);
            level_rows.push(CatalogLevelRow {
                id: sec.id.as_str().into(),
                is_section: true,
                name: name.clone().into(),
                subtitle: child_summary.clone().into(),
                usage_badge: "".into(),
                in_use: false,
                rep_kind,
                icon_name: icon_name.clone().into(),
                image: thumb.clone(),
                is_editing,
            });
            CatalogSectionListItem {
                id: sec.id.as_str().into(),
                name: name.into(),
                child_summary: child_summary.into(),
                rep_kind,
                icon_name: icon_name.into(),
                image: thumb,
                is_editing,
            }
        })
        .collect();

    let gar_rows: Vec<CatalogGarmentListItem> = garments
        .iter()
        .map(|g| {
            let (rep_kind, icon_name, thumb, _) = project_representation_cached(
                &g.representation,
                cat_ui.cached_garment_thumb(&g.id),
            );
            let usage_count = cat_ui.garment_usage_counts.get(&g.id).copied().unwrap_or(0);
            let (usage_badge, warning_style) = if usage_count > 0 {
                (
                    format!(
                        "▲ Em uso ({})",
                        plural(usage_count as u64, "proj.", "proj.")
                    ),
                    true,
                )
            } else if cat_ui.unreadable_project_count > 0 {
                ("▲ Uso não verificado".to_string(), true)
            } else {
                ("○ Sem uso".to_string(), false)
            };
            let name = sanitize_metadata_field(&g.name);
            let groups_summary = plural(g.size_groups.len() as u64, "grupo", "grupos");
            let is_editing = editing_gar_id == Some(&g.id);
            level_rows.push(CatalogLevelRow {
                id: g.id.as_str().into(),
                is_section: false,
                name: name.clone().into(),
                subtitle: groups_summary.clone().into(),
                usage_badge: usage_badge.clone().into(),
                in_use: warning_style,
                rep_kind,
                icon_name: icon_name.clone().into(),
                image: thumb.clone(),
                is_editing,
            });
            CatalogGarmentListItem {
                id: g.id.as_str().into(),
                name: name.into(),
                groups_summary: groups_summary.into(),
                usage_badge: usage_badge.into(),
                in_use: warning_style,
                rep_kind,
                icon_name: icon_name.into(),
                image: thumb,
                is_editing,
            }
        })
        .collect();

    // Update models in place when row identities match to preserve keyboard focus (R1 / H5).
    update_model_in_place(
        bridge.get_catalog_level_sections(),
        sec_rows,
        |a, b| a.id == b.id,
        |m| bridge.set_catalog_level_sections(m),
    );
    update_model_in_place(
        bridge.get_catalog_level_garments(),
        gar_rows,
        |a, b| a.id == b.id,
        |m| bridge.set_catalog_level_garments(m),
    );
    update_model_in_place(
        bridge.get_catalog_level_rows(),
        level_rows,
        |a, b| a.is_section == b.is_section && a.id == b.id,
        |m| bridge.set_catalog_level_rows(m),
    );
}

fn update_model_in_place<T: Clone + PartialEq + 'static>(
    existing: ModelRc<T>,
    next_rows: Vec<T>,
    same_id: impl Fn(&T, &T) -> bool,
    replace: impl FnOnce(ModelRc<T>),
) {
    let same_ids = existing.row_count() == next_rows.len()
        && next_rows.iter().enumerate().all(|(idx, row)| {
            existing
                .row_data(idx)
                .is_some_and(|prev| same_id(&prev, row))
        });
    if same_ids {
        for (idx, row) in next_rows.into_iter().enumerate() {
            if existing.row_data(idx).as_ref() != Some(&row) {
                existing.set_row_data(idx, row);
            }
        }
    } else {
        replace(ModelRc::from(Rc::new(VecModel::from(next_rows))));
    }
}

/// Projects ONLY the right-hand transactional draft panel (used by draft-local actions such as
/// icon search, tab switches, or parent selection without re-projecting the whole catalog — `H1`).
pub(crate) fn project_draft_panel(
    bridge: &AppBridge<'_>,
    catalog: &Catalog,
    cat_ui: &CatalogUiState,
) {
    let mode = match &cat_ui.draft {
        CatalogDraftState::None => CatalogEditorMode::None,
        CatalogDraftState::CreateSection(_) => CatalogEditorMode::CreateSection,
        CatalogDraftState::CreateGarment(_) => CatalogEditorMode::CreateGarment,
        CatalogDraftState::EditSection { .. } => CatalogEditorMode::EditSection,
        CatalogDraftState::EditGarment { .. } => CatalogEditorMode::EditGarment,
    };
    bridge.set_catalog_editor_mode(mode);
    bridge.set_catalog_draft_dirty(cat_ui.is_draft_dirty());
    bridge.set_catalog_draft_unsaved_warning(cat_ui.unsaved_warning);

    if matches!(cat_ui.draft, CatalogDraftState::None) {
        bridge.set_catalog_draft_title("".into());
        bridge.set_catalog_draft_rep_tab(0);
        bridge.set_catalog_draft_rep_kind(0);
        bridge.set_catalog_draft_rep_label("".into());
        bridge.set_catalog_draft_icon_name("".into());
        bridge.set_catalog_draft_image(Image::default());
        bridge.set_catalog_move_destinations(ModelRc::from(Rc::new(VecModel::from(Vec::new()))));
        bridge.set_catalog_draft_delete_blocked(false);
        bridge.set_catalog_draft_delete_blocked_reason("".into());
        return;
    }

    let title = match &cat_ui.draft {
        CatalogDraftState::CreateSection(d) => {
            format!("Nova seção em {}", format_parent_path(catalog, d.parent()))
        }
        CatalogDraftState::CreateGarment(d) => format!(
            "Nova vestimenta em {}",
            format_parent_path(catalog, Some(d.parent()))
        ),
        CatalogDraftState::EditSection { original_name, .. } => {
            format!("Seção: {}", sanitize_metadata_field(original_name))
        }
        CatalogDraftState::EditGarment { original_name, .. } => {
            format!("Vestimenta: {}", sanitize_metadata_field(original_name))
        }
        CatalogDraftState::None => String::new(),
    };
    bridge.set_catalog_draft_title(title.into());

    let rep = cat_ui.active_representation();
    let (rep_kind, icon_name, thumb, rep_label) =
        project_representation_cached(rep, cat_ui.active_draft_thumb());
    bridge.set_catalog_draft_rep_tab(cat_ui.rep_tab);
    bridge.set_catalog_draft_rep_kind(rep_kind);
    bridge.set_catalog_draft_rep_label(rep_label.into());
    bridge.set_catalog_draft_icon_name(icon_name.clone().into());
    bridge.set_catalog_draft_image(thumb);

    let (icons, has_more, total_matches) =
        search_lucide_icons(&cat_ui.icon_search_query, cat_ui.icon_expanded);
    let icon_rows: Vec<LucideIconOption> = icons
        .into_iter()
        .map(|meta| LucideIconOption {
            slug: meta.slug.into(),
            label: meta.label.into(),
            selected: rep_kind == 1 && icon_name == meta.slug,
        })
        .collect();
    bridge.set_catalog_icon_options(ModelRc::from(Rc::new(VecModel::from(icon_rows))));
    bridge.set_catalog_icon_has_more(has_more);
    bridge.set_catalog_icon_total_matches(i32::try_from(total_matches).unwrap_or(i32::MAX));

    let parent_label = match &cat_ui.draft {
        CatalogDraftState::CreateSection(d) => format_parent_path(catalog, d.parent()),
        CatalogDraftState::CreateGarment(d) => format_parent_path(catalog, Some(d.parent())),
        CatalogDraftState::EditSection { draft, .. } => format_parent_path(catalog, draft.parent()),
        CatalogDraftState::EditGarment { draft, .. } => {
            format_parent_path(catalog, Some(draft.parent()))
        }
        CatalogDraftState::None => "Raiz".to_string(),
    };
    bridge.set_catalog_draft_parent_label(parent_label.into());

    let destinations = build_move_destinations(catalog, &cat_ui.draft);
    bridge.set_catalog_move_destinations(ModelRc::from(Rc::new(VecModel::from(destinations))));

    match evaluate_delete_guard(catalog, cat_ui) {
        Ok(_) => {
            bridge.set_catalog_draft_delete_blocked(false);
            bridge.set_catalog_draft_delete_blocked_reason("".into());
        }
        Err(reason) => {
            bridge.set_catalog_draft_delete_blocked(true);
            bridge.set_catalog_draft_delete_blocked_reason(reason.into());
        }
    }
}

fn build_move_destinations(
    catalog: &Catalog,
    draft_state: &CatalogDraftState,
) -> Vec<CatalogMoveDestination> {
    let mut out = Vec::new();
    match draft_state {
        CatalogDraftState::EditSection {
            draft,
            original_parent,
            ..
        } => {
            let moving_id = draft.id();
            out.push(CatalogMoveDestination {
                id: "".into(),
                label: "Raiz".into(),
                full_path: "Raiz".into(),
                depth: 0,
                selected: draft.parent().is_none(),
                is_current: original_parent.is_none(),
                blocked: false,
                blocked_reason: "".into(),
            });
            let mut path_names = Vec::new();
            for root_sec in catalog.sections() {
                collect_section_destinations(
                    root_sec,
                    1,
                    false,
                    Some(moving_id),
                    draft.parent(),
                    original_parent.as_ref(),
                    &mut path_names,
                    &mut out,
                );
            }
        }
        CatalogDraftState::EditGarment {
            draft,
            original_parent,
            ..
        } => {
            out.push(CatalogMoveDestination {
                id: "".into(),
                label: "Raiz".into(),
                full_path: "Raiz".into(),
                depth: 0,
                selected: false,
                is_current: false,
                blocked: true,
                blocked_reason: "Uma vestimenta precisa pertencer a uma seção pai (CAT-06).".into(),
            });
            let mut path_names = Vec::new();
            for root_sec in catalog.sections() {
                collect_section_destinations(
                    root_sec,
                    1,
                    false,
                    None,
                    Some(draft.parent()),
                    Some(original_parent),
                    &mut path_names,
                    &mut out,
                );
            }
        }
        _ => {}
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn collect_section_destinations(
    sec: &CatalogSection,
    depth: i32,
    inside_moving_subtree: bool,
    moving_section_id: Option<&SectionId>,
    selected_parent: Option<&SectionId>,
    original_parent: Option<&SectionId>,
    path_names: &mut Vec<String>,
    out: &mut Vec<CatalogMoveDestination>,
) {
    let clean_name = sanitize_metadata_field(&sec.name);
    path_names.push(clean_name.clone());
    let full_path = path_names.join(" / ");

    let is_self = moving_section_id == Some(&sec.id);
    let is_descendant = inside_moving_subtree;
    let (blocked, blocked_reason) = if is_self {
        (
            true,
            "Não é possível mover uma seção para dentro de si mesma (CAT-06).",
        )
    } else if is_descendant {
        (
            true,
            "Não é possível mover uma seção para dentro de uma subseção descendente (CAT-06).",
        )
    } else {
        (false, "")
    };

    out.push(CatalogMoveDestination {
        id: sec.id.as_str().into(),
        label: clean_name.into(),
        full_path: full_path.into(),
        depth,
        selected: selected_parent == Some(&sec.id),
        is_current: original_parent == Some(&sec.id),
        blocked,
        blocked_reason: blocked_reason.into(),
    });

    let child_inside = inside_moving_subtree || is_self;
    for child in &sec.sections {
        collect_section_destinations(
            child,
            depth + 1,
            child_inside,
            moving_section_id,
            selected_parent,
            original_parent,
            path_names,
            out,
        );
    }

    path_names.pop();
}

/// Evaluates whether the active edit draft target may be permanently deleted (`CAT-07`, `U04`),
/// returning `(target, kind_label, target_name, scope_summary)` if allowed or an explicit Portuguese
/// blocking reason if prohibited.
pub(crate) fn evaluate_delete_guard(
    catalog: &Catalog,
    cat_ui: &CatalogUiState,
) -> Result<(CatalogDeleteTarget, &'static str, String, String), String> {
    match &cat_ui.draft {
        CatalogDraftState::EditSection { draft, .. } => {
            let Some(sec) = catalog.section(draft.id()) else {
                return Err("A seção não está mais disponível no catálogo.".to_string());
            };
            if !sec.sections.is_empty() || !sec.garments.is_empty() {
                return Err(format!(
                    "Bloqueado: esta seção possui {} e {}. Remova ou mova os itens filhos antes de excluir (CAT-07).",
                    plural(sec.sections.len() as u64, "subseção", "subseções"),
                    plural(sec.garments.len() as u64, "vestimenta", "vestimentas"),
                ));
            }
            Ok((
                CatalogDeleteTarget::Section(sec.id.clone()),
                "seção",
                sanitize_metadata_field(&sec.name),
                "A seção vazia será removida permanentemente do catálogo compartilhado."
                    .to_string(),
            ))
        }
        CatalogDraftState::EditGarment { draft, .. } => {
            let Some(gar) = catalog.garment(draft.id()) else {
                return Err("A vestimenta não está mais disponível no catálogo.".to_string());
            };
            if catalog.garment_count() <= 1 {
                return Err(
                    "Bloqueado: o catálogo precisa manter ao menos uma vestimenta cadastrada (CAT-07)."
                        .to_string(),
                );
            }
            if cat_ui.unreadable_project_count > 0 {
                return Err(format!(
                    "Bloqueado: {} banco(s) de projeto indisponível(is) impedem verificar referências desta vestimenta com segurança (CAT-07).",
                    cat_ui.unreadable_project_count
                ));
            }
            let usage = cat_ui
                .garment_usage_counts
                .get(&gar.id)
                .copied()
                .unwrap_or(0);
            if usage > 0 {
                return Err(format!(
                    "Bloqueado: vestimenta em uso em {}. Retire-a dos projetos antes de excluir definitivamente (CAT-07).",
                    plural(usage as u64, "projeto salvo", "projetos salvos")
                ));
            }
            let group_count = gar.size_groups.len() as u64;
            let size_count: u64 = gar.size_groups.iter().map(|g| g.sizes().len() as u64).sum();
            Ok((
                CatalogDeleteTarget::Garment(gar.id.clone()),
                "vestimenta",
                sanitize_metadata_field(&gar.name),
                format!(
                    "Esta ação também removerá permanentemente {} de tamanhos e {} vinculados a esta vestimenta.",
                    plural(group_count, "grupo", "grupos"),
                    plural(size_count, "tamanho", "tamanhos"),
                ),
            ))
        }
        _ => Err("Selecione uma seção ou vestimenta existente para excluir.".to_string()),
    }
}

/// Validates and applies a proposed parent change on the active edit draft (`CAT-06`, `U03`),
/// without mutating the catalog until saved.
pub(crate) fn propose_draft_parent(
    catalog: &Catalog,
    cat_ui: &mut CatalogUiState,
    target_parent_id: &str,
) -> Result<(), String> {
    let target = (!target_parent_id.is_empty()).then(|| SectionId::new(target_parent_id));
    match &mut cat_ui.draft {
        CatalogDraftState::EditSection { draft, .. } => {
            if let Some(ref tid) = target {
                if tid == draft.id() {
                    return Err(
                        "Não é possível mover uma seção para dentro de si mesma (CAT-06)."
                            .to_string(),
                    );
                }
                let Some(path) = catalog.section_path(tid) else {
                    return Err("A seção de destino não está mais disponível.".to_string());
                };
                if path.iter().any(|ancestor| &ancestor.id == draft.id()) {
                    return Err(
                        "Não é possível mover uma seção para dentro de uma subseção descendente (CAT-06)."
                            .to_string(),
                    );
                }
            }
            draft.set_parent(target);
            Ok(())
        }
        CatalogDraftState::EditGarment { draft, .. } => {
            let Some(tid) = target else {
                return Err(
                    "Uma vestimenta precisa pertencer a uma seção pai (CAT-06).".to_string()
                );
            };
            if catalog.section(&tid).is_none() {
                return Err("A seção de destino não está mais disponível.".to_string());
            }
            draft.set_parent(tid);
            Ok(())
        }
        _ => Ok(()),
    }
}

fn format_parent_path(catalog: &Catalog, parent: Option<&SectionId>) -> String {
    match parent {
        None => "Raiz".to_string(),
        Some(sid) => catalog
            .section_path(sid)
            .map(|path| {
                path.into_iter()
                    .map(|s| sanitize_metadata_field(&s.name))
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
            .unwrap_or_else(|| "Seção indisponível".to_string()),
    }
}

fn format_garment_path(ancestors: &[&CatalogSection], garment_name: &str) -> String {
    let mut parts: Vec<String> = ancestors
        .iter()
        .map(|s| sanitize_metadata_field(&s.name))
        .collect();
    parts.push(sanitize_metadata_field(garment_name));
    parts.join(" / ")
}

fn plural(count: u64, singular: &str, plural_word: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {plural_word}")
    }
}
