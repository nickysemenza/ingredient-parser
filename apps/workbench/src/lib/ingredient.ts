import type { Ingredient, ItemsRelation, Measure } from "../api";

export function relationLabel(relation: ItemsRelation): string {
  return relation === "alternate" ? "Alternates" : relation === "compound" ? "Compound" : "Items";
}

export function relationConjunction(relation: ItemsRelation): string | null {
  return relation === "alternate" ? "or" : relation === "compound" ? "and" : null;
}

function relationSeparator(relation: ItemsRelation): string {
  const word = relationConjunction(relation);
  return word ? ` ${word} ` : ", ";
}

/** Human-readable combined name across `ingredient.items`, matching Rust's `Ingredient::display_name()`. */
export function ingredientDisplayName(ingredient: Ingredient): string {
  const { items, items_relation } = ingredient;
  if (items.length === 0) return "";
  if (items.length === 1) return items[0].name;
  return items.map((item) => item.name).join(relationSeparator(items_relation));
}

/** Combined canonical lookup noun across `ingredient.items`. */
export function ingredientCanonicalName(ingredient: Ingredient): string {
  const { items, items_relation } = ingredient;
  const names = items.map((item) => item.canonical_name).filter(Boolean);
  if (names.length === 0) return "";
  if (names.length === 1) return names[0];
  return names.join(relationSeparator(items_relation));
}

export function formatNumber(value: number): string {
  return Number.isInteger(value) ? String(value) : String(Number(value.toFixed(3)));
}

export function formatMeasureValue(measure: Measure): string {
  return measure.upper_value === undefined
    ? formatNumber(measure.value)
    : `${formatNumber(measure.value)}–${formatNumber(measure.upper_value)}`;
}

/** One parsed amount, with its range when the line carried one. */
export function formatMeasure(measure: Measure): string {
  const value = formatMeasureValue(measure);
  return measure.unit ? `${value} ${measure.unit}` : value;
}
