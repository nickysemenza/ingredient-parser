//! Comprehensive v2 AST, quantity, canonicalization, yield, drift, and
//! qualifier-aware MeasureGraph integration tests.

#![allow(clippy::unwrap_used)]

use ingredient::unit::{
    ConversionTarget, Measure, MeasureConversions, MeasureKind, Unit, convert_measure_with_graph,
    convert_measure_with_qualifier, make_graph, parse_portion_label, singular,
};
use ingredient::{
    AmountExpr, DensityQualifier, DriftField, EdibleState, ItemsRelation, PARSER_VERSION,
    PlusExtra, Quantity, ServingsRange, SubRecipeHint, SubRecipeRefMethod, YieldAmount,
    YieldUnitKind, canonical_measure, canonicalize_ingredient_name, from_str, parse_drift,
    parse_yield,
};

#[test]
fn container_size_multiplies_in_effective_measures_and_canonical_weight() {
    let ing = from_str("2 (14.5 oz) cans diced tomatoes");
    assert_eq!(ing.parser_version, PARSER_VERSION);
    assert_eq!(ing.raw, "2 (14.5 oz) cans diced tomatoes");
    assert_eq!(ing.primary_name(), "tomatoes");
    assert_eq!(ing.primary_canonical_name(), "tomato");
    assert_eq!(ing.density_qualifier, Some(DensityQualifier::Diced));
    assert!(ing.parse_notes.container_size);

    let mq = ing.quantity.as_measured().unwrap();
    assert_eq!(mq.equivalents.len(), 1);
    assert_eq!(mq.equivalents[0].terms.len(), 1);
    assert_eq!(mq.equivalents[0].terms[0].measure, Measure::new("can", 2.0));
    assert_eq!(
        mq.equivalents[0].terms[0].per_unit,
        Some(Measure::new("oz", 14.5))
    );

    assert_eq!(
        ing.effective_measures(),
        vec![Measure::new("can", 2.0), Measure::new("oz", 29.0)]
    );
    assert_eq!(ing.canonical_weight(), Some(Measure::new("oz", 29.0)));

    // Scaling doubles count while keeping per-unit can size fixed at 14.5 oz.
    let doubled = ing.scale(2.0);
    assert_eq!(
        doubled.effective_measures(),
        vec![Measure::new("can", 4.0), Measure::new("oz", 58.0)]
    );
    assert_eq!(
        doubled.quantity.as_measured().unwrap().equivalents[0].terms[0].per_unit,
        Some(Measure::new("oz", 14.5))
    );
}

#[test]
fn additive_compound_sum_and_divided_flag() {
    let ing = from_str("1 cup plus 2 tbsp flour, divided");
    assert_eq!(ing.primary_name(), "flour");
    assert_eq!(ing.primary_canonical_name(), "flour");
    assert!(ing.quantity.divided());
    assert!(ing.parse_notes.compound_sum);

    let mq = ing.quantity.as_measured().unwrap();
    assert_eq!(mq.equivalents.len(), 1);
    assert_eq!(mq.equivalents[0].terms.len(), 2);
    assert_eq!(mq.equivalents[0].terms[0].measure, Measure::new("cup", 1.0));
    assert_eq!(
        mq.equivalents[0].terms[1].measure,
        Measure::new("tbsp", 2.0)
    );
    assert_eq!(ing.effective_measures().len(), 1);
    assert_eq!(ing.effective_measures()[0].to_string(), "1⅛ cups");

    // Without comma: "divided" must not leak into `name`.
    let no_comma = from_str("1 cup flour divided");
    assert_eq!(no_comma.primary_name(), "flour");
    assert!(no_comma.quantity.divided());
}

#[test]
fn plus_extra_captures_surplus_specification() {
    let ing = from_str("3 cups all-purpose flour, plus more for dusting");
    assert_eq!(ing.primary_name(), "all-purpose flour");
    let extra = ing.quantity.plus_extra().unwrap();
    assert_eq!(extra.text, "plus more for dusting");
    assert_eq!(extra.purpose.as_deref(), Some("for dusting"));
    assert!(extra.amount.is_none());

    let quantified = from_str("1 teaspoon sesame seeds, plus 4 teaspoons to garnish");
    let extra_q = quantified.quantity.plus_extra().unwrap();
    assert_eq!(extra_q.purpose.as_deref(), Some("to garnish"));
    assert_eq!(
        extra_q.amount.as_ref().map(|a| a.effective_measures()),
        Some(vec![Measure::new("tsp", 4.0)])
    );
}

fn assert_measure(m: &Measure, unit: &str, value: f64, upper: Option<f64>) {
    assert_eq!(m.unit().to_str(), unit, "{m:?}");
    assert!((m.value() - value).abs() < 1e-6, "{m:?}");
    match (m.upper_value(), upper) {
        (Some(a), Some(b)) => assert!((a - b).abs() < 1e-6, "{m:?}"),
        (a, b) => assert_eq!(a, b, "{m:?}"),
    }
}

#[test]
fn plus_extra_skips_filler_words_and_reads_another_as_one() {
    let dill = from_str("1 small sprig of dill, plus an extra sprig to garnish");
    let extra = dill.quantity.plus_extra().unwrap();
    assert_eq!(
        extra.amount.as_ref().map(|a| a.effective_measures()),
        Some(vec![Measure::new("sprig", 1.0)])
    );
    assert_eq!(extra.purpose.as_deref(), Some("to garnish"));
    let resolved = dill.resolve_with_plus_extra();
    assert!(resolved.extra.is_empty());
    assert_eq!(resolved.primary.len(), 1);
    assert_measure(&resolved.primary[0], "sprig", 2.0, None);

    let another = from_str("1 sprig dill, plus another sprig");
    assert_eq!(
        another
            .quantity
            .plus_extra()
            .and_then(|e| e.amount.as_ref())
            .map(|a| a.effective_measures()),
        Some(vec![Measure::new("sprig", 1.0)])
    );
    assert_measure(
        &another.resolve_with_plus_extra().primary[0],
        "sprig",
        2.0,
        None,
    );

    let ranged = from_str("1 cup sugar, plus 1 to 2 more tbsp for sprinkling");
    assert_eq!(
        ranged
            .quantity
            .plus_extra()
            .and_then(|e| e.amount.as_ref())
            .map(|a| a.effective_measures()),
        Some(vec![Measure::with_range("tbsp", 1.0, 2.0)])
    );
}

#[test]
fn plus_extra_unquantified_clauses_stay_unquantified() {
    for line in [
        "1 cup flour, plus more for dusting",
        "1 cup flour, plus more to taste",
        "1 cup flour, plus extra for serving",
    ] {
        let ing = from_str(line);
        assert!(
            ing.quantity.plus_extra().unwrap().amount.is_none(),
            "{line}"
        );
        let resolved = ing.resolve_with_plus_extra();
        assert!(resolved.extra.is_empty(), "{line}");
        assert_eq!(resolved.primary, vec![Measure::new("cup", 1.0)], "{line}");
    }
}

#[test]
fn plus_extra_cross_dimension_lands_in_extra() {
    let resolved = from_str("200 g flour, plus 2 tbsp").resolve_with_plus_extra();
    assert_eq!(resolved.primary, vec![Measure::new("g", 200.0)]);
    assert_eq!(resolved.extra, vec![Measure::new("tbsp", 2.0)]);
}

#[test]
fn plus_extra_folds_into_every_compatible_equivalent() {
    let resolved =
        from_str("1 cup (240 ml) milk, plus 2 tbsp for brushing").resolve_with_plus_extra();
    assert!(resolved.extra.is_empty());
    assert_eq!(resolved.primary.len(), 2);
    assert_measure(&resolved.primary[0], "cup", 1.125, None);
    // 2 tbsp = 6 tsp at the crate's tsp -> ml bridge.
    assert_measure(&resolved.primary[1], "ml", 240.0 + 6.0 * 4.92892, None);
}

#[test]
fn plus_extra_addition_preserves_ranges() {
    let both = Quantity::from_equivalents(
        vec![AmountExpr::single(Measure::with_range("cup", 1.0, 2.0))],
        false,
        Some(PlusExtra {
            text: "plus 1 to 2 tbsp".to_string(),
            amount: Some(AmountExpr::single(Measure::with_range("tbsp", 1.0, 2.0))),
            purpose: None,
        }),
    );
    let resolved = both.resolve_with_plus_extra();
    assert_measure(
        &resolved.primary[0],
        "cup",
        1.0 + 1.0 / 16.0,
        Some(2.0 + 2.0 / 16.0),
    );

    let extra_only = Quantity::from_equivalents(
        vec![AmountExpr::single(Measure::new("g", 100.0))],
        false,
        Some(PlusExtra {
            text: "plus 10-20 g".to_string(),
            amount: Some(AmountExpr::single(Measure::with_range("g", 10.0, 20.0))),
            purpose: None,
        }),
    );
    assert_measure(
        &extra_only.resolve_with_plus_extra().primary[0],
        "g",
        110.0,
        Some(120.0),
    );
}

#[test]
fn plus_extra_repairs_legacy_persisted_bare_whole_and_missing_amount() {
    // Shape stored by earlier parser versions for
    // "1 small sprig of dill, plus an extra sprig to garnish".
    let legacy_whole = Quantity::from_equivalents(
        vec![AmountExpr::single(Measure::new("sprig", 1.0))],
        false,
        Some(PlusExtra {
            text: "plus an extra sprig to garnish".to_string(),
            amount: Some(AmountExpr::single(Measure::new("whole", 1.0))),
            purpose: Some("to garnish".to_string()),
        }),
    );
    let resolved = legacy_whole.resolve_with_plus_extra();
    assert!(resolved.extra.is_empty());
    assert_eq!(resolved.primary, vec![Measure::new("sprig", 2.0)]);

    // Stored values win over the text, so a scaled legacy amount keeps its count.
    let scaled = legacy_whole.scale(3.0).resolve_with_plus_extra();
    assert_eq!(scaled.primary, vec![Measure::new("sprig", 6.0)]);

    // Shape stored for "1 sprig dill, plus another sprig".
    let legacy_none = Quantity::from_equivalents(
        vec![AmountExpr::single(Measure::new("sprig", 1.0))],
        false,
        Some(PlusExtra {
            text: "plus another sprig".to_string(),
            amount: None,
            purpose: None,
        }),
    );
    assert_eq!(
        legacy_none.resolve_with_plus_extra().primary,
        vec![Measure::new("sprig", 2.0)]
    );

    // A genuine count stays a count.
    let eggs = from_str("2 eggs, plus 1 large egg for brushing").resolve_with_plus_extra();
    assert!(eggs.extra.is_empty());
    assert_eq!(eggs.primary, vec![Measure::new("whole", 3.0)]);
}

#[test]
fn plus_extra_handles_vulgar_fraction_another_measured_extra_and_upper_bound_only() {
    // "plus another ½ cup" keeps the explicit fraction instead of prefixing "1 ".
    let half_more = from_str("1 cup broth, plus another ½ cup if needed");
    let resolved_half = half_more.resolve_with_plus_extra();
    assert!(resolved_half.extra.is_empty());
    assert_eq!(resolved_half.primary, vec![Measure::new("cup", 1.5)]);

    // "plus an extra 2 tbsp" uses the stated 2 tbsp instead of prefixing "1 ".
    let extra_measured = from_str("1 tbsp oil, plus an extra 2 tbsp for frying");
    let resolved_oil = extra_measured.resolve_with_plus_extra();
    assert!(resolved_oil.extra.is_empty());
    assert_eq!(resolved_oil.primary, vec![Measure::new("tbsp", 3.0)]);

    // Upper-bound-only extra ("0..2 tbsp") widens the upper bound rather than dropping.
    let up_to_extra = Quantity::from_equivalents(
        vec![AmountExpr::single(Measure::new("tbsp", 2.0))],
        false,
        Some(PlusExtra {
            text: "plus up to 2 tbsp".to_string(),
            amount: Some(AmountExpr::single(Measure::with_range("tbsp", 0.0, 2.0))),
            purpose: None,
        }),
    );
    let resolved_up_to = up_to_extra.resolve_with_plus_extra();
    assert!(resolved_up_to.extra.is_empty());
    assert_eq!(
        resolved_up_to.primary,
        vec![Measure::with_range("tbsp", 2.0, 4.0)]
    );
}

#[test]
fn canonical_amount_prefers_metric_weight_regardless_of_order() {
    for line in ["1 cup / 1 oz / 25 g flour", "1 cup / 25 g / 1 oz flour"] {
        let ing = from_str(line);
        assert_eq!(
            ing.canonical_amount(),
            Some(Measure::new("g", 25.0)),
            "{line}"
        );
        assert_eq!(
            ing.canonical_weight(),
            Some(Measure::new("g", 25.0)),
            "{line}"
        );
        assert_eq!(
            canonical_measure(&ing.effective_measures()),
            Some(&Measure::new("g", 25.0)),
            "{line}"
        );
    }
    let imperial_only = [Measure::new("cup", 1.0), Measure::new("lb", 1.0)];
    assert_eq!(canonical_measure(&imperial_only), Some(&imperial_only[1]));
    let no_weight = [Measure::new("cup", 1.0), Measure::new("ml", 240.0)];
    assert_eq!(canonical_measure(&no_weight), Some(&no_weight[0]));
    assert_eq!(canonical_measure(&[]), None);
}

#[test]
fn european_decimal_commas_and_thousands_separators_coexist() {
    let eu = from_str("1,5 kg potatoes");
    assert_eq!(eu.primary_name(), "potatoes");
    assert_eq!(eu.primary_canonical_name(), "potato");
    assert_eq!(eu.effective_measures(), vec![Measure::new("kg", 1.5)]);

    let small_eu = from_str("0,25 l milk");
    assert_eq!(small_eu.effective_measures(), vec![Measure::new("l", 0.25)]);

    let en_thousands = from_str("1,000 g flour");
    assert_eq!(
        en_thousands.effective_measures(),
        vec![Measure::new("g", 1000.0)]
    );
}

#[test]
fn alternate_and_compound_items_relations() {
    let alt = from_str("1 cup buttermilk or plain yogurt");
    assert_eq!(alt.items_relation, ItemsRelation::Alternate);
    assert_eq!(alt.items.len(), 2);
    assert_eq!(alt.items[0].name, "buttermilk");
    assert_eq!(alt.items[1].name, "plain yogurt");
    assert!(alt.parse_notes.alternate_items);

    let comp = from_str("salt and freshly ground black pepper");
    assert_eq!(comp.items_relation, ItemsRelation::Compound);
    assert_eq!(comp.items.len(), 2);
    assert_eq!(comp.items[0].name, "salt");
    assert_eq!(comp.items[1].name, "black pepper");
    assert_eq!(comp.items[1].prep, vec!["freshly ground"]);
}

#[test]
fn expanded_units_pint_stick_metric_and_each_vs_whole() {
    let pint = from_str("1 pint cherry tomatoes");
    assert_eq!(*pint.effective_measures()[0].unit(), Unit::Pint);
    // 1 pint = 2 cups = 96 tsp ~= 473.18 ml
    let g = make_graph(&[(Measure::new("cup", 1.0), Measure::new("g", 150.0))]);
    let converted =
        convert_measure_with_graph(&Measure::new("pint", 1.0), MeasureKind::Weight, &g).unwrap();
    assert!((converted.value() - 300.0).abs() < 1e-3);

    let butter = from_str("1 stick (113g) unsalted butter");
    assert_eq!(butter.primary_name(), "unsalted butter");
    assert_eq!(butter.items[0].form.as_deref(), Some("unsalted"));
    let mq = butter.quantity.as_measured().unwrap();
    assert_eq!(mq.equivalents.len(), 2);
    assert_eq!(
        mq.equivalents[0].terms[0].measure,
        Measure::new("stick", 1.0)
    );
    assert_eq!(mq.equivalents[1].terms[0].measure, Measure::new("g", 113.0));

    // Stick = 1/2 cup = 24 tsp
    let stick_to_cup =
        MeasureConversions::new(&[(Measure::new("cup", 1.0), Measure::new("g", 227.0))])
            .convert(
                &Measure::new("stick", 1.0),
                ConversionTarget::Unit(Unit::Cup),
            )
            .unwrap();
    assert!((stick_to_cup.value() - 0.5).abs() < 1e-4);

    // Whole vs Each are distinct
    assert_ne!(Unit::Whole, Unit::Each);
    assert_eq!(Measure::new("whole", 2.0).unit(), &Unit::Whole);
    assert_eq!(Measure::new("each", 2.0).unit(), &Unit::Each);

    // Bare degree is context-neutral Temperature, not hardcoded Fahrenheit
    let deg = Measure::new("°", 180.0);
    assert_eq!(deg.unit(), &Unit::Degree);
    assert_eq!(deg.kind(), MeasureKind::Temperature);
    assert_eq!(deg.scale(2.0), deg);

    // Milligram, Deciliter, Centiliter conversions
    let mg = Measure::new("mg", 500.0);
    let g_res = convert_measure_with_graph(&mg, MeasureKind::Weight, &make_graph(&[])).unwrap();
    assert!((g_res.value() - 0.5).abs() < 1e-6);

    let dl = Measure::new("dl", 2.5);
    let ml_res = convert_measure_with_graph(&dl, MeasureKind::Volume, &make_graph(&[])).unwrap();
    assert!((ml_res.value() - 250.0).abs() < 1e-6);

    let cl = Measure::new("cl", 5.0);
    let cl_ml = convert_measure_with_graph(&cl, MeasureKind::Volume, &make_graph(&[])).unwrap();
    assert!((cl_ml.value() - 50.0).abs() < 1e-6);
}

#[test]
fn sub_recipe_hint_extracts_page_number_and_batch_unit() {
    let ing = from_str("1/2 recipe Quick Pickled Red Onions (page 214)");
    assert_eq!(ing.primary_name(), "Quick Pickled Red Onions");
    assert_eq!(ing.effective_measures(), vec![Measure::new("batch", 0.5)]);
    assert_eq!(
        ing.sub_recipe_hint,
        Some(SubRecipeHint {
            referenced_title: "Quick Pickled Red Onions".to_string(),
            page: Some(214),
            method: SubRecipeRefMethod::PageRef,
        })
    );

    let this_page = from_str("1 batch of Marshmallow Meringue (this page)");
    assert_eq!(
        this_page.sub_recipe_hint,
        Some(SubRecipeHint {
            referenced_title: "Marshmallow Meringue".to_string(),
            page: None,
            method: SubRecipeRefMethod::ThisPage,
        })
    );
}

#[test]
fn edible_state_and_brand_extraction() {
    let drained = from_str("1 (15 oz) can black beans, drained and rinsed");
    assert_eq!(drained.items[0].edible_state, Some(EdibleState::Drained));
    assert_eq!(drained.items[0].form.as_deref(), Some("drained"));

    let branded = from_str("2 tsp Diamond Crystal kosher salt");
    assert_eq!(branded.items[0].brand.as_deref(), Some("Diamond Crystal"));
    assert_eq!(branded.items[0].canonical_name, "kosher salt");

    let bone_in = from_str("2 lb bone-in skin-on chicken thighs");
    assert_eq!(
        bone_in.items[0].edible_state,
        Some(EdibleState::AsPurchased)
    );

    let boneless = from_str("1 lb boneless skinless chicken breast");
    assert_eq!(
        boneless.items[0].edible_state,
        Some(EdibleState::EdiblePortion)
    );
}

#[test]
fn structured_recipe_yield_preserves_nouns_and_ranges() {
    let pancakes = parse_yield("Makes 12 pancakes").unwrap();
    assert_eq!(pancakes.servings, None);
    assert_eq!(
        pancakes.equivalents,
        vec![YieldAmount {
            value: 12.0,
            upper_value: None,
            unit: "pancake".to_string(),
            unit_kind: YieldUnitKind::Count,
        }]
    );

    let cookies = parse_yield("Makes 10-12 cookies").unwrap();
    assert_eq!(
        cookies.equivalents,
        vec![YieldAmount {
            value: 10.0,
            upper_value: Some(12.0),
            unit: "cookie".to_string(),
            unit_kind: YieldUnitKind::Count,
        }]
    );

    let serves = parse_yield("Serves 4-6").unwrap();
    assert_eq!(
        serves.servings,
        Some(ServingsRange {
            min: 4,
            max: Some(6),
        })
    );

    let multi = parse_yield("Makes 2 cups (480 g), serves 8").unwrap();
    assert_eq!(multi.servings, Some(ServingsRange { min: 8, max: None }));
    assert_eq!(multi.equivalents.len(), 3);
}

#[test]
fn qualifier_aware_measure_graph_prefers_exact_then_bare_then_primary_volume() {
    assert_eq!(
        parse_portion_label("cup chopped"),
        (Unit::Cup, Some(DensityQualifier::Chopped))
    );
    assert_eq!(
        parse_portion_label("cup, shredded"),
        (Unit::Cup, Some(DensityQualifier::Shredded))
    );
    assert_eq!(
        parse_portion_label("cup firmly packed"),
        (Unit::Cup, Some(DensityQualifier::Packed))
    );

    // Graph with both qualified ("cup chopped" = 160 g) and bare ("cup" = 115 g)
    let mappings = [
        (Measure::new("cup chopped", 1.0), Measure::new("g", 160.0)),
        (Measure::new("cup, shredded", 1.0), Measure::new("g", 113.0)),
        (Measure::new("cup", 1.0), Measure::new("g", 115.0)),
    ];
    let graph = make_graph(&mappings);
    let conv = MeasureConversions::new(&mappings);

    // Tier 1: Exact qualifier match (1 cup chopped -> 160 g; 2 tbsp chopped -> 20 g)
    let chopped = convert_measure_with_qualifier(
        &Measure::new("cup", 1.0),
        Some(DensityQualifier::Chopped),
        MeasureKind::Weight,
        &graph,
    )
    .unwrap();
    assert!((chopped.value() - 160.0).abs() < 1e-3);

    let tbsp_chopped = conv
        .convert_with_qualifier(
            &Measure::new("tbsp", 2.0),
            Some(DensityQualifier::Chopped),
            ConversionTarget::Kind(MeasureKind::Weight),
        )
        .unwrap();
    assert!((tbsp_chopped.value() - 20.0).abs() < 1e-3);

    let shredded = conv
        .convert_with_qualifier(
            &Measure::new("cup", 1.0),
            Some(DensityQualifier::Shredded),
            ConversionTarget::Kind(MeasureKind::Weight),
        )
        .unwrap();
    assert!((shredded.value() - 113.0).abs() < 1e-3);

    // Tier 2: Unmatched qualifier ("sliced") falls back cleanly to bare "cup" (115 g)
    let sliced = conv
        .convert_with_qualifier(
            &Measure::new("cup", 1.0),
            Some(DensityQualifier::Sliced),
            ConversionTarget::Kind(MeasureKind::Weight),
        )
        .unwrap();
    assert!((sliced.value() - 115.0).abs() < 1e-3);

    // Tier 3: Graph with ONLY qualified USDA portions falls back to primary volume portion
    let qual_only =
        MeasureConversions::new(&[(Measure::new("cup, chopped", 1.0), Measure::new("g", 160.0))]);
    let bare_fallback = qual_only
        .convert(
            &Measure::new("cup", 1.0),
            ConversionTarget::Kind(MeasureKind::Weight),
        )
        .unwrap();
    assert!((bare_fallback.value() - 160.0).abs() < 1e-3);

    // End-to-end Ingredient conversion picks density_qualifier automatically
    let parsed_onion = from_str("1 cup onion, finely chopped");
    let onion_g = conv
        .convert_ingredient(&parsed_onion, ConversionTarget::Kind(MeasureKind::Weight))
        .unwrap();
    assert!((onion_g.value() - 160.0).abs() < 1e-3);
}

#[test]
fn singular_preserves_glass_and_handles_irregulars() {
    assert_eq!(singular("glass"), "glass");
    assert_eq!(singular("glasses"), "glass");
    assert_eq!(singular("tbs"), "tbs");
    assert_eq!(singular("leaves"), "leaf");
    assert_eq!(singular("loaves"), "loaf");
    assert_eq!(singular("batches"), "batch");
}

#[test]
fn canonicalize_is_idempotent_across_entire_corpus() {
    let rows = ingredient_corpus::parse(ingredient_corpus::embedded())
        .into_rows_strict()
        .unwrap();
    for row in rows {
        let parsed = from_str(&row.input);
        assert!(!parsed.items.is_empty(), "empty items for {:?}", row.input);
        for item in &parsed.items {
            let twice = canonicalize_ingredient_name(&item.canonical_name);
            assert_eq!(
                twice, item.canonical_name,
                "canonical_name not idempotent for {:?} (item {:?})",
                row.input, item.name
            );
        }
    }
}

#[test]
fn parse_drift_distinguishes_version_bump_from_semantic_change() {
    let a = from_str("2 cups AP flour, sifted");
    let mut b = a.clone();
    b.parser_version = "2.1.0".to_string();

    let version_only = parse_drift(&a, &b);
    assert!(version_only.version_changed);
    assert!(!version_only.semantic_changed);
    assert_eq!(version_only.changed_fields, vec![DriftField::ParserVersion]);

    let c = from_str("3 cups AP flour, sifted");
    let semantic = parse_drift(&a, &c);
    assert!(!semantic.version_changed);
    assert!(semantic.semantic_changed);
    assert!(semantic.changed_fields.contains(&DriftField::Quantity));
    assert!(
        semantic
            .changed_fields
            .contains(&DriftField::EffectiveMeasures)
    );

    let same = parse_drift(&a, &a);
    assert!(!same.version_changed);
    assert!(!same.semantic_changed);
    assert!(same.changed_fields.is_empty());

    // Confirm Quantity::None round-trips through serde
    let unmeasured = from_str("salt to taste");
    assert_eq!(unmeasured.quantity, Quantity::None);
    let json = serde_json::to_string(&unmeasured).unwrap();
    let decoded: ingredient::Ingredient = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, unmeasured);
}

#[test]
fn real_world_provenance_measured_juice_and_size_qualified_units() {
    // 1. Compound provenance adjective pair modifying a single food head.
    for line in [
        "1 1/2 teaspoons (6g) store-bought or homemade garam masala, divided",
        "1 1/2 teaspoons (6g) store-bought or homemade garam masala , divided",
    ] {
        let ing = from_str(line);
        assert_eq!(ing.items_relation, ItemsRelation::Single, "line: {line}");
        assert_eq!(ing.items.len(), 1, "line: {line}");
        assert_eq!(ing.primary_name(), "garam masala", "line: {line}");
        assert_eq!(ing.primary_canonical_name(), "garam masala", "line: {line}");
        assert_eq!(
            ing.effective_measures(),
            vec![Measure::new("tsp", 1.5), Measure::new("g", 6.0)],
            "line: {line}"
        );
        assert_eq!(
            ing.modifier.as_deref(),
            Some("store-bought or homemade, divided"),
            "line: {line}"
        );
        assert!(ing.quantity.divided(), "line: {line}");
    }

    // True ingredient alternatives remain Alternate.
    let oil_alt = from_str("2 tablespoons (30ml) vegetable oil or ghee");
    assert_eq!(oil_alt.items_relation, ItemsRelation::Alternate);
    assert_eq!(oil_alt.items.len(), 2);
    assert_eq!(oil_alt.items[0].name, "vegetable oil");
    assert_eq!(oil_alt.items[1].name, "ghee");

    let butter_alt = from_str("2 tablespoons butter or margarine");
    assert_eq!(butter_alt.items_relation, ItemsRelation::Alternate);
    assert_eq!(butter_alt.items[0].name, "butter");
    assert_eq!(butter_alt.items[1].name, "margarine");

    // 2. Measured juice/zest from N fruit keeps the measured quantity and names the juice/zest.
    let lemon_juice = from_str("2 tablespoons (30ml) juice from 1 lemon, divided");
    assert_eq!(lemon_juice.items_relation, ItemsRelation::Single);
    assert_eq!(lemon_juice.primary_name(), "lemon juice");
    assert_eq!(lemon_juice.primary_canonical_name(), "lemon juice");
    assert_eq!(
        lemon_juice.effective_measures(),
        vec![Measure::new("tbsp", 2.0), Measure::new("ml", 30.0)]
    );
    assert_eq!(
        lemon_juice.modifier.as_deref(),
        Some("from 1 lemon, divided")
    );
    assert!(lemon_juice.quantity.divided());

    let cup_juice = from_str("1/2 cup juice of 1 lemon");
    assert_eq!(cup_juice.primary_name(), "lemon juice");
    assert_eq!(
        cup_juice.effective_measures(),
        vec![Measure::new("cup", 0.5)]
    );
    assert_eq!(cup_juice.modifier.as_deref(), Some("of 1 lemon"));

    // Unmeasured "juice of 1 lemon" preserves existing x_of_construction semantics.
    let unmeasured_juice = from_str("juice of 1 lemon");
    assert_eq!(unmeasured_juice.primary_name(), "lemon");
    assert_eq!(
        unmeasured_juice.effective_measures(),
        vec![Measure::new("whole", 1.0)]
    );
    assert_eq!(unmeasured_juice.modifier.as_deref(), Some("juice of"));

    // 3. Size adjective before a known count/piece unit keeps the unit and food name.
    let garlic = from_str("4 medium cloves garlic, roughly chopped");
    assert_eq!(garlic.items_relation, ItemsRelation::Single);
    assert_eq!(garlic.primary_name(), "garlic");
    assert_eq!(garlic.primary_canonical_name(), "garlic");
    assert_eq!(
        garlic.effective_measures(),
        vec![Measure::new("clove", 4.0)]
    );
    assert_eq!(garlic.modifier.as_deref(), Some("medium, roughly chopped"));
    assert_eq!(garlic.density_qualifier, Some(DensityQualifier::Chopped));
}

#[test]
fn british_quantity_batch_unit_and_non_unit_guard() {
    let makhani = from_str("1 quantity makhani sauce");
    assert_eq!(makhani.primary_name(), "makhani sauce");
    assert_eq!(
        makhani.effective_measures(),
        vec![Measure::new("batch", 1.0)]
    );
    assert_eq!(
        makhani.sub_recipe_hint,
        Some(SubRecipeHint {
            referenced_title: "makhani sauce".to_string(),
            page: None,
            method: SubRecipeRefMethod::BatchUnit,
        })
    );

    let masala = from_str("½ quantity onion-tomato masala");
    assert_eq!(masala.primary_name(), "onion-tomato masala");
    assert_eq!(
        masala.effective_measures(),
        vec![Measure::new("batch", 0.5)]
    );
    assert_eq!(
        masala.sub_recipe_hint,
        Some(SubRecipeHint {
            referenced_title: "onion-tomato masala".to_string(),
            page: None,
            method: SubRecipeRefMethod::BatchUnit,
        })
    );

    let plural = from_str("2 quantities makhani sauce");
    assert_eq!(
        plural.effective_measures(),
        vec![Measure::new("batch", 2.0)]
    );

    // Guard: non-unit indefinite prose must NOT invent a numeric batch.
    let salt = from_str("a small quantity of salt");
    assert_eq!(salt.quantity, Quantity::None);
    assert!(salt.effective_measures().is_empty());
    assert_eq!(salt.sub_recipe_hint, None);

    // Yield parsing for British "QUANTITY" / "quantities".
    let y1 = parse_yield("MAKES 1 QUANTITY").unwrap();
    assert_eq!(
        y1.equivalents,
        vec![YieldAmount {
            value: 1.0,
            upper_value: None,
            unit: "batch".to_string(),
            unit_kind: YieldUnitKind::Batch,
        }]
    );
    let y2 = parse_yield("Makes 2 quantities").unwrap();
    assert_eq!(y2.equivalents[0].value, 2.0);
    assert_eq!(y2.equivalents[0].unit, "batch");
    assert_eq!(y2.equivalents[0].unit_kind, YieldUnitKind::Batch);
}

#[test]
fn quantified_or_alternatives_populate_per_item_quantity_and_scale() {
    // 1. Different units & item-local prep on second branch.
    let garlic_ginger = from_str("3 garlic bulbs or 180g fresh root ginger");
    assert_eq!(garlic_ginger.items_relation, ItemsRelation::Alternate);
    assert_eq!(garlic_ginger.items.len(), 2);
    assert_eq!(garlic_ginger.items[0].name, "garlic bulbs");
    assert_eq!(garlic_ginger.items[0].quantity, None);
    assert_eq!(
        garlic_ginger.item_quantity(0).unwrap().effective_measures(),
        vec![Measure::new("whole", 3.0)]
    );
    assert_eq!(garlic_ginger.items[1].name, "root ginger");
    assert_eq!(garlic_ginger.items[1].form.as_deref(), Some("fresh"));
    assert_eq!(garlic_ginger.items[1].prep, vec!["fresh"]);
    assert_eq!(
        garlic_ginger.items[1]
            .quantity
            .as_ref()
            .unwrap()
            .effective_measures(),
        vec![Measure::new("g", 180.0)]
    );
    assert_eq!(garlic_ginger.modifier, None);
    assert!(garlic_ginger.parse_notes.alternate_items);

    // 2. Simple two-branch quantified alternative + scaling both branches.
    let fat = from_str("2 tbsp butter or 3 tbsp olive oil");
    assert_eq!(fat.items_relation, ItemsRelation::Alternate);
    assert_eq!(fat.items.len(), 2);
    assert_eq!(fat.items[0].name, "butter");
    assert_eq!(fat.items[0].quantity, None);
    assert_eq!(fat.items[1].name, "olive oil");
    assert_eq!(
        fat.items[1].quantity.as_ref().unwrap().effective_measures(),
        vec![Measure::new("tbsp", 3.0)]
    );
    assert_eq!(fat.modifier, None);
    assert_eq!(fat.to_string(), "2 tbsp butter or 3 tbsp olive oil");

    let doubled = fat.scale(2.0);
    assert_eq!(
        doubled.effective_measures(),
        vec![Measure::new("tbsp", 4.0)]
    );
    assert_eq!(doubled.items[0].quantity, None);
    assert_eq!(
        doubled.items[1]
            .quantity
            .as_ref()
            .unwrap()
            .effective_measures(),
        vec![Measure::new("tbsp", 6.0)]
    );

    // 3. Mixed unquantified primary alternatives + quantified trailing branch.
    let tea = from_str("2 tbsp loose Assam or Darjeeling tea, or 3 English breakfast teabags");
    assert_eq!(tea.items_relation, ItemsRelation::Alternate);
    assert_eq!(tea.items.len(), 3);
    assert_eq!(tea.items[0].name, "loose Assam tea");
    assert_eq!(tea.items[0].quantity, None);
    assert_eq!(tea.items[1].name, "Darjeeling tea");
    assert_eq!(tea.items[1].quantity, None);
    assert_eq!(tea.items[2].name, "English breakfast teabags");
    assert_eq!(
        tea.items[2].quantity.as_ref().unwrap().effective_measures(),
        vec![Measure::new("whole", 3.0)]
    );
    assert_eq!(tea.modifier, None);

    // 4. Clove vs powder.
    let garlic = from_str("1 clove garlic or 1 teaspoon garlic powder");
    assert_eq!(garlic.items_relation, ItemsRelation::Alternate);
    assert_eq!(garlic.items.len(), 2);
    assert_eq!(garlic.items[0].name, "garlic");
    assert_eq!(garlic.items[0].quantity, None);
    assert_eq!(
        garlic.effective_measures(),
        vec![Measure::new("clove", 1.0)]
    );
    assert_eq!(garlic.items[1].name, "garlic powder");
    assert_eq!(
        garlic.items[1]
            .quantity
            .as_ref()
            .unwrap()
            .effective_measures(),
        vec![Measure::new("tsp", 1.0)]
    );
    assert_eq!(garlic.modifier, None);

    // 5. Compact serde: unquantified items omit `quantity`, quantified items include it.
    let nuts = from_str("1/2 cup walnuts, pecans, or almonds");
    assert_eq!(nuts.items_relation, ItemsRelation::Alternate);
    assert_eq!(nuts.items.len(), 3);
    assert!(nuts.items.iter().all(|i| i.quantity.is_none()));
    let nuts_json = serde_json::to_value(&nuts).unwrap();
    for item in nuts_json["items"].as_array().unwrap() {
        assert!(item.get("quantity").is_none());
    }
    let fat_json = serde_json::to_value(&fat).unwrap();
    assert!(fat_json["items"][0].get("quantity").is_none());
    assert!(fat_json["items"][1].get("quantity").is_some());
    let roundtrip: ingredient::Ingredient = serde_json::from_value(fat_json).unwrap();
    assert_eq!(roundtrip, fat);
}

#[test]
fn quantified_or_alternatives_preserve_per_branch_modifiers() {
    let leeks =
        from_str("1 medium yellow onion or 3 leeks, white and light green parts, thinly sliced");
    assert_eq!(leeks.items_relation, ItemsRelation::Alternate);
    assert_eq!(leeks.items.len(), 2);
    assert_eq!(leeks.items[0].name, "yellow onion");
    assert_eq!(leeks.items[0].modifier, None);
    assert_eq!(leeks.items[1].name, "leeks");
    assert_eq!(
        leeks.items[1].modifier.as_deref(),
        Some("white and light green parts, thinly sliced")
    );
    assert_eq!(
        leeks.items[1]
            .quantity
            .as_ref()
            .unwrap()
            .effective_measures(),
        vec![Measure::new("whole", 3.0)]
    );

    let olives = from_str(
        "10 salted Chinese olives, pitted or 1 (12-ounce) jar pitted Kalamata olives in brine, drained, rinsed, and well drained",
    );
    assert_eq!(olives.items_relation, ItemsRelation::Alternate);
    assert_eq!(olives.items.len(), 2);
    assert_eq!(olives.modifier.as_deref(), Some("pitted"));
    assert_eq!(olives.items[0].name, "salted Chinese olives");
    assert_eq!(olives.items[0].modifier, None);
    assert_eq!(olives.items[1].name, "pitted Kalamata olives in brine");
    assert_eq!(
        olives.items[1].modifier.as_deref(),
        Some("drained, rinsed, and well drained")
    );

    // Compact serde: item without branch modifier omits `modifier`, item with override includes it.
    let json = serde_json::to_value(&leeks).unwrap();
    assert!(json["items"][0].get("modifier").is_none());
    assert_eq!(
        json["items"][1]["modifier"],
        serde_json::json!("white and light green parts, thinly sliced")
    );
    let roundtrip: ingredient::Ingredient = serde_json::from_value(json).unwrap();
    assert_eq!(roundtrip, leeks);
}

#[test]
fn compound_branches_in_quantified_alternatives_are_not_flattened() {
    // Compound primary branch + quantified alternative.
    let primary_compound = from_str("1 tsp salt and pepper or 2 tsp seasoning blend");
    assert_eq!(primary_compound.items_relation, ItemsRelation::Alternate);
    assert_eq!(primary_compound.items.len(), 2);
    assert_eq!(primary_compound.items[0].name, "salt and pepper");
    assert_eq!(primary_compound.items[0].quantity, None);
    assert_eq!(primary_compound.items[1].name, "seasoning blend");
    assert_eq!(
        primary_compound.items[1]
            .quantity
            .as_ref()
            .unwrap()
            .effective_measures(),
        vec![Measure::new("tsp", 2.0)]
    );

    // Primary item + compound quantified alternative branch.
    let alt_compound = from_str("2 tbsp butter or 1 tbsp oil and butter");
    assert_eq!(alt_compound.items_relation, ItemsRelation::Alternate);
    assert_eq!(alt_compound.items.len(), 2);
    assert_eq!(alt_compound.items[0].name, "butter");
    assert_eq!(alt_compound.items[0].quantity, None);
    assert_eq!(alt_compound.items[1].name, "oil and butter");
    assert_eq!(
        alt_compound.items[1]
            .quantity
            .as_ref()
            .unwrap()
            .effective_measures(),
        vec![Measure::new("tbsp", 1.0)]
    );
}
