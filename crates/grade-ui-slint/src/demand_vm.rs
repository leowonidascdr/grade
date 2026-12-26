#![forbid(unsafe_code)]
//! UI-06 Stage 1 Demand ViewModel (`PRJ-03`, `PRJ-04`, `CAT-01`, `CAT-04`, `LIS-01`–`LIS-04`,
//! `TAM-04`, `U04`, `U05`, `U07`, `G`; `D06`/`IMP-04` and `CAT-08` strictly excluded).
//!
//! Pure UI-thread state projection over authoritative `grade-core` structures.
//! All SQLite persistence runs exclusively on the dedicated `grade-workspace-io` thread (§7.3).

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use grade_core::catalog::{
    Catalog, CatalogSearchSection, CatalogSection, GarmentId, SectionId, normalize_search_key,
};
use grade_core::project::{GarmentSelectionError, PendingRecordIssue, Project, ProjectSummary};
use grade_core::records::{RecordError, RecordId, RecordIssue, VariationId};
use grade_core::sizing::DemandStatus;
use slint::{Model, ModelRc, VecModel};

use crate::catalog_icons::project_representation_cached;
use crate::catalog_vm::{CatalogUiState, TreeSearchState};
use crate::editor_port::sanitize_metadata_field;
use crate::import_vm::{ProjectedDemandRow, project_demand_rows};
use crate::{
    AppBridge, CatalogMoveDestination, DemandConfirmKind, DemandPendingIssueRow,
    DemandPickerOption, DemandUnresolvedBucketRow, DemandVariationChip, DemandVirtualRow,
    TreeSearchRow,
};

// Fixed pixel heights per virtualized row kind (must match `ui/primitives/g_virtual_table.slint`).
const ROW_HEIGHT_GARMENT_HEADER: i32 = 46;
const ROW_HEIGHT_VARIATIONS_BAR: i32 = 42;
const ROW_HEIGHT_COLUMN_HEADER: i32 = 30;
const ROW_HEIGHT_RECORD: i32 = 44;
const ROW_HEIGHT_BLOCK_FOOTER: i32 = 42;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) enum DemandCellPickerState {
    #[default]
    None,
    Group {
        record_id: RecordId,
    },
    Size {
        record_id: RecordId,
        after_group_change: bool,
    },
    Variation {
        record_id: RecordId,
    },
    BucketGarment {
        bucket_index: usize,
        source_label: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum DemandConfirmTarget {
    RemoveGarment {
        garment_id: GarmentId,
    },
    DeleteVariation {
        garment_id: GarmentId,
        variation_id: VariationId,
    },
    DeleteRecord {
        record_id: RecordId,
    },
}

#[derive(Default)]
pub(crate) struct AddGarmentModalState {
    pub(crate) open: bool,
    /// When `Some`, confirming associates all records in this `LIS-02` bucket (adding the garment
    /// to the project first if needed) instead of only adding a garment.
    pub(crate) bucket_source_label: Option<String>,
    pub(crate) bucket_record_ids: Vec<RecordId>,
    pub(crate) tree_search: TreeSearchState,
    pub(crate) create_open: bool,
    pub(crate) create_parent_id: Option<SectionId>,
    pub(crate) modal_gen: u64,
    pub(crate) in_flight: bool,
}

pub(crate) struct DemandUiState {
    pub(crate) collapsed_garments: HashSet<GarmentId>,
    pub(crate) buckets_expanded: bool,
    /// Remembers operator's selected target garment per normalized unresolved `source_label`.
    pub(crate) bucket_selected_garments: HashMap<String, GarmentId>,
    pub(crate) highlighted_record_id: Option<RecordId>,
    pub(crate) last_active_garment_id: Option<GarmentId>,
    /// Keeps invalid inline quantity text (e.g. `"0"`, `"-2"`, `"abc"`) visible with error styling
    /// without mutating the saved `NonZeroU64` in SQLite (`LIS-01`).
    pub(crate) invalid_qty_drafts: HashMap<RecordId, String>,
    pub(crate) record_y_offsets: HashMap<RecordId, i32>,
    /// Persistent `VecModel` mutated in-place so inserting/removing rows never destroys mounted
    /// `ListView` delegates or drops keyboard focus (`#2`).
    pub(crate) virtual_rows_model: Rc<VecModel<DemandVirtualRow>>,
    pub(crate) virtual_rows_bound: bool,
    pub(crate) cell_picker: DemandCellPickerState,
    pub(crate) add_variation_garment_id: Option<GarmentId>,
    pub(crate) add_variation_gen: u64,
    pub(crate) add_variation_in_flight: bool,
    pub(crate) confirm_target: Option<DemandConfirmTarget>,
    pub(crate) confirm_gen: u64,
    pub(crate) confirm_in_flight: bool,
    pub(crate) add_garment_modal: AddGarmentModalState,
    pub(crate) project_gen: u64,
    pub(crate) in_flight_demand_ops: usize,
}

impl Default for DemandUiState {
    fn default() -> Self {
        Self {
            collapsed_garments: HashSet::new(),
            buckets_expanded: true,
            bucket_selected_garments: HashMap::new(),
            highlighted_record_id: None,
            last_active_garment_id: None,
            invalid_qty_drafts: HashMap::new(),
            record_y_offsets: HashMap::new(),
            virtual_rows_model: Rc::new(VecModel::default()),
            virtual_rows_bound: false,
            cell_picker: DemandCellPickerState::None,
            add_variation_garment_id: None,
            add_variation_gen: 0,
            add_variation_in_flight: false,
            confirm_target: None,
            confirm_gen: 0,
            confirm_in_flight: false,
            add_garment_modal: AddGarmentModalState::default(),
            project_gen: 0,
            in_flight_demand_ops: 0,
        }
    }
}

impl DemandUiState {
    /// Resets transient per-project state when switching projects or closing the active project.
    pub(crate) fn reset_for_project_switch(&mut self, bridge: &AppBridge<'_>) {
        self.project_gen = self.project_gen.wrapping_add(1);
        self.collapsed_garments.clear();
        self.buckets_expanded = true;
        self.bucket_selected_garments.clear();
        self.highlighted_record_id = None;
        self.last_active_garment_id = None;
        self.invalid_qty_drafts.clear();
        self.record_y_offsets.clear();
        self.virtual_rows_model = Rc::new(VecModel::default());
        self.virtual_rows_bound = false;
        self.cell_picker = DemandCellPickerState::None;
        self.add_variation_garment_id = None;
        self.add_variation_gen = self.add_variation_gen.wrapping_add(1);
        self.add_variation_in_flight = false;
        self.confirm_target = None;
        self.confirm_gen = self.confirm_gen.wrapping_add(1);
        self.confirm_in_flight = false;
        self.add_garment_modal = AddGarmentModalState {
            modal_gen: self.add_garment_modal.modal_gen.wrapping_add(1),
            ..AddGarmentModalState::default()
        };
        self.in_flight_demand_ops = 0;

        bridge.set_demand_error("".into());
        bridge.set_demand_busy(false);
        bridge.set_demand_buckets_expanded(true);
        bridge.set_demand_unresolved_buckets(ModelRc::from(Rc::new(VecModel::<
            DemandUnresolvedBucketRow,
        >::default())));
        bridge.set_demand_virtual_rows(ModelRc::from(Rc::clone(&self.virtual_rows_model)));
        self.virtual_rows_bound = true;
        bridge.set_demand_pending_issues(ModelRc::from(Rc::new(
            VecModel::<DemandPendingIssueRow>::default(),
        )));
        clear_cell_picker_props(bridge);
        clear_add_variation_props(bridge);
        clear_confirm_props(bridge);
        clear_add_garment_modal_props(bridge);
    }

    /// Drops stale inline drafts / picker / modal targets referencing records or garments
    /// that no longer exist in `project`.
    pub(crate) fn reconcile_with_project(
        &mut self,
        bridge: &AppBridge<'_>,
        project: &Project,
        catalog: &Catalog,
    ) {
        self.collapsed_garments
            .retain(|gid| project.garments().contains(gid));
        self.invalid_qty_drafts
            .retain(|rid, _| project.record(rid).is_some());
        if let Some(ref rid) = self.highlighted_record_id
            && project.record(rid).is_none()
        {
            self.highlighted_record_id = None;
        }
        if let Some(ref gid) = self.last_active_garment_id
            && !project.garments().contains(gid)
        {
            self.last_active_garment_id = project.garments().first().cloned();
        }
        self.bucket_selected_garments
            .retain(|_, gid| project.garments().contains(gid));

        let picker_stale = match &self.cell_picker {
            DemandCellPickerState::None => false,
            DemandCellPickerState::Group { record_id }
            | DemandCellPickerState::Size { record_id, .. }
            | DemandCellPickerState::Variation { record_id } => project.record(record_id).is_none(),
            DemandCellPickerState::BucketGarment {
                bucket_index,
                source_label,
            } => {
                let buckets = project.unresolved_garment_buckets();
                buckets.get(*bucket_index).is_none_or(|b| {
                    normalize_search_key(&b.source_label) != normalize_search_key(source_label)
                })
            }
        };
        if picker_stale {
            self.cell_picker = DemandCellPickerState::None;
            clear_cell_picker_props(bridge);
        }

        if let Some(ref gid) = self.add_variation_garment_id
            && !project.garments().contains(gid)
        {
            self.add_variation_garment_id = None;
            clear_add_variation_props(bridge);
        }

        if let Some(ref target) = self.confirm_target {
            let stale = match target {
                DemandConfirmTarget::RemoveGarment { garment_id } => {
                    !project.garments().contains(garment_id)
                }
                DemandConfirmTarget::DeleteVariation {
                    garment_id,
                    variation_id,
                } => !project
                    .variations_for(garment_id)
                    .iter()
                    .any(|v| &v.id == variation_id),
                DemandConfirmTarget::DeleteRecord { record_id } => {
                    project.record(record_id).is_none()
                }
            };
            if stale {
                self.confirm_target = None;
                clear_confirm_props(bridge);
            }
        }

        if let Some(ref sel) = self.add_garment_modal.tree_search.selected_garment_id
            && catalog.garment(sel).is_none()
        {
            self.add_garment_modal.tree_search.selected_garment_id = None;
        }
        if let Some(ref parent) = self.add_garment_modal.create_parent_id
            && catalog.section(parent).is_none()
        {
            self.add_garment_modal.create_parent_id = None;
        }
    }
}

/// Projects the full Stage 1 Demand surface, `LIS-02` unresolved buckets, `GVirtualTable` rows
/// (in-place when structure matches to preserve keyboard focus), contextual cell picker, and
/// `GDrawer` `PRJ-04` pending list from the authoritative `Project`, `ProjectSummary`, and `Catalog`.
pub(crate) fn project_demand_view(
    bridge: &AppBridge<'_>,
    project: &Project,
    summary: &ProjectSummary,
    catalog: &Catalog,
    cat_ui: &CatalogUiState,
    demand_ui: &mut DemandUiState,
) {
    demand_ui.reconcile_with_project(bridge, project, catalog);

    bridge.set_active_project_record_count(i32::try_from(summary.record_count).unwrap_or(i32::MAX));
    bridge.set_active_project_total_units(i32::try_from(summary.total_units).unwrap_or(i32::MAX));
    bridge
        .set_active_project_garment_count(i32::try_from(summary.garment_count).unwrap_or(i32::MAX));
    bridge.set_demand_buckets_expanded(demand_ui.buckets_expanded);
    bridge.set_demand_busy(demand_ui.in_flight_demand_ops > 0);

    project_unresolved_buckets(bridge, project, catalog, demand_ui);
    project_virtual_rows(bridge, project, summary, catalog, cat_ui, demand_ui);
    project_demand_rows(bridge, &build_projected_demand_rows(project, catalog));
    project_pending_issues_drawer(bridge, project, summary, catalog);
    project_cell_picker(bridge, project, catalog, demand_ui);

    if demand_ui.add_garment_modal.open {
        project_add_garment_modal(bridge, project, catalog, cat_ui, demand_ui);
    }
}

/// Computes `TAM-04` demand summary rows directly from authoritative `Project` and `Catalog`
/// so renaming a garment/group in `CatalogView` immediately refreshes `GDrawer` (`#16`).
pub(crate) fn build_projected_demand_rows(
    project: &Project,
    catalog: &Catalog,
) -> Vec<ProjectedDemandRow> {
    project
        .infer_demand(catalog)
        .into_iter()
        .map(|entry| {
            let garment_name = catalog
                .garment(&entry.garment_id)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| format!("Vestimenta ({})", entry.garment_id.as_str()));
            let group_label = entry
                .group_id
                .as_ref()
                .and_then(|gid| catalog.size_group(&entry.garment_id, gid))
                .map(|g| g.name.clone())
                .unwrap_or_else(|| "Grupo pendente".to_string());
            ProjectedDemandRow {
                garment_name,
                group_label,
                size_label: entry.size_label,
                record_count: entry.line_count,
                total_quantity: entry.total_quantity,
                needs_review: matches!(entry.status, DemandStatus::NeedsReview(_)),
            }
        })
        .collect()
}

fn project_unresolved_buckets(
    bridge: &AppBridge<'_>,
    project: &Project,
    catalog: &Catalog,
    demand_ui: &DemandUiState,
) {
    let buckets = project.unresolved_garment_buckets();
    let has_project_garments = !project.garments().is_empty();
    let rows: Vec<DemandUnresolvedBucketRow> = buckets
        .iter()
        .enumerate()
        .map(|(idx, bucket)| {
            let key = normalize_search_key(&bucket.source_label);
            let selected_gid = demand_ui.bucket_selected_garments.get(&key);
            let (selected_id, selected_label, can_apply, blocked_reason) = match selected_gid {
                Some(gid) if project.garments().contains(gid) => {
                    let name = catalog
                        .garment(gid)
                        .map(|g| sanitize_metadata_field(&g.name))
                        .unwrap_or_else(|| format!("Vestimenta ({})", gid.as_str()));
                    let compact_name = truncate_label(&name, 22);
                    (gid.as_str().to_string(), compact_name, true, String::new())
                }
                _ => {
                    let reason = if has_project_garments {
                        "Escolha uma vestimenta do projeto antes de clicar em Aplicar (LIS-02)."
                            .to_string()
                    } else {
                        "Adicione ou cadastre uma vestimenta no projeto via \"Catálogo / + Nova\" para associar este conjunto (LIS-02)."
                            .to_string()
                    };
                    (
                        String::new(),
                        if has_project_garments {
                            "Escolher vestimenta…".to_string()
                        } else {
                            "Sem vestimenta no projeto".to_string()
                        },
                        false,
                        reason,
                    )
                }
            };

            DemandUnresolvedBucketRow {
                bucket_index: i32::try_from(idx).unwrap_or(i32::MAX),
                source_label: sanitize_metadata_field(&bucket.source_label).into(),
                record_count: i32::try_from(bucket.record_ids.len()).unwrap_or(i32::MAX),
                total_units: i32::try_from(bucket.total_quantity).unwrap_or(i32::MAX),
                stats_label: format!(
                    "{} · {}",
                    plural(bucket.record_ids.len() as u64, "linha", "linhas"),
                    plural(bucket.total_quantity, "un", "un"),
                )
                .into(),
                selected_garment_id: selected_id.into(),
                selected_garment_label: selected_label.into(),
                can_apply,
                apply_blocked_reason: blocked_reason.into(),
            }
        })
        .collect();

    bridge.set_demand_unresolved_buckets(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn project_virtual_rows(
    bridge: &AppBridge<'_>,
    project: &Project,
    summary: &ProjectSummary,
    catalog: &Catalog,
    cat_ui: &CatalogUiState,
    demand_ui: &mut DemandUiState,
) {
    // Index pending issues from ProjectSummary once in O(N), eliminating O(N^2) scans (#7).
    let pending_issues_by_record: HashMap<&RecordId, &[PendingRecordIssue]> = summary
        .pending_records
        .iter()
        .map(|entry| (&entry.record_id, entry.issues.as_slice()))
        .collect();

    // Group project records by garment_id preserving record order in O(N).
    let mut records_by_garment: HashMap<&GarmentId, Vec<&grade_core::records::ProductionRecord>> =
        HashMap::with_capacity(project.garments().len());
    for rec in project.records() {
        if let Some(ref gid) = rec.garment_id {
            records_by_garment.entry(gid).or_default().push(rec);
        }
    }

    let mut rows = Vec::with_capacity(project.records().len() + project.garments().len() * 4);
    let mut y_px = 0i32;
    demand_ui.record_y_offsets.clear();

    for gid in project.garments() {
        let garment = catalog.garment(gid);
        let garment_name = garment
            .map(|g| sanitize_metadata_field(&g.name))
            .unwrap_or_else(|| format!("Vestimenta ({})", gid.as_str()));
        let (rep_kind, icon_name, thumb) = match garment {
            Some(g) => {
                let (rk, ic, img, _) = project_representation_cached(
                    &g.representation,
                    cat_ui.cached_garment_thumb(&g.id),
                );
                (rk, ic, img)
            }
            None => (0, String::new(), slint::Image::default()),
        };

        let garment_records = records_by_garment
            .get(gid)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let g_rec_count = garment_records.len();
        let g_units: u64 = garment_records
            .iter()
            .filter_map(|r| r.quantity.map(|q| q.get()))
            .sum();
        let collapsed = demand_ui.collapsed_garments.contains(gid);

        // Kind 0: Garment block header
        rows.push(DemandVirtualRow {
            row_kind: 0,
            garment_id: gid.as_str().into(),
            garment_name: garment_name.clone().into(),
            record_id: "".into(),
            row_number: 0,
            collapsed,
            rep_kind,
            icon_name: icon_name.into(),
            image: thumb,
            stats_label: format!(
                "{} · {}",
                plural(g_rec_count as u64, "registro", "registros"),
                plural(g_units, "unidade", "unidades"),
            )
            .into(),
            variations: ModelRc::default(),
            name_text: "".into(),
            number_text: "".into(),
            group_label: "".into(),
            group_pending: false,
            size_label: "".into(),
            size_pending: false,
            variation_label: "".into(),
            variation_pending: false,
            quantity_text: "".into(),
            quantity_invalid: false,
            status_badge: "".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        });
        y_px = y_px.saturating_add(ROW_HEIGHT_GARMENT_HEADER);

        if collapsed {
            continue;
        }

        // Kind 1: Variations bar scoped strictly to this garment in this project (LIS-04)
        let variation_chips: Vec<DemandVariationChip> = project
            .variations_for(gid)
            .iter()
            .map(|v| DemandVariationChip {
                id: v.id.as_str().into(),
                name: sanitize_metadata_field(&v.name).into(),
                garment_id: gid.as_str().into(),
            })
            .collect();
        rows.push(DemandVirtualRow {
            row_kind: 1,
            garment_id: gid.as_str().into(),
            garment_name: garment_name.clone().into(),
            record_id: "".into(),
            row_number: 0,
            collapsed: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            stats_label: "".into(),
            variations: ModelRc::from(Rc::new(VecModel::from(variation_chips))),
            name_text: "".into(),
            number_text: "".into(),
            group_label: "".into(),
            group_pending: false,
            size_label: "".into(),
            size_pending: false,
            variation_label: "".into(),
            variation_pending: false,
            quantity_text: "".into(),
            quantity_invalid: false,
            status_badge: "".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        });
        y_px = y_px.saturating_add(ROW_HEIGHT_VARIATIONS_BAR);

        // Kind 2: Table column header (only when block has records)
        if !garment_records.is_empty() {
            rows.push(DemandVirtualRow {
                row_kind: 2,
                garment_id: gid.as_str().into(),
                garment_name: garment_name.clone().into(),
                record_id: "".into(),
                row_number: 0,
                collapsed: false,
                rep_kind: 0,
                icon_name: "".into(),
                image: slint::Image::default(),
                stats_label: "".into(),
                variations: ModelRc::default(),
                name_text: "".into(),
                number_text: "".into(),
                group_label: "".into(),
                group_pending: false,
                size_label: "".into(),
                size_pending: false,
                variation_label: "".into(),
                variation_pending: false,
                quantity_text: "".into(),
                quantity_invalid: false,
                status_badge: "".into(),
                is_ready: true,
                is_highlighted: false,
                is_last_in_block: false,
            });
            y_px = y_px.saturating_add(ROW_HEIGHT_COLUMN_HEADER);
        }

        // Kind 3: ProductionRecord rows (virtualized in ListView)
        let last_idx = garment_records.len().saturating_sub(1);
        for (idx, rec) in garment_records.iter().enumerate() {
            let issues = pending_issues_by_record
                .get(&rec.id)
                .copied()
                .unwrap_or(&[]);
            let is_ready = issues.is_empty();

            let group_pending = issues
                .iter()
                .any(|item| item.issue == RecordIssue::UnresolvedGroup);
            let group_label = match rec.group_id.as_ref() {
                Some(sgid) => catalog
                    .size_group(gid, sgid)
                    .map(|g| sanitize_metadata_field(&g.name))
                    .unwrap_or_else(|| "Grupo inválido".to_string()),
                None => rec
                    .source_group
                    .as_deref()
                    .map(|s| format!("\"{}\" !", sanitize_metadata_field(s)))
                    .unwrap_or_else(|| "Escolher…".to_string()),
            };

            let size_pending = issues
                .iter()
                .any(|item| item.issue == RecordIssue::UnresolvedSize);
            let size_label = match (rec.group_id.as_ref(), rec.size_id.as_ref()) {
                (Some(sgid), Some(sid)) => catalog
                    .size_group(gid, sgid)
                    .and_then(|g| g.size(sid))
                    .map(|s| sanitize_metadata_field(&s.label))
                    .unwrap_or_else(|| "Tam. !".to_string()),
                _ => rec
                    .source_size
                    .as_deref()
                    .map(|s| format!("\"{}\" !", sanitize_metadata_field(s)))
                    .unwrap_or_else(|| "Tam…".to_string()),
            };

            let variation_pending = issues
                .iter()
                .any(|item| item.issue == RecordIssue::UnresolvedVariation);
            let variation_label = match rec.variation_id.as_ref() {
                Some(vid) => project
                    .variations_for(gid)
                    .iter()
                    .find(|v| &v.id == vid)
                    .map(|v| sanitize_metadata_field(&v.name))
                    .unwrap_or_else(|| "Var. !".to_string()),
                None => match rec.source_variation.as_deref() {
                    Some(raw) if !raw.trim().is_empty() => {
                        format!("\"{}\" !", sanitize_metadata_field(raw))
                    }
                    _ => "—".to_string(),
                },
            };

            let (quantity_text, quantity_invalid) =
                if let Some(invalid_draft) = demand_ui.invalid_qty_drafts.get(&rec.id) {
                    (sanitize_metadata_field(invalid_draft), true)
                } else if let Some(qty) = rec.quantity {
                    (qty.get().to_string(), false)
                } else {
                    (
                        rec.source_quantity
                            .as_deref()
                            .map(sanitize_metadata_field)
                            .unwrap_or_default(),
                        true,
                    )
                };

            let status_badge = if is_ready && !quantity_invalid {
                "● [OK]"
            } else {
                "▲ [Rev]"
            };

            demand_ui.record_y_offsets.insert(rec.id.clone(), y_px);
            rows.push(DemandVirtualRow {
                row_kind: 3,
                garment_id: gid.as_str().into(),
                garment_name: garment_name.clone().into(),
                record_id: rec.id.as_str().into(),
                row_number: i32::try_from(idx + 1).unwrap_or(i32::MAX),
                collapsed: false,
                rep_kind: 0,
                icon_name: "".into(),
                image: slint::Image::default(),
                stats_label: "".into(),
                variations: ModelRc::default(),
                name_text: rec
                    .name
                    .as_deref()
                    .map(sanitize_metadata_field)
                    .unwrap_or_default()
                    .into(),
                number_text: rec
                    .number
                    .as_deref()
                    .map(sanitize_metadata_field)
                    .unwrap_or_default()
                    .into(),
                group_label: group_label.into(),
                group_pending,
                size_label: size_label.into(),
                size_pending,
                variation_label: variation_label.into(),
                variation_pending,
                quantity_text: quantity_text.into(),
                quantity_invalid,
                status_badge: status_badge.into(),
                is_ready: is_ready && !quantity_invalid,
                is_highlighted: demand_ui.highlighted_record_id.as_ref() == Some(&rec.id),
                is_last_in_block: idx == last_idx,
            });
            y_px = y_px.saturating_add(ROW_HEIGHT_RECORD);
        }

        // Kind 4: Persistent "+ Adicionar linha" footer at end of garment block (LIS-01)
        rows.push(DemandVirtualRow {
            row_kind: 4,
            garment_id: gid.as_str().into(),
            garment_name: garment_name.into(),
            record_id: "".into(),
            row_number: 0,
            collapsed: false,
            rep_kind: 0,
            icon_name: "".into(),
            image: slint::Image::default(),
            stats_label: "".into(),
            variations: ModelRc::default(),
            name_text: "".into(),
            number_text: "".into(),
            group_label: "".into(),
            group_pending: false,
            size_label: "".into(),
            size_pending: false,
            variation_label: "".into(),
            variation_pending: false,
            quantity_text: "".into(),
            quantity_invalid: false,
            status_badge: "".into(),
            is_ready: true,
            is_highlighted: false,
            is_last_in_block: false,
        });
        y_px = y_px.saturating_add(ROW_HEIGHT_BLOCK_FOOTER);
    }

    sync_virtual_rows_in_place(bridge, demand_ui, rows);
}

fn sync_virtual_rows_in_place(
    bridge: &AppBridge<'_>,
    demand_ui: &mut DemandUiState,
    rows: Vec<DemandVirtualRow>,
) {
    if !demand_ui.virtual_rows_bound {
        bridge.set_demand_virtual_rows(ModelRc::from(Rc::clone(&demand_ui.virtual_rows_model)));
        demand_ui.virtual_rows_bound = true;
    }

    let model = &demand_ui.virtual_rows_model;
    let old_len = model.row_count();
    let new_len = rows.len();
    let common = old_len.min(new_len);

    // Mutate the persistent VecModel in-place so ListView never tears down mounted delegates (#2).
    for (idx, next) in rows.into_iter().enumerate() {
        if idx < common {
            if let Some(prev) = model.row_data(idx)
                && !virtual_row_eq(&prev, &next)
            {
                model.set_row_data(idx, next);
            }
        } else {
            model.push(next);
        }
    }
    while model.row_count() > new_len {
        model.remove(model.row_count() - 1);
    }
}

fn virtual_row_eq(a: &DemandVirtualRow, b: &DemandVirtualRow) -> bool {
    let same_vars = a.variations.row_count() == b.variations.row_count()
        && (0..a.variations.row_count())
            .all(|i| a.variations.row_data(i) == b.variations.row_data(i));
    a.row_kind == b.row_kind
        && a.garment_id == b.garment_id
        && a.garment_name == b.garment_name
        && a.record_id == b.record_id
        && a.row_number == b.row_number
        && a.collapsed == b.collapsed
        && a.rep_kind == b.rep_kind
        && a.icon_name == b.icon_name
        && a.image == b.image
        && a.stats_label == b.stats_label
        && same_vars
        && a.name_text == b.name_text
        && a.number_text == b.number_text
        && a.group_label == b.group_label
        && a.group_pending == b.group_pending
        && a.size_label == b.size_label
        && a.size_pending == b.size_pending
        && a.variation_label == b.variation_label
        && a.variation_pending == b.variation_pending
        && a.quantity_text == b.quantity_text
        && a.quantity_invalid == b.quantity_invalid
        && a.status_badge == b.status_badge
        && a.is_ready == b.is_ready
        && a.is_highlighted == b.is_highlighted
        && a.is_last_in_block == b.is_last_in_block
}

fn project_pending_issues_drawer(
    bridge: &AppBridge<'_>,
    project: &Project,
    summary: &ProjectSummary,
    catalog: &Catalog,
) {
    // Build 1-based line numbers per garment (or globally for unresolved records).
    let mut garment_seq: HashMap<GarmentId, usize> = HashMap::new();
    let mut unresolved_seq = 0usize;
    let mut line_labels: HashMap<&RecordId, (String, bool)> =
        HashMap::with_capacity(project.records().len());

    for rec in project.records() {
        let name_suffix = rec
            .name
            .as_deref()
            .map(sanitize_metadata_field)
            .filter(|s| !s.is_empty())
            .map(|s| format!(" ({s})"))
            .unwrap_or_default();
        if let Some(ref gid) = rec.garment_id {
            let entry = garment_seq.entry(gid.clone()).or_insert(0);
            *entry += 1;
            line_labels.insert(&rec.id, (format!("Linha #{}{name_suffix}", *entry), false));
        } else {
            unresolved_seq += 1;
            line_labels.insert(
                &rec.id,
                (
                    format!("Sem vestimenta · #{unresolved_seq}{name_suffix}"),
                    true,
                ),
            );
        }
    }

    let rows: Vec<DemandPendingIssueRow> = summary
        .pending_records
        .iter()
        .map(|pending| {
            let (line_label, is_unresolved_bucket) = line_labels
                .get(&pending.record_id)
                .cloned()
                .unwrap_or_else(|| (format!("Registro {}", pending.record_id.as_str()), false));
            let rec = project.record(&pending.record_id);
            let mut issue_summary = pending
                .issues
                .first()
                .map(|item| describe_record_issue(&item.issue, rec, catalog))
                .unwrap_or_else(|| "Linha pendente de revisão.".to_string());
            if pending.issues.len() > 1 {
                let extra = pending.issues.len() - 1;
                issue_summary.push_str(&format!(" (+{})", plural(extra as u64, "outra", "outras")));
            }
            DemandPendingIssueRow {
                record_id: pending.record_id.as_str().into(),
                line_label: line_label.into(),
                issue_summary: issue_summary.into(),
                is_unresolved_bucket,
            }
        })
        .collect();

    bridge.set_demand_pending_issues(ModelRc::from(Rc::new(VecModel::from(rows))));
}

fn describe_record_issue(
    issue: &RecordIssue,
    rec: Option<&grade_core::records::ProductionRecord>,
    _catalog: &Catalog,
) -> String {
    match issue {
        RecordIssue::UnresolvedGarment | RecordIssue::GarmentNotInProject => {
            if let Some(src) = rec.and_then(|r| r.source_garment.as_deref()) {
                format!(
                    "Vestimenta \"{}\" aguardando associação em lote (LIS-02)",
                    sanitize_metadata_field(src)
                )
            } else {
                "Aguardando associação de vestimenta (LIS-02)".to_string()
            }
        }
        RecordIssue::UnresolvedGroup => {
            if let Some(src) = rec.and_then(|r| r.source_group.as_deref()) {
                format!(
                    "Grupo \"{}\" pendente de seleção na vestimenta",
                    sanitize_metadata_field(src)
                )
            } else {
                "Grupo de tamanhos pendente".to_string()
            }
        }
        RecordIssue::UnresolvedSize => {
            if let Some(src) = rec.and_then(|r| r.source_size.as_deref()) {
                format!(
                    "Tamanho \"{}\" precisa ser confirmado no grupo atual",
                    sanitize_metadata_field(src)
                )
            } else {
                "Tamanho pendente de seleção".to_string()
            }
        }
        RecordIssue::UnresolvedVariation => {
            if let Some(src) = rec.and_then(|r| r.source_variation.as_deref()) {
                format!(
                    "Variação \"{}\" não cadastrada na vestimenta",
                    sanitize_metadata_field(src)
                )
            } else {
                "Variação pendente de revisão na vestimenta".to_string()
            }
        }
        RecordIssue::InvalidOrMissingQuantity => {
            "Quantidade vazia ou inválida (deve ser inteira positiva)".to_string()
        }
    }
}

pub(crate) fn project_cell_picker(
    bridge: &AppBridge<'_>,
    project: &Project,
    catalog: &Catalog,
    demand_ui: &DemandUiState,
) {
    match &demand_ui.cell_picker {
        DemandCellPickerState::None => {
            clear_cell_picker_props(bridge);
        }
        DemandCellPickerState::Group { record_id } => {
            let Some(rec) = project.record(record_id) else {
                clear_cell_picker_props(bridge);
                return;
            };
            let Some(ref gid) = rec.garment_id else {
                clear_cell_picker_props(bridge);
                return;
            };
            let Some(garment) = catalog.garment(gid) else {
                clear_cell_picker_props(bridge);
                return;
            };
            let rec_label = record_display_name(rec);
            let options: Vec<DemandPickerOption> = garment
                .size_groups
                .iter()
                .map(|g| DemandPickerOption {
                    id: g.id.as_str().into(),
                    label: sanitize_metadata_field(&g.name).into(),
                    detail: plural(g.sizes().len() as u64, "tam.", "tams.").into(),
                    selected: rec.group_id.as_ref() == Some(&g.id),
                    action_kind: 0,
                })
                .collect();
            bridge.set_demand_cell_picker_kind(1);
            bridge.set_demand_cell_picker_record_id(record_id.as_str().into());
            bridge.set_demand_cell_picker_title(
                format!(
                    "Escolher grupo ({}) · {rec_label}",
                    sanitize_metadata_field(&garment.name)
                )
                .into(),
            );
            bridge.set_demand_cell_picker_subtitle(
                "Trocar de grupo em uma linha já preenchida limpa o tamanho para conferência no novo grupo (LIS-01)."
                    .into(),
            );
            bridge.set_demand_cell_picker_options(ModelRc::from(Rc::new(VecModel::from(options))));
        }
        DemandCellPickerState::Size {
            record_id,
            after_group_change,
        } => {
            let Some(rec) = project.record(record_id) else {
                clear_cell_picker_props(bridge);
                return;
            };
            let Some(ref gid) = rec.garment_id else {
                clear_cell_picker_props(bridge);
                return;
            };
            let Some(ref sgid) = rec.group_id else {
                clear_cell_picker_props(bridge);
                return;
            };
            let group_name = catalog
                .size_group(gid, sgid)
                .map(|g| sanitize_metadata_field(&g.name))
                .unwrap_or_else(|| "Grupo".to_string());
            let sizes = project
                .available_sizes_for_record(catalog, record_id)
                .unwrap_or_default();
            let options: Vec<DemandPickerOption> = sizes
                .into_iter()
                .map(|sz| DemandPickerOption {
                    id: sz.id.as_str().into(),
                    label: sanitize_metadata_field(&sz.label).into(),
                    detail: "".into(),
                    selected: rec.size_id.as_ref() == Some(&sz.id),
                    action_kind: 0,
                })
                .collect();
            let rec_label = record_display_name(rec);
            bridge.set_demand_cell_picker_kind(2);
            bridge.set_demand_cell_picker_record_id(record_id.as_str().into());
            bridge.set_demand_cell_picker_title(
                format!("Escolher tamanho (Grupo: {group_name}) · {rec_label}").into(),
            );
            let subtitle = if *after_group_change {
                format!(
                    "O tamanho anterior foi limpo ao trocar para o grupo {group_name}; escolha um tamanho válido abaixo (U05 / LIS-01)."
                )
            } else {
                format!("Tamanhos válidos cadastrados no grupo {group_name}.")
            };
            bridge.set_demand_cell_picker_subtitle(subtitle.into());
            bridge.set_demand_cell_picker_options(ModelRc::from(Rc::new(VecModel::from(options))));
        }
        DemandCellPickerState::Variation { record_id } => {
            let Some(rec) = project.record(record_id) else {
                clear_cell_picker_props(bridge);
                return;
            };
            let Some(ref gid) = rec.garment_id else {
                clear_cell_picker_props(bridge);
                return;
            };
            let garment_name = catalog
                .garment(gid)
                .map(|g| sanitize_metadata_field(&g.name))
                .unwrap_or_else(|| "Vestimenta".to_string());
            let rec_label = record_display_name(rec);
            let mut options = Vec::new();
            // Action 1: Clear variation ("Sem variação")
            options.push(DemandPickerOption {
                id: "".into(),
                label: "Sem variação".into(),
                detail: "".into(),
                selected: rec.variation_id.is_none() && rec.source_variation.is_none(),
                action_kind: 1,
            });
            // Action 0: Variations registered ONLY on this garment in this project (LIS-04)
            let existing_vars = project.variations_for(gid);
            for var in existing_vars {
                options.push(DemandPickerOption {
                    id: var.id.as_str().into(),
                    label: sanitize_metadata_field(&var.name).into(),
                    detail: "".into(),
                    selected: rec.variation_id.as_ref() == Some(&var.id),
                    action_kind: 0,
                });
            }
            // Action 2: Unmatched imported/deleted variation -> offer registering on this garment + assigning
            let mut subtitle = format!(
                "Somente variações cadastradas em \"{garment_name}\" neste projeto são exibidas (LIS-04)."
            );
            if rec.variation_id.is_none()
                && let Some(raw_src) = rec.source_variation.as_deref()
            {
                let trimmed = sanitize_metadata_field(raw_src);
                if !trimmed.is_empty() {
                    let already_exists = existing_vars
                        .iter()
                        .any(|v| normalize_search_key(&v.name) == normalize_search_key(&trimmed));
                    if !already_exists {
                        options.push(DemandPickerOption {
                            id: trimmed.clone().into(),
                            label: format!("Cadastrar \"{trimmed}\" e associar").into(),
                            detail: "nova variação".into(),
                            selected: false,
                            action_kind: 2,
                        });
                    }
                    subtitle = format!(
                        "Variação importada \"{trimmed}\" não está vinculada em \"{garment_name}\". Associe a uma existente, cadastre ou limpe."
                    );
                }
            }
            bridge.set_demand_cell_picker_kind(3);
            bridge.set_demand_cell_picker_record_id(record_id.as_str().into());
            bridge.set_demand_cell_picker_title(
                format!("Escolher variação ({garment_name}) · {rec_label}").into(),
            );
            bridge.set_demand_cell_picker_subtitle(subtitle.into());
            bridge.set_demand_cell_picker_options(ModelRc::from(Rc::new(VecModel::from(options))));
        }
        DemandCellPickerState::BucketGarment {
            bucket_index,
            source_label,
        } => {
            let key = normalize_search_key(source_label);
            let selected = demand_ui.bucket_selected_garments.get(&key);
            let options: Vec<DemandPickerOption> = project
                .garments()
                .iter()
                .map(|gid| {
                    let name = catalog
                        .garment(gid)
                        .map(|g| sanitize_metadata_field(&g.name))
                        .unwrap_or_else(|| format!("Vestimenta ({})", gid.as_str()));
                    DemandPickerOption {
                        id: gid.as_str().into(),
                        label: name.into(),
                        detail: "no projeto".into(),
                        selected: selected == Some(gid),
                        action_kind: 0,
                    }
                })
                .collect();
            bridge.set_demand_cell_picker_kind(4);
            bridge.set_demand_cell_picker_record_id(bucket_index.to_string().into());
            bridge.set_demand_cell_picker_title(
                format!(
                    "Vestimenta do projeto para \"{}\"",
                    sanitize_metadata_field(source_label)
                )
                .into(),
            );
            let subtitle = if options.is_empty() {
                "Nenhuma vestimenta no projeto ainda. Use \"Catálogo / + Nova\" para escolher ou cadastrar uma vestimenta."
                    .to_string()
            } else {
                "Escolha a vestimenta destino do projeto e clique em Aplicar para associar todo o conjunto em lote (LIS-02)."
                    .to_string()
            };
            bridge.set_demand_cell_picker_subtitle(subtitle.into());
            bridge.set_demand_cell_picker_options(ModelRc::from(Rc::new(VecModel::from(options))));
        }
    }
}

pub(crate) fn clear_cell_picker_props(bridge: &AppBridge<'_>) {
    bridge.set_demand_cell_picker_kind(0);
    bridge.set_demand_cell_picker_title("".into());
    bridge.set_demand_cell_picker_subtitle("".into());
    bridge.set_demand_cell_picker_record_id("".into());
    bridge.set_demand_cell_picker_options(ModelRc::from(Rc::new(
        VecModel::<DemandPickerOption>::default(),
    )));
}

pub(crate) fn clear_add_variation_props(bridge: &AppBridge<'_>) {
    bridge.set_demand_add_variation_open(false);
    bridge.set_demand_add_variation_garment_name("".into());
    bridge.set_demand_add_variation_input("".into());
    bridge.set_demand_add_variation_error("".into());
}

pub(crate) fn clear_confirm_props(bridge: &AppBridge<'_>) {
    bridge.set_demand_confirm_kind(DemandConfirmKind::None);
    bridge.set_demand_confirm_title("".into());
    bridge.set_demand_confirm_body("".into());
    bridge.set_demand_confirm_detail("".into());
    bridge.set_demand_confirm_action_label("".into());
    bridge.set_demand_confirm_is_neutral(false);
    bridge.set_demand_confirm_error("".into());
}

pub(crate) fn clear_add_garment_modal_props(bridge: &AppBridge<'_>) {
    bridge.set_demand_add_garment_open(false);
    bridge.set_demand_add_garment_title("".into());
    bridge.set_demand_add_garment_subtitle("".into());
    bridge.set_demand_add_garment_tree_open(false);
    bridge.set_demand_add_garment_tree_query("".into());
    bridge.set_demand_add_garment_tree_rows(ModelRc::from(Rc::new(
        VecModel::<TreeSearchRow>::default(),
    )));
    bridge.set_demand_add_garment_selected_id("".into());
    bridge.set_demand_add_garment_selected_label("".into());
    bridge.set_demand_add_garment_highlighted_path("".into());
    bridge.set_demand_add_garment_highlighted_index(-1);
    bridge.set_demand_add_garment_highlighted_y_px(0);
    bridge.set_demand_add_garment_selected_already_in_project(false);
    bridge.set_demand_add_garment_can_confirm(false);
    bridge.set_demand_add_garment_confirm_label("Adicionar ao projeto".into());
    bridge.set_demand_add_garment_blocked_reason("".into());
    bridge.set_demand_add_garment_error("".into());
    bridge.set_demand_add_garment_create_open(false);
    bridge.set_demand_add_garment_create_parent_id("".into());
    bridge.set_demand_add_garment_create_parent_label("".into());
    bridge.set_demand_add_garment_create_sections(ModelRc::from(Rc::new(VecModel::<
        CatalogMoveDestination,
    >::default())));
    bridge.set_demand_add_garment_create_name("".into());
    bridge.set_demand_add_garment_create_error("".into());
}

/// Projects `AddProjectGarmentDialog` reusing `GTreeSearchSelect` (`CAT-01`, `CAT-03`, `CAT-04`, `LIS-03`).
pub(crate) fn project_add_garment_modal(
    bridge: &AppBridge<'_>,
    project: &Project,
    catalog: &Catalog,
    cat_ui: &CatalogUiState,
    demand_ui: &mut DemandUiState,
) {
    let modal = &mut demand_ui.add_garment_modal;
    bridge.set_demand_add_garment_open(modal.open);
    if !modal.open {
        return;
    }

    let is_bucket_mode = modal.bucket_source_label.is_some();
    if let Some(ref label) = modal.bucket_source_label {
        bridge.set_demand_add_garment_title(
            format!(
                "Associar conjunto \"{}\" ({})",
                sanitize_metadata_field(label),
                plural(modal.bucket_record_ids.len() as u64, "linha", "linhas"),
            )
            .into(),
        );
        bridge.set_demand_add_garment_subtitle(
            "Escolha uma vestimenta do catálogo (ou cadastre uma nova abaixo). Se ainda não estiver no projeto, ela será incluída automaticamente antes da associação (LIS-02)."
                .into(),
        );
    } else {
        bridge.set_demand_add_garment_title("Adicionar vestimenta ao projeto (LIS-03)".into());
        bridge.set_demand_add_garment_subtitle(
            "Percorra o catálogo compartilhado (CAT-01 / CAT-03). Vestimentas já incluídas aparecem marcadas e não podem ser duplicadas."
                .into(),
        );
    }

    // Build GTreeSearchSelect rows preserving unique ancestor paths (CAT-03).
    let search_tree = catalog.search_garments(&modal.tree_search.query);
    let mut rows = Vec::new();
    let mut visible_garments = Vec::new();
    let mut garment_positions = HashMap::new();
    let mut path_names = Vec::new();
    let mut y_px = 0i32;

    for node in &search_tree {
        flatten_demand_search_section(
            node,
            0,
            &mut path_names,
            modal.tree_search.selected_garment_id.as_ref(),
            project.garments(),
            cat_ui,
            &mut rows,
            &mut visible_garments,
            &mut garment_positions,
            &mut y_px,
        );
    }

    modal.tree_search.visible_garment_ids = visible_garments;
    modal.tree_search.garment_row_positions = garment_positions;

    if modal
        .tree_search
        .highlighted_garment_id
        .as_ref()
        .is_none_or(|id| !modal.tree_search.garment_row_positions.contains_key(id))
    {
        modal.tree_search.highlighted_garment_id = modal
            .tree_search
            .selected_garment_id
            .as_ref()
            .filter(|id| modal.tree_search.garment_row_positions.contains_key(*id))
            .cloned()
            .or_else(|| modal.tree_search.visible_garment_ids.first().cloned());
    }

    let mut highlighted_idx = -1i32;
    let mut highlighted_y = 0i32;
    let mut highlighted_path = String::new();
    if let Some(ref hid) = modal.tree_search.highlighted_garment_id
        && let Some(&(row_idx, row_y)) = modal.tree_search.garment_row_positions.get(hid)
        && let Some(row) = rows.get_mut(row_idx)
    {
        row.is_highlighted = true;
        highlighted_idx = i32::try_from(row_idx).unwrap_or(-1);
        highlighted_y = row_y;
        highlighted_path = row.full_path.to_string();
    }

    bridge.set_demand_add_garment_tree_open(modal.tree_search.open);
    if bridge.get_demand_add_garment_tree_query().as_str() != modal.tree_search.query {
        bridge.set_demand_add_garment_tree_query(modal.tree_search.query.clone().into());
    }
    bridge.set_demand_add_garment_tree_rows(ModelRc::from(Rc::new(VecModel::from(rows))));
    bridge.set_demand_add_garment_highlighted_path(highlighted_path.into());
    bridge.set_demand_add_garment_highlighted_y_px(highlighted_y);
    bridge.set_demand_add_garment_highlighted_index(highlighted_idx);

    let selected_id = modal.tree_search.selected_garment_id.clone();
    let selected_label = selected_id
        .as_ref()
        .and_then(|gid| catalog.garment(gid))
        .map(|g| sanitize_metadata_field(&g.name))
        .unwrap_or_default();
    let already_in_project = selected_id
        .as_ref()
        .is_some_and(|gid| project.garments().contains(gid));

    let (can_confirm, confirm_label, blocked_reason) = match (&selected_id, is_bucket_mode) {
        (None, true) => (
            false,
            "Associar conjunto".to_string(),
            "Selecione uma vestimenta no catálogo para associar este conjunto (LIS-02)."
                .to_string(),
        ),
        (None, false) => (
            false,
            "Adicionar ao projeto".to_string(),
            "Selecione uma vestimenta no catálogo para incluir no projeto (LIS-03).".to_string(),
        ),
        (Some(_), true) => (
            true,
            if already_in_project {
                "Associar conjunto".to_string()
            } else {
                "Incluir e associar conjunto".to_string()
            },
            String::new(),
        ),
        (Some(_), false) if already_in_project => (
            false,
            "Adicionar ao projeto".to_string(),
            format!(
                "\"{selected_label}\" já está incluída neste projeto; inclusão duplicada não é permitida (LIS-03 / CAT-01)."
            ),
        ),
        (Some(_), false) => (true, "Adicionar ao projeto".to_string(), String::new()),
    };

    bridge.set_demand_add_garment_selected_id(
        selected_id
            .as_ref()
            .map(|id| id.as_str())
            .unwrap_or("")
            .into(),
    );
    bridge.set_demand_add_garment_selected_label(selected_label.into());
    bridge
        .set_demand_add_garment_selected_already_in_project(!is_bucket_mode && already_in_project);
    bridge.set_demand_add_garment_can_confirm(can_confirm);
    bridge.set_demand_add_garment_confirm_label(confirm_label.into());
    bridge.set_demand_add_garment_blocked_reason(blocked_reason.into());

    // Contextual garment creation section list (CAT-04 — Root excluded; garments require parent section).
    let mut section_dests = Vec::new();
    let mut sec_path = Vec::new();
    collect_section_destinations(
        catalog.sections(),
        0,
        &mut sec_path,
        modal.create_parent_id.as_ref(),
        &mut section_dests,
    );
    if modal.create_parent_id.is_none()
        && let Some(first) = section_dests.first_mut()
    {
        modal.create_parent_id = Some(SectionId::new(first.id.to_string()));
        first.selected = true;
    }
    let create_parent_label = modal
        .create_parent_id
        .as_ref()
        .and_then(|sid| catalog.section_path(sid))
        .map(|path| {
            path.into_iter()
                .map(|s| sanitize_metadata_field(&s.name))
                .collect::<Vec<_>>()
                .join(" / ")
        })
        .unwrap_or_else(|| "Nenhuma seção disponível no catálogo".to_string());

    bridge.set_demand_add_garment_create_open(modal.create_open);
    bridge.set_demand_add_garment_create_parent_id(
        modal
            .create_parent_id
            .as_ref()
            .map(|id| id.as_str())
            .unwrap_or("")
            .into(),
    );
    bridge.set_demand_add_garment_create_parent_label(create_parent_label.into());
    bridge.set_demand_add_garment_create_sections(ModelRc::from(Rc::new(VecModel::from(
        section_dests,
    ))));
}

/// Moves keyboard highlight inside `AddProjectGarmentDialog`'s `GTreeSearchSelect` in-place.
pub(crate) fn move_add_garment_tree_highlight(
    bridge: &AppBridge<'_>,
    modal: &mut AddGarmentModalState,
    delta: i32,
) {
    let ts = &mut modal.tree_search;
    if ts.visible_garment_ids.is_empty() {
        return;
    }
    let prev_id = ts.highlighted_garment_id.clone();
    let cur_pos = prev_id
        .as_ref()
        .and_then(|id| ts.visible_garment_ids.iter().position(|x| x == id));
    let len = ts.visible_garment_ids.len();
    let next_pos = match cur_pos {
        None => {
            if delta < 0 {
                len - 1
            } else {
                0
            }
        }
        Some(idx) => {
            if delta >= 0 {
                (idx + 1) % len
            } else {
                (idx + len - 1) % len
            }
        }
    };
    let new_id = ts.visible_garment_ids[next_pos].clone();
    ts.highlighted_garment_id = Some(new_id.clone());

    let model = bridge.get_demand_add_garment_tree_rows();
    if let Some(ref prev) = prev_id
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
        bridge.set_demand_add_garment_highlighted_path(path);
        bridge.set_demand_add_garment_highlighted_y_px(new_y_px);
        bridge.set_demand_add_garment_highlighted_index(i32::try_from(new_row_idx).unwrap_or(-1));
    }
}

#[allow(clippy::too_many_arguments)]
fn flatten_demand_search_section(
    node: &CatalogSearchSection<'_>,
    depth: i32,
    path_names: &mut Vec<String>,
    selected_garment: Option<&GarmentId>,
    project_garments: &[GarmentId],
    cat_ui: &CatalogUiState,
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
        cat_ui.cached_section_thumb(&node.section.id),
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
            cat_ui.cached_garment_thumb(&garment.id),
        );
        let in_project = project_garments.contains(&garment.id);
        let summary_text = if in_project {
            format!(
                "No projeto · {}",
                plural(garment.size_groups.len() as u64, "grupo", "grupos")
            )
        } else {
            plural(garment.size_groups.len() as u64, "grupo", "grupos")
        };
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
            size_summary: summary_text.into(),
        });
        *y_px = y_px.saturating_add(34);
    }

    for child in &node.sections {
        flatten_demand_search_section(
            child,
            depth + 1,
            path_names,
            selected_garment,
            project_garments,
            cat_ui,
            rows,
            visible_garments,
            garment_positions,
            y_px,
        );
    }

    path_names.pop();
}

fn collect_section_destinations(
    sections: &[CatalogSection],
    depth: i32,
    path_names: &mut Vec<String>,
    selected_id: Option<&SectionId>,
    out: &mut Vec<CatalogMoveDestination>,
) {
    for sec in sections {
        let name = sanitize_metadata_field(&sec.name);
        path_names.push(name.clone());
        let full_path = path_names.join(" / ");
        out.push(CatalogMoveDestination {
            id: sec.id.as_str().into(),
            label: name.into(),
            full_path: full_path.into(),
            depth,
            selected: selected_id == Some(&sec.id),
            is_current: false,
            blocked: false,
            blocked_reason: "".into(),
        });
        collect_section_destinations(&sec.sections, depth + 1, path_names, selected_id, out);
        path_names.pop();
    }
}

pub(crate) fn record_display_name(rec: &grade_core::records::ProductionRecord) -> String {
    match (rec.name.as_deref(), rec.number.as_deref()) {
        (Some(n), Some(num)) => format!(
            "{} #{}",
            sanitize_metadata_field(n),
            sanitize_metadata_field(num)
        ),
        (Some(n), None) => sanitize_metadata_field(n),
        (None, Some(num)) => format!("Nº {}", sanitize_metadata_field(num)),
        (None, None) => format!("Registro {}", rec.id.as_str()),
    }
}

pub(crate) fn format_record_error(err: &RecordError) -> String {
    match err {
        RecordError::EmptyName => "Informe um nome válido para a variação (LIS-04).".to_string(),
        RecordError::DuplicateVariationName => {
            "Já existe uma variação com este nome nesta vestimenta do projeto (LIS-04).".to_string()
        }
        RecordError::UnknownGarment => {
            "A vestimenta selecionada não foi encontrada no catálogo compartilhado.".to_string()
        }
        RecordError::GarmentNotInProject => {
            "Adicione a vestimenta ao projeto antes de associar ou criar linhas (LIS-03)."
                .to_string()
        }
        RecordError::UnknownRecord => {
            "O registro selecionado não existe mais neste projeto.".to_string()
        }
        RecordError::UnknownGroup | RecordError::GroupNotInGarment => {
            "O grupo selecionado não pertence à vestimenta desta linha (LIS-01).".to_string()
        }
        RecordError::RecordMissingGarment => {
            "Associe primeiro a vestimenta desta linha antes de definir grupo ou tamanho (LIS-02)."
                .to_string()
        }
        RecordError::RecordMissingGroup => {
            "Escolha primeiro o grupo de tamanhos desta linha antes de escolher o tamanho (LIS-01)."
                .to_string()
        }
        RecordError::SizeNotInGroup => {
            "O tamanho escolhido não pertence ao grupo atual desta linha (LIS-01).".to_string()
        }
        RecordError::UnknownVariation | RecordError::VariationNotInProjectGarment => {
            "Esta variação não está cadastrada nesta vestimenta do projeto (LIS-04).".to_string()
        }
        RecordError::InvalidQuantity => {
            "Quantidade inválida: informe um número inteiro positivo (maior que zero · LIS-01)."
                .to_string()
        }
    }
}

pub(crate) fn format_garment_selection_error(err: &GarmentSelectionError) -> String {
    match err {
        GarmentSelectionError::UnknownGarment => {
            "Vestimenta não encontrada no catálogo compartilhado (CAT-01).".to_string()
        }
        GarmentSelectionError::AlreadyIncluded => {
            "Esta vestimenta já está incluída no projeto; inclusão duplicada não é permitida (LIS-03)."
                .to_string()
        }
    }
}

fn truncate_label(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{}…", prefix.trim_end())
    } else {
        prefix
    }
}

fn plural(count: u64, singular: &str, plural_word: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {plural_word}")
    }
}
