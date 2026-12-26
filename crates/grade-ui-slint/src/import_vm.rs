#![forbid(unsafe_code)]
//! Off-UI-thread spreadsheet import session, live pre-check analytics, and pure Slint projection
//! for `UI-05` (`IMP-01`, `IMP-02`, `IMP-03`, `U07`, `G`, `TAM-04`, with `IMP-04` gated by `D06`).
//!
//! Architectural guarantees (§7):
//! - `WorkerImportSession` lives exclusively on the dedicated `grade-workspace-io` worker thread:
//!   neither disk I/O, CSV/XLSX parsing, nor full-sheet pre-check scanning ever runs on the UI thread.
//! - The UI receives only a compact `ImportPreviewSnapshot` capped at `MAX_IMPORT_PREVIEW_ROWS` (50)
//!   rows for `ListView` virtualization while pre-check counts span every usable row in the active sheet.
//! - Cell validation highlights (`[Revisão]`, `[zero mantido]`) are evaluated on raw `effective_text()`
//!   values before display sanitization so the sample table is 100% consistent with `grade-core::Project::apply_import`.
//! - Zero `IMP-04` / `D06` heuristics (no client mapping reuse, no suspected-duplicate heuristics,
//!   no automatic disambiguation of homonymous garments).

use std::rc::Rc;

use grade_core::catalog::{Catalog, CatalogSection, normalize_search_key};
use grade_core::import::{ColumnTarget, ImportError, ImportSession};
use grade_core::parse_quantity;
use grade_xlsx::XlsxError;
use slint::{Model, ModelRc, VecModel};

use crate::editor_port::sanitize_metadata_field;
use crate::{
    AppBridge, DemandSummaryRow, ImportColumnHeader, ImportSampleCell, ImportSampleRow,
    ImportSheetTab, ImportTargetOption,
};

/// Maximum number of data rows projected to the Slint sample `ListView` (Cartão 8.2 / §7.3).
pub const MAX_IMPORT_PREVIEW_ROWS: usize = 50;

/// Maximum accepted CSV file size on disk (aligned with `grade-xlsx`'s 32 MiB workbook limit).
pub const MAX_CSV_FILE_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum CSV data rows permitted (aligned with `grade-xlsx`'s 100,000-row structural limit).
pub const MAX_CSV_ROWS: usize = 100_000;

/// Maximum CSV columns permitted (aligned with `grade-xlsx`'s 256-column structural limit).
pub const MAX_CSV_COLUMNS: usize = 256;

/// All supported mapping targets in normative display order (`IMP-02`).
pub const ALL_COLUMN_TARGETS: [ColumnTarget; 8] = [
    ColumnTarget::Ignore,
    ColumnTarget::Name,
    ColumnTarget::Number,
    ColumnTarget::Garment,
    ColumnTarget::Group,
    ColumnTarget::Size,
    ColumnTarget::Variation,
    ColumnTarget::Quantity,
];

/// Metadata about one worksheet inside the loaded workbook (`IMP-01`).
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ImportSheetMeta {
    pub index: usize,
    pub name: String,
    pub usable: bool,
    pub row_count: usize,
}

/// Pre-evaluated display cell computed on the worker thread from raw `effective_text()` so
/// sample highlights always match `grade-core::Project::apply_import` even with control/Bidi chars.
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ImportSampleCellSnapshot {
    pub text: String,
    pub is_monospace: bool,
    pub is_ignored: bool,
    /// `0` = normal, `1` = preserved leading zero (`info`), `2` = review required (`warning`).
    pub highlight_kind: i32,
    pub badge_text: String,
}

/// Compact, UI-safe snapshot projected by the background worker thread after loading,
/// switching sheets, or updating column mappings (`§7.3`).
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ImportPreviewSnapshot {
    pub source_name: String,
    pub source_format: String,
    pub sheets: Vec<ImportSheetMeta>,
    pub active_sheet_index: usize,
    pub headers: Vec<String>,
    pub mapping: Vec<ColumnTarget>,
    pub total_rows: usize,
    pub sample_rows: Vec<Vec<ImportSampleCellSnapshot>>,
    pub valid_units: u64,
    pub units_overflowed: bool,
    pub invalid_quantity_count: usize,
    pub missing_size_count: usize,
    pub leading_zero_count: usize,
    pub leading_zero_example: Option<String>,
    pub has_garment_column: bool,
    pub unresolved_garment_count: usize,
    pub ambiguous_garment_count: usize,
    pub has_size_column: bool,
    pub has_quantity_column: bool,
    pub mapping_error: Option<String>,
}

/// One contextual demand row projected from `grade-core` (`TAM-04`, `U07`).
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct ProjectedDemandRow {
    pub garment_name: String,
    pub group_label: String,
    pub size_label: String,
    pub record_count: usize,
    pub total_quantity: u64,
    pub needs_review: bool,
}

/// Authoritative import session owned exclusively by the `grade-workspace-io` background worker thread.
///
/// Stores only the parsed [`ImportSession`] and compact sheet metadata (without holding a duplicate
/// materialized copy of every row in RAM between operations).
pub struct WorkerImportSession {
    session: ImportSession,
    source_format: String,
    sheets_meta: Vec<ImportSheetMeta>,
}

impl WorkerImportSession {
    /// Builds a worker-owned session from a parsed [`ImportSession`], probing sheet usability once.
    pub fn from_loaded(mut session: ImportSession, source_format: String) -> Self {
        let initial_sheet = session.active_sheet_index();
        let initial_row_count = session.row_count();
        let names: Vec<String> = session
            .sheet_names()
            .into_iter()
            .map(sanitize_metadata_field)
            .collect();
        let mut sheets_meta = Vec::with_capacity(names.len());
        for (idx, name) in names.into_iter().enumerate() {
            if idx == initial_sheet {
                sheets_meta.push(ImportSheetMeta {
                    index: idx,
                    name,
                    usable: true,
                    row_count: initial_row_count,
                });
            } else {
                match session.select_sheet(idx) {
                    Ok(()) => sheets_meta.push(ImportSheetMeta {
                        index: idx,
                        name,
                        usable: true,
                        row_count: session.row_count(),
                    }),
                    Err(_) => sheets_meta.push(ImportSheetMeta {
                        index: idx,
                        name,
                        usable: false,
                        row_count: 0,
                    }),
                }
            }
        }
        // Restore initial active sheet and its freshly suggested column mapping.
        if session.active_sheet_index() != initial_sheet {
            let _ = session.select_sheet(initial_sheet);
        }
        Self {
            session,
            source_format,
            sheets_meta,
        }
    }

    pub fn session(&self) -> &ImportSession {
        &self.session
    }

    /// Switches to another sheet in the workbook (`IMP-01`).
    ///
    /// # Errors
    ///
    /// Returns a clear Portuguese explanation when the selected sheet has no usable headers/rows.
    pub fn select_sheet(&mut self, index: usize) -> Result<(), String> {
        let sheet_name = self
            .sheets_meta
            .get(index)
            .map(|m| m.name.as_str())
            .unwrap_or("selecionada");
        self.session.select_sheet(index).map_err(|err| match err {
            ImportError::NoUsableRows => format!(
                "A aba \"{sheet_name}\" não possui cabeçalho e linhas utilizáveis. Escolha outra aba com dados (IMP-01)."
            ),
            other => format_import_error(&other),
        })
    }

    /// Assigns `target` to `column_index` (`IMP-02`).
    ///
    /// # Errors
    ///
    /// Returns an error if `column_index` is out of bounds.
    pub fn set_column_target(
        &mut self,
        column_index: usize,
        target: ColumnTarget,
    ) -> Result<(), String> {
        self.session
            .set_column_target(column_index, target)
            .map_err(|err| format_import_error(&err))
    }

    /// Atomically moves an exclusive `target` from `from_column` (set to `Ignore`) to `to_column` (`IMP-02`).
    ///
    /// # Errors
    ///
    /// Returns an error if either column index is out of bounds.
    pub fn move_column_target(
        &mut self,
        from_column: usize,
        to_column: usize,
        target: ColumnTarget,
    ) -> Result<(), String> {
        let len = self.session.mapping().len();
        if from_column >= len || to_column >= len {
            return Err(format_import_error(&ImportError::InvalidColumnIndex));
        }
        if target != ColumnTarget::Ignore {
            self.session
                .set_column_target(from_column, ColumnTarget::Ignore)
                .map_err(|err| format_import_error(&err))?;
        }
        self.session
            .set_column_target(to_column, target)
            .map_err(|err| format_import_error(&err))
    }

    /// Computes live pre-check statistics across ALL usable rows in the active sheet and
    /// packages up to [`MAX_IMPORT_PREVIEW_ROWS`] evaluated rows for virtualized Slint display.
    ///
    /// The temporary full-sheet row vector is dropped immediately when this method returns.
    pub fn build_preview(&self, catalog: &Catalog) -> ImportPreviewSnapshot {
        let headers: Vec<String> = self
            .session
            .headers()
            .iter()
            .map(|h| sanitize_metadata_field(h))
            .collect();
        let mapping = self.session.mapping().to_vec();
        let all_rows = self.session.sample_rows(self.session.row_count());
        let total_rows = all_rows.len();

        let col_number = mapping.iter().position(|&t| t == ColumnTarget::Number);
        let col_garment = mapping.iter().position(|&t| t == ColumnTarget::Garment);
        let col_size = mapping.iter().position(|&t| t == ColumnTarget::Size);
        let col_quantity = mapping.iter().position(|&t| t == ColumnTarget::Quantity);

        let mut valid_units = 0u64;
        let mut units_overflowed = false;
        let mut invalid_quantity_count = 0usize;
        let mut missing_size_count = 0usize;
        let mut leading_zero_count = 0usize;
        let mut leading_zero_example: Option<String> = None;
        let mut unresolved_garment_count = 0usize;
        let mut ambiguous_garment_count = 0usize;

        for row in &all_rows {
            if let Some(q_idx) = col_quantity {
                let raw = row.get(q_idx).map(String::as_str).unwrap_or("").trim();
                match parse_quantity(raw) {
                    Ok(qty) => match valid_units.checked_add(qty.get()) {
                        Some(sum) => valid_units = sum,
                        None => {
                            valid_units = u64::MAX;
                            units_overflowed = true;
                        }
                    },
                    Err(_) => {
                        invalid_quantity_count = invalid_quantity_count.saturating_add(1);
                    }
                }
            } else {
                match valid_units.checked_add(1) {
                    Some(sum) => valid_units = sum,
                    None => {
                        valid_units = u64::MAX;
                        units_overflowed = true;
                    }
                }
            }

            if let Some(s_idx) = col_size {
                let raw = row.get(s_idx).map(String::as_str).unwrap_or("").trim();
                if raw.is_empty() {
                    missing_size_count = missing_size_count.saturating_add(1);
                }
            }

            if let Some(n_idx) = col_number {
                let raw = row.get(n_idx).map(String::as_str).unwrap_or("").trim();
                if has_preserved_leading_zero(raw) {
                    leading_zero_count = leading_zero_count.saturating_add(1);
                    if leading_zero_example.is_none() {
                        leading_zero_example = Some(sanitize_metadata_field(raw));
                    }
                }
            }

            if let Some(g_idx) = col_garment {
                let raw = row.get(g_idx).map(String::as_str).unwrap_or("").trim();
                if raw.is_empty() {
                    unresolved_garment_count = unresolved_garment_count.saturating_add(1);
                } else {
                    let match_count = count_catalog_garments_named(catalog, raw);
                    if match_count == 0 {
                        unresolved_garment_count = unresolved_garment_count.saturating_add(1);
                    } else if match_count > 1 {
                        ambiguous_garment_count = ambiguous_garment_count.saturating_add(1);
                    }
                }
            }
        }

        // Evaluate cell highlights from RAW values before display sanitization (M1 parity with grade-core).
        let sample_rows = all_rows
            .iter()
            .take(MAX_IMPORT_PREVIEW_ROWS)
            .map(|row| {
                (0..headers.len())
                    .map(|col_idx| {
                        let raw = row.get(col_idx).map(String::as_str).unwrap_or("").trim();
                        let target = mapping
                            .get(col_idx)
                            .copied()
                            .unwrap_or(ColumnTarget::Ignore);
                        evaluate_sample_cell(raw, target)
                    })
                    .collect()
            })
            .collect();

        let mapping_error = self
            .session
            .validate_mapping()
            .err()
            .map(|err| format_import_error(&err));

        ImportPreviewSnapshot {
            source_name: sanitize_metadata_field(self.session.source_name()),
            source_format: self.source_format.clone(),
            sheets: self.sheets_meta.clone(),
            active_sheet_index: self.session.active_sheet_index(),
            headers,
            mapping,
            total_rows,
            sample_rows,
            valid_units,
            units_overflowed,
            invalid_quantity_count,
            missing_size_count,
            leading_zero_count,
            leading_zero_example,
            has_garment_column: col_garment.is_some(),
            unresolved_garment_count,
            ambiguous_garment_count,
            has_size_column: col_size.is_some(),
            has_quantity_column: col_quantity.is_some(),
            mapping_error,
        }
    }
}

fn evaluate_sample_cell(raw_trimmed: &str, target: ColumnTarget) -> ImportSampleCellSnapshot {
    let display = sanitize_metadata_field(raw_trimmed);
    let display_trimmed = display.trim();
    let is_monospace = matches!(target, ColumnTarget::Number | ColumnTarget::Quantity);
    let is_ignored = target == ColumnTarget::Ignore;

    let (text, highlight_kind, badge_text) = match target {
        ColumnTarget::Number => {
            if has_preserved_leading_zero(raw_trimmed) {
                (display_trimmed.to_owned(), 1, "zero mantido".to_string())
            } else if raw_trimmed.is_empty() {
                ("—".to_string(), 0, String::new())
            } else if display_trimmed.is_empty() {
                ("(oculto)".to_string(), 0, String::new())
            } else {
                (display_trimmed.to_owned(), 0, String::new())
            }
        }
        ColumnTarget::Quantity => {
            if raw_trimmed.is_empty() {
                ("(vazio)".to_string(), 2, "Revisão".to_string())
            } else if parse_quantity(raw_trimmed).is_ok() {
                (display_trimmed.to_owned(), 0, String::new())
            } else {
                let shown = if display_trimmed.is_empty() {
                    "(inválido)".to_string()
                } else {
                    display_trimmed.to_owned()
                };
                (shown, 2, "Revisão".to_string())
            }
        }
        ColumnTarget::Size => {
            if raw_trimmed.is_empty() {
                ("(sem tam.)".to_string(), 2, "Revisão".to_string())
            } else if display_trimmed.is_empty() {
                ("(inválido)".to_string(), 2, "Revisão".to_string())
            } else {
                (display_trimmed.to_owned(), 0, String::new())
            }
        }
        _ => {
            if display_trimmed.is_empty() {
                ("—".to_string(), 0, String::new())
            } else {
                (display_trimmed.to_owned(), 0, String::new())
            }
        }
    };

    ImportSampleCellSnapshot {
        text,
        is_monospace,
        is_ignored,
        highlight_kind,
        badge_text,
    }
}

/// Pending confirmation when the operator selects an exclusive target already bound to another column (`IMP-02`).
#[derive(Debug, Clone, Eq, PartialEq)]
pub struct PendingTargetMove {
    pub target: ColumnTarget,
    pub from_column: usize,
    pub from_label: String,
    pub to_column: usize,
    pub to_label: String,
}

/// UI-thread state for the 2-step Spreadsheet Import Wizard (`UI-05`).
#[derive(Debug, Clone)]
pub struct ImportWizardUiState {
    pub open: bool,
    pub step: i32,
    pub busy: bool,
    /// `true` strictly while a SQLite `CommitProjectImport` write is in flight (blocks cancel/close — C1).
    pub committing: bool,
    pub file_path_input: String,
    /// Tracks whether `file_path_input` was updated by `request_import_file_path_edited`
    /// since the last load/reset (keeps real Slint two-way typing cursor-safe while also
    /// supporting direct callback calls in tests — B1).
    pub path_edited_via_callback: bool,
    pub error_message: String,
    pub preview: Option<ImportPreviewSnapshot>,
    /// Monotonic revision bumped whenever `preview` changes so local UI toggles never rebuild `sample-rows`.
    pub preview_rev: u64,
    pub projected_preview_rev: u64,
    pub editing_column: Option<usize>,
    pub pending_move: Option<PendingTargetMove>,
    /// `0` = Append (safe default), `1` = Replace.
    pub conflict_policy: i32,
    pub dialog_gen: u64,
}

impl Default for ImportWizardUiState {
    fn default() -> Self {
        Self {
            open: false,
            step: 1,
            busy: false,
            committing: false,
            file_path_input: String::new(),
            path_edited_via_callback: false,
            error_message: String::new(),
            preview: None,
            preview_rev: 0,
            projected_preview_rev: 0,
            editing_column: None,
            pending_move: None,
            conflict_policy: 0,
            dialog_gen: 0,
        }
    }
}

impl ImportWizardUiState {
    /// Resets transient wizard state for a fresh opening while advancing the monotonic generation.
    pub fn reset_for_open(&mut self) {
        self.dialog_gen = self.dialog_gen.saturating_add(1);
        self.open = true;
        self.step = 1;
        self.busy = false;
        self.committing = false;
        self.file_path_input.clear();
        self.path_edited_via_callback = false;
        self.error_message.clear();
        self.set_preview(None);
        self.editing_column = None;
        self.pending_move = None;
        self.conflict_policy = 0;
    }

    /// Closes the wizard and invalidates any in-flight background load for the previous opening.
    pub fn close_and_invalidate(&mut self) {
        self.dialog_gen = self.dialog_gen.saturating_add(1);
        self.open = false;
        self.step = 1;
        self.busy = false;
        self.committing = false;
        self.path_edited_via_callback = false;
        self.error_message.clear();
        self.set_preview(None);
        self.editing_column = None;
        self.pending_move = None;
        self.conflict_policy = 0;
    }

    /// Installs a new preview snapshot (or clears it) and marks `sample-rows` dirty for projection.
    pub fn set_preview(&mut self, preview: Option<ImportPreviewSnapshot>) {
        self.preview = preview;
        self.preview_rev = self.preview_rev.saturating_add(1);
    }
}

/// Returns `true` when `raw` is a multi-digit ASCII integer with a preserved leading zero (e.g. `"07"`).
pub fn has_preserved_leading_zero(raw: &str) -> bool {
    let trimmed = raw.trim();
    trimmed.len() >= 2 && trimmed.starts_with('0') && trimmed.bytes().all(|b| b.is_ascii_digit())
}

/// Converts a [`ColumnTarget`] into its stable integer contract code for `contracts.slint`.
pub fn target_to_code(target: ColumnTarget) -> i32 {
    match target {
        ColumnTarget::Ignore => 0,
        ColumnTarget::Name => 1,
        ColumnTarget::Number => 2,
        ColumnTarget::Garment => 3,
        ColumnTarget::Group => 4,
        ColumnTarget::Size => 5,
        ColumnTarget::Variation => 6,
        ColumnTarget::Quantity => 7,
    }
}

/// Converts an integer contract code back into [`ColumnTarget`].
pub fn code_to_target(code: i32) -> Option<ColumnTarget> {
    match code {
        0 => Some(ColumnTarget::Ignore),
        1 => Some(ColumnTarget::Name),
        2 => Some(ColumnTarget::Number),
        3 => Some(ColumnTarget::Garment),
        4 => Some(ColumnTarget::Group),
        5 => Some(ColumnTarget::Size),
        6 => Some(ColumnTarget::Variation),
        7 => Some(ColumnTarget::Quantity),
        _ => None,
    }
}

/// Human-readable Portuguese label for one column mapping target (`IMP-02`).
pub fn target_display_label(target: ColumnTarget) -> &'static str {
    match target {
        ColumnTarget::Ignore => "Ignorar",
        ColumnTarget::Name => "Nome",
        ColumnTarget::Number => "Número (texto)",
        ColumnTarget::Garment => "Vestimenta",
        ColumnTarget::Group => "Grupo",
        ColumnTarget::Size => "Tamanho *",
        ColumnTarget::Variation => "Variação",
        ColumnTarget::Quantity => "Quantidade",
    }
}

/// Human-readable Portuguese label for one column header, handling blank source headers cleanly.
pub fn column_display_label(headers: &[String], index: usize) -> String {
    let raw = headers.get(index).map(String::as_str).unwrap_or("").trim();
    if raw.is_empty() {
        format!("Coluna #{}", index + 1)
    } else {
        raw.to_owned()
    }
}

/// Projects `ImportWizardUiState` onto `AppBridge` (pure UI projection).
///
/// Updates `import-sheets`, `import-columns`, and `import-target-options` in place when dimensions
/// match to preserve Slint keyboard focus (A1), and skips rebuilding `import-sample-rows` unless
/// the underlying preview snapshot revision actually changed (M3).
pub fn project_import_wizard(
    bridge: &AppBridge<'_>,
    ui: &mut ImportWizardUiState,
    existing_record_count: usize,
    in_flight_workspace_mutation: bool,
) {
    bridge.set_import_dialog_open(ui.open);
    bridge.set_import_step(ui.step);
    bridge.set_import_busy(ui.busy);
    bridge.set_import_committing(ui.committing);
    if bridge.get_import_file_path().as_str() != ui.file_path_input.as_str() {
        bridge.set_import_file_path(ui.file_path_input.clone().into());
    }
    bridge.set_import_error(ui.error_message.clone().into());
    bridge.set_import_has_existing_records(existing_record_count > 0);
    bridge
        .set_import_existing_record_count(i32::try_from(existing_record_count).unwrap_or(i32::MAX));
    bridge.set_import_conflict_policy(ui.conflict_policy);

    let Some(preview) = ui.preview.as_ref() else {
        bridge.set_import_has_session(false);
        bridge.set_import_source_name("".into());
        bridge.set_import_source_format("".into());
        bridge.set_import_total_rows(0);
        bridge.set_import_sample_row_count(0);
        bridge.set_import_sample_caption("".into());
        bridge.set_import_sheets(ModelRc::from(
            Rc::new(VecModel::<ImportSheetTab>::default()),
        ));
        bridge.set_import_columns(ModelRc::from(Rc::new(
            VecModel::<ImportColumnHeader>::default(),
        )));
        if ui.projected_preview_rev != ui.preview_rev {
            bridge.set_import_sample_rows(ModelRc::from(Rc::new(
                VecModel::<ImportSampleRow>::default(),
            )));
            ui.projected_preview_rev = ui.preview_rev;
        }
        bridge.set_import_editing_column(-1);
        bridge.set_import_editing_column_label("".into());
        bridge.set_import_target_options(ModelRc::from(Rc::new(
            VecModel::<ImportTargetOption>::default(),
        )));
        bridge.set_import_target_conflict_open(false);
        bridge.set_import_target_conflict_message("".into());
        bridge.set_import_can_confirm(false);
        bridge.set_import_confirm_blocked_reason(
            "Carregue uma planilha CSV ou XLSX válida antes de confirmar a importação (IMP-01)."
                .into(),
        );
        bridge.set_import_size_status_label("".into());
        bridge.set_import_size_mapped(false);
        bridge.set_import_totals_summary("".into());
        bridge.set_import_quantity_notice("".into());
        bridge.set_import_quantity_has_warning(false);
        bridge.set_import_leading_zero_notice("".into());
        bridge.set_import_context_warning("".into());
        return;
    };

    bridge.set_import_has_session(true);
    bridge.set_import_source_name(preview.source_name.clone().into());
    bridge.set_import_source_format(preview.source_format.clone().into());
    bridge.set_import_total_rows(i32::try_from(preview.total_rows).unwrap_or(i32::MAX));
    bridge
        .set_import_sample_row_count(i32::try_from(preview.sample_rows.len()).unwrap_or(i32::MAX));

    let sample_caption = if preview.total_rows > preview.sample_rows.len() {
        format!(
            "Amostra: primeiras {} de {} linhas (pré-conferência avalia todas as {}).",
            preview.sample_rows.len(),
            preview.total_rows,
            preview.total_rows,
        )
    } else {
        format!(
            "Exibindo todas as {} detectadas na aba ativa.",
            plural_u64(preview.total_rows as u64, "linha", "linhas"),
        )
    };
    bridge.set_import_sample_caption(sample_caption.into());

    // Sheet tabs — update in place when tab indices match to preserve keyboard focus (A1).
    let sheet_tabs: Vec<ImportSheetTab> = preview
        .sheets
        .iter()
        .map(|sheet| {
            let status_label = if sheet.usable {
                plural_u64(sheet.row_count as u64, "linha", "linhas")
            } else {
                "Sem dados".to_string()
            };
            ImportSheetTab {
                index: i32::try_from(sheet.index).unwrap_or(0),
                name: sheet.name.clone().into(),
                usable: sheet.usable,
                row_count: i32::try_from(sheet.row_count).unwrap_or(i32::MAX),
                selected: sheet.index == preview.active_sheet_index,
                status_label: status_label.into(),
            }
        })
        .collect();
    sync_sheets_model_in_place(bridge, sheet_tabs);

    // Column headers — update in place when column count matches to preserve keyboard focus (A1).
    let col_headers: Vec<ImportColumnHeader> = preview
        .headers
        .iter()
        .enumerate()
        .map(|(idx, _)| {
            let target = preview
                .mapping
                .get(idx)
                .copied()
                .unwrap_or(ColumnTarget::Ignore);
            ImportColumnHeader {
                index: i32::try_from(idx).unwrap_or(0),
                header_label: column_display_label(&preview.headers, idx).into(),
                target_code: target_to_code(target),
                target_label: target_display_label(target).into(),
                is_required_target: target == ColumnTarget::Size,
                is_ignored: target == ColumnTarget::Ignore,
                is_editing: ui.editing_column == Some(idx),
            }
        })
        .collect();
    sync_columns_model_in_place(bridge, col_headers);

    // Sample rows (capped at MAX_IMPORT_PREVIEW_ROWS = 50): rebuild ONLY when preview changed (M3).
    if ui.projected_preview_rev != ui.preview_rev {
        let sample_rows: Vec<ImportSampleRow> = preview
            .sample_rows
            .iter()
            .enumerate()
            .map(|(row_idx, row)| {
                let cells: Vec<ImportSampleCell> = row
                    .iter()
                    .map(|cell| ImportSampleCell {
                        text: cell.text.clone().into(),
                        is_monospace: cell.is_monospace,
                        is_ignored: cell.is_ignored,
                        highlight_kind: cell.highlight_kind,
                        badge_text: cell.badge_text.clone().into(),
                    })
                    .collect();

                ImportSampleRow {
                    row_number: i32::try_from(row_idx + 1).unwrap_or(i32::MAX),
                    cells: ModelRc::from(Rc::new(VecModel::from(cells))),
                }
            })
            .collect();
        bridge.set_import_sample_rows(ModelRc::from(Rc::new(VecModel::from(sample_rows))));
        ui.projected_preview_rev = ui.preview_rev;
    }

    // Column target picker options — update in place when target count matches (A1).
    if let Some(editing_idx) = ui.editing_column
        && editing_idx < preview.headers.len()
    {
        let current_target = preview
            .mapping
            .get(editing_idx)
            .copied()
            .unwrap_or(ColumnTarget::Ignore);
        let options: Vec<ImportTargetOption> = ALL_COLUMN_TARGETS
            .iter()
            .map(|&target| {
                let occupied_by_label = if target == ColumnTarget::Ignore {
                    String::new()
                } else {
                    preview
                        .mapping
                        .iter()
                        .enumerate()
                        .find(|&(idx, &t)| idx != editing_idx && t == target)
                        .map(|(idx, _)| column_display_label(&preview.headers, idx))
                        .unwrap_or_default()
                };
                ImportTargetOption {
                    target_code: target_to_code(target),
                    label: target_display_label(target).into(),
                    selected: target == current_target,
                    occupied_by_label: occupied_by_label.into(),
                }
            })
            .collect();
        bridge.set_import_editing_column(i32::try_from(editing_idx).unwrap_or(-1));
        bridge.set_import_editing_column_label(
            column_display_label(&preview.headers, editing_idx).into(),
        );
        sync_target_options_in_place(bridge, options);
    } else {
        bridge.set_import_editing_column(-1);
        bridge.set_import_editing_column_label("".into());
        if bridge.get_import_target_options().row_count() > 0 {
            bridge.set_import_target_options(ModelRc::from(Rc::new(
                VecModel::<ImportTargetOption>::default(),
            )));
        }
    }

    // Exclusive target reassignment confirmation (IMP-02)
    if let Some(pending) = ui.pending_move.as_ref() {
        bridge.set_import_target_conflict_open(true);
        bridge.set_import_target_conflict_message(
            format!(
                "O destino \"{}\" já está em \"{}\". Mover para \"{}\"?",
                target_display_label(pending.target),
                pending.from_label,
                pending.to_label,
            )
            .into(),
        );
    } else {
        bridge.set_import_target_conflict_open(false);
        bridge.set_import_target_conflict_message("".into());
    }

    // Pre-confirmation summary across ALL rows
    bridge.set_import_size_mapped(preview.has_size_column);
    let size_status = if let Some(size_idx) = preview
        .mapping
        .iter()
        .position(|&t| t == ColumnTarget::Size)
    {
        format!(
            "Obrigatório atendido: coluna \"{}\" mapeada para Tamanho.",
            column_display_label(&preview.headers, size_idx)
        )
    } else {
        "Mapeie uma coluna para \"Tamanho\" para liberar a confirmação (IMP-02).".to_string()
    };
    bridge.set_import_size_status_label(size_status.into());

    let units_text = if preview.units_overflowed {
        "limite de contagem excedido".to_string()
    } else {
        plural_u64(preview.valid_units, "unidade", "unidades")
    };
    let totals_summary = if preview.invalid_quantity_count > 0 {
        format!(
            "Previsto: {} · {} válidas (+ {} em revisão de quantidade).",
            plural_u64(preview.total_rows as u64, "registro", "registros"),
            units_text,
            plural_u64(preview.invalid_quantity_count as u64, "linha", "linhas"),
        )
    } else {
        format!(
            "Previsto: {} · {}.",
            plural_u64(preview.total_rows as u64, "registro", "registros"),
            units_text,
        )
    };
    bridge.set_import_totals_summary(totals_summary.into());

    let (quantity_notice, quantity_has_warning) = if !preview.has_quantity_column {
        (
            "Sem coluna \"Quantidade\" mapeada: cada linha receberá quantidade padrão 1 (IMP-03)."
                .to_string(),
            false,
        )
    } else if preview.invalid_quantity_count > 0 {
        let msg = if preview.invalid_quantity_count == 1 {
            "1 célula de \"Quantidade\" vazia ou inválida entrará em revisão obrigatória (nunca recebe 1 silenciosamente · IMP-03)."
                .to_string()
        } else {
            format!(
                "{} células de \"Quantidade\" vazias ou inválidas entrarão em revisão obrigatória (nunca recebem 1 silenciosamente · IMP-03).",
                preview.invalid_quantity_count,
            )
        };
        (msg, true)
    } else {
        (
            "Todas as quantidades mapeadas são inteiras e positivas (IMP-03).".to_string(),
            false,
        )
    };
    bridge.set_import_quantity_notice(quantity_notice.into());
    bridge.set_import_quantity_has_warning(quantity_has_warning);

    let leading_zero_notice = if preview.leading_zero_count > 0 {
        let example = preview.leading_zero_example.as_deref().unwrap_or("07");
        format!(
            "{} com zero à esquerda preservado como texto (ex.: \"{}\" · IMP-02).",
            plural_u64(preview.leading_zero_count as u64, "número", "números"),
            example,
        )
    } else {
        String::new()
    };
    bridge.set_import_leading_zero_notice(leading_zero_notice.into());

    let mut warnings = Vec::new();
    if preview.missing_size_count > 0 {
        warnings.push(format!(
            "{} sem tamanho informado entrarão em revisão.",
            plural_u64(preview.missing_size_count as u64, "linha", "linhas"),
        ));
    }
    if preview.ambiguous_garment_count > 0 || preview.unresolved_garment_count > 0 {
        let total_unmatched = preview
            .ambiguous_garment_count
            .saturating_add(preview.unresolved_garment_count);
        warnings.push(format!(
            "{} com vestimenta não reconhecida ou homônima seguirão para associação explícita (LIS-02 · D06).",
            plural_u64(total_unmatched as u64, "linha", "linhas"),
        ));
    } else if !preview.has_garment_column && preview.total_rows > 0 {
        warnings.push(
            "Sem coluna \"Vestimenta\" mapeada: as linhas importadas aguardarão associação de vestimenta (LIS-02)."
                .to_string(),
        );
    }
    bridge.set_import_context_warning(warnings.join(" ").into());

    let (can_confirm, blocked_reason) = if ui.committing {
        (
            false,
            "Salvando importação no banco de dados. Aguarde a conclusão.".to_string(),
        )
    } else if ui.busy {
        (
            false,
            "Aguarde a conclusão da operação em andamento.".to_string(),
        )
    } else if in_flight_workspace_mutation {
        (
            false,
            "Aguarde a conclusão de outra operação pendente no workspace antes de confirmar."
                .to_string(),
        )
    } else if let Some(err) = preview.mapping_error.as_ref() {
        (false, err.clone())
    } else {
        (true, String::new())
    };
    bridge.set_import_can_confirm(can_confirm);
    bridge.set_import_confirm_blocked_reason(blocked_reason.into());
}

fn sync_sheets_model_in_place(bridge: &AppBridge<'_>, rows: Vec<ImportSheetTab>) {
    let existing = bridge.get_import_sheets();
    let same_shape = existing.row_count() == rows.len()
        && rows
            .iter()
            .enumerate()
            .all(|(idx, row)| existing.row_data(idx).is_some_and(|p| p.index == row.index));
    if same_shape {
        for (idx, row) in rows.into_iter().enumerate() {
            if existing.row_data(idx).as_ref() != Some(&row) {
                existing.set_row_data(idx, row);
            }
        }
    } else {
        bridge.set_import_sheets(ModelRc::from(Rc::new(VecModel::from(rows))));
    }
}

fn sync_columns_model_in_place(bridge: &AppBridge<'_>, rows: Vec<ImportColumnHeader>) {
    let existing = bridge.get_import_columns();
    let same_shape = existing.row_count() == rows.len()
        && rows
            .iter()
            .enumerate()
            .all(|(idx, row)| existing.row_data(idx).is_some_and(|p| p.index == row.index));
    if same_shape {
        for (idx, row) in rows.into_iter().enumerate() {
            if existing.row_data(idx).as_ref() != Some(&row) {
                existing.set_row_data(idx, row);
            }
        }
    } else {
        bridge.set_import_columns(ModelRc::from(Rc::new(VecModel::from(rows))));
    }
}

fn sync_target_options_in_place(bridge: &AppBridge<'_>, rows: Vec<ImportTargetOption>) {
    let existing = bridge.get_import_target_options();
    let same_shape = existing.row_count() == rows.len()
        && rows.iter().enumerate().all(|(idx, row)| {
            existing
                .row_data(idx)
                .is_some_and(|p| p.target_code == row.target_code)
        });
    if same_shape {
        for (idx, row) in rows.into_iter().enumerate() {
            if existing.row_data(idx).as_ref() != Some(&row) {
                existing.set_row_data(idx, row);
            }
        }
    } else {
        bridge.set_import_target_options(ModelRc::from(Rc::new(VecModel::from(rows))));
    }
}

/// Projects contextualized demand rows (`TAM-04`, `U07`) onto `AppBridge`.
pub fn project_demand_rows(bridge: &AppBridge<'_>, rows: &[ProjectedDemandRow]) {
    let items: Vec<DemandSummaryRow> = rows
        .iter()
        .map(|row| DemandSummaryRow {
            garment_name: sanitize_metadata_field(&row.garment_name).into(),
            group_label: sanitize_metadata_field(&row.group_label).into(),
            size_label: sanitize_metadata_field(&row.size_label).into(),
            stats_label: format!(
                "{} · {}",
                plural_u64(row.record_count as u64, "reg.", "regs."),
                plural_u64(row.total_quantity, "unidade", "unidades"),
            )
            .into(),
            needs_review: row.needs_review,
        })
        .collect();
    bridge.set_active_project_demand_rows(ModelRc::from(Rc::new(VecModel::from(items))));
}

/// Translates [`ImportError`] into clear, actionable Portuguese messages (`IMP-01–03`).
pub fn format_import_error(err: &ImportError) -> String {
    match err {
        ImportError::NoUsableSheets => {
            "Nenhuma aba da planilha possui cabeçalho e linhas utilizáveis. Escolha outro arquivo (IMP-01)."
                .to_string()
        }
        ImportError::NoUsableRows => {
            "A planilha não possui linhas de dados utilizáveis após o cabeçalho. Escolha outro arquivo (IMP-01)."
                .to_string()
        }
        ImportError::MalformedCsv => {
            "Arquivo CSV malformado (aspas não fechadas ou estrutura inválida). Corrija ou escolha outro arquivo (IMP-01)."
                .to_string()
        }
        ImportError::InvalidSheetIndex => {
            "A aba selecionada não existe nesta planilha (IMP-01).".to_string()
        }
        ImportError::InvalidColumnIndex => {
            "A coluna selecionada não existe na aba ativa (IMP-02).".to_string()
        }
        ImportError::MissingSizeColumn => {
            "Mapeie uma coluna para \"Tamanho\" antes de confirmar a importação (IMP-02)."
                .to_string()
        }
        ImportError::DuplicateTarget(target) => format!(
            "O destino \"{}\" está atribuído a mais de uma coluna. Cada destino (exceto Ignorar) aceita apenas uma coluna (IMP-02).",
            target_display_label(*target),
        ),
        ImportError::ExistingRecordsRequireDecision => {
            "O projeto já possui registros. Escolha explicitamente entre Acrescentar ou Substituir antes de confirmar (IMP-03)."
                .to_string()
        }
        ImportError::RecordIdExhausted => {
            "Limite interno de identificadores de registros atingido neste projeto.".to_string()
        }
        ImportError::EmptyClient | ImportError::AmbiguousHeader(_) => {
            "Operação de mapeamento indisponível neste fluxo (IMP-04 aguarda decisão D06)."
                .to_string()
        }
    }
}

/// Translates [`XlsxError`] into clear Portuguese messages without exposing raw internal paths (`IMP-01`).
pub fn format_xlsx_error(err: &XlsxError) -> String {
    match err {
        XlsxError::Io(io_err) => match io_err.kind() {
            std::io::ErrorKind::NotFound => {
                "Arquivo XLSX não encontrado no caminho informado (IMP-01).".to_string()
            }
            std::io::ErrorKind::PermissionDenied => {
                "Sem permissão para ler o arquivo XLSX informado (IMP-01).".to_string()
            }
            _ => "Não foi possível ler o arquivo XLSX informado. Escolha outro arquivo (IMP-01)."
                .to_string(),
        },
        XlsxError::NotARegularFile => {
            "Selecione um arquivo regular CSV ou XLSX (pastas e atalhos/symlinks não são permitidos · IMP-01)."
                .to_string()
        }
        XlsxError::FileTooLarge { limit, .. } => format!(
            "O arquivo XLSX excede o limite de segurança de {} MiB (IMP-01).",
            limit / (1024 * 1024),
        ),
        XlsxError::InvalidArchive(_)
        | XlsxError::MissingPart { .. }
        | XlsxError::InvalidWorkbook(_)
        | XlsxError::InvalidWorksheet { .. }
        | XlsxError::InvalidSharedStrings(_)
        | XlsxError::InvalidStyles(_)
        | XlsxError::InvalidXml { .. }
        | XlsxError::InvalidUtf8 { .. } => {
            "Arquivo XLSX inválido, corrompido ou incompatível. Escolha outra planilha (IMP-01)."
                .to_string()
        }
        XlsxError::ArchiveEntryLimitExceeded { .. }
        | XlsxError::EntryTooLarge { .. }
        | XlsxError::TotalUncompressedTooLarge { .. }
        | XlsxError::ExpansionLimitExceeded { .. }
        | XlsxError::UnsafeRelationshipTarget { .. }
        | XlsxError::LimitExceeded { .. } => {
            "Arquivo XLSX recusado pelos limites de segurança ou tamanho estrutural. Escolha outra planilha (IMP-01)."
                .to_string()
        }
        XlsxError::Import(import_err) => format_import_error(import_err),
    }
}

fn count_catalog_garments_named(catalog: &Catalog, raw: &str) -> usize {
    fn count_in_section(section: &CatalogSection, key: &str) -> usize {
        let own = section
            .garments
            .iter()
            .filter(|g| normalize_search_key(&g.name) == key)
            .count();
        let nested: usize = section
            .sections
            .iter()
            .map(|sub| count_in_section(sub, key))
            .sum();
        own.saturating_add(nested)
    }

    let key = normalize_search_key(raw.trim());
    if key.is_empty() {
        return 0;
    }
    catalog
        .sections()
        .iter()
        .map(|sec| count_in_section(sec, &key))
        .sum()
}

fn plural_u64(count: u64, singular: &str, plural_word: &str) -> String {
    if count == 1 {
        format!("1 {singular}")
    } else {
        format!("{count} {plural_word}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use grade_core::import::SpreadsheetWorkbook;

    #[test]
    fn leading_zero_detection_matches_imp02_rules() {
        assert!(has_preserved_leading_zero("07"));
        assert!(has_preserved_leading_zero("00"));
        assert!(has_preserved_leading_zero(" 007 "));
        assert!(!has_preserved_leading_zero("0"));
        assert!(!has_preserved_leading_zero("7"));
        assert!(!has_preserved_leading_zero("10"));
        assert!(!has_preserved_leading_zero("0A"));
        assert!(!has_preserved_leading_zero("07\u{200e}"));
        assert!(!has_preserved_leading_zero(""));
    }

    #[test]
    fn worker_import_session_computes_full_counts_caps_sample_at_50_and_evaluates_raw_cells() {
        let mut csv = String::from("Jogador;Nº;Tam.;Qtd.\n");
        // Row 1: hidden bidi control char in quantity ("2\u{200e}") & number ("07\u{200e}")
        csv.push_str("Bidi;07\u{200e};M;2\u{200e}\n");
        for i in 2..=75 {
            let qty = if i % 15 == 0 { "" } else { "2" };
            csv.push_str(&format!("Atleta {i};{:02};M;{qty}\n", i % 10));
        }
        let session = SpreadsheetWorkbook::from_csv("grande.csv", &csv).unwrap();
        let worker = WorkerImportSession::from_loaded(session, "CSV".to_string());
        let preview = worker.build_preview(&Catalog::empty());

        assert_eq!(preview.total_rows, 75);
        assert_eq!(preview.sample_rows.len(), MAX_IMPORT_PREVIEW_ROWS);
        // Row 1 ("2\u{200e}") + rows 15,30,45,60,75 ("") = 6 invalid quantities
        assert_eq!(preview.invalid_quantity_count, 6);
        assert_eq!(preview.valid_units, 138);
        // Row 1 ("07\u{200e}") must NOT count as preserved leading zero; rows 2..=75 = 74
        assert_eq!(preview.leading_zero_count, 74);
        assert_eq!(preview.sample_rows[0][1].highlight_kind, 0);
        assert_eq!(preview.sample_rows[0][3].highlight_kind, 2);
        assert_eq!(preview.sample_rows[0][3].badge_text, "Revisão");
        assert!(preview.has_size_column);
        assert!(preview.has_quantity_column);
        assert!(preview.mapping_error.is_none());
    }
}
