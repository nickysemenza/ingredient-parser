//! Tree formatting for parse traces

use std::fmt::Write as _;

use super::stages::{GrammarOutcome, StageReport, StageRewrite};
use super::{TraceNode, TraceOutcome};

/// Format a trace node as a tree string for display
pub(super) fn format_tree(node: &TraceNode, colored: bool) -> String {
    let mut output = String::new();
    format_node(node, &mut output, "", true, colored);
    output
}

fn format_node(node: &TraceNode, output: &mut String, prefix: &str, is_last: bool, colored: bool) {
    let connector = if is_last { "└─ " } else { "├─ " };

    let outcome_symbol = match &node.outcome {
        TraceOutcome::Success { output_preview, .. } => {
            if colored {
                format!("\x1b[32m✓\x1b[0m → {output_preview}")
            } else {
                format!("✓ → {output_preview}")
            }
        }
        TraceOutcome::Failure { .. } => {
            if colored {
                "\x1b[31m✗\x1b[0m".to_string()
            } else {
                "✗".to_string()
            }
        }
        TraceOutcome::Incomplete => "...".to_string(),
    };

    if colored {
        output.push_str(&format!(
            "{}{}\x1b[1m{}\x1b[0m \"{}\" {}\n",
            prefix, connector, node.name, node.input, outcome_symbol
        ));
    } else {
        output.push_str(&format!(
            "{}{}{} \"{}\" {}\n",
            prefix, connector, node.name, node.input, outcome_symbol
        ));
    }

    let child_prefix = if is_last {
        format!("{prefix}   ")
    } else {
        format!("{prefix}│  ")
    };

    let child_count = node.children.len();
    for (idx, child) in node.children.iter().enumerate() {
        let is_last_child = idx == child_count - 1;
        format_node(child, output, &child_prefix, is_last_child, colored);
    }
}

// ---------------------------------------------------------------------------
// Compact stage view (`--explain`)
//
// The full tree is great for debugging the grammar but drowns the pipeline
// story in `alt()` backtracking. `format_stages` renders one line per pipeline
// stage — normalize → recognize → grammar → refine → result — and collapses the
// grammar's combinator subtree to a single summary line, so a corpus-fixer can
// see at a glance *which stage* mishandled a line (and therefore where a fix
// belongs). See the routing guide in `parser/mod.rs`.
//
// `stages.rs` records the `StageReport` directly during parsing; this module
// only renders it as text.
// ---------------------------------------------------------------------------

fn stage_label(label: &str, colored: bool) -> String {
    let padded = format!("{label:<11}");
    if colored {
        format!("\x1b[1m{padded}\x1b[0m")
    } else {
        padded
    }
}

fn ok_mark(colored: bool) -> &'static str {
    if colored { "\x1b[32m✓\x1b[0m" } else { "✓" }
}

fn fail_mark(colored: bool) -> &'static str {
    if colored { "\x1b[31m✗\x1b[0m" } else { "✗" }
}

fn write_stage_rewrites(
    out: &mut String,
    colored: bool,
    label: &str,
    items: &[StageRewrite],
    empty: Option<&str>,
    quote_after: bool,
) {
    if items.is_empty() {
        if let Some(msg) = empty {
            let _ = writeln!(out, "{}{msg}", stage_label(label, colored));
        }
        return;
    }
    for (idx, n) in items.iter().enumerate() {
        let row_label = if idx == 0 { label } else { "" };
        if quote_after {
            let _ = writeln!(
                out,
                "{}{}  \"{}\" → \"{}\"",
                stage_label(row_label, colored),
                n.name,
                n.before,
                n.after
            );
        } else {
            let _ = writeln!(
                out,
                "{}{}  \"{}\" → {}",
                stage_label(row_label, colored),
                n.name,
                n.before,
                n.after
            );
        }
    }
}

/// Render a stage report as a compact, stage-level text view for `--explain`.
pub(super) fn format_stages(report: &StageReport, colored: bool) -> String {
    let mut out = String::new();
    let write_line = |out: &mut String, label: &str, body: &str| {
        let _ = writeln!(out, "{}{body}", stage_label(label, colored));
    };

    write_line(&mut out, "input:", &format!("\"{}\"", report.input));
    write_stage_rewrites(
        &mut out,
        colored,
        "normalize:",
        &report.normalize,
        Some("(no rewrites fired)"),
        true,
    );

    if let Some(grammar) = &report.grammar {
        if !report.recognizers.is_empty() {
            let parts: Vec<String> = report
                .recognizers
                .iter()
                .map(|r| match &r.output {
                    Some(preview) => format!("{} {} → {preview}", r.name, ok_mark(colored)),
                    None => format!("{} {}", r.name, fail_mark(colored)),
                })
                .collect();
            let suffix = if report.recognizer_matched() {
                ""
            } else {
                "  → core parse"
            };
            write_line(
                &mut out,
                "recognize:",
                &format!("{}{suffix}", parts.join("  ")),
            );
        }
        let grammar_body = match grammar {
            GrammarOutcome::Parsed(p) => format!("name=\"{p}\""),
            GrammarOutcome::FellBack => "(no parse — fell back)".to_string(),
        };
        write_line(&mut out, "grammar:", &grammar_body);
    }

    // Segment clause classifications; absent when the grammar fell back.
    write_stage_rewrites(&mut out, colored, "segment:", &report.segment, None, false);
    write_stage_rewrites(
        &mut out,
        colored,
        "refine:",
        &report.refine,
        Some("(no passes changed it)"),
        false,
    );

    let result_preview = report
        .result_preview
        .as_deref()
        .unwrap_or("(name-only fallback)");
    write_line(&mut out, "result:", &format!("name=\"{result_preview}\""));

    out
}
