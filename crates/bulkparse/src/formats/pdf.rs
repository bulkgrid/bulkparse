use crate::{Block, BlockContent, Cell, Context, Coverage, Error, Source, Status};
mod aligned_table;
mod cmap;
mod content;
mod field_table;
mod fonts;
mod grid;
mod hierarchical;
mod inspection;
mod layout;
mod positioned;
mod prose_table;
mod rules;
mod sparse;
mod standard_fonts;
mod tables;
mod unicode;
fn malformed(error: impl std::fmt::Display) -> Error {
    Error::Malformed(error.to_string())
}
/// Blocks of one page, the index of a bottom callout, and the indices of
/// blocks found at the top (`true`) or bottom page edge.
type PageBlocks = (Vec<Block>, Option<usize>, Vec<(usize, layout::Edge)>);

fn page_blocks(
    mut page: positioned::Page,
    source: Source,
    ctx: &mut Context<'_>,
) -> Result<PageBlocks, Error> {
    // Single-page exports can retain entire neighbouring pages outside the
    // inherited CropBox/MediaBox. They are not visible reading-order content.
    // Keep overlapping and rotated glyphs conservatively; inspection still
    // sees the original stream before this presentation-only filtering.
    if let Some([left, bottom, right, top]) = page.image_coverage.page_box {
        let mut clipped = 0usize;
        page.glyphs.retain(|g| {
            let outside = g.rotation == 0
                && (g.end.max(g.x) < left - 1.
                    || g.x.min(g.end) > right + 1.
                    || g.y + g.em < bottom
                    || g.y - g.em * 0.3 > top);
            if outside {
                clipped += g.text.chars().filter(|c| !c.is_whitespace()).count();
            }
            !outside
        });
        if clipped > 0 {
            ctx.diagnostic(
                "pdf_offpage_text",
                &format!(
                    "Omitted {clipped} non-whitespace characters wholly outside the page box."
                ),
                source.clone(),
                false,
            );
        }
    }
    if ctx.options.pdf_normalize_unicode {
        let mut changed = false;
        let mut bytes = 0usize;
        for glyph in &mut page.glyphs {
            ctx.check()?;
            changed |= unicode::normalize(
                glyph,
                ctx.options.limits.max_text_bytes.saturating_sub(bytes),
            )?;
            bytes = bytes.saturating_add(glyph.text.len());
            if bytes > ctx.options.limits.max_text_bytes {
                return Err(Error::Limit("max_text_bytes"));
            }
        }
        if changed {
            ctx.diagnostic("pdf_unicode_normalized", "Expanded Arabic presentation forms and alphabetic ligatures; converted zero-width word breaks to spaces. ActualText containing visible text and other characters are preserved; disable pdf_normalize_unicode for original mapped glyph forms.",source.clone(),false);
        }
    }
    if page.approximate {
        ctx.diagnostic(
            "pdf_approximate_metrics",
            "Some font widths are unavailable; spacing uses approximate metrics.",
            source.clone(),
            true,
        );
    }
    if page.unmapped {
        ctx.diagnostic(
            "pdf_unmapped_characters",
            "Some character codes have no valid Unicode mapping.",
            source.clone(),
            true,
        );
    }
    if page.rotated {
        ctx.diagnostic(
            "pdf_rotated_text",
            "Quarter-turn text is grouped in its own orientation; cross-orientation reading order is uncertain.",
            source.clone(),
            true,
        );
    }
    let (tables, used) = tables::extract(&page.glyphs, page.rules, ctx)?;
    let glyphs = page
        .glyphs
        .into_iter()
        .enumerate()
        .filter_map(|(i, g)| (!used[i]).then_some(g))
        .collect();
    let pieces = layout::arrange(glyphs, &tables, &page.image_coverage, ctx)?;
    let mut blocks = Vec::new();
    let mut callout = None;
    let mut edges = Vec::new();
    for piece in pieces {
        match piece {
            layout::Piece::CalloutStart => callout = Some(blocks.len()),
            layout::Piece::Edge(edge, text) => {
                let start = blocks.len();
                blocks.extend(super::text::parse(&text, ctx, source.clone())?);
                edges.extend((start..blocks.len()).map(|i| (i, edge)));
            }
            layout::Piece::Heading(level, text, edge) => {
                if let Some(edge) = edge {
                    edges.push((blocks.len(), edge));
                }
                ctx.text(&text)?;
                blocks.push(ctx.block(
                    BlockContent::Heading {
                        level,
                        inlines: vec![crate::Inline::text(text)],
                    },
                    source.clone(),
                )?);
            }
            layout::Piece::Text(text) => {
                blocks.extend(super::text::parse(&text, ctx, source.clone())?)
            }
            layout::Piece::Table(index) => {
                let table = &tables[index];
                let mut rows = Vec::new();
                for (r, row) in table.rows.iter().enumerate() {
                    let mut cells = Vec::new();
                    for cell in row {
                        let cell_source = Source {
                            row: Some(r as u32 + 1),
                            cell: Some(cell.column as u32 + 1),
                            ..source.clone()
                        };
                        cells.push(Cell {
                            blocks: super::text::parse(&cell.text, ctx, cell_source.clone())?,
                            col_span: cell.col_span,
                            row_span: cell.row_span,
                            source: cell_source,
                        });
                    }
                    rows.push(cells);
                }
                blocks.push(ctx.block(
                    BlockContent::Table {
                        rows,
                        header_rows: 0,
                    },
                    source.clone(),
                )?);
                ctx.diagnostic("pdf_table_inferred", "Inferred a table from painted boundaries, aligned data or repeated styled rows. Merged cells use rectangular boundaries or aligned header/label evidence; semantic headers are not inferred.",source.clone(),true);
            }
        }
    }
    Ok((blocks, callout, edges))
}

/// The text lines of a paragraph or heading made only of text.
fn block_lines(block: &Block) -> Option<Vec<&str>> {
    let (BlockContent::Paragraph { inlines } | BlockContent::Heading { inlines, .. }) =
        &block.content
    else {
        return None;
    };
    let [crate::Inline::Text { text }] = inlines.as_slice() else {
        return None;
    };
    Some(text.lines().collect())
}

/// Text used to recognise the same running-header or footer line on every
/// page. Whitespace is collapsed. Unless `exact`, each run of digits and each
/// roman numeral word stands for any page number.
fn furniture_key(line: &str, exact: bool) -> String {
    let mut key = String::new();
    for word in line.split_whitespace() {
        if !key.is_empty() {
            key.push(' ');
        }
        if exact {
            key.push_str(word);
        } else if roman(word) {
            key.push('#');
        } else {
            for c in word.chars() {
                if !c.is_ascii_digit() {
                    key.push(c);
                } else if !key.ends_with('#') {
                    key.push('#');
                }
            }
        }
    }
    key
}

/// Whether a word is a roman numeral up to 39 (front-matter page numbers), in
/// one letter case.
fn roman(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    if word != lower && word != word.to_ascii_uppercase() {
        return false;
    }
    let ones = lower.trim_start_matches('x');
    let tens = lower.len() - ones.len();
    tens <= 3
        && ((ones.is_empty() && tens > 0)
            || ["i", "ii", "iii", "iv", "v", "vi", "vii", "viii", "ix"].contains(&ones))
}

/// Mark page-edge blocks as running headers or footers. Each line must recur
/// at the same edge on at least `FURNITURE_PAGES` pages: a line in the margin
/// band with any page number, a line further in exactly. When only the lines
/// nearest the edge recur, they are split off into their own block (a header
/// set too close to the first body line). A chained block counts only when
/// the edge blocks nearer the edge on its page are wholly furniture.
fn mark_furniture(
    blocks: &mut Vec<Block>,
    edges: &std::collections::HashMap<String, layout::Edge>,
    ctx: &mut Context<'_>,
) -> Result<(), Error> {
    use layout::EdgeKind;
    use std::collections::{BTreeSet, HashMap};
    const FURNITURE_PAGES: usize = 3;
    if edges.is_empty() {
        return Ok(());
    }
    // Each candidate block's edge, page and lines, with whether each line
    // lies in the band. When the block's lines do not match the paragraph's
    // printed lines one to one (two printed lines joined into one), its lines
    // count as in the band only if all printed lines were.
    let candidates: Vec<_> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| {
            let edge = *edges.get(&b.id)?;
            let lines: Vec<String> = block_lines(b)?.into_iter().map(str::to_owned).collect();
            let in_band = |k: usize| k < 64 && edge.strict >> k & 1 == 1;
            let all = (0..edge.lines).all(in_band);
            let strict: Vec<bool> = (0..lines.len())
                .map(|k| {
                    if lines.len() == edge.lines {
                        in_band(k)
                    } else {
                        all
                    }
                })
                .collect();
            Some((i, edge, b.source.page?, lines, strict))
        })
        .collect();
    // Pages on which each line occurs in an edge block, per edge: band lines
    // by number-free key, all lines by exact key. Glued paragraphs are mostly
    // body text and do not count.
    let mut pages = HashMap::<(bool, bool, String), BTreeSet<u32>>::new();
    for (_, edge, page, lines, strict) in &candidates {
        if edge.kind == EdgeKind::Glued {
            continue;
        }
        for (line, &strict) in lines.iter().zip(strict) {
            for exact in [true, false] {
                if exact || strict {
                    pages
                        .entry((edge.top, exact, furniture_key(line, exact)))
                        .or_default()
                        .insert(*page);
                }
            }
        }
    }
    let recurs = |top: bool, line: &str, strict: bool| {
        let key = (top, !strict, furniture_key(line, !strict));
        !key.2.is_empty() && pages.get(&key).is_some_and(|p| p.len() >= FURNITURE_PAGES)
    };
    // How many lines of each candidate, counted from the edge, are furniture.
    let mut runs: Vec<usize> = candidates
        .iter()
        .map(|(_, edge, _, lines, strict)| {
            let recurs = |k: &usize| recurs(edge.top, &lines[*k], strict[*k]);
            if edge.top {
                (0..lines.len()).take_while(recurs).count()
            } else {
                (0..lines.len()).rev().take_while(recurs).count()
            }
        })
        .collect();
    // A chained block counts only when the candidates nearer the edge, or on
    // its own row, on its page are wholly furniture, and when its lines recur
    // on at least half the pages with furniture anchored at that edge: a
    // running line runs on nearly every page, while a label under the header
    // ("CCI" redaction marks) or a table shell's own "Page 1 of n" recurs on
    // a few.
    let mut anchored_pages = [BTreeSet::new(), BTreeSet::new()];
    for (c, (_, edge, page, lines, _)) in candidates.iter().enumerate() {
        if edge.kind == EdgeKind::Anchored && runs[c] == lines.len() {
            anchored_pages[usize::from(edge.top)].insert(*page);
        }
    }
    // Candidates follow page order, so each page's candidates are one range.
    let mut on_page = HashMap::<u32, std::ops::Range<usize>>::new();
    for (c, (_, _, page, ..)) in candidates.iter().enumerate() {
        on_page.entry(*page).or_insert(c..c).end = c + 1;
    }
    for (c, (_, edge, _, lines, _)) in candidates.iter().enumerate() {
        let anchors = anchored_pages[usize::from(edge.top)].len();
        if edge.kind == EdgeKind::Chained
            && !lines.iter().all(|line| {
                pages
                    .get(&(edge.top, true, furniture_key(line, true)))
                    .is_some_and(|p| 2 * p.len() >= anchors)
            })
        {
            runs[c] = 0;
        }
    }
    // Rejecting one chained block can reject another beside or beyond it.
    let mut changed = true;
    while changed {
        changed = false;
        for c in 0..candidates.len() {
            let (_, edge, page, ..) = &candidates[c];
            if edge.kind != EdgeKind::Chained || runs[c] == 0 {
                continue;
            }
            let nearer_furniture = on_page[page].clone().all(|o| {
                let (_, other, _, other_lines, _) = &candidates[o];
                o == c
                    || other.top != edge.top
                    || other.depth > edge.depth + edge.em * 0.5
                    || runs[o] == other_lines.len()
            });
            if !nearer_furniture {
                runs[c] = 0;
                changed = true;
            }
        }
    }
    // Lines may be split off a block only where they also make up whole
    // furniture blocks elsewhere: a running header set close to the body on
    // some pages stands apart on others, while a body line that happens to
    // recur at the page bottom never does.
    let mut whole = std::collections::HashSet::new();
    for (c, (_, edge, _, lines, strict)) in candidates.iter().enumerate() {
        if runs[c] == lines.len() {
            for (line, &strict) in lines.iter().zip(strict) {
                whole.insert((edge.top, !strict, furniture_key(line, !strict)));
            }
        }
    }
    for (c, (_, edge, _, lines, strict)) in candidates.iter().enumerate() {
        if runs[c] < lines.len() {
            let confirmed = |k: &usize| {
                whole.contains(&(
                    edge.top,
                    !strict[*k],
                    furniture_key(&lines[*k], !strict[*k]),
                ))
            };
            runs[c] = if edge.top {
                (0..runs[c]).take_while(confirmed).count()
            } else {
                (lines.len() - runs[c]..lines.len())
                    .rev()
                    .take_while(confirmed)
                    .count()
            };
        }
    }
    let furniture = |top: bool| {
        if top {
            crate::Furniture::PageHeader
        } else {
            crate::Furniture::PageFooter
        }
    };
    // Apply from the end so that indices stay valid across splits.
    let mut split = false;
    for (c, (i, edge, _, lines, _)) in candidates.iter().enumerate().rev() {
        let n = runs[c];
        if n == 0 {
            continue;
        }
        if n == lines.len() {
            blocks[*i].furniture = Some(furniture(edge.top));
            continue;
        }
        let at = if edge.top { n } else { lines.len() - n };
        let (first, second) = (lines[..at].join("\n"), lines[at..].join("\n"));
        let mut rest = ctx.block(
            BlockContent::Paragraph {
                inlines: vec![crate::Inline::text(second)],
            },
            blocks[*i].source.clone(),
        )?;
        let mut head = blocks[*i].clone();
        head.content = BlockContent::Paragraph {
            inlines: vec![crate::Inline::text(first)],
        };
        if edge.top {
            head.furniture = Some(furniture(true));
        } else {
            rest.furniture = Some(furniture(false));
        }
        blocks[*i] = head;
        blocks.insert(i + 1, rest);
        split = true;
    }
    // A split block takes a new ID. Reassign the same IDs in reading order so
    // they stay ascending.
    if split {
        let mut ids: Vec<usize> = blocks
            .iter()
            .filter_map(|b| b.id.strip_prefix('b')?.parse().ok())
            .collect();
        if ids.len() == blocks.len() {
            ids.sort_unstable();
            for (b, id) in blocks.iter_mut().zip(ids) {
                b.id = crate::block_id(id);
            }
        }
    }
    Ok(())
}

fn load(
    bytes: &[u8],
    ctx: &Context<'_>,
) -> Result<
    (
        lopdf::Document,
        std::collections::BTreeMap<u32, lopdf::ObjectId>,
    ),
    Error,
> {
    ctx.check()?;
    let document = lopdf::Document::load_mem(bytes).map_err(malformed)?;
    ctx.check()?;
    if document.is_encrypted() {
        return Err(Error::Encrypted);
    }
    let pages = document.get_pages();
    if pages.len() > ctx.options.limits.max_pages {
        return Err(Error::Limit("max_pages"));
    }
    if pages.is_empty() {
        return Err(malformed("PDF contains no pages"));
    }
    Ok((document, pages))
}

pub(crate) fn inspect(bytes: &[u8], ctx: &mut Context<'_>) -> Result<crate::PdfInspection, Error> {
    let (document, pages) = load(bytes, ctx)?;
    let mut inspected = Vec::with_capacity(pages.len());
    let mut text_bytes = 0usize;
    for (number, id) in pages {
        let source = Source {
            page: Some(number),
            ..Default::default()
        };
        match positioned::extract(&document, id, source, ctx) {
            Ok(page) => {
                // Inspection doesn't build blocks, but its aggregate decoded
                // text must obey the same document limit as conversion.
                for glyph in &page.glyphs {
                    text_bytes = text_bytes.saturating_add(glyph.text.len());
                }
                if text_bytes > ctx.options.limits.max_text_bytes {
                    return Err(Error::Limit("max_text_bytes"));
                }
                inspected.push(inspection::classify(&page, number, ctx)?);
            }
            Err(error @ (Error::Limit(_) | Error::Cancelled)) => return Err(error),
            Err(_) => inspected.push(inspection::failed(number)),
        }
    }
    ctx.check()?;
    Ok(inspection::report(inspected))
}

pub fn parse(bytes: &[u8], ctx: &mut Context<'_>) -> Result<Vec<Block>, Error> {
    use crate::{PdfOcrStatus as OcrStatus, PdfRoute};
    let (document, pages) = load(bytes, ctx)?;
    ctx.diagnostic("pdf_text_only", "Experimental positioned native text and geometric table extraction. Images and complex layouts are not fully reconstructed; complete visual-content coverage cannot be verified.", Source::default(), true);
    let mut blocks = Vec::new();
    let mut inspections = Vec::with_capacity(pages.len());
    let mut pending_callout = None;
    // Page-edge block ids and whether each sits at the top of its page.
    let mut edges = std::collections::HashMap::new();
    let (mut ocr_pages, mut ocr_bytes) = (0usize, 0usize);
    for (number, id) in pages {
        ctx.check()?;
        let source = Source {
            page: Some(number),
            ..Default::default()
        };
        match positioned::extract(&document, id, source.clone(), ctx) {
            Ok(page) => {
                let mut inspected = inspection::classify(&page, number, ctx)?;
                let (mut native, mut callout, mut page_edges) =
                    match page_blocks(page, source.clone(), ctx) {
                        Ok(blocks) => blocks,
                        Err(error @ (Error::Limit(_) | Error::Cancelled)) => return Err(error),
                        Err(error) => {
                            ctx.diagnostic(
                                "pdf_layout_error",
                                &error.to_string(),
                                source.clone(),
                                true,
                            );
                            (Vec::new(), None, Vec::new())
                        }
                    };
                if inspected.route == PdfRoute::Ocr
                    || (ctx.options.pdf_force_ocr && ctx.ocr.is_some())
                {
                    ctx.diagnostic(
                        "pdf_ocr_recommended",
                        &format!("Page inspection recommends OCR: {:?}.", inspected.reasons),
                        source.clone(),
                        true,
                    );
                    if let Some((provider, budget)) = ctx.ocr {
                        if ocr_pages < budget.max_pages && ocr_bytes < budget.max_output_bytes {
                            ocr_pages += 1;
                            let remaining = (budget.max_output_bytes - ocr_bytes).min(
                                ctx.options
                                    .limits
                                    .max_text_bytes
                                    .saturating_sub(ctx.text_bytes),
                            );
                            ctx.check()?;
                            let result = provider
                                .recognize_page(crate::PdfOcrRequest {
                                    document: bytes,
                                    page: number,
                                    remaining_output_bytes: remaining,
                                    cancellation: ctx.cancel,
                                })
                                .and_then(|output| {
                                    let bytes = output.validate(remaining)?;
                                    Ok((output, bytes))
                                });
                            ctx.check()?;
                            match result {
                                Ok((recognized, size)) => {
                                    ocr_bytes += size;
                                    let usable = match &recognized {
                                        crate::PdfOcrOutput::Text(text) => {
                                            usable_ocr_text(std::iter::once(text.as_str()))
                                        }
                                        crate::PdfOcrOutput::Lines { lines, .. } => {
                                            usable_ocr_text(lines.iter().map(|l| l.text.as_str()))
                                        }
                                        crate::PdfOcrOutput::Regions { regions, .. } => {
                                            usable_ocr_text(
                                                regions.iter().flat_map(|r| r.content.texts()),
                                            )
                                        }
                                    };
                                    if !usable {
                                        inspected.ocr_status = OcrStatus::Failed;
                                        ctx.diagnostic("pdf_ocr_rejected", "OCR returned predominantly invalid Unicode text; native evidence is retained.", source.clone(), true);
                                    }
                                    let recognized = if usable {
                                        crate::ocr::blocks(recognized, ctx, source.clone())?
                                    } else {
                                        Vec::new()
                                    };
                                    if recognized.is_empty() && usable {
                                        inspected.ocr_status = OcrStatus::Empty;
                                        ctx.diagnostic("pdf_ocr_empty", "OCR returned no usable text; native text is retained. This does not prove the page is blank.", source.clone(), true);
                                    } else if usable {
                                        inspected.ocr_status = OcrStatus::Applied;
                                        // Replace the whole page, never append duplicated native text.
                                        native = recognized;
                                        callout = None;
                                        page_edges.clear();
                                        ctx.diagnostic("pdf_ocr_applied", "Text supplied by the configured OCR provider; accuracy and layout remain unverified.", source.clone(), true);
                                    }
                                }
                                Err(error @ (Error::Limit(_) | Error::Cancelled)) => {
                                    return Err(error)
                                }
                                Err(error) => {
                                    inspected.ocr_status = OcrStatus::Failed;
                                    ctx.diagnostic(
                                        "pdf_ocr_error",
                                        &error.to_string(),
                                        source.clone(),
                                        true,
                                    );
                                }
                            }
                        } else {
                            inspected.ocr_status = OcrStatus::BudgetExhausted;
                            ctx.diagnostic(
                                "pdf_ocr_budget",
                                "The document OCR budget is exhausted; native text is retained.",
                                source.clone(),
                                true,
                            );
                        }
                    } else {
                        ctx.diagnostic("pdf_ocr_needed", "Page inspection recommends OCR. Configure an optional provider; available native text is retained.", source.clone(), true);
                    }
                }
                if native.is_empty() {
                    ctx.diagnostic(
                        "pdf_no_text",
                        "Page has no extracted text; it may need OCR or review.",
                        source.clone(),
                        true,
                    );
                }
                if let Some(start) = pending_callout.take() {
                    let before: &Block = &blocks[start - 1];
                    if inspected.ocr_status != OcrStatus::Applied
                        && native.first().is_some_and(|next| {
                            crate::render::pdf_continuation(before, next).is_some()
                        })
                    {
                        blocks[start - 1..].rotate_left(1);
                    }
                }
                pending_callout = callout
                    .filter(|&i| i > 0 && i < native.len())
                    .map(|i| blocks.len() + i);
                edges.extend(
                    page_edges
                        .into_iter()
                        .map(|(i, top)| (native[i].id.clone(), top)),
                );
                blocks.extend(native);
                inspections.push(inspected);
            }
            Err(error @ (Error::Limit(_) | Error::Cancelled)) => return Err(error),
            Err(error) => {
                pending_callout = None;
                ctx.diagnostic("pdf_page_error", &error.to_string(), source.clone(), true);
                inspections.push(inspection::failed(number));
            }
        }
        ctx.coverage.push(Coverage {
            source,
            status: Status::Partial,
        });
    }
    ctx.pdf_inspection = Some(inspection::report(inspections));
    mark_furniture(&mut blocks, &edges, ctx)?;
    Ok(blocks)
}

fn usable_ocr_text<'a>(texts: impl Iterator<Item = &'a str>) -> bool {
    let (mut total, mut bad) = (0usize, 0usize);
    for c in texts.flat_map(str::chars).filter(|c| !c.is_whitespace()) {
        total += 1;
        bad += usize::from(inspection::suspicious(c));
    }
    !(bad > 0 && (bad == total || (bad >= 3 && bad * 5 >= total)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paragraph(text: &str) -> Block {
        Block {
            id: String::new(),
            source: Source::default(),
            furniture: None,
            content: BlockContent::Paragraph {
                inlines: vec![crate::Inline::text(text)],
            },
        }
    }

    #[test]
    fn furniture_keys_ignore_page_numbers_unless_exact() {
        assert_eq!(furniture_key("Document  Page 5", false), "Document Page #");
        assert_eq!(furniture_key("- 13 -", false), "- # -");
        assert_eq!(furniture_key("Page iii", false), "Page #");
        assert_eq!(furniture_key("Page XIV of 40", false), "Page # of #");
        assert_eq!(furniture_key("Page iii", true), "Page iii");
        assert_eq!(furniture_key("Version  1.2", true), "Version 1.2");
        assert_eq!(furniture_key(" ", false), "");
    }

    #[test]
    fn roman_numerals_are_page_numbers_but_words_are_not() {
        for numeral in ["i", "iv", "ix", "xiv", "xxxix", "V", "XII"] {
            assert!(roman(numeral), "{numeral}");
        }
        for word in ["mix", "civil", "dim", "Iv", "xl", "xxxx", "", "vv"] {
            assert!(!roman(word), "{word}");
        }
    }

    #[test]
    fn block_lines_read_only_plain_text() {
        let lines = |b: &Block| block_lines(b).map(|l| l.join("|"));
        assert_eq!(lines(&paragraph("A\nB")), Some("A|B".into()));
        let mut linked = paragraph("A");
        linked.content = BlockContent::Paragraph {
            inlines: vec![crate::Inline::text("A"), crate::Inline::text("B")],
        };
        assert_eq!(lines(&linked), None);
    }
}
