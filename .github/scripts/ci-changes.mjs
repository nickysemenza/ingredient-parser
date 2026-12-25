// Maps changed files on pull requests to the CI jobs they can affect.
// Pushes to main and unrecognized paths fail open (every job runs).
import { execFileSync } from "node:child_process";
import fs from "node:fs";

export const ALL_GATES = [
  "lint",
  "build",
  "wasm",
  "coverage",
  "fuzz",
  "bench",
  "ui",
  "desktop_macos",
];

const INERT = [
  /^\.(claude|vscode|impeccable)\//,
  /^\.github\/(renovate\.json|workflows\/(claude|claude-review|mutants|preview-cleanup)\.yml)$/,
  /^(\.gitignore|\.gitattributes|\.env\.example|\.pre-commit-config\.yaml|LICENSE|deny\.toml)$/,
  /^\.cargo\/mutants\.toml$/,
];

const RULES = [
  // `apps/cli/tests/doc_commands.rs` scans every `.md` file for `food-cli`
  // invocations, so Markdown edits still run `build` while skipping heavier jobs.
  [/\.md$/i, ["build"]],
  [/^crates\/ingredient\//, ["lint", "build", "wasm", "coverage", "fuzz", "bench", "ui"]],
  [/^support\/ingredient-corpus\//, ["lint", "build", "wasm", "coverage", "bench", "ui"]],
  [/^crates\/recipe\//, ["lint", "build", "wasm", "coverage", "fuzz", "ui"]],
  [/^crates\/recipe-scraper\//, ["lint", "build", "wasm", "coverage", "fuzz", "ui"]],
  [/^crates\/cookbook\//, ["lint", "build", "wasm", "coverage", "ui", "desktop_macos"]],
  [/^support\/cookbook-fixtures\//, ["lint", "build", "wasm", "coverage", "ui", "desktop_macos"]],
  [/^apps\/cli\//, ["lint", "build"]],
  [/^apps\/workbench\/core\//, ["lint", "build", "wasm", "coverage", "ui", "desktop_macos"]],
  [/^apps\/workbench\/wasm\//, ["lint", "wasm", "ui", "desktop_macos"]],
  [/^apps\/workbench\/src-tauri\//, ["lint", "build", "ui", "desktop_macos"]],
  [/^apps\/workbench\//, ["ui", "desktop_macos"]],
];

export function allTrue() {
  return Object.fromEntries(ALL_GATES.map((gate) => [gate, true]));
}

export function affectedJobs(files) {
  if (!Array.isArray(files) || files.length === 0) {
    return allTrue();
  }
  const gates = Object.fromEntries(ALL_GATES.map((gate) => [gate, false]));
  for (const raw of files) {
    const file = raw.replace(/^\.?\//, "");
    if (!file) continue;
    if (INERT.some((pattern) => pattern.test(file))) continue;
    const match = RULES.find(([pattern]) => pattern.test(file));
    if (!match) {
      return allTrue();
    }
    for (const gate of match[1]) {
      gates[gate] = true;
    }
  }
  return gates;
}

function changedFilesFromGit() {
  // On pull_request events, actions/checkout with fetch-depth: 2 checks out the
  // merge commit HEAD where HEAD^1 is the base branch and HEAD^2 is the PR head.
  try {
    execFileSync("git", ["rev-parse", "--verify", "HEAD^2"], { stdio: "ignore" });
    const out = execFileSync("git", ["diff", "--name-only", "HEAD^1", "HEAD^2"], {
      encoding: "utf8",
    });
    return out.split("\n").map((s) => s.trim()).filter(Boolean);
  } catch {
    return null;
  }
}

function main() {
  const event = process.env.GITHUB_EVENT_NAME ?? "";
  let gates;
  if (event !== "pull_request") {
    gates = allTrue();
  } else {
    const files = changedFilesFromGit();
    gates = files ? affectedJobs(files) : allTrue();
    console.log("Changed files:", files ?? "(diff unavailable; failing open)");
  }
  console.log("Affected jobs:", gates);
  const outputPath = process.env.GITHUB_OUTPUT;
  if (outputPath) {
    const lines = ALL_GATES.map((gate) => `${gate}=${gates[gate]}`).join("\n") + "\n";
    fs.appendFileSync(outputPath, lines);
  }
}

if (import.meta.url === `file://${process.argv[1]}`) {
  main();
}
