#![cfg(feature = "pdf")]
//! Header rows of ruled and filled grid tables, from layout evidence only: a
//! bold heading band over plain rows, or a drawn line under the headings with
//! unruled rows below it (a booktabs table shell). Row 0 is never assumed to
//! be a header.
use bulkparse::{BlockContent, Inline, Parser};
use lopdf::{dictionary, Document, Object, Stream};

const LEFT: f64 = 40.;
const RIGHT: f64 = 520.;
const TOP: f64 = 700.;
const PITCH: f64 = 20.;
const COLUMNS: [f64; 4] = [45., 205., 325., 445.];

fn pdf(content: String) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let normal =
        doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica"});
    let bold = doc
        .add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Helvetica-Bold"});
    let pages = doc.new_object_id();
    let stream = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! {"Font"=>dictionary!{"F1"=>normal,"F2"=>bold}},
        "Contents" => stream,
    });
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {"Type"=>"Pages","Count"=>1,"Kids"=>vec![page.into()]}),
    );
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

/// Text rows, each with its font: `F2` is bold.
fn text(rows: &[(&str, &[&str])]) -> String {
    let mut s = String::from("BT ");
    for (r, (font, cells)) in rows.iter().enumerate() {
        let y = TOP - PITCH * r as f64 - 14.;
        for (c, cell) in cells.iter().enumerate() {
            // A leading `*` sets one cell in bold.
            let (font, cell) = match cell.strip_prefix('*') {
                Some(rest) => ("F2", rest),
                None => (*font, *cell),
            };
            if !cell.is_empty() {
                s += &format!("/{font} 10 Tf 1 0 0 1 {} {y} Tm ({cell}) Tj ", COLUMNS[c]);
            }
        }
    }
    s + "ET "
}

fn line(y: f64) -> String {
    format!("{LEFT} {y} m {RIGHT} {y} l S ")
}

/// A fully ruled grid: every row and column edge is drawn.
fn ruled_grid(rows: &[(&str, &[&str])]) -> String {
    let mut s = String::from("0.5 w ");
    for r in 0..=rows.len() {
        s += &line(TOP - PITCH * r as f64);
    }
    let bottom = TOP - PITCH * rows.len() as f64;
    for x in [LEFT, 200., 320., 440., RIGHT] {
        s += &format!("{x} {TOP} m {x} {bottom} l S ");
    }
    s + &text(rows)
}

/// A drawn line along the top of row `r` across columns `from..to`.
fn partial(r: usize, from: usize, to: usize) -> String {
    let edges = [LEFT, 200., 320., 440., RIGHT];
    let y = TOP - PITCH * r as f64;
    format!("{} {y} m {} {y} l S ", edges[from], edges[to])
}

/// A table shell drawn as white cell fills, with lines drawn only at the
/// top, under the first `headings` rows, at the bottom and at `extra` rows.
fn booktabs(rows: &[(&str, &[&str])], headings: usize, extra: &[usize]) -> String {
    let mut s = String::from("1 g ");
    let edges = [LEFT, 200., 320., 440., RIGHT];
    for r in 0..rows.len() {
        let y = TOP - PITCH * (r + 1) as f64;
        for w in edges.windows(2) {
            s += &format!("{} {y} {} {PITCH} re f ", w[0], w[1] - w[0]);
        }
    }
    s += "0 g 0.5 w ";
    for r in [0, headings, rows.len()].iter().chain(extra) {
        s += &line(TOP - PITCH * *r as f64);
    }
    s + &text(rows)
}

struct Table {
    header_rows: usize,
    rows: Vec<Vec<String>>,
}

fn tables(content: String) -> (Vec<Table>, Vec<String>) {
    let result = Parser::default()
        .parse_bytes(&pdf(content), Some("x.pdf"))
        .unwrap();
    let cell = |blocks: &[bulkparse::Block]| {
        blocks
            .iter()
            .filter_map(|b| match &b.content {
                BlockContent::Paragraph { inlines } => Some(
                    inlines
                        .iter()
                        .map(|i| match i {
                            Inline::Text { text } => text.as_str(),
                            _ => "",
                        })
                        .collect::<String>(),
                ),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let out = result
        .document
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
            BlockContent::Table { rows, header_rows } => Some(Table {
                header_rows: *header_rows,
                rows: rows
                    .iter()
                    .map(|r| r.iter().map(|c| cell(&c.blocks)).collect())
                    .collect(),
            }),
            _ => None,
        })
        .collect();
    let codes = result.diagnostics.iter().map(|d| d.code.clone()).collect();
    (out, codes)
}

const BODY: [&[&str]; 3] = [
    &["Age (years)", "41.2", "39.8", "40.5"],
    &["Weight (kg)", "71.0", "69.4", "70.2"],
    &["Height (cm)", "168", "171", "170"],
];

fn rows<'a>(head: &[(&'a str, &'a [&'a str])], body: &'a str) -> Vec<(&'a str, &'a [&'a str])> {
    let mut rows = head.to_vec();
    rows.extend(BODY.iter().map(|r| (body, *r)));
    rows
}

const HEADINGS: &[&str] = &["Characteristic", "Drug A", "Drug B", "Total"];

#[test]
fn a_bold_heading_row_over_plain_rows_is_a_header() {
    let (t, codes) = tables(ruled_grid(&rows(&[("F2", HEADINGS)], "F1")));
    assert_eq!(t.len(), 1);
    assert_eq!(t[0].header_rows, 1);
    assert_eq!(t[0].rows[0], HEADINGS);
    assert!(codes.iter().any(|c| c == "pdf_table_header_inferred"));
}

#[test]
fn a_ruled_grid_without_heading_evidence_has_no_header() {
    // Row 0 is never assumed to be a header.
    let (t, codes) = tables(ruled_grid(&rows(&[("F1", HEADINGS)], "F1")));
    assert_eq!(t[0].header_rows, 0);
    assert!(!codes.iter().any(|c| c == "pdf_table_header_inferred"));
    // Bold everywhere is no band either.
    let (t, _) = tables(ruled_grid(&rows(&[("F2", HEADINGS)], "F2")));
    assert_eq!(t[0].header_rows, 0);
}

#[test]
fn a_bold_row_of_values_is_not_a_header() {
    let (t, _) = tables(ruled_grid(&rows(
        &[("F2", &["Total", "120", "118", "238"])],
        "F1",
    )));
    assert_eq!(t[0].header_rows, 0);
}

#[test]
fn a_bold_group_label_under_the_headings_is_not_a_header() {
    let (t, _) = tables(ruled_grid(&rows(
        &[("F2", HEADINGS), ("F2", &["Vital signs", "", "", ""])],
        "F1",
    )));
    assert_eq!(t[0].header_rows, 1);
}

#[test]
fn a_line_under_the_headings_of_an_unruled_shell_marks_them() {
    let head: &[(&str, &[&str])] = &[
        ("F1", &["Summary of Vital Signs", "", "", ""]),
        ("F1", HEADINGS),
        ("F1", &["", "(N=xx)", "(N=xx)", "(N=xx)"]),
    ];
    let (t, codes) = tables(booktabs(&rows(head, "F1"), 3, &[]));
    assert_eq!(t[0].header_rows, 3, "{:?}", t[0].rows);
    assert!(codes.iter().any(|c| c == "pdf_table_header_inferred"));
    // A line further down (above a footnote) and an empty row below the
    // bottom line keep the same headings.
    let mut long = rows(head, "F1");
    long.push(("F1", &["Note: placeholder values.", "", "", ""]));
    long.push(("F1", &["", "", "", ""]));
    let (t, _) = tables(booktabs(&long, 3, &[6]));
    assert_eq!(t[0].header_rows, 3, "{:?}", t[0].rows);
}

#[test]
fn lines_under_every_row_or_values_above_the_line_are_no_header() {
    let head: &[(&str, &[&str])] = &[("F1", HEADINGS)];
    let (t, _) = tables(booktabs(&rows(head, "F1"), 1, &[2, 3]));
    assert_eq!(t[0].header_rows, 0, "{:?}", t[0].rows);
    let (t, _) = tables(booktabs(
        &rows(&[("F1", &["Screened", "120", "118", "238"])], "F1"),
        1,
        &[],
    ));
    assert_eq!(t[0].header_rows, 0, "{:?}", t[0].rows);
}

// A protocol table with records divided by a partial line (through one
// column) above a later line across the grid: that line is not under the
// headings, and the records above it are not headings.
#[test]
fn records_divided_by_a_partial_line_are_not_headings() {
    let records: &[(&str, &[&str])] = &[
        ("F1", &["Prescreening", "Visit 0", "Blood", "Kit A"]),
        ("F1", &["Screening", "Visit 1", "Urine", "Kit B"]),
    ];
    let mut plain = vec![("F1", HEADINGS)];
    plain.extend_from_slice(records);
    plain.extend(BODY.iter().map(|r| ("F1", *r)));
    let content = |rows: &[(&str, &[&str])]| booktabs(rows, 3, &[]) + &partial(2, 2, 3);
    let (t, _) = tables(content(&plain));
    assert_eq!(t[0].header_rows, 0, "{:?}", t[0].rows);
    // With a bold heading row, that row is the header.
    plain[0] = ("F2", HEADINGS);
    let (t, _) = tables(content(&plain));
    assert_eq!(t[0].header_rows, 1, "{:?}", t[0].rows);
}

// A worksheet: a bold section label with a fill-in prompt is a form field,
// not a column heading, even over bold column labels.
#[test]
fn a_bold_row_with_a_fill_in_blank_is_not_a_header() {
    let sheet: &[(&str, &[&str])] = &[
        ("F2", &["Mental state:", "[exam if used: ______]"]),
        ("F2", &["Areas", "Probes"]),
        ("F1", &["Arousal and attention", "Confusion or clarity"]),
        ("F1", &["Orientation", "Time, place and person"]),
        ("F1", &["Memory", "Registration and recall"]),
    ];
    let mut content = String::from("0.5 w ");
    for r in 0..=sheet.len() {
        content += &line(TOP - PITCH * r as f64);
    }
    let bottom = TOP - PITCH * sheet.len() as f64;
    for x in [LEFT, 200., RIGHT] {
        content += &format!("{x} {TOP} m {x} {bottom} l S ");
    }
    let (t, _) = tables(content + &text(sheet));
    assert_eq!(t[0].header_rows, 0, "{:?}", t[0].rows);
}

// A shell whose group heading spans two columns with a line under it: that
// partial line is heading structure, not a division of records.
#[test]
fn a_line_under_a_spanning_heading_stays_in_the_heading_band() {
    let rows: Vec<(&str, &[&str])> = vec![
        ("F1", &["", "Treatment", "", "Total"]),
        ("F1", &["Characteristic", "Drug A", "Drug B", "(N=xx)"]),
        ("F1", BODY[0]),
        ("F1", BODY[1]),
        ("F1", BODY[2]),
    ];
    let edges = [LEFT, 200., 320., 440., RIGHT];
    let mut s = String::from("1 g ");
    for r in 0..rows.len() {
        let y = TOP - PITCH * (r + 1) as f64;
        // The spanning heading is one fill over Drug A and Drug B.
        let cells: Vec<(f64, f64)> = if r == 0 {
            vec![
                (edges[0], edges[1]),
                (edges[1], edges[3]),
                (edges[3], edges[4]),
            ]
        } else {
            edges.windows(2).map(|w| (w[0], w[1])).collect()
        };
        for (a, b) in cells {
            s += &format!("{a} {y} {} {PITCH} re f ", b - a);
        }
    }
    s += "0 g 0.5 w ";
    for r in [0, 2, rows.len()] {
        s += &line(TOP - PITCH * r as f64);
    }
    s += &partial(1, 1, 3);
    let (t, _) = tables(s + &text(&rows));
    assert_eq!(t[0].header_rows, 2, "{:?}", t[0].rows);
}
