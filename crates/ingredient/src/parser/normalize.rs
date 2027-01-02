//! Text-artifact normalization with occurrence-level source mappings.
//!
//! Only typography and extraction artifacts belong here: whitespace, list
//! bullets, footnote glyphs, doubled parenthetical wrappers, rendered
//! baker's-percentage table columns, and EPUB-glued mixed fractions. Optionality,
//! references, quantity qualifiers and other ingredient meaning are resolved
//! from source-bearing parser structure.

use core::range::Range;
use std::borrow::Cow;

use crate::parser::token::matching_close_paren;

mod extraction;
pub(crate) use extraction::is_table_header_line;

/// A circled-number glyph (①②③ …) used as a footnote/technique-note marker in
/// some cookbooks (e.g. Claire Saffitz's *Dessert Person*). They're not part of
/// the ingredient, so they're stripped during normalization rather than leaking
/// into the name or modifier.
fn is_footnote_marker(c: char) -> bool {
    matches!(c,
        '\u{2460}'..='\u{2473}'   // ① .. ⑳  circled 1–20
        | '\u{2474}'..='\u{2487}' // ⑴ .. ⒈  parenthesized / full-stop digits
        | '\u{2488}'..='\u{249B}'
        | '\u{24EA}'              // ⓪ circled zero
        | '\u{24F5}'..='\u{24FF}' // double-circled / negative-circled digits
        | '\u{2776}'..='\u{2793}' // dingbat negative/sans-serif circled digits
    )
}

/// Edits removing every redundant wrapper layer in `input`, in ascending byte
/// order. Each top-level span is peeled while its trimmed inner text is itself
/// one balanced parenthetical.
fn doubled_paren_edits(input: &str) -> Vec<Edit> {
    let mut edits = Vec::new();
    for span in crate::parser::paren::spans(input) {
        let (open, close) = (span.range.start, span.range.end - 1);
        // Peel inner layers from the outside in.
        let mut inner_start = open + 1;
        let mut inner_end = close;
        loop {
            let inner = &input[inner_start..inner_end];
            let leading = inner.len() - inner.trim_start().len();
            let trimmed = inner.trim();
            if trimmed.is_empty() || !trimmed.starts_with('(') {
                break;
            }
            // The layer is redundant only when its `(` closes at the inner's
            // last non-whitespace character.
            if matching_close_paren(trimmed) != Some(trimmed.len() - 1) {
                break;
            }
            let layer_open = inner_start + leading;
            let layer_close = layer_open + trimmed.len() - 1;
            edits.push(delete(layer_open..layer_open + 1));
            edits.push(delete(layer_close..layer_close + 1));
            inner_start = layer_open + 1;
            inner_end = layer_close;
        }
    }
    // Peeling emits each layer's `)` before the next layer's `(`; the edit
    // appliers walk a monotonic cursor, so restore byte order.
    edits.sort_by_key(|edit| edit.range.start);
    edits
}

type Rewrite = fn(&str) -> Cow<'_, str>;

crate::define_stage_pipeline! {
    enum RewriteId,
    struct RewriteEntry,
    const REWRITES: &[RewriteEntry],
    type Rewrite = Rewrite,
    trace: pub(crate) REWRITE_TRACE_NAMES,
    (Nbsp, "strip_nbsp", |s| rewrite_text(RewriteId::Nbsp, s)),
    (
        LeadingBullet,
        "strip_leading_bullet",
        |s| rewrite_text(RewriteId::LeadingBullet, s)
    ),
    (
        CollapseDoubledParens,
        "collapse_doubled_parens",
        |s| rewrite_text(RewriteId::CollapseDoubledParens, s)
    ),
    (
        FootnoteMarkers,
        "strip_footnote_markers",
        |s| rewrite_text(RewriteId::FootnoteMarkers, s)
    ),
    (
        TrailingFootnoteMarkers,
        "strip_trailing_footnote_markers",
        |s| rewrite_text(RewriteId::TrailingFootnoteMarkers, s)
    ),
    (
        BakersPercentColumns,
        "strip_bakers_percent_columns",
        |s| rewrite_text(RewriteId::BakersPercentColumns, s)
    ),
    (
        GluedMixedFractions,
        "unglue_mixed_fractions",
        |s| rewrite_text(RewriteId::GluedMixedFractions, s)
    ),
}

/// Apply one rewrite to the accumulator, preserving its owned-ness: a borrowed
/// result means the rewrite changed nothing, so the accumulator is kept as-is
/// (no allocation on the common path). When tracing, a rewrite that *did* change
/// the line emits a before→after node so `--explain` shows which rewrite fired.
fn apply_rewrite<'a>(acc: Cow<'a, str>, rewrite: &RewriteEntry) -> Cow<'a, str> {
    let RewriteEntry { run, .. } = *rewrite;
    match run(acc.as_ref()) {
        Cow::Owned(rewritten) => {
            crate::trace::trace_on_change(
                crate::trace::Stage::Normalize,
                rewrite.id().as_str(),
                acc.as_ref(),
                &rewritten,
                true,
            );
            Cow::Owned(rewritten)
        }
        Cow::Borrowed(_) => acc,
    }
}

/// Run all pre-parse rewrites on a raw ingredient line, then collapse any
/// trailing/doubled whitespace a rewrite may have left behind.
pub(crate) fn normalize_input(input: &str) -> Cow<'_, str> {
    let mut normalized = Cow::Borrowed(input);
    for rewrite in REWRITES {
        normalized = apply_rewrite(normalized, rewrite);
    }

    if needs_whitespace_collapse(&normalized) {
        Cow::Owned(replace_edits(&normalized, &whitespace_edits(&normalized)).into_owned())
    } else {
        normalized
    }
}

/// Collapse runs of whitespace to single spaces and trim. Shared with the
/// post-parse name cleanup in the refine phase.
pub(super) fn collapse_whitespace(input: &str) -> String {
    // Write words straight into a pre-sized buffer; the old
    // `split_whitespace().collect::<Vec<_>>().join(" ")` allocated a throwaway Vec
    // on every parse (this runs in both normalize and the refine name cleanup).
    let mut out = String::with_capacity(input.len());
    for word in input.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// One occurrence-specific replacement. Ranges refer to the text immediately
/// before this rewrite, never to a later parser result.
#[derive(Debug)]
struct Edit {
    range: Range<usize>,
    replacement: String,
}

fn delete(range: impl Into<Range<usize>>) -> Edit {
    Edit {
        range: range.into(),
        replacement: String::new(),
    }
}

fn deletions(regex: &regex::Regex, input: &str) -> Vec<Edit> {
    regex
        .find_iter(input)
        .map(|found| delete(found.range()))
        .collect()
}

/// These occurrence edits are the single implementation for both the plain
/// text and provenance-aware paths. Captured text is left in place; only the
/// actual changed region is replaced or deleted.
fn rewrite_edits(id: RewriteId, input: &str) -> Vec<Edit> {
    match id {
        // Replace non-breaking spaces (PDF/EPUB text) with ASCII spaces.
        RewriteId::Nbsp => input
            .char_indices()
            .filter(|&(_, c)| c == '\u{a0}')
            .map(|(start, c)| Edit {
                range: Range {
                    start,
                    end: start + c.len_utf8(),
                },
                replacement: " ".to_string(),
            })
            .collect(),
        // Drop circled-digit footnote markers (e.g. "rye flour ①" → "rye flour ").
        RewriteId::FootnoteMarkers => input
            .char_indices()
            .filter(|&(_, c)| is_footnote_marker(c))
            .map(|(start, c)| delete(start..start + c.len_utf8()))
            .collect(),
        // Strip leading list-bullet glyphs followed by whitespace.
        RewriteId::LeadingBullet => {
            crate::lazy_regex!(
                LEADING_BULLET,
                r"^\s*[-\u{2013}\u{2014}\u{2022}\u{00B7}\u{2219}*]\s+"
            );
            deletions(&LEADING_BULLET, input)
        }
        // Strip trailing ASCII asterisk/dagger footnote markers (Unicode circled
        // markers are handled by `RewriteId::FootnoteMarkers`).
        RewriteId::TrailingFootnoteMarkers => {
            crate::lazy_regex!(TRAILING_MARK, r"\s*[*\u{2020}\u{2021}]+\s*$");
            deletions(&TRAILING_MARK, input)
        }
        // Collapse redundant outer paren layers wrapping a whole parenthetical.
        RewriteId::CollapseDoubledParens => doubled_paren_edits(input),
        // Drop trailing pipe-delimited baker's-percentage table columns.
        RewriteId::BakersPercentColumns => extraction::bakers_percent_column_edits(input),
        // Separate a whole number glued onto a fraction by flattened EPUB markup.
        RewriteId::GluedMixedFractions => extraction::glued_fraction_edits(input),
    }
}

fn replace_edits<'a>(input: &'a str, edits: &[Edit]) -> Cow<'a, str> {
    if edits.is_empty() {
        return Cow::Borrowed(input);
    }
    let mut output = String::with_capacity(input.len());
    let mut cursor = 0;
    for edit in edits {
        output.push_str(&input[cursor..edit.range.start]);
        output.push_str(&edit.replacement);
        cursor = edit.range.end;
    }
    output.push_str(&input[cursor..]);
    Cow::Owned(output)
}

fn rewrite_text(id: RewriteId, input: &str) -> Cow<'_, str> {
    replace_edits(input, &rewrite_edits(id, input))
}

/// Normalized parser input with authored origins for every output byte. Bytes
/// belonging to one UTF-8 character share its complete authored character range;
/// rewritten bytes own the explicit replaced occurrence. Deleted text has no
/// surviving origin. Construct this only when source observation is requested.
pub(super) struct NormalizedSource<'a> {
    pub text: Cow<'a, str>,
    origins: Vec<Range<usize>>,
}

impl NormalizedSource<'_> {
    /// Project a normalized byte range into ordered, disjoint authored ranges.
    /// Adjacent surviving characters coalesce; deleted gaps never do.
    pub fn project(&self, range: impl Into<Range<usize>>) -> Vec<Range<usize>> {
        let mut output: Vec<Range<usize>> = Vec::new();
        for &origin in self.origins.get(range.into()).unwrap_or_default() {
            if let Some(last) = output.last_mut()
                && origin.start <= last.end
            {
                last.end = last.end.max(origin.end);
            } else {
                output.push(origin);
            }
        }
        output
    }

    fn apply(&mut self, edits: &[Edit]) {
        if edits.is_empty() {
            return;
        }
        let rewritten = replace_edits(&self.text, edits).into_owned();
        let mut origins = Vec::with_capacity(rewritten.len());
        let mut cursor = 0;
        for edit in edits {
            origins.extend_from_slice(&self.origins[cursor..edit.range.start]);
            // A literal replacement is attributed to precisely the occurrence
            // it replaces. No token lookup or output alignment is involved.
            let projected = self.project(edit.range);
            // A collapsed whitespace slot represents the first surviving
            // whitespace occurrence, never a bounding span across deleted text.
            if let Some(&first) = projected.first() {
                origins.extend(std::iter::repeat_n(first, edit.replacement.len()));
            }
            cursor = edit.range.end;
        }
        origins.extend_from_slice(&self.origins[cursor..]);
        self.text = Cow::Owned(rewritten);
        self.origins = origins;
    }
}

fn whitespace_edits(input: &str) -> Vec<Edit> {
    crate::lazy_regex!(WHITESPACE, r"\s+");
    WHITESPACE
        .find_iter(input)
        .filter_map(|found| {
            let replacement = if found.start() == 0 || found.end() == input.len() {
                ""
            } else {
                " "
            };
            (found.as_str() != replacement).then(|| Edit {
                range: found.range().into(),
                replacement: replacement.to_string(),
            })
        })
        .collect()
}

fn needs_whitespace_collapse(input: &str) -> bool {
    input.chars().any(|c| c.is_whitespace() && c != ' ')
        || input.as_bytes().array_windows().any(|w| w == b"  ")
        || input.starts_with(' ')
        || input.ends_with(' ')
}

/// Run the same lexical edits as the ordinary path, retaining authored origins.
pub(super) fn normalize_source(input: &str) -> NormalizedSource<'_> {
    let mut source = NormalizedSource {
        text: Cow::Borrowed(input),
        origins: input
            .char_indices()
            .flat_map(|(start, c)| {
                std::iter::repeat_n(
                    Range {
                        start,
                        end: start + c.len_utf8(),
                    },
                    c.len_utf8(),
                )
            })
            .collect(),
    };
    for rewrite in REWRITES {
        let edits = rewrite_edits(rewrite.id(), &source.text);
        if !edits.is_empty() {
            let before = source.text.to_string();
            source.apply(&edits);
            crate::trace::trace_on_change(
                crate::trace::Stage::Normalize,
                rewrite.id().as_str(),
                &before,
                &source.text,
                true,
            );
        }
    }
    if needs_whitespace_collapse(&source.text) {
        source.apply(&whitespace_edits(&source.text));
    }
    source
}

#[cfg(test)]
mod tests;
