//! The unit vocabulary as data, for callers that must recognize units outside
//! this crate's grammar (a SQL prefilter, a regex in another language) or that
//! branch on what kind of package a unit names.

use std::str::FromStr;

use super::core::{UNIT_MAPPINGS, singular};
use super::{MeasureKind, Unit};
use crate::parser::vocab::{MULTIPACK_INNER_UNITS, RETAIL_CONTAINER_UNITS};

/// Every spelling the amount grammar reads as a built-in unit of one of
/// `kinds`, including the plurals it accepts, longest first.
///
/// Derived from the parser's own unit table rather than transcribed, so a
/// spelling the parser learns reaches callers with no change on their side.
/// Each spelling is kept only if it survives a round trip: [`Unit::from_str`]
/// resolves it to the table's unit, and [`crate::parse_amount`] reads
/// `"1 <spelling>"` as exactly one of that unit. A plural (`-s`, or `-es` after a
/// sibilant) is emitted only when it round-trips to the same unit, never guessed,
/// and never for single letters or the `oz` family (`"ozs"` is not a spelling).
///
/// Longest-first ordering (ties alphabetical, so the output is stable) lets a
/// caller join the list into a regex alternation and get longest-match
/// (`"fl oz"` before `"oz"`). Some spellings carry regex metacharacters
/// (`"fl. oz."`), so escape each one before joining.
///
/// ```
/// use ingredient::unit::{MeasureKind, known_aliases_for_kinds};
///
/// let sizes = known_aliases_for_kinds(&[MeasureKind::Weight, MeasureKind::Volume]);
/// for spelling in ["fl oz", "ounces", "lbs", "litre", "tablespoons"] {
///     assert!(sizes.iter().any(|s| s == spelling), "{spelling}");
/// }
/// assert!(!sizes.iter().any(|s| s == "minute"));
/// let position = |s: &str| sizes.iter().position(|a| a == s);
/// assert!(position("fl oz") < position("oz"));
/// ```
pub fn known_aliases_for_kinds(kinds: &[MeasureKind]) -> Vec<String> {
    let parser = crate::default_parser();
    let round_trips = |spelling: &str, unit: &Unit| {
        Unit::from_str(spelling).is_ok_and(|parsed| parsed.normalize() == *unit)
            && parser
                .parse_amount(&format!("1 {spelling}"))
                .is_ok_and(|measures| match measures.as_slice() {
                    [measure] => measure.unit().normalize() == *unit && measure.value() == 1.0,
                    _ => false,
                })
    };

    let mut out: Vec<String> = Vec::new();
    for (alias, unit) in UNIT_MAPPINGS {
        if !kinds.contains(&unit.kind()) || !round_trips(alias, unit) {
            continue;
        }
        out.push((*alias).to_string());
        if let Some(plural) = plural_spelling(alias)
            && round_trips(&plural, unit)
        {
            out.push(plural);
        }
    }
    out.sort_by(|a, b| {
        b.chars()
            .count()
            .cmp(&a.chars().count())
            .then_with(|| a.cmp(b))
    });
    out.dedup();
    out
}

/// The regular English plural of a unit word, or `None` where writers don't
/// pluralize: single letters (`"g"`, `"c"`), the `oz` family, and symbols or
/// abbreviations ending in punctuation (`"$"`, `"\""`, `"fl. oz."`).
fn plural_spelling(alias: &str) -> Option<String> {
    if alias.chars().count() < 2
        || alias.ends_with('z')
        || !alias.chars().last().is_some_and(char::is_alphabetic)
    {
        return None;
    }
    if let Some(stem) = alias.strip_suffix('y')
        && !matches!(
            stem.chars().last(),
            Some('a' | 'e' | 'i' | 'o' | 'u' | 'A' | 'E' | 'I' | 'O' | 'U')
        )
    {
        return Some(format!("{stem}ies"));
    }
    let sibilant = ["s", "x", "ch", "sh"]
        .iter()
        .any(|end| alias.ends_with(end));
    Some(if sibilant {
        format!("{alias}es")
    } else {
        format!("{alias}s")
    })
}

impl Unit {
    /// Whether this unit names one sealed retail package (`box`, `bag`, `can`,
    /// `jar`, `bottle`, `package`/`pkg`, `pouch`, `carton`, `tub`, `tin`,
    /// `tube`, `container`), in any case or number.
    ///
    /// ```
    /// use ingredient::unit::Unit;
    ///
    /// assert!(Unit::Other("Cans".into()).is_retail_container());
    /// assert!(!Unit::Other("clove".into()).is_retail_container());
    /// assert!(!Unit::Each.is_retail_container());
    /// ```
    pub fn is_retail_container(&self) -> bool {
        self.other_word_in(RETAIL_CONTAINER_UNITS)
    }

    /// Whether this unit can name the inner item of a multipack: a retail
    /// container (`"6 cans"`) or a `pack`, `packet` or `sachet`.
    ///
    /// ```
    /// use ingredient::unit::Unit;
    ///
    /// assert!(Unit::Other("sachets".into()).is_multipack_inner_unit());
    /// assert!(Unit::Other("box".into()).is_multipack_inner_unit());
    /// assert!(!Unit::Gram.is_multipack_inner_unit());
    /// ```
    pub fn is_multipack_inner_unit(&self) -> bool {
        self.is_retail_container() || self.other_word_in(MULTIPACK_INNER_UNITS)
    }

    fn other_word_in(&self, words: &[&str]) -> bool {
        match self {
            Unit::Other(word) => words.contains(&singular(word.trim()).as_ref()),
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes() -> Vec<String> {
        known_aliases_for_kinds(&[MeasureKind::Weight, MeasureKind::Volume])
    }

    /// Every weight/volume unit is reachable by its canonical spelling, and
    /// every emitted spelling parses back to a weight or volume.
    #[test]
    fn size_aliases_cover_and_round_trip() {
        let aliases = sizes();
        for (_, unit) in UNIT_MAPPINGS {
            if matches!(unit.kind(), MeasureKind::Weight | MeasureKind::Volume) {
                let canonical = unit.to_str();
                assert!(aliases.iter().any(|a| *a == canonical), "{canonical}");
            }
        }
        for alias in &aliases {
            let measures = crate::parse_amount(&format!("1 {alias}")).unwrap_or_default();
            assert!(
                measures
                    .first()
                    .is_some_and(|m| matches!(m.kind(), MeasureKind::Weight | MeasureKind::Volume)),
                "{alias} does not parse as a size"
            );
        }
        for plural in [
            "pounds", "lbs", "grams", "liters", "gallons", "quarts", "cups",
        ] {
            assert!(aliases.iter().any(|a| a == plural), "{plural}");
        }
        for invented in ["gs", "cs", "ozs", "ozes", "fl ozs", "quantitys"] {
            assert!(!aliases.iter().any(|a| a == invented), "{invented}");
        }
        let batch_aliases = known_aliases_for_kinds(&[MeasureKind::Other("batch".to_string())]);
        assert!(batch_aliases.iter().any(|a| a == "quantities"));
        assert!(!batch_aliases.iter().any(|a| a == "quantitys"));
    }

    #[test]
    fn aliases_are_longest_first_and_filtered_by_kind() {
        let aliases = sizes();
        for pair in aliases.windows(2) {
            assert!(
                pair[0].chars().count() >= pair[1].chars().count(),
                "{pair:?}"
            );
        }
        let time = known_aliases_for_kinds(&[MeasureKind::Time]);
        assert!(time.iter().any(|a| a == "minutes"));
        assert!(!time.iter().any(|a| a == "cup"));
        assert!(known_aliases_for_kinds(&[]).is_empty());
    }

    #[test]
    fn containers_and_multipack_inner_units() {
        for unit in ["box", "Bags", "pkg", "jars", "tub"] {
            assert!(Unit::Other(unit.into()).is_retail_container(), "{unit}");
        }
        assert!(!Unit::Other("packet".into()).is_retail_container());
        assert!(Unit::Other("packet".into()).is_multipack_inner_unit());
        assert!(!Unit::Other("slice".into()).is_multipack_inner_unit());
    }
}
