# Changelog

## Unreleased

- PDF: decode simple TrueType fonts without an `/Encoding` entry as WinAnsi. Word/Ghostscript subsets no longer drop right single quotes (`Alzheimer’s`), curly double quotes or en/em dashes, and straight apostrophes are no longer turned into U+2019.
- PDF: keep evident compounds hyphenated across a line break together (`ADAS-` / `Cog` → `ADAS-Cog`, `12-` / `week` → `12-week`) instead of leaving a line break inside the word. The printed hyphen is kept. Ambiguous lowercase breaks (typeset `compati-` / `bility`) keep the printed line break. A soft hyphen at a line end is removed.
- PDF: decode fonts whose dictionary omits the required `/Type /Font` entry instead of dropping their text. One public protocol lost 98% of its text to this.
- PDF: join a hyphenated line break only when the continuation is the physical next line: same type size, below, and horizontally overlapping. Superscripts and neighbouring-column fragments read between the two lines are no longer glued onto the word (`high-2`, `27-Prior`).
- PDF: keep an outline number with its title when a tab stop separates them (`4.` ⇥ `STUDY DESIGN` → heading `4. STUDY DESIGN`).
- PDF: reconstruct tables laid out only by whitespace, such as statistical table shells and summary listings, as tables instead of reading them column by column. Placeholder values (`xx (xx%)`, `0.xxx`), intervals and `<.0001` count as values. Stacked column headings above such a table become header rows (`header_rows` is set and `pdf_table_header_inferred` is reported). A heading over several columns becomes its own header row with column spans. Row integrity on the CDISC pilot SAP rises from 17.5% to 82.8%.
- PDF: mark the header rows of ruled and filled grid tables from layout evidence. Up to three leading rows that are bold over mostly plain rows are a header; so are the rows above a line drawn under the headings of a grid whose body rows are unruled (a table shell with lines only at the top, under the headings and at the bottom). Header rows hold no values, and a lone group label under the headings is not one. Other PDF tables keep `header_rows: 0`; row 0 is never assumed to be a header.
- PDF: mark running page headers and footers with a new optional block field `furniture` (`page_header` / `page_footer`), detected from text repeated at the top or bottom page edge on at least three pages. Markdown still renders them but never joins them with body text across pages. Rust code that builds `Block` with a struct literal must add `furniture: None`.

## 0.1.4 — 2026-11-22

- Always render tables as GFM pipe tables across document formats and streaming output. Add empty headers where needed, retain merged-cell positions as blank cells, and flatten nested/block content into readable inline cell text. Structured JSON preserves spans, headers, and original blocks.
- Preserve literal pipes inside code spans and keep single quantity tildes readable without unnecessary backslashes. Keep authored line breaks and positioned PDF fragment spacing consistent.
- Share table placement between structured and streaming rendering, retain the allocation-free plain-cell path, and bound merged-table layout storage by column count.

## 0.1.3 — 2026-11-21

- Reconstruct borderless PDF label/value tables from repeated geometric alignment, explicit units or currencies, and shared column gaps. Preserve aligned headings, empty heading cells, annotations, cell positions, and surrounding reading order.
- Normalize zero-width word breaks without removing joiners or changing visible PDF ActualText.
- Remove redundant Markdown escapes from ordinary punctuation, decimals, dates, percentages, and paths across document formats. Preserve the escapes needed for literal Markdown syntax, links, HTML-like text, entities, and table separators.
- Recover OCR setup when the pinned GitHub runtime archive is unavailable, using a checksum-verified Microsoft npm archive for the same runtime version.
- Keep layout detection on borrowed text ranges and optimize unchanged-text scanning. Add generated layout regressions, Markdown round-trip checks, and a rendering benchmark.

The borderless detector remains conservative: ambiguous prose tables and wrapped or merged borderless cells retain the existing fallback.
