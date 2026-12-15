use std::fs::{self, File};
use std::io::Write;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use grade_core::catalog::Catalog;
use grade_core::import::{ColumnTarget, ImportError};
use grade_core::project::ProjectDraft;
use grade_core::sizing::SizeGroupPreset;
use grade_xlsx::{LimitKind, XlsxError, open_xlsx};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempXlsxDir {
    dir: PathBuf,
}

impl TempXlsxDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("grade-xlsx-it-{pid}-{label}-{seq}"));
        fs::create_dir_all(&dir).expect("create temp dir for xlsx test");
        Self { dir }
    }

    fn path(&self, filename: &str) -> PathBuf {
        self.dir.join(filename)
    }

    fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for TempXlsxDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn write_xlsx_file(path: &Path, entries: &[(&str, &[u8])]) {
    let file = File::create(path).expect("create xlsx file on disk");
    let mut writer = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, content) in entries {
        writer.start_file(*name, options).expect("start zip entry");
        writer.write_all(content).expect("write zip entry");
    }
    writer.finish().expect("finish zip archive");
}

const ROOT_RELS_STANDARD: &[u8] = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>
</Relationships>"#;

#[test]
fn reads_real_xlsx_preserving_simple_zeros_text_shared_and_inline_strings() {
    let temp = TempXlsxDir::new("zeros-and-strings");
    let xlsx_path = temp.path("elenco.xlsx");

    let workbook_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Elenco" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;

    let workbook_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="sharedStrings.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    let shared_strings_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" count="9" uniqueCount="9">
  <si><t>Jogador</t></si>
  <si><t>N&#186;</t></si>
  <si><t>Tam.</t></si>
  <si><t>Qtd.</t></si>
  <si><t>Gabriel</t><rPh sb="0" eb="1"><t>IGNORED</t></rPh></si>
  <si><r><rPr><b/></rPr><t>Lu</t></r><r><t>cas</t></r></si>
  <si><t>000</t></si>
  <si><t>M</t></si>
  <si><t>G</t></si>
</sst>"#;

    let styles_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="3">
    <numFmt numFmtId="164" formatCode="000"/>
    <numFmt numFmtId="165" formatCode="00"/>
    <numFmt numFmtId="166" formatCode="0.00"/>
  </numFmts>
  <cellStyleXfs count="1">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0"/>
  </cellStyleXfs>
  <cellXfs count="4">
    <xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/>
    <xf numFmtId="164" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="165" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
    <xf numFmtId="166" fontId="0" fillId="0" borderId="0" xfId="0" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#;

    let sheet_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="s"><v>0</v></c>
      <c r="B1" t="s"><v>1</v></c>
      <c r="C1" t="s"><v>2</v></c>
      <c r="D1" t="s"><v>3</v></c>
    </row>
    <row r="2">
      <c r="A2" t="s"><v>4</v></c>
      <c r="B2" s="1"><v>0</v></c>
      <c r="C2" t="s"><v>7</v></c>
      <c r="D2"><v>2</v></c>
    </row>
    <row r="3">
      <c r="A3" t="s"><v>5</v></c>
      <c r="B3" s="2"><v>7</v></c>
      <c r="C3" t="s"><v>8</v></c>
      <c r="D3"><v>1</v></c>
    </row>
    <row r="4">
      <c r="A4" t="inlineStr"><is><r><t>Ra</t></r><r><t>fael</t></r></is></c>
      <c r="B4" s="1"><v>7</v></c>
      <c r="C4" t="inlineStr"><is><t>GG</t></is></c>
      <c r="D4"><v>3</v></c>
    </row>
    <row r="5">
      <c r="A5" t="inlineStr"><is><t>Ana</t></is></c>
      <c r="B5" t="s"><v>6</v></c>
      <c r="C5" t="inlineStr"><is><t>P</t></is></c>
      <c r="D5"><v>1</v></c>
    </row>
    <row r="6">
      <c r="A6" t="str"><f>"Joao"</f><v>Joao</v></c>
      <c r="B6" s="0"><v>9</v></c>
      <c r="C6" t="inlineStr"><is><t>PP</t></is></c>
      <c r="D6"><v>1</v></c>
    </row>
    <row r="7">
      <c r="A7" t="inlineStr"><is><t>Bia</t></is></c>
      <c r="B7" s="3"><v>7</v></c>
      <c r="C7" t="inlineStr"><is><t>M</t></is></c>
      <c r="D7"><v>1</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    write_xlsx_file(
        &xlsx_path,
        &[
            ("_rels/.rels", ROOT_RELS_STANDARD),
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/sharedStrings.xml", shared_strings_xml),
            ("xl/styles.xml", styles_xml),
            ("xl/worksheets/sheet1.xml", sheet_xml),
        ],
    );

    let session = open_xlsx(&xlsx_path).expect("open valid xlsx");
    assert_eq!(session.source_name(), "elenco.xlsx");
    assert_eq!(session.sheet_names(), ["Elenco"]);
    assert_eq!(session.active_sheet_index(), 0);
    assert_eq!(session.row_count(), 6);
    assert_eq!(
        session.mapping(),
        &[
            ColumnTarget::Name,
            ColumnTarget::Number,
            ColumnTarget::Size,
            ColumnTarget::Quantity,
        ]
    );

    let rows = session.sample_rows(6);
    assert_eq!(rows[0], ["Gabriel", "000", "M", "2"]);
    assert_eq!(rows[1], ["Lucas", "07", "G", "1"]);
    assert_eq!(rows[2], ["Rafael", "007", "GG", "3"]);
    assert_eq!(rows[3], ["Ana", "000", "P", "1"]);
    assert_eq!(rows[4], ["Joao", "9", "PP", "1"]);
    assert_eq!(rows[5], ["Bia", "7", "M", "1"]);

    // Verify end-to-end import into grade-core Project (IMP-01..03, G).
    let mut catalog = Catalog::empty();
    let sports = catalog.create_section(None, "Esportiva").unwrap();
    let shirt = catalog.create_garment(&sports, "Camisa esportiva").unwrap();
    let player_group = catalog
        .create_size_group(&shirt, "Jogador", SizeGroupPreset::Standard)
        .unwrap();
    let mut draft = ProjectDraft::new("Série G XLSX");
    draft.toggle_garment(&catalog, &shirt).unwrap();
    let mut project = draft.confirm().unwrap();

    let outcome = project.apply_import(&catalog, &session, None).unwrap();
    let ids = outcome.imported_records;
    assert_eq!(ids.len(), 6);
    project
        .associate_records_to_garment(&catalog, &ids, &shirt)
        .unwrap();
    project
        .associate_records_to_group(&catalog, &ids, &player_group)
        .unwrap();

    assert!(
        ids.iter()
            .all(|id| project.is_record_ready(&catalog, id).unwrap())
    );
    assert_eq!(
        project.record(&ids[0]).unwrap().number.as_deref(),
        Some("000")
    );
    assert_eq!(
        project.record(&ids[1]).unwrap().number.as_deref(),
        Some("07")
    );
    assert_eq!(
        project.record(&ids[2]).unwrap().number.as_deref(),
        Some("007")
    );
    assert_eq!(
        project.record(&ids[3]).unwrap().number.as_deref(),
        Some("000")
    );
    assert_eq!(
        project.record(&ids[4]).unwrap().number.as_deref(),
        Some("9")
    );
    assert_eq!(
        project.record(&ids[2]).unwrap().quantity,
        NonZeroU64::new(3)
    );
    assert_eq!(project.total_units(), 9);
}

#[test]
fn resolves_multiple_sheets_via_relationships_and_skips_empty_first_sheet() {
    let temp = TempXlsxDir::new("multi-sheet-rels");
    let xlsx_path = temp.path("pedido.xlsx");

    let workbook_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Capa" sheetId="1" r:id="rIdCapa"/>
    <sheet name="Jogadores" sheetId="2" r:id="rIdJogadores"/>
    <sheet name="Reserva" sheetId="3" r:id="rIdReserva"/>
  </sheets>
</workbook>"#;

    let workbook_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rIdCapa" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="/xl/custom_sheets/capa.xml"/>
  <Relationship Id="rIdJogadores" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="custom_sheets/elenco.xml"/>
  <Relationship Id="rIdReserva" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="custom_sheets/reserva.xml"/>
  <Relationship Id="rIdStrings" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/sharedStrings" Target="custom_strings.xml"/>
  <Relationship Id="rIdStyles" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="/xl/custom_styles.xml"/>
</Relationships>"#;

    let shared_strings = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <si><t>Grupo</t></si>
  <si><t>Tamanho</t></si>
  <si><t>Qtd.</t></si>
  <si><t>N&#186;</t></si>
  <si><t>Jogador</t></si>
  <si><t>Goleiro</t></si>
  <si><t>M</t></si>
</sst>"#;

    let styles = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1">
    <numFmt numFmtId="164" formatCode="00"/>
  </numFmts>
  <cellXfs count="2">
    <xf numFmtId="0"/>
    <xf numFmtId="164"/>
  </cellXfs>
</styleSheet>"#;

    let empty_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData/>
</worksheet>"#;

    let players_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="s"><v>0</v></c>
      <c r="B1" t="s"><v>1</v></c>
      <c r="C1" t="s"><v>2</v></c>
      <c r="D1" t="s"><v>3</v></c>
    </row>
    <row r="2">
      <c r="A2" t="s"><v>4</v></c>
      <c r="B2" t="s"><v>6</v></c>
      <c r="C2"><v>1</v></c>
      <c r="D2" s="1"><v>7</v></c>
    </row>
    <row r="3">
      <c r="A3" t="s"><v>5</v></c>
      <c r="B3" t="s"><v>6</v></c>
      <c r="C3"><v>2</v></c>
      <c r="D3" s="0"><v>1</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    let reserve_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Nome</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Tam.</t></is></c>
    </row>
    <row r="2">
      <c r="A2" t="inlineStr"><is><t>Pedro</t></is></c>
      <c r="B2" t="inlineStr"><is><t>G</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;

    write_xlsx_file(
        &xlsx_path,
        &[
            ("_rels/.rels", ROOT_RELS_STANDARD),
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/custom_strings.xml", shared_strings),
            ("xl/custom_styles.xml", styles),
            ("xl/custom_sheets/capa.xml", empty_sheet),
            ("xl/custom_sheets/elenco.xml", players_sheet),
            ("xl/custom_sheets/reserva.xml", reserve_sheet),
        ],
    );

    let mut session = open_xlsx(&xlsx_path).expect("open multi-sheet xlsx");
    assert_eq!(session.source_name(), "pedido.xlsx");
    assert_eq!(session.sheet_names(), ["Capa", "Jogadores", "Reserva"]);
    assert_eq!(session.active_sheet_index(), 1);
    assert_eq!(
        session.sample_rows(2),
        vec![
            vec!["Jogador", "M", "1", "07"],
            vec!["Goleiro", "M", "2", "1"]
        ]
    );

    session.select_sheet(2).expect("select Reserva sheet");
    assert_eq!(session.row_count(), 1);
    assert_eq!(session.sample_rows(1), vec![vec!["Pedro", "G"]]);
    assert_eq!(session.select_sheet(0), Err(ImportError::NoUsableRows));
}

#[test]
fn preserves_sparse_columns_sparse_rows_and_omitted_cell_refs() {
    let temp = TempXlsxDir::new("sparse-columns");
    let xlsx_path = temp.path("esparso.xlsx");

    let workbook_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Esparsa" sheetId="1" r:id="rId1"/>
    <sheet name="SemRef" sheetId="2" r:id="rId2"/>
  </sheets>
</workbook>"#;

    let workbook_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
  <Relationship Id="rId3" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles" Target="styles.xml"/>
</Relationships>"#;

    let styles_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<styleSheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <numFmts count="1">
    <numFmt numFmtId="164" formatCode="000"/>
  </numFmts>
  <cellXfs count="2">
    <xf numFmtId="0"/>
    <xf numFmtId="164" applyNumberFormat="1"/>
  </cellXfs>
</styleSheet>"#;

    let sparse_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"/>
    <row r="2">
      <c r="B2" t="inlineStr"><is><t>Jogador</t></is></c>
      <c r="D2" t="inlineStr"><is><t>N&#186;</t></is></c>
      <c r="F2" t="inlineStr"><is><t>Tamanho</t></is></c>
      <c r="K2" s="1"/>
    </row>
    <row r="4">
      <c r="B4" t="inlineStr"><is><t>Lucas</t></is></c>
      <c r="D4" s="1"><v>7</v></c>
      <c r="F4" t="inlineStr"><is><t>G</t></is></c>
    </row>
    <row r="7">
      <c r="D7" s="1"><v>0</v></c>
      <c r="F7" t="inlineStr"><is><t>M</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;

    let sequential_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row>
      <c t="inlineStr"><is><t>Nome</t></is></c>
      <c t="inlineStr"><is><t>Tamanho</t></is></c>
    </row>
    <row>
      <c t="inlineStr"><is><t>Maria</t></is></c>
      <c t="inlineStr"><is><t>P</t></is></c>
      <c r="D2" s="1"><v>5</v></c>
    </row>
  </sheetData>
</worksheet>"#;

    write_xlsx_file(
        &xlsx_path,
        &[
            ("_rels/.rels", ROOT_RELS_STANDARD),
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/styles.xml", styles_xml),
            ("xl/worksheets/sheet1.xml", sparse_sheet),
            ("xl/worksheets/sheet2.xml", sequential_sheet),
        ],
    );

    let mut session = open_xlsx(&xlsx_path).expect("open sparse xlsx");
    assert_eq!(session.headers(), ["", "Jogador", "", "Nº", "", "Tamanho"]);
    assert_eq!(
        session.mapping(),
        &[
            ColumnTarget::Ignore,
            ColumnTarget::Name,
            ColumnTarget::Ignore,
            ColumnTarget::Number,
            ColumnTarget::Ignore,
            ColumnTarget::Size,
        ]
    );
    let rows = session.sample_rows(2);
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0], ["", "Lucas", "", "007", "", "G"]);
    assert_eq!(rows[1], ["", "", "", "000", "", "M"]);

    session.select_sheet(1).expect("select SemRef sheet");
    assert_eq!(session.headers(), ["Nome", "Tamanho", "", ""]);
    assert_eq!(session.sample_rows(1), vec![vec!["Maria", "P", "", "005"]]);
}

#[test]
fn rejects_zip_expansion_bomb() {
    let temp = TempXlsxDir::new("zip-bomb");
    let xlsx_path = temp.path("bomb.xlsx");

    let workbook_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Bomb" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;

    let workbook_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    // 1 MiB of spaces inside XML compresses to ~1 KiB (~1000x expansion > 100x limit).
    let mut bomb_sheet = String::with_capacity(1_050_000);
    bomb_sheet.push_str(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><!--"#,
    );
    bomb_sheet.push_str(&" ".repeat(1_048_576));
    bomb_sheet.push_str("--><sheetData/></worksheet>");

    write_xlsx_file(
        &xlsx_path,
        &[
            ("_rels/.rels", ROOT_RELS_STANDARD),
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/worksheets/sheet1.xml", bomb_sheet.as_bytes()),
        ],
    );

    let err = open_xlsx(&xlsx_path).expect_err("expansion bomb must be rejected");
    assert!(
        matches!(err, XlsxError::ExpansionLimitExceeded { .. }),
        "expected ExpansionLimitExceeded, got {err:?}"
    );
}

#[test]
fn rejects_structural_limits_for_sparse_columns_rows_and_sheets() {
    let temp = TempXlsxDir::new("structural-limits");

    let workbook_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="S1" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;

    let workbook_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;

    // 1. Sparse column far beyond 256 columns (XFD = 16,384).
    let wide_path = temp.path("wide_col.xlsx");
    let wide_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="XFD1" t="inlineStr"><is><t>Tamanho</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;
    write_xlsx_file(
        &wide_path,
        &[
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/worksheets/sheet1.xml", wide_sheet),
        ],
    );
    let err = open_xlsx(&wide_path).expect_err("column XFD must fail column limit");
    assert!(
        matches!(
            err,
            XlsxError::LimitExceeded {
                kind: LimitKind::Columns,
                ..
            }
        ),
        "expected column limit error, got {err:?}"
    );

    // 2. Sparse row beyond 100,000 rows.
    let tall_path = temp.path("tall_row.xlsx");
    let tall_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="200000">
      <c r="A200000" t="inlineStr"><is><t>M</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;
    write_xlsx_file(
        &tall_path,
        &[
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", workbook_rels),
            ("xl/worksheets/sheet1.xml", tall_sheet),
        ],
    );
    let err = open_xlsx(&tall_path).expect_err("row 200000 must fail row limit");
    assert!(
        matches!(
            err,
            XlsxError::LimitExceeded {
                kind: LimitKind::Rows,
                ..
            }
        ),
        "expected row limit error, got {err:?}"
    );

    // 3. Too many sheets (> 64).
    let many_sheets_path = temp.path("many_sheets.xlsx");
    let mut wb = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships"><sheets>"#,
    );
    let mut rels = String::from(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
    );
    for idx in 1..=65 {
        let sheet_tag = format!(r#"<sheet name="S{idx}" sheetId="{idx}" r:id="rId{idx}"/>"#);
        wb.push_str(&sheet_tag);
        let rel_tag = format!(
            r#"<Relationship Id="rId{idx}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>"#
        );
        rels.push_str(&rel_tag);
    }
    wb.push_str("</sheets></workbook>");
    rels.push_str("</Relationships>");
    write_xlsx_file(
        &many_sheets_path,
        &[
            ("xl/workbook.xml", wb.as_bytes()),
            ("xl/_rels/workbook.xml.rels", rels.as_bytes()),
        ],
    );
    let err = open_xlsx(&many_sheets_path).expect_err("65 sheets must fail sheet limit");
    assert!(
        matches!(
            err,
            XlsxError::LimitExceeded {
                kind: LimitKind::Sheets,
                ..
            }
        ),
        "expected sheet limit error, got {err:?}"
    );
}

#[test]
fn rejects_unsafe_relationships_and_dtd_xml() {
    let temp = TempXlsxDir::new("security");

    let workbook_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="S1" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;

    // 1. Path traversal in worksheet relationship target.
    let traversal_path = temp.path("traversal.xlsx");
    let traversal_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="../outside.xml"/>
</Relationships>"#;
    write_xlsx_file(
        &traversal_path,
        &[
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", traversal_rels),
        ],
    );
    let err = open_xlsx(&traversal_path).expect_err("parent traversal target must be rejected");
    assert!(
        matches!(err, XlsxError::UnsafeRelationshipTarget { .. }),
        "expected UnsafeRelationshipTarget, got {err:?}"
    );

    // 2. External relationship target.
    let external_path = temp.path("external.xlsx");
    let external_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="https://example.invalid/sheet.xml" TargetMode="External"/>
</Relationships>"#;
    write_xlsx_file(
        &external_path,
        &[
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", external_rels),
        ],
    );
    let err = open_xlsx(&external_path).expect_err("external target must be rejected");
    assert!(
        matches!(err, XlsxError::UnsafeRelationshipTarget { .. }),
        "expected UnsafeRelationshipTarget, got {err:?}"
    );

    // 3. DTD / XML entity expansion attempt.
    let dtd_path = temp.path("dtd.xlsx");
    let dtd_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let dtd_sheet = br#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE worksheet [<!ENTITY xxe "blocked">]>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData/>
</worksheet>"#;
    write_xlsx_file(
        &dtd_path,
        &[
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", dtd_rels),
            ("xl/worksheets/sheet1.xml", dtd_sheet),
        ],
    );
    let err = open_xlsx(&dtd_path).expect_err("DTD must be rejected");
    assert!(
        matches!(err, XlsxError::InvalidXml { .. }),
        "expected InvalidXml for DTD, got {err:?}"
    );
}

#[test]
fn reports_explicit_errors_for_missing_corrupt_and_unusable_files() {
    let temp = TempXlsxDir::new("errors");

    // 1. Non-existent file -> Io.
    let missing_path = temp.path("does_not_exist.xlsx");
    assert!(matches!(open_xlsx(&missing_path), Err(XlsxError::Io(_))));

    // 2. Directory instead of file -> NotARegularFile.
    assert!(matches!(
        open_xlsx(temp.dir()),
        Err(XlsxError::NotARegularFile)
    ));

    // 3. Corrupt / non-ZIP file -> InvalidArchive.
    let garbage_path = temp.path("garbage.xlsx");
    fs::write(&garbage_path, b"not a zip archive").expect("write garbage file");
    assert!(matches!(
        open_xlsx(&garbage_path),
        Err(XlsxError::InvalidArchive(_))
    ));

    // 4. Valid ZIP missing xl/workbook.xml -> MissingPart.
    let no_wb_path = temp.path("no_workbook.xlsx");
    write_xlsx_file(&no_wb_path, &[("hello.txt", b"world")]);
    assert!(matches!(
        open_xlsx(&no_wb_path),
        Err(XlsxError::MissingPart { .. })
    ));

    // 5. Workbook referencing unknown relationship ID -> InvalidWorkbook.
    let bad_rel_path = temp.path("bad_rel.xlsx");
    let workbook_xml = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="S1" sheetId="1" r:id="rIdMissing"/>
  </sheets>
</workbook>"#;
    let empty_rels = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#;
    write_xlsx_file(
        &bad_rel_path,
        &[
            ("xl/workbook.xml", workbook_xml),
            ("xl/_rels/workbook.xml.rels", empty_rels),
        ],
    );
    assert!(matches!(
        open_xlsx(&bad_rel_path),
        Err(XlsxError::InvalidWorkbook(_))
    ));

    // 6. Out-of-bounds shared string index -> InvalidWorksheet.
    let bad_sst_path = temp.path("bad_sst.xlsx");
    let wb_ok = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
          xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="S1" sheetId="1" r:id="rId1"/>
  </sheets>
</workbook>"#;
    let rels_ok = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
</Relationships>"#;
    let bad_sst_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="A1" t="s"><v>42</v></c></row>
  </sheetData>
</worksheet>"#;
    write_xlsx_file(
        &bad_sst_path,
        &[
            ("xl/workbook.xml", wb_ok),
            ("xl/_rels/workbook.xml.rels", rels_ok),
            ("xl/worksheets/sheet1.xml", bad_sst_sheet),
        ],
    );
    assert!(matches!(
        open_xlsx(&bad_sst_path),
        Err(XlsxError::InvalidWorksheet { .. })
    ));

    // 7. Malformed cell reference -> InvalidWorksheet.
    let bad_ref_path = temp.path("bad_ref.xlsx");
    let bad_ref_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1"><c r="123" t="inlineStr"><is><t>M</t></is></c></row>
  </sheetData>
</worksheet>"#;
    write_xlsx_file(
        &bad_ref_path,
        &[
            ("xl/workbook.xml", wb_ok),
            ("xl/_rels/workbook.xml.rels", rels_ok),
            ("xl/worksheets/sheet1.xml", bad_ref_sheet),
        ],
    );
    assert!(matches!(
        open_xlsx(&bad_ref_path),
        Err(XlsxError::InvalidWorksheet { .. })
    ));

    // 8. Valid workbook with header-only sheet -> Import(NoUsableSheets).
    let header_only_path = temp.path("header_only.xlsx");
    let header_only_sheet = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Nome</t></is></c>
      <c r="B1" t="inlineStr"><is><t>Tamanho</t></is></c>
    </row>
  </sheetData>
</worksheet>"#;
    write_xlsx_file(
        &header_only_path,
        &[
            ("xl/workbook.xml", wb_ok),
            ("xl/_rels/workbook.xml.rels", rels_ok),
            ("xl/worksheets/sheet1.xml", header_only_sheet),
        ],
    );
    let err = open_xlsx(&header_only_path).unwrap_err();
    assert!(matches!(
        err,
        XlsxError::Import(ImportError::NoUsableSheets)
    ));
}
