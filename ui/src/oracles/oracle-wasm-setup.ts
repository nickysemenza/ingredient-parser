// Rebuild the WASM package the oracles load when any Rust source in the
// workspace is newer than it, so an oracle always judges the Rust on disk.
// `ORACLE_WASM_PROFILE=dev` builds the faster-to-compile debug package.
import { execFileSync } from "node:child_process";
import { existsSync, readdirSync, statSync } from "node:fs";
import { join, resolve } from "node:path";

const ui = resolve(import.meta.dirname, "../..");
const root = resolve(ui, "..");
const wasm = join(ui, "src/wasm/pkg/food_wasm_bg.wasm");

function newestSource(dir: string): number {
  let newest = 0;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "target" || entry.name === "node_modules" || entry.name.startsWith(".")) continue;
    const path = join(dir, entry.name);
    if (entry.isDirectory()) newest = Math.max(newest, newestSource(path));
    else if (entry.name.endsWith(".rs") || entry.name === "Cargo.toml") newest = Math.max(newest, statSync(path).mtimeMs);
  }
  return newest;
}

export default function setup(): void {
  const crates = readdirSync(root).filter((name) => existsSync(join(root, name, "Cargo.toml")));
  const newest = Math.max(statSync(join(root, "Cargo.lock")).mtimeMs, ...crates.map((c) => newestSource(join(root, c))));
  if (existsSync(wasm) && statSync(wasm).mtimeMs >= newest) return;
  const script = process.env.ORACLE_WASM_PROFILE === "dev" ? "wasm:dev" : "wasm";
  execFileSync("pnpm", ["run", script], { cwd: ui, stdio: "inherit" });
}
