use std::process::Command;

fn food_cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_food-cli"))
}

#[test]
fn parse_ingredient_emits_json() {
    let output = food_cli()
        .args([
            "ingredient",
            "parse",
            "1 cup flour, sifted",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout should be JSON");
    assert_eq!(json["items"][0]["name"], "flour");
    assert_eq!(json["modifier"], "sifted");
    assert_eq!(json["quantity"]["kind"], "measured");
    assert!(json["quantity"]["value"]["equivalents"].is_array());
    assert!(
        !json["quantity"]["value"]["equivalents"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn parse_amount_success_json() {
    let output = food_cli()
        .args(["amount", "parse", "2 cups", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(json.is_array());
    assert_eq!(json[0]["unit"], "cup");
    assert_eq!(json[0]["value"], 2.0);
}

#[test]
fn parse_amount_invalid_exits_nonzero() {
    let output = food_cli()
        .args(["amount", "parse", "not an amount", "--format", "json"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(!output.stderr.is_empty());
}

#[test]
fn emit_corpus_row_fraction_and_modifier() {
    // A non-terminating fraction is emitted as the exact fraction string, keys
    // are in corpus order, and the modifier is carried through.
    let output = food_cli()
        .args([
            "ingredient",
            "parse",
            "2/3 cup chopped onion",
            "--emit-corpus-row",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let line = String::from_utf8(output.stdout).unwrap();
    let trimmed = line.trim();
    // The row must be valid JSON and carry the exact fraction string for ⅔.
    let row: serde_json::Value = serde_json::from_str(trimmed).expect("emitted row is JSON");
    assert_eq!(row["input"], "2/3 cup chopped onion");
    assert_eq!(row["name"], "onion");
    assert_eq!(row["modifier"], "chopped");
    assert_eq!(row["amounts"][0]["unit"], "cup");
    assert_eq!(row["amounts"][0]["value"], "2/3");
    // Exactly one line of output.
    assert_eq!(line.lines().count(), 1);
}

#[test]
fn emit_corpus_row_refuses_fallback() {
    // A line that falls back to a name-only parse must be refused (non-zero exit,
    // stderr message) so a garbage row can't be appended blindly.
    let output = food_cli()
        .args(["ingredient", "parse", "1+1 vitamins", "--emit-corpus-row"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "must not print a row on refusal");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("refusing to emit"),
        "stderr should explain the refusal"
    );
}

#[test]
fn scrape_epub_missing_path_exits_cleanly() {
    // A missing/unreadable EPUB path must produce a clean error + non-zero
    // exit, not a raw panic — the path is read (and can fail) before any
    // network call, so this is exercisable offline.
    let output = food_cli()
        .args([
            "cookbook",
            "inspect",
            "/tmp/does-not-exist-food-cli-test.epub",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains("panicked"),
        "must be a clean error, not a raw panic: {stderr}"
    );
    assert!(
        stderr.contains("No such file"),
        "stderr should explain the read failure"
    );
}

#[test]
fn emit_corpus_row_refuses_empty_name() {
    // A parse that keeps a digit (so it isn't a fallback and isn't low-
    // confidence) but leaves nothing for the name must still be refused —
    // an empty-name row would violate tests/accuracy.rs::never_empty_name.
    let output = food_cli()
        .args([
            "ingredient",
            "parse",
            "1 (5½-ounce) piece",
            "--emit-corpus-row",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty(), "must not print a row on refusal");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("empty name"),
        "stderr should explain the refusal"
    );
}

#[test]
fn validate_unit_valid_and_invalid() {
    let output = food_cli()
        .args(["amount", "validate", "cup"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "valid");

    let output = food_cli()
        .args(["amount", "validate", "banana"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "invalid");
}

#[test]
fn parse_lines_emits_jsonl_per_line() {
    let path = std::env::temp_dir().join(format!(
        "food-cli-parse-lines-test-{}.txt",
        std::process::id()
    ));
    std::fs::write(&path, "1 cup flour\n2 tbsp sugar\n").unwrap();

    let output = food_cli()
        .args([
            "ingredient",
            "batch",
            path.to_str().unwrap(),
            "--format",
            "jsonl",
        ])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&path);
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 2);
    for line in lines {
        let json: serde_json::Value = serde_json::from_str(line).expect("line should be JSON");
        assert!(json.get("name").is_some());
        assert!(json.get("amounts").is_some());
    }
}

#[test]
fn corpus_lint_report_stages_runs() {
    // The default corpus path resolves relative to the crate manifest, so a bare
    // `corpus lint --report-stages` produces the coverage report and exits 0.
    let output = food_cli()
        .args(["corpus", "lint", "--report-stages"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Pass-coverage report"));
    assert!(stdout.contains("normalize"));
    assert!(stdout.contains("recognize"));
    assert!(stdout.contains("refine"));
    assert!(stdout.contains("ZERO CORPUS COVERAGE"));
    // A known high-frequency refine pass must appear in the report.
    assert!(stdout.contains("extract_adjectives_from_name"));
}

#[test]
fn parse_rich_text_json() {
    let output = food_cli()
        .args([
            "text",
            "parse",
            "Add 2 cups flour and mix",
            "--ingredients",
            "flour",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let chunks = json.as_array().expect("rich text output is a chunk array");
    assert!(
        chunks
            .iter()
            .any(|c| c.get("kind") == Some(&serde_json::json!("Ing")))
    );
    assert!(
        chunks
            .iter()
            .any(|c| c.get("kind") == Some(&serde_json::json!("Measure")))
    );
}

#[test]
fn legacy_commands_are_removed() {
    for command in [
        "parse-ingredient",
        "parse-amount",
        "validate-unit",
        "parse-lines",
        "epub",
        "library",
        "scrape-epub",
        "scrape",
        "debug-epub",
        "scan-cookbooks",
        "corpus-table",
        "parse-rich-text",
    ] {
        let output = food_cli().arg(command).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(2),
            "expected exit 2 for legacy command {command:?}"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("unrecognized subcommand"),
            "expected unrecognized subcommand for {command:?}, got stderr: {stderr}"
        );
    }
}

#[test]
fn stdin_batch_preserves_order_and_reports_blank_and_review_lines() {
    use std::io::Write;
    use std::process::Stdio;
    let mut child = food_cli()
        .args(["ingredient", "batch", "-", "--format", "jsonl"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"1 cup flour\n\n1+1 vitamins\n2 tbsp sugar\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    let rows: Vec<serde_json::Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["line"], "1 cup flour");
    assert_eq!(rows[1]["error"], "empty ingredient line");
    assert!(rows[2]["error"].is_string());
    assert_eq!(rows[3]["line_number"], 4);
    assert_eq!(rows[3]["name"], "sugar");
}

#[test]
fn default_is_human_even_when_piped_and_trace_keeps_json_clean() {
    let output = food_cli()
        .args(["ingredient", "parse", "1 cup flour"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(serde_json::from_slice::<serde_json::Value>(&output.stdout).is_err());
    assert!(String::from_utf8_lossy(&output.stdout).contains("flour"));
    let output = food_cli()
        .args([
            "ingredient",
            "parse",
            "1 cup flour",
            "--format",
            "json",
            "--debug",
            "--explain",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["items"][0]["name"],
        "flour"
    );
    assert!(!output.stderr.is_empty());
    assert_eq!(
        food_cli()
            .args(["ingredient", "parse", "flour", "--format", "jsonl"])
            .output()
            .unwrap()
            .status
            .code(),
        Some(2)
    );
}

#[test]
fn corpus_table_write_failure_is_operational() {
    let output = food_cli()
        .args([
            "corpus",
            "table",
            "--out",
            "/nonexistent-food-cli-output-directory/table.html",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("failed to write"));
}

#[cfg(test)]
fn fixture_epub(name: &str, bytes: Vec<u8>) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("food-cli-cookbook-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.epub"));
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn cookbook_models_lists_the_catalog() {
    let output = food_cli()
        .args(["cookbook", "models", "--format", "json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let ids: Vec<&str> = json
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(ids.contains(&"gemini-2.5-flash"), "{ids:?}");
    assert!(json[0]["rates"]["input"].is_number());
}

#[test]
fn cookbook_inspect_reports_chunks_offline() {
    let path = fixture_epub("split", cookbook_fixtures::split_spine().unwrap());
    let output = food_cli()
        .args([
            "cookbook", "inspect", "--chunks", "--nav", "--format", "json",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["source"]["title"], "Nothing Special");
    assert!(!json["chunks"].as_array().unwrap().is_empty());
    assert_eq!(json["chunks"][0]["id"], "k000");
    assert!(json["nav"]["entries"].as_array().unwrap().len() >= 2);
    assert!(json["classification"]["classification"].is_string());

    let chunk = food_cli()
        .args(["cookbook", "inspect", "--chunk", "k000"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(chunk.status.success());
    let text = String::from_utf8_lossy(&chunk.stdout);
    assert!(text.contains("0: "), "{text}");
    assert!(text.contains("Tangy Roasted Mushrooms"), "{text}");

    let lines = food_cli()
        .args(["cookbook", "inspect", "--lines", "0..5", "--format", "json"])
        .arg(&path)
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&lines.stdout).unwrap();
    assert_eq!(json.as_array().unwrap().len(), 5);
    assert!(json[0]["id"].as_str().unwrap().contains('.'));

    let unknown = food_cli()
        .args(["cookbook", "inspect", "--chunk", "k999"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(unknown.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("no chunk k999"));
}

#[test]
fn cookbook_estimate_is_offline_and_bounded() {
    let path = fixture_epub("epub3", cookbook_fixtures::epub3_nav_pagebreaks().unwrap());
    let output = food_cli()
        .args([
            "cookbook",
            "estimate",
            "--no-cache",
            "--ladder",
            "gemini-2.5-flash,claude-haiku-4-5",
            "--format",
            "json",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(json["cost_usd_low"].as_f64().unwrap() <= json["cost_usd_high"].as_f64().unwrap());
    assert!(json["wall_ms_low"].as_u64().unwrap() <= json["wall_ms_high"].as_u64().unwrap());
    assert_eq!(json["ladder"][0], "gemini-2.5-flash");
    let bad = food_cli()
        .args(["cookbook", "estimate", "--ladder", "no-such-model"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(bad.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("no-such-model"));
}

/// Every row `--emit-corpus-row` produces must score exact against the parser
/// that produced it, or the documented authoring path writes failing rows
/// (it once emitted only the first alternate's name).
#[test]
fn emitted_corpus_rows_score_exact() {
    let mut emitted = 0;
    for input in ingredient_corpus::parse(ingredient_corpus::embedded()).inputs() {
        let out = food_cli()
            .args(["ingredient", "parse", &input, "--emit-corpus-row"])
            .output()
            .unwrap();
        if !out.status.success() {
            continue;
        }
        let row = String::from_utf8(out.stdout).unwrap();
        let corpus = ingredient_corpus::parse(&row);
        let parsed = corpus.rows().next().expect("emitted row loads");
        let scored = ingredient_corpus::score(parsed);
        let diffs: Vec<String> = scored
            .mismatches()
            .map(|d| format!("{}: got {}, want {}", d.field.as_str(), d.got, d.want))
            .collect();
        assert!(diffs.is_empty(), "{input:?} emitted {row}: {diffs:?}");
        emitted += 1;
    }
    assert!(emitted > 400, "only {emitted} rows emitted");
}

#[test]
fn cookbook_replay_honors_use_catalog() {
    let dir = std::env::temp_dir().join(format!(
        "food-cli-replay-use-catalog-test-{}",
        std::process::id()
    ));
    let _cleanup = std::mem::DropGuard::new(dir.clone(), |path| {
        let _ = std::fs::remove_dir_all(path);
    });
    let dump_dir = dir.join("my-dump");
    let runs_dir = dir.join("runs");
    std::fs::create_dir_all(&dump_dir).unwrap();
    std::fs::create_dir_all(&runs_dir).unwrap();

    let bytes = cookbook_fixtures::cookbook_epub().unwrap();
    let book_path = dump_dir.join("book.epub");
    std::fs::write(&book_path, &bytes).unwrap();

    let book = cookbook::Book::open(bytes, "my-dump").unwrap();
    let catalog_id = "test-catalog";
    let catalog_dir = dir.join("catalogs").join(&book.source().sha256);
    std::fs::create_dir_all(&catalog_dir).unwrap();
    let catalog = cookbook::catalog::Catalog {
        id: catalog_id.to_string(),
        contract: cookbook::catalog::CONTRACT.to_string(),
        source_sha: book.source().sha256.clone(),
        fingerprint: cookbook::catalog::fingerprint(&book),
        title: book.source().title.clone(),
        reader: "claude-cli/opus".to_string(),
        auditor: None,
        status: "complete".to_string(),
        error: None,
        updated_at: "2026-01-01T00:00:00Z".to_string(),
        windows: Vec::new(),
        entries: Vec::new(),
        concerns: Vec::new(),
    };
    std::fs::write(
        catalog_dir.join(format!("{catalog_id}.json")),
        serde_json::to_string_pretty(&catalog).unwrap(),
    )
    .unwrap();

    let out_with = dir.join("out-with-catalog.json");
    let with_catalog = food_cli()
        .env("COOKBOOK_RUNS_DIR", &runs_dir)
        .args(["cookbook", "replay", "--dump"])
        .arg(&dump_dir)
        .args(["--use-catalog", "--out"])
        .arg(&out_with)
        .args(["--format", "json"])
        .output()
        .unwrap();
    let stderr_with = String::from_utf8_lossy(&with_catalog.stderr);
    assert!(
        stderr_with.contains("catalog: test-catalog"),
        "expected replay --use-catalog to apply catalog, stderr: {stderr_with}"
    );
    let saved_with: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out_with).unwrap()).unwrap();
    assert_eq!(saved_with["report"]["catalog_id"], catalog_id);

    let out_without = dir.join("out-without-catalog.json");
    let without_catalog = food_cli()
        .env("COOKBOOK_RUNS_DIR", &runs_dir)
        .args(["cookbook", "replay", "--dump"])
        .arg(&dump_dir)
        .args(["--out"])
        .arg(&out_without)
        .args(["--format", "json"])
        .output()
        .unwrap();
    let stderr_without = String::from_utf8_lossy(&without_catalog.stderr);
    assert!(
        !stderr_without.contains("catalog:"),
        "did not expect catalog lookup without --use-catalog, stderr: {stderr_without}"
    );
    let saved_without: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out_without).unwrap()).unwrap();
    assert!(saved_without["report"]["catalog_id"].is_null());
}

#[test]
fn cookbook_catalog_max_books_applies_after_skipping_non_cookbooks() {
    let dir = std::env::temp_dir().join(format!(
        "food-cli-catalog-max-books-test-{}",
        std::process::id()
    ));
    let _cleanup = std::mem::DropGuard::new(dir.clone(), |path| {
        let _ = std::fs::remove_dir_all(path);
    });
    let library_dir = dir.join("library");
    let runs_dir = dir.join("runs");
    std::fs::create_dir_all(&library_dir).unwrap();
    std::fs::create_dir_all(&runs_dir).unwrap();

    let novel = cookbook_fixtures::EpubBuilder::new("Just a Novel")
        .author("Fiction Author")
        .subject("Fiction")
        .doc(
            "ch01.xhtml",
            "<html xmlns=\"http://www.w3.org/1999/xhtml\"><body>\
             <h1>Chapter One</h1>\
             <p>It was a quiet evening by the harbor and nobody mentioned food at all.</p>\
             <p>The rain tapped gently against the windowpane while the train departed.</p>\
             </body></html>",
        )
        .nav_entry("Chapter One", "ch01.xhtml", 1)
        .build()
        .unwrap();
    // Lexicographically first so it would consume `--max-books 1` if applied before filtering.
    std::fs::write(library_dir.join("00-novel.epub"), novel).unwrap();
    std::fs::write(
        library_dir.join("01-split.epub"),
        cookbook_fixtures::split_spine().unwrap(),
    )
    .unwrap();
    std::fs::write(
        library_dir.join("02-dessert.epub"),
        cookbook_fixtures::epub3_nav_pagebreaks().unwrap(),
    )
    .unwrap();

    let output = food_cli()
        .env("COOKBOOK_RUNS_DIR", &runs_dir)
        .args(["cookbook", "catalog"])
        .arg(&library_dir)
        .args(["--dry-run", "--max-books", "1", "--format", "json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let results: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let arr = results.as_array().expect("catalog --format json array");
    assert_eq!(
        arr.len(),
        1,
        "expected 1 cookbook after skipping novel: {arr:?}"
    );
    assert_eq!(arr[0]["book"]["title"], "Nothing Special");
}
