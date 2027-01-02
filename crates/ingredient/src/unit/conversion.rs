//! Unit conversion graph for ingredient measurements.
//!
//! This module provides graph-based conversion between different measurement units
//! using user-provided mappings (e.g., "1 cup flour = 120g"). The conversion algorithm
//! finds the shortest path in the conversion graph to transform between units.

use std::collections::HashMap;
use std::str::FromStr;

use crate::canonical::{DensityQualifier, find_density_qualifier_in_text};

use super::{
    Unit,
    kind::MeasureKind,
    measure::Measure,
    measure::{DASH_TO_TSP, PINCH_TO_TSP, TSP_TO_ML},
    singular,
};
use petgraph::Graph;
use petgraph::graph::NodeIndex;
use tracing::debug;

pub type MeasureGraph = Graph<Unit, EdgeFactor>;

/// Parse a USDA / culinary portion label such as `"cup chopped"`, `"cup, shredded"`,
/// `"cup firmly packed"`, or `"tbsp, melted"` into its base [`Unit`] and optional
/// [`DensityQualifier`].
///
/// Bare known units (`"cup"`, `"g"`) return `(unit, None)`. Unrecognized labels
/// without a leading known unit return `(Unit::Other(singular(label)), None)`.
pub fn parse_portion_label(label: &str) -> (Unit, Option<DensityQualifier>) {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return (Unit::Other(String::new()), None);
    }
    if let Ok(unit) = Unit::from_str(trimmed)
        && !matches!(unit, Unit::Other(_))
    {
        return (unit, None);
    }

    // Check multi-word leading unit ("fl oz", "fluid oz", "fluid ounce(s)") first.
    let lower = trimmed.to_ascii_lowercase();
    for prefix in [
        "fluid ounces",
        "fluid ounce",
        "fluid oz",
        "fl. oz.",
        "fl. oz",
        "fl oz.",
        "fl oz",
    ] {
        if let Some(rest) = lower.strip_prefix(prefix)
            && (rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with(','))
        {
            let qual = find_density_qualifier_in_text(rest);
            return (Unit::FluidOunce, qual);
        }
    }

    // Single leading word before whitespace or comma.
    let split_idx = trimmed
        .find(|c: char| c.is_whitespace() || c == ',')
        .unwrap_or(trimmed.len());
    let head = trimmed[..split_idx].trim();
    let tail = trimmed[split_idx..].trim_start_matches([',', ' ']);
    if !head.is_empty()
        && let Ok(unit) = Unit::from_str(head)
        && !matches!(unit, Unit::Other(_))
        && let Some(qual) = find_density_qualifier_in_text(tail)
    {
        return (unit, Some(qual));
    }

    (Unit::Other(singular(trimmed).into_owned()), None)
}

/// Canonical graph node key for a normalized base unit paired with a
/// [`DensityQualifier`], e.g. `Unit::Other("tsp (chopped)")`.
fn qualified_unit_node(norm_base_unit: &Unit, qualifier: DensityQualifier) -> Unit {
    Unit::Other(format!(
        "{} ({})",
        norm_base_unit.to_str(),
        qualifier.as_str()
    ))
}

/// If `unit` is a qualified volume graph node (`"tsp (<q>)"` or `"ml (<q>)"`),
/// return its normalized base volume unit (`Unit::Teaspoon` or `Unit::Milliliter`).
fn qualified_volume_base(unit: &Unit) -> Option<Unit> {
    let Unit::Other(label) = unit else {
        return None;
    };
    let (prefix, rest) = label.split_once(" (")?;
    let qual_str = rest.strip_suffix(')')?;
    DensityQualifier::from_keyword(qual_str)?;
    match prefix {
        "tsp" => Some(Unit::Teaspoon),
        "ml" => Some(Unit::Milliliter),
        _ => None,
    }
}

/// Normalize a mapping endpoint for graph insertion, folding USDA portion labels
/// like `"cup chopped"` into their normalized base-unit value on a canonical
/// qualified node (`"tsp (chopped)"`).
fn normalize_mapping_endpoint(m: &Measure) -> (Unit, f64, f64) {
    if let Unit::Other(raw) = m.unit() {
        let (base_unit, qual) = parse_portion_label(raw);
        if let Some(q) = qual
            && !matches!(base_unit, Unit::Other(_))
        {
            let norm = Measure::new_with_upper(base_unit, m.value(), m.upper_value()).normalize();
            let node = qualified_unit_node(&norm.unit().normalize(), q);
            let lo = norm.value();
            let hi = norm.upper_value().unwrap_or(lo);
            return (node, lo, hi);
        }
    }
    let norm = m.normalize();
    let unit = norm.unit().normalize();
    let lo = norm.value();
    let hi = norm.upper_value().unwrap_or(lo);
    (unit, lo, hi)
}

/// Pick the measure a multi-amount ingredient should resolve from.
///
/// A stated weight is preferred over the written order because it is directly
/// comparable across products, metric weight first (see
/// [`canonical_measure`](crate::canonical_measure)). If no weight is present,
/// retain the first amount as written. An amount-less ingredient has no
/// canonical measure.
pub fn canonical_amount(amounts: &[Measure]) -> Option<&Measure> {
    crate::quantity::canonical_measure(amounts)
}

/// Convert written amounts to a target kind, preferring the canonical amount.
///
/// If that preferred measure has no path to `target`, retry every written amount
/// in input order. This keeps the canonical basis when possible while allowing,
/// for example, a later volume measure to provide a price when the preferred
/// weight has no money mapping.
pub fn convert_with_fallback(
    amounts: &[Measure],
    graph: &MeasureGraph,
    target: MeasureKind,
) -> Option<Measure> {
    canonical_amount(amounts)
        .and_then(|measure| convert_measure_with_graph(measure, target.clone(), graph))
        .or_else(|| {
            amounts
                .iter()
                .find_map(|measure| convert_measure_with_graph(measure, target.clone(), graph))
        })
}

/// Typed destination for the deep conversion module.
#[derive(Debug, Clone, PartialEq)]
pub enum ConversionTarget {
    /// Convert to the kind's canonical/best-fit display unit.
    Kind(MeasureKind),
    /// Convert to this exact canonical unit spelling.
    Unit(Unit),
}

/// Why a user mapping was excluded — wholly or in one direction — while
/// compiling conversions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectedMappingReason {
    /// The reference (`from`) side is zero or either side is negative, so the
    /// mapping states nothing usable. Dropped entirely.
    NonPositiveBound,
    /// A bound is NaN or infinite. Dropped entirely.
    NonFiniteBound,
    /// The measured (`to`) side is zero — a meaningful reading ("100 g of this
    /// has 0 g fat", "this batch cost $0"), so the forward edge is kept and only
    /// the reverse direction is dropped, since inverting it would divide by zero.
    /// The mapping still converts `from` → `to`.
    NonInvertibleBound,
}

/// A mapping excluded while compiling, and its stable input position.
///
/// [`RejectedMappingReason::NonInvertibleBound`] marks a *partial* exclusion —
/// the mapping is compiled one-way. Every other reason means it was dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct RejectedMapping {
    pub index: usize,
    pub from: Measure,
    pub to: Measure,
    pub reason: RejectedMappingReason,
}

/// Origin of one conversion path hop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionOrigin {
    Fixed,
    User,
}

/// Interval-aware hop in a conversion report.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionHop {
    pub from_unit: Unit,
    pub to_unit: Unit,
    pub factor: EdgeFactor,
    pub origin: ConversionOrigin,
}

/// Why a conversion could not be completed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionFailure {
    SourceUnavailable,
    TargetUnavailable,
    NoPath,
}

/// Rich diagnostic result from [`MeasureConversions::explain`].
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionReport {
    pub result: Result<Measure, ConversionFailure>,
    pub hops: Vec<ConversionHop>,
    pub rejected_mappings: Vec<RejectedMapping>,
}

/// Reusable, opaque conversion policy compiled from user mappings.
///
/// Petgraph remains exposed through the legacy [`MeasureGraph`] alias for
/// strict source compatibility; ordinary callers use this deep module and no
/// longer coordinate graph construction, canonical targets, reporting, and
/// visualization themselves.
#[derive(Debug, Clone)]
pub struct MeasureConversions {
    graph: MeasureGraph,
    rejected: Vec<RejectedMapping>,
}

/// The mapping-admission policy, shared by [`make_graph`] and
/// [`MeasureConversions`] so the two entry points can never disagree about the
/// same mapping set.
///
/// `None` means "compile both directions". A zero on the *measured* (`to`) side
/// is a reading, not a defect — a food really can carry 0 g of fat and a water
/// sub-recipe really does cost $0 — so it yields
/// [`RejectedMappingReason::NonInvertibleBound`]: the forward edge is kept and
/// only the reciprocal is dropped. Everything else is dropped outright.
fn classify_mapping(from: &Measure, to: &Measure) -> Option<RejectedMappingReason> {
    let from_lower = from.value();
    let to_lower = to.value();
    let bounds = [
        from_lower,
        from.upper_value().unwrap_or(from_lower),
        to_lower,
        to.upper_value().unwrap_or(to_lower),
    ];
    // A *point* zero on the reference side ("0 cups = 120 g") states nothing.
    // The upper-bound-only range form ("up to 5 cups", i.e. `(0.0, Some(5))`)
    // is a documented, meaningful measure — see `Measure::ordered_bounds` — so
    // it survives, one-way.
    let vacuous_reference = from_lower == 0.0 && from.upper_value().is_none();
    if bounds.iter().any(|bound| !bound.is_finite()) {
        Some(RejectedMappingReason::NonFiniteBound)
    } else if bounds.iter().any(|bound| *bound < 0.0) || vacuous_reference {
        Some(RejectedMappingReason::NonPositiveBound)
    } else if to_lower == 0.0 || from_lower == 0.0 {
        Some(RejectedMappingReason::NonInvertibleBound)
    } else {
        None
    }
}

/// Whether [`classify_mapping`] still admits the mapping into the graph.
/// A non-invertible mapping is admitted; `make_graph` drops the one direction
/// that would divide by zero.
fn is_admitted(reason: Option<RejectedMappingReason>) -> bool {
    !matches!(
        reason,
        Some(RejectedMappingReason::NonFiniteBound | RejectedMappingReason::NonPositiveBound)
    )
}

impl MeasureConversions {
    /// Compile a mapping set into a reusable conversion module.
    ///
    /// Admission is [`classify_mapping`]'s call, the same one [`make_graph`]
    /// makes, so `MeasureConversions::convert` and `convert_measure_with_graph`
    /// always agree. Rejections — including the one-way
    /// [`RejectedMappingReason::NonInvertibleBound`] — are reported through
    /// [`Self::rejected_mappings`].
    pub fn new(mappings: &[(Measure, Measure)]) -> Self {
        let rejected = mappings
            .iter()
            .enumerate()
            .filter_map(|(index, (from, to))| {
                classify_mapping(from, to).map(|reason| RejectedMapping {
                    index,
                    from: from.clone(),
                    to: to.clone(),
                    reason,
                })
            })
            .collect();
        Self {
            graph: make_graph(mappings),
            rejected,
        }
    }

    pub fn convert(&self, measure: &Measure, target: ConversionTarget) -> Option<Measure> {
        self.convert_with_qualifier(measure, None, target)
    }

    /// Convert `measure` to `target`, preferring an exact [`DensityQualifier`]
    /// match (e.g. `"cup chopped"`), then falling back to the bare unit, then
    /// to a primary qualified volume portion if no bare volume node exists.
    pub fn convert_with_qualifier(
        &self,
        measure: &Measure,
        qualifier: Option<DensityQualifier>,
        target: ConversionTarget,
    ) -> Option<Measure> {
        self.convert_explained_with_qualifier(measure, qualifier, target)
            .map(|(measure, _)| measure)
    }

    /// Convert an [`Ingredient`](crate::Ingredient) to `target` using its
    /// resolved `effective_measures()` and `density_qualifier`.
    pub fn convert_ingredient(
        &self,
        ingredient: &crate::Ingredient,
        target: ConversionTarget,
    ) -> Option<Measure> {
        let measures = ingredient.effective_measures();
        if let Some(canon) = canonical_amount(&measures)
            && let Some(converted) =
                self.convert_with_qualifier(canon, ingredient.density_qualifier, target.clone())
        {
            return Some(converted);
        }
        measures.iter().find_map(|m| {
            self.convert_with_qualifier(m, ingredient.density_qualifier, target.clone())
        })
    }

    pub fn explain(&self, measure: &Measure, target: ConversionTarget) -> ConversionReport {
        self.explain_with_qualifier(measure, None, target)
    }

    /// Like [`Self::explain`], using qualifier-aware portion matching.
    pub fn explain_with_qualifier(
        &self,
        measure: &Measure,
        qualifier: Option<DensityQualifier>,
        target: ConversionTarget,
    ) -> ConversionReport {
        let result = self.convert_explained_with_qualifier(measure, qualifier, target.clone());
        match result {
            Some((measure, steps)) => ConversionReport {
                result: Ok(measure),
                hops: steps
                    .into_iter()
                    .map(|step| {
                        let edge_factor = self.edge_factor(&step.from_unit, &step.to_unit);
                        let factor = edge_factor.unwrap_or_else(|| EdgeFactor::point(step.factor));
                        // Fixed steps are the seeded tsp<->ml volume bridge and
                        // synthetic pinch/dash -> tsp hops (when the caller did
                        // not supply an explicit pinch/dash edge in the graph).
                        let origin = match (&step.from_unit, &step.to_unit) {
                            (Unit::Teaspoon, Unit::Milliliter)
                            | (Unit::Milliliter, Unit::Teaspoon) => ConversionOrigin::Fixed,
                            _ if edge_factor.is_none()
                                && tiny_volume_in_tsp(&step.from_unit).is_some()
                                && step.to_unit == Unit::Teaspoon =>
                            {
                                ConversionOrigin::Fixed
                            }
                            _ => ConversionOrigin::User,
                        };
                        ConversionHop {
                            from_unit: step.from_unit,
                            to_unit: step.to_unit,
                            factor,
                            origin,
                        }
                    })
                    .collect(),
                rejected_mappings: self.rejected.clone(),
            },
            None => ConversionReport {
                result: Err(self.failure_for(measure, qualifier, &target)),
                hops: Vec::new(),
                rejected_mappings: self.rejected.clone(),
            },
        }
    }

    pub fn rejected_mappings(&self) -> &[RejectedMapping] {
        &self.rejected
    }

    pub fn to_dot(&self) -> String {
        print_graph(&self.graph)
    }

    pub fn connected_components(&self) -> Vec<Vec<String>> {
        let mut components = find_connected_components(&self.graph);
        for component in &mut components {
            component.sort();
        }
        components.sort();
        components
    }

    /// The minimal edges that join stored mappings the engine already treats
    /// as connected, for drawing a unit-mapping graph.
    ///
    /// `edges` names each mapping this module was built from by the unit
    /// strings the caller displays (the same strings its [`Measure`]s were
    /// built from). Built-in conversions (cup ↔ tbsp, g ↔ lb) and portion
    /// labels (`"tbsp, drained"`) can make two units convertible even when no
    /// stored edge joins them, so a drawing of the stored edges alone shows
    /// pieces that conversion treats as one. For every engine component the
    /// stored edges split into several pieces, this returns one edge per extra
    /// piece, preferring a same-kind pair of endpoints so the edge reads as the
    /// real conversion. A genuinely unreachable unit gets no edge.
    ///
    /// Bridges come back in the order their units first appear in `edges`.
    ///
    /// ```
    /// use ingredient::unit::{Measure, MeasureConversions};
    ///
    /// let stored = [("cup", "g"), ("lb", "dollar"), ("widget", "gadget")];
    /// let conversions = MeasureConversions::new(&[
    ///     (Measure::new("cup", 1.0), Measure::new("g", 120.0)),
    ///     (Measure::new("lb", 2.0), Measure::new("dollar", 5.0)),
    ///     (Measure::new("widget", 1.0), Measure::new("gadget", 3.0)),
    /// ]);
    /// assert_eq!(conversions.implicit_bridges(&stored), vec![("g", "lb")]);
    /// ```
    pub fn implicit_bridges<'a>(&self, edges: &[(&'a str, &'a str)]) -> Vec<(&'a str, &'a str)> {
        use petgraph::unionfind::UnionFind;

        // Distinct units in first-seen order, so the output is stable.
        let mut units: Vec<&'a str> = Vec::new();
        let mut index_of: HashMap<&'a str, usize> = HashMap::new();
        for &(a, b) in edges {
            for unit in [a, b] {
                index_of.entry(unit).or_insert_with(|| {
                    units.push(unit);
                    units.len() - 1
                });
            }
        }

        // The engine component of each unit's graph node: the same node
        // `make_graph` inserted for it (`None` when no admitted mapping did).
        let component_of_node: HashMap<NodeIndex, usize> =
            petgraph::algo::kosaraju_scc(&self.graph)
                .into_iter()
                .enumerate()
                .flat_map(|(component, nodes)| nodes.into_iter().map(move |n| (n, component)))
                .collect();
        let node_of: HashMap<&Unit, NodeIndex> = self
            .graph
            .node_indices()
            .map(|index| (&self.graph[index], index))
            .collect();
        let engine_component: Vec<Option<usize>> = units
            .iter()
            .map(|unit| {
                let (node, _, _) = normalize_mapping_endpoint(&Measure::new(unit, 1.0));
                node_of
                    .get(&node)
                    .and_then(|index| component_of_node.get(index))
                    .copied()
            })
            .collect();

        // The pieces the stored edges alone form.
        let mut pieces = UnionFind::<usize>::new(units.len());
        for &(a, b) in edges {
            if let (Some(&a), Some(&b)) = (index_of.get(a), index_of.get(b)) {
                pieces.union(a, b);
            }
        }

        let kind_of: Vec<MeasureKind> = units
            .iter()
            .map(|unit| {
                normalize_mapping_endpoint(&Measure::new(unit, 1.0))
                    .0
                    .kind()
            })
            .collect();

        // Group units by engine component, then by piece, in first-seen order.
        let mut components: Vec<(usize, Vec<Vec<usize>>)> = Vec::new();
        for (unit, component) in engine_component.iter().enumerate() {
            let Some(component) = *component else {
                continue;
            };
            let position = match components.iter().position(|(c, _)| *c == component) {
                Some(position) => position,
                None => {
                    components.push((component, Vec::new()));
                    components.len() - 1
                }
            };
            let component_pieces = &mut components[position].1;
            let root = pieces.find(unit);
            match component_pieces
                .iter_mut()
                .find(|piece| pieces.find(piece[0]) == root)
            {
                Some(piece) => piece.push(unit),
                None => component_pieces.push(vec![unit]),
            }
        }

        let mut bridges = Vec::new();
        for (_, component_pieces) in &components {
            let Some((anchor, rest)) = component_pieces.split_first() else {
                continue;
            };
            for piece in rest {
                let (a, b) = anchor
                    .iter()
                    .flat_map(|&a| piece.iter().map(move |&b| (a, b)))
                    .find(|&(a, b)| kind_of[a] == kind_of[b])
                    .unwrap_or((anchor[0], piece[0]));
                bridges.push((units[a], units[b]));
            }
        }
        bridges
    }

    fn convert_explained_with_qualifier(
        &self,
        measure: &Measure,
        qualifier: Option<DensityQualifier>,
        target: ConversionTarget,
    ) -> Option<(Measure, Vec<ConversionStep>)> {
        match target {
            ConversionTarget::Kind(kind) => {
                convert_measure_with_qualifier_explained(measure, qualifier, kind, &self.graph)
            }
            ConversionTarget::Unit(unit) => {
                let target_one = Measure::new_with_upper(unit.clone(), 1.0, None);
                let (target_node, factor, _) = normalize_mapping_endpoint(&target_one);
                let graph_target = MeasureKind::Other(target_node.to_str().into_owned());
                let (converted, steps) = convert_measure_with_qualifier_explained(
                    measure,
                    qualifier,
                    graph_target,
                    &self.graph,
                )?;
                let base = converted.normalize();
                let lower = round_sig(base.value() / factor, RESULT_SIG_FIGS);
                let upper = base
                    .upper_value()
                    .map(|value| round_sig(value / factor, RESULT_SIG_FIGS))
                    .filter(|value| *value > lower);
                Some((Measure::new_with_upper(unit, lower, upper), steps))
            }
        }
    }

    fn edge_factor(&self, from: &Unit, to: &Unit) -> Option<EdgeFactor> {
        let from = self
            .graph
            .node_indices()
            .find(|index| &self.graph[*index] == from)?;
        let to = self
            .graph
            .node_indices()
            .find(|index| &self.graph[*index] == to)?;
        let edge = self.graph.find_edge(from, to)?;
        self.graph.edge_weight(edge).copied()
    }

    fn failure_for(
        &self,
        measure: &Measure,
        qualifier: Option<DensityQualifier>,
        target: &ConversionTarget,
    ) -> ConversionFailure {
        let (base_measure, eff_qualifier) = decompose_qualified_measure(measure, qualifier);
        let base_node = base_measure.normalize().unit().normalize();
        let target_node = match target {
            ConversionTarget::Kind(kind) => kind.unit().normalize(),
            ConversionTarget::Unit(unit) => {
                normalize_mapping_endpoint(&Measure::new_with_upper(unit.clone(), 1.0, None)).0
            }
        };
        let has_node = |u: &Unit| self.graph.node_indices().any(|i| self.graph[i] == *u);
        let has_qualified_source = eff_qualifier.is_some_and(|q| {
            has_node(&qualified_unit_node(&base_node, q))
                || match base_node {
                    Unit::Teaspoon => has_node(&qualified_unit_node(&Unit::Milliliter, q)),
                    Unit::Milliliter => has_node(&qualified_unit_node(&Unit::Teaspoon, q)),
                    _ => false,
                }
        });
        let has_volume_fallback_source = matches!(base_measure.kind(), MeasureKind::Volume)
            && self
                .graph
                .node_indices()
                .any(|i| qualified_volume_base(&self.graph[i]).is_some());
        let has_source = has_node(&base_node)
            || (tiny_volume_in_tsp(&base_node).is_some() && has_node(&Unit::Teaspoon))
            || has_qualified_source
            || has_volume_fallback_source;
        let has_target = has_node(&target_node);
        if !has_source {
            ConversionFailure::SourceUnavailable
        } else if !has_target {
            ConversionFailure::TargetUnavailable
        } else {
            ConversionFailure::NoPath
        }
    }
}

/// A directed edge's conversion factor as a closed interval `[lower, upper]`.
///
/// For an ordinary point mapping (the common case — "1 cup = 120 g", a price, a
/// USDA nutrient) `lower == upper`. A *ranged* mapping carries a genuine
/// interval: the only producer today is a sub-recipe yield expressed as a range
/// ("1 batch = $6–8" when the batch contains a ranged ingredient). Conversions
/// multiply the interval along the path, so the range propagates to the result.
///
/// Inversion (the reverse edge) and a ranged *source* measure both use positive
/// interval division `[a,b] / [c,d] = [a/d, b/c]` — note the bound flip — so a
/// conversion that traverses a ranged edge backward stays correct.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgeFactor {
    pub lower: f64,
    pub upper: f64,
}

impl EdgeFactor {
    /// A degenerate (point) factor where both bounds coincide — every
    /// non-ranged mapping and the synthesized volume bridge.
    pub fn point(f: f64) -> Self {
        Self { lower: f, upper: f }
    }
}

impl std::fmt::Display for EdgeFactor {
    /// Point factors render as a bare number; ranged factors as `lo–hi`. Keeps
    /// the DOT graph viz (`print_graph`) readable.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.lower == self.upper {
            write!(f, "{}", self.lower)
        } else {
            write!(f, "{}–{}", self.lower, self.upper)
        }
    }
}

/// Add or update one directed conversion edge, skipping a non-finite factor.
///
/// A non-finite factor means this direction divides by a zero bound; the
/// opposite direction is still usable, so the edge is simply omitted rather than
/// the whole mapping discarded. If the edge already exists with a different
/// weight (e.g. both "1 cup = 120 g" and "1 cup = 130 g" were supplied) it is
/// updated in place — latest mapping wins — rather than adding a *parallel* edge
/// that fewest-hops A* would then pick between nondeterministically.
fn upsert_edge(
    g: &mut MeasureGraph,
    from: NodeIndex,
    to: NodeIndex,
    weight: EdgeFactor,
    m_from: &Measure,
    m_to: &Measure,
) {
    if !weight.lower.is_finite() || !weight.upper.is_finite() {
        debug!(
            "skipping non-invertible mapping direction {:?}->{:?} (zero bound)",
            m_from.unit(),
            m_to.unit()
        );
        return;
    }
    match g.find_edge(from, to) {
        Some(e) => {
            if g.edge_weight(e).is_some_and(|w| *w != weight) {
                debug!(
                    "conflicting mapping {:?}->{:?}, using latest weight {:?}",
                    m_from.unit(),
                    m_to.unit(),
                    weight
                );
                if let Some(w) = g.edge_weight_mut(e) {
                    *w = weight;
                }
            }
        }
        None => {
            g.add_edge(from, to, weight);
        }
    }
}

/// Build a conversion graph from a list of measurement mappings.
///
/// Each mapping represents an equivalence like "1 cup flour = 120g".
/// The graph stores nodes as units and edges as conversion factors.
/// Mappings are admitted by [`classify_mapping`] — the policy
/// [`MeasureConversions`] uses too — and both directions (A→B and B→A) are added,
/// except where a zero bound would make one of them divide by zero (see
/// [`upsert_edge`]).
///
/// # Arguments
/// * `mappings` - Slice of (from, to) measurement pairs
///
/// # Returns
/// A directed graph where nodes are units and edges are conversion factors
pub fn make_graph(mappings: &[(Measure, Measure)]) -> MeasureGraph {
    let mut g = Graph::<Unit, EdgeFactor>::new();
    let mut unit_index: HashMap<Unit, NodeIndex> = HashMap::new();

    for (m_a, m_b) in mappings.iter() {
        // Same admission policy `MeasureConversions` applies, so the two public
        // entry points never disagree about a mapping set.
        if !is_admitted(classify_mapping(m_a, m_b)) {
            continue;
        }
        let (unit_a, a_lo, a_hi) = normalize_mapping_endpoint(m_a);
        let (unit_b, b_lo, b_hi) = normalize_mapping_endpoint(m_b);

        let n_a = *unit_index
            .entry(unit_a.clone())
            .or_insert_with(|| g.add_node(unit_a));
        let n_b = *unit_index
            .entry(unit_b.clone())
            .or_insert_with(|| g.add_node(unit_b));

        // Full-precision interval factors. Point mappings collapse to
        // lower == upper; a ranged mapping yields a genuine interval. Interval
        // division [b]/[a] with all-positive bounds: lower = b_lo/a_hi,
        // upper = b_hi/a_lo (the inverse flips the bounds). Kept full-precision
        // so multi-hop paths don't compound rounding drift; the result is
        // rounded once at the end (see `RESULT_SIG_FIGS`).
        //
        // Each direction divides by the *other* side's bounds, so a zero bound
        // poisons one direction only. "100 g = 0 g fat" is a real reading: the
        // forward factor is 0/100 = 0 (keep it, so the conversion yields 0), while
        // the reverse is 100/0 = inf (drop it — nothing can convert *from* zero
        // fat). Each direction is emitted only if its factor is finite, so a graph
        // never carries an inf/NaN edge for A* to traverse.
        let a_to_b_weight = EdgeFactor {
            lower: b_lo / a_hi,
            upper: b_hi / a_lo,
        };
        let b_to_a_weight = EdgeFactor {
            lower: a_lo / b_hi,
            upper: a_hi / b_lo,
        };

        upsert_edge(&mut g, n_a, n_b, a_to_b_weight, m_a, m_b);
        upsert_edge(&mut g, n_b, n_a, b_to_a_weight, m_b, m_a);
    }

    // Bridge the two volume normalization bases (teaspoon for the US/spoon family,
    // milliliter for the metric family). Without this edge the families are disconnected,
    // so a US-volume-only graph can't reach the `ml` node that `MeasureKind::Volume`
    // targets (the "1 cup -> Volume: not convertible" bug). The ratio is a fixed
    // geometric constant, density-independent. Only seed when a volume unit is already
    // present, so unrelated graphs (and the graph viz / island detector) gain no stray
    // nodes.
    if unit_index.contains_key(&Unit::Teaspoon) || unit_index.contains_key(&Unit::Milliliter) {
        let n_tsp = *unit_index
            .entry(Unit::Teaspoon)
            .or_insert_with(|| g.add_node(Unit::Teaspoon));
        let n_ml = *unit_index
            .entry(Unit::Milliliter)
            .or_insert_with(|| g.add_node(Unit::Milliliter));
        if g.find_edge(n_tsp, n_ml).is_none() {
            g.add_edge(n_tsp, n_ml, EdgeFactor::point(TSP_TO_ML));
            g.add_edge(n_ml, n_tsp, EdgeFactor::point(1.0 / TSP_TO_ML));
        }
    }

    g
}

/// Significant figures a conversion result is rounded to.
///
/// This is deliberately NOT an integer round. Rounding a result to a whole
/// number of the target kind's base unit annihilates any value below half of
/// that unit, and the base unit for `MeasureKind::Other(_)` is a whole COUNT
/// (`Unit::Whole`) — so "825 g of a 5 lb bag" (0.36 bags) became 0 bags, and a
/// consumer multiplying that by a package price got exactly zero. Sub-gram
/// weights and sub-kcal nutrients vanished the same way.
///
/// Significant figures are scale-relative, so a small value keeps its precision
/// instead of collapsing: 0.36 stays 0.36, 0.15625 g stays 0.15625 g. Six is far
/// below f64 noise but far above any real recipe tolerance, and it still absorbs
/// artifacts like `24 × (1/6) == 3.9999999999999996`, which keeps the
/// `upper > lower` range suppression below from fabricating hairline ranges.
///
/// (Before commit `be4be71` the crate kept two decimals of the base unit; that
/// commit — a nom v8 upgrade — silently replaced it with a bare `.round()`.)
const RESULT_SIG_FIGS: i32 = 6;

/// Round `x` to `sig` significant figures. Zero and non-finite values pass
/// through unchanged.
///
/// Used for two things: graph labels (at 3 sig figs, so the viz isn't buried in
/// noise) and the final conversion result (at [`RESULT_SIG_FIGS`]). Rounding to
/// significant figures rather than to a fixed number of decimals is what keeps
/// the result scale-relative — see [`RESULT_SIG_FIGS`].
fn round_sig(x: f64, sig: i32) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let d = (sig - 1) - x.abs().log10().floor() as i32;
    let p = 10f64.powi(d);
    (x * p).round() / p
}

/// A conversion factor formatted for a graph label: a bare number for a point
/// factor, `lo–hi` for a range. Rounded to 3 significant figures so the viz
/// isn't buried in full-precision noise like "0.0083333333333".
fn factor_label(f: &EdgeFactor) -> String {
    let lo = round_sig(f.lower, 3);
    if f.lower == f.upper {
        format!("{lo}")
    } else {
        format!("{lo}–{}", round_sig(f.upper, 3))
    }
}

/// Render the conversion graph as a DOT diagram. Used both for ad-hoc debugging
/// and as the source for the unit-mapping graph visualization, so it makes a few
/// readability choices over a raw petgraph dump:
///
/// - The two opposing edges of each mapping (`make_graph` adds A→B and B→A)
///   collapse into one `dir=both` edge, so reciprocal labels don't overlap. The
///   label is the canonical low→high node-index direction's factor.
/// - Factors are rounded to 3 significant figures (see [`factor_label`]).
/// - Each node carries a `class` of its [`MeasureKind`] ("weight", "volume",
///   "nutrient", …) so a host can theme nodes by category.
/// - The synthesized teaspoon↔milliliter volume bridge is dashed, to read as
///   derived rather than user-provided.
// Escape `"` and `\` (and fold newlines) so a unit name like `1" cubes` can't
// terminate a DOT label early and yield invalid DOT the renderer rejects.
fn dot_escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace(['\n', '\r'], " ")
}

pub fn print_graph(g: &MeasureGraph) -> String {
    use petgraph::visit::EdgeRef;
    use std::collections::HashSet;
    use std::fmt::Write as _;

    let mut out = String::from("digraph {\n");

    for idx in g.node_indices() {
        let unit = &g[idx];
        let class = match unit.kind() {
            MeasureKind::Weight => "weight",
            MeasureKind::Volume => "volume",
            MeasureKind::Money => "money",
            MeasureKind::Calories => "calories",
            MeasureKind::Time => "time",
            MeasureKind::Temperature => "temperature",
            MeasureKind::Length => "length",
            MeasureKind::Nutrient(_) => "nutrient",
            MeasureKind::Other(_) => "other",
        };
        let _ = writeln!(
            out,
            "    {} [ label = \"{}\", class = \"{class}\" ]",
            idx.index(),
            dot_escape(&unit.to_string())
        );
    }

    let mut seen: HashSet<(usize, usize)> = HashSet::new();
    for e in g.edge_references() {
        let (a, b) = (e.source().index(), e.target().index());
        let (lo, hi) = (a.min(b), a.max(b));
        if !seen.insert((lo, hi)) {
            continue;
        }
        let fwd = g
            .find_edge(NodeIndex::new(lo), NodeIndex::new(hi))
            .and_then(|edge| g.edge_weight(edge))
            .copied();
        let rev = g
            .find_edge(NodeIndex::new(hi), NodeIndex::new(lo))
            .and_then(|edge| g.edge_weight(edge))
            .copied();
        let bridge = matches!(
            (&g[NodeIndex::new(lo)], &g[NodeIndex::new(hi)]),
            (Unit::Teaspoon, Unit::Milliliter) | (Unit::Milliliter, Unit::Teaspoon)
        );
        let style = if bridge { ", style = \"dashed\"" } else { "" };
        match (fwd, rev) {
            (Some(weight), Some(_)) => {
                // Label with the low→high direction's factor for determinism.
                let _ = writeln!(
                    out,
                    "    {lo} -> {hi} [ label = \"{}\", dir = \"both\"{style} ]",
                    dot_escape(&factor_label(&weight))
                );
            }
            (Some(weight), None) => {
                let _ = writeln!(
                    out,
                    "    {lo} -> {hi} [ label = \"{}\"{style} ]",
                    dot_escape(&factor_label(&weight))
                );
            }
            (None, Some(weight)) => {
                let _ = writeln!(
                    out,
                    "    {hi} -> {lo} [ label = \"{}\"{style} ]",
                    dot_escape(&factor_label(&weight))
                );
            }
            (None, None) => {}
        }
    }

    out.push_str("}\n");
    out
}

/// Detect disconnected components (islands) in the unit conversion graph.
///
/// Returns the connected components, each a list of unit strings. Single-node
/// components are dropped since they can't form a meaningful conversion path.
/// Uses strongly-connected components so one-way non-invertible edges do not
/// merge components.
///
/// # Arguments
/// * `graph` - A conversion graph built from [`make_graph`]
///
/// # Returns
/// A vector of components, each a vector of unit strings
pub fn find_connected_components(graph: &MeasureGraph) -> Vec<Vec<String>> {
    petgraph::algo::kosaraju_scc(graph)
        .into_iter()
        .map(|component| {
            component
                .into_iter()
                .filter_map(|node_idx| graph.node_weight(node_idx).map(|unit| unit.to_string()))
                .collect::<Vec<String>>()
        })
        .filter(|component| component.len() > 1)
        .collect()
}

/// One hop of an explained conversion path: `from_unit —×factor→ to_unit`.
///
/// Units are the *normalized* graph nodes (e.g. a cup amount enters the graph
/// at the teaspoon node), so a path reads exactly as the graph traversed it.
#[derive(Debug, Clone, PartialEq)]
pub struct ConversionStep {
    pub from_unit: Unit,
    pub to_unit: Unit,
    pub factor: f64,
}

/// A tiny volumetric unit's size in teaspoons, if `unit` is one.
///
/// `unit` must already be normalized (lowercase + singular), which is how every
/// caller has it — so `"Pinches"` arrives here as `Other("pinch")`.
fn tiny_volume_in_tsp(unit: &Unit) -> Option<f64> {
    match unit {
        Unit::Other(s) => match s.as_str() {
            "pinch" => Some(PINCH_TO_TSP),
            "dash" => Some(DASH_TO_TSP),
            _ => None,
        },
        _ => None,
    }
}

/// Convert a measure to a target kind using qualifier-aware portion matching.
///
/// Resolution order:
/// 1. Exact `(unit, qualifier)` match in `graph` (supporting US/metric volume
///    bridging so `2 tbsp chopped` or `240 ml chopped` hits `cup chopped`).
/// 2. Bare unit match (`convert_measure_with_graph_explained`).
/// 3. Primary qualified volume portion fallback when converting a volume measure
///    and the graph only has qualified volume portions (e.g. only `"cup, chopped"`).
pub fn convert_measure_with_qualifier(
    measure: &Measure,
    qualifier: Option<DensityQualifier>,
    target: MeasureKind,
    graph: &MeasureGraph,
) -> Option<Measure> {
    convert_measure_with_qualifier_explained(measure, qualifier, target, graph).map(|(m, _)| m)
}

/// Decompose a measure whose unit carries a USDA portion label (e.g. `"cup chopped"`)
/// into its base unit and effective qualifier.
fn decompose_qualified_measure(
    measure: &Measure,
    qualifier: Option<DensityQualifier>,
) -> (Measure, Option<DensityQualifier>) {
    if let Unit::Other(raw) = measure.unit() {
        let (base_u, parsed_q) = parse_portion_label(raw);
        if let Some(q) = parsed_q
            && !matches!(base_u, Unit::Other(_))
        {
            return (
                Measure::new_with_upper(base_u, measure.value(), measure.upper_value()),
                qualifier.or(Some(q)),
            );
        }
    }
    (measure.clone(), qualifier)
}

/// Explained variant of [`convert_measure_with_qualifier`].
pub fn convert_measure_with_qualifier_explained(
    measure: &Measure,
    qualifier: Option<DensityQualifier>,
    target: MeasureKind,
    graph: &MeasureGraph,
) -> Option<(Measure, Vec<ConversionStep>)> {
    let (base_measure, eff_qualifier) = decompose_qualified_measure(measure, qualifier);

    // Tier 1: Exact qualifier match.
    if let Some(q) = eff_qualifier
        && let Some(hit) = convert_from_qualified_node(&base_measure, q, target.clone(), graph)
    {
        return Some(hit);
    }

    // Tier 2: Bare unit conversion.
    if let Some(hit) = convert_measure_with_graph_explained(&base_measure, target.clone(), graph) {
        return Some(hit);
    }

    // Tier 3: Primary qualified volume portion fallback.
    if matches!(base_measure.kind(), MeasureKind::Volume) {
        let norm = base_measure.normalize();
        for idx in graph.node_indices() {
            let node = &graph[idx];
            if let Some(node_vol_base) = qualified_volume_base(node) {
                let rescaled = rescale_volume_base(&norm, &node_vol_base);
                let qualified_input =
                    Measure::new_with_upper(node.clone(), rescaled.value(), rescaled.upper_value());
                if let Some(hit) =
                    convert_measure_with_graph_explained(&qualified_input, target.clone(), graph)
                {
                    return Some(hit);
                }
            }
        }
    }

    None
}

fn convert_from_qualified_node(
    measure: &Measure,
    qualifier: DensityQualifier,
    target: MeasureKind,
    graph: &MeasureGraph,
) -> Option<(Measure, Vec<ConversionStep>)> {
    let norm = measure.normalize();
    let norm_unit = norm.unit().normalize();

    // Direct normalized base unit + qualifier (e.g. `tsp (chopped)` or `ml (chopped)`).
    let direct_node = qualified_unit_node(&norm_unit, qualifier);
    if graph.node_indices().any(|i| graph[i] == direct_node) {
        let qualified_input =
            Measure::new_with_upper(direct_node, norm.value(), norm.upper_value());
        if let Some(hit) =
            convert_measure_with_graph_explained(&qualified_input, target.clone(), graph)
        {
            return Some(hit);
        }
    }

    // Volume bridge across tsp <-> ml for qualified nodes (`240 ml` -> `tsp (chopped)`).
    let alt_base = match norm_unit {
        Unit::Teaspoon => Some(Unit::Milliliter),
        Unit::Milliliter => Some(Unit::Teaspoon),
        _ => None,
    };
    if let Some(alt_base) = alt_base {
        let bridged_node = qualified_unit_node(&alt_base, qualifier);
        if graph.node_indices().any(|i| graph[i] == bridged_node) {
            let rescaled = rescale_volume_base(&norm, &alt_base);
            let qualified_input =
                Measure::new_with_upper(bridged_node, rescaled.value(), rescaled.upper_value());
            return convert_measure_with_graph_explained(&qualified_input, target, graph);
        }
    }

    None
}

fn rescale_volume_base(norm: &Measure, target_base: &Unit) -> Measure {
    match (norm.unit(), target_base) {
        (Unit::Teaspoon, Unit::Milliliter) => Measure::new_with_upper(
            Unit::Milliliter,
            norm.value() * TSP_TO_ML,
            norm.upper_value().map(|u| u * TSP_TO_ML),
        ),
        (Unit::Milliliter, Unit::Teaspoon) => Measure::new_with_upper(
            Unit::Teaspoon,
            norm.value() / TSP_TO_ML,
            norm.upper_value().map(|u| u / TSP_TO_ML),
        ),
        _ => norm.clone(),
    }
}

/// Convert a measure to a target kind using a pre-built conversion graph.
///
/// This uses the A* algorithm to find the shortest path in the conversion graph
/// from the source unit to a unit of the target kind. The conversion factor
/// is computed by multiplying all edge weights along the path.
///
/// Use this when converting multiple measures to avoid rebuilding the graph
/// each time. Build the graph once with [`make_graph`] and reuse it.
///
/// # Arguments
/// * `measure` - The measure to convert
/// * `target` - The target measurement kind (e.g., Weight, Volume)
/// * `graph` - A pre-built conversion graph from [`make_graph`]
///
/// # Returns
/// `Some(converted_measure)` if a conversion path exists, `None` otherwise
pub fn convert_measure_with_graph(
    measure: &Measure,
    target: MeasureKind,
    graph: &MeasureGraph,
) -> Option<Measure> {
    convert_measure_with_qualifier_explained(measure, None, target, graph).map(|(m, _)| m)
}

/// Like [`convert_measure_with_graph`], but also returns the traversed path —
/// one [`ConversionStep`] per graph edge, in order, whose factors multiply to
/// the overall conversion factor (empty when source and target share a node).
/// This is the conversion's "show your work": it makes a wrong result
/// self-explanatory (e.g. a 34 g amount reaching money via a bogus
/// `g → whole → $` route reads right off the steps).
// `skip_all` + `level = "trace"`: this runs on the per-conversion hot path (every
// nutrient/cost/weight resolution per row per recipe). The default `#[instrument]`
// is INFO and Debug-formats ALL args — including the whole `MeasureGraph` (a
// petgraph) — into the span on every call, building a large transient String.
// Under a reused WASM isolate that allocation churn (and any subscriber state) is
// per-call overhead nobody consumes in prod. Keep the span for explain-path
// debugging but make it free when disabled: no arg formatting, below INFO.
#[tracing::instrument(level = "trace", skip_all)]
pub fn convert_measure_with_graph_explained(
    measure: &Measure,
    target: MeasureKind,
    graph: &MeasureGraph,
) -> Option<(Measure, Vec<ConversionStep>)> {
    let input = measure.normalize();
    // Normalize BOTH endpoints the exact way `make_graph` normalizes its nodes
    // (`unit().normalize()` — lowercase + singularize + promote known aliases), so
    // the node lookups below can't miss. Without this on the target, a descriptor
    // that singularizes — only `carbs` -> `carb` among the tier-1 nutrients —
    // looks up `Other("g carbs")` while the graph stored `Other("g carb")`, and
    // carbs silently fail to convert (rolling up to zero) while every other
    // nutrient works. The source side was already singularized via
    // `measure.normalize()`, but normalizing it through the same function keeps
    // the two endpoints symmetric and order-independent.
    let mut input = input;
    let mut unit_a = input.unit().normalize();
    let unit_b = target.unit().normalize();

    // A pinch or dash is a fixed volumetric convention (see DASH_TO_TSP /
    // PINCH_TO_TSP), not a density — "1 pinch = 1/16 tsp" holds for salt, cayenne,
    // and everything else alike. Like the oz→g identity below, that makes it a
    // fact the engine owns rather than something a mapping has to supply, so
    // rescale into teaspoons and enter the graph at the tsp node. Doing it here
    // instead of seeding `pinch`/`dash` nodes in `make_graph` keeps them out of
    // every volume graph: `make_graph` never sees the source measure, so it would
    // have to add them unconditionally, polluting the graph viz and island
    // detection with nodes no mapping mentions.
    //
    // An explicit `pinch` node wins — if the caller mapped "1 pinch = 0.4 g" for
    // this product, that measured value beats the convention.
    let mut steps: Vec<ConversionStep> = Vec::new();
    if let Some(tsp) = tiny_volume_in_tsp(&unit_a)
        && !graph.node_indices().any(|i| graph[i] == unit_a)
    {
        steps.push(ConversionStep {
            from_unit: unit_a,
            to_unit: Unit::Teaspoon,
            factor: tsp,
        });
        input = Measure::new_with_upper(
            Unit::Teaspoon,
            input.value() * tsp,
            input.upper_value().map(|u| u * tsp),
        );
        unit_a = Unit::Teaspoon;
    }

    // Identity: once normalized, the measure may already sit in the target kind's
    // base unit (every mass unit normalizes to grams, and Weight targets grams).
    // That equivalence is a fixed, density-independent fact, so resolve it directly
    // instead of requiring both units to appear in the mapping graph. Without this,
    // a bare "8½ oz" with no product mapping can't reach Weight even though oz→g is
    // constant, and an empty graph fails even g→Weight.
    if unit_a == unit_b {
        // Round like the graph path below, so identity and multi-hop conversions
        // agree. Apply the same `upper > lower` suppression as the graph path so a
        // ranged input whose bounds round equal doesn't return a degenerate range
        // here while the graph path returns a point.
        let lo = round_sig(input.value(), RESULT_SIG_FIGS);
        let hi = input
            .upper_value()
            .map(|u| round_sig(u, RESULT_SIG_FIGS))
            .filter(|&u| u > lo);
        let resolved = Measure::new_with_upper(unit_b, lo, hi);
        // `steps` is empty unless a pinch/dash rescale landed us on the target
        // node, in which case that one synthetic hop IS the whole path.
        return Some((resolved.denormalize(), steps));
    }

    let n_a = graph.node_indices().find(|i| graph[*i] == unit_a)?;
    let n_b = graph.node_indices().find(|i| graph[*i] == unit_b)?;

    debug!("calculating {:?} to {:?}", n_a, n_b);
    // Edge cost is a uniform 1.0 (fewest hops), NOT the edge weight. The weight is
    // the conversion *factor*, and the result is the PRODUCT of factors along the
    // path (below) — so minimizing their SUM would optimize the wrong quantity. It
    // could prefer a cheap-sum indirect route (or a chain of <1 reverse edges) over
    // a direct user mapping, returning a derived value instead of the authoritative
    // one and compounding rounding. In a consistent graph every path yields the same
    // product, so fewest hops is correct and minimizes multiplicative drift.
    let Some((_, path)) =
        petgraph::algo::astar(graph, n_a, |finish| finish == n_b, |_| 1.0, |_| 0.0)
    else {
        debug!("convert failed for {:?}", input);
        return None;
    };
    let mut factor_lo: f64 = 1.0;
    let mut factor_hi: f64 = 1.0;
    steps.reserve(path.len().saturating_sub(1));
    for x in 0..path.len() - 1 {
        let (n_from, n_to) = (*path.get(x)?, *path.get(x + 1)?);
        let edge = graph.find_edge(n_from, n_to)?;
        let weight = *graph.edge_weight(edge)?;
        steps.push(ConversionStep {
            from_unit: graph[n_from].clone(),
            to_unit: graph[n_to].clone(),
            // Report the lower bound: point edges have lower == upper, and the
            // only ranged edges (sub-recipe yields) never appear in ingredient
            // explain paths, so a single display factor stays faithful.
            factor: weight.lower,
        });
        factor_lo *= weight.lower;
        factor_hi *= weight.upper;
    }

    // Result range = input range × factor interval (all bounds positive):
    // lower = input_lo × factor_lo, upper = input_hi × factor_hi. Suppress an
    // upper that rounds equal to the lower so a point conversion of a point
    // amount never fabricates a range.
    let input_val = input.value();
    let input_upper = input.upper_value();
    let lower = round_sig(input_val * factor_lo, RESULT_SIG_FIGS);
    let upper = round_sig(
        input_upper.unwrap_or(input_val) * factor_hi,
        RESULT_SIG_FIGS,
    );
    let result = Measure::new_with_upper(unit_b, lower, (upper > lower).then_some(upper));
    debug!("{:?} -> {:?} ({} hops)", input, result, path.len());
    Some((result.denormalize(), steps))
}

/// Unit node used by [`make_graph`] for a display unit string (e.g. `"cup"` →
/// [`Unit::Teaspoon`] after volume normalization).
pub fn mapping_graph_unit(unit: &str) -> Unit {
    Measure::new(unit, 1.0).normalize().unit().normalize()
}

/// [`MeasureKind`] for converting to a specific unit via user mappings.
pub fn mapping_target_kind(unit: &str) -> MeasureKind {
    MeasureKind::Other(mapping_graph_unit(unit).to_str().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert_measure_via_mappings(
        measure: &Measure,
        target: MeasureKind,
        mappings: &[(Measure, Measure)],
    ) -> Option<Measure> {
        measure.convert_measure_via_mappings(target, mappings)
    }

    /// Bridges for stored `(unit, value, unit, value)` mappings, as sorted
    /// `a|b` keys so assertions don't depend on endpoint order.
    fn bridges(stored: &[(&str, f64, &str, f64)]) -> Vec<String> {
        let mappings: Vec<(Measure, Measure)> = stored
            .iter()
            .map(|&(a, av, b, bv)| (Measure::new(a, av), Measure::new(b, bv)))
            .collect();
        let edges: Vec<(&str, &str)> = stored.iter().map(|&(a, _, b, _)| (a, b)).collect();
        let mut keys: Vec<String> = MeasureConversions::new(&mappings)
            .implicit_bridges(&edges)
            .into_iter()
            .map(|(a, b)| {
                let mut pair = [a, b];
                pair.sort_unstable();
                pair.join("|")
            })
            .collect();
        keys.sort();
        keys
    }

    #[test]
    fn implicit_bridges_join_pieces_the_engine_connects() {
        // A cup price is its own stored piece, but cup reaches the food cluster
        // through the built-in volume family and the "tbsp, drained" portion:
        // one bridge, on the same-kind pair.
        assert_eq!(
            bridges(&[
                ("g", 100.0, "kcal", 387.0),
                ("g", 1.0, "tbsp, drained", 0.0667),
                ("cup", 1.0, "dollar", 5.0),
                ("tbsp, drained", 1.0, "tbsp", 1.0),
            ]),
            ["cup|tbsp"]
        );
        // Several pieces in one engine component each get one bridge.
        assert_eq!(
            bridges(&[
                ("cup", 1.0, "g", 120.0),
                ("lb", 2.0, "dollar", 5.0),
                ("tbsp", 1.0, "kcal", 60.0),
            ]),
            ["cup|tbsp", "g|lb"]
        );
        // Plural / case-variant custom units normalize to the same kind so the
        // drawn bridge joins `serving` <-> `Servings`, not unrelated `g` <-> `dollar`.
        assert_eq!(
            bridges(&[
                ("g", 100.0, "serving", 1.0),
                ("Servings", 2.0, "dollar", 5.0),
            ]),
            ["Servings|serving"]
        );
    }

    #[test]
    fn implicit_bridges_leave_connected_and_unreachable_units_alone() {
        // Already connected by stored edges.
        assert!(bridges(&[("cup", 1.0, "g", 120.0), ("g", 100.0, "dollar", 2.0)]).is_empty());
        // A true island, a single unit, unitless endpoints, and an inadmissible
        // mapping that never reached the graph.
        assert!(bridges(&[("cup", 1.0, "g", 120.0), ("widget", 1.0, "gadget", 3.0)]).is_empty());
        assert!(bridges(&[("cup", 1.0, "cup", 2.0)]).is_empty());
        assert!(bridges(&[("", 1.0, "widget", 2.0), ("lb", 1.0, "dollar", 3.0)]).is_empty());
        assert_eq!(
            bridges(&[("", 1.0, "g", 50.0), ("lb", 1.0, "dollar", 3.0)]),
            ["g|lb"]
        );
        assert!(bridges(&[("widget", -1.0, "gadget", 1.0), ("lb", 1.0, "dollar", 3.0)]).is_empty());
        assert!(bridges(&[]).is_empty());
    }

    #[test]
    fn canonical_amount_prefers_the_first_weight() {
        let amounts = [
            Measure::new("cup", 1.0),
            Measure::new("g", 50.0),
            Measure::new("oz", 2.0),
        ];

        assert_eq!(canonical_amount(&amounts), Some(&amounts[1]));
    }

    #[test]
    fn canonical_amount_uses_first_amount_or_none() {
        let amounts = [Measure::new("cup", 1.0), Measure::new("tbsp", 2.0)];

        assert_eq!(canonical_amount(&amounts), Some(&amounts[0]));
        assert_eq!(canonical_amount(&[]), None);
    }

    #[test]
    fn convert_with_fallback_uses_first_reachable_written_amount() {
        let graph = make_graph(&[
            (Measure::new("first", 1.0), Measure::new("$", 2.0)),
            (Measure::new("second", 1.0), Measure::new("$", 1.0)),
        ]);
        let amounts = [
            Measure::new("g", 100.0),
            Measure::new("first", 1.0),
            Measure::new("second", 1.0),
        ];

        assert_eq!(
            convert_with_fallback(&amounts, &graph, MeasureKind::Money),
            Some(Measure::new("$", 2.0))
        );
    }

    #[test]
    fn convert_with_fallback_keeps_the_canonical_conversion_when_it_reaches() {
        let graph = make_graph(&[
            (Measure::new("first", 1.0), Measure::new("$", 2.0)),
            (Measure::new("g", 100.0), Measure::new("$", 1.0)),
        ]);
        let amounts = [Measure::new("first", 1.0), Measure::new("g", 100.0)];

        assert_eq!(
            convert_with_fallback(&amounts, &graph, MeasureKind::Money),
            Some(Measure::new("$", 1.0))
        );
    }

    #[test]
    fn convert_with_fallback_returns_none_without_a_target_path() {
        let graph = make_graph(&[(Measure::new("cup", 1.0), Measure::new("g", 120.0))]);
        let amounts = [Measure::new("g", 100.0), Measure::new("cup", 1.0)];

        assert_eq!(
            convert_with_fallback(&amounts, &graph, MeasureKind::Money),
            None
        );
    }

    #[test]
    fn convert_with_fallback_returns_none_for_empty_amounts() {
        assert_eq!(
            convert_with_fallback(&[], &make_graph(&[]), MeasureKind::Money),
            None
        );
    }

    #[test]
    fn convert_with_fallback_preserves_conversion_ranges() {
        let graph = make_graph(&[(Measure::new("cup", 1.0), Measure::with_range("$", 2.0, 4.0))]);
        let amounts = [Measure::new("g", 100.0), Measure::new("cup", 2.0)];

        assert_eq!(
            convert_with_fallback(&amounts, &graph, MeasureKind::Money),
            Some(Measure::with_range("$", 4.0, 8.0))
        );
    }

    #[rstest::rstest]
    #[case(
        "unknown",
        ConversionTarget::Kind(MeasureKind::Weight),
        ConversionFailure::SourceUnavailable
    )]
    #[case(
        "g",
        ConversionTarget::Kind(MeasureKind::Volume),
        ConversionFailure::TargetUnavailable
    )]
    #[case(
        "g",
        ConversionTarget::Unit(Unit::Liter),
        ConversionFailure::TargetUnavailable
    )]
    #[case(
        "g",
        ConversionTarget::Kind(MeasureKind::Money),
        ConversionFailure::NoPath
    )]
    fn conversion_report_distinguishes_unavailable_units_from_disconnected_paths(
        #[case] source: &str,
        #[case] target: ConversionTarget,
        #[case] expected: ConversionFailure,
    ) {
        let conversions = MeasureConversions::new(&[
            (Measure::new("widget", 1.0), Measure::new("g", 100.0)),
            (Measure::new("credit", 1.0), Measure::new("$", 2.0)),
        ]);
        let report = conversions.explain(&Measure::new(source, 1.0), target);
        assert_eq!(report.result, Err(expected));
        assert!(report.hops.is_empty());
        assert!(report.rejected_mappings.is_empty());
    }

    #[test]
    fn deep_module_distinguishes_kind_from_exact_unit() {
        let conversions =
            MeasureConversions::new(&[(Measure::new("tbsp", 1.0), Measure::new("ml", 14.7868))]);
        let measure = Measure::new("tbsp", 16.0);
        let kind = conversions
            .convert(&measure, ConversionTarget::Kind(MeasureKind::Volume))
            .unwrap();
        let exact = conversions
            .convert(&measure, ConversionTarget::Unit(Unit::Tablespoon))
            .unwrap();
        assert_eq!(*exact.unit(), Unit::Tablespoon);
        assert_eq!(exact.value(), 16.0);
        assert_ne!(kind.unit(), exact.unit());
    }

    #[test]
    fn invalid_mappings_are_rejected_individually() {
        let conversions = MeasureConversions::new(&[
            (Measure::new("cup", 0.0), Measure::new("g", 120.0)),
            (Measure::new("cup", 1.0), Measure::new("g", 120.0)),
        ]);
        assert_eq!(conversions.rejected_mappings().len(), 1);
        assert_eq!(
            conversions.rejected_mappings()[0].reason,
            RejectedMappingReason::NonPositiveBound
        );
        assert!(
            conversions
                .convert(
                    &Measure::new("cup", 1.0),
                    ConversionTarget::Kind(MeasureKind::Weight)
                )
                .is_some()
        );
    }

    #[test]
    fn report_includes_interval_and_mapping_origin() {
        let conversions = MeasureConversions::new(&[(
            Measure::new("cup", 1.0),
            Measure::with_range("g", 110.0, 130.0),
        )]);
        let report = conversions.explain(
            &Measure::new("cup", 2.0),
            ConversionTarget::Kind(MeasureKind::Weight),
        );
        let result = report.result.unwrap();
        assert_eq!(result.value(), 220.0);
        assert_eq!(result.upper_value(), Some(260.0));
        assert_eq!(report.hops.len(), 1);
        assert_eq!(report.hops[0].origin, ConversionOrigin::User);
        assert!(report.hops[0].factor.upper > report.hops[0].factor.lower);
    }

    #[test]
    fn deep_and_legacy_kind_conversion_have_parity() {
        let mappings = [(Measure::new("cup", 1.0), Measure::new("g", 120.0))];
        let graph = make_graph(&mappings);
        let measure = Measure::new("cup", 2.0);
        let legacy = convert_measure_with_graph(&measure, MeasureKind::Weight, &graph);
        let deep = MeasureConversions::new(&mappings)
            .convert(&measure, ConversionTarget::Kind(MeasureKind::Weight));
        assert_eq!(deep, legacy);
    }

    #[test]
    fn mapping_target_kind_uses_normalized_graph_node() {
        assert_eq!(mapping_graph_unit("cup"), Unit::Teaspoon);
        assert_eq!(mapping_target_kind("cup").to_str(), "other:tsp");
    }

    #[test]
    fn test_make_graph_basic() {
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];

        let graph = make_graph(&mappings);

        // cup normalizes to the tsp node, which triggers the tsp<->ml volume bridge:
        // nodes {tsp, g, ml}, edges tsp<->g and tsp<->ml.
        assert_eq!(graph.node_count(), 3);
        assert_eq!(graph.edge_count(), 4);
    }

    #[test]
    fn test_make_graph_duplicate_edges() {
        let mappings = vec![
            (Measure::new("cup", 1.0), Measure::new("g", 120.0)),
            (Measure::new("cup", 1.0), Measure::new("g", 120.0)),
        ];

        let graph = make_graph(&mappings);

        // 2 for tsp<->g (duplicate mapping deduped) + 2 for the tsp<->ml bridge.
        assert_eq!(graph.edge_count(), 4);
    }

    #[test]
    fn test_make_graph_different_weights() {
        let mappings = vec![
            (Measure::new("cup", 1.0), Measure::new("g", 120.0)),
            (Measure::new("cup", 2.0), Measure::new("g", 240.0)),
        ];

        let graph = make_graph(&mappings);

        // Both mappings collapse to the same tsp<->g edge weight + the tsp<->ml bridge.
        assert_eq!(graph.edge_count(), 4);
    }

    #[test]
    fn test_make_graph_volume_bridge_seeded_when_volume_present() {
        // A US-volume mapping gains the metric `ml` node via the bridge.
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];
        let graph = make_graph(&mappings);
        assert!(graph.node_indices().any(|i| graph[i] == Unit::Milliliter));
        assert!(graph.node_indices().any(|i| graph[i] == Unit::Teaspoon));
    }

    #[test]
    fn test_make_graph_no_bridge_without_volume() {
        // No volume unit -> no stray tsp/ml nodes seeded.
        let mappings = vec![(Measure::new("g", 1.0), Measure::new("$", 8.0))];
        let graph = make_graph(&mappings);
        assert_eq!(graph.node_count(), 2);
        assert_eq!(graph.edge_count(), 2);
        assert!(!graph.node_indices().any(|i| graph[i] == Unit::Teaspoon));
        assert!(!graph.node_indices().any(|i| graph[i] == Unit::Milliliter));
    }

    #[test]
    fn test_convert_cup_to_volume_via_bridge() {
        // The core bug: 1 cup should be convertible to Volume (ml) even though the only
        // mapping is a density-dependent cup->g. ~236.6 ml.
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];
        let measure = Measure::new("cup", 1.0);
        let result = convert_measure_via_mappings(&measure, MeasureKind::Volume, &mappings);
        assert!(result.is_some());
        let ml = result.unwrap();
        assert_eq!(*ml.unit(), Unit::Milliliter);
        assert!((ml.value() - 236.0).abs() < 2.0, "got {}", ml.value());
    }

    #[test]
    fn test_convert_metric_volume_still_works() {
        // Metric-only volume mapping: ml node already present, bridge adds tsp but the
        // direct ml result is unchanged.
        let mappings = vec![(Measure::new("ml", 100.0), Measure::new("g", 90.0))];
        let measure = Measure::new("ml", 250.0);
        let result = convert_measure_via_mappings(&measure, MeasureKind::Volume, &mappings);
        assert!(result.is_some());
        assert_eq!(result.unwrap().value(), 250.0);
    }

    #[test]
    fn test_convert_to_plural_nutrient_descriptor() {
        // Regression: a nutrient whose descriptor is plural ("g carbs") must still
        // convert. `make_graph` normalizes (singularizes) graph nodes, so the carb
        // edge becomes the node `Other("g carb")`. If the conversion *target* isn't
        // normalized the same way, the node lookup looks for `Other("g carbs")`,
        // misses, and carbs silently roll up to zero — even though "g protein" /
        // "g fiber" / "mg sodium" (none of which singularize) all work.
        let mappings = vec![(Measure::new("g", 100.0), Measure::new("g carbs", 67.7))];
        let measure = Measure::new("g", 27.0);
        let result = convert_measure_via_mappings(
            &measure,
            MeasureKind::Nutrient("g carbs".to_string()),
            &mappings,
        );
        assert!(
            result.is_some(),
            "plural nutrient descriptor failed to convert"
        );
        // 27 g * (67.7 / 100) = 18.279, kept to 6 significant figures
        assert_eq!(result.unwrap().value(), 18.279);
    }

    #[test]
    fn test_convert_to_plural_nutrient_descriptor_reversed_pair() {
        // `make_graph` adds both edge directions and normalizes both endpoints, so
        // the stored pair's order must not matter — the carb edge written
        // `67.7 g carbs = 100 g` converts identically to the `100 g = 67.7 g carbs`
        // form above. Guards that both conversion endpoints are normalized, not
        // just the target.
        let mappings = vec![(Measure::new("g carbs", 67.7), Measure::new("g", 100.0))];
        let measure = Measure::new("g", 27.0);
        let result = convert_measure_via_mappings(
            &measure,
            MeasureKind::Nutrient("g carbs".to_string()),
            &mappings,
        );
        assert_eq!(result.unwrap().value(), 18.279);
    }

    #[test]
    fn test_convert_to_singular_nutrient_descriptor() {
        // The descriptors that don't singularize always worked — keep them green so
        // the normalization fix can't regress the common case.
        let mappings = vec![(Measure::new("g", 100.0), Measure::new("g fiber", 10.0))];
        let measure = Measure::new("g", 50.0);
        let result = convert_measure_via_mappings(
            &measure,
            MeasureKind::Nutrient("g fiber".to_string()),
            &mappings,
        );
        assert_eq!(result.unwrap().value(), 5.0);
    }

    #[test]
    fn test_print_graph_escapes_quotes_in_labels() {
        // A unit can contain a double quote (the inch symbol, e.g. `1" cubes`).
        // Unescaped, it would terminate the DOT label early and yield invalid
        // DOT that the renderer rejects. It must be emitted as `\"`.
        let mappings = vec![(Measure::new("1\" cube", 1.0), Measure::new("g", 30.0))];
        let dot = print_graph(&make_graph(&mappings));

        assert!(
            dot.contains("label = \"1\\\" cube\""),
            "the inch-quote must be backslash-escaped in the label: {dot}"
        );
        // And the raw, unescaped `1" cube"` sequence must not appear.
        assert!(
            !dot.contains("\"1\" cube\""),
            "must not emit an unescaped quote: {dot}"
        );
    }

    #[test]
    fn test_print_graph_readability() {
        // 1 cup = 120 g. A cup normalizes to tsp (48 tsp/cup), so the graph holds
        // tsp, g, and the synthesized ml bridge.
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];
        let dot = print_graph(&make_graph(&mappings));

        // Nodes are tagged with their MeasureKind so the host can theme them.
        assert!(
            dot.contains("class = \"volume\""),
            "tsp/ml should be volume: {dot}"
        );
        assert!(
            dot.contains("class = \"weight\""),
            "g should be weight: {dot}"
        );

        // Opposing edges collapse into one bidirectional edge per pair...
        assert!(
            dot.contains("dir = \"both\""),
            "edges should be bidirectional: {dot}"
        );
        assert_eq!(
            dot.matches("->").count(),
            2,
            "two pairs (tsp↔g, tsp↔ml) → exactly two edges, not four: {dot}"
        );

        // ...the synthesized tsp↔ml bridge is dashed...
        assert!(
            dot.contains("style = \"dashed\""),
            "bridge should be dashed: {dot}"
        );

        // ...and factors are rounded to 3 sig figs: the tsp↔ml bridge constant
        // (4.92892159375) renders as "4.93", not its full-precision tail.
        assert!(
            dot.contains("4.93"),
            "bridge factor should round to 4.93: {dot}"
        );
        assert!(
            !dot.contains("4.928921"),
            "factors should be rounded, not full-precision: {dot}"
        );
    }

    #[test]
    fn mass_amount_converts_to_weight_without_mappings() {
        // oz and g are both mass — convertible by a fixed constant, with no
        // density mapping. 8.5 oz * 28.3495 ≈ 240.97 g.
        let oz = convert_measure_via_mappings(&Measure::new("oz", 8.5), MeasureKind::Weight, &[]);
        assert_eq!(oz.map(|m| m.value().round()), Some(241.0));

        // An already-gram measure resolves trivially even on an empty graph.
        let g = convert_measure_via_mappings(&Measure::new("g", 100.0), MeasureKind::Weight, &[]);
        assert_eq!(g.map(|m| m.value()), Some(100.0));

        // lb too: 1 lb = 16 oz = 453.59 g.
        let lb = convert_measure_via_mappings(&Measure::new("lb", 1.0), MeasureKind::Weight, &[]);
        assert_eq!(lb.map(|m| m.value().round()), Some(454.0));

        // Volume still needs a density — no identity, no mapping → not convertible.
        let cup = convert_measure_via_mappings(&Measure::new("cup", 1.0), MeasureKind::Weight, &[]);
        assert!(cup.is_none());
    }

    #[test]
    fn test_convert_measure_no_source_node() {
        // A genuinely-unknown unit — not a pinch/dash, which the engine bridges
        // into teaspoons on its own (see `pinch_and_dash_bridge_to_tsp`).
        let measure = Measure::new("clove", 1.0);
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];

        let result = convert_measure_via_mappings(&measure, MeasureKind::Weight, &mappings);

        assert!(result.is_none());
    }

    #[test]
    fn pinch_and_dash_bridge_to_tsp() {
        // A pinch/dash is a fixed fraction of a teaspoon, so a product that has
        // any volume→weight density resolves them with no pinch-specific mapping.
        // 1 cup = 480 g ⇒ 1 tsp = 10 g.
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 480.0))];

        // 1 pinch = 1/16 tsp = 0.625 g.
        let pinch = convert_measure_via_mappings(
            &Measure::new("pinch", 1.0),
            MeasureKind::Weight,
            &mappings,
        );
        assert_eq!(pinch.map(|m| m.value()), Some(0.625));

        // 16 pinches = 1 tsp = 10 g exactly.
        let pinches = convert_measure_via_mappings(
            &Measure::new("pinches", 16.0),
            MeasureKind::Weight,
            &mappings,
        );
        assert_eq!(pinches.map(|m| m.value()), Some(10.0));

        // A dash is twice a pinch: 8 dashes = 1 tsp = 10 g.
        let dashes = convert_measure_via_mappings(
            &Measure::new("dashes", 8.0),
            MeasureKind::Weight,
            &mappings,
        );
        assert_eq!(dashes.map(|m| m.value()), Some(10.0));
    }

    #[test]
    fn pinch_bridge_shows_in_the_explain_path() {
        // The synthetic hop must appear in the explained steps, so a costing
        // explanation reads "pinch —×0.0625→ tsp —×10→ g" rather than starting
        // mid-path at teaspoons.
        let graph = make_graph(&[(Measure::new("cup", 1.0), Measure::new("g", 480.0))]);
        let (_, steps) = convert_measure_with_graph_explained(
            &Measure::new("pinch", 1.0),
            MeasureKind::Weight,
            &graph,
        )
        .unwrap();

        assert_eq!(
            steps.first().map(|s| s.from_unit.clone()),
            Some(pinch_unit())
        );
        assert_eq!(
            steps.first().map(|s| s.to_unit.clone()),
            Some(Unit::Teaspoon)
        );
        assert_eq!(steps.first().map(|s| s.factor), Some(1.0 / 16.0));
        assert_eq!(steps.last().map(|s| s.to_unit.clone()), Some(Unit::Gram));
    }

    #[test]
    fn explicit_pinch_mapping_beats_the_convention() {
        // "1 pinch = 5 g" for this product is a measurement; the 1/16-tsp
        // convention is a default. The measurement wins, and no synthetic hop is
        // emitted.
        let graph = make_graph(&[
            (Measure::new("cup", 1.0), Measure::new("g", 480.0)),
            (Measure::new("pinch", 1.0), Measure::new("g", 5.0)),
        ]);
        let (converted, steps) = convert_measure_with_graph_explained(
            &Measure::new("pinch", 2.0),
            MeasureKind::Weight,
            &graph,
        )
        .unwrap();

        assert_eq!(converted.value(), 10.0);
        assert_eq!(steps.len(), 1);
        assert_eq!(
            steps.first().map(|s| s.from_unit.clone()),
            Some(pinch_unit())
        );
    }

    #[test]
    fn pinch_converts_to_volume_and_carries_a_range() {
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 480.0))];

        // Volume targets ml, reached via the seeded tsp↔ml bridge:
        // 16 pinches = 1 tsp = 4.92892 ml.
        let ml = convert_measure_via_mappings(
            &Measure::new("pinch", 16.0),
            MeasureKind::Volume,
            &mappings,
        );
        assert_eq!(ml.map(|m| m.value()), Some(4.92892));

        // A ranged amount ("1–2 pinches") scales both bounds.
        let ranged = convert_measure_via_mappings(
            &Measure::with_range("pinch", 16.0, 32.0),
            MeasureKind::Weight,
            &mappings,
        );
        let ranged = ranged.unwrap();
        assert_eq!(ranged.value(), 10.0);
        assert_eq!(ranged.upper_value(), Some(20.0));
    }

    /// The normalized graph unit for a pinch, spelled once.
    fn pinch_unit() -> Unit {
        Unit::Other("pinch".to_string())
    }

    #[test]
    fn test_convert_measure_no_target_node() {
        let measure = Measure::new("cup", 1.0);
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];

        let result = convert_measure_via_mappings(&measure, MeasureKind::Money, &mappings);

        assert!(result.is_none());
    }

    #[test]
    fn test_convert_measure_no_path() {
        let mappings = vec![
            (Measure::new("cup", 1.0), Measure::new("ml", 240.0)),
            (Measure::new("dollar", 1.0), Measure::new("cent", 100.0)),
        ];

        let measure = Measure::new("cup", 1.0);
        let result = convert_measure_via_mappings(&measure, MeasureKind::Money, &mappings);

        assert!(result.is_none());
    }

    #[test]
    fn test_convert_measure_with_range() {
        let measure = Measure::with_range("cup", 1.0, 2.0);
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];

        let result = convert_measure_via_mappings(&measure, MeasureKind::Weight, &mappings);

        assert!(result.is_some());
        let converted = result.unwrap();
        assert_eq!(converted.value(), 120.0);
        assert_eq!(converted.upper_value(), Some(240.0));
    }

    #[test]
    fn test_ranged_edge_propagates_to_result() {
        // A sub-recipe yield mapping "1 batch = $6–8" (the batch holds a ranged
        // ingredient). Converting 2 batches to Money must produce $12–16 — both
        // bounds ride the interval factor, even though the input amount is a point.
        let mappings = vec![(
            Measure::new("batch", 1.0),
            Measure::with_range("dollar", 6.0, 8.0),
        )];
        let graph = make_graph(&mappings);
        let r = convert_measure_with_graph(&Measure::new("batch", 2.0), MeasureKind::Money, &graph)
            .unwrap();
        assert_eq!(r.value(), 12.0);
        assert_eq!(r.upper_value(), Some(16.0));
    }

    #[test]
    fn test_ranged_edge_and_ranged_input_compose() {
        // "1 batch = $6–8", convert "2–3 batches" → [2×6, 3×8] = $12–24.
        let mappings = vec![(
            Measure::new("batch", 1.0),
            Measure::with_range("dollar", 6.0, 8.0),
        )];
        let graph = make_graph(&mappings);
        let r = convert_measure_with_graph(
            &Measure::with_range("batch", 2.0, 3.0),
            MeasureKind::Money,
            &graph,
        )
        .unwrap();
        assert_eq!(r.value(), 12.0);
        assert_eq!(r.upper_value(), Some(24.0));
    }

    #[test]
    fn test_ranged_edge_inverts_correctly() {
        // Traversing a ranged edge backward uses interval reciprocal with a bound
        // flip: 24 g back through "1 widget = 6–8 g" → [24/8, 24/6] = 3–4 widgets.
        let mappings = vec![(
            Measure::new("widget", 1.0),
            Measure::with_range("g", 6.0, 8.0),
        )];
        let graph = make_graph(&mappings);
        let r = convert_measure_with_graph(
            &Measure::new("g", 24.0),
            MeasureKind::Other("widget".to_string()),
            &graph,
        )
        .unwrap();
        assert_eq!(r.value(), 3.0);
        assert_eq!(r.upper_value(), Some(4.0));
    }

    #[test]
    fn test_point_conversion_never_fabricates_range() {
        // A point amount through a point mapping stays a point — no spurious upper.
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];
        let graph = make_graph(&mappings);
        let r = convert_measure_with_graph(&Measure::new("cup", 2.0), MeasureKind::Weight, &graph)
            .unwrap();
        assert_eq!(r.value(), 240.0);
        assert_eq!(r.upper_value(), None);
    }

    #[test]
    fn fractional_count_target_keeps_its_fraction() {
        // `each` normalizes to `Unit::Whole`, the coarsest base unit any target
        // has, so an integer-rounded result annihilated anything under half a
        // package: 825 g out of a 5 lb bag is 0.36 bags, which became 0 bags. A
        // caller multiplying that by the bag's price got exactly $0.00 — this is
        // how a focaccia's 825 g of bread flour came out free.
        let mappings = vec![(Measure::new("each", 1.0), Measure::new("lb", 5.0))];
        let graph = make_graph(&mappings);
        let r = convert_measure_with_graph(
            &Measure::new("g", 825.0),
            MeasureKind::Other("each".to_string()),
            &graph,
        )
        .unwrap();
        // 825 / (5 × 453.59237) = 0.3637627…
        assert_eq!(r.value(), 0.363763);
    }

    #[test]
    fn sub_gram_weight_is_not_annihilated() {
        // 1 cup = 120 g ⇒ 1 tsp = 2.5 g ⇒ 1 pinch (1/16 tsp) = 0.15625 g, which an
        // integer round flattened to 0 g. Anything summing converted weights (a
        // recipe's gram basis, a baker's-percentage denominator) silently lost the
        // row.
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];
        let r = convert_measure_via_mappings(
            &Measure::new("pinch", 1.0),
            MeasureKind::Weight,
            &mappings,
        );
        assert_eq!(r.map(|m| m.value()), Some(0.15625));
    }

    #[test]
    fn test_convert_measure_multi_hop() {
        let mappings = vec![
            (Measure::new("cup", 1.0), Measure::new("tbsp", 16.0)),
            (Measure::new("tbsp", 1.0), Measure::new("g", 15.0)),
        ];

        let measure = Measure::new("cup", 1.0);
        let result = convert_measure_via_mappings(&measure, MeasureKind::Weight, &mappings);

        assert!(result.is_some());
        let converted = result.unwrap();
        assert_eq!(converted.value(), 240.0);
    }

    #[test]
    fn test_convert_measure_with_graph_reuse() {
        let mappings = vec![(Measure::new("cup", 1.0), Measure::new("g", 120.0))];
        let graph = make_graph(&mappings);

        // Convert multiple measures using the same graph
        let m1 = Measure::new("cup", 1.0);
        let m2 = Measure::new("cup", 3.0);

        let r1 = convert_measure_with_graph(&m1, MeasureKind::Weight, &graph);
        let r2 = convert_measure_with_graph(&m2, MeasureKind::Weight, &graph);

        assert_eq!(r1.unwrap().value(), 120.0);
        assert_eq!(r2.unwrap().value(), 360.0);
    }

    #[test]
    fn test_convert_prefers_direct_mapping_over_indirect() {
        // Conflicting mappings: a direct widget->g (10) and an indirect
        // widget->blob->g (2 * 6 = 12). The indirect route has a cheaper edge-weight
        // SUM (2 + 6 = 8 < 10), so cost-by-weight A* would wrongly pick it and return
        // 12 g. Cost-by-hops picks the 1-hop direct mapping → the authoritative 10 g.
        // Custom (Other) units: no normalization, no volume bridge in play.
        let mappings = vec![
            (Measure::new("widget", 1.0), Measure::new("g", 10.0)),
            (Measure::new("widget", 1.0), Measure::new("blob", 2.0)),
            (Measure::new("blob", 1.0), Measure::new("g", 6.0)),
        ];
        let result = convert_measure_via_mappings(
            &Measure::new("widget", 1.0),
            MeasureKind::Weight,
            &mappings,
        );
        assert_eq!(result.unwrap().value(), 10.0);
    }

    #[test]
    fn test_conflicting_mapping_updates_in_place_last_wins() {
        // Two conflicting mappings for the same pair must NOT create a parallel
        // edge (which fewest-hops A* would pick between nondeterministically).
        // The latest mapping wins. Custom units avoid the volume bridge.
        let mappings = vec![
            (Measure::new("widget", 1.0), Measure::new("g", 10.0)),
            (Measure::new("widget", 1.0), Measure::new("g", 13.0)),
        ];
        let graph = make_graph(&mappings);
        // Exactly one edge each way, not two parallel ones.
        assert_eq!(graph.edge_count(), 2);
        let result = convert_measure_via_mappings(
            &Measure::new("widget", 1.0),
            MeasureKind::Weight,
            &mappings,
        );
        assert_eq!(result.unwrap().value(), 13.0);
    }

    #[test]
    fn test_convert_not_lured_through_cheap_reverse_edges() {
        // A direct widget->g (1000) vs a multi-hop chain of sub-1 weights that sums
        // far cheaper but is the wrong route. Fewest-hops must still take the single
        // direct edge (1000 g), not the longer cheap-sum detour.
        let mappings = vec![
            (Measure::new("widget", 1.0), Measure::new("g", 1000.0)),
            (Measure::new("widget", 1.0), Measure::new("blob", 0.5)),
            (Measure::new("blob", 1.0), Measure::new("speck", 0.5)),
            (Measure::new("speck", 1.0), Measure::new("g", 0.5)),
        ];
        let result = convert_measure_via_mappings(
            &Measure::new("widget", 1.0),
            MeasureKind::Weight,
            &mappings,
        );
        assert_eq!(result.unwrap().value(), 1000.0);
    }

    #[test]
    fn test_explained_path_factors_multiply_to_conversion() {
        // widget -> g -> dollar: two hops whose step factors must multiply to
        // the overall factor, with units reported in traversal order.
        let mappings = vec![
            (Measure::new("widget", 1.0), Measure::new("g", 200.0)),
            (Measure::new("g", 100.0), Measure::new("dollar", 2.0)),
        ];
        let graph = make_graph(&mappings);

        let (result, steps) = convert_measure_with_graph_explained(
            &Measure::new("widget", 3.0),
            MeasureKind::Money,
            &graph,
        )
        .unwrap();

        assert_eq!(result.value(), 12.0); // 3 widget = 600 g = $12
        assert_eq!(steps.len(), 2);
        // Steps report the NORMALIZED graph nodes: money normalizes to cents.
        assert_eq!(steps[0].from_unit.to_str(), "widget");
        assert_eq!(steps[0].to_unit.to_str(), "g");
        assert_eq!(steps[1].to_unit.to_str(), "cent");
        // 200 g/widget × 2 cent/g = 400 cents/widget; 3 widget = 1200 cents = $12.
        let product: f64 = steps.iter().map(|s| s.factor).product();
        assert!((product - 400.0).abs() < 1e-9);
    }

    #[test]
    fn test_explained_same_node_is_empty_path() {
        let mappings = vec![(Measure::new("widget", 1.0), Measure::new("g", 200.0))];
        let graph = make_graph(&mappings);

        let (result, steps) = convert_measure_with_graph_explained(
            &Measure::new("g", 50.0),
            MeasureKind::Weight,
            &graph,
        )
        .unwrap();

        assert_eq!(result.value(), 50.0);
        assert!(steps.is_empty());
    }

    #[test]
    fn unit_target_and_failure_for_handle_qualified_nodes_and_pinch_bridge() {
        let conversions = MeasureConversions::new(&[
            (Measure::new("cup chopped", 1.0), Measure::new("g", 100.0)),
            (Measure::new("box", 1.0), Measure::new("dollar", 2.0)),
        ]);

        let converted = conversions
            .convert(
                &Measure::new("g", 100.0),
                ConversionTarget::Unit(Unit::Other("cup chopped".to_string())),
            )
            .unwrap();
        assert_eq!(converted.unit(), &Unit::Other("cup chopped".to_string()));
        assert!((converted.value() - 1.0).abs() < 1e-6);

        assert_eq!(
            conversions
                .explain_with_qualifier(
                    &Measure::new("cup", 1.0),
                    Some(DensityQualifier::Chopped),
                    ConversionTarget::Kind(MeasureKind::Money),
                )
                .result,
            Err(ConversionFailure::NoPath)
        );
        assert_eq!(
            conversions
                .explain(
                    &Measure::new("cup", 1.0),
                    ConversionTarget::Kind(MeasureKind::Money),
                )
                .result,
            Err(ConversionFailure::NoPath)
        );
        assert_eq!(
            conversions
                .explain(
                    &Measure::new("box", 1.0),
                    ConversionTarget::Unit(Unit::Other("cup chopped".to_string())),
                )
                .result,
            Err(ConversionFailure::NoPath)
        );

        let pinch_graph = MeasureConversions::new(&[
            (Measure::new("cup", 1.0), Measure::new("g", 120.0)),
            (Measure::new("box", 1.0), Measure::new("dollar", 2.0)),
        ]);
        assert_eq!(
            pinch_graph
                .explain(
                    &Measure::new("pinch", 1.0),
                    ConversionTarget::Kind(MeasureKind::Money),
                )
                .result,
            Err(ConversionFailure::NoPath)
        );
    }

    #[test]
    fn explain_marks_synthetic_pinch_fixed_and_explicit_pinch_user() {
        let implicit =
            MeasureConversions::new(&[(Measure::new("cup", 1.0), Measure::new("g", 120.0))]);
        let report = implicit.explain(
            &Measure::new("pinch", 1.0),
            ConversionTarget::Kind(MeasureKind::Weight),
        );
        assert!(report.result.is_ok());
        assert_eq!(report.hops[0].from_unit, Unit::Other("pinch".to_string()));
        assert_eq!(report.hops[0].to_unit, Unit::Teaspoon);
        assert_eq!(report.hops[0].origin, ConversionOrigin::Fixed);
        assert_eq!(report.hops[1].origin, ConversionOrigin::User);

        let explicit = MeasureConversions::new(&[
            (Measure::new("pinch", 1.0), Measure::new("tsp", 0.0625)),
            (Measure::new("cup", 1.0), Measure::new("g", 120.0)),
        ]);
        let explicit_report = explicit.explain(
            &Measure::new("pinch", 1.0),
            ConversionTarget::Kind(MeasureKind::Weight),
        );
        assert!(explicit_report.result.is_ok());
        assert_eq!(explicit_report.hops[0].origin, ConversionOrigin::User);
    }

    #[test]
    fn print_graph_renders_non_invertible_edges_as_directed() {
        let graph = make_graph(&[(Measure::new("g", 100.0), Measure::new("g fat", 0.0))]);
        let dot = print_graph(&graph);
        assert!(
            !dot.contains("dir = \"both\""),
            "one-way zero-bound edge must not render as bidirectional: {dot}"
        );
        assert!(dot.contains("0 -> 1 [ label = \"0\" ]"), "dot:\n{dot}");

        // Reverse node order: add `g fat` before `g` so the sole directed edge runs `1 -> 0`.
        let mut reversed = MeasureGraph::new();
        let fat = reversed.add_node(Unit::Other("g fat".to_string()));
        let gram = reversed.add_node(Unit::Gram);
        reversed.add_edge(gram, fat, EdgeFactor::point(0.0));
        let rev_dot = print_graph(&reversed);
        assert!(!rev_dot.contains("dir = \"both\""), "dot:\n{rev_dot}");
        assert!(
            rev_dot.contains("1 -> 0 [ label = \"0\" ]"),
            "sole edge hi->lo must point 1 -> 0: {rev_dot}"
        );
    }
}
