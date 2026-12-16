import type { Ingredient } from "../api";

/** Human-readable combined name across `ingredient.items`, matching Rust's `Ingredient::display_name()`. */
export function ingredientDisplayName(ingredient: Ingredient): string {
  const { items, items_relation } = ingredient;
  if (items.length === 0) return "";
  if (items.length === 1) return items[0].name;
  const sep =
    items_relation === "alternate"
      ? " or "
      : items_relation === "compound"
        ? " and "
        : ", ";
  return items.map((item) => item.name).join(sep);
}

/** Combined canonical lookup noun across `ingredient.items`. */
export function ingredientCanonicalName(ingredient: Ingredient): string {
  const { items, items_relation } = ingredient;
  const names = items.map((item) => item.canonical_name).filter(Boolean);
  if (names.length === 0) return "";
  if (names.length === 1) return names[0];
  const sep =
    items_relation === "alternate"
      ? " or "
      : items_relation === "compound"
        ? " and "
        : ", ";
  return names.join(sep);
}
