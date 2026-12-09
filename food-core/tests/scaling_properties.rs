//! Property-based specification tests for recipe scaling (`food_core::recipes`).
//!
//! Mirrors the five scaling laws natively in Rust against `from_html` and
//! `scale`, checking exact rationals, non-finite factor refusals, heating-prose
//! false-positive guards, display read-back, and yield pluralization/abbreviation
//! invariants. Also includes a deterministic state-reachability meta-test so
//! generator blind spots fail CI.

#![allow(clippy::panic)]

use std::collections::BTreeSet;

use food_core::ingredients::parse_lines;
use food_core::recipes::{RecipeView, RichChunk, from_html, rich_text, scale};
use ingredient::quantity::Quantity;
use ingredient::unit::Measure;
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::{Config, TestRunner};
use serde_json::json;

// ---------------------------------------------------------------------------
// Generated recipe history types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
struct GenAmount {
    k: u32,
    den: u32,
    form: u8,
}

impl GenAmount {
    fn value(self) -> f64 {
        f64::from(self.k) / f64::from(self.den)
    }

    fn spell(self) -> String {
        let g = gcd(self.k, self.den);
        let n = self.k / g;
        let d = self.den / g;
        let whole = n / d;
        let rem = n % d;
        if rem == 0 {
            return whole.to_string();
        }
        let forms: &[&str] = if d == 3 {
            &["glyph", "ascii"]
        } else {
            &["glyph", "ascii", "decimal"]
        };
        match forms[usize::from(self.form) % forms.len()] {
            "glyph" => {
                let glyph = fraction_glyph(rem, d).unwrap_or("");
                if whole == 0 {
                    glyph.to_string()
                } else {
                    format!("{whole}{glyph}")
                }
            }
            "ascii" => {
                if whole == 0 {
                    format!("{rem}/{d}")
                } else {
                    format!("{whole} {rem}/{d}")
                }
            }
            _ => format!("{}", f64::from(n) / f64::from(d)),
        }
    }
}

const fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    a
}

fn fraction_glyph(n: u32, d: u32) -> Option<&'static str> {
    match (n, d) {
        (1, 2) => Some("½"),
        (1, 3) => Some("⅓"),
        (2, 3) => Some("⅔"),
        (1, 4) => Some("¼"),
        (3, 4) => Some("¾"),
        (1, 8) => Some("⅛"),
        (3, 8) => Some("⅜"),
        (5, 8) => Some("⅝"),
        (7, 8) => Some("⅞"),
        _ => None,
    }
}

struct UnitSpec {
    canon: &'static str,
    words: &'static [&'static str],
}

const UNITS: &[UnitSpec] = &[
    UnitSpec {
        canon: "cup",
        words: &["cup", "cups"],
    },
    UnitSpec {
        canon: "tbsp",
        words: &["tbsp", "tablespoons", "Tbsp"],
    },
    UnitSpec {
        canon: "tsp",
        words: &["tsp", "teaspoons"],
    },
    UnitSpec {
        canon: "g",
        words: &["g", "grams"],
    },
    UnitSpec {
        canon: "oz",
        words: &["oz", "ounces"],
    },
    UnitSpec {
        canon: "ml",
        words: &["ml"],
    },
    UnitSpec {
        canon: "lb",
        words: &["lb", "pounds"],
    },
];
const VOLUME_COUNT: usize = 3;
const NAMES: &[&str] = &[
    "flour",
    "sugar",
    "water",
    "milk",
    "olive oil",
    "butter",
    "rice",
];
const ALT_NAMES: &[&str] = &["cream", "honey", "yogurt"];
const CANNED: &[&str] = &["tomatoes", "chickpeas", "black beans", "coconut milk"];
const COUNTED: &[(&str, &str)] = &[
    ("egg", "eggs"),
    ("lemon", "lemons"),
    ("onion", "onions"),
    ("lime", "limes"),
];
const CAN_SIZES: &[f64] = &[14.5, 15.0, 28.0, 6.0, 8.75];

const HEAT_VERBS: &[&str] = &[
    "Bake at",
    "Preheat the oven to",
    "Heat the oil to",
    "Heating the oil to",
    "Roast at",
    "Cook at",
    "Grill at about",
    "Warm to",
];
const CELSIUS_SPELLINGS: &[&str] = &[
    "°C",
    "° C",
    " °C",
    "C",
    " C",
    "c",
    " c",
    "ºC",
    " ºC",
    " degrees C",
    " degrees Celsius",
];
const FAHRENHEIT_SPELLINGS: &[&str] =
    &["°F", " °F", "F", " F", " degrees F", " degrees Fahrenheit"];

#[derive(Debug, Clone)]
enum GenLine {
    Simple {
        amt: GenAmount,
        unit: usize,
        word: usize,
        name: usize,
    },
    Range {
        lo: GenAmount,
        span_k: u32,
        unit: usize,
        word: usize,
        name: usize,
        use_to: bool,
    },
    Dual {
        amt: GenAmount,
        unit: usize,
        word: usize,
        grams: u32,
        name: usize,
    },
    Container {
        count: u32,
        size: usize,
        name: usize,
    },
    Plus {
        amt: GenAmount,
        unit: usize,
        word: usize,
        name: usize,
        extra: GenAmount,
        extra_unit: usize,
    },
    Alt {
        amt: GenAmount,
        unit: usize,
        word: usize,
        name: usize,
        alt: GenAmount,
        alt_unit: usize,
        alt_name: usize,
    },
    Count {
        n: u32,
        noun: usize,
    },
}

#[derive(Debug, Clone, Copy)]
enum TempScale {
    Celsius,
    Fahrenheit,
    BareDegree,
    OrdinalDegree,
}

#[derive(Debug, Clone)]
enum GenStep {
    Heat {
        verb: usize,
        scale: TempScale,
        t_step: u32,
        spelling: usize,
        minutes: Option<u32>,
    },
    Time {
        n: u32,
        hours: bool,
        span: Option<u32>,
    },
    Pan {
        n: u32,
        cm: bool,
    },
    Add {
        amt: GenAmount,
        unit: usize,
        word: usize,
        name: usize,
    },
    HeatCupTrap {
        template: u8,
        amt: GenAmount,
    },
    SmallNumberTrap {
        use_fraction: bool,
        rack: u32,
    },
}

#[derive(Debug, Clone, Copy)]
enum YieldUnitSpec {
    Count(usize),
    Abbreviated(usize),
    SpelledVolume(usize),
}

const COUNT_YIELDS: &[(&str, &str)] = &[
    ("pancake", "pancakes"),
    ("cookie", "cookies"),
    ("loaf", "loaves"),
    ("muffin", "muffins"),
    ("serving", "servings"),
    ("pie", "pies"),
    ("tortilla", "tortillas"),
    ("candy", "candies"),
    ("batch", "batches"),
];
const ABBREV_YIELDS: &[&str] = &["g", "kg", "ml", "oz", "lb", "fl oz"];
const SPELLED_VOLUME_YIELDS: &[(&str, &str)] =
    &[("cup", "cups"), ("pint", "pints"), ("quart", "quarts")];

#[derive(Debug, Clone, Copy)]
enum YieldForm {
    Plain,
    Makes,
    To,
    Dash,
}

#[derive(Debug, Clone, Copy)]
struct GenYield {
    n: u32,
    span: Option<u32>,
    unit: YieldUnitSpec,
    form: YieldForm,
}

#[derive(Debug, Clone, Copy)]
enum GenFactor {
    Hundredths(u32),
    Nice(usize),
    Invalid(usize),
}

const NICE_FACTORS: &[f64] = &[1.0 / 3.0, 2.0 / 3.0, 4.0 / 3.0, 1.5, 0.125, 1.0];
const INVALID_FACTORS: &[f64] = &[
    0.0,
    -1.0,
    0.005,
    100.01,
    250.0,
    f64::NAN,
    f64::INFINITY,
    f64::NEG_INFINITY,
];

#[derive(Debug, Clone)]
struct GenRecipe {
    lines: Vec<GenLine>,
    steps: Vec<GenStep>,
    recipe_yield: Option<GenYield>,
    factors: Vec<GenFactor>,
}

// ---------------------------------------------------------------------------
// Strategies
// ---------------------------------------------------------------------------

fn arb_amount() -> impl Strategy<Value = GenAmount> {
    (
        1u32..=40,
        prop_oneof![Just(1u32), Just(2), Just(3), Just(4), Just(8)],
        0u8..6,
    )
        .prop_map(|(k, den, form)| GenAmount { k, den, form })
}

fn arb_small_cup_amount() -> impl Strategy<Value = GenAmount> {
    (1u32..=12, prop_oneof![Just(1u32), Just(2), Just(4)], 0u8..6)
        .prop_map(|(k, den, form)| GenAmount { k, den, form })
}

fn arb_line() -> impl Strategy<Value = GenLine> {
    let unit = 0..UNITS.len();
    let vol_unit = 0..VOLUME_COUNT;
    let word = 0usize..3;
    let name = 0..NAMES.len();

    prop_oneof![
        (arb_amount(), unit.clone(), word.clone(), name.clone()).prop_map(
            |(amt, unit, word, name)| GenLine::Simple {
                amt,
                unit,
                word,
                name
            }
        ),
        (
            arb_amount(),
            1u32..=12,
            unit.clone(),
            word.clone(),
            name.clone(),
            any::<bool>(),
        )
            .prop_map(|(lo, span_k, unit, word, name, use_to)| GenLine::Range {
                lo,
                span_k,
                unit,
                word,
                name,
                use_to,
            }),
        (
            arb_amount(),
            vol_unit.clone(),
            word.clone(),
            5u32..=500,
            name.clone()
        )
            .prop_map(|(amt, unit, word, grams, name)| GenLine::Dual {
                amt,
                unit,
                word,
                grams,
                name,
            }),
        (1u32..=4, 0..CAN_SIZES.len(), 0..CANNED.len())
            .prop_map(|(count, size, name)| GenLine::Container { count, size, name }),
        (
            arb_amount(),
            unit.clone(),
            word.clone(),
            name.clone(),
            arb_amount(),
            vol_unit,
        )
            .prop_map(|(amt, unit, word, name, extra, extra_unit)| GenLine::Plus {
                amt,
                unit,
                word,
                name,
                extra,
                extra_unit,
            }),
        (
            arb_amount(),
            unit.clone(),
            word,
            name,
            arb_amount(),
            unit,
            0..ALT_NAMES.len(),
        )
            .prop_map(|(amt, unit, word, name, alt, alt_unit, alt_name)| {
                GenLine::Alt {
                    amt,
                    unit,
                    word,
                    name,
                    alt,
                    alt_unit,
                    alt_name,
                }
            }),
        (1u32..=12, 0..COUNTED.len()).prop_map(|(n, noun)| GenLine::Count { n, noun }),
    ]
}

fn arb_step() -> impl Strategy<Value = GenStep> {
    let scale = prop_oneof![
        3 => Just(TempScale::Celsius),
        2 => Just(TempScale::Fahrenheit),
        2 => Just(TempScale::BareDegree),
        1 => Just(TempScale::OrdinalDegree),
    ];
    prop_oneof![
        3 => (
            0..HEAT_VERBS.len(),
            scale,
            0u32..=26,
            0usize..CELSIUS_SPELLINGS.len(),
            prop::option::of(5u32..=90),
        )
            .prop_map(|(verb, scale, t_step, spelling, minutes)| GenStep::Heat {
                verb,
                scale,
                t_step,
                spelling,
                minutes,
            }),
        2 => (1u32..=120, any::<bool>(), prop::option::of(1u32..=30))
            .prop_map(|(n, hours, span)| GenStep::Time { n, hours, span }),
        2 => (1u32..=13, any::<bool>()).prop_map(|(n, cm)| GenStep::Pan { n, cm }),
        2 => (arb_amount(), 0..UNITS.len(), 0usize..3, 0..NAMES.len())
            .prop_map(|(amt, unit, word, name)| GenStep::Add {
                amt,
                unit,
                word,
                name,
            }),
        2 => (0u8..5, arb_small_cup_amount())
            .prop_map(|(template, amt)| GenStep::HeatCupTrap { template, amt }),
        1 => (any::<bool>(), 1u32..=6)
            .prop_map(|(use_fraction, rack)| GenStep::SmallNumberTrap { use_fraction, rack }),
    ]
}

fn arb_yield() -> impl Strategy<Value = GenYield> {
    let unit = prop_oneof![
        5 => (0..COUNT_YIELDS.len()).prop_map(YieldUnitSpec::Count),
        3 => (0..ABBREV_YIELDS.len()).prop_map(YieldUnitSpec::Abbreviated),
        2 => (0..SPELLED_VOLUME_YIELDS.len()).prop_map(YieldUnitSpec::SpelledVolume),
    ];
    let form = prop_oneof![
        Just(YieldForm::Plain),
        Just(YieldForm::Makes),
        Just(YieldForm::To),
        Just(YieldForm::Dash),
    ];
    (1u32..=48, prop::option::of(1u32..=12), unit, form).prop_map(|(n, span, unit, form)| {
        GenYield {
            n,
            span,
            unit,
            form,
        }
    })
}

fn arb_factor() -> impl Strategy<Value = GenFactor> {
    prop_oneof![
        4 => (1u32..=10_000).prop_map(GenFactor::Hundredths),
        1 => prop_oneof![Just(GenFactor::Hundredths(1)), Just(GenFactor::Hundredths(10_000))],
        2 => (0..NICE_FACTORS.len()).prop_map(GenFactor::Nice),
        2 => (0..INVALID_FACTORS.len()).prop_map(GenFactor::Invalid),
    ]
}

fn arb_recipe() -> impl Strategy<Value = GenRecipe> {
    (
        prop::collection::vec(arb_line(), 1..=6),
        prop::collection::vec(arb_step(), 0..=4),
        prop::option::of(arb_yield()),
        prop::collection::vec(arb_factor(), 1..=3),
    )
        .prop_map(|(lines, steps, recipe_yield, factors)| GenRecipe {
            lines,
            steps,
            recipe_yield,
            factors,
        })
}

// ---------------------------------------------------------------------------
// Reference model (built purely from generated values, never from parser output)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct ExpectedMeasure {
    unit: String,
    value: f64,
    upper: Option<f64>,
}

impl ExpectedMeasure {
    fn new(unit: &str, value: f64) -> Self {
        Self {
            unit: unit.to_string(),
            value,
            upper: None,
        }
    }

    fn range(unit: &str, value: f64, upper: f64) -> Self {
        Self {
            unit: unit.to_string(),
            value,
            upper: Some(upper),
        }
    }

    fn is_fixed(&self) -> bool {
        matches!(
            self.unit.as_str(),
            "\"" | "cm"
                | "minute"
                | "hour"
                | "second"
                | "day"
                | "celsius"
                | "fahrenheit"
                | "degree"
        )
    }

    fn scaled(&self, factor: f64) -> Self {
        if self.is_fixed() {
            self.clone()
        } else {
            Self {
                unit: self.unit.clone(),
                value: self.value * factor,
                upper: self.upper.map(|u| u * factor),
            }
        }
    }
}

struct LinePlan {
    text: String,
    main: Vec<ExpectedMeasure>,
    per_unit: Vec<ExpectedMeasure>,
    plus: Vec<ExpectedMeasure>,
    alt: Vec<ExpectedMeasure>,
    display: Vec<ExpectedMeasure>,
    alt_display: Option<Vec<ExpectedMeasure>>,
}

struct StepPlan {
    text: String,
    measures: Vec<ExpectedMeasure>,
    fixed: bool,
}

struct YieldPlan {
    text: String,
    lo: f64,
    hi: Option<f64>,
    singular: String,
    plural: String,
}

struct FactorPlan {
    value: f64,
    valid: bool,
}

struct RecipePlan {
    lines: Vec<LinePlan>,
    steps: Vec<StepPlan>,
    recipe_yield: Option<YieldPlan>,
    factors: Vec<FactorPlan>,
}

fn unit_word(u: usize, w: usize) -> &'static str {
    let words = UNITS[u].words;
    words[w % words.len()]
}

fn resolve_line(line: &GenLine) -> LinePlan {
    match *line {
        GenLine::Simple {
            amt,
            unit,
            word,
            name,
        } => {
            let main = vec![ExpectedMeasure::new(UNITS[unit].canon, amt.value())];
            LinePlan {
                text: format!("{} {} {}", amt.spell(), unit_word(unit, word), NAMES[name]),
                display: main.clone(),
                main,
                per_unit: vec![],
                plus: vec![],
                alt: vec![],
                alt_display: None,
            }
        }
        GenLine::Range {
            lo,
            span_k,
            unit,
            word,
            name,
            use_to,
        } => {
            let hi = GenAmount {
                k: lo.k + span_k,
                den: lo.den,
                form: lo.form,
            };
            let sep = if use_to { " to " } else { "-" };
            let main = vec![ExpectedMeasure::range(
                UNITS[unit].canon,
                lo.value(),
                hi.value(),
            )];
            LinePlan {
                text: format!(
                    "{}{sep}{} {} {}",
                    lo.spell(),
                    hi.spell(),
                    unit_word(unit, word),
                    NAMES[name]
                ),
                display: main.clone(),
                main,
                per_unit: vec![],
                plus: vec![],
                alt: vec![],
                alt_display: None,
            }
        }
        GenLine::Dual {
            amt,
            unit,
            word,
            grams,
            name,
        } => {
            let main = vec![
                ExpectedMeasure::new(UNITS[unit].canon, amt.value()),
                ExpectedMeasure::new("g", f64::from(grams)),
            ];
            LinePlan {
                text: format!(
                    "{} {} ({grams} g) {}",
                    amt.spell(),
                    unit_word(unit, word),
                    NAMES[name]
                ),
                display: main.clone(),
                main,
                per_unit: vec![],
                plus: vec![],
                alt: vec![],
                alt_display: None,
            }
        }
        GenLine::Container { count, size, name } => {
            let oz = CAN_SIZES[size];
            let can_word = if count == 1 { "can" } else { "cans" };
            let main = vec![ExpectedMeasure::new("can", f64::from(count))];
            LinePlan {
                text: format!("{count} ({oz} oz) {can_word} {}", CANNED[name]),
                main,
                per_unit: vec![ExpectedMeasure::new("oz", oz)],
                plus: vec![],
                alt: vec![],
                display: vec![
                    ExpectedMeasure::new("can", f64::from(count)),
                    ExpectedMeasure::new("oz", f64::from(count) * oz),
                ],
                alt_display: None,
            }
        }
        GenLine::Plus {
            amt,
            unit,
            word,
            name,
            extra,
            extra_unit,
        } => {
            let main = vec![ExpectedMeasure::new(UNITS[unit].canon, amt.value())];
            LinePlan {
                text: format!(
                    "{} {} {}, plus {} {} for dusting",
                    amt.spell(),
                    unit_word(unit, word),
                    NAMES[name],
                    extra.spell(),
                    unit_word(extra_unit, 0)
                ),
                display: main.clone(),
                main,
                per_unit: vec![],
                plus: vec![ExpectedMeasure::new(UNITS[extra_unit].canon, extra.value())],
                alt: vec![],
                alt_display: None,
            }
        }
        GenLine::Alt {
            amt,
            unit,
            word,
            name,
            alt,
            alt_unit,
            alt_name,
        } => {
            let main = vec![ExpectedMeasure::new(UNITS[unit].canon, amt.value())];
            let alt_m = vec![ExpectedMeasure::new(UNITS[alt_unit].canon, alt.value())];
            LinePlan {
                text: format!(
                    "{} {} {} or {} {} {}",
                    amt.spell(),
                    unit_word(unit, word),
                    NAMES[name],
                    alt.spell(),
                    unit_word(alt_unit, 0),
                    ALT_NAMES[alt_name]
                ),
                display: main.clone(),
                main,
                per_unit: vec![],
                plus: vec![],
                alt: alt_m.clone(),
                alt_display: Some(alt_m),
            }
        }
        GenLine::Count { n, noun } => {
            let main = vec![ExpectedMeasure::new("whole", f64::from(n))];
            let word = if n == 1 {
                COUNTED[noun].0
            } else {
                COUNTED[noun].1
            };
            LinePlan {
                text: format!("{n} {word}"),
                display: main.clone(),
                main,
                per_unit: vec![],
                plus: vec![],
                alt: vec![],
                alt_display: None,
            }
        }
    }
}

fn resolve_step(step: &GenStep) -> StepPlan {
    match *step {
        GenStep::Heat {
            verb,
            scale,
            t_step,
            spelling,
            minutes,
        } => {
            let (temp_val, suffix, unit) = match scale {
                TempScale::Celsius => (
                    f64::from(120 + 5 * t_step),
                    CELSIUS_SPELLINGS[spelling % CELSIUS_SPELLINGS.len()],
                    "celsius",
                ),
                TempScale::Fahrenheit => (
                    f64::from(250 + 5 * t_step),
                    FAHRENHEIT_SPELLINGS[spelling % FAHRENHEIT_SPELLINGS.len()],
                    "fahrenheit",
                ),
                TempScale::BareDegree => (f64::from(250 + 5 * t_step), "", "degree"),
                TempScale::OrdinalDegree => (f64::from(120 + 5 * t_step), "º", "degree"),
            };
            let time_clause = minutes.map_or_else(String::new, |m| format!(" for {m} minutes"));
            let mut measures = vec![ExpectedMeasure::new(unit, temp_val)];
            if let Some(m) = minutes {
                measures.push(ExpectedMeasure::new("minute", f64::from(m)));
            }
            StepPlan {
                text: format!(
                    "{} {}{suffix}{time_clause} until golden.",
                    HEAT_VERBS[verb], temp_val as u32
                ),
                measures,
                fixed: true,
            }
        }
        GenStep::Time { n, hours, span } => {
            let (unit_word, canon) = if hours {
                ("hours", "hour")
            } else {
                ("minutes", "minute")
            };
            let (range_text, measure) = match span {
                Some(s) => (
                    format!("{n} to {}", n + s),
                    ExpectedMeasure::range(canon, f64::from(n), f64::from(n + s)),
                ),
                None => (n.to_string(), ExpectedMeasure::new(canon, f64::from(n))),
            };
            StepPlan {
                text: format!("Simmer for {range_text} {unit_word}."),
                measures: vec![measure],
                fixed: true,
            }
        }
        GenStep::Pan { n, cm } => {
            if cm {
                StepPlan {
                    text: format!("Cut into {n} cm cubes."),
                    measures: vec![ExpectedMeasure::new("cm", f64::from(n))],
                    fixed: true,
                }
            } else {
                StepPlan {
                    text: format!("Use a {n}-inch pan."),
                    measures: vec![ExpectedMeasure::new("\"", f64::from(n))],
                    fixed: true,
                }
            }
        }
        GenStep::Add {
            amt,
            unit,
            word,
            name,
        } => StepPlan {
            text: format!(
                "Add {} {} {}.",
                amt.spell(),
                unit_word(unit, word),
                NAMES[name]
            ),
            measures: vec![ExpectedMeasure::new(UNITS[unit].canon, amt.value())],
            fixed: false,
        },
        GenStep::HeatCupTrap { template, amt } => {
            let qty = amt.spell();
            let text = match template % 5 {
                0 => format!("Heat {qty} c milk."),
                1 => format!("Fry in {qty} c oil."),
                2 => format!("Roast with {qty} c stock."),
                3 => format!("Remove from the heat. Add {qty} c water."),
                _ => format!("Cook until reduced to {qty} c."),
            };
            StepPlan {
                text,
                measures: vec![ExpectedMeasure::new("cup", amt.value())],
                fixed: false,
            }
        }
        GenStep::SmallNumberTrap { use_fraction, rack } => {
            if use_fraction {
                StepPlan {
                    text: "Reduce heat to 1/2 and simmer.".to_string(),
                    measures: vec![ExpectedMeasure::new("whole", 0.5)],
                    fixed: false,
                }
            } else {
                StepPlan {
                    text: format!("Move oven rack to {rack} before baking."),
                    measures: vec![ExpectedMeasure::new("whole", f64::from(rack))],
                    fixed: false,
                }
            }
        }
    }
}

fn resolve_yield(y: GenYield) -> YieldPlan {
    let (singular, plural) = match y.unit {
        YieldUnitSpec::Count(i) => (COUNT_YIELDS[i].0, COUNT_YIELDS[i].1),
        YieldUnitSpec::Abbreviated(i) => (ABBREV_YIELDS[i], ABBREV_YIELDS[i]),
        YieldUnitSpec::SpelledVolume(i) => (SPELLED_VOLUME_YIELDS[i].0, SPELLED_VOLUME_YIELDS[i].1),
    };
    let ranged = matches!(y.form, YieldForm::To | YieldForm::Dash) && y.span.is_some();
    let hi = if ranged {
        y.span.map(|s| y.n + s)
    } else {
        None
    };
    let noun = if hi.is_none() && y.n == 1 {
        singular
    } else {
        plural
    };
    let count = match hi {
        Some(h) if matches!(y.form, YieldForm::To) => format!("{} to {h}", y.n),
        Some(h) => format!("{}-{h}", y.n),
        None => y.n.to_string(),
    };
    let prefix = if matches!(y.form, YieldForm::Makes) {
        "Makes "
    } else {
        ""
    };
    YieldPlan {
        text: format!("{prefix}{count} {noun}"),
        lo: f64::from(y.n),
        hi: hi.map(f64::from),
        singular: singular.to_string(),
        plural: plural.to_string(),
    }
}

fn resolve_factor(f: GenFactor) -> FactorPlan {
    match f {
        GenFactor::Hundredths(n) => FactorPlan {
            value: f64::from(n) / 100.0,
            valid: true,
        },
        GenFactor::Nice(i) => FactorPlan {
            value: NICE_FACTORS[i],
            valid: true,
        },
        GenFactor::Invalid(i) => FactorPlan {
            value: INVALID_FACTORS[i],
            valid: false,
        },
    }
}

fn resolve_recipe(r: &GenRecipe) -> RecipePlan {
    RecipePlan {
        lines: r.lines.iter().map(resolve_line).collect(),
        steps: r.steps.iter().map(resolve_step).collect(),
        recipe_yield: r.recipe_yield.map(resolve_yield),
        factors: r.factors.iter().copied().map(resolve_factor).collect(),
    }
}

fn build_html(plan: &RecipePlan) -> String {
    let mut ld = json!({
        "name": "Property recipe",
        "recipeIngredient": plan.lines.iter().map(|l| &l.text).collect::<Vec<_>>(),
        "recipeInstructions": plan.steps.iter().map(|s| json!({"@type": "HowToStep", "text": s.text})).collect::<Vec<_>>(),
    });
    if let Some(y) = &plan.recipe_yield
        && let Some(obj) = ld.as_object_mut()
    {
        obj.insert("recipeYield".to_string(), json!(y.text));
    }
    format!(r#"<script type="application/ld+json">{ld}</script>"#)
}

// ---------------------------------------------------------------------------
// Comparison helpers
// ---------------------------------------------------------------------------

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-9 * b.abs().max(1.0)
}

fn measure_matches(actual: &Measure, expected: &ExpectedMeasure) -> bool {
    actual.unit().to_str() == expected.unit
        && close(actual.value(), expected.value)
        && match (actual.upper_value(), expected.upper) {
            (None, None) => true,
            (Some(a), Some(e)) => close(a, e),
            _ => false,
        }
}

fn list_matches(actual: &[Measure], expected: &[ExpectedMeasure]) -> bool {
    actual.len() == expected.len()
        && actual
            .iter()
            .zip(expected)
            .all(|(a, e)| measure_matches(a, e))
}

fn extract_quantity_measures(q: &Quantity) -> (Vec<Measure>, Vec<Measure>, Vec<Measure>) {
    let (mut main, mut per_unit, mut plus) = (Vec::new(), Vec::new(), Vec::new());
    if let Quantity::Measured(mq) = q {
        for eq in &mq.equivalents {
            for term in &eq.terms {
                main.push(term.measure.clone());
                if let Some(pu) = &term.per_unit {
                    per_unit.push(pu.clone());
                }
            }
        }
        if let Some(extra) = &mq.plus_extra
            && let Some(amount) = &extra.amount
        {
            for term in &amount.terms {
                plus.push(term.measure.clone());
            }
        }
    }
    (main, per_unit, plus)
}

fn step_measures(chunks: &[RichChunk]) -> Vec<Measure> {
    chunks
        .iter()
        .filter_map(|c| match c {
            RichChunk::Measure { amounts, .. } => Some(amounts.clone()),
            RichChunk::Text { .. } | RichChunk::Ingredient { .. } => None,
        })
        .flatten()
        .collect()
}

fn step_measure_texts(chunks: &[RichChunk]) -> Vec<&str> {
    chunks
        .iter()
        .filter_map(|c| match c {
            RichChunk::Measure { text, .. } => Some(text.as_str()),
            RichChunk::Text { .. } | RichChunk::Ingredient { .. } => None,
        })
        .collect()
}

const GLYPH_VALUES: &[f64] = &[
    1.0 / 2.0,
    1.0 / 3.0,
    2.0 / 3.0,
    1.0 / 4.0,
    3.0 / 4.0,
    1.0 / 5.0,
    2.0 / 5.0,
    3.0 / 5.0,
    4.0 / 5.0,
    1.0 / 6.0,
    5.0 / 6.0,
    1.0 / 7.0,
    1.0 / 8.0,
    3.0 / 8.0,
    5.0 / 8.0,
    7.0 / 8.0,
    1.0 / 9.0,
    1.0 / 10.0,
];

fn is_printable(t: f64) -> bool {
    let frac = t.abs() - t.abs().floor();
    (t * 100.0 - (t * 100.0).round()).abs() < 1e-6
        || frac < 1e-6
        || GLYPH_VALUES.iter().any(|g| (frac - g).abs() < 1e-6)
}

fn base_unit(unit: &str) -> Option<(&'static str, f64)> {
    match unit {
        "tsp" => Some(("us", 1.0)),
        "tbsp" => Some(("us", 3.0)),
        "cup" => Some(("us", 48.0)),
        "pint" => Some(("us", 96.0)),
        "quart" => Some(("us", 192.0)),
        "gallon" => Some(("us", 768.0)),
        "second" => Some(("time", 1.0)),
        "minute" => Some(("time", 60.0)),
        "hour" => Some(("time", 3600.0)),
        "day" => Some(("time", 86400.0)),
        _ => None,
    }
}

fn stands_for(shown: &Measure, owed: &ExpectedMeasure) -> bool {
    let shown_unit = shown.unit().to_str();
    let ratio = if shown_unit == owed.unit {
        1.0
    } else if let (Some((sg, sb)), Some((og, ob))) = (base_unit(&shown_unit), base_unit(&owed.unit))
        && sg == og
    {
        ob / sb
    } else {
        return false;
    };
    let near = |actual: f64, target: f64| {
        if is_printable(target) {
            (actual - target).abs() <= 1e-6 * target.abs().max(1.0)
        } else {
            (actual - target).abs() <= 0.005 + 1e-9
        }
    };
    let upper_ok = match (shown.upper_value(), owed.upper) {
        (None, None) => true,
        (Some(su), Some(ou)) => near(su, ou * ratio),
        _ => false,
    };
    near(shown.value(), owed.value * ratio) && upper_ok
}

fn read_displayed_ingredient_amount(text: &str) -> Vec<Measure> {
    let rows = parse_lines(&format!("{text} x"));
    rows.first()
        .map(|row| extract_quantity_measures(&row.ingredient.quantity).0)
        .unwrap_or_default()
}

fn read_displayed_instruction_amount(text: &str) -> Vec<Measure> {
    step_measures(&rich_text(text, vec![]))
}

fn parse_yield_number(s: &str) -> Option<f64> {
    let glyphs: &[(&str, f64)] = &[
        ("½", 1.0 / 2.0),
        ("⅓", 1.0 / 3.0),
        ("⅔", 2.0 / 3.0),
        ("¼", 1.0 / 4.0),
        ("¾", 3.0 / 4.0),
        ("⅕", 1.0 / 5.0),
        ("⅖", 2.0 / 5.0),
        ("⅗", 3.0 / 5.0),
        ("⅘", 4.0 / 5.0),
        ("⅙", 1.0 / 6.0),
        ("⅚", 5.0 / 6.0),
        ("⅐", 1.0 / 7.0),
        ("⅛", 1.0 / 8.0),
        ("⅜", 3.0 / 8.0),
        ("⅝", 5.0 / 8.0),
        ("⅞", 7.0 / 8.0),
        ("⅑", 1.0 / 9.0),
        ("⅒", 1.0 / 10.0),
    ];
    for &(g, val) in glyphs {
        if let Some(prefix) = s.strip_suffix(g) {
            let whole = if prefix.is_empty() {
                0.0
            } else {
                prefix.parse::<u32>().ok()? as f64
            };
            return Some(whole + val);
        }
    }
    s.parse::<f64>().ok()
}

fn parse_printed_yield(printed: &str) -> Option<(f64, Option<f64>, &str)> {
    let (qty_part, noun) = printed.split_once(' ')?;
    if let Some((lo_s, hi_s)) = qty_part.split_once('-') {
        Some((
            parse_yield_number(lo_s)?,
            Some(parse_yield_number(hi_s)?),
            noun,
        ))
    } else {
        Some((parse_yield_number(qty_part)?, None, noun))
    }
}

#[derive(Debug, PartialEq)]
struct RowInvariant<'a> {
    input: &'a str,
    line_number: usize,
    names: Vec<&'a str>,
    modifier: Option<&'a str>,
}

fn view_invariants(view: &RecipeView) -> (&serde_json::Value, Vec<RowInvariant<'_>>) {
    let rows = view
        .sections
        .iter()
        .flat_map(|s| &s.ingredients)
        .map(|r| RowInvariant {
            input: r.input.as_str(),
            line_number: r.line_number,
            names: r.ingredient.items.iter().map(|i| i.name.as_str()).collect(),
            modifier: r.ingredient.modifier.as_deref(),
        })
        .collect();
    (&view.source, rows)
}

// ---------------------------------------------------------------------------
// State classification for reachability verification
// ---------------------------------------------------------------------------

fn record_states(recipe: &GenRecipe, plan: &RecipePlan, states: &mut BTreeSet<&'static str>) {
    for l in &recipe.lines {
        let tag = match l {
            GenLine::Simple { .. } => "line:simple",
            GenLine::Range { .. } => "line:range",
            GenLine::Dual { .. } => "line:dual",
            GenLine::Container { .. } => "line:container",
            GenLine::Plus { .. } => "line:plus",
            GenLine::Alt { .. } => "line:alt",
            GenLine::Count { .. } => "line:count",
        };
        states.insert(tag);
    }
    for s in &recipe.steps {
        match s {
            GenStep::Heat {
                scale, spelling, ..
            } => match scale {
                TempScale::Celsius => {
                    let sp = CELSIUS_SPELLINGS[spelling % CELSIUS_SPELLINGS.len()];
                    if sp.contains('º') {
                        states.insert("step:celsius_ordinal");
                    } else if sp.contains('°') || sp.contains("degrees") {
                        states.insert("step:celsius_sign");
                    } else {
                        states.insert("step:celsius_bare");
                    }
                }
                TempScale::Fahrenheit => {
                    states.insert("step:fahrenheit");
                }
                TempScale::BareDegree => {
                    states.insert("step:bare_oven_degree");
                }
                TempScale::OrdinalDegree => {
                    states.insert("step:ordinal_degree");
                }
            },
            GenStep::Time { .. } => {
                states.insert("step:time");
            }
            GenStep::Pan { cm: false, .. } => {
                states.insert("step:pan_inch");
            }
            GenStep::Pan { cm: true, .. } => {
                states.insert("step:pan_cm");
            }
            GenStep::Add { .. } => {
                states.insert("step:add_scalable");
            }
            GenStep::HeatCupTrap { .. } => {
                states.insert("step:heat_cup_trap");
            }
            GenStep::SmallNumberTrap { .. } => {
                states.insert("step:small_number_trap");
            }
        }
    }
    let valid_factors: Vec<f64> = plan
        .factors
        .iter()
        .filter(|f| f.valid)
        .map(|f| f.value)
        .collect();
    if plan.factors.iter().any(|f| !f.valid && f.value.is_finite()) {
        states.insert("factor:invalid_range");
    }
    if plan
        .factors
        .iter()
        .any(|f| !f.valid && !f.value.is_finite())
    {
        states.insert("factor:invalid_non_finite");
    }
    if valid_factors
        .iter()
        .any(|&f| close(f, 0.01) || close(f, 100.0))
    {
        states.insert("factor:edge");
    }
    if valid_factors.iter().any(|&f| close(f, 1.0)) {
        states.insert("factor:one");
    }
    if valid_factors.len() >= 2 {
        states.insert("factor:several");
    }
    if let (Some(gy), Some(py)) = (&recipe.recipe_yield, &plan.recipe_yield) {
        if py.hi.is_some() {
            states.insert("yield:range");
        }
        match gy.unit {
            YieldUnitSpec::Count(_) => {
                states.insert("yield:count");
                if py.plural.ends_with("ies")
                    || py.plural.ends_with("ves")
                    || py.plural.ends_with("hes")
                {
                    states.insert("yield:irregular_plural");
                }
            }
            YieldUnitSpec::Abbreviated(_) => {
                states.insert("yield:abbreviated");
            }
            YieldUnitSpec::SpelledVolume(_) => {
                states.insert("yield:spelled_volume");
            }
        }
        if valid_factors
            .iter()
            .any(|&f| py.hi.unwrap_or(py.lo) * f <= 1.0)
        {
            states.insert("yield:le_one");
        }
        if valid_factors
            .iter()
            .any(|&f| py.hi.unwrap_or(py.lo) * f > 1.0)
        {
            states.insert("yield:gt_one");
        }
    }
}

// ---------------------------------------------------------------------------
// The 5 scaling laws + exact rational check + reachability meta-test
// ---------------------------------------------------------------------------

proptest! {
    /// Law 1: Every weight, volume, and count in an ingredient quantity scales
    /// by `factor`, while a container's `per_unit` size stays fixed.
    #[test]
    fn law_1_amounts_scale_exactly_and_per_unit_stays_fixed(recipe in arb_recipe()) {
        let plan = resolve_recipe(&recipe);
        let html = build_html(&plan);
        let base = from_html(&html, "https://example.com/prop")
            .map_err(|e| TestCaseError::fail(format!("from_html failed: {e}")))?;

        for f in plan.factors.iter().filter(|f| f.valid) {
            let view = scale(base.source.clone(), f.value)
                .map_err(|e| TestCaseError::fail(format!("scale({}) failed: {e}", f.value)))?;
            let rows: Vec<_> = view.sections.iter().flat_map(|s| &s.ingredients).collect();
            prop_assert_eq!(rows.len(), plan.lines.len());
            for (k, (row, line)) in rows.iter().zip(&plan.lines).enumerate() {
                let (main, per_unit, plus) = extract_quantity_measures(&row.ingredient.quantity);
                let alt: Vec<Measure> = row
                    .ingredient
                    .items
                    .iter()
                    .skip(1)
                    .flat_map(|item| {
                        item.quantity
                            .as_ref()
                            .map(|q| extract_quantity_measures(q).0)
                            .unwrap_or_default()
                    })
                    .collect();

                let exp_main: Vec<_> = line.main.iter().map(|m| m.scaled(f.value)).collect();
                let exp_plus: Vec<_> = line.plus.iter().map(|m| m.scaled(f.value)).collect();
                let exp_alt: Vec<_> = line.alt.iter().map(|m| m.scaled(f.value)).collect();

                prop_assert!(
                    list_matches(&main, &exp_main),
                    "x{} row {k} ({}): main {main:?} != {exp_main:?}", f.value, row.input
                );
                prop_assert!(
                    list_matches(&per_unit, &line.per_unit),
                    "x{} row {k} ({}): per_unit {per_unit:?} != {:?}", f.value, row.input, line.per_unit
                );
                prop_assert!(
                    list_matches(&plus, &exp_plus),
                    "x{} row {k} ({}): plus {plus:?} != {exp_plus:?}", f.value, row.input
                );
                prop_assert!(
                    list_matches(&alt, &exp_alt),
                    "x{} row {k} ({}): alt {alt:?} != {exp_alt:?}", f.value, row.input
                );
            }
        }
    }

    /// Law 2: Fixed amounts in instructions (temperatures in every spelling,
    /// pan sizes, times) keep their exact unit, value, and printed text;
    /// heating-cue cup traps and small counts stay scalable.
    #[test]
    fn law_2_fixed_amounts_stay_and_cup_traps_still_scale(recipe in arb_recipe()) {
        let plan = resolve_recipe(&recipe);
        let html = build_html(&plan);
        let base = from_html(&html, "https://example.com/prop")
            .map_err(|e| TestCaseError::fail(format!("from_html failed: {e}")))?;
        let base_steps: Vec<_> = base.sections.iter().flat_map(|s| &s.instructions).collect();

        for f in plan.factors.iter().filter(|f| f.valid) {
            let view = scale(base.source.clone(), f.value)
                .map_err(|e| TestCaseError::fail(format!("scale({}) failed: {e}", f.value)))?;
            let steps: Vec<_> = view.sections.iter().flat_map(|s| &s.instructions).collect();
            prop_assert_eq!(steps.len(), plan.steps.len());

            for (i, ((chunks, base_chunks), sp)) in
                steps.iter().zip(&base_steps).zip(&plan.steps).enumerate()
            {
                let seen = step_measures(chunks);
                let expected: Vec<_> = sp.measures.iter().map(|m| m.scaled(f.value)).collect();
                prop_assert!(
                    list_matches(&seen, &expected),
                    "x{} step {i} ({:?}): got {seen:?}, expected {expected:?}",
                    f.value,
                    sp.text
                );
                if sp.fixed {
                    prop_assert_eq!(
                        step_measure_texts(chunks),
                        step_measure_texts(base_chunks),
                        "x{} step {} ({:?}): fixed text changed",
                        f.value,
                        i,
                        sp.text
                    );
                }
            }
        }
    }

    /// Law 3: Every displayed amount string reads back through the parser as
    /// the scaled value once both are expressed in base units (exact for
    /// cooking fractions and 2-decimal values, within 0.005 otherwise).
    #[test]
    fn law_3_displayed_text_stands_for_scaled_amount(recipe in arb_recipe()) {
        let plan = resolve_recipe(&recipe);
        let html = build_html(&plan);
        let base = from_html(&html, "https://example.com/prop")
            .map_err(|e| TestCaseError::fail(format!("from_html failed: {e}")))?;

        let mut views = vec![(1.0, base.clone())];
        for f in plan.factors.iter().filter(|f| f.valid) {
            let view = scale(base.source.clone(), f.value)
                .map_err(|e| TestCaseError::fail(format!("scale({}) failed: {e}", f.value)))?;
            views.push((f.value, view));
        }

        for (factor, view) in &views {
            let rows: Vec<_> = view.sections.iter().flat_map(|s| &s.ingredients).collect();
            for (i, (row, line)) in rows.iter().zip(&plan.lines).enumerate() {
                let owed: Vec<_> = line.display.iter().map(|m| m.scaled(*factor)).collect();
                prop_assert_eq!(
                    row.amounts.len(),
                    owed.len(),
                    "x{} row {} ({}): amounts {:?} vs owed {:?}",
                    factor,
                    i,
                    row.input,
                    row.amounts,
                    owed
                );
                for (text, exp) in row.amounts.iter().zip(&owed) {
                    let read = read_displayed_ingredient_amount(text);
                    prop_assert!(
                        read.len() == 1 && stands_for(&read[0], exp),
                        "x{factor} row {i} ({}): displayed {text:?} read as {read:?}, owed {exp:?}",
                        row.input
                    );
                }
                if let Some(alt_owed) = &line.alt_display {
                    let alt_texts = row
                        .item_amounts
                        .get(1)
                        .and_then(|o| o.as_ref())
                        .cloned()
                        .unwrap_or_default();
                    let exp_alt: Vec<_> = alt_owed.iter().map(|m| m.scaled(*factor)).collect();
                    prop_assert_eq!(alt_texts.len(), exp_alt.len());
                    for (text, exp) in alt_texts.iter().zip(&exp_alt) {
                        let read = read_displayed_ingredient_amount(text);
                        prop_assert!(
                            read.len() == 1 && stands_for(&read[0], exp),
                            "x{factor} row {i} alt: displayed {text:?} read as {read:?}, owed {exp:?}"
                        );
                    }
                }
            }

            let steps: Vec<_> = view.sections.iter().flat_map(|s| &s.instructions).collect();
            for (i, (chunks, sp)) in steps.iter().zip(&plan.steps).enumerate() {
                let texts = step_measure_texts(chunks);
                let owed: Vec<_> = sp.measures.iter().map(|m| m.scaled(*factor)).collect();
                prop_assert_eq!(
                    texts.len(),
                    owed.len(),
                    "x{} step {} ({:?}): displayed {:?} vs owed {:?}",
                    factor,
                    i,
                    sp.text,
                    texts,
                    owed
                );
                for (text, exp) in texts.iter().zip(&owed) {
                    let read = read_displayed_instruction_amount(text);
                    prop_assert!(
                        read.len() == 1 && stands_for(&read[0], exp),
                        "x{factor} step {i} ({:?}): displayed {text:?} read as {read:?}, owed {exp:?}",
                        sp.text
                    );
                }
            }
        }
    }

    /// Law 4: Scaling starts from source (idempotent after intervening calls),
    /// changes only amounts, `×1` equals the unscaled view, and out-of-range
    /// or non-finite factors are refused with the documented error.
    #[test]
    fn law_4_starts_from_source_is_idempotent_and_refuses_out_of_range(recipe in arb_recipe()) {
        let plan = resolve_recipe(&recipe);
        let html = build_html(&plan);
        let base = from_html(&html, "https://example.com/prop")
            .map_err(|e| TestCaseError::fail(format!("from_html failed: {e}")))?;

        let mut first_valid: Option<(f64, RecipeView)> = None;
        for f in &plan.factors {
            match scale(base.source.clone(), f.value) {
                Ok(view) => {
                    prop_assert!(f.valid, "invalid factor {} unexpectedly succeeded", f.value);
                    prop_assert!(close(view.factor, f.value));
                    prop_assert_eq!(view_invariants(&view), view_invariants(&base));
                    if close(f.value, 1.0) {
                        prop_assert_eq!(&view, &base);
                    }
                    if first_valid.is_none() {
                        first_valid = Some((f.value, view));
                    }
                }
                Err(err) => {
                    prop_assert!(!f.valid, "valid factor {} unexpectedly failed: {err}", f.value);
                    prop_assert_eq!(err, "Scale must be between 0.01 and 100");
                }
            }
        }

        if let Some((factor, expected_view)) = first_valid {
            let repeated = scale(base.source.clone(), factor)
                .map_err(|e| TestCaseError::fail(format!("repeat scale({factor}) failed: {e}")))?;
            prop_assert_eq!(repeated, expected_view);
        }
    }

    /// Law 5: Recipe yield scales accurately, pluralizes countable nouns above
    /// 1, singularizes them at or below 1, and never appends `s` to abbreviated
    /// weight/volume units (`g`, `kg`, `ml`, `oz`, `lb`, `fl oz`).
    #[test]
    fn law_5_yield_scales_and_preserves_plural_and_abbreviations(recipe in arb_recipe()) {
        let plan = resolve_recipe(&recipe);
        let html = build_html(&plan);
        let base = from_html(&html, "https://example.com/prop")
            .map_err(|e| TestCaseError::fail(format!("from_html failed: {e}")))?;

        let mut checks = vec![(1.0, base.clone())];
        for f in plan.factors.iter().filter(|f| f.valid) {
            let view = scale(base.source.clone(), f.value)
                .map_err(|e| TestCaseError::fail(format!("scale({}) failed: {e}", f.value)))?;
            checks.push((f.value, view));
        }

        for (factor, view) in &checks {
            match &plan.recipe_yield {
                None => prop_assert_eq!(&view.recipe_yield, &None),
                Some(yp) => {
                    let Some(printed) = view.recipe_yield.as_deref() else {
                        return Err(TestCaseError::fail(format!(
                            "x{factor}: expected yield for {:?}, got None",
                            yp.text
                        )));
                    };
                    let Some((lo, hi, noun)) = parse_printed_yield(printed) else {
                        return Err(TestCaseError::fail(format!(
                            "x{factor}: could not parse printed yield {printed:?} (source {:?})",
                            yp.text
                        )));
                    };
                    let exp_lo = yp.lo * factor;
                    let exp_hi = yp.hi.map(|h| h * factor);
                    let near = |actual: f64, target: f64| {
                        if is_printable(target) {
                            (actual - target).abs() <= 1e-6 * target.abs().max(1.0)
                        } else {
                            (actual - target).abs() <= 0.005 + 1e-9
                        }
                    };
                    prop_assert!(
                        near(lo, exp_lo),
                        "x{factor}: yield {printed:?} lower {lo} != {exp_lo} (source {:?})",
                        yp.text
                    );
                    match (hi, exp_hi) {
                        (None, None) => {}
                        (Some(actual_hi), Some(target_hi)) => prop_assert!(
                            near(actual_hi, target_hi),
                            "x{factor}: yield {printed:?} upper {actual_hi} != {target_hi}"
                        ),
                        _ => {
                            return Err(TestCaseError::fail(format!(
                                "x{factor}: yield {printed:?} range shape mismatch for {:?}",
                                yp.text
                            )));
                        }
                    }
                    let exp_noun = if exp_hi.unwrap_or(exp_lo) > 1.0 {
                        yp.plural.as_str()
                    } else {
                        yp.singular.as_str()
                    };
                    prop_assert_eq!(
                        noun,
                        exp_noun,
                        "x{}: yield {:?} printed {:?}, expected noun {:?}",
                        factor,
                        yp.text,
                        printed,
                        exp_noun
                    );
                }
            }
        }
    }

    /// Exact rational scaling check: scaling a proper cooking fraction `k/d`
    /// (`1 <= k < d`) by a simple ratio `p/q` preserves exact `Rational64`
    /// arithmetic without binary floating-point drift (impossible to verify
    /// across a JSON boundary).
    #[test]
    fn exact_rational_scaling_has_no_float_drift(
        (k, d) in prop_oneof![
            (1u32..2, Just(2u32)),
            (1u32..3, Just(3u32)),
            (1u32..4, Just(4u32)),
            (1u32..6, Just(6u32)),
            (1u32..8, Just(8u32)),
        ],
        p in 1u32..=6,
        q in prop_oneof![Just(1u32), Just(2), Just(3), Just(4)],
    ) {
        let html = format!(
            r#"<script type="application/ld+json">{{"name":"Rational","recipeIngredient":["{k}/{d} cup flour"],"recipeInstructions":[]}}</script>"#
        );
        let base = from_html(&html, "https://example.com/rat").map_err(TestCaseError::fail)?;
        let factor = f64::from(p) / f64::from(q);
        let scaled = scale(base.source, factor).map_err(TestCaseError::fail)?;
        let row = &scaled.sections[0].ingredients[0];
        let (main, _, _) = extract_quantity_measures(&row.ingredient.quantity);
        prop_assert_eq!(main.len(), 1);
        let numer = k * p;
        let denom = d * q;
        let g = gcd(numer, denom);
        let rn = numer / g;
        let rd = denom / g;
        let mut stripped = rd;
        while stripped.is_multiple_of(2) {
            stripped /= 2;
        }
        while stripped.is_multiple_of(5) {
            stripped /= 5;
        }
        let actual_frac = main[0].value_as_fraction_str();
        if stripped > 1 {
            let expected_frac = if rn > rd {
                format!("{} {}/{rd}", rn / rd, rn % rd)
            } else {
                format!("{rn}/{rd}")
            };
            prop_assert_eq!(
                actual_frac.as_deref(),
                Some(expected_frac.as_str()),
                "{}/{} * {}/{} should be exact rational {}",
                k,
                d,
                p,
                q,
                expected_frac
            );
        } else {
            prop_assert_eq!(actual_frac, None);
            prop_assert!(
                close(main[0].value(), f64::from(rn) / f64::from(rd)),
                "{}/{} * {}/{} = {}, expected {}/{}",
                k,
                d,
                p,
                q,
                main[0].value(),
                rn,
                rd
            );
        }
    }
}

/// Deterministic state-reachability meta-test: guarantees the `proptest`
/// generator actually exercises every domain branch (ranges, containers, bare
/// `C`, ordinal `º`, bare oven numbers, cup traps, small-number traps,
/// abbreviated yields, irregular plurals, edge and non-finite factors).
#[test]
fn generator_reaches_all_target_states() {
    let mut runner = TestRunner::new(Config::default());
    let strategy = arb_recipe();
    let mut reached = BTreeSet::new();

    for _ in 0..256 {
        let tree = strategy
            .new_tree(&mut runner)
            .unwrap_or_else(|e| panic!("strategy failed to generate value: {e}"));
        let recipe = tree.current();
        let plan = resolve_recipe(&recipe);
        record_states(&recipe, &plan, &mut reached);
    }

    let required = [
        "line:simple",
        "line:range",
        "line:dual",
        "line:container",
        "line:plus",
        "line:alt",
        "line:count",
        "step:celsius_bare",
        "step:celsius_ordinal",
        "step:celsius_sign",
        "step:fahrenheit",
        "step:bare_oven_degree",
        "step:ordinal_degree",
        "step:time",
        "step:pan_inch",
        "step:pan_cm",
        "step:add_scalable",
        "step:heat_cup_trap",
        "step:small_number_trap",
        "yield:count",
        "yield:irregular_plural",
        "yield:abbreviated",
        "yield:spelled_volume",
        "yield:range",
        "yield:le_one",
        "yield:gt_one",
        "factor:invalid_range",
        "factor:invalid_non_finite",
        "factor:edge",
        "factor:one",
        "factor:several",
    ];
    let missing: Vec<_> = required
        .iter()
        .copied()
        .filter(|s| !reached.contains(s))
        .collect();
    assert!(
        missing.is_empty(),
        "proptest generator failed to reach states: {missing:?} (reached: {reached:?})"
    );
}
