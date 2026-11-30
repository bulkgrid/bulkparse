#![cfg(feature = "pdf")]
//! Tables drawn without rules, laid out only by whitespace, as in statistical
//! table shells and listings. Each case is a generated Courier page written as
//! ASCII art: runs separated by two or more spaces become separate text
//! objects at their character column, so the gaps are real geometry.
use bulkparse::{Block, BlockContent, Inline, Parser};
use lopdf::{dictionary, Document, Object, Stream};

const SIZE: f64 = 9.;
const ADVANCE: f64 = SIZE * 0.6;
const PITCH: f64 = 11.;

fn pdf(art: &str) -> Vec<u8> {
    drawn(art, "")
}

/// A page of ASCII art with `drawing` (PDF path operators) painted first.
fn drawn(art: &str, drawing: &str) -> Vec<u8> {
    let mut content = drawing.to_string();
    for (row, line) in art.lines().enumerate() {
        let y = 740. - row as f64 * PITCH;
        let chars: Vec<char> = line.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            if chars[i] == ' ' {
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len()
                && !(chars[i] == ' ' && chars.get(i + 1).is_none_or(|&c| c == ' '))
            {
                i += 1;
            }
            let run: String = chars[start..i].iter().collect();
            let x = 40. + start as f64 * ADVANCE;
            let escaped = run
                .replace('\\', "\\\\")
                .replace('(', "\\(")
                .replace(')', "\\)");
            content.push_str(&format!(
                "BT /F1 {SIZE} Tf {x:.2} {y:.2} Td ({escaped}) Tj ET\n"
            ));
        }
    }
    let mut doc = Document::with_version("1.5");
    let font =
        doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Courier"});
    let pages = doc.new_object_id();
    let stream = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
    let page = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Resources" => dictionary! {"Font"=>dictionary!{"F1"=>font}},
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

fn inline_text(inlines: &[Inline]) -> String {
    inlines
        .iter()
        .map(|i| match i {
            Inline::Text { text } => text.as_str(),
            _ => "",
        })
        .collect()
}

fn cell_text(blocks: &[Block]) -> String {
    blocks
        .iter()
        .filter_map(|b| match &b.content {
            BlockContent::Paragraph { inlines } => Some(inline_text(inlines)),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

struct Grid {
    header_rows: usize,
    /// Each row as (text, column span) per cell.
    rows: Vec<Vec<(String, u32)>>,
}
impl Grid {
    fn row(&self, r: usize) -> Vec<&str> {
        self.rows[r].iter().map(|(t, _)| t.as_str()).collect()
    }
    fn find(&self, first: &str) -> Vec<&str> {
        let r = self
            .rows
            .iter()
            .position(|row| row.iter().any(|(t, _)| t == first))
            .unwrap_or_else(|| panic!("no row with {first:?} in {:?}", self.rows));
        self.row(r)
    }
}

fn parse(art: &str) -> (Vec<Grid>, Vec<String>, Vec<String>) {
    parse_bytes(&pdf(art))
}

fn parse_bytes(bytes: &[u8]) -> (Vec<Grid>, Vec<String>, Vec<String>) {
    let result = Parser::default().parse_bytes(bytes, Some("x.pdf")).unwrap();
    let mut tables = Vec::new();
    let mut text = Vec::new();
    for block in &result.document.blocks {
        match &block.content {
            BlockContent::Table { rows, header_rows } => tables.push(Grid {
                header_rows: *header_rows,
                rows: rows
                    .iter()
                    .map(|row| {
                        row.iter()
                            .map(|c| (cell_text(&c.blocks), c.col_span))
                            .collect()
                    })
                    .collect(),
            }),
            BlockContent::Paragraph { inlines } | BlockContent::Heading { inlines, .. } => {
                text.push(inline_text(inlines))
            }
            _ => {}
        }
    }
    let codes = result.diagnostics.iter().map(|d| d.code.clone()).collect();
    (tables, text, codes)
}

// CDISC pilot SAP Template 2: placeholder values, a stacked three-line column
// header, outdented group labels and a sparse p-value column.
const DISPOSITION: &str = "
                               Summary of End of Study Data

                                              Xanomeline   Xanomeline
                                 Placebo       Low Dose     High Dose    Total
                                 (N=xxx)        (N=xxx)      (N=xxx)    (N=xxx)    p-value[1]

Completion Status
  Completed Week 24              xx (xx%)      xx (xx%)    xx (xx%)     xx (xx%)     0.xxx
  Early Termination              xx (xx%)      xx (xx%)    xx (xx%)     xx (xx%)
  Missing                        xx (xx%)      xx (xx%)    xx (xx%)     xx (xx%)

Reason for Early Termination
  Adverse event                  xx (xx%)      xx (xx%)    xx (xx%)     xx (xx%)     0.xxx
  Death                          xx (xx%)      xx (xx%)    xx (xx%)     xx (xx%)
  Lack of efficacy [2]           xx (xx%)      xx (xx%)    xx (xx%)     xx (xx%)     0.xxx
  Lost to follow-up              xx (xx%)      xx (xx%)    xx (xx%)     xx (xx%)



[1] Fisher's exact test.
[2] Based on either patient/caregiver perception or physician perception.
";

#[test]
fn placeholder_table_shell_keeps_rows_and_folds_stacked_headers() {
    let (tables, text, codes) = parse(DISPOSITION);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1);
    assert_eq!(
        t.row(0),
        [
            "",
            "Placebo (N=xxx)",
            "Xanomeline Low Dose (N=xxx)",
            "Xanomeline High Dose (N=xxx)",
            "Total (N=xxx)",
            "p-value[1]"
        ]
    );
    assert_eq!(
        t.find("Completed Week 24"),
        [
            "Completed Week 24",
            "xx (xx%)",
            "xx (xx%)",
            "xx (xx%)",
            "xx (xx%)",
            "0.xxx"
        ]
    );
    assert_eq!(
        t.find("Death"),
        ["Death", "xx (xx%)", "xx (xx%)", "xx (xx%)", "xx (xx%)", ""]
    );
    assert_eq!(
        t.find("Reason for Early Termination")[1..],
        ["", "", "", "", ""]
    );
    assert_eq!(t.rows.len(), 1 + 9);
    // Title and footnotes stay as text.
    assert!(text
        .iter()
        .any(|t| t.contains("Summary of End of Study Data")));
    assert!(text.iter().any(|t| t.contains("exact test")));
    assert!(!text.iter().any(|t| t.contains("xx (xx%)")), "{text:?}");
    assert!(codes.iter().any(|c| c == "pdf_table_header_inferred"));
}

// CDISC pilot SAP Template 9: a heading centred over the change columns
// becomes its own header row with a column span; a row label covers several
// rows.
const SUMMARY: &str = "
                                                            Bsln             Change from Bsln
                        N    Mean     SD    Min   Max   Mean (SD)     N    Mean     SD    Min   Max
Placebo    Bsln        xxx   x.xx   x.xxx   x.x   x.x
           Wk 8        xxx   x.xx   x.xxx   x.x   x.x   x.xx (x.xxx)  xxx   x.xx   x.xxx   x.x   x.x
           Wk 16       xxx   x.xx   x.xxx   x.x   x.x   x.xx (x.xxx)  xxx   x.xx   x.xxx   x.x   x.x
           Wk 24       xxx   x.xx   x.xxx   x.x   x.x   x.xx (x.xxx)  xxx   x.xx   x.xxx   x.x   x.x
";

#[test]
fn spanning_header_becomes_a_separate_header_row() {
    let (tables, text, _) = parse(SUMMARY);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 2);
    // Without rules a span is only as wide as the text over it, so check that
    // the spanner covers several columns of the change group, not its width.
    let spanner = &t.rows[0];
    assert!(spanner.contains(&("Bsln".to_string(), 1)), "{spanner:?}");
    let mut column = 0;
    let mut found = false;
    for (text, span) in spanner {
        if text == "Change from Bsln" {
            assert!(*span >= 2 && column >= 8, "{spanner:?}");
            found = true;
        }
        column += *span as usize;
    }
    assert!(found && column == 13, "{spanner:?}");
    let columns = t.row(1);
    assert_eq!(columns.len(), 13);
    assert_eq!(
        columns[2..8],
        ["N", "Mean", "SD", "Min", "Max", "Mean (SD)"]
    );
    assert_eq!(
        t.find("Wk 16"),
        [
            "",
            "Wk 16",
            "xxx",
            "x.xx",
            "x.xxx",
            "x.x",
            "x.x",
            "x.xx (x.xxx)",
            "xxx",
            "x.xx",
            "x.xxx",
            "x.x",
            "x.x"
        ]
    );
    assert_eq!(t.find("Placebo")[1..4], ["Bsln", "xxx", "x.xx"]);
}

// Protocol appendix (Hachinski scale): two small numeric columns, and a label
// that wraps onto a second line under itself.
const SCALE: &str = "
Hachinski Ischemic Scale
                    Feature                  Present     Absent
1. Abrupt onset                                 2          0
2. Stepwise deterioration                       1          0
3. Fluctuating course                           2          0
4. Evidence of associated                       1          0
atherosclerosis
5. Focal neurologic symptoms                    2          0

References
Hachinski VC, Iliff LD, Zilhka E, et al. 1975. Cerebral blood flow in dementia.
";

#[test]
fn small_numeric_table_merges_wrapped_labels() {
    let (tables, text, _) = parse(SCALE);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1);
    assert_eq!(t.row(0), ["Feature", "Present", "Absent"]);
    assert_eq!(
        t.find("4. Evidence of associated atherosclerosis"),
        ["4. Evidence of associated atherosclerosis", "1", "0"]
    );
    assert_eq!(t.rows.len(), 6);
    assert!(text.iter().any(|t| t.contains("Hachinski Ischemic Scale")));
    assert!(text.iter().any(|t| t.contains("Cerebral blood flow")));
}

// A heading line that holds values is data, not a header.
const NO_HEADER: &str = "
Visit window summary
Screening        14      28      0.5
Baseline          1       3      0.1
Week 4           21      35      0.4
Week 8           49      63      0.7
";

#[test]
fn table_without_an_aligned_header_has_no_header_rows() {
    let (tables, text, codes) = parse(NO_HEADER);
    assert_eq!(tables.len(), 1, "{text:?}");
    assert_eq!(tables[0].header_rows, 0);
    assert_eq!(tables[0].rows.len(), 4);
    assert!(!codes.iter().any(|c| c == "pdf_table_header_inferred"));
}

#[test]
fn header_lines_with_values_are_not_folded() {
    let art = "
                 2019      2020      2021
Enrolled          xx        xx        xx
Completed         xx        xx        xx
Withdrawn         xx        xx        xx
Lost              xx        xx        xx
";
    let (tables, text, _) = parse(art);
    assert_eq!(tables.len(), 1, "{text:?}");
    assert_eq!(tables[0].header_rows, 0);
}

fn assert_no_table(art: &str) {
    let (tables, text, _) = parse(art);
    assert!(
        tables.is_empty(),
        "unexpected table {:?} from {text:?}",
        tables[0].rows
    );
}

#[test]
fn two_column_prose_is_not_a_table() {
    assert_no_table(
        "
The study enrolled patients with mild     Safety was assessed at every visit by
to moderate disease at 42 sites in the    the investigator using laboratory tests
United States. Patients were assigned     and adverse event reports collected on
to one of three groups in a 1:1:1 ratio   the case report forms during 26 weeks.
by a central randomisation system with    Serious events were reported within 24
stratification by site and baseline       hours to the sponsor and reviewed by an
",
    );
}

#[test]
fn three_column_newsletter_is_not_a_table() {
    assert_no_table(
        "
Sites opened in     Enrolment reached   Data review is
March and April     312 of 400 by the   ongoing and the
across 12 states    end of week 30      lock is planned
with 4 more due     and 88 remain to    for the second
in the summer.      be screened.        quarter of 2027.
",
    );
}

#[test]
fn table_of_contents_is_not_a_table() {
    assert_no_table(
        "
1.1     Background                                       5
1.2     Rationale                                        6
2.1     Objectives                                       8
2.2     Endpoints                                        9
3.1     Design                                          11
3.2     Population                                      12
",
    );
}

#[test]
fn short_two_column_list_is_not_a_table() {
    assert_no_table(
        "
Sponsor            Example Pharmaceuticals
Protocol           ABC-123
Phase              2
Version            3.0
Date               12 March 2026
",
    );
}

#[test]
fn signature_block_is_not_a_table() {
    assert_no_table(
        "
Approved by

Name               Signature                Date
Jane Smith         ____________________     ____________
John Doe           ____________________     ____________
",
    );
}

// CDISC pilot SAP Template 20: arm headings centred over their two columns
// are narrower than the pair; each must span its own pair, not the column
// it happens to overlap.
#[test]
fn centred_group_headings_span_their_column_pair() {
    let art = "
                           Placebo           Xanomeline Low     Xanomeline High
                     Normal   Abnormal      Normal   Abnormal    Normal   Abnormal   p-val
Shift                n (%)     n (%)        n (%)     n (%)      n (%)     n (%)      [2]
  n                   xx        xx           xx        xx         xx        xx       x.xxx
  No change         xx (xx%)  xx (xx%)    xx (xx%)  xx (xx%)   xx (xx%)  xx (xx%)
  Change            xx (xx%)  xx (xx%)    xx (xx%)  xx (xx%)   xx (xx%)  xx (xx%)
";
    let (tables, text, _) = parse(art);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 2);
    let spans: Vec<_> = t.rows[0]
        .iter()
        .scan(0, |column, (text, span)| {
            let start = *column;
            *column += *span as usize;
            Some((text.as_str(), start, *span))
        })
        .filter(|(text, ..)| !text.is_empty())
        .collect();
    assert_eq!(
        spans,
        [
            ("Placebo", 1, 2),
            ("Xanomeline Low", 3, 2),
            ("Xanomeline High", 5, 2)
        ]
    );
    assert_eq!(t.row(1)[7], "p-val [2]");
    assert_eq!(
        t.find("No change"),
        [
            "No change",
            "xx (xx%)",
            "xx (xx%)",
            "xx (xx%)",
            "xx (xx%)",
            "xx (xx%)",
            "xx (xx%)",
            ""
        ]
    );
}

// Monospace SAS-style shell: rules drawn with dashes separate the headings
// from the body, and a dashed underline names its column group. The
// underline shares a baseline with the first line of a stacked heading.
const DASHED: &str = "
                               Treatment
            Time         ---------------------------------
Test        Point            A           B           C       Overall
----------------------------------------------------------------------
Sex         Male         x (xx.x%)   x (xx.x%)   x (xx.x%)   x (xx.x%)
            Female       x (xx.x%)   x (xx.x%)   x (xx.x%)   x (xx.x%)
Age (yrs)   n                x           x           x           x
            Mean           x.x         x.x         x.x         x.x
            SD             x.xx        x.xx        x.xx        x.xx
";

#[test]
fn dashed_rules_separate_headings_and_an_underline_spans_its_group() {
    let (tables, text, _) = parse(DASHED);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 2, "{:?}", t.rows);
    let spanner: Vec<_> = t.rows[0]
        .iter()
        .map(|(text, span)| (text.as_str(), *span))
        .collect();
    assert_eq!(spanner, [("", 1), ("", 1), ("Treatment", 3), ("", 1)]);
    assert_eq!(t.row(1), ["Test", "Time Point", "A", "B", "C", "Overall"]);
    assert_eq!(
        t.find("Male"),
        [
            "Sex",
            "Male",
            "x (xx.x%)",
            "x (xx.x%)",
            "x (xx.x%)",
            "x (xx.x%)"
        ]
    );
    // The rules are drawing: neither cells nor text keep them.
    assert!(!text.iter().any(|t| t.contains("---")), "{text:?}");
    assert!(t.rows.iter().flatten().all(|(c, _)| !c.contains("---")));
}

// A full-width rule above the headings is the table's top border: the
// centred title above it is not a heading spanning the value columns.
#[test]
fn a_title_above_the_top_border_stays_text() {
    let art = "
                    Summary of Vital Signs
----------------------------------------------------------------------
Test        Visit            A           B           C       Overall
----------------------------------------------------------------------
Sex         Male         x (xx.x%)   x (xx.x%)   x (xx.x%)   x (xx.x%)
            Female       x (xx.x%)   x (xx.x%)   x (xx.x%)   x (xx.x%)
Age (yrs)   n                x           x           x           x
            Mean           x.x         x.x         x.x         x.x
            SD             x.xx        x.xx        x.xx        x.xx
";
    let (tables, text, _) = parse(art);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1, "{:?}", t.rows);
    assert_eq!(t.row(0), ["Test", "Visit", "A", "B", "C", "Overall"]);
    assert!(text.iter().any(|t| t.contains("Summary of Vital Signs")));
}

// Public SAP shell: counts are written `n (xx)`, a count placeholder with its
// percentage; the `n (%)` in the group labels stays a label.
const COUNTS: &str = "
                                 Drug 0.5    Drug 2.5    Vehicle      Total
                                  (N=xx)      (N=xx)      (N=xx)      (N=xx)

Region, n (%)
   North America                  n (xx)      n (xx)      n (xx)      n (xx)
   Europe                         n (xx)      n (xx)      n (xx)      n (xx)
Sex, n (%)
   Male                           n (xx)      n (xx)      n (xx)      n (xx)
   Female                         n (xx)      n (xx)      n (xx)      n (xx)
";

#[test]
fn count_placeholders_with_a_percentage_are_values() {
    let (tables, text, _) = parse(COUNTS);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1, "{:?}", t.rows);
    assert_eq!(
        t.row(0),
        [
            "",
            "Drug 0.5 (N=xx)",
            "Drug 2.5 (N=xx)",
            "Vehicle (N=xx)",
            "Total (N=xx)"
        ]
    );
    assert_eq!(
        t.find("Europe"),
        ["Europe", "n (xx)", "n (xx)", "n (xx)", "n (xx)"]
    );
    assert_eq!(t.find("Sex, n (%)")[1..], ["", "", "", ""]);
    // A bare `n (%)` column heading is a heading, not a value.
    let (tables, text, _) = parse(
        "
Region                  n (%)          n (%)          n (%)
North                   n (xx)         n (xx)         n (xx)
South                   n (xx)         n (xx)         n (xx)
East                    n (xx)         n (xx)         n (xx)
West                    n (xx)         n (xx)         n (xx)
",
    );
    assert_eq!(tables.len(), 1, "{text:?}");
    assert_eq!(tables[0].header_rows, 1);
    assert_eq!(tables[0].row(0), ["Region", "n (%)", "n (%)", "n (%)"]);
}

// Printed "not applicable" marks are cell text, not drawing, even though they
// are written with rule characters.
#[test]
fn cell_aligned_dash_marks_are_kept_as_text() {
    let markers = "
Region                  Group A        Group B        Total
-----------------------------------------------------------------
                        ---            ---            ---
North                   xx (xx%)       xx (xx%)       xx (xx%)
South                   xx (xx%)       xx (xx%)       xx (xx%)
East                    xx (xx%)       xx (xx%)       xx (xx%)
West                    xx (xx%)       xx (xx%)       xx (xx%)


A cell printed as --- indicates that this result is not applicable.
";
    let heading = "
Region                  Group A        ---            Total
North                   xx (xx%)       xx (xx%)       xx (xx%)
South                   xx (xx%)       xx (xx%)       xx (xx%)
East                    xx (xx%)       xx (xx%)       xx (xx%)
West                    xx (xx%)       xx (xx%)       xx (xx%)
";
    for (art, expected) in [(markers, 4), (heading, 1)] {
        let (tables, text, _) = parse(art);
        let marks = tables
            .iter()
            .flat_map(|t| t.rows.iter().flatten().map(|(c, _)| c.as_str()))
            .chain(text.iter().map(String::as_str))
            .flat_map(str::split_whitespace)
            .filter(|w| *w == "---")
            .count();
        assert_eq!(marks, expected, "{text:?}");
    }
    let (tables, _, _) = parse(heading);
    assert_eq!(tables[0].row(0), ["Region", "Group A", "---", "Total"]);
}

// A column heading wrapped onto three left-aligned lines heads one column,
// even where it is wider than that column's values (a listing shell).
#[test]
fn a_wrapped_left_aligned_heading_keeps_its_column() {
    let art = "
                                          Did Subject Consume
                       Date/Time of       Food Prior to          Was the Planned Dose
Subject     Visit      Administration     Administration?        Administered On Site?
________________________________________________________________________________________
###-###     Day 1      DDMMMYYYY/HH:MM    XXX                    XXX
            Day 8      DDMMMYYYY/HH:MM    XXX                    XXX
###-###     Day 1      DDMMMYYYY/HH:MM    XXX                    XXX
            Day 8      DDMMMYYYY/HH:MM    XXX                    XXX
";
    let (tables, text, _) = parse(art);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1, "{:?}", t.rows);
    assert_eq!(
        t.row(0),
        [
            "Subject",
            "Visit",
            "Date/Time of Administration",
            "Did Subject Consume Food Prior to Administration?",
            "Was the Planned Dose Administered On Site?"
        ]
    );
}

// Two left-aligned headings separated by a single space read as one
// fragment over two columns; that is not a heading spanning both.
#[test]
fn headings_run_together_over_two_columns_are_not_a_span() {
    let art = "
            TEAE?/      Adverse Event/
            Onset Dose/ Preferred Term/                 Start     Stop
Subject     SAE?        System Organ Class              Day       Day
__________________________________________________________________________
###-###     XXX         XXXXXXXXXXXXXXXXXXXXXXXX        XX        XX
            XXX         XXXXXXXXXXXXXXXXXXXXXXXX        XX        XX
###-###     XXX         XXXXXXXXXXXXXXXXXXXXXXXX        XX        XX
            XXX         XXXXXXXXXXXXXXXXXXXXXXXX        XX        XX
";
    let (tables, text, _) = parse(art);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert!(
        t.rows[..t.header_rows]
            .iter()
            .flatten()
            .all(|(c, span)| *span == 1 || c.is_empty()),
        "{:?}",
        t.rows
    );
    assert!(t.rows[..t.header_rows]
        .iter()
        .flatten()
        .all(|(c, _)| !c.contains("Onset Dose/ Preferred Term/")));
    assert!(text
        .iter()
        .any(|t| t.contains("Onset Dose/ Preferred Term/")));
}

// The same run-together labels on the lowest heading line: the column edges
// come from the body and from the headings above.
#[test]
fn a_lowest_heading_line_run_together_stays_text() {
    let art = "
               TEAE?/      Adverse Event/
Subject        Onset Dose/ Preferred Term/            Start Day   Stop Day
_____________________________________________________________________________________
###-001        XXX         XXXXXXXXXXXXXXXXXX         XX          XX
###-002        XXX         XXXXXXXXXXXXXXXXXX         XX          XX
###-003        XXX         XXXXXXXXXXXXXXXXXX         XX          XX
###-004        XXX         XXXXXXXXXXXXXXXXXX         XX          XX
";
    let (tables, text, _) = parse(art);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert!(
        t.rows[..t.header_rows]
            .iter()
            .flatten()
            .all(|(c, _)| !c.contains("Onset Dose/ Preferred Term/")),
        "{:?}",
        t.rows
    );
    assert!(text
        .iter()
        .any(|t| t.contains("Onset Dose/ Preferred Term/")));
    // Two labels joined on the lowest line, with a column edge through them
    // shown only by the two heading lines above.
    let art = "
        TEAE?/          Adverse Event/
        Onset Dose/     Preferred Term/                 Start     Stop
Subject SAE?            System Organ Class              Day       Day
__________________________________________________________________________
###-### YES/            XXXXXXXXXXXXXXXXXXXXXXXX        XX        XX
###-### NO/             XXXXXXXXXXXXXXXXXXXXXXXX        XX        XX
###-### YES/            XXXXXXXXXXXXXXXXXXXXXXXX        XX        XX
###-### NO/             XXXXXXXXXXXXXXXXXXXXXXXX        XX        XX
";
    let (tables, text, _) = parse(art);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert!(
        t.rows[..t.header_rows]
            .iter()
            .flatten()
            .all(|(c, _)| c != "Subject SAE?"),
        "{:?}",
        t.rows
    );
    assert!(text.iter().any(|t| t.contains("Subject SAE?")), "{text:?}");
}

#[test]
fn bibliography_is_not_a_table() {
    assert_no_table(
        "
1.   Folstein MF, Folstein SE. Mini-mental state. J Psychiatr Res 1975;12:189-98.
2.   Rosen WG, Mohs RC, Davis KL. A new rating scale. Am J Psychiatry 1984;141:1356.
3.   Hachinski VC, Iliff LD. Cerebral blood flow in dementia. Arch Neurol 1975;32:632.
4.   Schneider LS, Olin JT. Clinical global impressions. Int Psychogeriatr 1996;8:277.
5.   Cummings JL. The Neuropsychiatric Inventory. Neurology 1997;48:S10-S16.
",
    );
}

#[test]
fn two_column_glossary_is_not_a_table() {
    assert_no_table(
        "
AE        adverse event                     LOCF      last observation carried forward
ANCOVA    analysis of covariance            MMSE      Mini-Mental State Examination
CI        confidence interval               NPI-X     Neuropsychiatric Inventory
CRF       case report form                  SAP       statistical analysis plan
ITT       intent to treat                   SD        standard deviation
",
    );
}

// CDISC pilot SAP Template 22: a heading's second line ("Time" under
// "Planned Relative") continues that column's heading, and a wrapped unit
// ("(mmHg)") on the same baseline as the next row's values continues the
// measure label above it rather than labelling that row.
const VITALS: &str = "
Measure        Position            Treatment   N     Planned Relative   n     Mean   SD
                                                     Time

Systolic BP    AFTER LYING DOWN    Placebo     xxx   Week 24            xxx   xx.x   xx.xx
(mmHg)                                               End of treatment   xxx   xx.x   xx.xx

                                   Xan. Low    xxx   Week 24            xxx   xx.x   xx.xx
                                                     End of treatment   xxx   xx.x   xx.xx
";

#[test]
fn a_stacked_heading_line_continues_its_column_heading() {
    let (tables, text, _) = parse(VITALS);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1, "{:?}", t.rows);
    assert_eq!(
        t.row(0),
        [
            "Measure",
            "Position",
            "Treatment",
            "N",
            "Planned Relative Time",
            "n",
            "Mean",
            "SD"
        ]
    );
}

#[test]
fn a_wrapped_label_beside_the_next_rows_values_stays_in_its_cell() {
    let (tables, text, _) = parse(VITALS);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(
        t.row(1),
        [
            "Systolic BP (mmHg)",
            "AFTER LYING DOWN",
            "Placebo",
            "xxx",
            "Week 24",
            "xxx",
            "xx.x",
            "xx.xx"
        ]
    );
    assert_eq!(
        t.row(2),
        ["", "", "", "", "End of treatment", "xxx", "xx.x", "xx.xx"]
    );
    assert_eq!(t.rows.len(), 5);
}

// A row whose outer label sits under the label above, with blank deeper
// labels and with values, is either a new group ("Safety") or a wrapped label
// ("Systolic Blood" / "Pressure"); the layout cannot tell which. Neither
// reading is published as a table: the region keeps its text output.
#[test]
fn an_ambiguous_outer_label_row_keeps_the_region_as_text() {
    for art in [
        "
Population        Summary           Placebo    Treatment
Intent to treat   All visits        81 (81%)   78 (78%)
Safety                              98 (98%)   97 (97%)
                  Prior treatment   37 (37%)   35 (35%)
Efficacy          All visits        77 (77%)   76 (76%)
",
        "
Measure          Visit      Placebo     Treatment
Systolic Blood   Baseline   120 (10%)   121 (11%)
Pressure                    124 (14%)   122 (12%)
Temperature      Day 1      101 (1%)    102 (2%)
Pulse            Day 1      81 (18%)    86 (16%)
",
        "
Measure         Visit      Placebo     Treatment
Urine Volume    Baseline   120 (10%)   121 (11%)
24-hour Total              124 (14%)   122 (12%)
Temperature     Day 1      101 (1%)    102 (2%)
Pulse           Day 1      81 (18%)    86 (16%)
",
        // Enough rows after the ambiguous one to form a table of their own:
        // the rejected candidate's rows stay text, so no retry starts there.
        "
Measure            Visit      Placebo     Treatment
Systolic Blood     Baseline   120 (10%)   121 (11%)
Pressure                      124 (14%)   122 (12%)
Temperature        Day 1      101 (1%)    102 (2%)
Pulse              Day 1      81 (18%)    86 (16%)
Respiratory Rate   Day 1      76 (16%)    81 (18%)
Heart Rate         Day 1      68 (8%)     72 (12%)
",
    ] {
        assert_no_table(art);
    }
}

// A continuation that reads as wrapped text (lower case or an opening
// bracket) is joined to the label above.
#[test]
fn a_lowercase_continuation_joins_the_label_above() {
    let (tables, text, _) = parse(
        "
Measure          Visit      Placebo     Treatment
Systolic blood   Baseline   120 (10%)   121 (11%)
pressure                    124 (14%)   122 (12%)
Temperature      Day 1      101 (1%)    102 (2%)
Pulse            Day 1      81 (18%)    86 (16%)
",
    );
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(
        t.find("Systolic blood pressure"),
        [
            "Systolic blood pressure",
            "Baseline",
            "120 (10%)",
            "121 (11%)"
        ]
    );
    assert_eq!(t.row(t.header_rows + 1), ["", "", "124 (14%)", "122 (12%)"]);
}

// A title over the label column and the first value column must not widen
// past column 0 (this panicked with an index of usize::MAX).
#[test]
fn a_heading_starting_at_the_first_column_never_widens_past_it() {
    let (tables, text, _) = parse(
        "
Participant disposition
             Screened     Enrolled
Adults       70 (70%)     61 (61%)
Children     40 (40%)     32 (32%)
Seniors      30 (30%)     21 (21%)
Repeat       24 (24%)     19 (19%)
",
    );
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.find("Adults"), ["Adults", "70 (70%)", "61 (61%)"]);
    assert!(
        text.iter().any(|t| t.contains("Participant disposition"))
            || t.rows
                .iter()
                .flatten()
                .any(|(c, _)| c.contains("Participant disposition"))
    );
}

// Public SAP shell, a page continuing a table: the parameter label column is
// blank on this page, so its headings sit over no column of the body.
const CONTINUED: &str = "
Parameter (unit)                              Active      Placebo     Total
Normal Range      Visit       Statistic       (N=xx)      (N=xx)      (N=xx)
                  Day 8       n                 xx          xx          xx
                              Mean             xx.x        xx.x        xx.x
                              SD               xx.x        xx.x        xx.x
                  Day 29      n                 xx          xx          xx
                              Mean             xx.x        xx.x        xx.x
";

const CONTINUED_HEADER: [&str; 6] = [
    "Parameter (unit) Normal Range",
    "Visit",
    "Statistic",
    "Active (N=xx)",
    "Placebo (N=xx)",
    "Total (N=xx)",
];

#[test]
fn headings_over_a_blank_label_column_head_an_empty_first_column() {
    let (tables, text, _) = parse(CONTINUED);
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1, "{:?}", t.rows);
    assert_eq!(t.row(0), CONTINUED_HEADER);
    assert_eq!(t.row(1), ["", "Day 8", "n", "xx", "xx", "xx"]);
    assert_eq!(t.row(2), ["", "", "Mean", "xx.x", "xx.x", "xx.x"]);
    assert_eq!(t.rows.len(), 1 + 5);
}

/// The last page of a table shell: two heading lines and four body lines in
/// `art`, with drawn rules above and under the headings and under the body,
/// and a vertical line from top to bottom left of the value columns.
fn ruled_shell(art: &str) -> Vec<u8> {
    let baseline = |row: f64| 740. - row * PITCH;
    let (bottom, top) = (baseline(6.) - 3.5, baseline(1.) + SIZE);
    let mut drawing = String::new();
    for y in [top, baseline(2.) - 3.5, bottom] {
        drawing.push_str(&format!("36 {y:.2} 420 0.5 re f\n"));
    }
    let x = 40. + 43. * ADVANCE;
    drawing.push_str(&format!(
        "{x:.2} {bottom:.2} 0.5 {:.2} re f\n",
        top - bottom
    ));
    drawn(art, &drawing)
}

#[test]
fn a_ruled_shell_page_keeps_one_row_per_line_of_placeholders() {
    let art = "
Parameter (unit)                              Active      Placebo     Total
Normal Range      Visit       Statistic       (N=xx)      (N=xx)      (N=xx)
                  Day 85      n                 xx          xx          xx
                              Mean             xx.x        xx.x        xx.x
                              SD               xx.x        xx.x        xx.x
                              Min, Max         xx-xx       xx-xx       xx-xx
";
    let (tables, text, _) = parse_bytes(&ruled_shell(art));
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1, "{:?}", t.rows);
    assert_eq!(t.row(0), CONTINUED_HEADER);
    assert_eq!(t.row(1), ["", "Day 85", "n", "xx", "xx", "xx"]);
    assert_eq!(t.row(4), ["", "", "Min, Max", "xx-xx", "xx-xx", "xx-xx"]);
    assert_eq!(t.rows.len(), 1 + 4);
}

#[test]
fn a_ruled_shell_page_of_count_placeholders_keeps_one_row_per_line() {
    // `n (xx)`, a count placeholder with its percentage, has a space inside.
    // The values sit right of their headings' starts, as in shells whose
    // values are right-aligned.
    let art = "
Parameter (unit)                              Active      Placebo
Normal Range      Visit       Statistic       (N=xx)      (N=xx)
                  Day 85      n (%)             n (xx)      n (xx)
                  Day 86      n (%)             n (xx)      n (xx)
                  Day 87      n (%)             n (xx)      n (xx)
                  Day 88      n (%)             n (xx)      n (xx)
";
    let (tables, text, _) = parse_bytes(&ruled_shell(art));
    assert_eq!(tables.len(), 1, "{text:?}");
    let t = &tables[0];
    assert_eq!(t.header_rows, 1, "{:?}", t.rows);
    assert_eq!(
        t.row(0),
        [
            "Parameter (unit) Normal Range",
            "Visit",
            "Statistic",
            "Active (N=xx)",
            "Placebo (N=xx)"
        ]
    );
    assert_eq!(t.row(1), ["", "Day 85", "n (%)", "n (xx)", "n (xx)"]);
    assert_eq!(t.row(4), ["", "Day 88", "n (%)", "n (xx)", "n (xx)"]);
    assert_eq!(t.rows.len(), 1 + 4);
}
