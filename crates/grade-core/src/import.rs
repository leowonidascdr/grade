use std::collections::HashSet;

use crate::catalog::GarmentId;
use crate::records::RecordId;
use crate::sizing::{DemandEntry, normalize_key};

/// Mapping destination for one imported spreadsheet column (IMP-02).
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ColumnTarget {
    Ignore,
    Name,
    Number,
    Garment,
    Group,
    Size,
    Variation,
    Quantity,
}

/// Decision required when importing into a project that already holds records (IMP-03, U07).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImportConflictPolicy {
    Append,
    Replace,
    Cancel,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImportError {
    NoUsableSheets,
    NoUsableRows,
    MalformedCsv,
    InvalidSheetIndex,
    InvalidColumnIndex,
    MissingSizeColumn,
    DuplicateTarget(ColumnTarget),
    ExistingRecordsRequireDecision,
}

/// One cell from a CSV or spreadsheet sheet, retaining optional Excel number formatting (IMP-02).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpreadsheetCell {
    raw_text: String,
    excel_num_fmt: Option<String>,
}

impl SpreadsheetCell {
    pub fn text(value: impl Into<String>) -> Self {
        Self {
            raw_text: value.into(),
            excel_num_fmt: None,
        }
    }

    pub fn formatted_number(raw: impl Into<String>, excel_num_fmt: Option<String>) -> Self {
        Self {
            raw_text: raw.into(),
            excel_num_fmt,
        }
    }

    /// Returns the effective cell string, honoring recognized Excel zero-padded formats without
    /// ever guessing lost leading zeros (IMP-02).
    pub fn effective_text(&self) -> String {
        let trimmed = self.raw_text.trim();
        if let Some(fmt) = self.excel_num_fmt.as_deref()
            && let Some(width) = zero_pad_width(fmt)
            && !trimmed.is_empty()
            && trimmed.bytes().all(|b| b.is_ascii_digit())
            && trimmed.len() < width
        {
            return format!("{trimmed:0>width$}");
        }
        trimmed.to_owned()
    }
}

/// One sheet inside an imported workbook (IMP-01).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SpreadsheetSheet {
    pub name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<SpreadsheetCell>>,
}

impl SpreadsheetSheet {
    fn is_usable(&self) -> bool {
        !self.headers.is_empty()
            && self.headers.iter().any(|h| !h.trim().is_empty())
            && self
                .rows
                .iter()
                .any(|row| row.iter().any(|c| !c.effective_text().is_empty()))
    }
}

/// Summary returned after committing or canceling a spreadsheet import (IMP-03).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportOutcome {
    pub imported_records: Vec<RecordId>,
    pub added_project_garments: Vec<GarmentId>,
    pub records_needing_review: usize,
    pub demand: Vec<DemandEntry>,
    pub cancelled: bool,
}

/// Read-only staging session for sheet selection and column mapping before mutating a project (IMP-01–02).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImportSession {
    source_name: String,
    sheets: Vec<SpreadsheetSheet>,
    active_sheet: usize,
    mapping: Vec<ColumnTarget>,
}

/// Entry point for parsing CSV text or multi-sheet workbooks into an [`ImportSession`] (IMP-01).
pub struct SpreadsheetWorkbook;

impl SpreadsheetWorkbook {
    /// Parses a CSV document accepting `,`, `;`, or `\t` separators and quoted fields (IMP-01).
    ///
    /// # Errors
    ///
    /// Returns [`ImportError::MalformedCsv`] on unclosed quotes or [`ImportError::NoUsableRows`]
    /// when no header and usable data rows exist.
    pub fn from_csv(
        source_name: impl Into<String>,
        content: &str,
    ) -> Result<ImportSession, ImportError> {
        let content = content.strip_prefix('\u{feff}').unwrap_or(content);
        let delimiter = detect_csv_delimiter(content);
        let raw_rows = parse_csv_rows(content, delimiter)?;
        let non_empty: Vec<Vec<String>> = raw_rows
            .into_iter()
            .filter(|row| row.iter().any(|cell| !cell.trim().is_empty()))
            .collect();
        if non_empty.len() < 2 {
            return Err(ImportError::NoUsableRows);
        }
        let headers = non_empty[0]
            .iter()
            .map(|h| h.trim().to_owned())
            .collect::<Vec<_>>();
        let rows = non_empty[1..]
            .iter()
            .map(|row| row.iter().map(SpreadsheetCell::text).collect())
            .collect();
        let sheet = SpreadsheetSheet {
            name: "CSV".into(),
            headers,
            rows,
        };
        if !sheet.is_usable() {
            return Err(ImportError::NoUsableRows);
        }
        let mapping = suggest_mapping(&sheet.headers);
        Ok(ImportSession {
            source_name: source_name.into(),
            sheets: vec![sheet],
            active_sheet: 0,
            mapping,
        })
    }

    /// Loads one or more parsed workbook sheets and selects the first sheet with headers and data (IMP-01).
    ///
    /// # Errors
    ///
    /// Returns [`ImportError::NoUsableSheets`] if no sheet contains both headers and data rows.
    pub fn from_sheets(
        source_name: impl Into<String>,
        sheets: Vec<SpreadsheetSheet>,
    ) -> Result<ImportSession, ImportError> {
        let active_sheet = sheets
            .iter()
            .position(SpreadsheetSheet::is_usable)
            .ok_or(ImportError::NoUsableSheets)?;
        let mapping = suggest_mapping(&sheets[active_sheet].headers);
        Ok(ImportSession {
            source_name: source_name.into(),
            sheets,
            active_sheet,
            mapping,
        })
    }
}

impl ImportSession {
    pub fn source_name(&self) -> &str {
        &self.source_name
    }

    pub fn sheet_names(&self) -> Vec<&str> {
        self.sheets.iter().map(|s| s.name.as_str()).collect()
    }

    pub fn active_sheet_index(&self) -> usize {
        self.active_sheet
    }

    /// Switches the active workbook sheet and refreshes column mapping suggestions (IMP-01).
    ///
    /// # Errors
    ///
    /// Rejects out-of-range indices or sheets without usable headers and rows.
    pub fn select_sheet(&mut self, index: usize) -> Result<(), ImportError> {
        let sheet = self
            .sheets
            .get(index)
            .ok_or(ImportError::InvalidSheetIndex)?;
        if !sheet.is_usable() {
            return Err(ImportError::NoUsableRows);
        }
        self.active_sheet = index;
        self.mapping = suggest_mapping(&sheet.headers);
        Ok(())
    }

    pub fn headers(&self) -> &[String] {
        &self.sheets[self.active_sheet].headers
    }

    pub fn row_count(&self) -> usize {
        self.active_rows().count()
    }

    /// Returns up to `max_rows` formatted sample rows for previewing before applying (IMP-01, IMP-02).
    pub fn sample_rows(&self, max_rows: usize) -> Vec<Vec<String>> {
        let col_count = self.headers().len();
        self.active_rows()
            .take(max_rows)
            .map(|row| {
                (0..col_count)
                    .map(|idx| {
                        row.get(idx)
                            .map(SpreadsheetCell::effective_text)
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect()
    }

    pub fn mapping(&self) -> &[ColumnTarget] {
        &self.mapping
    }

    /// Updates the destination target for one column in the active sheet (IMP-02).
    ///
    /// # Errors
    ///
    /// Returns [`ImportError::InvalidColumnIndex`] if `column_index` is out of range.
    pub fn set_column_target(
        &mut self,
        column_index: usize,
        target: ColumnTarget,
    ) -> Result<(), ImportError> {
        let slot = self
            .mapping
            .get_mut(column_index)
            .ok_or(ImportError::InvalidColumnIndex)?;
        *slot = target;
        Ok(())
    }

    /// Validates that a `Size` column is mapped and no non-`Ignore` target is assigned twice (IMP-02).
    ///
    /// # Errors
    ///
    /// Returns [`ImportError::DuplicateTarget`] or [`ImportError::MissingSizeColumn`].
    pub fn validate_mapping(&self) -> Result<(), ImportError> {
        let mut seen = HashSet::new();
        for &target in &self.mapping {
            if target == ColumnTarget::Ignore {
                continue;
            }
            if !seen.insert(target) {
                return Err(ImportError::DuplicateTarget(target));
            }
        }
        if !seen.contains(&ColumnTarget::Size) {
            return Err(ImportError::MissingSizeColumn);
        }
        Ok(())
    }

    pub(crate) fn active_rows(&self) -> impl Iterator<Item = &Vec<SpreadsheetCell>> {
        self.sheets[self.active_sheet]
            .rows
            .iter()
            .filter(|row| row.iter().any(|c| !c.effective_text().is_empty()))
    }

    pub(crate) fn column_for(&self, target: ColumnTarget) -> Option<usize> {
        self.mapping.iter().position(|&t| t == target)
    }
}

fn zero_pad_width(format: &str) -> Option<usize> {
    let trimmed = format.trim();
    if trimmed.len() >= 2 && trimmed.bytes().all(|b| b == b'0') {
        Some(trimmed.len())
    } else {
        None
    }
}

fn suggest_mapping(headers: &[String]) -> Vec<ColumnTarget> {
    let mut used = HashSet::new();
    headers
        .iter()
        .map(|header| {
            let candidate = match_header_target(header);
            if candidate != ColumnTarget::Ignore && used.insert(candidate) {
                candidate
            } else {
                ColumnTarget::Ignore
            }
        })
        .collect()
}

fn match_header_target(header: &str) -> ColumnTarget {
    let key = normalize_key(header.trim())
        .trim_end_matches('.')
        .trim()
        .to_owned();
    match key.as_str() {
        "nome" | "jogador" | "atleta" | "cliente" | "pessoa" => ColumnTarget::Name,
        "numero" | "num" | "n" | "no" | "nº" | "n°" | "numero camisa" => ColumnTarget::Number,
        "vestimenta" | "peca" | "produto" | "item" | "tipo" => ColumnTarget::Garment,
        "grupo" | "categoria" | "modelagem" | "grade" => ColumnTarget::Group,
        "tamanho" | "tam" | "size" | "medida" => ColumnTarget::Size,
        "variacao" | "var" | "modelo" | "gola" | "manga" => ColumnTarget::Variation,
        "quantidade" | "qtd" | "qtde" | "quant" | "unidades" => ColumnTarget::Quantity,
        _ => ColumnTarget::Ignore,
    }
}

fn detect_csv_delimiter(content: &str) -> char {
    let first_line = content
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let mut best = ';';
    let mut best_count = 0usize;
    for candidate in [';', ',', '\t'] {
        let mut count = 0usize;
        let mut in_quotes = false;
        for ch in first_line.chars() {
            if ch == '"' {
                in_quotes = !in_quotes;
            } else if ch == candidate && !in_quotes {
                count += 1;
            }
        }
        if count > best_count {
            best_count = count;
            best = candidate;
        }
    }
    best
}

fn parse_csv_rows(content: &str, delimiter: char) -> Result<Vec<Vec<String>>, ImportError> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = content.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
            continue;
        }

        match ch {
            '"' if field.is_empty() => in_quotes = true,
            c if c == delimiter => {
                row.push(std::mem::take(&mut field));
            }
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            '\n' => {
                row.push(std::mem::take(&mut field));
                rows.push(std::mem::take(&mut row));
            }
            other => field.push(other),
        }
    }

    if in_quotes {
        return Err(ImportError::MalformedCsv);
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}
