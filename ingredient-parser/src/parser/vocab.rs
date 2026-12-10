//! Parser vocabulary — the static word lists the parser recognizes, gathered in
//! one place. Previously these slices were scattered across `lib.rs`,
//! `measurement/composite.rs`, and `measurement/guards.rs`; centralizing them
//! makes "what words does the parser know" a single, scannable answer. Each list
//! is consumed where it was before (seeding the parser's `HashSet`s, or via
//! `.contains` checks); only the data's home moved.

/// Spelled-out number words parsed as amounts. Order matches `helpers::text_number`
/// precedence (longest/most-specific first). Articles "a"/"an" are handled separately
/// there (they require a trailing space).
pub(crate) const NUMBER_WORDS: &[(&str, f64)] = &[
    ("twelve", 12.0),
    ("eleven", 11.0),
    ("ten", 10.0),
    ("nine", 9.0),
    ("eight", 8.0),
    ("seven", 7.0),
    ("six", 6.0),
    ("five", 5.0),
    ("four", 4.0),
    ("three", 3.0),
    ("two", 2.0),
    ("one", 1.0),
    ("dozen", 12.0),
    ("half", 0.5),
];

/// Stopwords that signal a modifier clause is prose, not a shared head noun. Used
/// by the segment classifier and `refine::alternatives`.
pub(crate) const MODIFIER_STOPWORDS: &[&str] = &[
    "then", "to", "for", "with", "if", "until", "or", "such", "as", "plus", "about", "per", "from",
    "into", "over", "on", "in", "at", "the", "a", "an", "of",
];

/// Preparation adjectives that get extracted from the name into the modifier.
/// These describe how an ingredient is prepared before use. Multi-word forms
/// (e.g. "firmly packed") win over their single-word substring ("packed") via
/// the longest-match-first ordering in `refine::extract_adjectives_from_name`.
pub(crate) const DEFAULT_PREPARATION_ADJECTIVES: &[&str] = &[
    "chopped",
    "minced",
    "medium-diced",
    "diced",
    "cubed",
    "crushed",
    "cracked",
    "beaten",
    "shaved",
    "boiling",
    "freshly ground",
    "freshly grated",
    "freshly squeezed",
    "finely grated",
    "finely chopped",
    "coarsely chopped",
    "roughly chopped",
    "thinly sliced",
    "sliced",
    // Bare participle: "grated lemon zest" -> "lemon zest" / "grated". The
    // multiword "freshly grated"/"finely grated" win via longest-match-first.
    "grated",
    // "freshly squeezed lime juice" -> "lime juice" / "freshly squeezed". The
    // multiword "freshly squeezed" wins over this bare participle via longest-match.
    "squeezed",
    // "shredded zucchini" -> "zucchini" / "shredded", "shredded cheddar cheese"
    // -> "cheddar cheese" / "shredded". Multiword forms win via longest-match.
    "finely shredded",
    "coarsely shredded",
    "shredded",
    // "fresh" is the *implied default* state of herbs/produce/juice — "fresh
    // cilantro" is just cilantro. The marked forms ("dried"/"frozen") are named
    // explicitly and stay in the name. So extract "fresh" to the modifier.
    // Guarded in `extract_adjectives_from_name` against "fresh or frozen …",
    // where it is a genuine contrast, not an implied default.
    "fresh",
    "plain",
    // Quantity-is-unmeasured qualifiers (no fixed amount): kept here so they are
    // stripped from the name into the modifier, like "to taste".
    "to taste",
    "as needed",
    // State/prep words that describe how an ingredient is brought to the recipe
    // (e.g. "melted butter", "softened butter").
    "melted",
    "softened",
    // Measurement/preparation qualifiers that often appear *before* the name
    // (e.g. "1 cup packed brown sugar", "2 cups sifted flour").
    "firmly packed",
    "loosely packed",
    "lightly packed",
    "packed",
    "sifted",
    // Temperature/state qualifier (e.g. "room-temperature butter"). Both
    // spellings reduce to the same modifier.
    "room temperature",
    "room-temperature",
    // Serving-temperature states (e.g. "warm water", "lukewarm milk", "chilled
    // butter") describe how the ingredient is brought to the recipe, not its
    // identity. Deliberately excludes "hot"/"cold" — those carry identity in
    // "hot sauce"/"hot dog"/"cold brew"/"cold cuts", which extraction would
    // corrupt to "sauce"/"brew".
    "warm",
    "lukewarm",
    "chilled",
    "divided",
];

/// Bare descriptive adjectives that can open a comma-coordinated pre-nominal
/// series naming one food: "dry, spicy bourbon", "dry, crisp white wine". The
/// segmenter merges such a series into the name instead of leaving the first
/// adjective as the name. Deliberately disjoint from
/// [`DEFAULT_PREPARATION_ADJECTIVES`] ("fresh" is extracted as preparation
/// already), and never extracted from a name on its own, so "dry white wine"
/// and "dry mustard" keep their identity. See
/// `segment::coordinate_adjective_end`.
pub(crate) const COORDINATE_ADJECTIVES: &[&str] = &[
    "dry", "crisp", "sweet", "tart", "spicy", "smoky", "firm", "ripe", "rich", "sharp", "mild",
    "dark", "light", "hot", "cold", "bright", "tangy", "bold", "smooth", "fruity", "nutty",
    "earthy", "aromatic", "fragrant", "creamy", "crunchy", "tender", "juicy", "meaty", "lean",
    "fatty", "thick", "thin", "fine", "coarse",
];

/// Purpose phrases that get extracted into the modifier (e.g. "for garnish").
/// These describe what the ingredient is used for.
pub(crate) const DEFAULT_PURPOSE_PHRASES: &[&str] = &[
    "for dusting",
    "for garnish",
    "for garnishing",
    "to garnish",
    "per person",
    "for serving",
    "for decoration",
    "for topping",
    "for the topping",
    // "for the pan" also lives in PAN_GREASE_PHRASES for usage classification;
    // listed here too so the extractor strips it from the name (the two tables
    // deliberately overlap — see the doc comment below).
    "for the pan",
    "for dipping",
    "for drizzling",
    "for sprinkling",
    "for rolling",
    "for coating",
    "for frying",
    "for greasing",
];

/// Usage-classification phrase tables (see `crate::usage`). Each maps a set of
/// purpose phrases to one [`IngredientUsage`](crate::usage::IngredientUsage)
/// role. They deliberately overlap `DEFAULT_PURPOSE_PHRASES` above — the
/// extractor moves these phrases into the modifier, the classifier reads them
/// back out — so keep the two in sync when adding a phrase.
///
/// All entries must be phrase-anchored ("for frying"), never bare verbs
/// ("fry"/"fried"): "refried beans", "stir-fry sauce", and "dried Thai chiles,
/// fried" are all Normal ingredients.
pub(crate) const GARNISH_PHRASES: &[&str] = &[
    "for garnish",
    "for garnishing",
    "to garnish",
    "for decoration",
    "for decorating",
];

pub(crate) const FRYING_PHRASES: &[&str] = &[
    "for frying",
    "for deep-frying",
    "for deep frying",
    "for pan-frying",
    "for pan frying",
    "for shallow frying",
    "for the fryer",
];

pub(crate) const PAN_GREASE_PHRASES: &[&str] =
    &["for greasing", "for the pan", "for buttering", "for oiling"];

pub(crate) const DREDGING_PHRASES: &[&str] = &["for dredging", "for dusting", "for coating"];

pub(crate) const SEASONING_PHRASES: &[&str] = &["to taste", "for seasoning"];

pub(crate) const MARINADE_PHRASES: &[&str] = &["for the marinade", "for marinating"];

/// Section-name words that mark every ingredient in the section as marinade
/// components (matched word-anchored against the section title, e.g.
/// "For the marinade", "Brine").
pub(crate) const MARINADE_SECTION_WORDS: &[&str] = &["marinade", "marinating", "brine"];

/// Whole section headings that mark every ingredient in the section as garnish
/// ("To garnish", "For decoration"). Matched against the entire normalized
/// heading — not word-anchored like [`MARINADE_SECTION_WORDS`] — so a dish
/// title such as "Garnish Salad" stays Normal. Serving sections ("To serve",
/// "For serving") are deliberately absent: they hold substantial accompaniments
/// such as rice, naan or chutney that are eaten in full.
pub(crate) const GARNISH_SECTION_HEADINGS: &[&str] = &[
    "garnish",
    "garnishing",
    "to garnish",
    "for garnish",
    "for garnishing",
    "to decorate",
    "for decoration",
];

/// Non-standard units that aren't really convertible, seeded into the parser's
/// unit set. Note: "whole" is deliberately NOT included — it's the built-in
/// `Unit::Whole`, and listing it here would parse "whole wheat flour" as having
/// unit "whole" instead of keeping "whole wheat" in the name.
/// `is_addon_unit` is an exact-match lookup with no plural normalization, so
/// every plural form must be listed explicitly alongside its singular.
pub(crate) const NON_STANDARD_UNITS: &[&str] = &[
    "packet",
    "packets",
    "cloves",
    "clove",
    "bunch",
    "bunches",
    "head",
    "heads",
    "pinch",
    "pinches",
    "package",
    "packages",
    "slice",
    "slices",
    "standard",
    "can",
    "cans",
    "leaf",
    "leaves",
    "strand",
    "strands",
    "tin",
    "tins",
    "rib",
    "ribs",
    "sprig",
    "sprigs",
    "piece",
    "pieces",
    "disk",
    "disks",
    "stalk",
    "stalks",
    "loaf",
    "loaves",
    "ear",
    "ears",
    "handful",
    "handfuls",
    "dash",
    "dashes",
    "drizzle",
    "drizzles",
    "pod",
    "pods",
    "cone",
    "cones",
    "shot",
    "shots",
    // Sealed retail containers/packages, mirroring can/tin/package: a leading
    // "Bottle of red wine vinegar" / "jar of salsa" / "bag of flour" has an
    // implied count of 1 ({bottle:1} vinegar). Most also appear in CONTAINER_NOUNS
    // for the parenthesized-size path; listing them here makes the plain (no-paren)
    // form recognize them too. Matching is exact-word at the unit slot, so these
    // never strip a name that merely contains the substring (e.g. "jardinière").
    "bottle",
    "bottles",
    "jar",
    "jars",
    "tub",
    "tubs",
    "carton",
    "cartons",
    "container",
    "containers",
    "box",
    "boxes",
    "bag",
    "bags",
    "pouch",
    "pouches",
    "sachet",
    "sachets",
    "tube",
    "tubes",
    "bar",
    "bars",
    "block",
    "blocks",
];

/// Informal/imprecise measures where a leading SIZE word ("small handful", "large
/// pinch") describes the *measure*, not the food, so it is discarded like the
/// shape qualifiers ("generous"/"heaping"). Every entry MUST also be a recognized
/// unit (see [`NON_STANDARD_UNITS`]) — the gate only fires when the unit parser
/// will accept the following word, otherwise the size word would be dropped with
/// no unit to show for it. Consumed by `single::amount_qualifier_between` (along
/// with [`SIZE_QUALIFIABLE_UNITS`]). "can" stays excluded so "1 small can
/// tomatoes" keeps its size word.
pub(crate) const VAGUE_UNITS: &[&str] =
    &["pinch", "pinches", "handful", "handfuls", "dash", "dashes"];

/// Bunch/head produce measures where a leading SIZE word ("large bunch", "small
/// head") describes the *bunch/head*, not the produce variety, so it is discarded
/// as a measure qualifier exactly like [`VAGUE_UNITS`] ("1 large bunch kale" -> 1
/// bunch kale). Kept separate from `VAGUE_UNITS` because these are countable
/// containers, not imprecise measures. Every entry MUST also be in
/// [`NON_STANDARD_UNITS`]. Consumed by `single::amount_qualifier_between`.
pub(crate) const SIZE_QUALIFIABLE_UNITS: &[&str] = &["bunch", "bunches", "head", "heads"];

/// Curated `<food>` -> allowed trailing count units for the POSTFIX produce form
/// ("1 garlic clove" = `{clove:1} garlic`, not `{whole:1} "garlic clove"`). The
/// food allowlist is deliberately narrow: it is what keeps idioms where the
/// trailing word is part of the *name* — "cinnamon stick", "wood ear mushroom",
/// "short rib" — from being mis-parsed (cinnamon/wood/short aren't foods here).
/// Consumed by `refine::extract_postfix_produce_unit`. Add a produce row to
/// extend; a general postfix rule is intentionally avoided.
pub(crate) const POSTFIX_PRODUCE_UNITS: &[(&str, &[&str])] = &[
    ("garlic", &["clove", "cloves", "head", "heads"]),
    ("celery", &["stalk", "stalks", "rib", "ribs"]),
    ("corn", &["ear", "ears"]),
    ("lettuce", &["head", "heads"]),
    ("cabbage", &["head", "heads"]),
];

/// Size descriptors accepted as count-unit qualifiers.
pub(crate) const SIZE_WORDS: &[&str] = &["small", "medium", "large", "jumbo", "baby"];

/// Size descriptors consumed as the *count unit* for an explicitly-counted produce
/// item ("3 medium carrots" -> `{medium:3}` carrots), so the size maps to USDA
/// portion data via the unit graph. Consumed by `refine::extract_size_unit_from_name`.
///
/// A separate list from [`SIZE_WORDS`] on purpose: "baby" is excluded because it
/// reads as a *variety* ("baby spinach"/"baby kale"/"baby corn"), not a portion
/// size; "extra large" / "extra-large" (a USDA egg grade) is added. Multi-word
/// forms are matched longest-first by the pass; both spellings normalize to the
/// canonical unit string "extra large".
pub(crate) const SIZE_UNIT_WORDS: &[&str] = &[
    "extra large",
    "extra-large",
    "small",
    "medium",
    "large",
    "jumbo",
];

/// Size adjectives that can qualify an explicit count/piece/container unit
/// between a number and the unit (e.g. `"4 medium cloves garlic"`, `"3 fat
/// cloves garlic"`, `"2 large stalks celery"`). Ordered longest-first so
/// multi-word entries match before single-word prefixes.
pub(crate) const COUNT_UNIT_SIZE_ADJECTIVES: &[&str] = &[
    "extra large",
    "extra-large",
    "small",
    "medium",
    "large",
    "jumbo",
    "big",
    "fat",
    "plump",
    "thick",
    "thin",
    "hefty",
];

/// Known count/piece/container units that may be preceded by a size adjective
/// from [`COUNT_UNIT_SIZE_ADJECTIVES`] when followed by a food name
/// (e.g. `"4 medium cloves garlic"` -> `{clove:4} garlic`, modifier `"medium"`).
/// Every entry is a recognized built-in or addon unit.
pub(crate) const SIZE_QUALIFIED_COUNT_UNITS: &[&str] = &[
    "clove", "cloves", "stalk", "stalks", "rib", "ribs", "sprig", "sprigs", "slice", "slices",
    "piece", "pieces", "head", "heads", "bunch", "bunches", "can", "cans", "ear", "ears", "leaf",
    "leaves", "pod", "pods", "stick", "sticks", "loaf", "loaves", "block", "blocks", "cone",
    "cones", "jar", "jars", "bottle", "bottles", "package", "packages", "packet", "packets", "box",
    "boxes", "bag", "bags", "tin", "tins",
];

/// Source/provenance adjectives that describe where an ingredient was obtained
/// rather than distinguishing two separate foods (e.g. `"store-bought or
/// homemade garam masala"` -> name `"garam masala"`, modifier `"store-bought or
/// homemade"`). Ordered longest-first.
pub(crate) const PROVENANCE_ADJECTIVES: &[&str] = &[
    "store-bought",
    "store bought",
    "storebought",
    "ready-made",
    "ready made",
    "home-made",
    "home made",
    "homemade",
    "packaged",
    "purchased",
    "prepared",
    "commercial",
    "bottled",
    "jarred",
    "boxed",
    "bought",
];

/// Derived component nouns whose `"<amount> <component> from/of <N> <source>"`
/// form names the derived ingredient rather than the whole source item
/// (e.g. `"2 tablespoons (30ml) juice from 1 lemon"` -> `{tbsp:2, ml:30}`
/// `"lemon juice"`, modifier `"from 1 lemon"`).
pub(crate) const DERIVED_COMPONENT_NOUNS: &[&str] = &[
    "juice", "zest", "peel", "rind", "extract", "broth", "stock", "liquid", "pulp", "nectar",
];

/// Intensifier adverbs that precede a preparation phrase ("very thinly sliced").
/// They carry no ingredient meaning on their own, so when one is stranded
/// immediately before an extracted prep adjective it is folded into the modifier
/// too — otherwise "very thinly sliced chives" leaves "very chives" as the name.
/// See `refine::extract_adjectives_from_name`.
pub(crate) const INTENSIFIER_ADVERBS: &[&str] = &["very", "really"];

/// Manner adverbs that precede a preparation adjective ("diagonally sliced",
/// "roughly diced"). Like [`INTENSIFIER_ADVERBS`] they carry no ingredient meaning
/// alone, so when one is stranded immediately before an extracted prep adjective it
/// is folded into the modifier too — otherwise "diagonally sliced scallions" leaves
/// "diagonally scallions" as the name. The common multiword forms ("thinly sliced",
/// "roughly chopped") are already whole entries in [`DEFAULT_PREPARATION_ADJECTIVES`]
/// and win via longest-match; this catches the bare-participle combinations that
/// aren't. See `refine::extract_adjectives_from_name`.
pub(crate) const MANNER_ADVERBS: &[&str] = &[
    "diagonally",
    "lengthwise",
    "crosswise",
    "thinly",
    "thickly",
    "roughly",
    "finely",
    "coarsely",
    "gently",
];

/// Container nouns that can follow a parenthesized size, e.g. the "piece" in
/// "1 (1-ounce) piece ginger". Kept narrow so the size-hoisting parser doesn't
/// over-match arbitrary parentheticals.
pub(crate) const CONTAINER_NOUNS: &[&str] = &[
    "piece",
    "pieces",
    "can",
    "cans",
    "knob",
    "knobs",
    "package",
    "packages",
    "packet",
    "packets",
    "bottle",
    "bottles",
    "jar",
    "jars",
    "block",
    "blocks",
    "cone",
    "cones",
    "bunch",
    "bunches",
    "head",
    "heads",
    "stick",
    "sticks",
    "fillet",
    "fillets",
    "loaf",
    "loaves",
    "slab",
    "slabs",
    "chunk",
    "chunks",
    "ball",
    "balls",
    "box",
    "boxes",
    "disk",
    "disks",
    "wedge",
    "wedges",
    "tube",
    "tubes",
    "envelope",
    "envelopes",
];

/// Sealed retail packages a shopper buys one of (`"1 box"`, `"2 cans"`), as
/// singular unit words. Backs [`Unit::is_retail_container`](crate::unit::Unit::is_retail_container),
/// so downstream costing can treat one package as one `each` without keeping
/// its own copy. Every entry except the `pkg` abbreviation is also a parser
/// unit in [`NON_STANDARD_UNITS`] (checked by a test below).
pub(crate) const RETAIL_CONTAINER_UNITS: &[&str] = &[
    "bag",
    "bottle",
    "box",
    "can",
    "carton",
    "container",
    "jar",
    "package",
    "pkg",
    "pouch",
    "tin",
    "tub",
    "tube",
];

/// Units that name the inner item of a multipack (`"6 packets"`, `"10 sachets"`)
/// besides the retail containers themselves. Backs
/// [`Unit::is_multipack_inner_unit`](crate::unit::Unit::is_multipack_inner_unit).
pub(crate) const MULTIPACK_INNER_UNITS: &[&str] = &["pack", "packet", "sachet"];

/// Distance unit base forms for dimension detection (see
/// `measurement::guards::is_distance_unit`, which also handles plurals).
pub(crate) const DISTANCE_UNIT_BASES: &[&str] = &[
    "inch",
    "in",
    "cm",
    "centimeter",
    "centimetre",
    "mm",
    "millimeter",
    "millimetre",
    "foot",
    "ft",
    "meter",
    "metre",
    "m",
    "yard",
    "yd",
];

#[cfg(test)]
mod tests {
    use super::*;

    /// `subset` ⊆ `superset`, reporting the offending entries when not.
    fn assert_subset(subset: &[&str], subset_name: &str, superset: &[&str], superset_name: &str) {
        let missing: Vec<&str> = subset
            .iter()
            .filter(|w| !superset.contains(*w))
            .copied()
            .collect();
        assert!(
            missing.is_empty(),
            "{subset_name} entries missing from {superset_name}: {missing:?}"
        );
    }

    // The size-qualifier gate in `single::amount_qualifier_between` only fires when
    // the unit parser will accept the following word, so every vague/size-qualifiable
    // measure MUST also be a recognized unit — otherwise the size word is dropped with
    // no unit to show for it. (vocab.rs doc comments on VAGUE_UNITS / SIZE_QUALIFIABLE_UNITS.)
    #[test]
    fn vague_and_size_qualifiable_units_are_recognized_units() {
        assert_subset(
            VAGUE_UNITS,
            "VAGUE_UNITS",
            NON_STANDARD_UNITS,
            "NON_STANDARD_UNITS",
        );
        assert_subset(
            SIZE_QUALIFIABLE_UNITS,
            "SIZE_QUALIFIABLE_UNITS",
            NON_STANDARD_UNITS,
            "NON_STANDARD_UNITS",
        );
    }

    // The postfix-produce parse ("1 garlic clove" -> {clove:1} garlic) only works if
    // each trailing count unit also parses as a unit. (vocab.rs doc on POSTFIX_PRODUCE_UNITS.)
    #[test]
    fn postfix_produce_units_are_recognized_units() {
        for (food, units) in POSTFIX_PRODUCE_UNITS {
            for unit in *units {
                assert!(
                    NON_STANDARD_UNITS.contains(unit),
                    "POSTFIX_PRODUCE_UNITS[{food:?}] unit {unit:?} missing from NON_STANDARD_UNITS"
                );
            }
        }
    }

    // A retail container the parser cannot read as a unit would never reach the
    // `Unit::is_retail_container` check. `pkg` is the one abbreviation that is
    // only ever a stored unit string, never parsed off a recipe line.
    #[test]
    fn retail_containers_are_recognized_units() {
        let parsed: Vec<&str> = RETAIL_CONTAINER_UNITS
            .iter()
            .chain(MULTIPACK_INNER_UNITS)
            .copied()
            .filter(|unit| !matches!(*unit, "pkg" | "pack"))
            .collect();
        assert_subset(
            &parsed,
            "RETAIL_CONTAINER_UNITS + MULTIPACK_INNER_UNITS",
            NON_STANDARD_UNITS,
            "NON_STANDARD_UNITS",
        );
    }

    // The extractor moves "for the pan" into the modifier; the classifier reads it back
    // out as PanGrease. The two tables deliberately overlap on this phrase — pin it so
    // neither side drops it silently. (vocab.rs doc on the usage phrase tables.)
    #[test]
    fn for_the_pan_is_in_both_purpose_and_pan_grease() {
        assert!(DEFAULT_PURPOSE_PHRASES.contains(&"for the pan"));
        assert!(PAN_GREASE_PHRASES.contains(&"for the pan"));
    }

    // `refine::extract_size_unit_from_name` matches SIZE_UNIT_WORDS in order and
    // stops at the first hit, so every multi-word entry must precede any single
    // word it contains — otherwise "large" would match first inside "extra large"
    // / "extra-large" and strand the "extra". Pin the ordering.
    #[test]
    fn size_unit_words_are_longest_first() {
        for (i, entry) in SIZE_UNIT_WORDS.iter().enumerate() {
            for word in entry.split(['-', ' ']) {
                if word == *entry {
                    continue; // single-word entry, nothing longer to compare
                }
                if let Some(j) = SIZE_UNIT_WORDS.iter().position(|e| *e == word) {
                    assert!(
                        i < j,
                        "multi-word {entry:?} (index {i}) must precede its substring {word:?} (index {j})"
                    );
                }
            }
        }
    }

    // Adverb-folding (INTENSIFIER/MANNER_ADVERBS) and adjective extraction
    // (DEFAULT_PREPARATION_ADJECTIVES) both run in `refine::prep`. If a word were
    // in both an adverb list and the adjective set, the two passes would compete
    // for the same token. Pin them disjoint on the single-word adjective entries
    // (multi-word adjectives can't collide with the single-word adverbs anyway).
    #[test]
    fn adverbs_disjoint_from_single_word_adjectives() {
        let single_word_adjectives: std::collections::HashSet<&str> =
            DEFAULT_PREPARATION_ADJECTIVES
                .iter()
                .filter(|a| !a.contains(' '))
                .copied()
                .collect();
        for &adverb in INTENSIFIER_ADVERBS.iter().chain(MANNER_ADVERBS) {
            assert!(
                !single_word_adjectives.contains(adverb),
                "adverb {adverb:?} also appears in DEFAULT_PREPARATION_ADJECTIVES"
            );
        }
    }

    // A coordinate adjective that were also a preparation adjective would be
    // classified as a leading prep clause before the coordination pass sees it.
    #[test]
    fn coordinate_adjectives_disjoint_from_preparation_adjectives() {
        for adjective in COORDINATE_ADJECTIVES {
            assert!(
                !DEFAULT_PREPARATION_ADJECTIVES.contains(adjective),
                "coordinate adjective {adjective:?} also appears in DEFAULT_PREPARATION_ADJECTIVES"
            );
        }
    }

    // Hygiene: every membership list is duplicate-free and lowercase. Consumers
    // lowercase input before matching, so an upper-cased entry would be dead code.
    #[test]
    fn lists_are_dup_free_and_lowercase() {
        let lists: &[(&str, &[&str])] = &[
            (
                "DEFAULT_PREPARATION_ADJECTIVES",
                DEFAULT_PREPARATION_ADJECTIVES,
            ),
            ("DEFAULT_PURPOSE_PHRASES", DEFAULT_PURPOSE_PHRASES),
            ("GARNISH_PHRASES", GARNISH_PHRASES),
            ("FRYING_PHRASES", FRYING_PHRASES),
            ("PAN_GREASE_PHRASES", PAN_GREASE_PHRASES),
            ("DREDGING_PHRASES", DREDGING_PHRASES),
            ("SEASONING_PHRASES", SEASONING_PHRASES),
            ("MARINADE_PHRASES", MARINADE_PHRASES),
            ("MARINADE_SECTION_WORDS", MARINADE_SECTION_WORDS),
            ("GARNISH_SECTION_HEADINGS", GARNISH_SECTION_HEADINGS),
            ("NON_STANDARD_UNITS", NON_STANDARD_UNITS),
            ("VAGUE_UNITS", VAGUE_UNITS),
            ("SIZE_QUALIFIABLE_UNITS", SIZE_QUALIFIABLE_UNITS),
            ("SIZE_WORDS", SIZE_WORDS),
            ("COUNT_UNIT_SIZE_ADJECTIVES", COUNT_UNIT_SIZE_ADJECTIVES),
            ("SIZE_QUALIFIED_COUNT_UNITS", SIZE_QUALIFIED_COUNT_UNITS),
            ("PROVENANCE_ADJECTIVES", PROVENANCE_ADJECTIVES),
            ("DERIVED_COMPONENT_NOUNS", DERIVED_COMPONENT_NOUNS),
            ("INTENSIFIER_ADVERBS", INTENSIFIER_ADVERBS),
            ("MANNER_ADVERBS", MANNER_ADVERBS),
            ("CONTAINER_NOUNS", CONTAINER_NOUNS),
            ("COORDINATE_ADJECTIVES", COORDINATE_ADJECTIVES),
            ("RETAIL_CONTAINER_UNITS", RETAIL_CONTAINER_UNITS),
            ("MULTIPACK_INNER_UNITS", MULTIPACK_INNER_UNITS),
            ("DISTANCE_UNIT_BASES", DISTANCE_UNIT_BASES),
        ];
        for (name, list) in lists {
            let mut seen = std::collections::HashSet::new();
            for &entry in *list {
                assert!(
                    entry == entry.to_lowercase(),
                    "{name} entry {entry:?} is not lowercase"
                );
                assert!(seen.insert(entry), "{name} has duplicate entry {entry:?}");
            }
        }
    }
}
