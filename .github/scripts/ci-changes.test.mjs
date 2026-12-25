import assert from "node:assert/strict";
import test from "node:test";
import { affectedJobs, allTrue } from "./ci-changes.mjs";

test("docs-only changes only run build for doc_commands", () => {
  assert.deepEqual(affectedJobs(["README.md", "docs/parser-semantics.md"]), {
    lint: false,
    build: true,
    wasm: false,
    coverage: false,
    fuzz: false,
    bench: false,
    ui: false,
    desktop_macos: false,
  });
});

test("inert config changes skip all heavy jobs", () => {
  assert.deepEqual(affectedJobs([".github/renovate.json", ".claude/settings.json"]), {
    lint: false,
    build: false,
    wasm: false,
    coverage: false,
    fuzz: false,
    bench: false,
    ui: false,
    desktop_macos: false,
  });
});

test("ingredient-only changes skip macOS desktop", () => {
  assert.deepEqual(affectedJobs(["crates/ingredient/src/parser/vocab.rs"]), {
    lint: true,
    build: true,
    wasm: true,
    coverage: true,
    fuzz: true,
    bench: true,
    ui: true,
    desktop_macos: false,
  });
});

test("cookbook changes skip fuzz and bench but keep macOS desktop", () => {
  assert.deepEqual(affectedJobs(["crates/cookbook/src/assemble.rs"]), {
    lint: true,
    build: true,
    wasm: true,
    coverage: true,
    fuzz: false,
    bench: false,
    ui: true,
    desktop_macos: true,
  });
});

test("workbench frontend changes only run ui and macOS desktop", () => {
  assert.deepEqual(affectedJobs(["apps/workbench/src/App.tsx", "apps/workbench/e2e/web.spec.ts"]), {
    lint: false,
    build: false,
    wasm: false,
    coverage: false,
    fuzz: false,
    bench: false,
    ui: true,
    desktop_macos: true,
  });
});

test("cli-only changes only run lint and build", () => {
  assert.deepEqual(affectedJobs(["apps/cli/src/main.rs"]), {
    lint: true,
    build: true,
    wasm: false,
    coverage: false,
    fuzz: false,
    bench: false,
    ui: false,
    desktop_macos: false,
  });
});

test("root manifests, lockfiles, workflow, and unknown paths fail open", () => {
  assert.deepEqual(affectedJobs(["Cargo.lock"]), allTrue());
  assert.deepEqual(affectedJobs([".github/workflows/rust.yml"]), allTrue());
  assert.deepEqual(affectedJobs(["unknown-top-level-file.txt"]), allTrue());
  assert.deepEqual(affectedJobs([]), allTrue());
});
