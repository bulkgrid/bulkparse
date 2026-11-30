//! Tables laid out only by whitespace, without rules or numeric columns that
//! the earlier detectors need: statistical table shells (`xx (xx%)`, `0.xxx`),
//! summary listings and small scored scales. Runs last, on glyphs every other
//! detector left unclaimed, so ruled tables keep priority.
//!
//! Evidence required: at least three aligned data rows (four without a
//! header) with values in two or more columns right of the row labels. Column
//! headings stacked above the columns are folded into header rows; a heading
//! spanning several columns becomes its own header row with column spans.
use super::{
    layout,
    positioned::Glyph,
    tables::{chunks, lines, numeric, Cell, Table},
};
use crate::{Context, Error};

/// Glyphs on one baseline separated from their neighbours by a column gap.
struct Fragment {
    ids: Vec<usize>,
    left: f64,
    right: f64,
    text: String,
    value: bool,
    words: usize,
    /// Left edges of the words after the first.
    starts: Vec<f64>,
}

impl Fragment {
    /// A rule drawn with characters (`-----`, `_____`, `=====`), at least
    /// three and nothing else: drawing between headings and the body.
    fn rule(&self) -> bool {
        let ink: Vec<char> = self.text.chars().filter(|c| !c.is_whitespace()).collect();
        ink.len() >= 3 && ink.iter().all(|c| "-_=‒–—―─━".contains(*c))
    }
}

struct Row {
    ids: Vec<usize>,
    y: f64,
    em: f64,
    parts: Vec<Fragment>,
}
impl Row {
    fn values(&self) -> usize {
        self.parts.iter().skip(1).filter(|p| p.value).count()
    }
    fn prose(&self, words: usize) -> bool {
        self.parts.iter().any(|p| !p.value && p.words > words)
    }
    /// Labels followed by values in at least two columns.
    fn data(&self) -> bool {
        self.parts.len() >= 3 && self.values() >= 2 && !self.prose(BODY_WORDS)
    }
    /// A row with some values, such as a first row that only has a label and
    /// a baseline value.
    fn valued(&self) -> bool {
        self.parts.len() >= 2 && self.parts.iter().any(|p| p.value) && !self.prose(BODY_WORDS)
    }
    fn label(&self) -> bool {
        self.parts.len() <= 2 && !self.parts.iter().any(|p| p.value) && !self.prose(LABEL_WORDS)
    }
}

const BODY_WORDS: usize = 8;
const LABEL_WORDS: usize = 10;
const HEADER_WORDS: usize = 6;
const HEADER_LINES: usize = 5;
/// Most character-drawn rules taken between and around heading lines.
const HEADER_RULES: usize = 3;
/// Largest baseline step inside a table body (a blank line between groups).
const ROW_GAP: f64 = 4.;
/// Largest baseline step between stacked heading lines.
const HEADER_GAP: f64 = 1.6;
/// Largest baseline step for a wrapped row label.
const WRAP_GAP: f64 = 1.45;

/// Values as they appear in tables and table shells: numbers and measurements,
/// placeholders (`xx`, `0.xxx`, `xx (xx%)`, `x.xx (x.xxx)`), bounds such as
/// `<.0001`, and not-estimable codes.
pub(super) fn value(text: &str) -> bool {
    let text = text.trim();
    let bare = text
        .trim_start_matches(['<', '>', '≤', '≥', '='])
        .trim_start();
    if bare.is_empty() {
        return false;
    }
    // Ranges and intervals are also written with semicolons: (1.2; 3.4).
    numeric(&bare.replace(';', ","))
        || ["NE", "NA", "NC", "ND", "N/A"].contains(&bare)
        || (bare.contains(['x', 'X'])
            && bare
                .chars()
                .all(|c| c.is_ascii_digit() || "xX.,;()%-−+± :/[]".contains(c)))
        // A count placeholder with its percentage placeholder: `n (xx)`.
        // `n (%)` is a heading, not a value.
        || bare
            .strip_prefix(['n', 'N'])
            .and_then(|rest| rest.strip_prefix(' '))
            .and_then(|rest| rest.strip_prefix('('))
            .and_then(|rest| rest.strip_suffix(')'))
            .is_some_and(|inner| {
                inner.contains(['x', 'X'])
                    && inner
                        .chars()
                        .all(|c| c.is_ascii_digit() || "xX.,%-−+± :/".contains(c))
            })
}

/// Text that continues a wrapped line rather than starting a new label.
fn continuation(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|c| c.is_lowercase() || "([{".contains(c))
}

/// Whether a part of a line (glyph ids in reading order) is a value, read
/// with the spaces between its words as this detector reads it.
pub(super) fn part_value(glyphs: &[Glyph], ids: &[usize]) -> bool {
    !ids.is_empty() && fragment(glyphs, ids.to_vec()).value
}

fn fragment(glyphs: &[Glyph], ids: Vec<usize>) -> Fragment {
    let mut text = String::new();
    let mut words = 1;
    let mut starts = Vec::new();
    for (n, &i) in ids.iter().enumerate() {
        let g = &glyphs[i];
        if n > 0 {
            let previous = &glyphs[ids[n - 1]];
            if g.x - previous.end > g.em.min(previous.em) * 0.15 {
                text.push(' ');
                words += 1;
                starts.push(g.x);
            }
        }
        text.push_str(&g.text);
    }
    Fragment {
        left: glyphs[ids[0]].x,
        right: ids.iter().map(|&i| glyphs[i].end).fold(f64::MIN, f64::max),
        value: value(&text),
        text,
        words,
        starts,
        ids,
    }
}

struct Columns {
    /// Ink extent of each column over the data rows.
    spans: Vec<(f64, f64)>,
}
impl Columns {
    /// Columns sharing a whitespace channel in every data row.
    fn new(rows: &[&Row], em: f64) -> Self {
        let mut intervals: Vec<_> = rows
            .iter()
            .flat_map(|r| r.parts.iter().map(|p| (p.left, p.right)))
            .collect();
        intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut spans: Vec<(f64, f64)> = Vec::new();
        for (left, right) in intervals {
            match spans.last_mut() {
                Some(last) if left <= last.1 + em * 0.3 => last.1 = last.1.max(right),
                _ => spans.push((left, right)),
            }
        }
        Self { spans }
    }
    fn overlap(&self, c: usize, f: &Fragment) -> f64 {
        (f.right.min(self.spans[c].1) - f.left.max(self.spans[c].0)).max(0.)
    }
    /// Column of a body fragment: the first it overlaps, else the nearest.
    fn of(&self, f: &Fragment) -> usize {
        (0..self.spans.len())
            .find(|&c| self.overlap(c, f) > 0.)
            .unwrap_or_else(|| self.nearest(f).0)
    }
    fn nearest(&self, f: &Fragment) -> (usize, f64) {
        (0..self.spans.len())
            .map(|c| {
                let (l, r) = self.spans[c];
                (c, (l - f.right).max(f.left - r).max(0.))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap()
    }
    /// A heading over a group of columns is centred on the group but can be
    /// narrower than it ("Placebo" over "n (%)" and "Events"). Widen a
    /// heading's range by a free neighbouring column (never the label column)
    /// while that centres it better by more than half an em. A heading stacked
    /// under another heading never widens: it continues that heading. A heading over
    /// the middle half of one column's values stays with it, and headings over one
    /// column each claim their neighbours, so those never widen.
    fn centre(
        &self,
        parts: &[&Fragment],
        stacked: &[bool],
        ranges: &mut [(usize, usize)],
        em: f64,
    ) {
        let centre = |(a, b): (usize, usize)| (self.spans[a].0 + self.spans[b].1) / 2.;
        for k in (0..parts.len()).filter(|&k| !stacked[k]) {
            let middle = (parts[k].left + parts[k].right) / 2.;
            loop {
                let (a, b) = ranges[k];
                // Centred over a column's own values: that column's heading.
                let (left, right) = (self.spans[a].0, self.spans[b].1);
                let quarter = (right - left) / 4.;
                if a == b && left + quarter <= middle && middle <= right - quarter {
                    break;
                }
                let free = |c: usize| {
                    c > 0
                        && c < self.spans.len()
                        && ranges
                            .iter()
                            .enumerate()
                            .all(|(j, &(x, y))| j == k || c < x || c > y)
                };
                // Candidates only with an in-bounds, free new column.
                let left = a.checked_sub(1).filter(|&c| free(c)).map(|c| (c, b));
                let right = Some(b + 1).filter(|&c| free(c)).map(|c| (a, c));
                let wider = left.into_iter().chain(right).min_by(|&p, &q| {
                    (centre(p) - middle)
                        .abs()
                        .total_cmp(&(centre(q) - middle).abs())
                });
                match wider {
                    Some(w)
                        if (centre(w) - middle).abs() + em * 0.5
                            < (centre((a, b)) - middle).abs() =>
                    {
                        ranges[k] = w
                    }
                    _ => break,
                }
            }
        }
        // A heading wider than the one column it is centred on, beside
        // headings spanning several columns, spans as many as they do
        // ("Safety Population [1]" beside "Completers at Week 24").
        for k in (0..parts.len()).filter(|&k| !stacked[k]) {
            let (a, b) = ranges[k];
            let width = ranges
                .iter()
                .enumerate()
                .filter(|&(j, _)| j != k)
                .map(|(_, &(x, y))| y - x + 1)
                .max()
                .unwrap_or(1);
            if a != b
                || width < 2
                || parts[k].right - parts[k].left <= self.spans[a].1 - self.spans[a].0
            {
                continue;
            }
            let middle = (parts[k].left + parts[k].right) / 2.;
            let free = |c: usize| {
                c == a
                    || (c > 0
                        && ranges
                            .iter()
                            .enumerate()
                            .all(|(j, &(x, y))| j == k || c < x || c > y))
            };
            let group = (0..width)
                .filter_map(|shift| {
                    let first = a.checked_sub(shift)?;
                    let last = first + width - 1;
                    (last < self.spans.len() && (first..=last).all(free)).then_some((first, last))
                })
                .min_by(|&p, &q| {
                    (centre(p) - middle)
                        .abs()
                        .total_cmp(&(centre(q) - middle).abs())
                });
            if let Some(g) = group {
                let pitch = (self.spans[g.1].1 - self.spans[g.0].0) / width as f64;
                if (centre(g) - middle).abs() <= pitch / 2. {
                    ranges[k] = g;
                }
            }
        }
    }
    /// Middle of the ink of columns `a..=b`.
    fn middle(&self, (a, b): (usize, usize)) -> f64 {
        (self.spans[a].0 + self.spans[b].1) / 2.
    }
    /// Columns a heading covers: those it overlaps for at least half of their
    /// width, and always the one it overlaps most. `None` if it is not over
    /// any column.
    fn covered(&self, f: &Fragment, em: f64) -> Option<(usize, usize)> {
        let best = (0..self.spans.len())
            .map(|c| (c, self.overlap(c, f)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .filter(|&(_, o)| o > 0.)
            .map(|(c, _)| c)
            .or_else(|| {
                let (c, distance) = self.nearest(f);
                (distance <= em).then_some(c)
            })?;
        let mut first = best;
        let mut last = best;
        for c in 0..self.spans.len() {
            let width = (self.spans[c].1 - self.spans[c].0).max(em * 0.5);
            if self.overlap(c, f) >= width * 0.5 {
                first = first.min(c);
                last = last.max(c);
            }
        }
        Some((first, last))
    }
}

pub(super) fn extract(
    glyphs: &[Glyph],
    used: &mut [bool],
    ctx: &mut Context<'_>,
) -> Result<Vec<Table>, Error> {
    let ids: Vec<_> = glyphs
        .iter()
        .enumerate()
        .filter(|(i, g)| !used[*i] && g.rotation == 0 && !g.text.trim().is_empty())
        .map(|(i, _)| i)
        .collect();
    let mut rows = Vec::new();
    for line in lines(glyphs, &ids) {
        ctx.node()?;
        let parts = chunks(glyphs, &line)
            .into_iter()
            .map(|part| fragment(glyphs, part))
            .collect();
        rows.push(Row {
            y: glyphs[line[0]].y,
            em: line.iter().map(|&i| glyphs[i].em).fold(0., f64::max),
            ids: line,
            parts,
        });
    }
    let mut taken = vec![false; rows.len()];
    let mut tables = Vec::new();
    let mut seed = 0;
    while seed < rows.len() {
        ctx.node()?;
        if taken[seed] || !rows[seed].data() {
            seed += 1;
            continue;
        }
        match region(glyphs, &rows, &taken, seed, ctx)? {
            Region::Table(table, members) => {
                let last = *members.iter().max().unwrap();
                for r in members {
                    taken[r] = true;
                    for &i in &rows[r].ids {
                        used[i] = true;
                    }
                }
                tables.push(table);
                seed = last + 1;
            }
            // Its rows stay text: no later candidate may start inside it.
            Region::Ambiguous(members) => {
                let last = *members.iter().max().unwrap();
                for r in members {
                    taken[r] = true;
                }
                seed = last + 1;
            }
            Region::None => seed += 1,
        }
    }
    Ok(tables)
}

enum Region {
    /// A table and the rows it claims.
    Table(Table, Vec<usize>),
    /// A candidate rejected because a row's label association is ambiguous;
    /// all its rows keep their text output.
    Ambiguous(Vec<usize>),
    None,
}

/// The table grown from a data row.
fn region(
    glyphs: &[Glyph],
    rows: &[Row],
    taken: &[bool],
    seed: usize,
    ctx: &mut Context<'_>,
) -> Result<Region, Error> {
    let em = rows[seed].em;
    let close = |a: usize, b: usize, limit: f64| rows[a].y - rows[b].y <= em * limit;
    // Body rows below the seed: data, partial rows and short labels, with at
    // most a blank line between them. Labels must be followed by data.
    let mut body = vec![seed];
    let mut end = seed + 1;
    while end < rows.len()
        && !taken[end]
        && close(*body.last().unwrap(), end, ROW_GAP)
        && (rows[end].valued() || rows[end].label())
    {
        ctx.node()?;
        body.push(end);
        end += 1;
    }
    while body.last().is_some_and(|&r| !rows[r].valued()) {
        body.pop();
    }
    let data: Vec<&Row> = body
        .iter()
        .map(|&r| &rows[r])
        .filter(|r| r.data())
        .collect();
    if data.len() < 3 {
        return Ok(Region::None);
    }
    let columns = Columns::new(&data, em);
    let ncols = columns.spans.len();
    if ncols < 3 {
        return Ok(Region::None);
    }
    // Leading group labels sit in the label column only.
    let mut top = seed;
    while top > 0
        && !taken[top - 1]
        && close(top - 1, top, ROW_GAP)
        && rows[top - 1].label()
        && rows[top - 1]
            .parts
            .iter()
            .all(|p| p.right < columns.spans[1].0)
    {
        top -= 1;
        body.insert(0, top);
    }

    // Body cells. A row without values directly under a row's label, and not
    // outdented from it, is that label wrapping onto a second line.
    //
    // Label columns before the first value column can nest (Measure, then
    // Position, then Treatment). A fragment in an outer label column with
    // the deeper label columns empty on its row, left-aligned under that
    // column's label in the row above, continues that label even when the
    // row's other cells hold the next row's values ("Systolic BP" /
    // "(mmHg)" beside "End of treatment") when it reads as wrapped text,
    // starting in lower case or with an opening bracket. Otherwise the row
    // could equally be a new group, and the region is left as text.
    let values_in = |c: usize| {
        let parts = data
            .iter()
            .flat_map(|r| r.parts.iter())
            .filter(|p| columns.of(p) == c);
        let (n, v) = parts.fold((0, 0), |(n, v), p| (n + 1, v + usize::from(p.value)));
        n > 0 && v * 10 >= n * 6
    };
    let labels = (1..ncols).find(|&c| values_in(c)).unwrap_or(ncols);
    let mut grid: Vec<Vec<Vec<usize>>> = Vec::new();
    let mut kinds: Vec<&Row> = Vec::new();
    let mut collisions = 0;
    let mut previous: Option<usize> = None;
    for &r in &body {
        ctx.node()?;
        let row = &rows[r];
        let placed: Vec<_> = row.parts.iter().map(|p| (columns.of(p), p)).collect();
        let deeper = |c: usize, parts: &[(usize, &Fragment)]| {
            parts.iter().any(|(d, _)| *d > c && *d < labels)
        };
        // Outer labels under the label above, with blank deeper labels: a
        // continuation if it reads as wrapped text, otherwise ambiguous.
        let mut continues = Vec::with_capacity(placed.len());
        for &(c, f) in &placed {
            let under = previous.is_some_and(|p| {
                let above: Vec<_> = rows[p].parts.iter().map(|q| (columns.of(q), q)).collect();
                c + 1 < labels
                    && !deeper(c, &placed)
                    && deeper(c, &above)
                    && close(p, r, WRAP_GAP)
                    && above
                        .iter()
                        .any(|&(d, q)| d == c && !q.value && (f.left - q.left).abs() <= em * 0.5)
            });
            if under && row.valued() && !continuation(&f.text) {
                // A wrapped label ("Systolic Blood" / "Pressure") and a new
                // group ("Safety" over a blank detail cell) look the same;
                // publish neither reading as a table.
                return Ok(Region::Ambiguous(body.clone()));
            }
            continues.push(under && continuation(&f.text));
        }
        let wraps = !row.valued()
            && previous.is_some_and(|p| {
                rows[p].valued()
                    && close(p, r, WRAP_GAP)
                    && placed.iter().all(|(c, f)| {
                        rows[p]
                            .parts
                            .iter()
                            .find(|q| columns.of(q) == *c)
                            .is_some_and(|q| !q.value && f.left >= q.left - em * 0.5)
                    })
            });
        if !wraps {
            grid.push(vec![Vec::new(); ncols]);
            kinds.push(row);
        }
        let last = grid.len() - 1;
        let mut seen = vec![false; ncols];
        for ((c, f), continued) in placed.into_iter().zip(continues) {
            if continued && !wraps && last > 0 {
                grid[last - 1][c].extend(&f.ids);
                continue;
            }
            if seen[c] && row.data() {
                collisions += 1;
            }
            seen[c] = true;
            grid[last][c].extend(&f.ids);
        }
        previous = Some(r);
    }
    // A column model that does not fit its own data rows is not a table.
    if collisions * 5 > data.len() {
        return Ok(Region::None);
    }
    // At least two columns right of the labels hold values in most rows.
    let mut value_columns = 0;
    for c in 0..ncols {
        let mut filled = 0;
        let mut values = 0;
        for (cells, row) in grid.iter().zip(&kinds) {
            if cells[c].is_empty() {
                continue;
            }
            filled += 1;
            if row.parts.iter().any(|p| p.value && columns.of(p) == c) {
                values += 1;
            }
        }
        if c > 0 && filled >= 2 && values * 10 >= filled * 6 {
            value_columns += 1;
        }
    }
    if value_columns < 2 {
        return Ok(Region::None);
    }

    let mut header = headings(rows, taken, top, &columns, em, ctx)?;
    // On a page that continues a table, the outer label column can be blank
    // all the way down ("Parameter (unit)" continued from the page before),
    // leaving its heading over no column. Headings that read with that column
    // restored head an empty first column.
    let mut ncols = ncols;
    if header.is_none() {
        if let Some(span) = blank_label_column(rows, taken, top, &columns, em) {
            let restored = Columns {
                spans: std::iter::once(span)
                    .chain(columns.spans.iter().copied())
                    .collect(),
            };
            let found = headings(rows, taken, top, &restored, em, ctx)?;
            if found.as_ref().is_some_and(|(out, _)| {
                out.iter()
                    .any(|row| row.first().is_some_and(|(_, _, parts)| !parts.is_empty()))
            }) {
                header = found;
                ncols += 1;
                for cells in &mut grid {
                    cells.insert(0, Vec::new());
                }
            }
        }
    }
    if header.is_none() && data.len() < 4 {
        return Ok(Region::None);
    }
    let (header_rows, header_lines) = header.unwrap_or_default();
    let headed = header_rows.len();
    let total = headed + grid.len();
    if total
        .checked_mul(ncols)
        .is_none_or(|cells| cells > ctx.options.limits.max_table_cells)
    {
        return Err(Error::Limit("max_table_cells"));
    }
    let mut out = Vec::with_capacity(total);
    for row in &header_rows {
        let mut cells = Vec::new();
        for (column, span, ids) in row {
            ctx.cell()?;
            let mut cell = Cell::plain(heading_text(rows, ids), *column);
            cell.col_span = *span as u32;
            cells.push(cell);
        }
        out.push(cells);
    }
    for row in grid {
        let mut cells = Vec::with_capacity(ncols);
        for (c, ids) in row.into_iter().enumerate() {
            ctx.cell()?;
            let glyphs: Vec<Glyph> = ids.iter().map(|&i| glyphs[i].clone()).collect();
            let text = if glyphs.is_empty() {
                String::new()
            } else {
                layout::text(glyphs, ctx)?
            };
            cells.push(Cell::plain(text, c));
        }
        out.push(cells);
    }
    let mut members = body;
    members.extend(header_lines);
    let all: Vec<&Glyph> = members
        .iter()
        .flat_map(|&r| rows[r].ids.iter().map(|&i| &glyphs[i]))
        .collect();
    let table = Table {
        left: all.iter().map(|g| g.x).fold(f64::INFINITY, f64::min),
        right: all.iter().map(|g| g.end).fold(f64::NEG_INFINITY, f64::max),
        top: all.iter().map(|g| g.y).fold(f64::NEG_INFINITY, f64::max) + em,
        bottom: all.iter().map(|g| g.y).fold(f64::INFINITY, f64::min) - em * 0.3,
        em,
        header_rows: headed,
        rows: out,
    };
    Ok(Region::Table(table, members))
}

/// A fragment of the row list: (row, fragment index).
type Part = (usize, usize);
/// First and last column a heading covers.
type Range = (usize, usize);
/// Header cells as (first column, span, fragments top to bottom).
type HeaderRow = Vec<(usize, usize, Vec<Part>)>;
/// Header rows and the lines they use.
type Header = (Vec<HeaderRow>, Vec<usize>);
/// A heading line: its row, whether a heading spans columns, and each
/// heading fragment's index with its range.
type HeadingLine = (usize, bool, Vec<(usize, Range)>);

fn heading_text(rows: &[Row], parts: &[Part]) -> String {
    parts
        .iter()
        .map(|&(r, p)| rows[r].parts[p].text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// The extent of headings left of the body's first column, on the heading
/// lines above it that also hold headings over the body's columns: the
/// heading of a label column left blank on this page. `None` without one.
fn blank_label_column(
    rows: &[Row],
    taken: &[bool],
    top: usize,
    columns: &Columns,
    em: f64,
) -> Option<(f64, f64)> {
    let edge = columns.spans[0].0 - em;
    let mut span: Option<(f64, f64)> = None;
    let mut below = top;
    for _ in 0..HEADER_LINES {
        if below == 0 {
            break;
        }
        let r = below - 1;
        let limit = if below == top { ROW_GAP } else { HEADER_GAP };
        if taken[r] || rows[r].y - rows[below].y > em * limit {
            break;
        }
        let parts: Vec<&Fragment> = rows[r].parts.iter().filter(|p| !p.rule()).collect();
        // Lines of character-drawn rules are passed over, as by the headings.
        if parts.is_empty() {
            below = r;
            continue;
        }
        let (outside, over): (Vec<&Fragment>, Vec<&Fragment>) =
            parts.into_iter().partition(|p| p.right < edge);
        // A line of values, or with nothing over the columns, ends the headings.
        if over.is_empty() || outside.iter().chain(&over).any(|p| p.value) {
            break;
        }
        for p in outside {
            let (left, right) = span.unwrap_or((p.left, p.right));
            span = Some((left.min(p.left), right.max(p.right)));
        }
        below = r;
    }
    span
}

/// Column headings stacked directly above the table: lines without values
/// whose fragments each sit over a column. Consecutive lines of single-column
/// headings fold into one row ("Xanomeline / Low Dose / (N=xxx)"); a line
/// with a heading over several columns forms its own row with spans. Returns
/// the header rows and the lines they use, or `None` unless at least half the
/// columns get a heading.
fn headings(
    rows: &[Row],
    taken: &[bool],
    top: usize,
    columns: &Columns,
    em: f64,
    ctx: &mut Context<'_>,
) -> Result<Option<Header>, Error> {
    let ncols = columns.spans.len();
    // From the lowest line upward.
    let mut found: Vec<HeadingLine> = Vec::new();
    // Character-drawn rules passed on the way, and the rules directly below
    // the line being examined: they underline its headings.
    let mut rules = Vec::new();
    let mut underlines: Vec<&Fragment> = Vec::new();
    let mut below = top;
    while below > 0 && found.len() < HEADER_LINES {
        ctx.node()?;
        let r = below - 1;
        let row = &rows[r];
        let limit = if found.is_empty() {
            ROW_GAP
        } else {
            HEADER_GAP
        };
        if taken[r] || rows[r].y - rows[below].y > em * limit {
            break;
        }
        // Rules over two or more columns are drawing, not headings; a shorter
        // run of rule characters is cell text ("---" for not applicable). A
        // line of drawing only is passed over; drawing beside headings (an
        // underline set on the same baseline as a lower heading) only
        // underlines the line above.
        let drawing = |p: &Fragment| p.rule() && columns.covered(p, em).is_some_and(|(a, b)| b > a);
        let ink: Vec<usize> = (0..row.parts.len())
            .filter(|&p| !drawing(&row.parts[p]))
            .collect();
        if ink.is_empty() {
            if rules.len() == HEADER_RULES {
                break;
            }
            rules.push(r);
            // A rule over the label column above the headings is the
            // table's top border: a line above it is a title.
            if !found.is_empty()
                && row
                    .parts
                    .iter()
                    .any(|p| columns.covered(p, em).is_some_and(|(a, _)| a == 0))
            {
                break;
            }
            underlines = row.parts.iter().collect();
            below = r;
            continue;
        }
        let under = std::mem::take(&mut underlines);
        let parts: Vec<&Fragment> = ink.iter().map(|&p| &row.parts[p]).collect();
        if parts.iter().any(|p| p.value || p.words > HEADER_WORDS) {
            break;
        }
        let Some(mut ranges) = parts
            .iter()
            .map(|p| columns.covered(p, em))
            .collect::<Option<Vec<_>>>()
        else {
            break;
        };
        // Headings of one line must not claim the same column.
        if ranges.windows(2).any(|w| w[1].0 <= w[0].1) {
            break;
        }
        // A heading directly under a heading on the line above continues it
        // ("Time" under "Planned Relative"); only a top line can span.
        let stacked: Vec<bool> = parts
            .iter()
            .map(|p| {
                r > 0
                    && !taken[r - 1]
                    && rows[r - 1].y - row.y <= em * HEADER_GAP
                    && rows[r - 1]
                        .parts
                        .iter()
                        .any(|q| !drawing(q) && q.left < p.right && p.left < q.right)
            })
            .collect();
        let covered = ranges.clone();
        columns.centre(&parts, &stacked, &mut ranges, em);
        // The only heading over a rule that spans value columns heads those
        // columns: the rule is drawn under exactly the group it names.
        let mut placed = vec![false; parts.len()];
        for rule in under {
            let inside: Vec<usize> = (0..parts.len())
                .filter(|&k| rule.left <= parts[k].left && parts[k].right <= rule.right)
                .collect();
            if let ([k], Some((a, b))) = (&inside[..], columns.covered(rule, em)) {
                if a > 0 && b > a {
                    ranges[*k] = (a, b);
                    placed[*k] = true;
                }
            }
        }
        // Two left-aligned headings run together across a single space read
        // as one fragment over two columns. Evidence is a column edge at one
        // of its later words: where a heading on the line below starts (the
        // body's columns, below the lowest heading line), with a heading on
        // the line above starting there too or the fragment not centred over
        // its columns as a group heading is; or where headings on both lines
        // above start. Such a line is left as text. A heading that is not
        // centred and starts at an edge below is the first line of a wrapped
        // heading: it keeps the columns it covers rather than widening.
        // Headings placed by an underline are exempt.
        let lower: Vec<f64> = match found.last() {
            Some((lower, _, below_parts)) => below_parts
                .iter()
                .map(|&(p, _)| rows[*lower].parts[p].left)
                .collect(),
            None => columns.spans.iter().map(|&(left, _)| left).collect(),
        };
        let above = |line: usize, under: usize| {
            (line < under && !taken[line] && rows[line].y - rows[under].y <= em * HEADER_GAP)
                .then(|| {
                    rows[line]
                        .parts
                        .iter()
                        .filter(|u| !drawing(u))
                        .map(|u| u.left)
                })
                .into_iter()
                .flatten()
                .collect::<Vec<f64>>()
        };
        let upper = if r > 0 { above(r - 1, r) } else { Vec::new() };
        let upper2 = if r > 1 && !upper.is_empty() {
            above(r - 2, r - 1)
        } else {
            Vec::new()
        };
        let at = |x: f64, edges: &[f64]| edges.iter().any(|e| (e - x).abs() <= em * 0.5);
        let mut joined = false;
        for (k, p) in parts.iter().enumerate() {
            if placed[k] {
                continue;
            }
            let centred = ((p.left + p.right) / 2. - columns.middle(ranges[k])).abs() <= em;
            if p.starts.iter().any(|&s| {
                (at(s, &lower) && (!centred || at(s, &upper))) || (at(s, &upper) && at(s, &upper2))
            }) {
                joined = true;
                break;
            }
            if !centred && at(p.left, &lower) {
                ranges[k] = covered[k];
            }
        }
        if joined {
            break;
        }
        if ranges.windows(2).any(|w| w[1].0 <= w[0].1) {
            break;
        }
        underlines = row.parts.iter().filter(|p| drawing(p)).collect();
        let spanning = ranges.iter().any(|(a, b)| b > a);
        // A line over the label column only is a title or caption, not a
        // heading stacked on the others; so is a single centred heading over
        // the label column and others.
        if ranges.iter().all(|&(_, b)| b == 0)
            || (spanning && ranges.len() == 1 && ranges[0].0 == 0)
        {
            break;
        }
        found.push((r, spanning, ink.into_iter().zip(ranges).collect()));
        below = r;
    }
    if found.is_empty() {
        return Ok(None);
    }
    found.reverse();
    let mut out: Vec<HeaderRow> = Vec::new();
    let mut lines = Vec::new();
    let mut i = 0;
    while i < found.len() {
        let spanning = found[i].1;
        let mut j = i;
        let mut parts: Vec<(usize, usize, (usize, usize))> = Vec::new();
        while j < found.len() && found[j].1 == spanning {
            let (r, _, ranges) = &found[j];
            for &(p, range) in ranges {
                parts.push((*r, p, range));
            }
            lines.push(*r);
            j += 1;
        }
        // Group headings whose column ranges overlap; lines stay top-down.
        let mut groups: Vec<(usize, usize, Vec<Part>)> = Vec::new();
        parts.sort_by_key(|&(r, p, (a, _))| (a, r, p));
        for (r, p, (a, b)) in parts {
            match groups.last_mut() {
                Some(g) if a <= g.1 => {
                    g.1 = g.1.max(b);
                    g.2.push((r, p));
                }
                _ => groups.push((a, b, vec![(r, p)])),
            }
        }
        let mut row: HeaderRow = Vec::new();
        let mut column = 0;
        for (a, b, mut parts) in groups {
            parts.sort();
            while column < a {
                row.push((column, 1, Vec::new()));
                column += 1;
            }
            row.push((a, b - a + 1, parts));
            column = b + 1;
        }
        while column < ncols {
            row.push((column, 1, Vec::new()));
            column += 1;
        }
        out.push(row);
        i = j;
    }
    let mut covered = vec![false; ncols];
    for row in &out {
        for (column, span, parts) in row {
            if !parts.is_empty() {
                covered[*column..column + span].fill(true);
            }
        }
    }
    if covered.iter().filter(|&&c| c).count() * 2 < ncols {
        return Ok(None);
    }
    lines.extend(rules);
    Ok(Some((out, lines)))
}
