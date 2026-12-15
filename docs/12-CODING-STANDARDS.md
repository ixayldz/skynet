# 12 — Coding Standards

## 1. Rust
- Stable toolchain, edition 2024, `rust-toolchain.toml` pins `stable` + components `rustfmt`, `clippy`.
- `cargo clippy --workspace --all-targets -- -D warnings` must pass. Add `#![warn(clippy::pedantic)]` only in
  `jarvis-core`, `jarvis-ir`, `jarvis-safety`, `jarvis-brain` (pure crates), with targeted `allow`s.
- Errors: `thiserror` enums in libraries; `anyhow` only in binaries (`apps/*`). Error messages are lowercase,
  user-meaningful, never contain secrets.
- No `unwrap()`/`expect()` outside tests, except for invariants with a comment `// invariant: …`.
- `unsafe` only in platform crates. Every `unsafe` block has a `// SAFETY:` comment. Wrap Win32 handles in RAII types
  (`Drop` closes them).
- Async: `tokio` multi-thread runtime. Traits used as `dyn` use `async-trait`. Never hold a lock across `.await`.
  Never call blocking Win32/COM on the runtime — send to the owning thread.
- Channels: `tokio::sync::{mpsc, oneshot, watch, broadcast}`. Bounded channels everywhere except the kill `watch`.
- Logging: `tracing` with structured fields; `info` for task lifecycle, `debug` for per-action, `trace` for per-frame.
  Never log key values, frame bytes, or password-field content.
- Public items in `jarvis-core` have doc comments.
- Keep files < 600 lines; split by responsibility.
- Names: crates `jarvis-*`, modules snake_case, types CamelCase, no abbreviations except `obs`, `el`, `ir`, `uia`.

## 2. Testing
- Every pure function with branches has unit tests. Bug fix → regression test first.
- Platform tests `#[ignore]` with a doc comment describing the manual setup.
- Snapshot-style tests for observation rendering use inline expected strings (no extra crates needed).

## 3. Approved dependencies (use latest stable versions at T0.1; Cargo.lock pins them)
| Purpose | Crate |
|---|---|
| Windows APIs | `windows` (and `windows-core`) |
| Async | `tokio` (rt-multi-thread, macros, sync, time, fs, process), `tokio-util` (CancellationToken), `futures`, `async-trait` |
| HTTP / SSE / WS | `reqwest` (rustls-tls, json, stream, http2; no default features), `eventsource-stream`, `tokio-tungstenite` (rustls) |
| Serde | `serde`, `serde_json`, `toml` |
| Config / paths | `figment` (toml, env), `directories` |
| Errors / logs | `thiserror`, `anyhow`, `tracing`, `tracing-subscriber`, `tracing-appender` |
| CLI | `clap` (derive) |
| Images | `image` (jpeg, png only), `fast_image_resize`; optional `turbojpeg` (decide by benchmark, record in DECISIONS) |
| Overlay drawing | `tiny-skia`, `fontdue` |
| Regex / text | `regex`, `unicode-normalization` |
| Secrets | `keyring` (windows-native) |
| Audio | `cpal`, `rubato`, `hound` (WAV) |
| ML | `ort` (ONNX Runtime, DirectML EP) — Phase 2/4 |
| STT local | `whisper-rs` — Phase 2 (P1) |
| Bytes / misc | `bytes`, `parking_lot`, `once_cell` (or std `LazyLock`), `uuid`, `time` |
| Tests | `proptest`, `wiremock` (or `axum` mock), `tempfile` |
| Fixture app | `eframe` / `egui` (with accesskit) |
| Desktop app | `tauri` v2 + plugins as needed |
| MCP | `rmcp` (official Rust MCP SDK) — Phase 5 |
Anything else → add a short entry to `DECISIONS.md` first.

## 4. Git
- Branch `main`; one commit per task: `T1.3: safety gate with default rules`.
- Never commit secrets, `target/`, local models, or runs/audit logs.
- `CHANGELOG.md` updated at the end of each phase.
