//! Drive every chunk through the model ladder, then cross-check, second-guess
//! what was flagged, and escalate the whole book when too much was flagged.
//!
//! Concurrency counts chunks, not calls: each chunk job walks its own ladder.
//! Every call, cached or live, becomes a `CallRecord`. Cancellation drops the
//! in-flight stream and returns what was settled.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::clock::Timestamp;
use futures::{FutureExt, StreamExt, stream};

use crate::cache::{CachedCall, ChunkCache};
use crate::chunk::Chunk;
use crate::contract::{CONTRACT_VERSION, ChunkRequest, Kind, Lowered, build_request, lower};
use crate::cost::{Usage, cost_for_usage};
use crate::crosscheck::{ExtractedTitle, crosscheck, titles_match};
use crate::decision::{ChunkQaSummary, DecisionTransport, HeuristicDecisionTransport, QaVerdict};
use crate::epub::nav::Nav;
use crate::eta::{EtaTracker, RemainingInput, chunk_tokens};
use crate::executor::{ModelCall, ModelExecutor};
use crate::gateway::{
    CallFailure, CallMeta, CallResult, GATEWAY_CACHE_STATUS_HEADER, transient_backoff_ms,
};
use crate::lines::BookLines;
use crate::models::{Model, effective_reasoning};
use crate::report::{
    CallOutcome, CallPurpose, CallRecord, Chosen, ChunkReport, ChunkStatus, CrossCheck, Escalation,
    EtaSample, ExtractOptions, Flag, Phase, Progress, SecondOpinion,
};
use crate::transport::{CancelToken, TransportError};
use crate::validate::{Validation, validate};

/// Models tried per chunk before the book-level policy takes over.
const MODELS_PER_CHUNK: usize = 2;
/// Attempts per model per chunk (the second carries feedback).
const ATTEMPTS_PER_MODEL: usize = 2;
/// Flagged share above which the whole book is re-run with a stronger model.
pub const ESCALATION_FLAG_FRACTION: f32 = 0.25;
/// Nav recall below which the whole book is re-run.
pub const ESCALATION_RECALL_FLOOR: f32 = 0.85;
/// Rate limits and server errors retried per model per chunk, on top of the
/// answer attempts. Four wholesale-pool retries span 75 s of waiting, a full
/// metering window.
const TRANSIENT_RETRIES_PER_MODEL: u32 = 4;

pub struct RunInput<'a> {
    pub book: &'a BookLines,
    pub nav: &'a Nav,
    pub chunks: &'a [Chunk],
    pub ladder: Vec<&'static Model>,
    pub options: &'a ExtractOptions,
    pub started: Timestamp,
    pub catalog_hints: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChunkResult {
    pub chunk_index: usize,
    pub lowered: Option<Lowered>,
    pub report: ChunkReport,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RunOutput {
    /// In chunk order.
    pub chunks: Vec<ChunkResult>,
    pub calls: Vec<CallRecord>,
    pub crosscheck: CrossCheck,
    pub escalation: Option<Escalation>,
    pub eta_trace: Vec<EtaSample>,
    /// A chunk failed every model, so some of the book is missing. An
    /// escalation with nowhere left to climb (`escalation.to_model` empty)
    /// is not this: every chunk still came back.
    pub incomplete: bool,
    pub cancelled: bool,
}

/// One chunk settled by one ladder walk.
struct Settled {
    lowered: Option<Lowered>,
    validation: Validation,
    model: Option<&'static Model>,
    attempts: usize,
    cached: bool,
}

struct Shared<'a, T, C> {
    input: &'a RunInput<'a>,
    transport: &'a T,
    cache: &'a C,
    cancel: &'a CancelToken,
    seq: AtomicUsize,
    calls: Mutex<Vec<CallRecord>>,
    tracker: Mutex<EtaTracker>,
    in_flight: Mutex<HashMap<String, (u64, String)>>,
    /// Models that have answered at least once this run.
    answered: Mutex<HashSet<&'static str>>,
    /// "Wholesale Rate limited" refusals per model that has never answered.
    refusals: Mutex<HashMap<&'static str, usize>>,
    /// Models the gateway refuses for the rest of the run (credit exhausted).
    exhausted: Mutex<HashSet<&'static str>>,
}

impl<T: ModelExecutor, C: ChunkCache> Shared<'_, T, C> {
    fn now_ms(&self) -> u64 {
        (Timestamp::now().as_millisecond() - self.input.started.as_millisecond()).max(0) as u64
    }

    fn cost_so_far(&self) -> f64 {
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter_map(|c| c.cost_usd)
            .sum()
    }

    /// One call: cache, transport, decode. Records the call and returns the
    /// decoded result or the failure.
    async fn call(
        &self,
        chunk: &Chunk,
        model: &'static Model,
        tier: usize,
        purpose: CallPurpose,
        attempt: usize,
        request: &ChunkRequest,
    ) -> Result<(CallResult, bool), CallError> {
        let meta = CallMeta {
            cookbook: &self.input.options.label,
            chunk: &chunk.id,
            purpose: purpose_str(purpose),
            gateway_cache: self.input.options.gateway_cache,
        };
        let call = ModelCall {
            model,
            request,
            max_tokens: self.input.options.max_output_tokens,
            meta,
            reasoning: effective_reasoning(model, self.input.options),
        };
        let key = call.cache_key(CONTRACT_VERSION);
        let started_ms = self.now_ms();
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let mut record = CallRecord {
            seq,
            chunk_id: chunk.id.clone(),
            model: model.id.to_string(),
            tier,
            purpose,
            attempt,
            started_ms,
            latency_ms: 0,
            cached: false,
            status: None,
            request_id: None,
            usage: Usage::default(),
            cost_usd: Some(0.0),
            truncated: false,
            outcome: CallOutcome::Ok,
            actual_model: None,
            billing: if model.id.contains("-cli/") {
                "subscription"
            } else {
                "api"
            }
            .into(),
        };
        let cached = self.cache.get(&key);
        let response = match cached {
            Some(hit) => {
                record.cached = true;
                Ok(hit.response)
            }
            None => {
                self.in_flight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .insert(chunk.id.clone(), (started_ms, model.id.to_string()));
                let sent = self.transport.execute(call, self.cancel).await;
                self.in_flight
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&chunk.id);
                sent
            }
        };
        record.latency_ms = self.now_ms().saturating_sub(started_ms);
        let outcome = match response {
            Err(err) => {
                if matches!(err, TransportError::Allowance(_)) {
                    self.cancel.fail(err.to_string());
                }
                record.outcome = CallOutcome::Transport {
                    kind: err.kind().to_string(),
                    message: err.to_string(),
                };
                Err(CallError::Transport(err))
            }
            Ok(response) => {
                record.status = response.status();
                record.actual_model = response.actual_model().map(str::to_string);
                // An answer the gateway served from its cache was not billed.
                if response
                    .header(GATEWAY_CACHE_STATUS_HEADER)
                    .is_some_and(|v| v.eq_ignore_ascii_case("hit"))
                {
                    record.cached = true;
                }
                match response.decode(model) {
                    Ok(result) => {
                        record.request_id = result.request_id.clone();
                        record.truncated = result.truncated;
                        if !record.cached {
                            self.answered
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(model.id);
                            record.usage = result.usage;
                            record.cost_usd = cost_for_usage(model, &result.usage);
                            if !result.truncated {
                                self.cache.put(
                                    &key,
                                    &CachedCall {
                                        key: key.clone(),
                                        model: model.id.to_string(),
                                        contract: CONTRACT_VERSION.to_string(),
                                        response: response.clone(),
                                        usage: result.usage,
                                        recorded_at: Timestamp::now().to_string(),
                                    },
                                );
                            }
                            self.tracker
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .record_call(model.id, record.latency_ms);
                        }
                        Ok((result, record.cached))
                    }
                    Err(failure) => {
                        if failure.is_credit_exhausted() {
                            self.exhausted
                                .lock()
                                .unwrap_or_else(|e| e.into_inner())
                                .insert(model.id);
                        } else if failure.is_wholesale_rate_limit() {
                            self.note_refusal(model);
                        }
                        record.request_id = failure.request_id().map(str::to_string);
                        record.outcome = CallOutcome::Transport {
                            kind: match &failure {
                                CallFailure::Http { .. } => "http".into(),
                                CallFailure::Payload { .. } => "payload".into(),
                            },
                            message: failure.to_string(),
                        };
                        Err(CallError::Call(failure))
                    }
                }
            }
        };
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(record);
        outcome
    }

    /// A "Wholesale Rate limited" refusal exhausts the model for the run only
    /// once a whole concurrent wave of first calls has been refused and the
    /// model has never answered: the pool being briefly over capacity refuses
    /// a few calls out of a wave and clears with a pause.
    fn note_refusal(&self, model: &Model) {
        if self
            .answered
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(model.id)
        {
            return;
        }
        let wave = self
            .input
            .options
            .concurrency
            .clamp(1, self.input.chunks.len().max(1));
        let mut refusals = self.refusals.lock().unwrap_or_else(|e| e.into_inner());
        let count = refusals.entry(model.id).or_insert(0);
        *count += 1;
        if *count >= wave {
            self.exhausted
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(model.id);
        }
    }

    fn is_exhausted(&self, model: &Model) -> bool {
        self.exhausted
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains(model.id)
    }

    /// Mark the last record for this chunk as invalid with the given faults.
    fn note_invalid(&self, chunk: &Chunk, faults: Vec<String>) {
        let mut calls = self.calls.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(record) = calls.iter_mut().rev().find(|c| c.chunk_id == chunk.id) {
            record.outcome = CallOutcome::Invalid { faults };
        }
    }

    /// Walk `models` for one chunk. `purpose` names the first attempt on each
    /// model; the second attempt on the same model is a retry with feedback.
    async fn settle(
        &self,
        chunk: &Chunk,
        models: &[(usize, &'static Model)],
        purpose: CallPurpose,
        base_feedback: Option<&str>,
    ) -> Settled {
        let book = self.input.book;
        let mut base = build_request(chunk, book);
        crate::executor::add_catalog_hint(
            &mut base,
            self.input.catalog_hints.get(&chunk.id).map(String::as_str),
            chunk.start,
        );
        let mut attempts = 0;
        for &(tier, model) in models {
            if self.is_exhausted(model) {
                continue;
            }
            let mut feedback: Option<String> = base_feedback.map(str::to_string);
            let mut attempt = 0;
            let mut transient_retries = 0u32;
            while attempt < ATTEMPTS_PER_MODEL {
                if self.cancel.is_cancelled() {
                    return Settled {
                        lowered: None,
                        validation: Validation::default(),
                        model: None,
                        attempts,
                        cached: false,
                    };
                }
                attempt += 1;
                attempts += 1;
                let call_purpose = if attempt == 1 {
                    purpose
                } else {
                    CallPurpose::Retry
                };
                let request = with_feedback(&base, feedback.as_deref());
                match self
                    .call(chunk, model, tier, call_purpose, attempt, &request)
                    .await
                {
                    Err(CallError::Transport(TransportError::Cancelled)) => {
                        return Settled {
                            lowered: None,
                            validation: Validation::default(),
                            model: None,
                            attempts,
                            cached: false,
                        };
                    }
                    // A timed-out call spends an answer attempt: a model that
                    // needs the whole window twice is too slow for the chunk.
                    Err(CallError::Transport(
                        TransportError::Timeout | TransportError::Connect,
                    )) => {
                        if attempt < ATTEMPTS_PER_MODEL {
                            self.transport.sleep(transient_backoff_ms(0)).await;
                        }
                        continue;
                    }
                    Err(CallError::Transport(
                        TransportError::Other(_) | TransportError::Allowance(_),
                    )) => break,
                    // The gateway refuses this model for the rest of the run;
                    // move down the ladder at once.
                    Err(CallError::Call(_)) if self.is_exhausted(model) => break,
                    Err(CallError::Call(failure)) => {
                        match failure.transient_delay_ms(transient_retries) {
                            // Rate limits and server errors are retried on their
                            // own budget; they say nothing about the answer.
                            Some(delay) if transient_retries < TRANSIENT_RETRIES_PER_MODEL => {
                                transient_retries += 1;
                                attempt -= 1;
                                self.transport.sleep(delay).await;
                                continue;
                            }
                            Some(_) => break,
                            None if matches!(failure, CallFailure::Payload { .. }) => {
                                feedback = Some("The previous answer was not a valid tool call. Answer only by calling the tool.".into());
                                continue;
                            }
                            None => break,
                        }
                    }
                    Ok((result, cached)) => {
                        let Some(input) = result.input else {
                            self.note_invalid(chunk, vec!["no tool call in the answer".into()]);
                            feedback = Some(
                                "Answer only by calling the tool with the line selections.".into(),
                            );
                            continue;
                        };
                        if result.truncated && attempt < ATTEMPTS_PER_MODEL {
                            // Stochastic; the same model often fits on a retry.
                            feedback = Some("The previous answer was cut off at the output limit. Keep every field as short index lists.".into());
                            continue;
                        }
                        let lowered = match lower(chunk, book, input) {
                            Ok(l) => l,
                            Err(invalid) => {
                                self.note_invalid(chunk, vec![invalid.0.clone()]);
                                feedback = Some(invalid.0);
                                continue;
                            }
                        };
                        let mut validation = validate(chunk, book, &lowered);
                        if !validation.is_ok() {
                            let faults: Vec<String> =
                                validation.hard.iter().map(ToString::to_string).collect();
                            self.note_invalid(chunk, faults);
                            feedback = Some(validation.feedback());
                            continue;
                        }
                        if result.truncated {
                            validation.soft.push(Flag::Truncated);
                        }
                        return Settled {
                            lowered: Some(lowered),
                            validation,
                            model: Some(model),
                            attempts,
                            cached,
                        };
                    }
                }
            }
        }
        Settled {
            lowered: None,
            validation: Validation::default(),
            model: None,
            attempts,
            cached: false,
        }
    }

    fn progress(
        &self,
        phase: Phase,
        results: &[Option<ChunkResult>],
        in_flight_count: usize,
    ) -> Progress {
        let settled: Vec<&ChunkResult> = results.iter().flatten().collect();
        let done = settled.len();
        let total = results.len();
        let failed = settled
            .iter()
            .filter(|r| r.report.status == ChunkStatus::Failed)
            .count();
        let cached = settled.iter().filter(|r| r.report.cached).count();
        let recipes_so_far = settled.iter().map(|r| r.report.recipes).sum();
        let cost_so_far = self.cost_so_far();
        let now = self.now_ms();
        let in_flight = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        let oldest = in_flight
            .values()
            .map(|(started, _)| now.saturating_sub(*started))
            .max();
        let mut active_models: Vec<String> = in_flight.values().map(|(_, m)| m.clone()).collect();
        drop(in_flight);
        active_models.sort();
        active_models.dedup();
        let typical_output = self
            .input
            .chunks
            .iter()
            .map(|c| chunk_tokens(c).1)
            .sum::<u64>()
            .checked_div(total as u64)
            .unwrap_or(0);
        let eta = self
            .tracker
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remaining(&RemainingInput {
                remaining: total - done,
                oldest_in_flight_ms: oldest,
                concurrency: self.input.options.concurrency,
                ladder: &self.input.ladder,
                typical_output_tokens: typical_output,
                cost_so_far,
                settled_chunks: done,
            });
        Progress {
            phase,
            done,
            total,
            in_flight: in_flight_count,
            failed,
            cached,
            recipes_so_far,
            cost_so_far_usd: cost_so_far,
            elapsed_ms: now,
            eta,
            active_models,
        }
    }
}

enum CallError {
    Transport(TransportError),
    Call(CallFailure),
}

fn purpose_str(p: CallPurpose) -> &'static str {
    match p {
        CallPurpose::Extract => "extract",
        CallPurpose::Retry => "retry",
        CallPurpose::SecondOpinion => "second_opinion",
        CallPurpose::Escalation => "escalation",
        CallPurpose::Classify => "classify",
    }
}

fn with_feedback(base: &ChunkRequest, feedback: Option<&str>) -> ChunkRequest {
    match feedback {
        None => base.clone(),
        Some(fb) => ChunkRequest {
            user: format!(
                "{}\n\nYour previous answer was rejected:\n{fb}\nReturn a corrected selection.",
                base.user
            ),
            ..base.clone()
        },
    }
}

fn to_result(chunk: &Chunk, settled: Settled, extra_flags: Vec<Flag>) -> ChunkResult {
    let mut flags = settled.validation.soft.clone();
    flags.extend(extra_flags);
    let recipes = settled
        .lowered
        .as_ref()
        .map(|l| l.items.iter().filter(|i| i.kind == Kind::Recipe).count())
        .unwrap_or(0);
    ChunkResult {
        chunk_index: chunk.index,
        report: ChunkReport {
            id: chunk.id.clone(),
            start: chunk.start,
            end: chunk.end,
            chars: chunk.chars,
            status: if settled.lowered.is_some() {
                ChunkStatus::Ok
            } else {
                ChunkStatus::Failed
            },
            final_model: settled.model.map(|m| m.id.to_string()),
            attempts: settled.attempts,
            flags,
            second_opinion: None,
            recipes,
            cached: settled.cached,
        },
        lowered: settled.lowered,
    }
}

fn extracted_titles(results: &[ChunkResult]) -> Vec<ExtractedTitle> {
    results
        .iter()
        .filter_map(|r| r.lowered.as_ref().map(|l| (r.chunk_index, l)))
        .flat_map(|(chunk, lowered)| {
            lowered
                .items
                .iter()
                .filter(|i| !i.continues)
                .map(move |item| ExtractedTitle {
                    chunk,
                    title: item.title.clone(),
                    line: item.title_lines.first().copied(),
                    kind: item.kind,
                    ingredients: item.ingredient_count(),
                    steps: item.step_count(),
                })
        })
        .collect()
}

fn flag_feedback(chunk: &Chunk, flags: &[Flag]) -> String {
    flags
        .iter()
        .map(|f| match f {
            Flag::MissingNavTitle { title, line } => format!(
                "Line {} is the recipe title {title:?} according to the book's table of contents; extract that recipe.",
                line.saturating_sub(chunk.start)
            ),
            Flag::PhantomTitle { title } => format!("{title:?} is not a recipe in this book's table of contents; it is probably a caption or heading. Do not emit it as a recipe unless it has its own ingredients and method."),
            Flag::LowAmountParseRate { .. } => "Most selected ingredient lines carry no quantity; check that ingredient lines were not confused with prose or headings.".to_string(),
            Flag::IngredientLikeIgnored { count } => format!("{count} lines that look like ingredient quantities were placed in ignored; assign them to their recipe."),
            Flag::RecipeWithoutSteps { title } => format!("Recipe {title:?} has ingredients but no steps while long paragraphs were ignored; its method is probably among them."),
            Flag::Truncated => "The previous answer was cut off; keep every field as short index lists.".to_string(),
            Flag::CaptionAsTitle { line } => format!("Line {} is a caption, not a title.", line.saturating_sub(chunk.start)),
            Flag::UnassignedLines { count } => {
                format!("{count} lines were left out of the previous answer; assign every line.")
            }
            Flag::ProseIngredients { title } => format!("Every ingredient line of {title:?} is a sentence; if the book prints an ingredient list for it, select those lines instead, otherwise keep the paragraphs as steps."),
            Flag::QaEscalated => "The previous extraction failed QA review; carefully re-read all lines and include every ingredient and step.".to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Count of ingredient lines whose parse found an amount: the tiebreaker for
/// competing answers.
fn amount_lines(lowered: &Lowered) -> usize {
    lowered
        .items
        .iter()
        .flat_map(|i| i.sections.iter().flat_map(|s| s.ingredients.iter()))
        .filter(|t| {
            !ingredient::from_str(&t.text)
                .effective_measures()
                .is_empty()
        })
        .count()
}

fn nav_matches(lowered: &Lowered, missing: &[String]) -> usize {
    missing
        .iter()
        .filter(|m| lowered.items.iter().any(|i| titles_match(&i.title, m)))
        .count()
}

/// Which of two valid answers to keep, and why.
fn choose(first: &ChunkResult, second: &Settled, missing_titles: &[String]) -> (Chosen, String) {
    let Some(second_lowered) = &second.lowered else {
        return (
            Chosen::First,
            "second model produced no valid answer".into(),
        );
    };
    let Some(first_lowered) = &first.lowered else {
        return (Chosen::Second, "first answer was invalid".into());
    };
    let first_flags = first
        .report
        .flags
        .iter()
        .filter(|f| !matches!(f, Flag::MissingNavTitle { .. } | Flag::PhantomTitle { .. }))
        .count();
    let second_flags = second.validation.soft.len();
    if first_flags != second_flags {
        return if second_flags < first_flags {
            (
                Chosen::Second,
                format!("fewer flags ({second_flags} vs {first_flags})"),
            )
        } else {
            (
                Chosen::First,
                format!("fewer flags ({first_flags} vs {second_flags})"),
            )
        };
    }
    let (n1, n2) = (
        nav_matches(first_lowered, missing_titles),
        nav_matches(second_lowered, missing_titles),
    );
    if n1 != n2 {
        return if n2 > n1 {
            (
                Chosen::Second,
                format!("recovers {n2} contents titles vs {n1}"),
            )
        } else {
            (
                Chosen::First,
                format!("recovers {n1} contents titles vs {n2}"),
            )
        };
    }
    let (a1, a2) = (amount_lines(first_lowered), amount_lines(second_lowered));
    if a1 != a2 {
        return if a2 > a1 {
            (
                Chosen::Second,
                format!("more parsable ingredient lines ({a2} vs {a1})"),
            )
        } else {
            (
                Chosen::First,
                format!("more parsable ingredient lines ({a1} vs {a2})"),
            )
        };
    }
    (Chosen::Second, "tie; higher tier wins".into())
}

pub async fn run<T: ModelExecutor, C: ChunkCache>(
    input: &RunInput<'_>,
    transport: &T,
    cache: &C,
    cancel: &CancelToken,
    progress: crate::report::ProgressSink<'_>,
) -> RunOutput {
    run_with_decision::<T, C, HeuristicDecisionTransport>(
        input, transport, None, cache, cancel, progress,
    )
    .await
}

pub async fn run_with_decision<T: ModelExecutor, C: ChunkCache, D: DecisionTransport>(
    input: &RunInput<'_>,
    transport: &T,
    decision: Option<&D>,
    cache: &C,
    cancel: &CancelToken,
    progress: crate::report::ProgressSink<'_>,
) -> RunOutput {
    let shared = Shared {
        input,
        transport,
        cache,
        cancel,
        seq: AtomicUsize::new(0),
        calls: Mutex::new(Vec::new()),
        tracker: Mutex::new(EtaTracker::new()),
        in_flight: Mutex::new(HashMap::new()),
        answered: Mutex::new(HashSet::new()),
        refusals: Mutex::new(HashMap::new()),
        exhausted: Mutex::new(HashSet::new()),
    };
    let ladder: Vec<(usize, &'static Model)> = input.ladder.iter().copied().enumerate().collect();
    let initial: Vec<(usize, &'static Model)> =
        ladder.iter().copied().take(MODELS_PER_CHUNK).collect();
    let concurrency = input.options.concurrency.max(1);
    let mut results: Vec<Option<ChunkResult>> = vec![None; input.chunks.len()];
    let mut eta_trace = Vec::new();
    let cancelled;

    // Phase 1: every chunk through the first models of the ladder.
    {
        let mut stream = stream::iter(input.chunks.iter())
            .map(async |chunk| {
                (
                    chunk,
                    shared
                        .settle(chunk, &initial, CallPurpose::Extract, None)
                        .await,
                )
            })
            .buffer_unordered(concurrency);
        progress(shared.progress(Phase::Extract, &results, 0));
        loop {
            let next = futures::select_biased! {
                _ = cancel.cancelled().fuse() => None,
                item = stream.next().fuse() => item,
            };
            let Some((chunk, settled)) = next else {
                cancelled = cancel.is_cancelled() && results.iter().any(Option::is_none);
                break;
            };
            let flagged = !settled.validation.soft.is_empty();
            shared
                .tracker
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_chunk(flagged);
            results[chunk.index] = Some(to_result(chunk, settled, Vec::new()));
            let in_flight = shared
                .in_flight
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .len();
            let p = shared.progress(Phase::Extract, &results, in_flight);
            eta_trace.push(EtaSample {
                elapsed_ms: p.elapsed_ms,
                remaining_low_ms: p.eta.remaining_low_ms,
                remaining_high_ms: p.eta.remaining_high_ms,
            });
            progress(p);
        }
    }
    let mut settled_results: Vec<ChunkResult> = results
        .iter()
        .enumerate()
        .map(|(i, r)| {
            r.clone().unwrap_or_else(|| ChunkResult {
                chunk_index: i,
                lowered: None,
                report: ChunkReport {
                    id: input.chunks[i].id.clone(),
                    start: input.chunks[i].start,
                    end: input.chunks[i].end,
                    chars: input.chunks[i].chars,
                    status: ChunkStatus::Failed,
                    final_model: None,
                    attempts: 0,
                    flags: Vec::new(),
                    second_opinion: None,
                    recipes: 0,
                    cached: false,
                },
            })
        })
        .collect();
    let take_calls = |shared: &Shared<'_, T, C>| {
        std::mem::take(&mut *shared.calls.lock().unwrap_or_else(|e| e.into_inner()))
    };
    if cancelled {
        return RunOutput {
            chunks: settled_results,
            calls: take_calls(&shared),
            crosscheck: CrossCheck {
                nav_titles: 0,
                matched: 0,
                missing: vec![],
                phantom: vec![],
                recall: None,
            },
            escalation: None,
            eta_trace,
            incomplete: true,
            cancelled: true,
        };
    }

    // Phase 2: book-level cross-check.
    progress(shared.progress(Phase::Crosscheck, &results, 0));
    let (mut check, flags) = crosscheck(
        input.book,
        input.nav,
        input.chunks,
        &extracted_titles(&settled_results),
    );
    for (chunk_index, flag) in flags {
        settled_results[chunk_index].report.flags.push(flag);
    }

    let refresh_crosscheck = |settled_results: &mut [ChunkResult]| -> CrossCheck {
        let (recheck, flags) = crosscheck(
            input.book,
            input.nav,
            input.chunks,
            &extracted_titles(settled_results),
        );
        for r in settled_results.iter_mut() {
            r.report
                .flags
                .retain(|f| !matches!(f, Flag::MissingNavTitle { .. } | Flag::PhantomTitle { .. }));
        }
        for (chunk_index, flag) in flags {
            settled_results[chunk_index].report.flags.push(flag);
        }
        recheck
    };

    // Phase 3: a different model re-reads flagged chunks.
    if input.options.second_opinion {
        let jobs: Vec<(usize, (usize, &'static Model), String)> = settled_results
            .iter()
            .filter(|r| !r.report.flags.is_empty() && r.lowered.is_some())
            .filter_map(|r| {
                let tier = r
                    .report
                    .final_model
                    .as_deref()
                    .and_then(|id| ladder.iter().find(|(_, m)| m.id == id))
                    .map(|(t, _)| *t)?;
                let next = ladder
                    .iter()
                    .copied()
                    .skip(tier + 1)
                    .find(|(_, m)| !shared.is_exhausted(m))?;
                Some((
                    r.chunk_index,
                    next,
                    flag_feedback(&input.chunks[r.chunk_index], &r.report.flags),
                ))
            })
            .collect();
        if !jobs.is_empty() {
            progress(shared.progress(Phase::SecondOpinion, &results, jobs.len()));
            let decisions: Vec<(usize, (usize, &'static Model), Settled)> = {
                let mut stream = stream::iter(jobs)
                    .map(async |(index, next, feedback)| {
                        let settled = shared
                            .settle(
                                &input.chunks[index],
                                &[next],
                                CallPurpose::SecondOpinion,
                                Some(&feedback),
                            )
                            .await;
                        (index, next, settled)
                    })
                    .buffer_unordered(concurrency);
                let mut out = Vec::new();
                while let Some(decision) = stream.next().await {
                    out.push(decision);
                }
                out
            };
            for (index, next, settled) in decisions {
                let (chosen, reason) = choose(&settled_results[index], &settled, &check.missing);
                let opinion = SecondOpinion {
                    model: next.1.id.to_string(),
                    chosen,
                    reason,
                };
                let attempts = settled_results[index].report.attempts + settled.attempts;
                if chosen == Chosen::Second {
                    let mut replaced = to_result(&input.chunks[index], settled, Vec::new());
                    replaced.report.attempts = attempts;
                    settled_results[index] = replaced;
                } else {
                    settled_results[index].report.attempts = attempts;
                }
                settled_results[index].report.second_opinion = Some(opinion);
            }
            check = refresh_crosscheck(&mut settled_results);
        }
    }

    // Phase 3.5: optional post-extraction QA gate via DecisionTransport.
    let mut qa_cancelled = false;
    if let Some(decision) = decision {
        for r in &mut settled_results {
            if cancel.is_cancelled() {
                qa_cancelled = true;
                break;
            }
            let Some(lowered) = &r.lowered else {
                continue;
            };
            let chunk = &input.chunks[r.chunk_index];
            let ingredient_lines: usize = lowered.items.iter().map(|i| i.ingredient_count()).sum();
            let step_lines: usize = lowered.items.iter().map(|i| i.step_count()).sum();
            let ignored_quantity_lines = lowered
                .ignored
                .iter()
                .filter(|&&idx| input.book.quantity_like(idx))
                .count();
            let summary = ChunkQaSummary {
                chunk_id: chunk.id.clone(),
                chunk_index: r.chunk_index,
                lines: chunk.lines(),
                chars: chunk.chars,
                recipes: r.report.recipes,
                items: lowered.items.len(),
                ingredient_lines,
                step_lines,
                ignored_quantity_lines,
                flags: r
                    .report
                    .flags
                    .iter()
                    .map(|f| f.kind().to_string())
                    .collect(),
                titles: lowered.items.iter().map(|i| i.title.clone()).collect(),
            };
            match decision.qa_chunk(&summary, cancel).await {
                Ok(QaVerdict::Escalate) => {
                    if !r
                        .report
                        .flags
                        .iter()
                        .any(|f| matches!(f, Flag::QaEscalated))
                    {
                        r.report.flags.push(Flag::QaEscalated);
                    }
                }
                Err(TransportError::Cancelled) => {
                    qa_cancelled = true;
                    break;
                }
                Ok(QaVerdict::Pass) | Err(_) => {}
            }
        }
        if cancel.is_cancelled() {
            qa_cancelled = true;
        }
    }
    if qa_cancelled {
        return RunOutput {
            chunks: settled_results,
            calls: take_calls(&shared),
            crosscheck: check,
            escalation: None,
            eta_trace,
            incomplete: true,
            cancelled: true,
        };
    }

    // Phase 4: targeted escalation for flagged/failed/QA-escalated chunks.
    // Clean chunks are never re-run, and a single chunk settled at a higher
    // tier during second-opinion does not block remaining lower-tier flagged
    // chunks from climbing the ladder.
    let mut escalation = None;
    if !settled_results.is_empty() {
        let is_escalatable = |r: &ChunkResult| -> bool {
            r.lowered.is_none()
                || r.report.flags.iter().any(|f| {
                    !matches!(
                        f,
                        Flag::ProseIngredients { .. }
                            | Flag::LowAmountParseRate { .. }
                            | Flag::UnassignedLines { .. }
                    )
                })
        };
        let flagged_indices: Vec<usize> = settled_results
            .iter()
            .enumerate()
            .filter(|(_, r)| is_escalatable(r))
            .map(|(i, _)| i)
            .collect();
        let any_qa_escalated = settled_results.iter().any(|r| {
            r.report
                .flags
                .iter()
                .any(|f| matches!(f, Flag::QaEscalated))
        });
        let fraction = flagged_indices.len() as f32 / settled_results.len() as f32;
        let low_recall = check.recall.is_some_and(|r| r < ESCALATION_RECALL_FLOOR);
        let should_escalate = (input.options.whole_book_escalation
            && (fraction > ESCALATION_FLAG_FRACTION || low_recall))
            || any_qa_escalated;
        if should_escalate {
            let tier_of = |id: &str| ladder.iter().find(|(_, m)| m.id == id).map(|(t, _)| *t);
            let target_indices: Vec<usize> = if !flagged_indices.is_empty() {
                flagged_indices
            } else {
                (0..settled_results.len()).collect()
            };
            let from_tier = target_indices
                .iter()
                .filter_map(|&idx| settled_results[idx].report.final_model.as_deref())
                .filter_map(tier_of)
                .min()
                .unwrap_or(0);
            let from = ladder
                .get(from_tier)
                .map_or_default(|(_, m)| m.id.to_string());
            let reason = if any_qa_escalated && !(fraction > ESCALATION_FLAG_FRACTION || low_recall)
            {
                "QA gate flagged chunk(s) for escalation".to_string()
            } else if low_recall {
                format!(
                    "contents recall {:.0}% below {:.0}%",
                    check.recall.unwrap_or(0.0) * 100.0,
                    ESCALATION_RECALL_FLOOR * 100.0
                )
            } else {
                format!("{:.0}% of chunks flagged", fraction * 100.0)
            };

            let jobs: Vec<(usize, (usize, &'static Model), Option<String>)> = target_indices
                .iter()
                .filter_map(|&idx| {
                    let r = &settled_results[idx];
                    let skip_tiers = match r.report.final_model.as_deref().and_then(tier_of) {
                        Some(t) => t + 1,
                        None => MODELS_PER_CHUNK,
                    };
                    let next = ladder
                        .iter()
                        .copied()
                        .skip(skip_tiers)
                        .find(|(_, m)| !shared.is_exhausted(m))?;
                    let feedback = (!r.report.flags.is_empty())
                        .then(|| flag_feedback(&input.chunks[idx], &r.report.flags));
                    Some((idx, next, feedback))
                })
                .collect();

            if !jobs.is_empty() {
                let to_model = jobs
                    .iter()
                    .map(|(_, (t, m), _)| (*t, m.id))
                    .max_by_key(|(t, _)| *t)
                    .map_or_default(|(_, id)| id.to_string());
                progress(shared.progress(Phase::Escalation, &results, jobs.len()));
                let rerun: Vec<(usize, Settled)> = {
                    let mut stream = stream::iter(jobs)
                        .map(async |(index, next, feedback)| {
                            (
                                index,
                                shared
                                    .settle(
                                        &input.chunks[index],
                                        &[next],
                                        CallPurpose::Escalation,
                                        feedback.as_deref(),
                                    )
                                    .await,
                            )
                        })
                        .buffer_unordered(concurrency);
                    let mut out = Vec::new();
                    while let Some(item) = stream.next().await {
                        out.push(item);
                    }
                    out
                };
                for (index, settled) in rerun {
                    let attempts = settled_results[index].report.attempts + settled.attempts;
                    if settled.lowered.is_some() {
                        let mut replaced = to_result(&input.chunks[index], settled, Vec::new());
                        replaced.report.attempts = attempts;
                        settled_results[index] = replaced;
                    } else {
                        settled_results[index].report.attempts = attempts;
                    }
                }
                check = refresh_crosscheck(&mut settled_results);
                escalation = Some(Escalation {
                    reason,
                    flagged_fraction: fraction,
                    from_model: from,
                    to_model,
                });
            } else {
                escalation = Some(Escalation {
                    reason,
                    flagged_fraction: fraction,
                    from_model: from,
                    to_model: String::new(),
                });
            }
        }
    }

    let failed = settled_results.iter().any(|r| r.lowered.is_none());
    RunOutput {
        chunks: settled_results,
        calls: take_calls(&shared),
        crosscheck: check,
        escalation,
        eta_trace,
        incomplete: failed,
        cancelled: false,
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::{MemoryCache, NoCache};
    use crate::chunk::{ChunkOptions, chunk as make_chunks};
    use crate::epub::open::SpineDoc;
    use crate::gateway::Route;
    use crate::models::model;
    use crate::test_support::{
        Oracle, RoleMap, ScriptedTransport, error_response, request_meta, tool_response,
    };
    use serde_json::json;
    use std::assert_matches;
    use std::sync::Arc;

    fn roles() -> RoleMap {
        RoleMap {
            title: &["t"],
            ingredient: &["i"],
            step: &["s"],
            ..RoleMap::default()
        }
    }

    /// Four recipes, each its own chunk at a small budget.
    fn book() -> (BookLines, Nav, Vec<Chunk>) {
        let mut html = String::new();
        for name in ["Apple Pie", "Bean Soup", "Corn Bread", "Duck Rice"] {
            html.push_str(&format!("<h2 class=\"t\">{name}</h2>"));
            for i in 0..5 {
                html.push_str(&format!(
                    "<p class=\"i\">{} cups ingredient {i} for {name}</p>",
                    i + 1
                ));
            }
            html.push_str(&format!("<p class=\"s\">Cook everything for {name} until done and serve it warm to the table.</p>"));
        }
        let doc = SpineDoc {
            index: 0,
            path: "c.xhtml".into(),
            xhtml: format!("<html><body>{html}</body></html>"),
        };
        let nav = Nav::default();
        let book = BookLines::build(&[doc], &nav);
        let chunks = make_chunks(
            &book,
            &ChunkOptions {
                budget: 200,
                slack: 400,
            },
        );
        assert_eq!(chunks.len(), 4, "{chunks:?}");
        (book, nav, chunks)
    }

    fn ladder(ids: &[&str]) -> Vec<&'static Model> {
        ids.iter().map(|id| model(id).unwrap()).collect()
    }

    fn options(second_opinion: bool, escalation: bool) -> ExtractOptions {
        ExtractOptions {
            label: "Test".into(),
            concurrency: 2,
            second_opinion,
            whole_book_escalation: escalation,
            ..ExtractOptions::default()
        }
    }

    fn input<'a>(
        book: &'a BookLines,
        nav: &'a Nav,
        chunks: &'a [Chunk],
        ladder: Vec<&'static Model>,
        options: &'a ExtractOptions,
    ) -> RunInput<'a> {
        RunInput {
            book,
            nav,
            chunks,
            ladder,
            options,
            started: Timestamp::now(),
            catalog_hints: Default::default(),
        }
    }

    /// The oracle's answer for the chunk a request names.
    fn oracle_answer(
        request: &crate::transport::HttpRequest,
        book: &BookLines,
        chunks: &[Chunk],
    ) -> crate::transport::HttpResponse {
        let (model_id, chunk_id, _) = request_meta(request).unwrap();
        let chunk = chunks.iter().find(|c| c.id == chunk_id).unwrap();
        let payload = Oracle::new(roles()).payload(chunk, book);
        tool_response(
            model(&model_id).unwrap().route,
            &payload,
            Usage {
                input_tokens: 100,
                output_tokens: 20,
                ..Usage::default()
            },
            false,
        )
    }

    async fn drive(
        transport: &ScriptedTransport,
        cache: &impl ChunkCache,
        book: &BookLines,
        nav: &Nav,
        chunks: &[Chunk],
        ladder: Vec<&'static Model>,
        options: &ExtractOptions,
    ) -> (RunOutput, Vec<Progress>) {
        let input = input(book, nav, chunks, ladder, options);
        let mut events = Vec::new();
        let out = run(&input, transport, cache, &CancelToken::new(), &mut |p| {
            events.push(p)
        })
        .await;
        (out, events)
    }

    #[tokio::test]
    async fn happy_path_settles_every_chunk_once() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| Ok(oracle_answer(req, &b, &c)));
        let (out, events) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &options(true, true),
        )
        .await;
        assert_eq!(transport.calls(), 4);
        assert!(
            out.chunks
                .iter()
                .all(|r| r.report.status == ChunkStatus::Ok && r.report.flags.is_empty())
        );
        assert!(
            out.chunks
                .iter()
                .all(|r| r.report.final_model.as_deref() == Some("gemini-2.5-flash"))
        );
        assert_eq!(
            out.chunks.iter().map(|r| r.report.recipes).sum::<usize>(),
            4
        );
        assert_eq!(out.calls.len(), 4);
        assert!(
            out.calls
                .iter()
                .all(|c| c.purpose == CallPurpose::Extract && c.attempt == 1 && !c.cached)
        );
        assert!(
            out.calls
                .iter()
                .all(|c| c.cost_usd.is_some_and(|c| c > 0.0))
        );
        assert!(!out.incomplete && !out.cancelled && out.escalation.is_none());
        assert_eq!(out.crosscheck.recall, None, "no nav");
        let last = events.last().unwrap();
        assert_eq!((last.done, last.total, last.failed), (4, 4, 0));
        assert_eq!(last.recipes_so_far, 4);
        assert!(last.cost_so_far_usd > 0.0);
        assert_eq!(out.eta_trace.len(), 4);
    }

    #[tokio::test]
    async fn invalid_answers_retry_with_feedback_then_step_the_ladder() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let (model_id, chunk_id, _) = request_meta(req).unwrap();
            // The first model returns an out-of-range span for k001.
            if chunk_id == "k001" && model_id == "gemini-2.5-flash" {
                let user = crate::test_support::request_user_text(req);
                if req.body.to_string().contains("rejected") {
                    assert!(
                        user.contains("out of range"),
                        "feedback is appended: {user}"
                    );
                }
                return Ok(tool_response(
                    Route::CompatChat,
                    &json!({"items": [{"kind": "recipe", "title": [[0, 0]], "sections": [{"ingredients": [[1, 99]]}]}]}),
                    Usage::default(),
                    false,
                ));
            }
            Ok(oracle_answer(req, &b, &c))
        });
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &options(false, false),
        )
        .await;
        let k1 = &out.chunks[1];
        assert_eq!(k1.report.status, ChunkStatus::Ok);
        assert_eq!(k1.report.final_model.as_deref(), Some("claude-haiku-4-5"));
        assert_eq!(k1.report.attempts, 3);
        let k1_calls: Vec<&CallRecord> =
            out.calls.iter().filter(|c| c.chunk_id == "k001").collect();
        assert_eq!(
            k1_calls
                .iter()
                .map(|c| (c.model.as_str(), c.purpose, c.attempt))
                .collect::<Vec<_>>(),
            [
                ("gemini-2.5-flash", CallPurpose::Extract, 1),
                ("gemini-2.5-flash", CallPurpose::Retry, 2),
                ("claude-haiku-4-5", CallPurpose::Extract, 1),
            ]
        );
        assert_matches!(k1_calls[0].outcome, CallOutcome::Invalid { .. });
        assert_eq!(k1_calls[2].outcome, CallOutcome::Ok);
        assert_eq!(transport.calls(), 6);
    }

    /// A "Wholesale Rate limited" 429 on every call of the first wave, from a
    /// model that has never answered, means the account's credit is gone: no
    /// pause, no retry, and no further chunk tries the model.
    #[tokio::test]
    async fn quota_exhausted_models_are_skipped_for_the_rest_of_the_run() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let (model_id, _, _) = request_meta(req).unwrap();
            if model_id == "gemini-2.5-flash" {
                Ok(error_response(
                    429,
                    "{\"error\":[{\"code\":2018,\"message\":\"Wholesale Rate limited\"}]}",
                ))
            } else {
                Ok(oracle_answer(req, &b, &c))
            }
        });
        let opts = ExtractOptions {
            concurrency: 1,
            ..options(false, false)
        };
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &opts,
        )
        .await;
        assert!(transport.sleeps_ms.lock().unwrap().is_empty());
        assert!(!out.incomplete);
        let refused = out
            .calls
            .iter()
            .filter(|c| c.model == "gemini-2.5-flash")
            .count();
        assert_eq!(refused, 1, "only the first chunk tries the refused model");
        assert!(
            out.chunks
                .iter()
                .all(|c| c.report.final_model.as_deref() == Some("claude-haiku-4-5"))
        );
    }

    /// The provider's own account being out of credit drops the model at
    /// once, whatever the concurrency, with no pause.
    #[tokio::test]
    async fn credit_exhausted_models_are_dropped_at_once() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let (model_id, _, _) = request_meta(req).unwrap();
            if model_id == "gemini-2.5-flash" {
                Ok(error_response(
                    429,
                    "{\"error\":{\"message\":\"You have no credits remaining. Add credits to continue.\"}}",
                ))
            } else {
                Ok(oracle_answer(req, &b, &c))
            }
        });
        let opts = ExtractOptions {
            concurrency: 4,
            ..options(false, false)
        };
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &opts,
        )
        .await;
        assert!(transport.sleeps_ms.lock().unwrap().is_empty());
        assert!(!out.incomplete);
        assert!(
            out.calls
                .iter()
                .filter(|c| c.model == "gemini-2.5-flash")
                .count()
                <= 4,
            "at most the first wave"
        );
    }

    /// A "Wholesale Rate limited" 429 from a model that also answers is the
    /// pool over capacity, not the credit gone: the call pauses and retries
    /// on the same model without spending an answer attempt.
    #[tokio::test]
    async fn wholesale_rate_limits_that_clear_are_retried_on_the_same_model() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let refusals = std::sync::Arc::new(AtomicUsize::new(0));
        let transport = ScriptedTransport::new(move |req, _| {
            let (model_id, chunk_id, _) = request_meta(req).unwrap();
            if model_id == "gemini-2.5-flash"
                && chunk_id == "k001"
                && refusals.fetch_add(1, Ordering::SeqCst) < 2
            {
                Ok(error_response(
                    429,
                    "{\"error\":[{\"code\":2018,\"message\":\"Wholesale Rate limited\"}]}",
                ))
            } else {
                Ok(oracle_answer(req, &b, &c))
            }
        });
        let opts = ExtractOptions {
            concurrency: 4,
            ..options(false, false)
        };
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &opts,
        )
        .await;
        assert_eq!(*transport.sleeps_ms.lock().unwrap(), vec![5000, 10000]);
        assert!(!out.incomplete);
        assert!(
            out.chunks
                .iter()
                .all(|c| c.report.final_model.as_deref() == Some("gemini-2.5-flash")),
            "the refused model stays in use"
        );
        assert_eq!(out.chunks[1].report.attempts, 3);
    }

    #[tokio::test]
    async fn transient_errors_pause_then_retry_and_hard_errors_step_the_ladder() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, n| {
            let (model_id, chunk_id, _) = request_meta(req).unwrap();
            match (chunk_id.as_str(), model_id.as_str(), n) {
                ("k000", "gemini-2.5-flash", 0) => Ok(error_response(429, "slow")),
                ("k002", "gemini-2.5-flash", _) => Ok(error_response(400, "bad request")),
                _ => Ok(oracle_answer(req, &b, &c)),
            }
        });
        let opts = ExtractOptions {
            concurrency: 1,
            ..options(false, false)
        };
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &opts,
        )
        .await;
        assert_eq!(*transport.sleeps_ms.lock().unwrap(), vec![2000]);
        assert_eq!(
            out.chunks[0].report.final_model.as_deref(),
            Some("gemini-2.5-flash")
        );
        assert_eq!(out.chunks[0].report.attempts, 2);
        assert_eq!(
            out.chunks[2].report.final_model.as_deref(),
            Some("claude-haiku-4-5")
        );
        assert_eq!(
            out.chunks[2].report.attempts, 2,
            "a 400 is not retried on the same model"
        );
        assert!(
            out.calls.iter().any(
                |c| c.status == Some(429) && matches!(c.outcome, CallOutcome::Transport { .. })
            )
        );
    }

    #[tokio::test]
    async fn truncation_is_retried_once_then_kept_with_a_flag() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let mut r = oracle_answer(req, &b, &c);
            r.body = r.body.replace(
                "\"finish_reason\":\"tool_calls\"",
                "\"finish_reason\":\"length\"",
            );
            Ok(r)
        });
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash"]),
            &options(false, false),
        )
        .await;
        assert!(
            out.chunks
                .iter()
                .all(|r| r.report.status == ChunkStatus::Ok)
        );
        assert!(out.chunks.iter().all(|r| r.report.attempts == 2));
        assert!(
            out.chunks
                .iter()
                .all(|r| r.report.flags == [Flag::Truncated])
        );
        assert!(out.calls.iter().all(|c| c.truncated));
    }

    #[tokio::test]
    async fn every_model_failing_marks_the_chunk_failed_and_the_run_incomplete() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let (_, chunk_id, _) = request_meta(req).unwrap();
            if chunk_id == "k003" {
                Err(TransportError::Other("boom".into()))
            } else {
                Ok(oracle_answer(req, &b, &c))
            }
        });
        let (out, events) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &options(false, false),
        )
        .await;
        assert_eq!(out.chunks[3].report.status, ChunkStatus::Failed);
        assert!(out.chunks[3].lowered.is_none());
        assert_eq!(out.chunks[3].report.attempts, 2);
        assert!(out.incomplete);
        assert_eq!(events.last().unwrap().failed, 1);
    }

    #[tokio::test]
    async fn cache_hits_cost_nothing_and_skip_the_transport() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| Ok(oracle_answer(req, &b, &c)));
        let cache = MemoryCache::default();
        let l = || ladder(&["gemini-2.5-flash"]);
        let (first, _) = drive(
            &transport,
            &cache,
            &book,
            &nav,
            &chunks,
            l(),
            &options(false, false),
        )
        .await;
        assert_eq!(transport.calls(), 4);
        assert_eq!(cache.len(), 4);
        let (second, events) = drive(
            &transport,
            &cache,
            &book,
            &nav,
            &chunks,
            l(),
            &options(false, false),
        )
        .await;
        assert_eq!(transport.calls(), 4, "no new transport calls");
        assert!(
            second
                .calls
                .iter()
                .all(|c| c.cached && c.cost_usd == Some(0.0) && c.usage.is_zero())
        );
        assert!(second.chunks.iter().all(|r| r.report.cached));
        assert_eq!(events.last().unwrap().cached, 4);
        assert_eq!(
            first
                .chunks
                .iter()
                .map(|r| r.lowered.clone())
                .collect::<Vec<_>>(),
            second
                .chunks
                .iter()
                .map(|r| r.lowered.clone())
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn flagged_chunks_get_a_second_opinion_from_the_next_model() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let (model_id, chunk_id, _) = request_meta(req).unwrap();
            if chunk_id == "k002" && model_id == "gemini-2.5-flash" {
                // Valid but suspicious: four quantity lines end up ignored.
                let chunk = c.iter().find(|c| c.id == "k002").unwrap();
                let n = chunk.lines();
                let ignored: Vec<usize> = (1..n).collect();
                return Ok(tool_response(
                    Route::CompatChat,
                    &json!({"items":[{"title":[0],"sections":[{"ingredients":[1]}]}],"ignored":ignored[1..]}),
                    Usage::default(),
                    false,
                ));
            }
            Ok(oracle_answer(req, &b, &c))
        });
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &options(true, false),
        )
        .await;
        assert_eq!(transport.calls_with_purpose("second_opinion"), 1);
        let k2 = &out.chunks[2];
        let opinion = k2.report.second_opinion.as_ref().unwrap();
        assert_eq!(opinion.model, "claude-haiku-4-5");
        assert_eq!(opinion.chosen, Chosen::Second);
        assert!(opinion.reason.contains("fewer flags"), "{}", opinion.reason);
        assert_eq!(k2.report.final_model.as_deref(), Some("claude-haiku-4-5"));
        assert!(k2.report.flags.is_empty());
        assert_eq!(k2.report.attempts, 2);
        let second_call = out
            .calls
            .iter()
            .find(|c| c.purpose == CallPurpose::SecondOpinion)
            .unwrap();
        assert_eq!(second_call.chunk_id, "k002");
    }

    #[tokio::test]
    async fn heavy_flagging_escalates_the_whole_book() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let (model_id, chunk_id, _) = request_meta(req).unwrap();
            // The first model returns thin stepless recipes for every chunk.
            if model_id == "gemini-2.5-flash" {
                let chunk = c.iter().find(|c| c.id == chunk_id).unwrap();
                let ignored: Vec<usize> = (2..chunk.lines()).collect();
                return Ok(tool_response(
                    Route::CompatChat,
                    &json!({"items":[{"title":[0],"sections":[{"ingredients":[1]}]}],"ignored":ignored}),
                    Usage::default(),
                    false,
                ));
            }
            Ok(oracle_answer(req, &b, &c))
        });
        // Second opinion off so escalation is what fixes it.
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &options(false, true),
        )
        .await;
        let esc = out.escalation.as_ref().unwrap();
        assert_eq!(
            (esc.from_model.as_str(), esc.to_model.as_str()),
            ("gemini-2.5-flash", "claude-haiku-4-5")
        );
        assert!(esc.flagged_fraction > ESCALATION_FLAG_FRACTION);
        assert_eq!(transport.calls_with_purpose("escalation"), 4);
        assert!(out.chunks.iter().all(|r| r.report.final_model.as_deref()
            == Some("claude-haiku-4-5")
            && r.report.flags.is_empty()));
        assert!(!out.incomplete);
        // With a single-model ladder there is nowhere to go.
        let c2 = chunks.clone();
        let transport = ScriptedTransport::new(move |req, _| {
            let (_, chunk_id, _) = request_meta(req).unwrap();
            let chunk = c2.iter().find(|c| c.id == chunk_id).unwrap();
            let ignored: Vec<usize> = (2..chunk.lines()).collect();
            Ok(tool_response(
                Route::CompatChat,
                &json!({"items":[{"title":[0],"sections":[{"ingredients":[1]}]}],"ignored":ignored}),
                Usage::default(),
                false,
            ))
        });
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash"]),
            &options(false, true),
        )
        .await;
        assert_eq!(out.escalation.as_ref().unwrap().to_model, "");
        assert!(
            !out.incomplete,
            "nowhere to escalate to is not a hole in the book: every chunk came back"
        );
    }

    /// Unlisted lines default to ignored in v2, so bare page furniture left
    /// out by the model emits neither soft flags nor whole-book escalation.
    #[tokio::test]
    async fn unassigned_lines_alone_do_not_escalate() {
        let mut html = String::new();
        for name in ["Apple Pie", "Bean Soup", "Corn Bread", "Duck Rice"] {
            html.push_str(&format!("<h2 class=\"t\">{name}</h2><p>10 minutes</p>"));
            for i in 0..5 {
                html.push_str(&format!(
                    "<p class=\"i\">{} cups ingredient {i} for {name}</p>",
                    i + 1
                ));
            }
            html.push_str(&format!("<p class=\"s\">Cook everything for {name} until done and serve it warm to the table.</p>"));
        }
        let doc = SpineDoc {
            index: 0,
            path: "c.xhtml".into(),
            xhtml: format!("<html><body>{html}</body></html>"),
        };
        let nav = Nav::default();
        let book = BookLines::build(&[doc], &nav);
        let chunks = make_chunks(
            &book,
            &ChunkOptions {
                budget: 200,
                slack: 400,
            },
        );
        assert_eq!(chunks.len(), 4, "{chunks:?}");
        // Every line claimed except the bare timing, which defaults to ignored
        // in v2 without triggering any flag or escalation.
        let transport = ScriptedTransport::new(move |_req, _| {
            Ok(tool_response(
                Route::CompatChat,
                &json!({"items":[{"title":[[0,0]],"sections":[{"ingredients":[[2,6]],"steps":[[7,7]]}]}]}),
                Usage::default(),
                false,
            ))
        });
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &options(false, true),
        )
        .await;
        assert!(out.chunks.iter().all(|r| r.report.flags.is_empty()));
        assert!(out.escalation.is_none());
        assert_eq!(transport.calls_with_purpose("escalation"), 0);
    }

    #[tokio::test]
    async fn cancellation_returns_what_settled() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let token = CancelToken::new();
        let t2 = token.clone();
        let hits = Arc::new(AtomicUsize::new(0));
        let h2 = hits.clone();
        let transport = ScriptedTransport::new(move |req, _| {
            if h2.fetch_add(1, Ordering::SeqCst) == 1 {
                t2.cancel();
                return Err(TransportError::Cancelled);
            }
            Ok(oracle_answer(req, &b, &c))
        });
        let opts = ExtractOptions {
            concurrency: 1,
            ..options(true, true)
        };
        let input = input(
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &opts,
        );
        let out = run(&input, &transport, &NoCache, &token, &mut |_| {}).await;
        assert!(out.cancelled && out.incomplete);
        assert_eq!(
            out.chunks
                .iter()
                .filter(|r| r.report.status == ChunkStatus::Ok)
                .count(),
            1
        );
        assert!(transport.calls() <= 2);
        assert!(out.escalation.is_none());
    }
    #[tokio::test]
    async fn allowance_failure_stops_before_any_retry_or_fallback() {
        struct Exhausted(std::sync::atomic::AtomicUsize);
        impl ModelExecutor for Exhausted {
            async fn execute(
                &self,
                _: crate::executor::ModelCall<'_>,
                _: &CancelToken,
            ) -> Result<crate::executor::Response, TransportError> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Err(TransportError::Allowance("test allowance exhausted".into()))
            }
            async fn sleep(&self, _: u64) {}
        }
        let (book, nav, chunks) = book();
        let mut options = options(true, true);
        options.concurrency = 1;
        let input = input(
            &book,
            &nav,
            &chunks,
            ladder(&["claude-cli/opus", "codex-cli/gpt-5.6-sol"]),
            &options,
        );
        let executor = Exhausted(std::sync::atomic::AtomicUsize::new(0));
        let cancel = CancelToken::new();
        let result = run(&input, &executor, &NoCache, &cancel, &mut |_| {}).await;
        assert_eq!(executor.0.load(Ordering::SeqCst), 1);
        assert!(result.cancelled);
        assert!(cancel.failure().unwrap().contains("allowance"));
    }

    #[tokio::test]
    async fn escalation_only_reruns_flagged_chunks_and_ignores_unrelated_higher_tier_chunk() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let (model_id, chunk_id, _) = request_meta(req).unwrap();
            // k000 is clean on tier 0.
            // k001 fails tier 0, settles clean on tier 1 (claude-haiku-4-5).
            // k002 and k003 are flagged on tier 0 (50% flagged > 25% threshold).
            if chunk_id == "k001" && model_id == "gemini-2.5-flash" {
                return Ok(error_response(400, "bad"));
            }
            if (chunk_id == "k002" || chunk_id == "k003") && model_id == "gemini-2.5-flash" {
                return Ok(tool_response(
                    Route::CompatChat,
                    &json!({"items":[{"title":[[0,0]],"sections":[{"ingredients":[[1,1]]}]}]}),
                    Usage::default(),
                    false,
                ));
            }
            Ok(oracle_answer(req, &b, &c))
        });
        // Second opinion off so k002 and k003 stay at tier 0 when escalation runs,
        // while k001 is already at tier 1 (the top of this 2-model ladder).
        let (out, _) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &options(false, true),
        )
        .await;
        let esc = out.escalation.as_ref().unwrap();
        assert_eq!(esc.to_model, "claude-haiku-4-5");
        let escalated_chunks: Vec<&str> = out
            .calls
            .iter()
            .filter(|c| c.purpose == CallPurpose::Escalation)
            .map(|c| c.chunk_id.as_str())
            .collect();
        assert_eq!(
            escalated_chunks.len(),
            2,
            "only flagged chunks k002 and k003 escalate (not clean k000/k001): {escalated_chunks:?}"
        );
        assert!(escalated_chunks.contains(&"k002"));
        assert!(escalated_chunks.contains(&"k003"));
        assert_eq!(
            out.chunks[0].report.final_model.as_deref(),
            Some("gemini-2.5-flash"),
            "clean k000 is never re-run"
        );
        assert_eq!(
            out.chunks[2].report.final_model.as_deref(),
            Some("claude-haiku-4-5")
        );
        assert_eq!(
            out.chunks[3].report.final_model.as_deref(),
            Some("claude-haiku-4-5")
        );
    }

    #[tokio::test]
    async fn timeout_does_not_sleep_after_final_attempt() {
        struct TimeoutExecutor {
            sleeps: AtomicUsize,
        }
        impl ModelExecutor for TimeoutExecutor {
            async fn execute(
                &self,
                _: crate::executor::ModelCall<'_>,
                _: &CancelToken,
            ) -> Result<crate::executor::Response, TransportError> {
                Err(TransportError::Timeout)
            }
            async fn sleep(&self, _: u64) {
                self.sleeps.fetch_add(1, Ordering::SeqCst);
            }
        }
        let (book, nav, chunks) = book();
        let single_chunk = vec![chunks[0].clone()];
        let opts = options(false, false);
        let inp = input(
            &book,
            &nav,
            &single_chunk,
            ladder(&["gemini-2.5-flash"]),
            &opts,
        );
        let executor = TimeoutExecutor {
            sleeps: AtomicUsize::new(0),
        };
        let out = run(&inp, &executor, &NoCache, &CancelToken::new(), &mut |_| {}).await;
        assert!(out.incomplete);
        assert_eq!(
            executor.sleeps.load(Ordering::SeqCst),
            ATTEMPTS_PER_MODEL - 1,
            "should sleep only between retries, not after the final attempt"
        );
    }

    #[tokio::test]
    async fn phase_3_second_opinion_skips_exhausted_models() {
        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| {
            let (model_id, chunk_id, _) = request_meta(req).unwrap();
            if chunk_id == "k000" && model_id == "gemini-2.5-flash" {
                // Force k000 onto tier 1 in Phase 1.
                return Ok(error_response(400, "bad"));
            }
            if model_id == "claude-haiku-4-5" {
                // Tier 1 is credit-exhausted during Phase 1.
                return Ok(error_response(402, "You have no credits remaining"));
            }
            if chunk_id == "k001" && model_id == "gemini-2.5-flash" {
                // Flagged on tier 0 (missing ingredients ignored).
                let chunk = c.iter().find(|c| c.id == chunk_id).unwrap();
                let ignored: Vec<usize> = (2..chunk.lines()).collect();
                return Ok(tool_response(
                    Route::CompatChat,
                    &json!({"items":[{"title":[0],"sections":[{"ingredients":[1]}]}],"ignored":ignored}),
                    Usage::default(),
                    false,
                ));
            }
            Ok(oracle_answer(req, &b, &c))
        });
        let (out, phases) = drive(
            &transport,
            &NoCache,
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &options(true, false),
        )
        .await;
        assert!(
            !phases.iter().any(|p| p.phase == Phase::SecondOpinion),
            "should not start Phase::SecondOpinion when tier 1 is already exhausted"
        );
        assert!(
            out.chunks[1].report.second_opinion.is_none(),
            "should not record misleading SecondOpinion for exhausted model"
        );
    }

    #[tokio::test]
    async fn cancellation_during_qa_gate_sets_cancelled_and_skips_phase_4() {
        use crate::decision::{
            DecisionTransport, ImageClass, ImageSummary, SectionClass, SectionSummary,
        };

        struct CancelOnQa;
        impl DecisionTransport for CancelOnQa {
            async fn classify_section(
                &self,
                _: &SectionSummary,
                _: &CancelToken,
            ) -> Result<SectionClass, TransportError> {
                Ok(SectionClass::SingleRecipe)
            }
            async fn classify_image(
                &self,
                _: &ImageSummary,
                _: &CancelToken,
            ) -> Result<ImageClass, TransportError> {
                Ok(ImageClass::FinishedDish)
            }
            async fn qa_chunk(
                &self,
                summary: &ChunkQaSummary,
                cancel: &CancelToken,
            ) -> Result<QaVerdict, TransportError> {
                if summary.chunk_index == 0 {
                    Ok(QaVerdict::Escalate)
                } else {
                    cancel.cancel();
                    Err(TransportError::Cancelled)
                }
            }
        }

        let (book, nav, chunks) = book();
        let (b, c) = (book.clone(), chunks.clone());
        let transport = ScriptedTransport::new(move |req, _| Ok(oracle_answer(req, &b, &c)));
        let opts = options(false, true);
        let inp = input(
            &book,
            &nav,
            &chunks,
            ladder(&["gemini-2.5-flash", "claude-haiku-4-5"]),
            &opts,
        );
        let cancel = CancelToken::new();
        let mut phases = Vec::new();
        let out = run_with_decision(
            &inp,
            &transport,
            Some(&CancelOnQa),
            &NoCache,
            &cancel,
            &mut |p| {
                if phases.last() != Some(&p.phase) {
                    phases.push(p.phase);
                }
            },
        )
        .await;
        assert!(out.cancelled);
        assert!(out.incomplete);
        assert!(out.escalation.is_none());
        assert!(!phases.contains(&Phase::Escalation));
        assert_eq!(transport.calls_with_purpose("escalation"), 0);
    }
}
