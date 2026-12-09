import { defineConfig } from "vitest/config";

// Oracle files drive the real Rust code through the WASM build, so they run
// apart from the UI suite (which needs no WASM): `*.oracle.ts`, in Node, after
// `oracle-wasm-setup.ts` has rebuilt `src/wasm/pkg` if any Rust source is newer.
export default defineConfig({
  test: {
    include: ["src/**/*.oracle.ts"],
    environment: "node",
    globalSetup: ["./src/oracles/oracle-wasm-setup.ts"],
  },
});
