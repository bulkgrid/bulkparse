#![cfg(feature = "pdf")]
//! Pages with a /Rotate entry: landscape pages stored as rotated portrait
//! pages, as Word and Distiller write them. Text is drawn turned in user space
//! and upright on screen; it must be read upright.
use bulkparse::{Block, BlockContent, Furniture, Inline, Parser};
use lopdf::{dictionary, Document, Object, Stream};

const WIDTH: f64 = 612.;
const HEIGHT: f64 = 792.;

/// Maps a point on the displayed page to user space for a page rotated
/// clockwise by `rotate` degrees, with MediaBox 0 0 WIDTH HEIGHT.
fn user(rotate: i64, x: f64, y: f64) -> (f64, f64) {
    match rotate.rem_euclid(360) {
        90 => (WIDTH - y, x),
        180 => (WIDTH - x, HEIGHT - y),
        270 => (y, HEIGHT - x),
        _ => (x, y),
    }
}

/// Text matrix that draws text upright on the displayed page.
fn upright(rotate: i64) -> &'static str {
    match rotate.rem_euclid(360) {
        90 => "0 1 -1 0",
        180 => "-1 0 0 -1",
        270 => "0 -1 1 0",
        _ => "1 0 0 1",
    }
}

/// Content for display-space text items and line segments.
fn content(rotate: i64, texts: &[(f64, f64, &str)], lines: &[(f64, f64, f64, f64)]) -> Vec<u8> {
    let mut s = String::from("0.5 w ");
    for &(x0, y0, x1, y1) in lines {
        let (a, b) = user(rotate, x0, y0);
        let (c, d) = user(rotate, x1, y1);
        s.push_str(&format!("{a} {b} m {c} {d} l S "));
    }
    s.push_str("BT /F1 10 Tf ");
    for &(x, y, t) in texts {
        let (a, b) = user(rotate, x, y);
        s.push_str(&format!("{} {a} {b} Tm ({t}) Tj ", upright(rotate)));
    }
    s.push_str("ET");
    s.into_bytes()
}

/// A document whose pages carry `page_rotate` (None: no entry), with
/// `tree_rotate` on the page tree node to test inheritance.
fn document(pages: Vec<Vec<u8>>, page_rotate: Option<i64>, tree_rotate: Option<i64>) -> Vec<u8> {
    document_at(pages, page_rotate, tree_rotate, (0., 0.))
}

/// As `document`, with the MediaBox and all content moved to `origin`.
fn document_at(
    pages: Vec<Vec<u8>>,
    page_rotate: Option<i64>,
    tree_rotate: Option<i64>,
    (ox, oy): (f64, f64),
) -> Vec<u8> {
    let mut doc = Document::with_version("1.5");
    let font =
        doc.add_object(dictionary! {"Type"=>"Font","Subtype"=>"Type1","BaseFont"=>"Courier"});
    let resources: Object = dictionary! {"Font"=>dictionary!{"F1"=>font}}.into();
    let tree = doc.new_object_id();
    let mut kids = Vec::new();
    for bytes in pages {
        let mut shifted = format!("q 1 0 0 1 {ox} {oy} cm ").into_bytes();
        shifted.extend(bytes);
        shifted.extend(b" Q");
        let stream = doc.add_object(Stream::new(dictionary! {}, shifted));
        let mut page = dictionary! {
            "Type" => "Page",
            "Parent" => tree,
            "MediaBox" => vec![ox.into(), oy.into(), (ox + WIDTH).into(), (oy + HEIGHT).into()],
            "Resources" => resources.clone(),
            "Contents" => stream,
        };
        if let Some(r) = page_rotate {
            page.set("Rotate", r);
        }
        kids.push(doc.add_object(page).into());
    }
    let mut node = dictionary! {"Type"=>"Pages","Count"=>kids.len() as i64,"Kids"=>kids};
    if let Some(r) = tree_rotate {
        node.set("Rotate", r);
    }
    doc.objects.insert(tree, Object::Dictionary(node));
    let catalog = doc.add_object(dictionary! {"Type"=>"Catalog","Pages"=>tree});
    doc.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    bytes
}

fn parse(bytes: &[u8]) -> bulkparse::ParseResult {
    Parser::default().parse_bytes(bytes, Some("x.pdf")).unwrap()
}

fn text(block: &Block) -> String {
    match &block.content {
        BlockContent::Paragraph { inlines } | BlockContent::Heading { inlines, .. } => inlines
            .iter()
            .map(|i| match i {
                Inline::Text { text } => text.as_str(),
                _ => "",
            })
            .collect(),
        _ => String::new(),
    }
}

fn tables(result: &bulkparse::ParseResult) -> Vec<Vec<Vec<String>>> {
    result
        .document
        .blocks
        .iter()
        .filter_map(|b| match &b.content {
            BlockContent::Table { rows, .. } => Some(
                rows.iter()
                    .map(|r| {
                        r.iter()
                            .map(|c| c.blocks.iter().map(text).collect::<Vec<_>>().join(" "))
                            .collect()
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

/// A title over a ruled 3 x 4 table, inside 600 x 600 so that it fits the
/// displayed page in every orientation.
fn landscape_table(rotate: i64) -> Vec<u8> {
    let (xs, ys) = ([60., 220., 340., 460., 580.], [500., 470., 440., 410.]);
    let mut lines = Vec::new();
    for &y in &ys {
        lines.push((xs[0], y, xs[4], y));
    }
    for &x in &xs {
        lines.push((x, ys[0], x, ys[3]));
    }
    let texts = [
        (60., 540., "Summary of Demographics"),
        (65., 480., "Characteristic"),
        (225., 480., "Drug A"),
        (345., 480., "Drug B"),
        (465., 480., "Total"),
        (65., 450., "Age"),
        (225., 450., "41.2"),
        (345., 450., "39.8"),
        (465., 450., "40.5"),
        (65., 420., "Weight"),
        (225., 420., "71.0"),
        (345., 420., "69.4"),
        (465., 420., "70.2"),
    ];
    content(rotate, &texts, &lines)
}

fn expected() -> Vec<Vec<Vec<String>>> {
    let rows: [[&str; 4]; 3] = [
        ["Characteristic", "Drug A", "Drug B", "Total"],
        ["Age", "41.2", "39.8", "40.5"],
        ["Weight", "71.0", "69.4", "70.2"],
    ];
    vec![rows
        .iter()
        .map(|r| r.iter().map(|s| s.to_string()).collect())
        .collect()]
}

#[test]
fn a_ruled_table_on_a_rotated_page_is_read_upright() {
    for rotate in [90, 180, 270, -90] {
        let result = parse(&document(vec![landscape_table(rotate)], Some(rotate), None));
        assert_eq!(tables(&result), expected(), "/Rotate {rotate}");
        let first = result.document.blocks.first().map(text).unwrap_or_default();
        assert_eq!(first, "Summary of Demographics", "/Rotate {rotate}");
        assert!(
            !result
                .diagnostics
                .iter()
                .any(|d| d.code == "pdf_rotated_text"),
            "/Rotate {rotate}: {:?}",
            result.diagnostics
        );
    }
}

#[test]
fn a_rotated_page_box_away_from_the_origin_is_read_upright() {
    for rotate in [90, 180, 270] {
        let page = landscape_table(rotate);
        let result = parse(&document_at(vec![page], Some(rotate), None, (100., -50.)));
        assert_eq!(tables(&result), expected(), "/Rotate {rotate}");
    }
}

#[test]
fn rotation_is_inherited_from_the_page_tree() {
    let result = parse(&document(vec![landscape_table(90)], None, Some(90)));
    assert_eq!(tables(&result), expected());
}

#[test]
fn a_page_entry_overrides_the_inherited_rotation() {
    let result = parse(&document(vec![landscape_table(0)], Some(0), Some(90)));
    assert_eq!(tables(&result), expected());
}

#[test]
fn an_invalid_rotation_is_ignored() {
    // Not a multiple of 90: viewers ignore it, and so does the parser.
    let result = parse(&document(vec![landscape_table(0)], Some(45), None));
    assert_eq!(tables(&result), expected());
}

#[test]
fn text_turned_on_an_unrotated_page_is_still_reported() {
    // Content drawn for a 90 degree page, but the page has no /Rotate: the
    // text is genuinely sideways on screen.
    let result = parse(&document(vec![landscape_table(90)], None, None));
    assert!(result
        .diagnostics
        .iter()
        .any(|d| d.code == "pdf_rotated_text"));
}

#[test]
fn running_headers_on_rotated_landscape_pages_are_furniture() {
    // The header sits at the top of the displayed page, which is the left
    // edge of the stored portrait page.
    let pages = (1..=4)
        .map(|n| {
            let footer = format!("Page {n} of 4");
            let body = format!("Body text for landscape page number {n}.");
            content(
                90,
                &[
                    (60., 580., "Protocol XYZ-001 Table Shells"),
                    (60., 400., &body),
                    (360., 30., &footer),
                ],
                &[],
            )
        })
        .collect();
    let result = parse(&document(pages, Some(90), None));
    let furniture: Vec<_> = result
        .document
        .blocks
        .iter()
        .filter(|b| b.furniture.is_some())
        .map(|b| (text(b), b.furniture))
        .collect();
    assert_eq!(
        furniture
            .iter()
            .filter(|(_, f)| *f == Some(Furniture::PageHeader))
            .count(),
        4,
        "{furniture:?}"
    );
    assert_eq!(
        furniture
            .iter()
            .filter(|(_, f)| *f == Some(Furniture::PageFooter))
            .count(),
        4,
        "{furniture:?}"
    );
    assert!(result
        .document
        .blocks
        .iter()
        .any(|b| b.furniture.is_none() && text(b).starts_with("Body text")));
}

/// A display-space rectangle filled with `re f`, drawn in user space from its
/// lower-left user corner: on a quarter-turned page its first side is vertical
/// once displayed.
fn filled(rotate: i64, x: f64, y: f64, w: f64, h: f64) -> String {
    let (a, b) = user(rotate, x, y);
    let (c, d) = user(rotate, x + w, y + h);
    format!(
        "{} {} {} {} re f ",
        a.min(c),
        b.min(d),
        (a - c).abs(),
        (b - d).abs()
    )
}

#[test]
fn shaded_cell_rectangles_on_a_rotated_page_still_bound_the_table() {
    for rotate in [0, 90, 180, 270] {
        let mut page = String::new();
        for row in 0..3 {
            for col in 0..3 {
                let (x, y) = (40. + col as f64 * 140., 530. - (row + 1) as f64 * 40.);
                page += &filled(rotate, x, y, 140., 40.);
            }
        }
        let texts = [
            (48., 505., "Item"),
            (188., 505., "Count"),
            (48., 465., "Linen"),
            (188., 465., "12"),
            (48., 425., "Cotton"),
            (188., 425., "34"),
        ];
        let mut bytes = page.into_bytes();
        bytes.extend(content(rotate, &texts, &[]));
        let result = parse(&document(vec![bytes], Some(rotate), None));
        let rows: [[&str; 3]; 3] = [
            ["Item", "Count", ""],
            ["Linen", "12", ""],
            ["Cotton", "34", ""],
        ];
        let expected: Vec<Vec<Vec<String>>> = vec![rows
            .iter()
            .map(|r| r.iter().map(|s| s.to_string()).collect())
            .collect()];
        assert_eq!(tables(&result), expected, "/Rotate {rotate}");
    }
}

#[test]
fn a_null_rotation_inherits_like_an_absent_one() {
    let mut doc = Document::load_mem(&document(vec![landscape_table(90)], None, Some(90))).unwrap();
    let page = *doc.get_pages().values().next().unwrap();
    doc.get_dictionary_mut(page)
        .unwrap()
        .set("Rotate", Object::Null);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    assert_eq!(tables(&parse(&bytes)), expected());
}

#[test]
fn an_unresolvable_parent_does_not_lose_the_page() {
    // A page whose own box is unusable never reaches its parent for the box;
    // looking for /Rotate must not fail on the dangling parent either.
    let mut doc = Document::load_mem(&document(
        vec![b"BT /F1 10 Tf 1 0 0 1 30 150 Tm (Readable local text) Tj ET".to_vec()],
        None,
        None,
    ))
    .unwrap();
    let page = *doc.get_pages().values().next().unwrap();
    let dict = doc.get_dictionary_mut(page).unwrap();
    dict.set("Parent", Object::Reference((999, 0)));
    dict.set("MediaBox", vec![0.into(), 0.into(), 0.into(), 792.into()]);
    let mut bytes = Vec::new();
    doc.save_to(&mut bytes).unwrap();
    let result = parse(&bytes);
    assert!(
        result
            .document
            .blocks
            .iter()
            .any(|b| text(b).contains("Readable local text")),
        "{:?}",
        result.diagnostics
    );
}
