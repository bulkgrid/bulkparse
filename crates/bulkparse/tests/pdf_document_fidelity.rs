#![cfg(feature = "pdf")]
//! Text-fidelity regressions taken from public clinical study documents
//! (CDISC pilot SAP and protocol). Each case is a minimal generated PDF.
use bulkparse::{Block, BlockContent, Furniture, Inline, Parser};
use lopdf::{dictionary, Document, Object, Stream};

fn finish(mut doc: Document, resources: Object, contents: Vec<Vec<u8>>) -> Vec<u8> {
    let pages = doc.new_object_id();
    let mut kids = Vec::new();
    for bytes in contents {
        let content = doc.add_object(Stream::new(dictionary! {}, bytes));
        let page = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => resources.clone(),
            "Contents" => content,
        });
        kids.push(page.into());
    }
    doc.objects.insert(
        pages,
        Object::Dictionary(dictionary! {"Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids}),
    );
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>pages});
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

/// Courier (F1) and Courier-Bold (F2), standard 14 fonts with known widths.
fn courier(pages: Vec<String>) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let normal =
        doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Courier"});
    let bold =
        doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Courier-Bold"});
    finish(
        doc,
        dictionary! {"Font"=>dictionary!{"F1"=>normal,"F2"=>bold}}.into(),
        pages.into_iter().map(String::into_bytes).collect(),
    )
}

fn block_text(block: &Block) -> Option<String> {
    let inlines = match &block.content {
        BlockContent::Paragraph { inlines } | BlockContent::Heading { inlines, .. } => inlines,
        _ => return None,
    };
    Some(
        inlines
            .iter()
            .map(|i| match i {
                Inline::Text { text } => text.as_str(),
                _ => "",
            })
            .collect(),
    )
}

fn parse(bytes: &[u8]) -> bulkparse::ParseResult {
    Parser::default().parse_bytes(bytes, Some("x.pdf")).unwrap()
}

// Word/Ghostscript exports often write subset TrueType fonts without an
// /Encoding entry. Byte 0x92 is the WinAnsi right single quote; decoding it
// through StandardEncoding (where 0x92 is undefined) silently dropped it.
#[test]
fn truetype_fonts_without_encoding_keep_winansi_punctuation() {
    let mut doc = Document::with_version("1.5");
    let font = doc.add_object(dictionary! {
        "Type" => "Font",
        "Subtype" => "TrueType",
        "BaseFont" => "ABCDEF+TimesNewRoman",
    });
    let bytes = finish(
        doc,
        dictionary! {"Font"=>dictionary!{"F1"=>font}}.into(),
        vec![
            b"BT /F1 12 Tf 1 0 0 1 72 700 Tm (Mild to Moderate Alzheimer\\222s Disease) Tj
            1 0 0 1 72 680 Tm (Fisher\\222s exact test; Alzheimer's \\223AD\\224 \\226 2006) Tj ET"
                .to_vec(),
        ],
    );
    let md = parse(&bytes).to_markdown().text;
    assert!(md.contains("Alzheimer\u{2019}s Disease"), "{md}");
    assert!(md.contains("Fisher\u{2019}s exact test"), "{md}");
    // 0x27 is a straight quote in WinAnsi (pdftotext agrees), not U+2019.
    assert!(
        md.contains("Alzheimer's \u{201c}AD\u{201d} \u{2013} 2006"),
        "{md}"
    );
}

#[test]
fn line_end_hyphens_stay_attached_to_their_word() {
    let bytes = courier(vec![
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm (A supportive analysis of the change in the ADAS-) Tj
         0 -12 Td (Cog \\(11\\) at Week 24 uses a pre-) Tj
         0 -12 Td (specified model with time -) Tj
         0 -12 Td (and site as fixed effects, then) Tj
         0 -12 Td (12-) Tj
         0 -12 Td (week values are summarised.) Tj ET"
            .into(),
    ]);
    let result = parse(&bytes);
    let text: String = result
        .document
        .blocks
        .iter()
        .filter_map(block_text)
        .collect::<Vec<_>>()
        .join("\n\n");
    // A compound hyphen at the end of a line stays with its word, so joining
    // lines with spaces cannot produce "ADAS- Cog".
    assert!(text.contains("ADAS-Cog (11)"), "{text}");
    assert!(text.contains("12-week"), "{text}");
    // Lowercase on both sides may be typeset hyphenation ("compati-bility"):
    // the printed line break is kept rather than guessing.
    assert!(text.contains("uses a pre-\nspecified"), "{text}");
    // Never invent or remove hyphens: a spaced dash and plain line ends remain.
    assert!(text.contains("time -\nand site"), "{text}");
    assert!(text.contains("then\n12-week"), "{text}");
    assert!(
        !text.contains("ADAS- ") && !text.contains("ADAS-\n"),
        "{text}"
    );
}

#[test]
fn soft_hyphen_at_line_end_is_removed_and_word_joined() {
    let mut doc = Document::with_version("1.5");
    let cmap = doc.add_object(Stream::new(
        dictionary! {},
        b"1 begincodespacerange<0000><FFFF>endcodespacerange 1 beginbfrange<0020><007E><0020>endbfrange 1 beginbfchar<00AD><00AD>endbfchar"
            .to_vec(),
    ));
    let cid = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"CIDFontType2","DW"=>500});
    let font = doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type0","Encoding"=>"Identity-H","DescendantFonts"=>vec![cid.into()],"ToUnicode"=>cmap});
    let hex = |s: &str| {
        s.chars()
            .map(|c| format!("{:04X}", c as u32))
            .collect::<String>()
    };
    let content = format!(
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm <{}> Tj 0 -12 Td <{}> Tj ET",
        hex("treatment by time inter\u{ad}"),
        hex("action terms are included.")
    );
    let bytes = finish(
        doc,
        dictionary! {"Font"=>dictionary!{"F1"=>font}}.into(),
        vec![content.into_bytes()],
    );
    let md = parse(&bytes).to_markdown().text;
    assert!(md.contains("time interaction terms"), "{md:?}");
    assert!(!md.contains('\u{ad}'), "{md:?}");
}

// SAP top-level headings put the number and title on one row separated by a
// tab stop wider than the ordinary number/title gap.
#[test]
fn tabbed_heading_numbers_stay_with_their_title() {
    let mut body = String::new();
    for i in 0..8 {
        body.push_str(&format!(
            " 0 -14 Td (Body text line {i} of the statistical analysis plan.) Tj"
        ));
    }
    let bytes = courier(vec![format!(
        "BT /F1 12 Tf 1 0 0 1 90 720 Tm (The previous section ends here.) Tj ET
         BT /F2 14 Tf 1 0 0 1 90 680 Tm (4.) Tj 1 0 0 1 155 680 Tm (STUDY DESIGN) Tj ET
         BT /F1 12 Tf 1 0 0 1 90 650 Tm (This is a multi-site, double-blind study.) Tj{body} ET"
    )]);
    let result = parse(&bytes);
    let headings: Vec<_> = result
        .document
        .blocks
        .iter()
        .filter(|b| matches!(b.content, BlockContent::Heading { .. }))
        .filter_map(block_text)
        .collect();
    assert_eq!(
        headings,
        ["4. STUDY DESIGN"],
        "{:#?}",
        result.document.blocks
    );
    assert!(
        !result
            .document
            .blocks
            .iter()
            .any(|b| block_text(b).is_some_and(|t| t.trim() == "4.")),
        "{:#?}",
        result.document.blocks
    );
}

fn report_page(number: usize, body: &str) -> String {
    format!(
        "BT /F1 9 Tf 1 0 0 1 72 760 Tm (CDISC SDTM/ADaM Pilot Project) Tj 1 0 0 1 460 760 Tm (CDISCPILOT01) Tj ET
         BT /F1 11 Tf 1 0 0 1 72 700 Tm ({body}) Tj 0 -14 Td (The analysis continues with more detail.) Tj
         0 -14 Td (Each visit is summarised by treatment and the sentence runs on to the) Tj ET
         BT /F1 9 Tf 1 0 0 1 72 40 Tm (FINAL SAP - {number} - CDISCPILOT01) Tj ET"
    )
}

#[test]
fn repeated_page_headers_and_footers_are_marked_as_furniture() {
    let pages = (1..=4)
        .map(|n| {
            report_page(
                n,
                &format!("Section {n} describes a separate analysis topic."),
            )
        })
        .collect();
    let result = parse(&courier(pages));
    let marked: Vec<_> = result
        .document
        .blocks
        .iter()
        .filter_map(|b| {
            b.furniture
                .map(|f| (b.source.page.unwrap(), f, block_text(b).unwrap()))
        })
        .collect();
    let headers = marked
        .iter()
        .filter(|(_, f, t)| {
            *f == Furniture::PageHeader && t.contains("CDISC SDTM/ADaM Pilot Project")
        })
        .count();
    let footers: Vec<_> = marked
        .iter()
        .filter(|(_, f, _)| *f == Furniture::PageFooter)
        .map(|(p, _, t)| (*p, t.clone()))
        .collect();
    assert_eq!(headers, 4, "{marked:#?}");
    assert_eq!(
        footers,
        (1..=4)
            .map(|n| (n as u32, format!("FINAL SAP - {n} - CDISCPILOT01")))
            .collect::<Vec<_>>()
    );
    // Body text is never marked, and every body paragraph is still present.
    for block in &result.document.blocks {
        let text = block_text(block).unwrap_or_default();
        if text.contains("Section") || text.contains("analysis continues") {
            assert_eq!(block.furniture, None, "{block:#?}");
        }
    }
    let json = serde_json::to_value(&result).unwrap();
    let first_footer = json["document"]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["furniture"] == "page_footer")
        .expect("serialized furniture marker");
    assert_eq!(first_footer["type"], "paragraph");
    // Ordinary blocks do not gain a field.
    assert!(json["document"]["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["furniture"].is_null())
        .all(|b| b.get("furniture").is_none()));
    // A footer can never be joined with the next page's body text in Markdown.
    let md = result.to_markdown().text;
    assert!(!md.contains("CDISCPILOT01 Section"), "{md}");
    assert!(!md.contains("CDISCPILOT01\nSection"), "{md}");
}

#[test]
fn edge_text_that_does_not_repeat_is_not_furniture() {
    let page = |n: usize, note: &str| {
        format!(
            "BT /F1 9 Tf 1 0 0 1 72 760 Tm (Running title) Tj ET
             BT /F1 11 Tf 1 0 0 1 72 700 Tm (Opening paragraph of page {n}.) Tj ET
             BT /F1 9 Tf 1 0 0 1 72 40 Tm ({note}) Tj ET"
        )
    };
    let notes = [
        "A one-off note at the bottom of the page.",
        "A different closing remark.",
        "Another unrelated sentence.",
        "Final words of the report.",
    ];
    let marked = |count: usize| {
        let pages = (1..=count).map(|n| page(n, notes[n - 1])).collect();
        parse(&courier(pages))
            .document
            .blocks
            .into_iter()
            .filter_map(|b| Some((b.furniture?, block_text(&b)?)))
            .collect::<Vec<_>>()
    };
    // The repeated top line is a running header; distinct bottom lines are
    // body text even though they sit in the footer band.
    assert_eq!(
        marked(4),
        vec![(Furniture::PageHeader, "Running title".to_string()); 4]
    );
    // Two repetitions are not enough evidence of a running header.
    assert_eq!(marked(2), vec![]);
}

#[test]
fn a_footer_below_body_text_in_the_margin_is_still_furniture() {
    // The last body lines reach into the footer band, directly above a
    // smaller footer. The footer is marked; the body text stays unmarked and
    // whole.
    let page = |n: usize| {
        format!(
            "BT /F1 11 Tf 1 0 0 1 72 90 Tm (Missing baseline values will not be) Tj
             0 -13 Td (imputed for page {n} of the analysis windows.) Tj
             0 -13 Td (ECG analyses will not be performed.) Tj ET
             BT /F1 8 Tf 1 0 0 1 72 52 Tm (FINAL SAP) Tj 1 0 0 1 290 52 Tm (- {n} -) Tj ET"
        )
    };
    let result = parse(&courier((1..=3).map(page).collect()));
    let blocks: Vec<_> = result
        .document
        .blocks
        .iter()
        .map(|b| (b.furniture, block_text(b).unwrap()))
        .collect();
    for n in 1..=3 {
        assert!(
            blocks.contains(&(Some(Furniture::PageFooter), format!("FINAL SAP\n- {n} -"))),
            "{blocks:#?}"
        );
    }
    assert!(
        blocks
            .iter()
            .filter(|(_, t)| t.contains("ECG analyses"))
            .all(|(f, t)| f.is_none()
                && t.ends_with("will not be performed.")
                && t.contains("Missing baseline")),
        "{blocks:#?}"
    );
}

#[test]
fn json_schema_describes_furniture() {
    let schema = bulkparse::json_schema().to_string();
    assert!(schema.contains("\"furniture\""), "{schema}");
    assert!(schema.contains("page_header") && schema.contains("page_footer"));
    // Round trip keeps the marker.
    let pages = (1..=3).map(|n| report_page(n, "Body.")).collect();
    let result = parse(&courier(pages));
    let json = serde_json::to_string(&result.document).unwrap();
    let back: bulkparse::Document = serde_json::from_str(&json).unwrap();
    assert_eq!(back, result.document);
    assert!(back.blocks.iter().any(|b| b.furniture.is_some()));
}

// /Type is required in font dictionaries but often omitted by writers.
// Rejecting such fonts dropped every text run on every page of a protocol.
#[test]
fn fonts_without_a_type_entry_are_still_decoded() {
    let mut doc = Document::with_version("1.5");
    let truetype = doc.add_object(dictionary! {
        "Subtype" => "TrueType",
        "BaseFont" => "ABCDEF+ArialMT",
        "Encoding" => "WinAnsiEncoding",
    });
    let type1 = doc.add_object(dictionary! {"Subtype" => "Type1", "BaseFont" => "Courier"});
    let bytes = finish(
        doc,
        dictionary! {"Font"=>dictionary!{"F1"=>truetype, "F2"=>type1}}.into(),
        vec![
            b"BT /F1 12 Tf 1 0 0 1 72 700 Tm (Version: 1.2, Date: 19OCT2021) Tj ET
            BT /F2 12 Tf 1 0 0 1 72 680 Tm (University of Pittsburgh) Tj ET"
                .to_vec(),
        ],
    );
    let result = parse(&bytes);
    let md = result.to_markdown().text;
    assert!(md.contains("Version: 1.2, Date: 19OCT2021"), "{md}");
    assert!(md.contains("University of Pittsburgh"), "{md}");
    assert!(
        !result
            .diagnostics
            .iter()
            .any(|d| d.code == "pdf_font_error"),
        "{:?}",
        result.diagnostics
    );
}

// A hyphen joins only the line directly below it, in the same type size and
// overlapping it horizontally. Superscripts placed between the lines and text
// from a neighbouring column must not be glued onto the hyphenated word.
#[test]
fn hyphen_joins_require_the_continuation_line_below() {
    let bytes = courier(vec![
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm (newly diagnosed AML or high-) Tj ET
         BT /F1 6 Tf 1 0 0 1 150 694 Tm (2) Tj ET
         BT /F1 10 Tf 1 0 0 1 72 688 Tm (risk myelodysplastic syndrome.) Tj ET
         BT /F1 10 Tf 1 0 0 1 72 600 Tm (12-) Tj ET
         BT /F1 10 Tf 1 0 0 1 300 588 Tm (Week) Tj ET"
            .into(),
    ]);
    let result = parse(&bytes);
    let text: String = result
        .document
        .blocks
        .iter()
        .filter_map(block_text)
        .collect::<Vec<_>>()
        .join("\n\n");
    assert!(!text.contains("high-2"), "{text}");
    assert!(!text.contains("12-Week"), "{text}");
    // An ordinary continuation directly below still joins.
    let joined = parse(&courier(vec![
        "BT /F1 10 Tf 1 0 0 1 72 700 Tm (severity was Mild-) Tj 0 -12 Td (Moderate in most cases.) Tj ET"
            .into(),
    ]));
    let joined: String = joined
        .document
        .blocks
        .iter()
        .filter_map(block_text)
        .collect();
    assert!(joined.contains("Mild-Moderate in most"), "{joined}");
}
