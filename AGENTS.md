# Project Instructions

CI enforces fmt, clippy (`-D warnings`, no unwrap/expect/panic), tests,
doctests, corpus shape, and that documented `food-cli` commands exist. Run
`cargo test` and `cargo clippy --all-targets -- -D warnings` before handing off.

Oracles in `ui/src/oracles/*.oracle.ts` check parser and scaling laws
against the WASM build. Run `pnpm --filter @ingredient-parser/ui test:oracle`
(set `ORACLE_SEED` to replay a failure) after changing parsing, units, or
scaling.
