#![cfg(feature = "pdf")]
//! Superscripts and subscripts: footnote markers, ordinals and chemical
//! subscripts stay with the glyph they belong to, in reading order, instead of
//! becoming a separate line printed before the text (`15⁷ ± 2` was read as
//! "7 / 15 / ± 2" in a protocol's schedule of activities).
use bulkparse::{BlockContent, Inline, Parser};
use lopdf::{dictionary, Document, Object, Stream};

/// One Courier page from text runs placed as (size, x, y, text).
fn page(runs: &[(f64, f64, f64, &str)]) -> Vec<u8> {
    let mut content = String::new();
    for (size, x, y, text) in runs {
        content.push_str(&format!("BT /F1 {size} Tf {x} {y} Td ({text}) Tj ET\n"));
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

fn text(runs: &[(f64, f64, f64, &str)]) -> String {
    let result = Parser::default()
        .parse_bytes(&page(runs), Some("x.pdf"))
        .unwrap();
    result
        .document
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
            BlockContent::Paragraph { inlines } | BlockContent::Heading { inlines, .. } => Some(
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
        .join("\n\n")
}

// Courier advances 0.6 em, so a 10 pt word of n characters ends at x + 6n.

#[test]
fn a_footnote_marker_follows_its_word() {
    let t = text(&[
        (10., 72., 700., "The dose was given daily"),
        (6., 216.5, 704., "1"),
        (10., 226., 700., "and stopped."),
    ]);
    assert!(t.contains("daily¹ and stopped."), "{t}");
}

#[test]
fn a_footnote_definition_keeps_its_marker_in_front() {
    let t = text(&[
        (6., 72., 604., "1"),
        (10., 76., 600., "Refer to Section 8.1."),
    ]);
    assert_eq!(t, "¹Refer to Section 8.1.");
}

#[test]
fn a_marker_on_a_day_window_is_not_read_as_a_day() {
    let t = text(&[
        (10., 72., 500., "15"),
        (6., 84.5, 504., "7"),
        (10., 72., 488., "+/- 2"),
    ]);
    assert!(t.starts_with("15⁷"), "{t}");
    assert!(!t.starts_with('7'), "{t}");
}

#[test]
fn a_subscript_stays_in_its_word() {
    let t = text(&[
        (10., 72., 400., "SpO"),
        (6., 90.3, 398., "2"),
        (10., 99., 400., "on room air"),
    ]);
    assert!(t.contains("SpO₂ on room air"), "{t}");
}

#[test]
fn a_raised_ordinal_suffix_stays_plain() {
    let t = text(&[
        (10., 72., 300., "1"),
        (6., 78.3, 304., "st"),
        (10., 90., 300., "visit"),
    ]);
    assert!(t.contains("1st visit"), "{t}");
}

#[test]
fn a_letter_marker_becomes_a_modifier_letter() {
    let t = text(&[(10., 72., 250., "Follow-Up Period"), (6., 168.3, 254., "b")]);
    assert_eq!(t, "Follow-Up Periodᵇ");
}

#[test]
fn small_text_on_its_own_line_is_not_a_superscript() {
    // A page number set one line above the end of a body line.
    let t = text(&[
        (10., 72., 200., "Body text ends here."),
        (7., 192.5, 210., "17"),
    ]);
    assert!(!t.contains('¹') && !t.contains("here.17"), "{t}");
    assert!(t.contains("17"), "{t}");
}

#[test]
fn a_long_small_run_is_not_a_superscript() {
    // A small caption set just above and after a line is text, not a marker.
    let t = text(&[
        (10., 72., 150., "Table 3 shows totals"),
        (6., 192.5, 154., "Source: internal data"),
    ]);
    assert!(t.contains("Source: internal data"), "{t}");
    assert!(!t.contains("ˢ") && !t.contains("totalsSource"), "{t}");
}

#[test]
fn a_raised_glyph_far_from_any_word_is_not_a_superscript() {
    let t = text(&[(10., 72., 100., "Total"), (6., 160., 104., "3")]);
    assert!(!t.contains('³'), "{t}");
}

#[test]
fn a_marker_without_full_unicode_forms_stays_plain_in_place() {
    // No superscript capital letters exist: the marker stays plain text,
    // but follows its word instead of preceding it.
    let t = text(&[
        (10., 72., 600., "Enrolled"),
        (6., 120.3, 604., "AB"),
        (10., 132., 600., "patients"),
    ]);
    assert!(t.contains("EnrolledAB patients"), "{t}");
    // A lowercase subscript word converts whole.
    let t = text(&[(10., 72., 500., "P"), (6., 78.3, 498., "out")]);
    assert_eq!(t, "Pₒᵤₜ");
}

#[test]
fn a_raised_numerator_beside_an_operator_is_not_a_script() {
    // "14 − 5.6/k": the fraction's numerator sits small and raised just after
    // the minus; it is not an exponent of the operator.
    let t = text(&[
        (10., 72., 700., "ln(Re) + 14 -"),
        (6., 153.5, 704., "5.6"),
        (6., 155., 694., "k"),
    ]);
    assert!(!t.contains('⁵') && !t.contains('⁶'), "{t}");
    // Nor is a raised term after "=".
    let t = text(&[(10., 72., 600., "R ="), (6., 90.5, 604., "b-e")]);
    assert!(!t.contains('ᵇ') && !t.contains('ᵉ'), "{t}");
    // Nor a raised numerator just before a multiplication sign: a symbol
    // takes a marker after it, never one in front of it.
    let t = text(&[(6., 72., 504., "b-e"), (10., 83.5, 500., "* 100%")]);
    assert!(!t.contains('ᵇ') && !t.contains('ᵉ'), "{t}");
}

#[test]
fn punctuation_carries_a_footnote_but_never_a_subscript() {
    let t = text(&[(10., 72., 700., "as planned."), (6., 138.3, 704., "3")]);
    assert!(t.contains("planned.³"), "{t}");
    let t = text(&[(10., 72., 600., "p,"), (6., 84.3, 598., "3")]);
    assert!(!t.contains('₃'), "{t}");
}

#[test]
fn a_subscript_and_superscript_on_one_glyph_both_attach() {
    // r with subscript t and superscript p set one above the other.
    let t = text(&[
        (10., 72., 500., "r"),
        (6., 78.3, 498., "t"),
        (6., 78.3, 504., "p"),
        (10., 90., 500., "rate"),
    ]);
    assert!(t.contains('ₜ') && t.contains('ᵖ'), "{t}");
    assert!(
        !t.lines().any(|l| l.trim() == "p" || l.trim() == "t"),
        "{t}"
    );
}

#[test]
fn a_second_marker_chains_onto_the_first() {
    // A raised asterisk, then a footnote letter set slightly higher.
    let t = text(&[
        (10., 72., 400., "Total"),
        (6., 102.3, 404., "*"),
        (6., 106., 405.5, "a"),
    ]);
    assert!(t.contains("Total*ᵃ"), "{t}");
}

#[test]
fn separate_numeric_labels_are_not_joined_as_a_numbered_title() {
    // Two chart labels on nearly one baseline, a little apart, with a
    // footnote marker elsewhere on the line.
    let t = text(&[
        (8., 72., 300., "OCR-F1"),
        (5., 100.9, 303., "5"),
        (8., 200., 300., "1"),
        (8., 217., 299.5, "92."),
    ]);
    assert!(t.contains("OCR-F1⁵"), "{t}");
    assert!(!t.contains("1 92."), "{t}");
}

#[test]
fn a_chained_run_must_still_be_smaller_than_its_base() {
    // "Pr(θₐ)." with a small index on θ: the full-size ")." beside the index
    // is ordinary text, not a script of the index's base.
    let t = text(&[
        (10., 72., 700., "Pr\\(T"),
        (8., 96.5, 700., "a"),
        (5., 101.5, 698.5, "i"),
        (10., 104.6, 702., "\\)."),
    ]);
    assert!(!t.contains('⁾') && !t.contains('₎'), "{t}");
    assert!(t.contains(")."), "{t}");
}

#[test]
fn a_footnote_after_a_word_ending_in_a_symbol_stays_after_it() {
    let t = text(&[
        (10., 72., 700., "Urine pregnancy test*"),
        (6., 198.3, 704., "$"),
    ]);
    assert!(t.contains("test*$"), "{t}");
    let t = text(&[(10., 72., 600., "equilibrium?"), (6., 144.3, 604., "12")]);
    assert!(t.contains("equilibrium?¹²"), "{t}");
    let t = text(&[(10., 72., 500., "PD-L1-"), (6., 108.3, 504., "a")]);
    assert!(t.contains("PD-L1-ᵃ"), "{t}");
    // A standalone mark (an "X" in a schedule cell is a letter; a "*" alone
    // is a symbol) still carries its marker.
    let t = text(&[(10., 72., 400., "*"), (6., 78.3, 404., "4")]);
    assert!(t.contains("*⁴"), "{t}");
}

/// A ruled two-column table with one footnoted procedure and one marked cell.
fn ruled_table() -> Vec<u8> {
    let mut content = String::from("0.5 w\n");
    for y in [720, 700, 680, 660] {
        content.push_str(&format!("72 {y} m 330 {y} l S\n"));
    }
    for x in [72, 250, 330] {
        content.push_str(&format!("{x} 660 m {x} 720 l S\n"));
    }
    for (size, x, y, text) in [
        (10., 76., 706., "Procedure"),
        (10., 254., 706., "Visit 1"),
        (10., 76., 686., "Urine pregnancy test*"),
        (6., 202.3, 690., "$"),
        (10., 254., 686., "X"),
        (10., 76., 666., "Window"),
        (10., 254., 666., "15"),
        (6., 266.5, 670., "7"),
    ] {
        content.push_str(&format!("BT /F1 {size} Tf {x} {y} Td ({text}) Tj ET\n"));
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

#[test]
fn markers_stay_in_their_table_cells_after_their_text() {
    let result = Parser::default()
        .parse_bytes(&ruled_table(), Some("x.pdf"))
        .unwrap();
    let rows: Vec<Vec<String>> = result
        .document
        .blocks
        .iter()
        .find_map(|b| match &b.content {
            BlockContent::Table { rows, .. } => Some(
                rows.iter()
                    .map(|r| {
                        r.iter()
                            .map(|c| {
                                c.blocks
                                    .iter()
                                    .filter_map(|b| match &b.content {
                                        BlockContent::Paragraph { inlines } => Some(
                                            inlines
                                                .iter()
                                                .map(|i| match i {
                                                    Inline::Text { text } => text.as_str(),
                                                    _ => " ",
                                                })
                                                .collect::<String>(),
                                        ),
                                        _ => None,
                                    })
                                    .collect::<String>()
                            })
                            .collect()
                    })
                    .collect(),
            ),
            _ => None,
        })
        .expect("a ruled table");
    assert!(
        rows.contains(&vec!["Urine pregnancy test*$".to_string(), "X".to_string()]),
        "{rows:?}"
    );
    assert!(
        rows.contains(&vec!["Window".to_string(), "15⁷".to_string()]),
        "{rows:?}"
    );
}
