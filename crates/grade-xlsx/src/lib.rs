#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use grade_core::import::{
    ImportError, ImportSession, SpreadsheetCell, SpreadsheetSheet, SpreadsheetWorkbook,
};
use roxmltree::{Document, Node};
use zip::ZipArchive;
use zip::result::ZipError;

const REL_NS_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships";
const REL_NS_STRICT: &str = "http://purl.oclc.org/ooxml/officeDocument/relationships";

const REL_TYPE_OFFICE_DOC_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
const REL_TYPE_OFFICE_DOC_STRICT: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument";

const REL_TYPE_WORKSHEET_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet";
const REL_TYPE_WORKSHEET_STRICT: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/worksheet";

const REL_TYPE_CHARTSHEET_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/chartsheet";
const REL_TYPE_CHARTSHEET_STRICT: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/chartsheet";

const REL_TYPE_SHARED_STRINGS_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings";
const REL_TYPE_SHARED_STRINGS_STRICT: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/sharedStrings";

const REL_TYPE_STYLES_TRANSITIONAL: &str =
    "http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles";
const REL_TYPE_STYLES_STRICT: &str =
    "http://purl.oclc.org/ooxml/officeDocument/relationships/styles";

const DEFAULT_WORKBOOK_PATH: &str = "xl/workbook.xml";

/// Structural limit category enforced while parsing an untrusted `.xlsx` file.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LimitKind {
    Sheets,
    Rows,
    Columns,
    Cells,
    SharedStrings,
    CellLength,
    CellBytes,
    Styles,
}

impl fmt::Display for LimitKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::Sheets => "sheets",
            Self::Rows => "rows per sheet",
            Self::Columns => "columns per sheet",
            Self::Cells => "total cells",
            Self::SharedStrings => "shared strings",
            Self::CellBytes => "total cell text bytes",
            Self::CellLength => "cell text length",
            Self::Styles => "style definitions",
        };
        f.write_str(label)
    }
}

/// Explicit error taxonomy for reading `.xlsx` workbooks from disk (IMP-01, IMP-02).
#[derive(Debug)]
pub enum XlsxError {
    Io(io::Error),
    NotARegularFile,
    FileTooLarge {
        size: u64,
        limit: u64,
    },
    InvalidArchive(String),
    ArchiveEntryLimitExceeded {
        entries: usize,
        limit: usize,
    },
    EntryTooLarge {
        entry: String,
        limit: u64,
    },
    TotalUncompressedTooLarge {
        limit: u64,
    },
    ExpansionLimitExceeded {
        entry: String,
        compressed: u64,
        uncompressed: u64,
        max_ratio: u64,
    },
    InvalidUtf8 {
        entry: String,
    },
    InvalidXml {
        entry: String,
        message: String,
    },
    UnsafeRelationshipTarget {
        target: String,
    },
    MissingPart {
        part: String,
    },
    InvalidWorkbook(String),
    InvalidWorksheet {
        sheet: String,
        message: String,
    },
    InvalidSharedStrings(String),
    InvalidStyles(String),
    LimitExceeded {
        kind: LimitKind,
        limit: usize,
    },
    Import(ImportError),
}

impl fmt::Display for XlsxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "I/O error while reading XLSX file: {err}"),
            Self::NotARegularFile => write!(f, "XLSX path must refer to a regular file"),
            Self::FileTooLarge { size, limit } => {
                write!(
                    f,
                    "XLSX file size ({size} bytes) exceeds limit ({limit} bytes)"
                )
            }
            Self::InvalidArchive(msg) => write!(f, "invalid XLSX ZIP archive: {msg}"),
            Self::ArchiveEntryLimitExceeded { entries, limit } => {
                write!(
                    f,
                    "XLSX archive entry count ({entries}) exceeds limit ({limit})"
                )
            }
            Self::EntryTooLarge { entry, limit } => {
                write!(
                    f,
                    "XLSX entry '{entry}' exceeds uncompressed limit ({limit} bytes)"
                )
            }
            Self::TotalUncompressedTooLarge { limit } => {
                write!(
                    f,
                    "XLSX total uncompressed content exceeds limit ({limit} bytes)"
                )
            }
            Self::ExpansionLimitExceeded {
                entry,
                compressed,
                uncompressed,
                max_ratio,
            } => write!(
                f,
                "XLSX entry '{entry}' exceeded expansion ratio limit {max_ratio}x ({compressed} -> {uncompressed} bytes)"
            ),
            Self::InvalidUtf8 { entry } => {
                write!(f, "XLSX XML entry '{entry}' is not valid UTF-8")
            }
            Self::InvalidXml { entry, message } => {
                write!(f, "malformed XML in XLSX entry '{entry}': {message}")
            }
            Self::UnsafeRelationshipTarget { target } => {
                write!(f, "unsafe relationship target '{target}'")
            }
            Self::MissingPart { part } => {
                write!(f, "required XLSX part '{part}' is missing")
            }
            Self::InvalidWorkbook(msg) => write!(f, "invalid XLSX workbook: {msg}"),
            Self::InvalidWorksheet { sheet, message } => {
                write!(f, "invalid XLSX worksheet '{sheet}': {message}")
            }
            Self::InvalidSharedStrings(msg) => write!(f, "invalid XLSX shared strings: {msg}"),
            Self::InvalidStyles(msg) => write!(f, "invalid XLSX styles: {msg}"),
            Self::LimitExceeded { kind, limit } => {
                write!(f, "XLSX limit exceeded for {kind} (max {limit})")
            }
            Self::Import(err) => write!(f, "XLSX import session rejected workbook: {err:?}"),
        }
    }
}

impl Error for XlsxError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Limits {
    max_file_bytes: u64,
    max_archive_entries: usize,
    max_entry_uncompressed_bytes: u64,
    max_total_uncompressed_bytes: u64,
    expansion_check_threshold_bytes: u64,
    max_expansion_ratio: u64,
    max_sheets: usize,
    max_rows_per_sheet: usize,
    max_columns_per_sheet: usize,
    max_total_cells: usize,
    max_shared_strings: usize,
    max_cell_chars: usize,
    max_styles_xfs: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_file_bytes: 32 * 1024 * 1024,
            max_archive_entries: 1_024,
            max_entry_uncompressed_bytes: 16 * 1024 * 1024,
            max_total_uncompressed_bytes: 64 * 1024 * 1024,
            expansion_check_threshold_bytes: 256 * 1024,
            max_expansion_ratio: 100,
            max_sheets: 64,
            max_rows_per_sheet: 100_000,
            max_columns_per_sheet: 256,
            max_total_cells: 1_000_000,
            max_shared_strings: 200_000,
            max_cell_chars: 16_384,
            max_styles_xfs: 65_536,
        }
    }
}

#[derive(Default)]
struct ReadBudget {
    parsed_cells: usize,
    allocated_cells: usize,
    cell_bytes: usize,
    total_compressed: u64,
    total_uncompressed: u64,
}

struct Relationship {
    rel_type: String,
    target: String,
    is_external: bool,
}

enum SheetPart {
    Worksheet { name: String, path: String },
    EmptyNonWorksheet { name: String },
}

/// Opens an `.xlsx` workbook from disk and builds a [`grade_core::import::ImportSession`]
/// via [`SpreadsheetWorkbook::from_sheets`] (IMP-01, IMP-02).
///
/// Preserves text cells and simple Excel zero-padded number formats (such as `00` and `000`),
/// resolves sheets through OOXML relationships, supports shared strings, inline strings, and
/// sparse columns/rows, and enforces file, XML, structural, and ZIP expansion limits.
///
/// # Errors
///
/// Returns [`XlsxError`] if the path cannot be opened as a regular file, exceeds safety or
/// expansion limits, is not a valid `.xlsx` package, or contains no usable sheets.
pub fn open_xlsx(path: &Path) -> Result<ImportSession, XlsxError> {
    open_xlsx_with_limits(path, &Limits::default())
}

fn open_xlsx_with_limits(path: &Path, limits: &Limits) -> Result<ImportSession, XlsxError> {
    let file = open_validated_file(path, limits)?;
    let mut archive =
        ZipArchive::new(file).map_err(|err| XlsxError::InvalidArchive(err.to_string()))?;
    if archive.len() > limits.max_archive_entries {
        return Err(XlsxError::ArchiveEntryLimitExceeded {
            entries: archive.len(),
            limit: limits.max_archive_entries,
        });
    }

    let mut budget = ReadBudget::default();
    let workbook_path = resolve_workbook_path(&mut archive, limits, &mut budget)?;
    let workbook_xml = read_required_entry_utf8(&mut archive, &workbook_path, limits, &mut budget)?;
    let workbook_rels_path = rels_path_for(&workbook_path);
    let workbook_rels_xml =
        read_required_entry_utf8(&mut archive, &workbook_rels_path, limits, &mut budget)?;

    let rels = parse_relationships(&workbook_rels_path, &workbook_rels_xml)?;
    let sheet_parts = parse_workbook_sheets(&workbook_path, &workbook_xml, &rels, limits)?;

    let shared_strings =
        load_shared_strings(&mut archive, &workbook_path, &rels, limits, &mut budget)?;
    let cell_num_fmts = load_styles(&mut archive, &workbook_path, &rels, limits, &mut budget)?;

    let mut sheets = Vec::with_capacity(sheet_parts.len());
    for part in sheet_parts {
        let sheet = match part {
            SheetPart::EmptyNonWorksheet { name } => SpreadsheetSheet {
                name,
                headers: Vec::new(),
                rows: Vec::new(),
            },
            SheetPart::Worksheet {
                name,
                path: sheet_path,
            } => {
                let sheet_xml =
                    read_required_entry_utf8(&mut archive, &sheet_path, limits, &mut budget)?;
                parse_worksheet(
                    &name,
                    &sheet_path,
                    &sheet_xml,
                    &shared_strings,
                    &cell_num_fmts,
                    limits,
                    &mut budget,
                )?
            }
        };
        sheets.push(sheet);
    }

    let source_name = source_name_from_path(path);
    SpreadsheetWorkbook::from_sheets(source_name, sheets).map_err(XlsxError::Import)
}

fn open_validated_file(path: &Path, limits: &Limits) -> Result<File, XlsxError> {
    let meta = fs::symlink_metadata(path).map_err(XlsxError::Io)?;
    validate_regular_metadata(&meta, limits)?;

    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Reject final-component symlinks atomically and prevent blocking on FIFOs.
        #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "x86")))]
        const OPEN_FLAGS: i32 = 0x20000 | 0x800; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        const OPEN_FLAGS: i32 = 0x10000 | 0x800; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(target_os = "macos")]
        const OPEN_FLAGS: i32 = 0x0100 | 0x0004; // O_NOFOLLOW | O_NONBLOCK
        #[cfg(any(
            all(
                target_os = "linux",
                any(target_arch = "x86_64", target_arch = "x86", target_arch = "aarch64")
            ),
            target_os = "macos"
        ))]
        opts.custom_flags(OPEN_FLAGS);
    }

    let file = opts.open(path).map_err(|err| {
        #[cfg(unix)]
        if matches!(err.raw_os_error(), Some(40 | 62)) {
            // ELOOP on Linux (40) and macOS (62) when O_NOFOLLOW rejects a symlink.
            return XlsxError::NotARegularFile;
        }
        XlsxError::Io(err)
    })?;
    let opened_meta = file.metadata().map_err(XlsxError::Io)?;
    validate_regular_metadata(&opened_meta, limits)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (meta.dev(), meta.ino()) != (opened_meta.dev(), opened_meta.ino()) {
            return Err(XlsxError::NotARegularFile);
        }
    }
    Ok(file)
}

fn validate_regular_metadata(meta: &fs::Metadata, limits: &Limits) -> Result<(), XlsxError> {
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(XlsxError::NotARegularFile);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(XlsxError::NotARegularFile);
        }
    }
    if meta.len() > limits.max_file_bytes {
        return Err(XlsxError::FileTooLarge {
            size: meta.len(),
            limit: limits.max_file_bytes,
        });
    }
    Ok(())
}

fn source_name_from_path(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "workbook.xlsx".to_owned())
}

fn rels_path_for(part_path: &str) -> String {
    match part_path.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{part_path}.rels"),
    }
}

fn sibling_path_for(base_part: &str, filename: &str) -> String {
    match base_part.rsplit_once('/') {
        Some((dir, _)) => format!("{dir}/{filename}"),
        None => filename.to_owned(),
    }
}

fn resolve_workbook_path(
    archive: &mut ZipArchive<File>,
    limits: &Limits,
    budget: &mut ReadBudget,
) -> Result<String, XlsxError> {
    let Some(root_rels_xml) = read_optional_entry_utf8(archive, "_rels/.rels", limits, budget)?
    else {
        return Ok(DEFAULT_WORKBOOK_PATH.to_owned());
    };
    let root_rels = parse_relationships("_rels/.rels", &root_rels_xml)?;
    for rel in root_rels.values() {
        if matches!(
            rel.rel_type.as_str(),
            REL_TYPE_OFFICE_DOC_TRANSITIONAL | REL_TYPE_OFFICE_DOC_STRICT
        ) {
            return resolve_relationship_entry("", rel);
        }
    }
    Ok(DEFAULT_WORKBOOK_PATH.to_owned())
}

fn resolve_relationship_entry(base_part: &str, rel: &Relationship) -> Result<String, XlsxError> {
    if rel.is_external {
        return Err(XlsxError::UnsafeRelationshipTarget {
            target: rel.target.clone(),
        });
    }
    resolve_relationship_target(base_part, &rel.target)
}

fn resolve_relationship_target(base_part: &str, target: &str) -> Result<String, XlsxError> {
    let trimmed = target.trim();
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.contains(':')
        || trimmed.contains('\0')
    {
        return Err(XlsxError::UnsafeRelationshipTarget {
            target: target.to_owned(),
        });
    }

    let (is_absolute, raw_path) = match trimmed.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };

    let mut segments: Vec<&str> = Vec::new();
    if !is_absolute && let Some((dir, _)) = base_part.rsplit_once('/') {
        for seg in dir.split('/') {
            if !seg.is_empty() {
                segments.push(seg);
            }
        }
    }

    for seg in raw_path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                return Err(XlsxError::UnsafeRelationshipTarget {
                    target: target.to_owned(),
                });
            }
            part => segments.push(part),
        }
    }

    if segments.is_empty() {
        return Err(XlsxError::UnsafeRelationshipTarget {
            target: target.to_owned(),
        });
    }

    Ok(segments.join("/"))
}

fn read_required_entry_utf8(
    archive: &mut ZipArchive<File>,
    entry_name: &str,
    limits: &Limits,
    budget: &mut ReadBudget,
) -> Result<String, XlsxError> {
    read_optional_entry_utf8(archive, entry_name, limits, budget)?.ok_or_else(|| {
        XlsxError::MissingPart {
            part: entry_name.to_owned(),
        }
    })
}

fn read_optional_entry_utf8(
    archive: &mut ZipArchive<File>,
    entry_name: &str,
    limits: &Limits,
    budget: &mut ReadBudget,
) -> Result<Option<String>, XlsxError> {
    let mut entry = match archive.by_name(entry_name) {
        Ok(file) => file,
        Err(ZipError::FileNotFound) => return Ok(None),
        Err(err) => return Err(XlsxError::InvalidArchive(err.to_string())),
    };

    if entry.is_dir() {
        return Err(XlsxError::InvalidArchive(format!(
            "entry '{entry_name}' is a directory"
        )));
    }

    let declared_size = entry.size();
    let compressed_size = entry.compressed_size();

    if declared_size > limits.max_entry_uncompressed_bytes {
        return Err(XlsxError::EntryTooLarge {
            entry: entry_name.to_owned(),
            limit: limits.max_entry_uncompressed_bytes,
        });
    }
    if budget.total_uncompressed.saturating_add(declared_size) > limits.max_total_uncompressed_bytes
    {
        return Err(XlsxError::TotalUncompressedTooLarge {
            limit: limits.max_total_uncompressed_bytes,
        });
    }
    check_expansion_ratio(entry_name, compressed_size, declared_size, limits)?;

    budget.total_compressed = budget.total_compressed.saturating_add(compressed_size);
    let projected_total = budget.total_uncompressed.saturating_add(declared_size);
    check_expansion_ratio(entry_name, budget.total_compressed, projected_total, limits)?;

    let initial_cap = usize::try_from(declared_size.min(64 * 1024)).unwrap_or(64 * 1024);
    let mut bytes = Vec::with_capacity(initial_cap);
    let mut chunk = [0u8; 8192];
    let mut entry_read: u64 = 0;

    loop {
        let read_len = match entry.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(XlsxError::InvalidArchive(err.to_string())),
        };
        let read_u64 = u64::try_from(read_len).unwrap_or(u64::MAX);
        entry_read = entry_read.saturating_add(read_u64);
        budget.total_uncompressed = budget.total_uncompressed.saturating_add(read_u64);

        if entry_read > limits.max_entry_uncompressed_bytes {
            return Err(XlsxError::EntryTooLarge {
                entry: entry_name.to_owned(),
                limit: limits.max_entry_uncompressed_bytes,
            });
        }
        if budget.total_uncompressed > limits.max_total_uncompressed_bytes {
            return Err(XlsxError::TotalUncompressedTooLarge {
                limit: limits.max_total_uncompressed_bytes,
            });
        }
        check_expansion_ratio(entry_name, compressed_size, entry_read, limits)?;
        check_expansion_ratio(
            entry_name,
            budget.total_compressed,
            budget.total_uncompressed,
            limits,
        )?;

        bytes.extend_from_slice(&chunk[..read_len]);
    }

    let text = String::from_utf8(bytes).map_err(|_| XlsxError::InvalidUtf8 {
        entry: entry_name.to_owned(),
    })?;
    Ok(Some(text))
}

fn check_expansion_ratio(
    entry: &str,
    compressed: u64,
    uncompressed: u64,
    limits: &Limits,
) -> Result<(), XlsxError> {
    if uncompressed > limits.expansion_check_threshold_bytes {
        let max_allowed = compressed.max(1).saturating_mul(limits.max_expansion_ratio);
        if uncompressed > max_allowed {
            return Err(XlsxError::ExpansionLimitExceeded {
                entry: entry.to_owned(),
                compressed,
                uncompressed,
                max_ratio: limits.max_expansion_ratio,
            });
        }
    }
    Ok(())
}

fn parse_xml<'a>(entry: &str, raw_xml: &'a str) -> Result<Document<'a>, XlsxError> {
    let xml = raw_xml.strip_prefix('\u{feff}').unwrap_or(raw_xml);
    Document::parse(xml).map_err(|err| XlsxError::InvalidXml {
        entry: entry.to_owned(),
        message: err.to_string(),
    })
}

fn parse_relationships(
    entry_name: &str,
    xml: &str,
) -> Result<HashMap<String, Relationship>, XlsxError> {
    let doc = parse_xml(entry_name, xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "Relationships" {
        return Err(XlsxError::InvalidWorkbook(format!(
            "unexpected root element '{}' in '{entry_name}'",
            root.tag_name().name()
        )));
    }

    let mut rels = HashMap::new();
    for child in root.children() {
        if !child.is_element() || child.tag_name().name() != "Relationship" {
            continue;
        }
        let id = child
            .attribute("Id")
            .filter(|val| !val.is_empty())
            .ok_or_else(|| {
                XlsxError::InvalidWorkbook(format!("relationship missing Id in '{entry_name}'"))
            })?;
        let target = child.attribute("Target").ok_or_else(|| {
            XlsxError::InvalidWorkbook(format!("relationship '{id}' missing Target"))
        })?;
        let rel_type = child.attribute("Type").unwrap_or("").to_owned();
        let is_external = child
            .attribute("TargetMode")
            .is_some_and(|mode| mode.eq_ignore_ascii_case("external"));

        if rels
            .insert(
                id.to_owned(),
                Relationship {
                    rel_type,
                    target: target.to_owned(),
                    is_external,
                },
            )
            .is_some()
        {
            return Err(XlsxError::InvalidWorkbook(format!(
                "duplicate relationship id '{id}' in '{entry_name}'"
            )));
        }
    }

    Ok(rels)
}

fn parse_workbook_sheets(
    workbook_path: &str,
    xml: &str,
    rels: &HashMap<String, Relationship>,
    limits: &Limits,
) -> Result<Vec<SheetPart>, XlsxError> {
    let doc = parse_xml(workbook_path, xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "workbook" {
        return Err(XlsxError::InvalidWorkbook(format!(
            "unexpected workbook root element '{}'",
            root.tag_name().name()
        )));
    }

    let Some(sheets_node) = root
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "sheets")
    else {
        return Err(XlsxError::InvalidWorkbook(
            "workbook is missing <sheets> element".to_owned(),
        ));
    };

    let mut parts = Vec::new();
    for sheet_node in sheets_node.children() {
        if !sheet_node.is_element() || sheet_node.tag_name().name() != "sheet" {
            continue;
        }
        if parts.len() >= limits.max_sheets {
            return Err(XlsxError::LimitExceeded {
                kind: LimitKind::Sheets,
                limit: limits.max_sheets,
            });
        }

        let name = sheet_node
            .attribute("name")
            .ok_or_else(|| XlsxError::InvalidWorkbook("sheet missing name attribute".to_owned()))?
            .to_owned();
        let rel_id = sheet_node
            .attribute((REL_NS_TRANSITIONAL, "id"))
            .or_else(|| sheet_node.attribute((REL_NS_STRICT, "id")))
            .ok_or_else(|| {
                XlsxError::InvalidWorkbook(format!("sheet '{name}' missing relationship id"))
            })?;

        let rel = rels.get(rel_id).ok_or_else(|| {
            XlsxError::InvalidWorkbook(format!(
                "sheet '{name}' references unknown relationship '{rel_id}'"
            ))
        })?;
        let target_path = resolve_relationship_entry(workbook_path, rel)?;

        match rel.rel_type.as_str() {
            REL_TYPE_WORKSHEET_TRANSITIONAL | REL_TYPE_WORKSHEET_STRICT => {
                parts.push(SheetPart::Worksheet {
                    name,
                    path: target_path,
                });
            }
            REL_TYPE_CHARTSHEET_TRANSITIONAL | REL_TYPE_CHARTSHEET_STRICT => {
                parts.push(SheetPart::EmptyNonWorksheet { name });
            }
            other => {
                return Err(XlsxError::InvalidWorkbook(format!(
                    "sheet '{name}' has unsupported relationship type '{other}'"
                )));
            }
        }
    }

    Ok(parts)
}

fn load_shared_strings(
    archive: &mut ZipArchive<File>,
    workbook_path: &str,
    rels: &HashMap<String, Relationship>,
    limits: &Limits,
    budget: &mut ReadBudget,
) -> Result<Vec<String>, XlsxError> {
    let declared_rel = rels.values().find(|rel| {
        matches!(
            rel.rel_type.as_str(),
            REL_TYPE_SHARED_STRINGS_TRANSITIONAL | REL_TYPE_SHARED_STRINGS_STRICT
        )
    });

    let (part_path, xml) = match declared_rel {
        Some(rel) => {
            let resolved = resolve_relationship_entry(workbook_path, rel)?;
            let content = read_required_entry_utf8(archive, &resolved, limits, budget)?;
            (resolved, content)
        }
        None => {
            let fallback = sibling_path_for(workbook_path, "sharedStrings.xml");
            let Some(content) = read_optional_entry_utf8(archive, &fallback, limits, budget)?
            else {
                return Ok(Vec::new());
            };
            (fallback, content)
        }
    };

    parse_shared_strings(&part_path, &xml, limits)
}

fn parse_shared_strings(
    entry_name: &str,
    xml: &str,
    limits: &Limits,
) -> Result<Vec<String>, XlsxError> {
    let doc = parse_xml(entry_name, xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "sst" {
        return Err(XlsxError::InvalidSharedStrings(format!(
            "unexpected root element '{}'",
            root.tag_name().name()
        )));
    }

    let mut strings = Vec::new();
    for child in root.children() {
        if !child.is_element() || child.tag_name().name() != "si" {
            continue;
        }
        if strings.len() >= limits.max_shared_strings {
            return Err(XlsxError::LimitExceeded {
                kind: LimitKind::SharedStrings,
                limit: limits.max_shared_strings,
            });
        }
        strings.push(extract_rich_text(child, limits.max_cell_chars)?);
    }

    Ok(strings)
}

fn load_styles(
    archive: &mut ZipArchive<File>,
    workbook_path: &str,
    rels: &HashMap<String, Relationship>,
    limits: &Limits,
    budget: &mut ReadBudget,
) -> Result<Vec<Option<String>>, XlsxError> {
    let declared_rel = rels.values().find(|rel| {
        matches!(
            rel.rel_type.as_str(),
            REL_TYPE_STYLES_TRANSITIONAL | REL_TYPE_STYLES_STRICT
        )
    });

    let (part_path, xml) = match declared_rel {
        Some(rel) => {
            let resolved = resolve_relationship_entry(workbook_path, rel)?;
            let content = read_required_entry_utf8(archive, &resolved, limits, budget)?;
            (resolved, content)
        }
        None => {
            let fallback = sibling_path_for(workbook_path, "styles.xml");
            let Some(content) = read_optional_entry_utf8(archive, &fallback, limits, budget)?
            else {
                return Ok(Vec::new());
            };
            (fallback, content)
        }
    };

    parse_styles(&part_path, &xml, limits)
}

fn parse_styles(
    entry_name: &str,
    xml: &str,
    limits: &Limits,
) -> Result<Vec<Option<String>>, XlsxError> {
    let doc = parse_xml(entry_name, xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "styleSheet" {
        return Err(XlsxError::InvalidStyles(format!(
            "unexpected root element '{}'",
            root.tag_name().name()
        )));
    }

    let mut num_fmts: HashMap<u32, String> = HashMap::new();
    if let Some(num_fmts_node) = root
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "numFmts")
    {
        for child in num_fmts_node.children() {
            if !child.is_element() || child.tag_name().name() != "numFmt" {
                continue;
            }
            if num_fmts.len() >= limits.max_styles_xfs {
                return Err(XlsxError::LimitExceeded {
                    kind: LimitKind::Styles,
                    limit: limits.max_styles_xfs,
                });
            }
            let Some(id) = parse_optional_u32_style_attr(child.attribute("numFmtId"), "numFmtId")?
            else {
                continue;
            };
            let Some(code) = child.attribute("formatCode") else {
                continue;
            };
            if code.chars().count() > limits.max_cell_chars {
                return Err(XlsxError::LimitExceeded {
                    kind: LimitKind::CellLength,
                    limit: limits.max_cell_chars,
                });
            }
            num_fmts.insert(id, code.to_owned());
        }
    }

    let mut cell_style_xfs: Vec<Option<u32>> = Vec::new();
    if let Some(style_xfs_node) = root
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "cellStyleXfs")
    {
        for child in style_xfs_node.children() {
            if !child.is_element() || child.tag_name().name() != "xf" {
                continue;
            }
            if cell_style_xfs.len() >= limits.max_styles_xfs {
                return Err(XlsxError::LimitExceeded {
                    kind: LimitKind::Styles,
                    limit: limits.max_styles_xfs,
                });
            }
            let num_fmt_id =
                parse_optional_u32_style_attr(child.attribute("numFmtId"), "numFmtId")?;
            cell_style_xfs.push(num_fmt_id);
        }
    }

    let mut cell_xfs: Vec<Option<String>> = Vec::new();
    if let Some(xfs_node) = root
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "cellXfs")
    {
        for child in xfs_node.children() {
            if !child.is_element() || child.tag_name().name() != "xf" {
                continue;
            }
            if cell_xfs.len() >= limits.max_styles_xfs {
                return Err(XlsxError::LimitExceeded {
                    kind: LimitKind::Styles,
                    limit: limits.max_styles_xfs,
                });
            }
            let own_id = parse_optional_u32_style_attr(child.attribute("numFmtId"), "numFmtId")?;
            let inherited_id = parse_optional_usize_style_attr(child.attribute("xfId"), "xfId")?
                .and_then(|idx| cell_style_xfs.get(idx).copied().flatten());
            let apply_own = !matches!(child.attribute("applyNumberFormat"), Some("0" | "false"));
            let effective_id = if apply_own {
                own_id.or(inherited_id)
            } else {
                inherited_id.or(own_id)
            };
            let format_code = effective_id.and_then(|id| resolve_num_fmt_code(id, &num_fmts));
            cell_xfs.push(format_code);
        }
    }

    Ok(cell_xfs)
}

fn resolve_num_fmt_code(id: u32, num_fmts: &HashMap<u32, String>) -> Option<String> {
    // Only simple padding is interpreted. Do not copy arbitrary custom
    // formats into every style and numeric cell.
    let code = num_fmts.get(&id)?.trim();
    (code.len() <= 255 && code.bytes().all(|b| b == b'0')).then(|| code.to_owned())
}

fn parse_optional_u32_style_attr(
    raw: Option<&str>,
    attr_name: &str,
) -> Result<Option<u32>, XlsxError> {
    let Some(value) = raw else {
        return Ok(None);
    };
    value
        .trim()
        .parse::<u32>()
        .map(Some)
        .map_err(|_| XlsxError::InvalidStyles(format!("invalid {attr_name} '{value}'")))
}

fn parse_optional_usize_style_attr(
    raw: Option<&str>,
    attr_name: &str,
) -> Result<Option<usize>, XlsxError> {
    let Some(value) = raw else {
        return Ok(None);
    };
    value
        .trim()
        .parse::<usize>()
        .map(Some)
        .map_err(|_| XlsxError::InvalidStyles(format!("invalid {attr_name} '{value}'")))
}

fn parse_worksheet(
    sheet_name: &str,
    entry_name: &str,
    xml: &str,
    shared_strings: &[String],
    cell_num_fmts: &[Option<String>],
    limits: &Limits,
    budget: &mut ReadBudget,
) -> Result<SpreadsheetSheet, XlsxError> {
    let doc = parse_xml(entry_name, xml)?;
    let root = doc.root_element();
    if root.tag_name().name() != "worksheet" {
        return Err(XlsxError::InvalidWorksheet {
            sheet: sheet_name.to_owned(),
            message: format!("unexpected root element '{}'", root.tag_name().name()),
        });
    }

    let Some(sheet_data) = root
        .children()
        .find(|node| node.is_element() && node.tag_name().name() == "sheetData")
    else {
        return Ok(SpreadsheetSheet {
            name: sheet_name.to_owned(),
            headers: Vec::new(),
            rows: Vec::new(),
        });
    };

    let mut non_empty_rows: Vec<Vec<SpreadsheetCell>> = Vec::new();
    let mut max_width = 0usize;
    let mut parsed_rows = 0usize;

    for row_node in sheet_data.children() {
        if !row_node.is_element() || row_node.tag_name().name() != "row" {
            continue;
        }
        parsed_rows = parsed_rows.saturating_add(1);
        if parsed_rows > limits.max_rows_per_sheet {
            return Err(XlsxError::LimitExceeded {
                kind: LimitKind::Rows,
                limit: limits.max_rows_per_sheet,
            });
        }
        if let Some(raw_row) = row_node.attribute("r") {
            validate_row_number(raw_row, sheet_name, limits)?;
        }

        let mut row_cells: Vec<SpreadsheetCell> = Vec::new();
        let mut next_col = 0usize;

        for cell_node in row_node.children() {
            if !cell_node.is_element() || cell_node.tag_name().name() != "c" {
                continue;
            }
            budget.parsed_cells += 1;
            if budget.parsed_cells > limits.max_total_cells {
                return Err(XlsxError::LimitExceeded {
                    kind: LimitKind::Cells,
                    limit: limits.max_total_cells,
                });
            }

            let col = match cell_node.attribute("r") {
                Some(reference) => parse_cell_ref(reference, sheet_name, limits)?,
                None => {
                    if next_col >= limits.max_columns_per_sheet {
                        return Err(XlsxError::LimitExceeded {
                            kind: LimitKind::Columns,
                            limit: limits.max_columns_per_sheet,
                        });
                    }
                    next_col
                }
            };
            next_col = col.saturating_add(1);

            let cell = parse_cell(
                cell_node,
                sheet_name,
                shared_strings,
                cell_num_fmts,
                limits.max_cell_chars,
            )?;

            // Shared strings and styles can be referenced by many small cells.
            let text = cell.effective_text();
            budget.cell_bytes = budget.cell_bytes.saturating_add(text.len());
            if budget.cell_bytes > limits.max_total_uncompressed_bytes as usize {
                return Err(XlsxError::LimitExceeded {
                    kind: LimitKind::CellBytes,
                    limit: limits.max_total_uncompressed_bytes as usize,
                });
            }
            if !text.is_empty() {
                if row_cells.len() <= col {
                    row_cells.resize(col + 1, SpreadsheetCell::text(""));
                }
                if let Some(slot) = row_cells.get_mut(col) {
                    *slot = cell;
                }
            } else if let Some(slot) = row_cells.get_mut(col) {
                *slot = SpreadsheetCell::text("");
            }
        }

        if row_cells
            .iter()
            .any(|cell| !cell.effective_text().is_empty())
        {
            max_width = max_width.max(row_cells.len());
            let rectangle = max_width.saturating_mul(non_empty_rows.len() + 1);
            if rectangle
                > limits
                    .max_total_cells
                    .saturating_sub(budget.allocated_cells)
            {
                return Err(XlsxError::LimitExceeded {
                    kind: LimitKind::Cells,
                    limit: limits.max_total_cells,
                });
            }
            non_empty_rows.push(row_cells);
        }
    }

    budget.allocated_cells += max_width * non_empty_rows.len();
    let mut rows_iter = non_empty_rows.into_iter();
    let Some(header_cells) = rows_iter.next() else {
        return Ok(SpreadsheetSheet {
            name: sheet_name.to_owned(),
            headers: Vec::new(),
            rows: Vec::new(),
        });
    };

    let mut headers: Vec<String> = header_cells
        .iter()
        .map(SpreadsheetCell::effective_text)
        .collect();
    headers.resize(max_width, String::new());

    let rows: Vec<Vec<SpreadsheetCell>> = rows_iter
        .map(|mut row| {
            row.resize(max_width, SpreadsheetCell::text(""));
            row
        })
        .collect();

    Ok(SpreadsheetSheet {
        name: sheet_name.to_owned(),
        headers,
        rows,
    })
}

fn validate_row_number(raw_row: &str, sheet_name: &str, limits: &Limits) -> Result<(), XlsxError> {
    let trimmed = raw_row.trim();
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return Err(XlsxError::InvalidWorksheet {
            sheet: sheet_name.to_owned(),
            message: format!("invalid row index '{raw_row}'"),
        });
    }
    match trimmed.parse::<usize>() {
        Ok(0) => Err(XlsxError::InvalidWorksheet {
            sheet: sheet_name.to_owned(),
            message: format!("invalid row index '{raw_row}'"),
        }),
        Ok(n) if n > limits.max_rows_per_sheet => Err(XlsxError::LimitExceeded {
            kind: LimitKind::Rows,
            limit: limits.max_rows_per_sheet,
        }),
        Ok(_) => Ok(()),
        Err(_) => Err(XlsxError::LimitExceeded {
            kind: LimitKind::Rows,
            limit: limits.max_rows_per_sheet,
        }),
    }
}

fn parse_cell_ref(reference: &str, sheet_name: &str, limits: &Limits) -> Result<usize, XlsxError> {
    let bytes = reference.as_bytes();
    let split = bytes
        .iter()
        .position(|b| !b.is_ascii_alphabetic())
        .unwrap_or(bytes.len());
    let col_part = &reference[..split];
    let row_part = &reference[split..];

    if col_part.is_empty() || row_part.is_empty() || !row_part.bytes().all(|b| b.is_ascii_digit()) {
        return Err(XlsxError::InvalidWorksheet {
            sheet: sheet_name.to_owned(),
            message: format!("invalid cell reference '{reference}'"),
        });
    }

    let mut col_one_based: usize = 0;
    for byte in col_part.bytes() {
        let digit = usize::from(byte.to_ascii_uppercase() - b'A' + 1);
        col_one_based = col_one_based
            .checked_mul(26)
            .and_then(|val| val.checked_add(digit))
            .ok_or(XlsxError::LimitExceeded {
                kind: LimitKind::Columns,
                limit: limits.max_columns_per_sheet,
            })?;
    }
    let col_index = col_one_based
        .checked_sub(1)
        .ok_or_else(|| XlsxError::InvalidWorksheet {
            sheet: sheet_name.to_owned(),
            message: format!("invalid cell reference '{reference}'"),
        })?;
    if col_index >= limits.max_columns_per_sheet {
        return Err(XlsxError::LimitExceeded {
            kind: LimitKind::Columns,
            limit: limits.max_columns_per_sheet,
        });
    }

    validate_row_number(row_part, sheet_name, limits)?;
    Ok(col_index)
}

fn parse_cell(
    cell_node: Node<'_, '_>,
    sheet_name: &str,
    shared_strings: &[String],
    cell_num_fmts: &[Option<String>],
    max_cell_chars: usize,
) -> Result<SpreadsheetCell, XlsxError> {
    match cell_node.attribute("t") {
        Some("s") => {
            let Some(raw_idx) = extract_child_value(cell_node, "v", max_cell_chars)? else {
                return Ok(SpreadsheetCell::text(""));
            };
            let idx = raw_idx
                .trim()
                .parse::<usize>()
                .map_err(|_| XlsxError::InvalidWorksheet {
                    sheet: sheet_name.to_owned(),
                    message: format!("invalid shared string index '{raw_idx}'"),
                })?;
            let text = shared_strings
                .get(idx)
                .ok_or_else(|| XlsxError::InvalidWorksheet {
                    sheet: sheet_name.to_owned(),
                    message: format!("shared string index {idx} out of bounds"),
                })?;
            Ok(SpreadsheetCell::text(text.clone()))
        }
        Some("inlineStr") => {
            let Some(is_node) = cell_node
                .children()
                .find(|node| node.is_element() && node.tag_name().name() == "is")
            else {
                return Ok(SpreadsheetCell::text(""));
            };
            let text = extract_rich_text(is_node, max_cell_chars)?;
            Ok(SpreadsheetCell::text(text))
        }
        Some("str" | "e" | "d") => {
            let text = extract_child_value(cell_node, "v", max_cell_chars)?.unwrap_or_default();
            Ok(SpreadsheetCell::text(text))
        }
        Some("b") => {
            let raw = extract_child_value(cell_node, "v", max_cell_chars)?.unwrap_or_default();
            let text = match raw.trim() {
                "1" | "true" | "TRUE" => "TRUE".to_owned(),
                "0" | "false" | "FALSE" => "FALSE".to_owned(),
                other => other.to_owned(),
            };
            Ok(SpreadsheetCell::text(text))
        }
        None | Some("n") => {
            let Some(raw) = extract_child_value(cell_node, "v", max_cell_chars)? else {
                return Ok(SpreadsheetCell::text(""));
            };
            if raw.trim().is_empty() {
                return Ok(SpreadsheetCell::text(""));
            }
            let style_idx = match cell_node.attribute("s") {
                Some(raw_style) => Some(raw_style.trim().parse::<usize>().map_err(|_| {
                    XlsxError::InvalidWorksheet {
                        sheet: sheet_name.to_owned(),
                        message: format!("invalid cell style index '{raw_style}'"),
                    }
                })?),
                None => None,
            };
            let num_fmt = style_idx.and_then(|idx| cell_num_fmts.get(idx).cloned().flatten());
            Ok(SpreadsheetCell::formatted_number(raw, num_fmt))
        }
        Some(other) => Err(XlsxError::InvalidWorksheet {
            sheet: sheet_name.to_owned(),
            message: format!("unsupported cell type '{other}'"),
        }),
    }
}

fn extract_child_value(
    parent: Node<'_, '_>,
    tag: &str,
    max_chars: usize,
) -> Result<Option<String>, XlsxError> {
    let Some(node) = parent
        .children()
        .find(|child| child.is_element() && child.tag_name().name() == tag)
    else {
        return Ok(None);
    };
    let mut out = String::new();
    let mut char_count = 0usize;
    append_text_children(node, &mut out, &mut char_count, max_chars)?;
    Ok(Some(out))
}

fn extract_rich_text(container: Node<'_, '_>, max_chars: usize) -> Result<String, XlsxError> {
    let mut out = String::new();
    let mut char_count = 0usize;
    for child in container.children() {
        if !child.is_element() {
            continue;
        }
        match child.tag_name().name() {
            "t" => append_text_children(child, &mut out, &mut char_count, max_chars)?,
            "r" => {
                for run_child in child.children() {
                    if run_child.is_element() && run_child.tag_name().name() == "t" {
                        append_text_children(run_child, &mut out, &mut char_count, max_chars)?;
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

fn append_text_children(
    node: Node<'_, '_>,
    out: &mut String,
    char_count: &mut usize,
    max_chars: usize,
) -> Result<(), XlsxError> {
    for child in node.children() {
        if child.is_text()
            && let Some(text) = child.text()
        {
            *char_count = char_count.saturating_add(text.chars().count());
            if *char_count > max_chars {
                return Err(XlsxError::LimitExceeded {
                    kind: LimitKind::CellLength,
                    limit: max_chars,
                });
            }
            out.push_str(text);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    use super::*;

    static UNIT_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct UnitTempDir {
        dir: PathBuf,
    }

    impl UnitTempDir {
        fn new(label: &str) -> Self {
            let seq = UNIT_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let pid = std::process::id();
            let dir = std::env::temp_dir().join(format!("grade-xlsx-ut-{pid}-{label}-{seq}"));
            fs::create_dir_all(&dir).expect("create unit temp dir");
            Self { dir }
        }

        fn path(&self, name: &str) -> PathBuf {
            self.dir.join(name)
        }
    }

    impl Drop for UnitTempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn write_zip(path: &Path, method: CompressionMethod, entries: &[(&str, &[u8])]) {
        let file = File::create(path).expect("create test xlsx");
        let mut writer = ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(method);
        for (name, content) in entries {
            writer.start_file(*name, options).expect("start entry");
            writer.write_all(content).expect("write entry");
        }
        writer.finish().expect("finish zip");
    }

    fn minimal_workbook_entries(sheet_xml: &[u8]) -> [(&'static str, &[u8]); 3] {
        let wb = br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
        let rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
        [
            ("xl/workbook.xml", wb),
            ("xl/_rels/workbook.xml.rels", rels),
            ("xl/worksheets/sheet1.xml", sheet_xml),
        ]
    }

    #[test]
    fn counts_sparse_padding_against_the_workbook_cell_budget() {
        let temp = UnitTempDir::new("sparse");
        let path = temp.path("sparse.xlsx");
        let sheet = br#"<worksheet><sheetData>
            <row><c r="A1" t="str"><v>Size</v></c></row>
            <row><c r="D2" t="str"><v>M</v></c></row>
        </sheetData></worksheet>"#;
        write_zip(
            &path,
            CompressionMethod::Stored,
            &minimal_workbook_entries(sheet),
        );
        let limits = Limits {
            max_total_cells: 7,
            ..Limits::default()
        };
        assert!(matches!(
            open_xlsx_with_limits(&path, &limits),
            Err(XlsxError::LimitExceeded {
                kind: LimitKind::Cells,
                ..
            })
        ));
    }

    #[test]
    fn enforces_file_entry_total_and_archive_entry_limits() {
        let temp = UnitTempDir::new("size-limits");
        let sheet = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="inlineStr"><is><t>Tamanho</t></is></c></row>
    <row r="2"><c r="A2" t="inlineStr"><is><t>M</t></is></c></row>
  </sheetData>
</worksheet>"#;
        let path = temp.path("small.xlsx");
        write_zip(
            &path,
            CompressionMethod::Stored,
            &minimal_workbook_entries(sheet),
        );

        let tiny_file = Limits {
            max_file_bytes: 16,
            ..Limits::default()
        };
        let err = open_xlsx_with_limits(&path, &tiny_file).unwrap_err();
        assert!(matches!(err, XlsxError::FileTooLarge { .. }));

        let tiny_entries = Limits {
            max_archive_entries: 2,
            ..Limits::default()
        };
        let err = open_xlsx_with_limits(&path, &tiny_entries).unwrap_err();
        assert!(matches!(err, XlsxError::ArchiveEntryLimitExceeded { .. }));

        let tiny_entry_bytes = Limits {
            max_entry_uncompressed_bytes: 64,
            ..Limits::default()
        };
        let err = open_xlsx_with_limits(&path, &tiny_entry_bytes).unwrap_err();
        assert!(matches!(err, XlsxError::EntryTooLarge { .. }));

        let tiny_total_bytes = Limits {
            max_total_uncompressed_bytes: 400,
            ..Limits::default()
        };
        let err = open_xlsx_with_limits(&path, &tiny_total_bytes).unwrap_err();
        assert!(matches!(err, XlsxError::TotalUncompressedTooLarge { .. }));
    }

    #[test]
    fn enforces_cell_shared_string_length_and_style_limits() {
        let temp = UnitTempDir::new("content-limits");
        let wb = br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets><sheet name="S1" sheetId="1" r:id="rId1"/></sheets>
</workbook>"#;
        let rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
        let sst = br#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <si><t>Tamanho</t></si>
  <si><t>Grande</t></si>
</sst>"#;
        let styles = br#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1"><numFmt numFmtId="164" formatCode="000"/></numFmts>
  <cellXfs count="2"><xf numFmtId="0"/><xf numFmtId="164"/></cellXfs>
</styleSheet>"#;
        let sheet = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="s"><v>0</v></c></row>
    <row r="2"><c r="A2" t="s"><v>1</v></c></row>
  </sheetData>
</worksheet>"#;
        let path = temp.path("limits.xlsx");
        write_zip(
            &path,
            CompressionMethod::Deflated,
            &[
                ("xl/workbook.xml", wb),
                ("xl/_rels/workbook.xml.rels", rels),
                ("xl/sharedStrings.xml", sst),
                ("xl/styles.xml", styles),
                ("xl/worksheets/sheet1.xml", sheet),
            ],
        );

        let sst_limit = Limits {
            max_shared_strings: 1,
            ..Limits::default()
        };
        let err = open_xlsx_with_limits(&path, &sst_limit).unwrap_err();
        assert!(matches!(
            err,
            XlsxError::LimitExceeded {
                kind: LimitKind::SharedStrings,
                ..
            }
        ));

        let style_limit = Limits {
            max_styles_xfs: 1,
            ..Limits::default()
        };
        let err = open_xlsx_with_limits(&path, &style_limit).unwrap_err();
        assert!(matches!(
            err,
            XlsxError::LimitExceeded {
                kind: LimitKind::Styles,
                ..
            }
        ));

        let len_limit = Limits {
            max_cell_chars: 3,
            ..Limits::default()
        };
        let err = open_xlsx_with_limits(&path, &len_limit).unwrap_err();
        assert!(matches!(
            err,
            XlsxError::LimitExceeded {
                kind: LimitKind::CellLength,
                ..
            }
        ));

        let cell_limit = Limits {
            max_total_cells: 1,
            ..Limits::default()
        };
        let err = open_xlsx_with_limits(&path, &cell_limit).unwrap_err();
        assert!(matches!(
            err,
            XlsxError::LimitExceeded {
                kind: LimitKind::Cells,
                ..
            }
        ));
    }

    #[test]
    fn enforces_cumulative_expansion_and_invalid_utf8() {
        let temp = UnitTempDir::new("cumulative-bomb");
        let wb = br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="S1" sheetId="1" r:id="rId1"/>
    <sheet name="S2" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#;
        let rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#;
        let mut padded_sheet = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><!--"#,
        );
        padded_sheet.push_str(&" ".repeat(180_000));
        padded_sheet.push_str("--><sheetData/></worksheet>");

        let split_path = temp.path("split_bomb.xlsx");
        write_zip(
            &split_path,
            CompressionMethod::Deflated,
            &[
                ("xl/workbook.xml", wb),
                ("xl/_rels/workbook.xml.rels", rels),
                ("xl/worksheets/sheet1.xml", padded_sheet.as_bytes()),
                ("xl/worksheets/sheet2.xml", padded_sheet.as_bytes()),
            ],
        );
        let err = open_xlsx(&split_path).unwrap_err();
        assert!(matches!(err, XlsxError::ExpansionLimitExceeded { .. }));

        let bad_utf8_path = temp.path("bad_utf8.xlsx");
        write_zip(
            &bad_utf8_path,
            CompressionMethod::Stored,
            &minimal_workbook_entries(&[0xff, 0xfe, 0x00]),
        );
        let err = open_xlsx(&bad_utf8_path).unwrap_err();
        assert!(matches!(err, XlsxError::InvalidUtf8 { .. }));
    }

    #[test]
    fn supports_strict_ooxml_bom_style_inheritance_and_chartsheet() {
        let temp = UnitTempDir::new("strict-ooxml");
        let root_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" Target="/book/wb.xml"/>
</Relationships>"#;
        let wb = "\u{feff}<?xml version=\"1.0\" encoding=\"UTF-8\"?>
<workbook xmlns=\"http://purl.oclc.org/ooxml/spreadsheetml/main\"
          xmlns:r=\"http://purl.oclc.org/ooxml/officeDocument/relationships\">
  <sheets>
    <sheet name=\"Grafico\" sheetId=\"1\" r:id=\"rIdChart\"/>
    <sheet name=\"Dados\" sheetId=\"2\" r:id=\"rIdData\"/>
  </sheets>
</workbook>";
        let rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdChart" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/chartsheet" Target="chartsheets/chart1.xml"/>
  <Relationship Id="rIdData" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/worksheet" Target="worksheets/data.xml"/>
  <Relationship Id="rIdStyles" Type="http://purl.oclc.org/ooxml/officeDocument/relationships/styles" Target="styles.xml"/>
</Relationships>"#;
        let styles = br#"<?xml version="1.0" encoding="UTF-8"?>
<styleSheet xmlns="http://purl.oclc.org/ooxml/spreadsheetml/main">
  <numFmts count="1"><numFmt numFmtId="164" formatCode="000"/></numFmts>
  <cellStyleXfs count="2">
    <xf numFmtId="0"/>
    <xf numFmtId="164"/>
  </cellStyleXfs>
  <cellXfs count="2">
    <xf numFmtId="0" xfId="0"/>
    <xf numFmtId="0" xfId="1" applyNumberFormat="0"/>
  </cellXfs>
</styleSheet>"#;
        let sheet = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://purl.oclc.org/ooxml/spreadsheetml/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Tamanho</t></is></c>
      <c r="B1" t="inlineStr"><is><t>N&#186;</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>M</t></is></c>
      <c r="B2" s="1"><v>7</v></c>
    </row>
  </sheetData>
</worksheet>"#;

        let path = temp.path("strict.xlsx");
        write_zip(
            &path,
            CompressionMethod::Deflated,
            &[
                ("_rels/.rels", root_rels),
                ("book/wb.xml", wb.as_bytes()),
                ("book/_rels/wb.xml.rels", rels),
                ("book/styles.xml", styles),
                ("book/worksheets/data.xml", sheet),
            ],
        );

        let session = open_xlsx(&path).expect("open strict OOXML workbook");
        assert_eq!(session.sheet_names(), ["Grafico", "Dados"]);
        assert_eq!(session.active_sheet_index(), 1);
        assert_eq!(session.sample_rows(1), vec![vec!["M", "007"]]);
    }
}
