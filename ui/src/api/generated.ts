// Generated from Rust (food-core + food-app). Do not edit.
// Regenerate: cargo run -p food-app --example export_bindings
export type JsonValue = number | string | boolean | Array<JsonValue> | { [key in string]: JsonValue } | null;
export type IngredientRow = {
/**
 * 1-based position in the submitted text.
 */
lineNumber: number,
/**
 * The line as authored.
 */
input: string, ingredient: Ingredient,
/**
 * `ingredient.effective_measures()`, formatted by the parser.
 */
amounts: Array<string>,
/**
 * Per-item formatted measures parallel to `ingredient.items`: `Some(vec)`
 * when `item.quantity` overrides the line's top-level `quantity`, and
 * `None` when the item inherits `amounts`.
 */
itemAmounts: Array<Array<string> | null>, confidence: Confidence, reviewReasons: Array<ReviewReason>,
/**
 * The authored line cut into the regions that became each field;
 * concatenated, the texts reproduce `input`.
 */
segments: Array<Segment>, };
export type ReviewReason = { tag: string, message: string, };
export type SegmentField = "amount" | "name" | "modifier";
export type Segment = { text: string, field: SegmentField | null, };
export type Inspection = { row: IngredientRow, stages: Stages | null,
/**
 * The compact stage view, as `food-cli ingredient parse --explain` prints it.
 */
stagesText: string, trace: TraceNode | null, traceText: string, jaegerJson: string, };
export type Stages = { normalize: Array<Rewrite>, recognizers: Array<Recognizer>, grammar: Grammar, segment: Array<Rewrite>, refine: Array<Rewrite>,
/**
 * Final name preview; `None` means the name-only fallback fired.
 */
result: string | null, };
export type Rewrite = { name: string, before: string, after: string, };
export type Recognizer = { name: string,
/**
 * Output preview when the recognizer matched.
 */
output: string | null, };
export type Grammar = { "outcome": "parsed", name: string, } | { "outcome": "fell_back" } | { "outcome": "skipped" } | { "outcome": "missing" };
export type TraceNode = { name: string, input: string, outcome: TraceStatus, detail: string, children: Array<TraceNode>, };
export type TraceStatus = "success" | "failure" | "incomplete";
export type RichChunk = { "kind": "text", text: string, } | { "kind": "ingredient", text: string, } | { "kind": "measure", text: string, amounts: Array<Measure>, };
export type RecipeView = { title: string, url: string, image: string | null, description: string | null, category: string | null, times: RecipeTimes | null,
/**
 * The printed yield, e.g. "12 pancakes".
 */
recipeYield: string | null, notes: Array<string>, equipment: Array<string>, factor: number, sections: Array<SectionView>,
/**
 * Instructions kept as authored text because they could not be parsed.
 */
diagnostics: Array<string>,
/**
 * The scraped page; pass it back to `scale_recipe`.
 */
source: JsonValue, };
export type SectionView = { name: string | null, ingredients: Array<IngredientRow>, instructions: Array<Array<RichChunk>>, };
export type CorpusField = { field: string, matches: boolean, expected: string, actual: string, };
export type CorpusCase = { lineNumber: number, section: string, input: string,
/**
 * `EXACT`, `REGRESSION`, `XFAIL`, `PROMOTE`, or `INVALID`.
 */
status: string, reason: string | null, fields: Array<CorpusField>, };
export type CorpusResult = {
/**
 * `None` for the corpus built into the parser.
 */
path: string | null, cases: Array<CorpusCase>, };
export type OpenedBook = { path: string, outline: BookOutline, classified: Classified,
/**
 * Runs of this exact file (by content hash), newest first.
 */
runs: Array<RunSummary>,
/**
 * 0 when the book was already open.
 */
openMs: number, };
export type BookImage = { path: string, dataUrl: string, };
export type SourceLine = { line: number, text: string, };
export type OpenedRun = { summary: RunSummary, extraction: Extraction, };
export type Ingredient = {
/**
 * Semver version of the parser that produced this parse.
 */
parser_version: string,
/**
 * Original raw input line as provided to the parser.
 */
raw: string,
/**
 * One or more structured food items. Empty only for a table header row
 * (see [`crate::is_table_header_line`]), which callers should drop.
 */
items: Array<IngredientItem>,
/**
 * Relationship among `items` (`single`, `alternate`, or `compound`).
 */
items_relation: ItemsRelation,
/**
 * Structured quantity (`none` or `measured`).
 */
quantity: Quantity,
/**
 * Preserved human-readable full modifier text for display/UI alongside
 * structured `prep`/`form` on each item.
 */
modifier?: string | null,
/**
 * Whether this ingredient is optional (e.g., wrapped in parentheses or `(optional)`).
 */
optional?: boolean,
/**
 * The role this line plays in the recipe (frying medium, garnish, ...).
 */
usage: IngredientUsage,
/**
 * Volume-to-weight density qualifier (chopped, sifted, packed, melted, ...).
 */
density_qualifier?: DensityQualifier | null,
/**
 * Extracted sub-recipe cross-reference hint (e.g. `(page 214)` or `1/2 recipe ...`).
 */
sub_recipe_hint?: SubRecipeHint | null,
/**
 * Non-failing diagnostics and structural flags describing how this line parsed.
 */
parse_notes: ParseNotes, };
export type IngredientItem = {
/**
 * Surface food name preserving original casing/phrasing.
 */
name: string,
/**
 * Clean normalized lookup noun: lowercased, normalized punctuation & hyphens,
 * closed culinary abbreviations expanded (`"AP flour"` -> `"all-purpose flour"`,
 * `"EVOO"` -> `"extra-virgin olive oil"`), singular head noun where appropriate,
 * free of prep/size/brand clutter.
 */
canonical_name: string,
/**
 * Identity/nutrition-bearing state (e.g. `"cooked"`, `"uncooked"`, `"canned"`,
 * `"drained"`, `"dried"`, `"fresh"`, `"frozen"`, `"roasted"`, `"salted"`,
 * `"unsalted"`, `"powdered"`, `"whole"`, `"skim"`, `"2%"`).
 */
form?: string | null,
/**
 * Preparation-only tokens (e.g. `"chopped"`, `"finely diced"`, `"melted"`,
 * `"softened"`, `"sifted"`, `"packed"`, `"peeled"`, `"boneless"`, `"skinless"`,
 * `"smashed"`, `"minced"`).
 */
prep?: Array<string>,
/**
 * Edible state inferred from form/prep cues.
 */
edible_state?: EdibleState | null,
/**
 * Optional recognized brand name (stripped from `canonical_name` when present).
 */
brand?: string | null,
/**
 * Optional per-item quantity override when an alternative branch states
 * its own measurement (e.g. `"3 garlic bulbs or 180g fresh root ginger"`
 * sets `None` on item 0 so it inherits the line's top-level `quantity`,
 * and `Some(180 g)` on item 1).
 *
 * Invariant: `None` means "inherit `Ingredient.quantity`". Single-item
 * lines, compound lines, unquantified alternatives, and primary branches
 * leave this `None` so JSON output stays compact and non-redundant.
 */
quantity?: Quantity | null,
/**
 * Optional per-item modifier override when an alternative branch states
 * its own preparation/notes (e.g. `"1 medium yellow onion or 3 leeks,
 * white and light green parts, thinly sliced"` sets `None` on item 0 so
 * it inherits the line's top-level `modifier`, and
 * `Some("white and light green parts, thinly sliced")` on item 1).
 *
 * Invariant: `None` means "inherit `Ingredient.modifier`". Single-item
 * lines, compound lines, unquantified alternatives, and primary branches
 * leave this `None` so JSON output stays compact and non-redundant.
 */
modifier?: string | null, };
export type ItemsRelation = "single" | "alternate" | "compound";
export type EdibleState = "as_purchased" | "edible_portion" | "drained" | "cooked";
export type DensityQualifier = "chopped" | "diced" | "sliced" | "grated" | "shredded" | "melted" | "sifted" | "packed" | "whole" | "halved" | "crushed" | "minced";
export type SubRecipeHint = {
/**
 * Title or food name of the referenced sub-recipe.
 */
referenced_title: string,
/**
 * Printed page number if explicitly stated (e.g. `Some(214)` for `(page 214)`).
 */
page?: number | null,
/**
 * How the reference was detected.
 */
method: SubRecipeRefMethod, };
export type SubRecipeRefMethod = "page_ref" | "this_page" | "recipe_follows" | "batch_unit" | "see_note";
export type Quantity = { "kind": "none" } | { "kind": "measured", "value": MeasuredQuantity };
export type MeasuredQuantity = {
/**
 * Alternate representations of the *same* quantity (e.g. `"1 cup (120 g)"`
 * -> `[1 cup, 120 g]`). Never conflated with additive sums.
 */
equivalents: Array<AmountExpr>,
/**
 * True when the ingredient is divided across recipe steps
 * (e.g. `"1 cup flour, divided"` or `"1 cup flour divided"`).
 */
divided?: boolean,
/**
 * Optional trailing extra/surplus specification (e.g. `"plus more for dusting"`).
 */
plus_extra?: PlusExtra | null, };
export type PlusExtra = {
/**
 * Human-readable surplus text as written.
 */
text: string,
/**
 * Optional explicit amount stated inside the extra phrase (e.g. `4 tsp`).
 */
amount?: AmountExpr | null,
/**
 * Optional purpose phrase (e.g. `"for dusting"`, `"for garnish"`, `"to taste"`).
 */
purpose?: string | null, };
export type AmountExpr = { terms: Array<QuantityTerm>, };
export type QuantityTerm = {
/**
 * The primary measure (e.g. `2 can`, `1 cup`, `120 g`).
 */
measure: Measure,
/**
 * Optional per-unit size when `measure` is a count of sized items or
 * containers (e.g. `"2 (14.5 oz) cans"` -> `measure: 2 can`,
 * `per_unit: Some(14.5 oz)`).
 */
per_unit?: Measure | null, };
export type ParseNotes = {
/**
 * Overall confidence in the parse (a convenience rollup of the booleans).
 */
confidence: Confidence,
/**
 * The parse fell back to a name-only ingredient (no recognizer/core parse).
 */
fell_back?: boolean,
/**
 * A quantity remained unresolved with no parsed measure: digits in the name
 * or a recognized but unsupported quantity expression. Descriptive
 * dimensions and discarded references do not trigger this review heuristic.
 */
unparsed_digit?: boolean,
/**
 * A unit in the parsed quantity is vague or non-standard (e.g. `pinch`,
 * `dash`, `handful`, `bunch`, `head`, or `Unit::Other`).
 */
ambiguous_unit?: boolean,
/**
 * The quantity contains an additive compound sum (e.g. `"1 cup plus 2 tbsp"`).
 */
compound_sum?: boolean,
/**
 * The quantity contains a per-unit container/package size (e.g. `"2 (14.5 oz) cans"`).
 */
container_size?: boolean,
/**
 * The line expresses alternative food items (`ItemsRelation::Alternate` or
 * an alternative clause in the modifier).
 */
alternate_items?: boolean, };
export type Measure = { unit: string, value: number, upper_value: number | null, };
export type IngredientUsage = "normal" | "frying_medium" | "pan_grease" | "seasoning" | "dredging" | "garnish" | "marinade";
export type Confidence = "high" | "medium" | "low";
export type RecipeTimes = { active?: string | null, total?: string | null, prep?: string | null, cook?: string | null, active_minutes?: number | null, total_minutes?: number | null, prep_minutes?: number | null, cook_minutes?: number | null, };
export type RunSummary = { path: string, run_id: string, book: string, sha256: string, started_at: string, ladder: Array<string>, recipes: number, items: number, recall: number | null, cost_usd: number, wall_ms: number, incomplete: boolean, };
export type Classified = { classification: Classification,
/**
 * 0 = surely not, 1 = surely a cookbook.
 */
score: number,
/**
 * `structure` or the model id that decided.
 */
method: string, reasons: Array<string>, quantity_lines: number, ingredient_runs: number,
/**
 * Runs of three or more quantity-like lines: ingredient lists proper,
 * as opposed to chapter numbers, addresses and tables.
 */
solid_runs: number, nav_recipe_titles: number, };
export type Classification = "cookbook" | "not_cookbook" | "ambiguous";
export type BookLayout = "reflowable" | "fixed_layout";
export type PageImage = {
/**
 * 0-based spine index (or 1-based page number for page-stream inputs).
 */
page_index: number,
/**
 * Spine document path or page label.
 */
doc_path: string,
/**
 * Images found on this page.
 */
images: Array<ImageRef>, };
export type PageImageRef = {
/**
 * Host-supplied image identifier or asset path (e.g. `"page-12-img-0.jpg"`).
 */
path: string,
/**
 * MIME type, e.g. `"image/jpeg"` or `"image/png"`.
 */
mime: string, alt?: string | null, caption?: string | null, };
export type PageInput = {
/**
 * 1-based page number (as printed or PDF page index).
 */
page_number: number,
/**
 * Extracted text for this page, newline-separated.
 */
text: string,
/**
 * Optional headings detected on this page (e.g. from larger font sizes).
 */
headings: Array<string>,
/**
 * Optional images extracted from this page.
 */
images: Array<PageImageRef>, };
export type BookMetadataInput = {
/**
 * Caller's label (file name or display title).
 */
label: string, title: string, authors: Array<string>, identifiers: Array<string>, subjects: Array<string>,
/**
 * Optional precomputed SHA-256 hex digest of the source file. Computed
 * deterministically from the pages when omitted.
 */
sha256?: string | null,
/**
 * Optional cover image reference.
 */
cover?: PageImageRef | null,
/**
 * Reflowable vs fixed-layout hint (defaults to `Reflowable`).
 */
layout: BookLayout, };
export type SectionClass = "single_recipe" | "multi_recipe" | "essay_or_technique" | "toc_or_index" | "front_or_back_matter";
export type SectionSummary = { doc_index: number, doc_path: string, first_line: number, line_count: number, char_count: number, quantity_lines: number, has_yield: boolean, headings: Array<string>,
/**
 * Representative preview text (capped at 1,200 characters) combining opening
 * text, recipe signals (yield/ingredients), and headings for classification.
 */
preview: string, };
export type ImageClass = "finished_dish" | "process_step" | "decorative_or_logo";
export type ImageSummary = { path: string, mime: string, alt: string | null, caption: string | null, item_title: string, };
export type QaVerdict = "pass" | "escalate";
export type ChunkQaSummary = { chunk_id: string, chunk_index: number, lines: number, chars: number, recipes: number, items: number, ingredient_lines: number, step_lines: number, ignored_quantity_lines: number, flags: Array<string>, titles: Array<string>, };
export type DecisionRequest = { "kind": "triage_section" } & SectionSummary | { "kind": "triage_image" } & ImageSummary | { "kind": "qa_chunk" } & ChunkQaSummary;
export type DecisionResponse = { "kind": "section", class: SectionClass, } | { "kind": "image", class: ImageClass, } | { "kind": "qa", verdict: QaVerdict, };
export type BookOutline = { source: BookSource, cover: ImageRef | null,
/**
 * Depth-1 table-of-contents labels.
 */
chapters: Array<string>,
/**
 * Table-of-contents entries that name recipes.
 */
nav_recipe_titles: number, chunks: number, lines: number, };
export type Estimate = { chunks: number, lines: number, chars: number,
/**
 * Chunks the cache already answers.
 */
cache_hits: number, input_tokens: number, output_tokens: number, calls_low: number, calls_high: number, wall_ms_low: number, wall_ms_high: number, cost_usd_low: number, cost_usd_high: number, ladder: Array<string>, concurrency: number,
/**
 * Human-readable assumptions the numbers rest on.
 */
assumptions: Array<string>, };
export type Progress = { phase: Phase,
/**
 * Chunks settled (extracted, cached, or failed).
 */
done: number, total: number, in_flight: number, failed: number, cached: number, recipes_so_far: number, cost_so_far_usd: number, elapsed_ms: number, eta: Eta,
/**
 * Models currently answering calls.
 */
active_models: Array<string>, };
export type Phase = "open" | "clean" | "nav" | "chunk" | "triage" | "extract" | "crosscheck" | "second_opinion" | "escalation" | "assemble" | "refs" | "names" | "parse" | "done";
export type Eta = { remaining_low_ms: number, remaining_high_ms: number, projected_cost_usd: number, };
export type Extraction = { cookbook: Cookbook, report: RunReport, };
export type Cookbook = {
/**
 * The model contract version that produced this tree (`CONTRACT_VERSION`).
 */
contract: string, source: BookSource, cover: ImageRef | null,
/**
 * In reading order. A leading chapter with `title: None` holds anything
 * that precedes the first table-of-contents entry.
 */
chapters: Array<Chapter>,
/**
 * Every cross-reference between items, deduplicated. Dependencies are the
 * edges whose `kind` is `ingredient` or `variation`.
 */
edges: Array<Edge>, };
export type BookSource = {
/**
 * The caller's label (a file name, a display title).
 */
label: string,
/**
 * SHA-256 of the EPUB bytes (or page stream), hex.
 */
sha256: string,
/**
 * `<dc:title>`.
 */
title: string, authors: Array<string>,
/**
 * `<dc:identifier>` values (ISBNs, URNs), verbatim.
 */
identifiers: Array<string>, subjects: Array<string>, spine_docs: number,
/**
 * Cleaned text lines in the whole book.
 */
lines: number,
/**
 * Reflowable vs fixed-layout (`rendition:layout` = `pre-paginated`).
 */
layout: BookLayout, };
export type Chapter = {
/**
 * `"ch00"`, `"ch01"`, … in reading order.
 */
id: string,
/**
 * The table-of-contents label; `None` for the leading pre-contents chapter.
 */
title: string | null, span: Span,
/**
 * Prose lines between the chapter heading and its first item.
 */
intro: Array<string>, items: Array<Item>, };
export type Item = { "kind": "recipe" } & Recipe | { "kind": "technique" } & Technique | { "kind": "essay" } & Essay;
export type Recipe = {
/**
 * Deterministic for a given EPUB: `"{spine_index:03}.{doc_line:04}"` of
 * the title line, so re-extraction yields the same ids.
 */
id: string,
/**
 * Verbatim from the source.
 */
title: string,
/**
 * Unique within the book: the title, disambiguated when the book repeats
 * it (variation qualifier, then chapter, then a counter).
 */
name: string, meta: RecipeMeta, sections: Array<Section>,
/**
 * Hero photo first.
 */
photos: Array<ImageRef>, notes: Array<Note>,
/**
 * The parent recipe's id when this is a titled variation with its own
 * ingredient list.
 */
variant_of: string | null, span: Span, };
export type Technique = { id: string, title: string, name: string, description: Array<string>, steps: Array<Step>, photos: Array<ImageRef>, span: Span, };
export type Essay = { id: string, title: string, name: string, text: Array<string>, photos: Array<ImageRef>, span: Span, };
export type RecipeMeta = {
/**
 * Headnote paragraphs, verbatim.
 */
description: Array<string>, recipe_yield: string | null, times: RecipeTimes | null, equipment: Array<string>,
/**
 * A category printed with the recipe (not the chapter, which is
 * structural).
 */
category: string | null,
/**
 * The printed page, when the source carries one.
 */
page: string | null, };
export type Section = {
/**
 * `None` for the main or only section.
 */
name: string | null, ingredients: Array<IngredientLine>, steps: Array<Step>, };
export type IngredientLine = {
/**
 * The source line, verbatim.
 */
raw: string,
/**
 * Global line index in the book's cleaned line stream.
 */
line: number,
/**
 * The `ingredient` parser's structured reading of `raw`.
 */
parsed: Ingredient, confidence: Confidence,
/**
 * Resolved references when the line names one or more other items in this book.
 */
refs: Array<RecipeRef>, };
export type Step = { text: string, line: number, refs: Array<RecipeRef>, };
export type Note = {
/**
 * A printed label such as `DO AHEAD` or a variation's title.
 */
label: string | null, text: string, line: number, refs: Array<RecipeRef>, };
export type RecipeRef = { target_id: string,
/**
 * The text that carried the reference (link text or matched title).
 */
text: string, kind: RefKind, method: RefMethod, };
export type RefKind = "ingredient" | "step" | "note" | "variation" | "caption";
export type RefMethod = "anchor" | "page" | "title";
export type Edge = { from: string, to: string, kind: RefKind, method: RefMethod, };
export type ImageRef = {
/**
 * Archive-relative path (resolved against the referencing document).
 */
path: string, mime: string, alt: string | null,
/**
 * Caption text printed with the image, when any.
 */
caption: string | null,
/**
 * Global line index the image sits at; `None` for the cover.
 */
line: number | null, };
export type Span = { start: number,
/**
 * Exclusive.
 */
end: number, doc_path: string, page: string | null, };
export type RunReport = { catalog_missing: Array<string>, catalog_id: string | null, run_id: string,
/**
 * RFC 3339.
 */
started_at: string, finished_at: string, book: BookSource, options: ExtractOptions,
/**
 * The estimate taken before the first call, for comparison.
 */
estimate: Estimate, stages: Array<StageTiming>, calls: Array<CallRecord>, chunks: Array<ChunkReport>, crosscheck: CrossCheck, escalation: Escalation | null, unresolved_refs: Array<UnresolvedRef>, usage_by_model: Array<ModelUsage>, total_cost_usd: number,
/**
 * `false` when some call used an unpriced model.
 */
cost_complete: boolean, eta_trace: Array<EtaSample>, wall_ms: number,
/**
 * Some chunk failed every model, or escalation ran out of ladder.
 */
incomplete: boolean, cancelled: boolean, };
export type ExtractOptions = {
/**
 * The caller's label for the book (shown in reports and gateway metadata).
 */
label: string,
/**
 * Chunks in flight at once.
 */
concurrency: number,
/**
 * Model ids, cheapest first. Empty = `models::DEFAULT_LADDER`.
 */
ladder: Array<string>,
/**
 * Ask a second model to re-read chunks that were flagged.
 */
second_opinion: boolean,
/**
 * Re-run the whole book with a stronger model when too much is flagged.
 */
whole_book_escalation: boolean, max_output_tokens: number,
/**
 * Let AI Gateway answer a repeated request from its cache (30-day TTL).
 * Off for evaluation runs, which must measure the model, not the cache.
 */
gateway_cache: boolean,
/**
 * Override every model's catalog reasoning setting; `None` keeps each
 * model's own.
 */
reasoning: Reasoning | null,
/**
 * Skip non-recipe spine sections (`front_or_back_matter`, `toc_or_index`,
 * `essay_or_technique`) before extraction using section triage.
 */
triage_sections: boolean,
/**
 * Filter out decorative/logo images while keeping multiple dish/step
 * photos per item using image triage.
 */
triage_images: boolean, };
export type StageTiming = { stage: Phase, ms: number, };
export type CallRecord = { actual_model: string | null, billing: string, seq: number, chunk_id: string, model: string,
/**
 * Position of `model` in the ladder.
 */
tier: number, purpose: CallPurpose,
/**
 * 1-based attempt on this chunk with this model.
 */
attempt: number,
/**
 * Milliseconds since the run started.
 */
started_ms: number, latency_ms: number, cached: boolean, status: number | null, request_id: string | null, usage: Usage,
/**
 * `None` when the model is unpriced.
 */
cost_usd: number | null, truncated: boolean, outcome: CallOutcome, };
export type CallPurpose = "extract" | "retry" | "second_opinion" | "escalation" | "classify";
export type CallOutcome = { "outcome": "ok" } | { "outcome": "invalid", faults: Array<string>, } | { "outcome": "transport", kind: string, message: string, };
export type Usage = { input_tokens: number, output_tokens: number, cache_read_input_tokens: number, cache_creation_input_tokens: number,
/**
 * Thinking tokens, when the provider reports them; already inside
 * `output_tokens` for pricing.
 */
reasoning_tokens: number, };
export type ChunkReport = { id: string,
/**
 * Global line range, end exclusive.
 */
start: number, end: number, chars: number, status: ChunkStatus, final_model: string | null, attempts: number, flags: Array<Flag>, second_opinion: SecondOpinion | null, recipes: number, cached: boolean, };
export type ChunkStatus = "ok" | "failed";
export type Flag = { "flag": "low_amount_parse_rate", rate: number, lines: number, } | { "flag": "ingredient_like_ignored", count: number, } | { "flag": "recipe_without_steps", title: string, } | { "flag": "missing_nav_title", title: string, line: number, } | { "flag": "phantom_title", title: string, } | { "flag": "truncated" } | { "flag": "caption_as_title", line: number, } | { "flag": "unassigned_lines", count: number, } | { "flag": "prose_ingredients", title: string, } | { "flag": "qa_escalated" };
export type SecondOpinion = { model: string, chosen: Chosen,
/**
 * The rule that decided.
 */
reason: string, };
export type Chosen = "first" | "second";
export type CrossCheck = { nav_titles: number, matched: number, missing: Array<string>, phantom: Array<string>,
/**
 * `None` when the book has too few contents entries to judge.
 */
recall: number | null, };
export type Escalation = { reason: string, flagged_fraction: number, from_model: string, to_model: string, };
export type UnresolvedRef = { item_id: string, line: number, text: string, attempted: Array<RefMethod>, };
export type ModelUsage = { model: string, calls: number, usage: Usage, cost_usd: number | null, };
export type EtaSample = { elapsed_ms: number, remaining_low_ms: number, remaining_high_ms: number, };
export type Reasoning = "default" | "off" | "low" | "medium" | "high";
export type LibraryBook = { path: string, title: string, authors: Array<string>, subjects: Array<string>,
/**
 * The catalog subjects mention cooking. The structural verdict comes
 * with `open_book`.
 */
cookbookHint: boolean,
/**
 * Saved runs of this exact file (matched by its sha256), newest first.
 */
runs: Array<RunSummary>, error: string | null, };
export type GatewayStatus = { configured: boolean, baseUrl: string | null,
/**
 * The file the app reads when launched outside a shell.
 */
configPath: string | null, cacheDir: string | null, runsDir: string | null, ladder: Array<string>, error: string | null, };
export type BackendOptions = {
/**
 * gateway, claude-cli, or codex-cli.
 */
backend: string, model: string | null,
/**
 * Catalog guidance remains opt-in until its quality gate is measured.
 */
use_catalog: boolean, };
export type BackendStatus = { backend: string, ready: boolean, executable: string | null, error: string | null, models: Array<string>, };
export type Catalog = { id: string, contract: string, source_sha: string, fingerprint: string, title: string, reader: string, auditor: string | null,
/**
 * building, complete, uncertain, failed; stale is computed on lookup.
 */
status: string, error: string | null, updated_at: string, windows: Array<WindowRecord>, entries: Array<Entry>, concerns: Array<string>, };
export type CatalogOptions = { reader: string, auditor: string | null, force: boolean, };
export type CatalogProgress = { book: string, done: number, total: number, phase: string, };
export type WindowRecord = { start: number, end: number, map: WindowMap, audited: boolean, actual_model: string | null, audit_model: string | null, usage: Usage, wall_ms: number, };
export type WindowMap = { entries: Array<Entry>, concerns: Array<string>, };
export type Entry = { kind: Kind, title_line: number, start: number,
/**
 * Exclusive end of the observed range, not a guess about unseen text.
 */
end: number, parent_title_line: number | null, chapter_line: number | null, continues_before: boolean, continues_after: boolean, reference_lines: Array<number>, layout: string, uncertain: boolean, };
export type Kind = "recipe" | "variation" | "technique" | "essay";
export type BundleExport = { path: string, manifest: BundleManifest, };
export type BundleManifest = { format: string, version: number, extraction: string, preview: string, source_sha256: string, run_id: string, incomplete: boolean, images: Array<BundleImage>, };
export type BundleImage = {
/**
 * Original ImageRef.path, preserved verbatim in extraction.json.
 */
source_path: string,
/**
 * Relative path inside this bundle; aliases share this path.
 */
path: string, mime: string, sha256: string, bytes: number, };
