/*
This oracle owns recipe scaling: what `scale_recipe` promises when it rescales
a scraped recipe from its `source`, for every factor the app allows (0.01 to
100). It is checked on the `RecipeView` the WASM `dispatch` returns, the same
call the web app makes. It owns `food-core/src/recipes.rs` (`view`, `chunk`,
`scale`) and the Rust it calls to scale and display amounts: `Measure::scale`,
the `Quantity` scale methods, and `Display for Measure`.

```ts
scale_recipe(source, 2)   // '1 cup flour' → amounts ['2 cups']; '2-3 tbsp oil' → ['4 - 6 tbsp']
scale_recipe(source, 2)   // '2 (14.5 oz) cans' → ['4 can', '58 oz']: the count scales, the can does not
scale_recipe(source, 2)   // 'Bake at 180C for 20 minutes' → 180 celsius and 20 minutes, unchanged
scale_recipe(source, 2)   // yield '12 pancakes' → '24 pancakes'
scale_recipe(source, 1.5) // the same view whatever was scaled before; only amounts differ from ×1
```

Doubling "Bake at 180C" should leave the oven alone, yet a bare `C` after a
number is also how recipes abbreviate a cup. Which reading wins is not a
parsing detail: it decides whether scaling doubles the oven.

Three parts make scaling work. The source: every call re-parses the scraped
page, so nothing compounds between calls. The kind: a measure of weight,
volume, or an uncounted unit (cans, cloves, eggs) scales; length, time,
temperature, money and calories never do. The display: the exact scaled value
is printed through `format_quantity`, which may move teaspoons and seconds up
to larger units and rounds anything that is not a cooking fraction to two
decimals.

The laws. Amounts scale exactly: every weight, volume and count in an
ingredient's quantity (each equivalent, both ends of a range, "plus" extras,
an "or" alternative's own amount) is the source amount times the factor, and a
container's per-unit size stays fixed. Fixed amounts stay as printed: every
length, time and temperature in the instructions, in any common spelling
(`180°C`, `180C`, `180 c`, `180ºC`, `180 degrees C`, `350 F`, or a bare
`375` after "oven to"), comes back with the same unit, value and text at
every factor. The displayed text stands for
the scaled amount: read back by the parser, it is the same amount once both are
in base units, exactly when the amount is a cooking fraction or has at most two
decimals, otherwise within the two-decimal rounding. Scaling starts from the
source and changes only amounts. The yield scales and keeps its noun, plural
when the scaled count is more than one.

How the oracle knows. The generator writes every ingredient line, instruction
and yield from values it chose (`1 1/4 cups` from 5/4 cup), so the model's
expected amount is that value times the factor, never something the parser
said. The driver calls `recipe_from_html` once, then `scale_recipe` for each
factor in the history and once more for the first factor, and reads every
displayed amount back through `parse_lines` or `rich_text`. Ingredient
measures are compared to 1e-9 relative: JSON carries `f64`, so the exactness
of the `Rational64` behind them is seen only through the display.

Limits. A nonzero amount that rounds to "0" passes, since it is within the
two-decimal rounding. A bare `C` outside a heating phrase ("add 2 C water")
is never generated. Yields are generated only with a count and a noun; "Serves
4" and money or calorie measures are not generated.
*/
import { readFileSync } from "node:fs";
import fc from "fast-check";
import { differs, oracleProperty, pass, violation } from "@tanstack/oracles";
import type { Observation, OraclePropertyOptions, Verdict } from "@tanstack/oracles";
import { dispatch, initSync } from "../wasm/pkg/food_wasm.js";

initSync({ module: readFileSync(new URL("../wasm/pkg/food_wasm_bg.wasm", import.meta.url)) });

// ---------------------------------------------------------------- histories
// Every leaf is a primitive, so each constructed history goes back through
// the arbitrary. An amount is k/den of a unit: never zero, always a cooking
// fraction, spelled as a glyph, an ASCII fraction or a decimal by `form`.

const amount = fc.record({ k: fc.integer({ min: 1, max: 40 }), den: fc.constantFrom(1, 2, 3, 4, 8), form: fc.nat(5) });
type Amount = { k: number; den: number; form: number };
type GeneratedAmount = typeof amount extends fc.Arbitrary<infer T> ? T : never;

const UNITS = [
  { unit: "cup", words: ["cup", "cups"] },
  { unit: "tbsp", words: ["tbsp", "tablespoons", "Tbsp"] },
  { unit: "tsp", words: ["tsp", "teaspoons"] },
  { unit: "g", words: ["g", "grams"] },
  { unit: "oz", words: ["oz", "ounces"] },
  { unit: "ml", words: ["ml"] },
  { unit: "lb", words: ["lb", "pounds"] },
] as const;
const VOLUME = 3; // the first three units are US volume
const NAMES = ["flour", "sugar", "water", "milk", "olive oil", "butter", "rice"];
const ALT_NAMES = ["cream", "honey", "yogurt"];
const CANNED = ["tomatoes", "chickpeas", "black beans", "coconut milk"];
const COUNTED = [["egg", "eggs"], ["lemon", "lemons"], ["onion", "onions"], ["lime", "limes"]] as const;
const CAN_SIZES = [14.5, 15, 28, 6, 8.75];

const unit = fc.nat(UNITS.length - 1);
const word = fc.nat(2);
const line = fc.oneof(
  fc.record({ kind: fc.constant("simple" as const), amt: amount, unit, word, name: fc.nat(NAMES.length - 1) }),
  fc.record({ kind: fc.constant("range" as const), lo: amount, span: amount, unit, word, name: fc.nat(NAMES.length - 1), sep: fc.constantFrom("-", " to ") }),
  fc.record({ kind: fc.constant("dual" as const), amt: amount, unit: fc.nat(VOLUME - 1), word, grams: fc.integer({ min: 5, max: 500 }), name: fc.nat(NAMES.length - 1) }),
  fc.record({ kind: fc.constant("container" as const), count: fc.integer({ min: 1, max: 4 }), size: fc.nat(CAN_SIZES.length - 1), name: fc.nat(CANNED.length - 1) }),
  fc.record({ kind: fc.constant("plus" as const), amt: amount, unit, word, name: fc.nat(NAMES.length - 1), extra: amount, extraUnit: fc.nat(VOLUME - 1) }),
  fc.record({ kind: fc.constant("alt" as const), amt: amount, unit, word, name: fc.nat(NAMES.length - 1), alt: amount, altUnit: unit, altName: fc.nat(ALT_NAMES.length - 1) }),
  fc.record({ kind: fc.constant("count" as const), n: fc.integer({ min: 1, max: 12 }), noun: fc.nat(COUNTED.length - 1) }),
);
type Line = typeof line extends fc.Arbitrary<infer T> ? T : never;

// "Cook at" and "Grill at" carry no heating word but "at" itself.
const HEAT_VERBS = ["Bake at", "Preheat the oven to", "Heat the oil to", "Roast at", "Cook at", "Grill at"];
const CELSIUS = ["°C", "° C", " °C", "C", " C", "c", " c", "ºC", " ºC", " degrees C", " degrees Celsius"];
const FAHRENHEIT = ["°F", " °F", "F", " F", " degrees F", " degrees Fahrenheit"];
const step = fc.oneof(
  fc.record({ kind: fc.constant("heat" as const), verb: fc.nat(HEAT_VERBS.length - 1), scale: fc.constantFrom("C" as const, "F" as const, "bare" as const), t: fc.nat(26), spelling: fc.nat(10), minutes: fc.option(fc.integer({ min: 5, max: 90 }), { nil: null }) }),
  fc.record({ kind: fc.constant("time" as const), n: fc.integer({ min: 1, max: 120 }), unit: fc.constantFrom("minutes" as const, "hours" as const), span: fc.option(fc.integer({ min: 1, max: 30 }), { nil: null }) }),
  fc.record({ kind: fc.constant("pan" as const), n: fc.integer({ min: 1, max: 13 }), form: fc.constantFrom("inch" as const, "cm" as const) }),
  fc.record({ kind: fc.constant("add" as const), amt: amount, unit, word, name: fc.nat(NAMES.length - 1) }),
);
type Step = typeof step extends fc.Arbitrary<infer T> ? T : never;

const YIELD_NOUNS = [["pancake", "pancakes"], ["cookie", "cookies"], ["loaf", "loaves"], ["muffin", "muffins"], ["serving", "servings"], ["pie", "pies"], ["tortilla", "tortillas"], ["candy", "candies"], ["batch", "batches"]] as const;
const recipeYield = fc.record({
  n: fc.integer({ min: 1, max: 48 }),
  span: fc.option(fc.integer({ min: 1, max: 12 }), { nil: null }),
  noun: fc.nat(YIELD_NOUNS.length - 1),
  form: fc.constantFrom("plain" as const, "makes" as const, "to" as const, "dash" as const),
});
type Yield = typeof recipeYield extends fc.Arbitrary<infer T> ? T : never;

// A factor is valid (hundredths 0.01..100, or a third-based ratio) or one the
// contract refuses.
const NICE = [1 / 3, 2 / 3, 4 / 3, 1.5, 0.125, 1];
const INVALID = [0, -1, 0.005, 100.01, 250];
const factor = fc.oneof(
  fc.record({ kind: fc.constant("hundredths" as const), n: fc.integer({ min: 1, max: 10000 }) }),
  fc.record({ kind: fc.constant("nice" as const), i: fc.nat(NICE.length - 1) }),
  fc.record({ kind: fc.constant("invalid" as const), i: fc.nat(INVALID.length - 1) }),
);
type Factor = typeof factor extends fc.Arbitrary<infer T> ? T : never;

const history = fc.record({
  lines: fc.array(line, { minLength: 1, maxLength: 6 }),
  steps: fc.array(step, { maxLength: 4 }),
  yield: fc.option(recipeYield, { nil: null }),
  factors: fc.array(factor, { minLength: 1, maxLength: 3 }),
});
type History = typeof history extends fc.Arbitrary<infer T> ? T : never;

// ---------------------------------------------------------------- the plan
// `resolve` writes each line from its values and keeps those values: the
// model reads only these.

type M = { unit: string; value: number; upper: number | null };
type LinePlan = { kind: Line["kind"]; text: string; main: M[]; perUnit: M[]; plus: M[]; alt: M[]; display: M[]; altDisplay: M[] | null };
type StepPlan = { text: string; measures: M[]; fixed: boolean; celsius: "bare" | "ordinal" | "sign" | null };
type YieldPlan = { text: string; lo: number; hi: number | null; one: string; many: string };
type Plan = { lines: LinePlan[]; steps: StepPlan[]; yield: YieldPlan | null; factors: Array<{ value: number; valid: boolean }> };

const GLYPHS: Record<string, string> = { "1/2": "½", "1/3": "⅓", "2/3": "⅔", "1/4": "¼", "3/4": "¾", "1/8": "⅛", "3/8": "⅜", "5/8": "⅝", "7/8": "⅞" };
const gcd = (a: number, b: number): number => (b === 0 ? a : gcd(b, a % b));
const valueOf = (a: Amount) => a.k / a.den;
function spell(a: Amount): string {
  const g = gcd(a.k, a.den);
  const [n, d] = [a.k / g, a.den / g];
  const [whole, r] = [Math.floor(n / d), n % d];
  if (r === 0) return `${whole}`;
  const forms = d === 3 ? ["glyph", "ascii"] : ["glyph", "ascii", "decimal"];
  switch (forms[a.form % forms.length]) {
    case "glyph":
      return `${whole || ""}${GLYPHS[`${r}/${d}`]}`;
    case "ascii":
      return whole ? `${whole} ${r}/${d}` : `${r}/${d}`;
    default:
      return `${n / d}`;
  }
}
const m = (unit: string, value: number, upper: number | null = null): M => ({ unit, value, upper });
const unitWord = (u: number, w: number) => UNITS[u].words[w % UNITS[u].words.length];

function resolveLine(l: Line): LinePlan {
  const none = { kind: l.kind, perUnit: [], plus: [], alt: [], altDisplay: null };
  switch (l.kind) {
    case "simple": {
      const main = [m(UNITS[l.unit].unit, valueOf(l.amt))];
      return { ...none, text: `${spell(l.amt)} ${unitWord(l.unit, l.word)} ${NAMES[l.name]}`, main, display: main };
    }
    case "range": {
      // The upper end is `span` more of the lower end's fraction, so both are cooking fractions.
      const hi: Amount = { ...l.lo, k: l.lo.k + l.span.k };
      const main = [m(UNITS[l.unit].unit, valueOf(l.lo), valueOf(hi))];
      return { ...none, text: `${spell(l.lo)}${l.sep}${spell(hi)} ${unitWord(l.unit, l.word)} ${NAMES[l.name]}`, main, display: main };
    }
    case "dual": {
      const main = [m(UNITS[l.unit].unit, valueOf(l.amt)), m("g", l.grams)];
      return { ...none, text: `${spell(l.amt)} ${unitWord(l.unit, l.word)} (${l.grams} g) ${NAMES[l.name]}`, main, display: main };
    }
    case "container": {
      const size = CAN_SIZES[l.size];
      const main = [m("can", l.count)];
      return { ...none, text: `${l.count} (${size} oz) ${l.count === 1 ? "can" : "cans"} ${CANNED[l.name]}`, main, perUnit: [m("oz", size)], display: [m("can", l.count), m("oz", l.count * size)] };
    }
    case "plus": {
      const main = [m(UNITS[l.unit].unit, valueOf(l.amt))];
      return { ...none, text: `${spell(l.amt)} ${unitWord(l.unit, l.word)} ${NAMES[l.name]}, plus ${spell(l.extra)} ${unitWord(l.extraUnit, 0)} for dusting`, main, plus: [m(UNITS[l.extraUnit].unit, valueOf(l.extra))], display: main };
    }
    case "alt": {
      const main = [m(UNITS[l.unit].unit, valueOf(l.amt))];
      const alt = [m(UNITS[l.altUnit].unit, valueOf(l.alt))];
      return { ...none, text: `${spell(l.amt)} ${unitWord(l.unit, l.word)} ${NAMES[l.name]} or ${spell(l.alt)} ${unitWord(l.altUnit, 0)} ${ALT_NAMES[l.altName]}`, main, alt, display: main, altDisplay: alt };
    }
    case "count": {
      const main = [m("whole", l.n)];
      return { ...none, text: `${l.n} ${COUNTED[l.noun][l.n === 1 ? 0 : 1]}`, main, display: main };
    }
  }
}

function resolveStep(s: Step): StepPlan {
  switch (s.kind) {
    case "heat": {
      // A bare number ("Preheat the oven to 375") names no scale: a degree.
      const spellings = s.scale === "C" ? CELSIUS : s.scale === "F" ? FAHRENHEIT : [""];
      const spelling = spellings[s.spelling % spellings.length];
      const t = s.scale === "C" ? 120 + 5 * s.t : 250 + 5 * s.t;
      const temp = m(s.scale === "C" ? "celsius" : s.scale === "F" ? "fahrenheit" : "degree", t);
      const celsius = s.scale !== "C" ? null : spelling.includes("°") ? "sign" : spelling.includes("º") ? "ordinal" : spelling.includes("degrees") ? "sign" : "bare";
      const time = s.minutes === null ? "" : ` for ${s.minutes} minutes`;
      return { text: `${HEAT_VERBS[s.verb]} ${t}${spelling}${time} until golden.`, measures: s.minutes === null ? [temp] : [temp, m("minute", s.minutes)], fixed: true, celsius };
    }
    case "time": {
      const unitName = s.unit === "minutes" ? "minute" : "hour";
      const range = s.span === null ? `${s.n}` : `${s.n} to ${s.n + s.span}`;
      return { text: `Simmer for ${range} ${s.unit}.`, measures: [m(unitName, s.n, s.span === null ? null : s.n + s.span)], fixed: true, celsius: null };
    }
    case "pan":
      return s.form === "inch"
        ? { text: `Use a ${s.n}-inch pan.`, measures: [m('"', s.n)], fixed: true, celsius: null }
        : { text: `Cut into ${s.n} cm cubes.`, measures: [m("cm", s.n)], fixed: true, celsius: null };
    case "add":
      return { text: `Add ${spell(s.amt)} ${unitWord(s.unit, s.word)} ${NAMES[s.name]}.`, measures: [m(UNITS[s.unit].unit, valueOf(s.amt))], fixed: false, celsius: null };
  }
}

function resolveYield(y: Yield): YieldPlan {
  const [one, many] = YIELD_NOUNS[y.noun];
  const ranged = (y.form === "to" || y.form === "dash") && y.span !== null;
  const hi = ranged && y.span !== null ? y.n + y.span : null;
  const noun = hi === null && y.n === 1 ? one : many;
  const count = hi === null ? `${y.n}` : `${y.n}${y.form === "to" ? " to " : "-"}${hi}`;
  return { text: `${y.form === "makes" ? "Makes " : ""}${count} ${noun}`, lo: y.n, hi, one, many };
}

function resolveFactor(f: Factor): { value: number; valid: boolean } {
  if (f.kind === "hundredths") return { value: f.n / 100, valid: true };
  if (f.kind === "nice") return { value: NICE[f.i], valid: true };
  return { value: INVALID[f.i], valid: false };
}

const resolve = (h: History): Plan => ({
  lines: h.lines.map(resolveLine),
  steps: h.steps.map(resolveStep),
  yield: h.yield === null ? null : resolveYield(h.yield),
  factors: h.factors.map(resolveFactor),
});

// ---------------------------------------------------------------- the driver
// It records each view as plain data: what a caller of `scale_recipe` sees.

type RowObs = { input: string; lineNumber: number; segments: unknown; names: string[]; modifier: string | null; main: M[]; perUnit: M[]; plus: M[]; alt: M[]; amounts: string[]; itemAmounts: Array<string[] | null> };
type ChunkObs = { text: string; amounts: M[] };
type ViewObs = { factor: number; yield: string | null; rows: RowObs[]; steps: ChunkObs[][]; source: unknown };
type Readback = { view: number; where: string; text: string; read: M[] };

type Json = Record<string, unknown>;
const call = (command: string, args: unknown): Json | Json[] => JSON.parse(dispatch(command, JSON.stringify(args)));
const asM = (x: Json): M => ({ unit: String(x.unit), value: Number(x.value), upper: x.upper_value == null ? null : Number(x.upper_value) });

function quantityMeasures(q: Json | undefined): { main: M[]; perUnit: M[]; plus: M[] } {
  const out = { main: [] as M[], perUnit: [] as M[], plus: [] as M[] };
  if (!q || q.kind !== "measured") return out;
  const v = q.value as Json;
  for (const e of v.equivalents as Json[])
    for (const t of e.terms as Json[]) {
      out.main.push(asM(t.measure as Json));
      if (t.per_unit) out.perUnit.push(asM(t.per_unit as Json));
    }
  const extra = v.plus_extra as Json | undefined;
  if (extra?.amount) for (const t of (extra.amount as Json).terms as Json[]) out.plus.push(asM(t.measure as Json));
  return out;
}

function project(view: Json): ViewObs {
  const sections = view.sections as Json[];
  const rows = sections.flatMap((s) => s.ingredients as Json[]).map((r): RowObs => {
    const ing = r.ingredient as Json;
    const items = ing.items as Json[];
    const own = quantityMeasures(ing.quantity as Json);
    return {
      input: String(r.input),
      lineNumber: Number(r.lineNumber),
      segments: r.segments,
      names: items.map((i) => String(i.name)),
      modifier: (ing.modifier as string | undefined) ?? null,
      ...own,
      alt: items.slice(1).flatMap((i) => quantityMeasures(i.quantity as Json).main),
      amounts: r.amounts as string[],
      itemAmounts: r.itemAmounts as Array<string[] | null>,
    };
  });
  const steps = sections.flatMap((s) => s.instructions as Json[][]).map((chunks) =>
    chunks.filter((c) => c.kind === "measure").map((c) => ({ text: String(c.text), amounts: (c.amounts as Json[]).map(asM) })),
  );
  return { factor: Number(view.factor), yield: (view.recipeYield as string | null) ?? null, rows, steps, source: view.source };
}

const page = (plan: Plan) =>
  `<script type="application/ld+json">${JSON.stringify({
    name: "Oracle recipe",
    ...(plan.yield ? { recipeYield: plan.yield.text } : {}),
    recipeIngredient: plan.lines.map((l) => l.text),
    recipeInstructions: plan.steps.map((s) => ({ "@type": "HowToStep", text: s.text })),
  })}</script>`;

function readIngredientAmount(text: string): M[] {
  const [row] = call("parse_lines", { input: `${text} x` }) as Json[];
  return quantityMeasures((row.ingredient as Json).quantity as Json).main;
}
function readInstructionAmount(text: string): M[] {
  const chunks = call("rich_text", { text, names: [] }) as Json[];
  return chunks.filter((c) => c.kind === "measure").flatMap((c) => (c.amounts as Json[]).map(asM));
}

function driver(plan: Plan, observe: (checkpoint: string, value: unknown) => void): void {
  const base = call("recipe_from_html", { html: page(plan), url: "https://example.com/oracle" }) as Json;
  const views: ViewObs[] = [project(base)];
  observe("view", views[0]);
  for (const f of plan.factors) {
    try {
      const v = project(call("scale_recipe", { source: base.source, factor: f.value }) as Json);
      views.push(v);
      observe("view", v);
    } catch (error) {
      observe("refused", { factor: f.value, error: String(error) });
    }
  }
  const first = plan.factors.find((f) => f.valid);
  if (first) observe("repeat", project(call("scale_recipe", { source: base.source, factor: first.value }) as Json));
  views.forEach((v, n) => {
    v.rows.forEach((r, i) => {
      r.amounts.forEach((text, j) => observe("readback", { view: n, where: `row ${i} amount ${j}`, text, read: readIngredientAmount(text) } satisfies Readback));
      r.itemAmounts.forEach((texts, k) => texts?.forEach((text, j) => observe("readback", { view: n, where: `row ${i} item ${k} amount ${j}`, text, read: readIngredientAmount(text) } satisfies Readback)));
    });
    v.steps.forEach((chunks, i) => chunks.forEach((c, j) => observe("readback", { view: n, where: `step ${i} measure ${j}`, text: c.text, read: readInstructionAmount(c.text) } satisfies Readback)));
  });
}

// ---------------------------------------------------------------- the model
// Pure: from the plan alone, what each view owes. Scalable kinds are weight,
// volume and any uncounted unit; `food-core/src/recipes.rs` names the fixed
// ones (pan sizes, temperatures, times).

const FIXED_UNITS = new Set(['"', "cm", "minute", "hour", "second", "day", "celsius", "fahrenheit", "degree"]);
const times = (x: M, f: number): M => (FIXED_UNITS.has(x.unit) ? x : { unit: x.unit, value: x.value * f, upper: x.upper === null ? null : x.upper * f });

type Expected = {
  factors: Array<{ value: number; valid: boolean }>;
  views: Array<{ factor: number; lines: Array<{ main: M[]; perUnit: M[]; plus: M[]; alt: M[]; display: M[]; altDisplay: M[] | null }>; steps: M[][]; yield: { lo: number; hi: number | null; noun: string } | null }>;
};

function model(plan: Plan): Expected {
  const at = (f: number) => ({
    factor: f,
    lines: plan.lines.map((l) => ({
      main: l.main.map((x) => times(x, f)),
      perUnit: l.perUnit,
      plus: l.plus.map((x) => times(x, f)),
      alt: l.alt.map((x) => times(x, f)),
      display: l.display.map((x) => times(x, f)),
      altDisplay: l.altDisplay?.map((x) => times(x, f)) ?? null,
    })),
    steps: plan.steps.map((s) => s.measures.map((x) => times(x, f))),
    yield: plan.yield === null ? null : {
      lo: plan.yield.lo * f,
      hi: plan.yield.hi === null ? null : plan.yield.hi * f,
      noun: (plan.yield.hi ?? plan.yield.lo) * f > 1 ? plan.yield.many : plan.yield.one,
    },
  });
  return { factors: plan.factors, views: [at(1), ...plan.factors.filter((f) => f.valid).map((f) => at(f.value))] };
}

// ---------------------------------------------------------------- the checks

const views = (trace: ReadonlyArray<Observation>) => trace.filter((o) => o.checkpoint === "view").map((o) => o.value as ViewObs);
const close = (a: number, b: number) => Math.abs(a - b) <= 1e-9 * Math.max(1, Math.abs(b));
const sameM = (a: M, b: M) => a.unit === b.unit && close(a.value, b.value) && (a.upper === null ? b.upper === null : b.upper !== null && close(a.upper, b.upper));
const sameList = (a: M[], b: M[]) => a.length === b.length && a.every((x, i) => sameM(x, b[i]));

function eachView(trace: ReadonlyArray<Observation>, expected: Expected, law: string, judge: (v: ViewObs, e: Expected["views"][number], i: number) => Verdict | undefined): Verdict {
  const vs = views(trace);
  const count = differs("view", law, vs.length, expected.views.length, "a valid factor returned no view, or a refused one returned a view");
  if (count) return count;
  for (let i = 0; i < vs.length; i++) {
    const verdict = judge(vs[i], expected.views[i], i);
    if (verdict) return verdict;
  }
  return pass;
}

const L1 = "amounts scale exactly";
function checkAmounts(_plan: Plan, trace: ReadonlyArray<Observation>, expected: Expected): Verdict {
  return eachView(trace, expected, L1, (v, e) => {
    const rows = differs("view", L1, v.rows.length, e.lines.length, "the view has a different number of ingredient rows");
    if (rows) return rows;
    for (let k = 0; k < e.lines.length; k++)
      for (const role of ["main", "perUnit", "plus", "alt"] as const)
        if (!sameList(v.rows[k][role], e.lines[k][role]))
          return violation("view", `×${v.factor}: row ${k} (${v.rows[k].input}) ${role} measures are not the source amounts times the factor`, L1, { actual: v.rows[k][role], expected: e.lines[k][role] });
    return undefined;
  });
}

const L2 = "fixed amounts stay as printed";
function checkFixed(plan: Plan, trace: ReadonlyArray<Observation>, expected: Expected): Verdict {
  const base = views(trace)[0];
  return eachView(trace, expected, L2, (v, e) => {
    for (let s = 0; s < plan.steps.length; s++) {
      if (!plan.steps[s].fixed) continue;
      const seen = (v.steps[s] ?? []).map((c) => c.amounts).flat();
      if (!sameList(seen, e.steps[s]))
        return violation("view", `×${v.factor}: step "${plan.steps[s].text}" does not keep its ${e.steps[s].map((x) => x.unit).join(" and ")} as printed`, L2, { actual: seen, expected: e.steps[s] });
      const texts = differs("view", L2, (v.steps[s] ?? []).map((c) => c.text), (base.steps[s] ?? []).map((c) => c.text), `×${v.factor}: step "${plan.steps[s].text}" prints its fixed measures differently from ×1`);
      if (texts) return texts;
    }
    return undefined;
  });
}

// Base units for the steps the display may take (1 cup is 48 tsp; 1 hour is
// 3600 s). Any other unit must read back as itself.
const BASE: Record<string, number> = { tsp: 1, tbsp: 3, cup: 48, pint: 96, quart: 192, gallon: 768, second: 1, minute: 60, hour: 3600, day: 86400 };
const GROUP: Record<string, string> = { tsp: "us", tbsp: "us", cup: "us", pint: "us", quart: "us", gallon: "us", second: "time", minute: "time", hour: "time", day: "time" };
const GLYPH_VALUES = [1 / 2, 1 / 3, 2 / 3, 1 / 4, 3 / 4, 1 / 5, 2 / 5, 3 / 5, 4 / 5, 1 / 6, 5 / 6, 1 / 7, 1 / 8, 3 / 8, 5 / 8, 7 / 8, 1 / 9, 1 / 10];
const printable = (t: number) => {
  const frac = Math.abs(t) - Math.floor(Math.abs(t));
  return Math.abs(t * 100 - Math.round(t * 100)) < 1e-6 || frac < 1e-6 || GLYPH_VALUES.some((g) => Math.abs(frac - g) < 1e-6);
};
// Whether `shown` (a number in its unit) stands for `owed`: exact when the
// owed number is printable, else within the two-decimal rounding.
function standsFor(shown: M, owed: M): boolean {
  const scale = shown.unit === owed.unit ? 1 : GROUP[shown.unit] !== undefined && GROUP[shown.unit] === GROUP[owed.unit] ? BASE[owed.unit] / BASE[shown.unit] : null;
  if (scale === null) return false;
  const near = (x: number, t: number) => (printable(t) ? Math.abs(x - t) <= 1e-6 * Math.max(1, Math.abs(t)) : Math.abs(x - t) <= 0.005 + 1e-9);
  const upperOk = owed.upper === null ? shown.upper === null : shown.upper !== null && near(shown.upper, owed.upper * scale);
  return near(shown.value, owed.value * scale) && upperOk;
}

const L3 = "the displayed text stands for the scaled amount";
function checkDisplay(plan: Plan, trace: ReadonlyArray<Observation>, expected: Expected): Verdict {
  const reads = trace.filter((o) => o.checkpoint === "readback").map((o) => o.value as Readback);
  return eachView(trace, expected, L3, (v, e, n) => {
    const owed: Array<[string, M]> = [];
    e.lines.forEach((l, i) => {
      l.display.forEach((x, j) => owed.push([`row ${i} amount ${j}`, x]));
      l.altDisplay?.forEach((x, j) => owed.push([`row ${i} item 1 amount ${j}`, x]));
    });
    e.steps.forEach((ms, i) => ms.forEach((x, j) => owed.push([`step ${i} measure ${j}`, x])));
    const mine = reads.filter((r) => r.view === n);
    const shownWhere = mine.map((r) => r.where).sort();
    const owedWhere = owed.map(([w]) => w).sort();
    const shape = differs("readback", L3, shownWhere, owedWhere, `×${v.factor}: the view displays a different set of amounts than the recipe has`);
    if (shape) return shape;
    for (const [where, x] of owed) {
      const r = mine.find((q) => q.where === where);
      if (!r || r.read.length !== 1 || !standsFor(r.read[0], x))
        return violation("readback", `×${v.factor}: ${where} shows "${r?.text}", which does not stand for ${x.value}${x.upper === null ? "" : `-${x.upper}`} ${x.unit} (${plan.lines.map((l) => l.text).join(" | ")})`, L3, { actual: r?.read, expected: x });
    }
    return undefined;
  });
}

const L4 = "scaling starts from the source and changes only amounts";
const REFUSAL = "Scale must be between 0.01 and 100";
function checkSource(plan: Plan, trace: ReadonlyArray<Observation>, expected: Expected): Verdict {
  const refused = trace.filter((o) => o.checkpoint === "refused").map((o) => o.value as { factor: number; error: string });
  const owedRefusals = expected.factors.filter((f) => !f.valid).map((f) => ({ factor: f.value, error: REFUSAL }));
  const r = differs("refused", L4, refused, owedRefusals, "the factors refused are not exactly the out-of-range ones, with the documented message");
  if (r) return r;
  const vs = views(trace);
  const base = vs[0];
  const invariant = (v: ViewObs) => ({ source: v.source, rows: v.rows.map((x) => ({ input: x.input, lineNumber: x.lineNumber, segments: x.segments, names: x.names, modifier: x.modifier })) });
  const verdict = eachView(trace, expected, L4, (v, e) =>
    differs("view", L4, v.factor, e.factor, "the view reports another factor") ??
    differs("view", L4, invariant(v), invariant(base), `×${v.factor}: scaling changed something besides amounts`) ??
    (close(v.factor, 1) ? differs("view", L4, v, base, "×1 differs from the unscaled view") : undefined),
  );
  if (verdict.kind !== "pass") return verdict;
  const repeat = trace.find((o) => o.checkpoint === "repeat")?.value as ViewObs | undefined;
  const firstValid = vs[1];
  if (firstValid === undefined) return repeat === undefined ? pass : violation("repeat", "a repeat ran with no valid factor", L4);
  if (plan.factors.length > 0 && repeat === undefined) return violation("repeat", "no repeat was recorded", L4);
  return differs("repeat", L4, repeat, firstValid, `scaling to ×${firstValid.factor} again, after other factors, gives a different view`) ?? pass;
}

const L5 = "the yield scales and keeps its noun";
const READ_GLYPH: Record<string, number> = { "½": 1 / 2, "⅓": 1 / 3, "⅔": 2 / 3, "¼": 1 / 4, "¾": 3 / 4, "⅕": 1 / 5, "⅖": 2 / 5, "⅗": 3 / 5, "⅘": 4 / 5, "⅙": 1 / 6, "⅚": 5 / 6, "⅐": 1 / 7, "⅛": 1 / 8, "⅜": 3 / 8, "⅝": 5 / 8, "⅞": 7 / 8, "⅑": 1 / 9, "⅒": 1 / 10 };
function readNumber(s: string): number | null {
  const glyph = /^(\d*)([½⅓⅔¼¾⅕⅖⅗⅘⅙⅚⅐⅛⅜⅝⅞⅑⅒])$/u.exec(s);
  if (glyph) return (glyph[1] ? Number(glyph[1]) : 0) + READ_GLYPH[glyph[2]];
  return /^\d+(\.\d+)?$/.test(s) ? Number(s) : null;
}
function checkYield(_plan: Plan, trace: ReadonlyArray<Observation>, expected: Expected): Verdict {
  return eachView(trace, expected, L5, (v, e) => {
    if (e.yield === null) return differs("view", L5, v.yield, null);
    const owed = `${e.yield.lo}${e.yield.hi === null ? "" : `-${e.yield.hi}`} ${e.yield.noun}`;
    const parts = v.yield === null ? null : /^(\S+?)(?:-(\S+))? (.+)$/u.exec(v.yield);
    const lo = parts ? readNumber(parts[1]) : null;
    const hi = parts?.[2] === undefined ? null : readNumber(parts[2]);
    const near = (x: number | null, t: number) => x !== null && (printable(t) ? Math.abs(x - t) <= 1e-6 * Math.max(1, t) : Math.abs(x - t) <= 0.005 + 1e-9);
    const ok = parts !== null && near(lo, e.yield.lo) && (e.yield.hi === null ? parts[2] === undefined : near(hi, e.yield.hi)) && parts[3] === e.yield.noun;
    return ok ? undefined : violation("view", `×${v.factor}: the yield prints "${v.yield}", owed "${owed}"`, L5, { actual: v.yield, expected: owed });
  });
}

// ---------------------------------------------------------------- reach
// Each state a law needs, predicted from the plan alone.

function statesOf(plan: Plan): string[] {
  const valid = plan.factors.filter((f) => f.valid).map((f) => f.value);
  const s = new Set<string>();
  for (const l of plan.lines) s.add(`line:${l.kind}`);
  for (const st of plan.steps) {
    if (st.celsius === "bare") s.add("celsius without a degree sign");
    if (st.celsius === "bare" && /^\S+ at \d+ [cC] /.test(st.text) && !/bake|roast/i.test(st.text)) s.add("spaced C after a bare at");
    if (st.celsius === "ordinal") s.add("celsius with º");
    if (st.celsius === "sign") s.add("celsius with a degree sign");
    if (st.measures.some((x) => x.unit === "fahrenheit")) s.add("fahrenheit");
    if (st.measures.some((x) => x.unit === "degree")) s.add("bare oven temperature");
    if (st.measures.some((x) => x.unit === '"' || x.unit === "cm")) s.add("pan or cube size");
    if (st.measures.some((x) => x.unit === "minute" || x.unit === "hour")) s.add("time");
    if (!st.fixed) s.add("amount in an instruction");
  }
  const all = [...plan.lines.flatMap((l) => [...l.display, ...(l.altDisplay ?? [])]), ...plan.steps.filter((st) => !st.fixed).flatMap((st) => st.measures)];
  if (valid.some((f) => all.some((x) => x.unit === "tsp" && x.value * f >= 3))) s.add("teaspoons shown as a larger unit");
  if (valid.some((f) => all.some((x) => !printable(x.value * f)))) s.add("amount rounded to two decimals");
  if (plan.factors.some((f) => !f.valid)) s.add("refused factor");
  if (valid.some((f) => f === 0.01 || f === 100)) s.add("edge factor");
  if (valid.some((f) => f === 1)) s.add("factor one");
  if (valid.length >= 2) s.add("several factors");
  if (plan.yield) {
    if (plan.yield.hi !== null) s.add("yield range");
    if (valid.some((f) => (plan.yield!.hi ?? plan.yield!.lo) * f <= 1)) s.add("yield of one or less");
    if (valid.some((f) => (plan.yield!.hi ?? plan.yield!.lo) * f > 1)) s.add("yield of more than one");
    if (plan.yield.many.endsWith("ies") || plan.yield.many.endsWith("ves") || plan.yield.many.endsWith("hes")) s.add("yield with an irregular plural");
  }
  return [...s];
}

// ---------------------------------------------------------------- shared

const simple = (amt: GeneratedAmount, u: number): Line => ({ kind: "simple", amt, unit: u, word: 0, name: 0 });
const third = { k: 1, den: 3 as const, form: 0 };
const withLine = (g: History, l: Line): History => ({ ...g, lines: [l, ...g.lines.slice(0, 5)] });
const withStep = (g: History, s: Step): History => ({ ...g, steps: [s, ...g.steps.slice(0, 3)] });
const withFactors = (g: History, ...fs: Factor[]): History => ({ ...g, factors: fs });
const two: Factor = { kind: "hundredths", n: 200 };

function lawProperty(opts: {
  id: string;
  owns: ReadonlyArray<string>;
  law: { statement: string; authority: string; limits: string };
  states: string[];
  constructed: Array<{ name: string; enters: string[]; build: (g: History) => History }>;
  check: (plan: Plan, trace: ReadonlyArray<Observation>, expected: Expected) => Verdict;
  calibration: { name: string; law: string; history: string; corrupt: (trace: ReadonlyArray<Observation>) => ReadonlyArray<Observation> | undefined };
}): void {
  // The literal `owns` list is on each `lawProperty` call, which the gap
  // report reads; this wrapper only forwards it.
  const options: OraclePropertyOptions<History, Expected, Plan> = {
    id: opts.id,
    law: opts.law,
    owns: opts.owns,
    histories: { arbitrary: history, states: opts.states, runs: 40, fixedSeeds: [20261208], constructed: opts.constructed, bases: 2 },
    resolve,
    model,
    reached: (plan) => statesOf(plan).filter((s) => opts.states.includes(s)),
    driver,
    check: opts.check,
    calibrations: [{ name: opts.calibration.name, law: opts.calibration.law, history: { constructed: opts.calibration.history }, corrupt: opts.calibration.corrupt }],
  };
  oracleProperty(options);
}

// Calibrations corrupt the first scaled view, or one readback, of their history.
function corruptView(trace: ReadonlyArray<Observation>, edit: (v: ViewObs) => ViewObs): ReadonlyArray<Observation> | undefined {
  const i = trace.findIndex((o, n) => o.checkpoint === "view" && n > 0);
  if (i < 0) return undefined;
  return trace.map((o, n) => (n === i ? { ...o, value: edit(structuredClone(o.value as ViewObs)) } : o));
}

const DECIDED = "Decision by Nicky Semenza (GitHub nickysemenza), 2026-12-08";

lawProperty({
  owns: ["../food-core/src/recipes.rs", "../ingredient-parser/src/unit/measure.rs", "../ingredient-parser/src/quantity.rs", "../ingredient-parser/src/util.rs"],
  id: "recipe-scaling/amounts-scale-exactly",
  law: {
    statement: "For every scraped recipe and every factor from 0.01 to 100, every weight, volume and count in an ingredient's quantity (each equivalent, both ends of a range, a 'plus' extra, an 'or' alternative's own amount) equals the source amount times the factor, and a container's per-unit size stays fixed.",
    authority: "ingredient-parser/src/unit/measure.rs `Measure::scale`: 'the result is the exact rational', 'Both bounds of a range scale'; quantity.rs `QuantityTerm::scale`: '`per_unit` stays fixed'; ingredient.rs `Ingredient::scale`.",
    limits: "Compared to 1e-9 relative, since the view carries f64: exactness of the Rational64 itself shows only through the display law. Lines are the seven generated shapes.",
  },
  states: ["line:range", "line:container", "line:plus", "line:alt", "line:dual"],
  constructed: [
    { name: "a range", enters: ["line:range"], build: (g) => withLine(g, { kind: "range", lo: { k: 2, den: 1, form: 0 }, span: { k: 1, den: 1, form: 0 }, unit: 1, word: 0, name: 4, sep: "-" }) },
    { name: "a container", enters: ["line:container"], build: (g) => withLine(g, { kind: "container", count: 2, size: 0, name: 0 }) },
    { name: "a plus extra", enters: ["line:plus"], build: (g) => withLine(g, { kind: "plus", amt: { k: 1, den: 1, form: 0 }, unit: 0, word: 0, name: 0, extra: { k: 2, den: 1, form: 0 }, extraUnit: 1 }) },
    { name: "an or alternative", enters: ["line:alt"], build: (g) => withLine(g, { kind: "alt", amt: { k: 1, den: 1, form: 0 }, unit: 0, word: 0, name: 3, alt: { k: 2, den: 1, form: 0 }, altUnit: 1, altName: 0 }) },
    { name: "a dual measure", enters: ["line:dual"], build: (g) => withFactors(withLine(g, { kind: "dual", amt: third, unit: 0, word: 1, grams: 40, name: 0 }), two) },
  ],
  check: checkAmounts,
  calibration: { name: "a container size that scales", law: L1, history: "a container", corrupt: (t) => corruptView(t, (v) => ({ ...v, rows: v.rows.map((r, i) => (i === 0 ? { ...r, perUnit: r.perUnit.map((x) => ({ ...x, value: x.value * 2 })) } : r)) })) },
});

lawProperty({
  owns: ["../food-core/src/recipes.rs", "../ingredient-parser/src/unit/measure.rs", "../ingredient-parser/src/quantity.rs", "../ingredient-parser/src/util.rs"],
  id: "recipe-scaling/fixed-amounts-stay",
  law: {
    statement: "For every scraped recipe and every factor from 0.01 to 100, every length, time and temperature in the instructions, including a temperature in a heating phrase written 180°C, 180 °C, 180C, 180 C, 180c, 180ºC, 180 degrees C, 350°F, 350 F, 350 degrees F, or as a bare number right after 'at' or 'to' ('Preheat the oven to 375', a degree), comes back with the same unit, value and printed text as at ×1.",
    authority: `food-core/src/recipes.rs \`view\`: 'amounts that do not scale (pan sizes, temperatures, times) stay as printed'; ingredient-parser/src/unit/measure.rs \`Measure::scale\`: 'doubling a recipe leaves a 9-inch pan at 9 inches'. ${DECIDED}: a Celsius temperature written without a degree sign is a temperature, not cups; a bare number right after 'at' or 'to' in a heating phrase is a temperature that stays fixed.`,
    limits: "A bare C outside a heating phrase ('add 2 C water') is not generated, so which reading it gets is not checked. Money and calorie measures are not generated.",
  },
  states: ["bare oven temperature", "celsius without a degree sign", "spaced C after a bare at", "celsius with º", "celsius with a degree sign", "fahrenheit", "pan or cube size", "time"],
  constructed: [
    { name: "180C", enters: ["celsius without a degree sign"], build: (g) => withFactors(withStep(g, { kind: "heat", verb: 0, scale: "C", t: 12, spelling: 3, minutes: 20 }), two) },
    { name: "Cook at 180 C", enters: ["celsius without a degree sign", "spaced C after a bare at"], build: (g) => withFactors(withStep(g, { kind: "heat", verb: 4, scale: "C", t: 12, spelling: 4, minutes: null }), two) },
    { name: "180ºC", enters: ["celsius with º"], build: (g) => withFactors(withStep(g, { kind: "heat", verb: 1, scale: "C", t: 12, spelling: 7, minutes: null }), two) },
    { name: "180°C", enters: ["celsius with a degree sign"], build: (g) => withFactors(withStep(g, { kind: "heat", verb: 0, scale: "C", t: 12, spelling: 0, minutes: null }), two) },
    { name: "Preheat the oven to 375", enters: ["bare oven temperature"], build: (g) => withFactors(withStep(g, { kind: "heat", verb: 1, scale: "bare", t: 25, spelling: 0, minutes: null }), two) },
    { name: "350 F", enters: ["fahrenheit"], build: (g) => withFactors(withStep(g, { kind: "heat", verb: 0, scale: "F", t: 20, spelling: 3, minutes: null }), two) },
    { name: "a 9-inch pan", enters: ["pan or cube size"], build: (g) => withFactors(withStep(g, { kind: "pan", n: 9, form: "inch" }), two) },
    { name: "1 to 2 hours", enters: ["time"], build: (g) => withFactors(withStep(g, { kind: "time", n: 1, unit: "hours", span: 1 }), two) },
  ],
  check: checkFixed,
  calibration: { name: "a pan that doubles", law: L2, history: "a 9-inch pan", corrupt: (t) => corruptView(t, (v) => ({ ...v, steps: v.steps.map((cs, i) => (i === 0 ? cs.map((c) => ({ ...c, amounts: c.amounts.map((x) => ({ ...x, value: x.value * 2 })) })) : cs)) })) },
});

lawProperty({
  owns: ["../food-core/src/recipes.rs", "../ingredient-parser/src/unit/measure.rs", "../ingredient-parser/src/quantity.rs", "../ingredient-parser/src/util.rs"],
  id: "recipe-scaling/display-stands-for-amount",
  law: {
    statement: "For every scraped recipe, every factor from 0.01 to 100, and every displayed amount (a row's amounts, an alternative's own amounts, each measure in the instructions), the text read back by the parser is the scaled amount once both are in base units: exactly when that amount is a cooking fraction or has at most two decimals, otherwise within two-decimal rounding.",
    authority: "ingredient-parser/src/util.rs `format_quantity`: 'This makes `Display` echo fractions faithfully', with a trimmed-decimal fallback; measure.rs `Display for Measure`: '`denormalize` can remap the unit (48 tsp -> 1 cup, 7200 s -> 2 hours), and value/unit must agree'.",
    limits: "A nonzero amount that rounds to 0 passes: it is within two-decimal rounding. The read-back uses the parser, so a display and a parser that agree on a wrong reading pass together; the model's owed amount comes from the generated values, which bounds that.",
  },
  states: ["teaspoons shown as a larger unit", "amount rounded to two decimals", "amount in an instruction"],
  constructed: [
    { name: "4 tsp", enters: ["teaspoons shown as a larger unit"], build: (g) => withFactors(withLine(g, simple({ k: 2, den: 1, form: 0 }, 2)), two) },
    { name: "a third at ×0.1", enters: ["amount rounded to two decimals"], build: (g) => withFactors(withLine(g, simple(third, 0)), { kind: "hundredths", n: 10 }) },
    { name: "an amount in an instruction", enters: ["amount in an instruction"], build: (g) => withFactors(withStep(g, { kind: "add", amt: { k: 3, den: 2, form: 0 }, unit: 0, word: 1, name: 2 }), two) },
  ],
  check: checkDisplay,
  calibration: {
    name: "a display that shows the unscaled amount", law: L3, history: "4 tsp",
    corrupt: (t) => {
      const i = t.findIndex((o) => o.checkpoint === "readback" && (o.value as Readback).view > 0);
      return i < 0 ? undefined : t.map((o, n) => (n === i ? { ...o, value: { ...(o.value as Readback), read: (o.value as Readback).read.map((x) => ({ ...x, value: x.value / 2 })) } } : o));
    },
  },
});

lawProperty({
  owns: ["../food-core/src/recipes.rs", "../ingredient-parser/src/unit/measure.rs", "../ingredient-parser/src/quantity.rs", "../ingredient-parser/src/util.rs"],
  id: "recipe-scaling/starts-from-source",
  law: {
    statement: "For every scraped recipe and every sequence of factors, scale_recipe(source, f) returns a view for each f from 0.01 to 100, the same one whatever was scaled before, with the source, each row's input, line number, segments, names and modifier as at ×1 (×1 is the unscaled view itself); every other factor is refused with 'Scale must be between 0.01 and 100'.",
    authority: "food-core/src/recipes.rs `view`: 'Scaling always starts from the source, so repeated changes never compound rounding'; `validate_scale`; the test `scaling_changes_quantities_once_and_preserves_source_and_constraints` (recipes.rs:228).",
    limits: "Refused factors are 0, negatives, and just outside the range; NaN and infinities cannot cross JSON to `dispatch`.",
  },
  states: ["refused factor", "edge factor", "factor one", "several factors"],
  constructed: [
    { name: "a refused factor", enters: ["refused factor"], build: (g) => withFactors(g, { kind: "invalid", i: 3 }, two) },
    { name: "0.01 and 100", enters: ["edge factor", "several factors"], build: (g) => withFactors(g, { kind: "hundredths", n: 1 }, { kind: "hundredths", n: 10000 }) },
    { name: "×1", enters: ["factor one"], build: (g) => withFactors(g, { kind: "nice", i: 5 }) },
  ],
  check: checkSource,
  calibration: { name: "scaling that rewrites the input", law: L4, history: "0.01 and 100", corrupt: (t) => corruptView(t, (v) => ({ ...v, rows: v.rows.map((r, i) => (i === 0 ? { ...r, input: `${r.input} (scaled)` } : r)) })) },
});

lawProperty({
  owns: ["../food-core/src/recipes.rs", "../ingredient-parser/src/unit/measure.rs", "../ingredient-parser/src/quantity.rs", "../ingredient-parser/src/util.rs"],
  id: "recipe-scaling/yield-keeps-noun",
  law: {
    statement: "For every scraped recipe whose yield is a count (or a range of counts) and a noun, and every factor from 0.01 to 100, the printed yield is the count times the factor (both ends), within two-decimal rounding, followed by the noun: plural when the scaled count (its upper end) is more than one, singular otherwise.",
    authority: `food-core/src/recipes.rs \`RecipeView.recipe_yield\`: 'The printed yield, e.g. "12 pancakes"'. ${DECIDED}: the noun is plural when the scaled count is more than one, so "24 pancakes", "½ loaf".`,
    limits: "Yields without a noun ('Serves 4', '24') are not generated. Nouns are nine common yields, covering regular -s, -es, -ies and the irregular 'loaves'.",
  },
  states: ["yield range", "yield of one or less", "yield of more than one", "yield with an irregular plural"],
  constructed: [
    { name: "12-14 cookies", enters: ["yield range", "yield of more than one"], build: (g) => withFactors({ ...g, yield: { n: 12, span: 2, noun: 1, form: "dash" } }, two) },
    { name: "Makes 1 candy, doubled", enters: ["yield of more than one", "yield with an irregular plural"], build: (g) => withFactors({ ...g, yield: { n: 1, span: null, noun: 7, form: "makes" } }, two) },
    { name: "12 cookies at ×0.05", enters: ["yield of one or less"], build: (g) => withFactors({ ...g, yield: { n: 12, span: null, noun: 1, form: "plain" } }, { kind: "hundredths", n: 5 }) },
    { name: "1 loaf halved", enters: ["yield of one or less"], build: (g) => withFactors({ ...g, yield: { n: 1, span: null, noun: 2, form: "makes" } }, { kind: "hundredths", n: 50 }) },
  ],
  check: checkYield,
  calibration: { name: "a yield that keeps the source count", law: L5, history: "12-14 cookies", corrupt: (t) => corruptView(t, (v) => ({ ...v, yield: "12-14 cookies" })) },
});
