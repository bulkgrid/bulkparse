//! Superscripts and subscripts. A footnote marker, ordinal suffix or chemical
//! subscript is set smaller and off the baseline of the word it belongs to, so
//! line grouping read it as a separate line printed before that word
//! (`15⁷ ± 2` became "7 / 15 / ± 2"). Before tables and lines are built, each
//! short run of small raised or lowered glyphs directly beside a larger glyph
//! is moved onto that glyph's baseline. Its text becomes the Unicode
//! superscript or subscript form where one exists; other symbols keep their
//! own form, and an ordinal suffix after a digit stays plain (`1st`).
use super::positioned::Glyph;

/// Longest marker run, in non-space characters (`4,5,6`, `TM`, `***`).
const MAX_RUN: usize = 6;
/// A script is at most this fraction of its base glyph's size.
const MAX_SIZE: f64 = 0.85;

pub(super) fn attach(glyphs: &mut [Glyph]) {
    let mut ink: Vec<usize> = (0..glyphs.len())
        .filter(|&i| glyphs[i].rotation == 0 && !glyphs[i].text.trim().is_empty())
        .collect();
    ink.sort_by(|&a, &b| glyphs[a].y.total_cmp(&glyphs[b].y));
    let runs = runs(glyphs, &ink);
    // Every attachment is decided on the original geometry and applied at the
    // end, so moving one marker never changes the decision for another (a
    // subscript and a superscript on one glyph, `rₜᵖ`).
    let mut found: Vec<Option<(usize, Kind)>> =
        runs.iter().map(|run| base_of(glyphs, &ink, run)).collect();
    // A marker directly beside an attached marker, and off the same base,
    // chains onto that base (`Total*ᵃ`).
    let mut changed = true;
    while changed {
        changed = false;
        for k in 0..runs.len() {
            if found[k].is_some() {
                continue;
            }
            let (first, last) = (&glyphs[runs[k][0]], &glyphs[*runs[k].last().unwrap()]);
            let chained = (0..runs.len()).find_map(|j| {
                let (b, _) = found[j]?;
                let g = &glyphs[b];
                let (a_first, a_last) = (&glyphs[runs[j][0]], &glyphs[*runs[j].last().unwrap()]);
                let near = |gap: f64| gap >= -0.15 * g.em && gap <= 0.5 * g.em;
                (near(first.x - a_last.end) || near(a_first.x - last.end))
                    .then(|| offset(first.y - g.y, g.em).map(|kind| (b, kind)))
                    .flatten()
            });
            // Chained runs meet the same size limit as direct ones: a
            // full-size ")." beside an index is text, not a script.
            let small = chained.is_some_and(|(b, _)| first.em <= glyphs[b].em * MAX_SIZE);
            if small && short(glyphs, &runs[k]) {
                found[k] = chained;
                changed = true;
            }
        }
    }
    for (run, found) in runs.iter().zip(found) {
        let Some((b, kind)) = found else {
            continue;
        };
        let (base_y, base_text) = (glyphs[b].y, glyphs[b].text.clone());
        let text: String = run.iter().map(|&i| glyphs[i].text.as_str()).collect();
        let script = |c: char| match kind {
            Kind::Super => superscript(c),
            Kind::Sub => subscript(c),
        };
        let ordinal = kind == Kind::Super
            && ["st", "nd", "rd", "th"].contains(&text.trim())
            && base_text.ends_with(|c: char| c.is_ascii_digit());
        // Convert only when every letter and digit has a script form, so a
        // marker is never half converted ("Pₒuₜ"); otherwise it stays plain,
        // still in its place.
        let convert = !ordinal
            && text
                .chars()
                .filter(|c| c.is_alphanumeric())
                .all(|c| script(c) != c);
        for &i in run {
            let g = &mut glyphs[i];
            g.y = base_y;
            if convert {
                g.text = g.text.chars().map(script).collect();
            }
        }
    }
}

fn short(glyphs: &[Glyph], run: &[usize]) -> bool {
    run.iter()
        .map(|&i| {
            glyphs[i]
                .text
                .chars()
                .filter(|c| !c.is_whitespace())
                .count()
        })
        .sum::<usize>()
        <= MAX_RUN
}

/// The glyph a run is a script of, and which kind, if any.
fn base_of(glyphs: &[Glyph], ink: &[usize], run: &[usize]) -> Option<(usize, Kind)> {
    if !short(glyphs, run) {
        return None;
    }
    let first = &glyphs[run[0]];
    let last = &glyphs[*run.last().unwrap()];
    let (em, y) = (first.em, first.y);
    // Candidate bases lie within a few base sizes vertically.
    let low = ink.partition_point(|&i| glyphs[i].y < y - em * 3.);
    let high = ink.partition_point(|&i| glyphs[i].y <= y + em * 3.);
    let mut base: Option<(u8, usize, Kind)> = None;
    for &b in &ink[low..high] {
        if run.contains(&b) {
            continue;
        }
        let g = &glyphs[b];
        if em > g.em * MAX_SIZE {
            continue;
        }
        let Some(kind) = offset(y - g.y, g.em) else {
            continue;
        };
        // A script belongs to a letter or digit, or (superscripts only) to a
        // symbol that ends a word or stands as a mark of its own: "test*$",
        // "equilibrium?¹²", "PD-L1–ᵃ", "●%". An operator standing apart is
        // never a base: a fraction's small raised numerator after "−" or "="
        // is not an exponent, and nothing carries a subscript but a letter
        // or digit ("p,₃").
        let alphanumeric = g.text.chars().any(char::is_alphanumeric);
        let operator = g
            .text
            .chars()
            .all(|c| "+-−–—=<>×÷/±≤≥~^|([{∗·⋅∙".contains(c));
        let ends_word = || {
            ink[low..high].iter().any(|&h| {
                let o = &glyphs[h];
                h != b
                    && (o.y - g.y).abs() <= g.em * 0.1
                    && (o.end - g.x).abs() <= g.em * 0.15
                    && o.text.chars().any(char::is_alphanumeric)
            })
        };
        if !(alphanumeric || (kind == Kind::Super && (!operator || ends_word()))) {
            continue;
        }
        let after = first.x - g.end;
        let before = g.x - last.end;
        let near = |gap: f64| gap >= -0.15 * g.em && gap <= 0.5 * g.em;
        // A marker follows the end of a word or precedes its start, never
        // a glyph inside one ("lin⁷e"): the base must have no neighbour on
        // its own line on the marker's side.
        let beside = |edge: f64, ahead: bool| {
            ink[low..high].iter().any(|&h| {
                let o = &glyphs[h];
                h != b
                    && !run.contains(&h)
                    && (o.y - g.y).abs() <= g.em * 0.1
                    && if ahead {
                        o.x > edge - 0.15 * g.em && o.x <= edge + 0.3 * g.em
                    } else {
                        o.end < edge + 0.15 * g.em && o.end >= edge - 0.3 * g.em
                    }
            })
        };
        // Prefer the glyph the marker follows; a marker in front of a word
        // (a footnote definition) attaches to the word after it.
        // A symbol takes a marker after it ("test*$"), never one in front of
        // it: a raised term before "∗ 100%" is a numerator.
        let rank = if near(after) && !beside(g.end, true) {
            0
        } else if alphanumeric && near(before) && !beside(g.x, false) {
            1
        } else {
            continue;
        };
        if base.is_none_or(|(r, _, _)| rank < r) {
            base = Some((rank, b, kind));
        }
    }
    base.map(|(_, b, kind)| (b, kind))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Super,
    Sub,
}

/// Whether a baseline `rise` above (or below) a glyph of size `em` makes a
/// superscript or subscript of it.
fn offset(rise: f64, em: f64) -> Option<Kind> {
    if (0.15 * em..=0.7 * em).contains(&rise) {
        Some(Kind::Super)
    } else if (-0.45 * em..=-0.08 * em).contains(&rise) {
        Some(Kind::Sub)
    } else {
        None
    }
}

/// Runs of same-size glyphs on one baseline with at most a small space
/// between them, as candidate markers.
fn runs(glyphs: &[Glyph], ink: &[usize]) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < ink.len() {
        let y = glyphs[ink[start]].y;
        let mut end = start + 1;
        while end < ink.len() && glyphs[ink[end]].y - y <= glyphs[ink[start]].em * 0.1 {
            end += 1;
        }
        let mut band = ink[start..end].to_vec();
        band.sort_by(|&a, &b| glyphs[a].x.total_cmp(&glyphs[b].x));
        let mut run: Vec<usize> = Vec::new();
        for i in band {
            let joins = run.last().is_some_and(|&p| {
                let (p, g) = (&glyphs[p], &glyphs[i]);
                (p.em - g.em).abs() <= p.em * 0.05 && g.x - p.end <= p.em * 0.7
            });
            if !joins && !run.is_empty() {
                out.push(std::mem::take(&mut run));
            }
            run.push(i);
        }
        if !run.is_empty() {
            out.push(run);
        }
        start = end;
    }
    out
}

fn superscript(c: char) -> char {
    match c {
        '0' => '⁰',
        '1' => '¹',
        '2' => '²',
        '3' => '³',
        '4' => '⁴',
        '5' => '⁵',
        '6' => '⁶',
        '7' => '⁷',
        '8' => '⁸',
        '9' => '⁹',
        '+' => '⁺',
        '-' | '−' => '⁻',
        '=' => '⁼',
        '(' => '⁽',
        ')' => '⁾',
        'a' => 'ᵃ',
        'b' => 'ᵇ',
        'c' => 'ᶜ',
        'd' => 'ᵈ',
        'e' => 'ᵉ',
        'f' => 'ᶠ',
        'g' => 'ᵍ',
        'h' => 'ʰ',
        'i' => 'ⁱ',
        'j' => 'ʲ',
        'k' => 'ᵏ',
        'l' => 'ˡ',
        'm' => 'ᵐ',
        'n' => 'ⁿ',
        'o' => 'ᵒ',
        'p' => 'ᵖ',
        'r' => 'ʳ',
        's' => 'ˢ',
        't' => 'ᵗ',
        'u' => 'ᵘ',
        'v' => 'ᵛ',
        'w' => 'ʷ',
        'x' => 'ˣ',
        'y' => 'ʸ',
        'z' => 'ᶻ',
        other => other,
    }
}

fn subscript(c: char) -> char {
    match c {
        '0' => '₀',
        '1' => '₁',
        '2' => '₂',
        '3' => '₃',
        '4' => '₄',
        '5' => '₅',
        '6' => '₆',
        '7' => '₇',
        '8' => '₈',
        '9' => '₉',
        '+' => '₊',
        '-' | '−' => '₋',
        '=' => '₌',
        '(' => '₍',
        ')' => '₎',
        'a' => 'ₐ',
        'e' => 'ₑ',
        'h' => 'ₕ',
        'i' => 'ᵢ',
        'j' => 'ⱼ',
        'k' => 'ₖ',
        'l' => 'ₗ',
        'm' => 'ₘ',
        'n' => 'ₙ',
        'o' => 'ₒ',
        'p' => 'ₚ',
        'r' => 'ᵣ',
        's' => 'ₛ',
        't' => 'ₜ',
        'u' => 'ᵤ',
        'v' => 'ᵥ',
        'x' => 'ₓ',
        other => other,
    }
}
