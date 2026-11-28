# AGENTS.md

Electrobun 2.0.7 desktop app for macOS and Windows: Rust main process (`src/main.rs`) and an HTML/CSS/TypeScript webview UI (`src/mainview/`). Hutch is the package manager and task runner; scripts live in `hutch.config.ts`. Electrobun is not Electron; see `llms.txt`.

## Commands

- Install: `hutch run install`, then `hutch electrobun sync` (creates `.hutch/devkit`, which the Rust SDK path dependency needs)
- Run: `hutch run dev`
- Build: `hutch run build`
- Test: `cargo test --locked`
- Check everything (Biome, `tsc`, `cargo fmt --check`, `cargo clippy -D warnings`): `hutch run check`
- Windows type-check from a Mac (Windows code lives in `src/win/` and `#[cfg(windows)]` blocks): `cargo clippy --target x86_64-pc-windows-msvc --all-targets --locked -- -D warnings` (once: `rustup target add x86_64-pc-windows-msvc`)
- Auto-fix formatting and lint: `hutch run fix`

## Rules

- CI lives in `.github/workflows/ci.yml` and must stay green; run `hutch run check` and `cargo test --locked` before committing.
- Never commit with `--no-verify`.
