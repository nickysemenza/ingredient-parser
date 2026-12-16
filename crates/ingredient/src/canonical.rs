//! Structured item identity, canonical naming, form/prep separation,
//! density qualifiers, edible state, and sub-recipe hints for v2 [`Ingredient`](crate::Ingredient).

use serde::{Deserialize, Serialize};

use crate::quantity::Quantity;
use crate::unit::singular;

/// Relationship among [`Ingredient::items`](crate::Ingredient::items).
#[derive(
    Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default, Serialize, Deserialize,
)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[serde(rename_all = "snake_case")]
pub enum ItemsRelation {
    /// A single food item (the common case).
    #[default]
    Single,
    /// Substitutable alternatives (e.g. `"buttermilk or plain yogurt"`,
    /// `"canola, vegetable, or melted coconut oil"`).
    Alternate,
    /// Compound multi-item line (e.g. `"salt and freshly ground black pepper"`).
    Compound,
}

/// Edible state inferred from form/preparation cues for nutrition/yield mapping.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[serde(rename_all = "snake_case")]
pub enum EdibleState {
    /// Whole/untrimmed as purchased (e.g. `"bone-in"`, `"skin-on"`, `"unpeeled"`).
    AsPurchased,
    /// Trimmed/peeled edible portion (e.g. `"peeled"`, `"boneless"`, `"skinless"`, `"pitted"`).
    EdiblePortion,
    /// Canned/packed item after draining liquid (e.g. `"drained"`).
    Drained,
    /// Already cooked before measuring (e.g. `"cooked"`).
    Cooked,
}

/// Volume-to-weight density/packing qualifier (maps onto USDA FoodData Central
/// portion modifiers such as `"cup, chopped"`, `"cup, shredded"`, `"cup, packed"`).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[serde(rename_all = "snake_case")]
pub enum DensityQualifier {
    Chopped,
    Diced,
    Sliced,
    Grated,
    Shredded,
    Melted,
    Sifted,
    Packed,
    Whole,
    Halved,
    Crushed,
    Minced,
}

impl DensityQualifier {
    /// Canonical lowercase label used in qualified graph nodes and display.
    pub const fn as_str(self) -> &'static str {
        match self {
            DensityQualifier::Chopped => "chopped",
            DensityQualifier::Diced => "diced",
            DensityQualifier::Sliced => "sliced",
            DensityQualifier::Grated => "grated",
            DensityQualifier::Shredded => "shredded",
            DensityQualifier::Melted => "melted",
            DensityQualifier::Sifted => "sifted",
            DensityQualifier::Packed => "packed",
            DensityQualifier::Whole => "whole",
            DensityQualifier::Halved => "halved",
            DensityQualifier::Crushed => "crushed",
            DensityQualifier::Minced => "minced",
        }
    }

    /// Parse a single qualifier keyword (case-insensitive) into a [`DensityQualifier`].
    pub fn from_keyword(word: &str) -> Option<Self> {
        match word.trim().to_ascii_lowercase().as_str() {
            "chopped" => Some(DensityQualifier::Chopped),
            "diced" | "cubed" => Some(DensityQualifier::Diced),
            "sliced" => Some(DensityQualifier::Sliced),
            "grated" => Some(DensityQualifier::Grated),
            "shredded" => Some(DensityQualifier::Shredded),
            "melted" => Some(DensityQualifier::Melted),
            "sifted" => Some(DensityQualifier::Sifted),
            "packed" => Some(DensityQualifier::Packed),
            "whole" => Some(DensityQualifier::Whole),
            "halved" | "halves" => Some(DensityQualifier::Halved),
            "crushed" => Some(DensityQualifier::Crushed),
            "minced" => Some(DensityQualifier::Minced),
            _ => None,
        }
    }
}

/// How a sub-recipe reference was expressed in the ingredient line.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
#[serde(rename_all = "snake_case")]
pub enum SubRecipeRefMethod {
    /// Explicit page number reference (e.g. `(page 214)`, `(see page 123)`).
    PageRef,
    /// Same-page reference (e.g. `(this page)`, `(see this page)`, `(see below)`).
    ThisPage,
    /// Inline continuation reference (e.g. `(recipe follows)`).
    RecipeFollows,
    /// Quantified by a batch/recipe unit (e.g. `1/2 recipe ...`, `1 batch of ...`).
    BatchUnit,
    /// Headnote/note reference (e.g. `(see note)`).
    SeeNote,
}

/// Extracted hint that an ingredient line refers to another recipe.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct SubRecipeHint {
    /// Title or food name of the referenced sub-recipe.
    pub referenced_title: String,
    /// Printed page number if explicitly stated (e.g. `Some(214)` for `(page 214)`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<u32>,
    /// How the reference was detected.
    pub method: SubRecipeRefMethod,
}

/// One structured food item parsed from an ingredient line.
#[derive(Clone, PartialEq, Eq, PartialOrd, Debug, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "typescript", derive(ts_rs::TS))]
#[cfg_attr(feature = "wasm", derive(tsify_next::Tsify))]
pub struct IngredientItem {
    /// Surface food name preserving original casing/phrasing.
    pub name: String,
    /// Clean normalized lookup noun: lowercased, normalized punctuation & hyphens,
    /// closed culinary abbreviations expanded (`"AP flour"` -> `"all-purpose flour"`,
    /// `"EVOO"` -> `"extra-virgin olive oil"`), singular head noun where appropriate,
    /// free of prep/size/brand clutter.
    pub canonical_name: String,
    /// Identity/nutrition-bearing state (e.g. `"cooked"`, `"uncooked"`, `"canned"`,
    /// `"drained"`, `"dried"`, `"fresh"`, `"frozen"`, `"roasted"`, `"salted"`,
    /// `"unsalted"`, `"powdered"`, `"whole"`, `"skim"`, `"2%"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
    /// Preparation-only tokens (e.g. `"chopped"`, `"finely diced"`, `"melted"`,
    /// `"softened"`, `"sifted"`, `"packed"`, `"peeled"`, `"boneless"`, `"skinless"`,
    /// `"smashed"`, `"minced"`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub prep: Vec<String>,
    /// Edible state inferred from form/prep cues.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edible_state: Option<EdibleState>,
    /// Optional recognized brand name (stripped from `canonical_name` when present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
    /// Optional per-item quantity override when an alternative branch states
    /// its own measurement (e.g. `"3 garlic bulbs or 180g fresh root ginger"`
    /// sets `None` on item 0 so it inherits the line's top-level `quantity`,
    /// and `Some(180 g)` on item 1).
    ///
    /// Invariant: `None` means "inherit `Ingredient.quantity`". Single-item
    /// lines, compound lines, unquantified alternatives, and primary branches
    /// leave this `None` so JSON output stays compact and non-redundant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quantity: Option<Quantity>,
    /// Optional per-item modifier override when an alternative branch states
    /// its own preparation/notes (e.g. `"1 medium yellow onion or 3 leeks,
    /// white and light green parts, thinly sliced"` sets `None` on item 0 so
    /// it inherits the line's top-level `modifier`, and
    /// `Some("white and light green parts, thinly sliced")` on item 1).
    ///
    /// Invariant: `None` means "inherit `Ingredient.modifier`". Single-item
    /// lines, compound lines, unquantified alternatives, and primary branches
    /// leave this `None` so JSON output stays compact and non-redundant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modifier: Option<String>,
}

impl IngredientItem {
    /// Construct an [`IngredientItem`] from a surface name and optional modifier/prep context.
    pub fn from_surface(name: &str, prep: Vec<String>, extra_context: Option<&str>) -> Self {
        let trimmed = name.trim();
        let brand = extract_brand(trimmed);
        let form = extract_form(trimmed, &prep, extra_context);
        let edible_state = infer_edible_state(trimmed, &prep, extra_context);
        let canonical_name = canonicalize_ingredient_name(trimmed);
        Self {
            name: trimmed.to_string(),
            canonical_name,
            form,
            prep,
            edible_state,
            brand,
            quantity: None,
            modifier: None,
        }
    }

    /// Scale this item's per-item quantity override (if any) by `factor`.
    pub fn scale(&self, factor: f64) -> Self {
        Self {
            name: self.name.clone(),
            canonical_name: self.canonical_name.clone(),
            form: self.form.clone(),
            prep: self.prep.clone(),
            edible_state: self.edible_state,
            brand: self.brand.clone(),
            quantity: self.quantity.as_ref().map(|q| q.scale(factor)),
            modifier: self.modifier.clone(),
        }
    }
}

/// Curated culinary brands recognized at the start of an ingredient name.
/// Ordered longest-first so multi-word brands match before single-word prefixes.
const KNOWN_BRANDS: &[(&str, &str)] = &[
    ("better than bouillon", "Better Than Bouillon"),
    ("bob's red mill", "Bob's Red Mill"),
    ("diamond crystal", "Diamond Crystal"),
    ("frank's redhot", "Frank's RedHot"),
    ("lee kum kee", "Lee Kum Kee"),
    ("trader joe's", "Trader Joe's"),
    ("king arthur", "King Arthur"),
    ("best foods", "Best Foods"),
    ("hellmann's", "Hellmann's"),
    ("hellmanns", "Hellmann's"),
    ("ghirardelli", "Ghirardelli"),
    ("philadelphia", "Philadelphia"),
    ("tillamook", "Tillamook"),
    ("kerrygold", "Kerrygold"),
    ("callebaut", "Callebaut"),
    ("guittard", "Guittard"),
    ("valrhona", "Valrhona"),
    ("kikkoman", "Kikkoman"),
    ("huy fong", "Huy Fong"),
    ("de cecco", "De Cecco"),
    ("laoganma", "Laoganma"),
    ("valentina", "Valentina"),
    ("cholula", "Cholula"),
    ("chobani", "Chobani"),
    ("barilla", "Barilla"),
    ("morton's", "Morton"),
    ("old bay", "Old Bay"),
    ("tabasco", "Tabasco"),
    ("frank's", "Frank's"),
    ("morton", "Morton"),
    ("maldon", "Maldon"),
    ("kewpie", "Kewpie"),
    ("heinz", "Heinz"),
    ("mutti", "Mutti"),
    ("cento", "Cento"),
    ("oatly", "Oatly"),
    ("cabot", "Cabot"),
    ("bragg", "Bragg"),
    ("tajín", "Tajín"),
    ("tajin", "Tajín"),
    ("rao's", "Rao's"),
    ("fage", "Fage"),
];

/// Extract a leading recognized culinary brand name (only when a non-empty food
/// name remains after the brand, or as brand metadata on a standalone brand).
pub(crate) fn extract_brand(surface: &str) -> Option<String> {
    let norm = normalize_punctuation(surface).to_lowercase();
    for &(key, display) in KNOWN_BRANDS {
        if norm == key {
            return Some(display.to_string());
        }
        if let Some(rest) = norm.strip_prefix(key)
            && rest.starts_with(char::is_whitespace)
        {
            return Some(display.to_string());
        }
    }
    None
}

/// Strip a recognized brand prefix from a lowercased normalized name if a
/// meaningful food name remains after it.
fn strip_brand_prefix(lower: &str) -> &str {
    for &(key, _) in KNOWN_BRANDS {
        if let Some(rest) = lower.strip_prefix(key) {
            let trimmed = rest.trim_start();
            if !trimmed.is_empty() && rest.len() > trimmed.len() {
                return trimmed;
            }
        }
    }
    lower
}

/// Identity/nutrition-bearing state keywords, ordered most-specific first.
const FORM_KEYWORDS: &[&str] = &[
    "extra-firm",
    "extra firm",
    "part-skim",
    "part skim",
    "semi-skim",
    "low-fat",
    "low fat",
    "non-fat",
    "nonfat",
    "fat-free",
    "fat free",
    "full-fat",
    "full fat",
    "sun-dried",
    "sun dried",
    "freeze-dried",
    "freeze dried",
    "evaporated",
    "condensed",
    "powdered",
    "granulated",
    "unsalted",
    "uncooked",
    "roasted",
    "toasted",
    "smoked",
    "pickled",
    "drained",
    "canned",
    "cooked",
    "frozen",
    "salted",
    "dried",
    "fresh",
    "whole",
    "skim",
    "raw",
    "2%",
    "1%",
];

/// Extract identity/nutrition-bearing form state from the item name, prep list,
/// or modifier context.
pub(crate) fn extract_form(
    name: &str,
    prep: &[String],
    extra_context: Option<&str>,
) -> Option<String> {
    // Check item name first (most direct), then prep/extra context (e.g. "fresh", "drained").
    let name_lower = normalize_punctuation(name).to_lowercase();
    for &kw in FORM_KEYWORDS {
        if has_word_or_phrase(&name_lower, kw) {
            return Some(normalize_form_token(kw));
        }
    }
    for p in prep {
        let pl = normalize_punctuation(p).to_lowercase();
        for &kw in FORM_KEYWORDS {
            if has_word_or_phrase(&pl, kw) {
                return Some(normalize_form_token(kw));
            }
        }
    }
    if let Some(ctx) = extra_context {
        let cl = normalize_punctuation(ctx).to_lowercase();
        // From modifier prose, only pick high-signal nutrition/state words.
        for &kw in &[
            "drained", "cooked", "uncooked", "canned", "frozen", "dried", "fresh", "roasted",
            "unsalted", "salted", "raw",
        ] {
            if has_word_or_phrase(&cl, kw) {
                return Some(normalize_form_token(kw));
            }
        }
    }
    None
}

fn normalize_form_token(kw: &str) -> String {
    match kw {
        "extra firm" => "extra-firm".to_string(),
        "part skim" => "part-skim".to_string(),
        "low fat" => "low-fat".to_string(),
        "non-fat" => "nonfat".to_string(),
        "fat free" => "fat-free".to_string(),
        "full fat" => "full-fat".to_string(),
        "sun dried" => "sun-dried".to_string(),
        "freeze dried" => "freeze-dried".to_string(),
        other => other.to_string(),
    }
}

/// Infer [`EdibleState`] from item name, prep tokens, and modifier context.
pub(crate) fn infer_edible_state(
    name: &str,
    prep: &[String],
    extra_context: Option<&str>,
) -> Option<EdibleState> {
    let mut combined = normalize_punctuation(name).to_lowercase();
    for p in prep {
        combined.push(' ');
        combined.push_str(&normalize_punctuation(p).to_lowercase());
    }
    if let Some(ctx) = extra_context {
        combined.push(' ');
        combined.push_str(&normalize_punctuation(ctx).to_lowercase());
    }

    if has_word_or_phrase(&combined, "drained") {
        return Some(EdibleState::Drained);
    }
    if has_word_or_phrase(&combined, "cooked") && !has_word_or_phrase(&combined, "uncooked") {
        return Some(EdibleState::Cooked);
    }
    for &ap in &[
        "bone-in",
        "bone in",
        "skin-on",
        "skin on",
        "shell-on",
        "shell on",
        "unpeeled",
        "in the shell",
        "with skin",
    ] {
        if has_word_or_phrase(&combined, ap) {
            return Some(EdibleState::AsPurchased);
        }
    }
    for &ep in &[
        "boneless", "skinless", "peeled", "deveined", "pitted", "shelled", "cored", "stemmed",
        "trimmed", "husked", "seeded", "deribbed", "hulled",
    ] {
        if has_word_or_phrase(&combined, ep) {
            return Some(EdibleState::EdiblePortion);
        }
    }
    None
}

/// Infer [`DensityQualifier`] from prep tokens and modifier text.
pub(crate) fn infer_density_qualifier(
    prep: &[String],
    modifier: Option<&str>,
) -> Option<DensityQualifier> {
    // Check structured prep tokens first, then full modifier text.
    for p in prep {
        if let Some(q) = find_density_qualifier_in_text(p) {
            return Some(q);
        }
    }
    if let Some(m) = modifier
        && let Some(q) = find_density_qualifier_in_text(m)
    {
        return Some(q);
    }
    None
}

/// Scan a short phrase for a density qualifier token (e.g. `"finely chopped"` ->
/// `Some(DensityQualifier::Chopped)`).
pub(crate) fn find_density_qualifier_in_text(text: &str) -> Option<DensityQualifier> {
    // Priority scan: specific packing/state cues before generic cut forms.
    let lower = normalize_punctuation(text).to_lowercase();
    for word in lower.split(|c: char| !c.is_alphanumeric() && c != '-') {
        if let Some(q) = DensityQualifier::from_keyword(word) {
            return Some(q);
        }
    }
    None
}

/// Prep-only tokens that should be stripped from `canonical_name` (longest-first).
/// Deliberately excludes nutrition/identity-bearing forms (`unsalted`, `whole`,
/// `dried`, `frozen`, `canned`, `cooked`, `roasted`, `powdered`, `ground`).
const CANONICAL_STRIP_PREP: &[&str] = &[
    "at room temperature",
    "room-temperature",
    "room temperature",
    "freshly squeezed",
    "freshly ground",
    "freshly grated",
    "coarsely chopped",
    "roughly chopped",
    "finely chopped",
    "coarsely grated",
    "finely grated",
    "coarsely shredded",
    "finely shredded",
    "thinly sliced",
    "thickly sliced",
    "diagonally sliced",
    "finely diced",
    "medium-diced",
    "finely minced",
    "firmly packed",
    "lightly packed",
    "loosely packed",
    "very thinly sliced",
    "extra-large",
    "extra large",
    "boneless",
    "skinless",
    "bone-in",
    "skin-on",
    "chopped",
    "minced",
    "diced",
    "cubed",
    "sliced",
    "grated",
    "shredded",
    "melted",
    "softened",
    "sifted",
    "packed",
    "peeled",
    "deveined",
    "pitted",
    "seeded",
    "deribbed",
    "cored",
    "stemmed",
    "trimmed",
    "halved",
    "quartered",
    "crushed",
    "smashed",
    "beaten",
    "whisked",
    "shaved",
    "squeezed",
    "divided",
    "rinsed",
    "warm",
    "lukewarm",
    "chilled",
    "small",
    "medium",
    "large",
    "jumbo",
];

/// Closed culinary abbreviations and hyphenation normalizations applied during
/// [`canonicalize_ingredient_name`].
const ABBREV_AND_HYPHEN_RULES: &[(&str, &str)] = &[
    ("a.p. flour", "all-purpose flour"),
    ("a/p flour", "all-purpose flour"),
    ("ap flour", "all-purpose flour"),
    ("all purpose flour", "all-purpose flour"),
    ("all purpose", "all-purpose"),
    ("e.v.o.o.", "extra-virgin olive oil"),
    ("e.v.o.o", "extra-virgin olive oil"),
    ("evoo", "extra-virgin olive oil"),
    ("extra virgin olive oil", "extra-virgin olive oil"),
    ("extra virgin", "extra-virgin"),
    ("half and half", "half-and-half"),
    ("b.b.q. sauce", "barbecue sauce"),
    ("bbq sauce", "barbecue sauce"),
    ("worc. sauce", "worcestershire sauce"),
    ("semi-sweet", "semisweet"),
    ("semi sweet", "semisweet"),
    ("bitter-sweet", "bittersweet"),
    ("bitter sweet", "bittersweet"),
    ("self rising", "self-rising"),
    ("flat leaf", "flat-leaf"),
    ("low sodium", "low-sodium"),
    ("reduced sodium", "reduced-sodium"),
    ("full fat", "full-fat"),
    ("non-fat", "nonfat"),
    ("non fat", "nonfat"),
    ("plant based", "plant-based"),
    ("gluten free", "gluten-free"),
    ("sun dried", "sun-dried"),
    ("stone ground", "stone-ground"),
    ("steel cut", "steel-cut"),
    ("hard boiled", "hard-boiled"),
    ("stir fry", "stir-fry"),
    ("five spice", "five-spice"),
];

/// Nouns that should NOT have a trailing `s` stripped during canonicalization.
const SINGULARIZE_EXCEPTIONS: &[&str] = &[
    "oats",
    "grits",
    "greens",
    "molasses",
    "hummus",
    "couscous",
    "asparagus",
    "citrus",
    "watercress",
    "lemongrass",
    "cress",
    "swiss",
    "bass",
    "octopus",
    "hibiscus",
    "coulis",
    "jus",
    "nibs",
    "chives",
    "brussels",
    "tahini",
    "series",
    "species",
    "allspice",
    "anise",
    "peppercorns", // handled below -> peppercorn
];

/// Deterministically normalize a raw or surface ingredient name into a clean
/// canonical lookup noun.
///
/// Guarantees:
/// - Lowercased with normalized punctuation, apostrophes, and hyphens.
/// - Closed culinary abbreviations expanded (`"AP flour"` -> `"all-purpose flour"`,
///   `"EVOO"` -> `"extra-virgin olive oil"`).
/// - Recognized brand prefixes, prep-only tokens, and size clutter stripped
///   without ever emptying a real food name.
/// - Singular head noun where appropriate (`"tomatoes"` -> `"tomato"`,
///   `"large eggs"` -> `"egg"`, `"blueberries"` -> `"blueberry"`, while
///   preserving `"oats"`, `"molasses"`, `"hummus"`, `"glass"`).
/// - Idempotent: `canonicalize_ingredient_name(&canonicalize_ingredient_name(s)) == canonicalize_ingredient_name(s)`.
pub fn canonicalize_ingredient_name(input: &str) -> String {
    let mut s = normalize_punctuation(input).to_lowercase();
    // Strip leading/trailing punctuation noise.
    s = s
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | '.' | ':' | '*' | '•' | '-')
        })
        .to_string();
    if s.is_empty() {
        return s;
    }

    // Strip recognized brand prefix when a real food name remains.
    let stripped = strip_brand_prefix(&s);
    if stripped.len() != s.len() {
        s = stripped.to_string();
    }

    // Apply closed culinary abbreviations & hyphenation rules.
    for &(from, to) in ABBREV_AND_HYPHEN_RULES {
        s = replace_word_phrase(&s, from, to);
    }

    // Strip prep-only and size clutter tokens, never emptying the name.
    for &prep in CANONICAL_STRIP_PREP {
        let candidate = remove_word_phrase(&s, prep);
        let candidate = clean_stranded_connectors(&candidate);
        if !candidate.is_empty() {
            s = candidate;
        }
    }

    // Re-apply hyphen/abbrev rules in case stripping exposed a phrase.
    for &(from, to) in ABBREV_AND_HYPHEN_RULES {
        s = replace_word_phrase(&s, from, to);
    }

    // Singularize the trailing head noun (preserving multi-word prefix).
    singularize_head_noun(&s)
}

fn normalize_punctuation(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        match ch {
            '\u{2018}' | '\u{2019}' | '\u{02BC}' => {
                out.push('\'');
                prev_space = false;
            }
            '\u{2013}' | '\u{2014}' => {
                out.push('-');
                prev_space = false;
            }
            '\u{00AE}' | '\u{2122}' => {}
            c if c.is_whitespace() => {
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
            }
            c => {
                out.push(c);
                prev_space = false;
            }
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn has_word_or_phrase(haystack: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = haystack[start..].find(needle) {
        let pos = start + rel;
        let end = pos + needle.len();
        let before_ok = pos == 0
            || !haystack[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '-');
        let after_ok = end == haystack.len()
            || !haystack[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '-');
        if before_ok && after_ok {
            return true;
        }
        start = pos + needle.chars().next().map_or(1, char::len_utf8);
    }
    false
}

fn replace_word_phrase(haystack: &str, from: &str, to: &str) -> String {
    if !haystack.contains(from) {
        return haystack.to_string();
    }
    let mut out = String::with_capacity(haystack.len() + to.len());
    let mut cursor = 0;
    while let Some(rel) = haystack[cursor..].find(from) {
        let pos = cursor + rel;
        let end = pos + from.len();
        let before_ok = pos == 0
            || !haystack[..pos]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_alphanumeric() || c == '-');
        let after_ok = end == haystack.len()
            || !haystack[end..]
                .chars()
                .next()
                .is_some_and(|c| c.is_alphanumeric() || c == '-');
        if before_ok && after_ok {
            out.push_str(&haystack[cursor..pos]);
            out.push_str(to);
            cursor = end;
        } else {
            let step = haystack[pos..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&haystack[cursor..pos + step]);
            cursor = pos + step;
        }
    }
    out.push_str(&haystack[cursor..]);
    out
}

fn remove_word_phrase(haystack: &str, phrase: &str) -> String {
    if !haystack.contains(phrase) {
        return haystack.to_string();
    }
    let replaced = replace_word_phrase(haystack, phrase, "");
    collapse_spaces(&replaced)
}

fn clean_stranded_connectors(s: &str) -> String {
    let mut words: Vec<&str> = s.split_whitespace().collect();
    while words
        .first()
        .is_some_and(|w| matches!(*w, "and" | "&" | "," | "or"))
    {
        words.remove(0);
    }
    while words
        .last()
        .is_some_and(|w| matches!(*w, "and" | "&" | "," | "or"))
    {
        words.pop();
    }
    words.join(" ")
}

fn collapse_spaces(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for word in s.split_whitespace() {
        let trimmed = word.trim_matches(',');
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(trimmed);
    }
    out
}

fn singularize_head_noun(s: &str) -> String {
    let Some((prefix, last)) = s.rsplit_once(' ') else {
        return singularize_food_word(s);
    };
    let head = singularize_food_word(last);
    format!("{prefix} {head}")
}

fn singularize_food_word(word: &str) -> String {
    if word.len() <= 2 {
        return word.to_string();
    }
    // Check explicit exceptions (excluding "peppercorns" which we do want singular).
    if SINGULARIZE_EXCEPTIONS.contains(&word) && word != "peppercorns" {
        return word.to_string();
    }
    // Words ending in `'s` possessive are not plurals.
    if word.ends_with("'s") {
        return word.to_string();
    }
    // Specific culinary words ending in `-s` that shouldn't lose `s` or have
    // irregular singulars.
    match word {
        "chiles" => return "chile".to_string(),
        "peaches" => return "peach".to_string(),
        "radishes" => return "radish".to_string(),
        "squashes" => return "squash".to_string(),
        "olives" => return "olive".to_string(),
        "cloves" => return "clove".to_string(),
        "chives" => return "chives".to_string(),
        "jalapeños" => return "jalapeño".to_string(),
        "poblanos" => return "poblano".to_string(),
        "serranos" => return "serrano".to_string(),
        "habaneros" => return "habanero".to_string(),
        _ => {}
    }
    singular(word).into_owned()
}

/// Idiomatic single-food names containing `" and "` that must NOT be split as
/// [`ItemsRelation::Compound`].
const IDIOMATIC_AND_FOODS: &[&str] = &[
    "half and half",
    "half-and-half",
    "mac and cheese",
    "macaroni and cheese",
    "sweet and sour",
    "bread and butter",
    "cookies and cream",
    "salt and vinegar",
    "oil and vinegar",
    "peanut butter and jelly",
    "pork and beans",
    "franks and beans",
    "surf and turf",
    "black and tan",
    "surf & turf",
];

/// Build a single [`IngredientItem`] without splitting on `"or"` or `"and"`.
///
/// Used for single-food branches and for compound `"and"` branches inside an
/// alternative line so `"A and B or C"` is not flattened into separate `"or"`
/// choices.
pub(crate) fn build_single_item(
    surface_name: &str,
    shared_prep: &[String],
    modifier: Option<&str>,
) -> IngredientItem {
    let trimmed = surface_name.trim();
    if trimmed.is_empty() {
        return IngredientItem::from_surface("", shared_prep.to_vec(), modifier);
    }
    let mut item_prep = shared_prep.to_vec();
    collect_inline_prep(trimmed, &mut item_prep);
    IngredientItem::from_surface(trimmed, item_prep, modifier)
}

/// Split a parsed surface name (plus shared prep tokens & modifier context)
/// into structured `(Vec<IngredientItem>, ItemsRelation)`.
///
/// Always returns at least one [`IngredientItem`].
pub(crate) fn build_items_and_relation(
    surface_name: &str,
    shared_prep: &[String],
    modifier: Option<&str>,
) -> (Vec<IngredientItem>, ItemsRelation) {
    let trimmed = surface_name.trim();
    if trimmed.is_empty() {
        return (
            vec![IngredientItem::from_surface(
                "",
                shared_prep.to_vec(),
                modifier,
            )],
            ItemsRelation::Single,
        );
    }

    // 1. Check for `" or "` / `" and/or "` alternatives.
    if let Some(alt_items) = try_split_alternates(trimmed, shared_prep, modifier) {
        return (alt_items, ItemsRelation::Alternate);
    }

    // 2. Check for genuine `" and "` / `" & "` compound food lines (e.g.
    //    `"salt and freshly ground black pepper"`, `"Salt and pepper"`).
    if let Some(comp_items) = try_split_compound(trimmed, shared_prep, modifier) {
        return (comp_items, ItemsRelation::Compound);
    }

    // 3. Single item (extract any inline prep tokens that stayed in the surface
    //    name — e.g. `"peeled and diced potatoes"` — into `item.prep` while
    //    preserving the surface `name`).
    (
        vec![build_single_item(trimmed, shared_prep, modifier)],
        ItemsRelation::Single,
    )
}

/// Split `"A or B"`, `"A, B, or C"`, or `"A or B <shared head noun>"` into
/// structured alternate items.
fn try_split_alternates(
    surface: &str,
    shared_prep: &[String],
    modifier: Option<&str>,
) -> Option<Vec<IngredientItem>> {
    // Only split at top-level (paren depth 0).
    let (pivot_pos, pivot_len) = find_top_level_or(surface)?;
    let left_raw = surface[..pivot_pos].trim().trim_end_matches(',').trim();
    let right_raw = surface[pivot_pos + pivot_len..].trim();
    if left_raw.is_empty() || right_raw.is_empty() {
        return None;
    }

    // Collect comma-separated left items if present (e.g.
    // `"canola, vegetable, or melted coconut oil"`), but attach pure-prep comma
    // segments (e.g. `"melted"` in `"coconut oil, melted, or olive oil"`, or
    // `"halved"` in `"small cherry tomatoes, halved, or chopped heirloom tomatoes"`)
    // to the preceding item's `prep` instead of treating them as separate foods!
    let mut parts: Vec<(String, Vec<String>)> = Vec::new();
    for seg in split_top_level_commas(left_raw) {
        let seg = seg.trim();
        if seg.is_empty() {
            continue;
        }
        if is_all_descriptors(seg)
            && let Some((_, prev_prep)) = parts.last_mut()
        {
            prev_prep.push(seg.to_string());
        } else {
            parts.push((seg.to_string(), Vec::new()));
        }
    }
    parts.push((right_raw.to_string(), Vec::new()));
    if parts.len() < 2 {
        return None;
    }

    // Check if the left parts are bare modifiers/adjectives sharing the right
    // part's trailing noun phrase (e.g. `"light or dark brown sugar"` ->
    // `["light brown sugar", "dark brown sugar"]`, `"White or black sesame seeds"`
    // -> `["White sesame seeds", "black sesame seeds"]`, `"fresh or frozen pitted
    // sweet cherries"` -> `["fresh pitted sweet cherries", "frozen pitted sweet cherries"]`).
    let right_words: Vec<&str> = right_raw.split_whitespace().collect();
    let shared_tail: Option<String> = if right_words.len() >= 2 {
        let all_lefts_need_head = parts[..parts.len() - 1].iter().all(|(left, _)| {
            let lw: Vec<&str> = left.split_whitespace().collect();
            !lw.is_empty()
                && lw.len() <= 2
                && !lw
                    .last()
                    .is_some_and(|w| w.eq_ignore_ascii_case(right_words[right_words.len() - 1]))
                && is_shared_head_left(left, &right_words)
        });
        if all_lefts_need_head {
            extract_shared_right_tail(&right_words)
        } else {
            None
        }
    } else {
        None
    };

    let part_count = parts.len();
    let mut items = Vec::with_capacity(part_count);
    for (idx, (part, attached_prep)) in parts.into_iter().enumerate() {
        let full_surface = if idx + 1 < part_count
            && let Some(tail) = &shared_tail
        {
            format!("{part} {tail}")
        } else {
            part
        };
        let (clean_surface, mut local_prep) = peel_leading_prep_from_conjunct(&full_surface);
        let mut combined_prep = shared_prep.to_vec();
        for p in attached_prep.into_iter().chain(local_prep.drain(..)) {
            if !combined_prep.iter().any(|e| e.eq_ignore_ascii_case(&p)) {
                combined_prep.push(p);
            }
        }
        collect_inline_prep(&clean_surface, &mut combined_prep);
        items.push(IngredientItem::from_surface(
            &clean_surface,
            combined_prep,
            modifier,
        ));
    }

    Some(items)
}

/// Extract the shared trailing noun phrase from the right side of a shared-head
/// alternative by skipping the contrasting leading modifier(s) on the right:
/// - `["dark", "brown", "sugar"]` -> `"brown sugar"`
/// - `["black", "sesame", "seeds"]` -> `"sesame seeds"`
/// - `["frozen", "pitted", "sweet", "cherries"]` -> `"pitted sweet cherries"`
/// - `["roasted", "and", "salted", "shelled", "sunflower", "seeds"]` -> `"shelled sunflower seeds"`
/// - `["all-purpose", "flour"]` -> `"flour"`
/// - `["rapid", "rise", "yeast"]` -> `"yeast"`
/// - `["other", "neutral", "oil"]` -> `"oil"`
/// - `["Best", "Foods", "mayonnaise"]` -> `"mayonnaise"`
/// - `["melted", "coconut", "oil"]` -> `"oil"`
fn extract_shared_right_tail(right_words: &[&str]) -> Option<String> {
    if right_words.len() < 2 {
        return None;
    }

    // Check if the right side starts with a recognized brand (e.g. "Best Foods mayonnaise").
    let right_joined = right_words.join(" ");
    let right_lower = normalize_punctuation(&right_joined).to_lowercase();
    for &(brand_key, _) in KNOWN_BRANDS {
        if let Some(rest) = right_lower.strip_prefix(brand_key)
            && rest.starts_with(char::is_whitespace)
        {
            let brand_word_count = brand_key.split_whitespace().count();
            if brand_word_count < right_words.len() {
                return Some(right_words[brand_word_count..].join(" "));
            }
        }
    }

    // Skip any leading prep words on the right ("melted" in "melted coconut oil").
    let mut skip = 0usize;
    while skip + 2 <= right_words.len()
        && matches!(
            right_words[skip].to_ascii_lowercase().as_str(),
            "melted"
                | "softened"
                | "chopped"
                | "minced"
                | "diced"
                | "sliced"
                | "grated"
                | "shredded"
                | "finely"
                | "coarsely"
                | "roughly"
                | "freshly"
        )
    {
        skip += 1;
    }

    // Known two-word contrasting prefixes ("rapid rise", "active dry", "other neutral").
    if skip + 2 < right_words.len() {
        let two = format!(
            "{} {}",
            right_words[skip].to_ascii_lowercase(),
            right_words[skip + 1].to_ascii_lowercase()
        );
        if matches!(
            two.as_str(),
            "rapid rise" | "active dry" | "other neutral" | "whole wheat" | "little gem"
        ) {
            return Some(right_words[skip + 2..].join(" "));
        }
    }

    // Contrasting `<adj> and <adj>` prefix (e.g. `"roasted and salted shelled sunflower seeds"`).
    if skip + 3 < right_words.len()
        && (right_words[skip + 1].eq_ignore_ascii_case("and") || right_words[skip + 1] == "&")
        && is_shared_head_modifier(&right_words[skip].to_ascii_lowercase())
        && is_shared_head_modifier(&right_words[skip + 2].to_ascii_lowercase())
    {
        return Some(right_words[skip + 3..].join(" "));
    }

    // Single contrasting modifier prefix (e.g. "dark", "white", "black", "frozen",
    // "all-purpose", "vegetable", "coconut", "Dijon", "Bibb", "orange", "cake", "oyster").
    if skip + 1 < right_words.len() {
        return Some(right_words[skip + 1..].join(" "));
    }

    Some((*right_words.last()?).to_string())
}

/// Heuristic for whether a left-hand alternative shares the trailing head noun
/// of the right-hand alternative (e.g. `"red"` in `"red or white onion"`,
/// `"chicken"` in `"chicken or vegetable stock"`, `"fresh"` in `"fresh or frozen blueberries"`,
/// `"canola"` in `"canola, vegetable, or melted coconut oil"`, `"Hellmann's"` in
/// `"Hellmann's or Best Foods mayonnaise"`).
///
/// Returns false for genuine standalone foods like `"buttermilk"` in
/// `"buttermilk or plain yogurt"`, `"amaretto"` in `"amaretto or dark rum"`,
/// `"walnuts"` in `"walnuts or macadamia nuts"`, `"basil"` in `"basil or chopped parsley"`.
fn is_shared_head_left(left: &str, right_words: &[&str]) -> bool {
    let lower = left.to_ascii_lowercase();
    // If right starts with a prep word (e.g. "basil or chopped parsley") and left
    // is NOT a known modifier/form/brand, don't graft the head noun.
    let right_first = right_words[0].to_ascii_lowercase();
    if is_pure_prep_word(&right_first) && !is_shared_head_modifier(&lower) {
        return false;
    }
    // Single-word left is a known color/flavor/form/variety/oil/stock/brand modifier
    // OR left is a recognized brand (e.g. "Hellmann's").
    if extract_brand(left).is_some() {
        return true;
    }
    is_shared_head_modifier(&lower)
}

fn is_shared_head_modifier(lower: &str) -> bool {
    matches!(
        lower,
        "red"
            | "white"
            | "yellow"
            | "green"
            | "black"
            | "pink"
            | "brown"
            | "dark"
            | "light"
            | "golden"
            | "sweet"
            | "hot"
            | "mild"
            | "spicy"
            | "smoked"
            | "fresh"
            | "frozen"
            | "dried"
            | "canned"
            | "jarred"
            | "bottled"
            | "packaged"
            | "prepared"
            | "whole"
            | "ground"
            | "sweetened"
            | "unsweetened"
            | "peeled"
            | "unpeeled"
            | "boneless"
            | "bone-in"
            | "skinless"
            | "skin-on"
            | "raw"
            | "roasted"
            | "toasted"
            | "salted"
            | "unsalted"
            | "bread"
            | "cake"
            | "pastry"
            | "all-purpose"
            | "whole-wheat"
            | "chicken"
            | "vegetable"
            | "beef"
            | "fish"
            | "mushroom"
            | "canola"
            | "olive"
            | "sunflower"
            | "safflower"
            | "grapeseed"
            | "avocado"
            | "peanut"
            | "sesame"
            | "corn"
            | "soybean"
            | "coconut"
            | "grainy"
            | "dijon"
            | "lemon"
            | "lime"
            | "orange"
            | "instant"
            | "active dry"
            | "little gem"
            | "bibb"
            | "hoisin"
            | "oyster"
            | "kosher"
            | "sea"
            | "table"
            | "assam"
            | "loose assam"
            | "darjeeling"
            | "ceylon"
            | "oolong"
    )
}

/// Split a genuine compound food name like `"salt and freshly ground black pepper"`
/// or `"Butter and sugar"` into structured items.
fn try_split_compound(
    surface: &str,
    shared_prep: &[String],
    modifier: Option<&str>,
) -> Option<Vec<IngredientItem>> {
    let lower = normalize_punctuation(surface).to_lowercase();
    if IDIOMATIC_AND_FOODS
        .iter()
        .any(|idiom| lower.contains(idiom))
    {
        return None;
    }

    let (pos, len) = find_top_level_and(surface)?;
    let left_raw = surface[..pos].trim();
    let right_raw = surface[pos + len..].trim();
    if left_raw.is_empty() || right_raw.is_empty() {
        return None;
    }

    // Guard: if the left side consists SOLELY of prep/form/size words (e.g.
    // `"peeled and diced potatoes"`, `"quartered and pitted nectarines"`,
    // `"roasted and salted sunflower seeds"`), this is a single item with two
    // coordinated descriptors, NOT two separate foods!
    if is_all_descriptors(left_raw) {
        return None;
    }

    // Also guard against `"<food> with X and Y"` where `" and "` is inside a
    // prepositional phrase belonging to one item.
    if left_raw
        .split_whitespace()
        .any(|w| w.eq_ignore_ascii_case("with") || w.eq_ignore_ascii_case("in"))
    {
        return None;
    }

    let (left_clean, left_prep) = peel_leading_prep_from_conjunct(left_raw);
    let (right_clean, right_prep) = peel_leading_prep_from_conjunct(right_raw);
    if left_clean.is_empty() || right_clean.is_empty() {
        return None;
    }

    let mut l_prep = shared_prep.to_vec();
    for p in left_prep {
        if !l_prep.contains(&p) {
            l_prep.push(p);
        }
    }
    collect_inline_prep(&left_clean, &mut l_prep);

    let mut r_prep = shared_prep.to_vec();
    for p in right_prep {
        if !r_prep.contains(&p) {
            r_prep.push(p);
        }
    }
    collect_inline_prep(&right_clean, &mut r_prep);

    Some(vec![
        IngredientItem::from_surface(&left_clean, l_prep, modifier),
        IngredientItem::from_surface(&right_clean, r_prep, modifier),
    ])
}

fn find_top_level_or(s: &str) -> Option<(usize, usize)> {
    find_top_level_keyword(s, &[" and/or ", " or "])
}

fn find_top_level_and(s: &str) -> Option<(usize, usize)> {
    find_top_level_keyword(s, &[" and ", " & "])
}

fn find_top_level_keyword(s: &str, needles: &[&str]) -> Option<(usize, usize)> {
    let mut depth = 0usize;
    for (i, &b) in s.as_bytes().iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => {
                for &needle in needles {
                    if let Some(slice) = s.get(i..i + needle.len())
                        && slice.eq_ignore_ascii_case(needle)
                    {
                        return Some((i, needle.len()));
                    }
                }
            }
            _ => {}
        }
    }
    None
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, b) in s.bytes().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

fn is_pure_prep_word(w: &str) -> bool {
    matches!(
        w,
        "chopped"
            | "minced"
            | "diced"
            | "cubed"
            | "sliced"
            | "grated"
            | "shredded"
            | "melted"
            | "softened"
            | "sifted"
            | "packed"
            | "peeled"
            | "deveined"
            | "pitted"
            | "seeded"
            | "deribbed"
            | "cored"
            | "stemmed"
            | "trimmed"
            | "halved"
            | "quartered"
            | "crushed"
            | "smashed"
            | "beaten"
            | "whisked"
            | "rinsed"
            | "drained"
            | "cooked"
            | "uncooked"
            | "roasted"
            | "toasted"
            | "salted"
            | "unsalted"
            | "raw"
            | "fresh"
            | "frozen"
            | "dried"
            | "boneless"
            | "skinless"
            | "bone-in"
            | "skin-on"
            | "finely"
            | "coarsely"
            | "roughly"
            | "thinly"
            | "thickly"
            | "freshly"
            | "lightly"
            | "firmly"
            | "very"
    )
}

fn is_all_descriptors(phrase: &str) -> bool {
    let words: Vec<String> = phrase
        .split_whitespace()
        .map(|w| w.trim_matches(',').to_ascii_lowercase())
        .filter(|w| !w.is_empty())
        .collect();
    !words.is_empty()
        && words
            .iter()
            .all(|w| is_pure_prep_word(w) || matches!(w.as_str(), "and" | "&" | "or"))
}

/// Peel leading prep phrases from a conjunct inside an alternative or compound
/// (e.g. `"freshly ground black pepper"` -> `("black pepper", ["freshly ground"])`,
/// `"melted coconut oil"` -> `("coconut oil", ["melted"])`,
/// `"chopped parsley"` -> `("parsley", ["chopped"])`).
fn peel_leading_prep_from_conjunct(conjunct: &str) -> (String, Vec<String>) {
    let mut rest = conjunct.trim();
    let mut preps = Vec::new();
    const LEADING_PREPS: &[&str] = &[
        "freshly ground",
        "freshly grated",
        "freshly squeezed",
        "finely chopped",
        "coarsely chopped",
        "roughly chopped",
        "finely diced",
        "finely minced",
        "finely grated",
        "finely shredded",
        "coarsely shredded",
        "thinly sliced",
        "chopped",
        "minced",
        "diced",
        "sliced",
        "grated",
        "shredded",
        "melted",
        "softened",
        "sifted",
        "packed",
        "crushed",
        "smashed",
        "peeled",
    ];
    loop {
        let mut matched = false;
        let rest_lower = rest.to_ascii_lowercase();
        for &p in LEADING_PREPS {
            if let Some(after) = rest_lower.strip_prefix(p)
                && after.starts_with(char::is_whitespace)
            {
                let next = rest[p.len()..].trim_start();
                if !next.is_empty() {
                    preps.push(rest[..p.len()].to_string());
                    rest = next;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            break;
        }
    }
    (rest.to_string(), preps)
}

/// Collect any prep tokens that remained inside a single item's surface name
/// (e.g. `"peeled and diced potatoes"` -> pushes `"peeled"`, `"diced"`).
fn collect_inline_prep(surface: &str, out: &mut Vec<String>) {
    let lower = normalize_punctuation(surface).to_lowercase();
    for &p in &[
        "boneless",
        "skinless",
        "bone-in",
        "skin-on",
        "peeled",
        "deveined",
        "pitted",
        "seeded",
        "deribbed",
        "quartered",
        "halved",
        "diced",
        "chopped",
        "minced",
        "sliced",
        "grated",
        "shredded",
        "melted",
        "softened",
        "sifted",
        "packed",
        "crushed",
        "smashed",
    ] {
        if has_word_or_phrase(&lower, p)
            && !out.iter().any(|existing| existing.eq_ignore_ascii_case(p))
        {
            out.push(p.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rstest::rstest;

    #[rstest]
    #[case("AP flour", "all-purpose flour")]
    #[case("A.P. flour", "all-purpose flour")]
    #[case("all purpose flour", "all-purpose flour")]
    #[case("EVOO", "extra-virgin olive oil")]
    #[case("extra virgin olive oil", "extra-virgin olive oil")]
    #[case("Diamond Crystal kosher salt", "kosher salt")]
    #[case("Kerrygold unsalted butter", "unsalted butter")]
    #[case("2 large eggs", "2 egg")]
    #[case("large eggs", "egg")]
    #[case("peeled and diced potatoes", "potato")]
    #[case("freshly ground black pepper", "black pepper")]
    #[case("tomatoes", "tomato")]
    #[case("blueberries", "blueberry")]
    #[case("oats", "oats")]
    #[case("molasses", "molasses")]
    #[case("hummus", "hummus")]
    #[case("half and half", "half-and-half")]
    fn canonicalize_known_cases(#[case] input: &str, #[case] expected: &str) {
        let got = canonicalize_ingredient_name(input);
        assert_eq!(got, expected, "input: {input:?}");
        // Idempotent
        assert_eq!(
            canonicalize_ingredient_name(&got),
            got,
            "not idempotent for {input:?}"
        );
    }

    #[test]
    fn split_alternates_and_compounds() {
        let (items, rel) = build_items_and_relation("buttermilk or plain yogurt", &[], None);
        assert_eq!(rel, ItemsRelation::Alternate);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "buttermilk");
        assert_eq!(items[1].name, "plain yogurt");

        let (items, rel) =
            build_items_and_relation("salt and freshly ground black pepper", &[], None);
        assert_eq!(rel, ItemsRelation::Compound);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].name, "salt");
        assert_eq!(items[1].name, "black pepper");
        assert_eq!(items[1].prep, vec!["freshly ground"]);

        let (items, rel) = build_items_and_relation("peeled and diced potatoes", &[], None);
        assert_eq!(rel, ItemsRelation::Single);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].canonical_name, "potato");
    }
}
