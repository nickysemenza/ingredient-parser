//! Every `food-cli` invocation written in the repository's Markdown, skills,
//! and Rust doc comments must name a real subcommand and real flags.
//!
//! Agent-facing docs drifted silently when the CLI was regrouped
//! (`parse-ingredient` → `ingredient parse`); this turns that drift into a
//! test failure that names the file and line.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(test)]
fn help(path: &[String], cache: &mut HashMap<Vec<String>, Option<String>>) -> Option<String> {
    cache
        .entry(path.to_vec())
        .or_insert_with(|| {
            let out = Command::new(env!("CARGO_BIN_EXE_food-cli"))
                .args(path)
                .arg("--help")
                .output()
                .unwrap();
            out.status
                .success()
                .then(|| String::from_utf8_lossy_owned(out.stdout))
        })
        .clone()
}

/// Subcommand names listed under a clap `Commands:` heading.
fn subcommands(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|l| !l.starts_with("Commands:"))
        .skip(1)
        .take_while(|l| l.starts_with("  "))
        .filter_map(|l| l.split_whitespace().next())
        .filter(|w| *w != "help")
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if path.is_dir() {
            if !matches!(
                name.as_str(),
                ".git" | "target" | "node_modules" | "dist" | "fuzz"
            ) {
                files(&path, out);
            }
        } else if name.ends_with(".md") || name.ends_with(".rs") {
            out.push(path);
        }
    }
}

/// Code text of a file: fenced blocks and inline code spans in Markdown, and
/// the same inside `//!` / `///` comments in Rust.
fn code_lines(path: &Path) -> Vec<(usize, String)> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let rust = path.extension().is_some_and(|e| e == "rs");
    let mut fenced = false;
    let mut out = Vec::new();
    for (i, raw) in text.lines().enumerate() {
        let line = if rust {
            let t = raw.trim_start();
            match t.strip_prefix("//!").or_else(|| t.strip_prefix("///")) {
                Some(rest) => rest.trim_start(),
                None => continue,
            }
        } else {
            raw.trim_start()
        };
        if line.starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced {
            out.push((i + 1, line.to_string()));
        } else {
            out.extend(
                line.split('`')
                    .skip(1)
                    .step_by(2)
                    .map(|s| (i + 1, s.to_string())),
            );
        }
    }
    out
}

/// Slice a shell command up to the first command separator or comment.
fn split_command(s: &str) -> &str {
    let end = s
        .find(['|', '>', '#', ';'])
        .into_iter()
        .chain(s.find("&&"))
        .min()
        .unwrap_or(s.len());
    &s[..end]
}

/// The argument tokens after `food-cli` (or `cargo run -p food-cli ... --`).
fn invocations(code: &str) -> Vec<Vec<String>> {
    let mut found = Vec::new();
    let mut rest = code;
    while let Some(at) = rest.find("food-cli") {
        let before = &rest[..at];
        let after = &rest[at + "food-cli".len()..];
        let is_cargo_pkg = matches!(before.split_whitespace().last(), Some("-p" | "--package"))
            || before.ends_with("--package=");
        let cmd_after = split_command(after);
        rest = &after[cmd_after.len()..];
        let tail = if is_cargo_pkg {
            match cmd_after.find(" -- ") {
                Some(i) => &cmd_after[i + 4..],
                None => {
                    if rest.starts_with('#') {
                        break;
                    }
                    continue;
                }
            }
        } else {
            cmd_after
        };
        let tokens: Vec<String> = tail
            .split_whitespace()
            .map(|t| {
                t.trim_matches(|c| matches!(c, '[' | ']' | '(' | ')' | ','))
                    .to_string()
            })
            .filter(|t| !t.is_empty())
            .collect();
        if !tokens.is_empty() {
            found.push(tokens);
        }
        if rest.starts_with('#') {
            break;
        }
    }
    found
}

fn is_word(t: &str) -> bool {
    !t.is_empty() && t.chars().all(|c| c.is_ascii_lowercase() || c == '-') && !t.starts_with('-')
}

#[test]
fn documented_food_cli_commands_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap();
    let readme = root.join("README.md");
    let mut paths = Vec::new();
    files(root, &mut paths);
    assert!(
        paths.contains(&readme),
        "{} is not the repository root",
        root.display()
    );
    let mut cache = HashMap::new();
    let mut failures = Vec::new();
    let mut checked = 0;
    let mut checked_readme = 0;

    for path in paths {
        for (line_no, code) in code_lines(&path) {
            for tokens in invocations(&code) {
                let mut command: Vec<String> = Vec::new();
                let mut text = help(&command, &mut cache).expect("food-cli --help");
                let mut iter = tokens.iter().peekable();
                while let Some(token) = iter.peek() {
                    if subcommands(&text).iter().any(|s| s == *token) {
                        command.push((*token).clone());
                        text = help(&command, &mut cache).unwrap_or_default();
                        iter.next();
                    } else {
                        break;
                    }
                }
                let at = format!("{}:{line_no}", path.strip_prefix(root).unwrap().display());
                let next = iter.peek().map(|t| t.as_str()).unwrap_or("");
                if !subcommands(&text).is_empty() && is_word(next) {
                    failures.push(format!(
                        "{at}: `food-cli {}` has no subcommand `{next}`",
                        command.join(" ")
                    ));
                    continue;
                }
                for flag in iter.filter(|t| t.starts_with("--") && t.len() > 2) {
                    let flag = flag.split('=').next().unwrap_or_default();
                    if !text.contains(flag) {
                        failures.push(format!(
                            "{at}: `food-cli {}` has no flag `{flag}`",
                            command.join(" ")
                        ));
                    }
                }
                checked += 1;
                checked_readme += usize::from(path == readme);
            }
        }
    }
    assert!(
        checked > checked_readme && checked_readme > 0,
        "found {checked} documented invocations, {checked_readme} in README.md; is the scanner broken?"
    );
    assert!(
        failures.is_empty(),
        "documented food-cli invocations are stale:\n{}",
        failures.join("\n")
    );
}

#[test]
fn invocations_handles_mixed_bare_and_cargo_forms_per_command() {
    assert_eq!(
        invocations("food-cli bogus && cargo run -p food-cli -- ingredient parse x"),
        vec![
            vec!["bogus".to_string()],
            vec![
                "ingredient".to_string(),
                "parse".to_string(),
                "x".to_string()
            ],
        ]
    );
    assert_eq!(
        invocations("cargo run -p food-cli -- ingredient parse x && food-cli bogus"),
        vec![
            vec![
                "ingredient".to_string(),
                "parse".to_string(),
                "x".to_string()
            ],
            vec!["bogus".to_string()],
        ]
    );
    assert_eq!(
        invocations("cargo test -p food-cli && food-cli cookbook models --format json"),
        vec![vec![
            "cookbook".to_string(),
            "models".to_string(),
            "--format".to_string(),
            "json".to_string(),
        ]]
    );
    assert_eq!(
        invocations("food-cli ingredient parse x | cargo run -p food-cli -- ingredient batch -"),
        vec![
            vec![
                "ingredient".to_string(),
                "parse".to_string(),
                "x".to_string()
            ],
            vec![
                "ingredient".to_string(),
                "batch".to_string(),
                "-".to_string()
            ],
        ]
    );
    assert_eq!(
        invocations("food-cli cookbook models # see food-cli bogus"),
        vec![vec!["cookbook".to_string(), "models".to_string()]]
    );
}
