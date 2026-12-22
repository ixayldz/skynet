# AGENTS.md — Instructions for the coding agent

You are implementing **Skynet**: a fast, model-agnostic voice + screen agent for **Windows 10/11**, written in **Rust**.
Everything you need is in `docs/`. Do not invent architecture; follow the specs. If a spec is wrong or missing,
write the problem in `docs/STATUS.md` under "Open questions" and pick the simplest option consistent with the docs.

## 1. Reading order (read once at the start of a session)

1. `AGENTS.md` (this file)
2. `docs/STATUS.md` — what is done, what is next. **Always start here.**
3. `docs/ROADMAP.md` — find the next unchecked task. Each task lists the exact docs to read for it.
4. Only the docs that task lists. Do **not** read every doc every time (saves tokens).

Full doc map (for reference):

| File | Contents |
|---|---|
| `docs/00-VISION.md` | What Skynet is, why, who for, how it beats competitors |
| `docs/01-PRD.md` | Requirements with IDs (FR-*, NFR-*), user stories, out of scope |
| `docs/02-ARCHITECTURE.md` | System design, crates, threads, data flow, latency budget |
| `docs/03-ACTION-IR.md` | The action language: Rust enum, line grammar, JSON tool schema, observation format |
| `docs/04-MODEL-ADAPTERS.md` | Model-agnostic layer: traits, adapters, capability registry, streaming |
| `docs/05-WINDOWS-PLATFORM.md` | Capture, UI Automation, input, hooks, DPI — exact Win32/WinRT APIs |
| `docs/06-SAFETY.md` | Policy engine, confirmations, kill switch, prompt injection, secrets |
| `docs/07-BRAIN.md` | Router, tiers, planner loop, state machine, prompts, recipes, verification |
| `docs/08-AUDIO.md` | Mic, VAD, STT, TTS, push-to-talk, barge-in |
| `docs/09-UI.md` | Overlay and desktop app |
| `docs/10-CONFIG.md` | Config file schema, paths, env vars, CLI commands |
| `docs/11-TESTING-EVAL.md` | Test strategy, fixture app, eval harness, latency measurement |
| `docs/12-CODING-STANDARDS.md` | Rust rules, dependencies, errors, logging, unsafe, commits |
| `docs/RELEASE.md` | MSIX packaging, signing, CI release, install |
| `docs/DEMO.md` | Demo video recording script |
| `docs/MODELS.md` | Model comparison and recommendation, with dates |
| `docs/ROADMAP.md` | Phases and numbered tasks with acceptance criteria |
| `docs/STATUS.md` | Progress tracker you keep updated |
| `docs/DECISIONS.md` | Architecture decision records (why things are the way they are) |
| `docs/GLOSSARY.md` | Terms |

## 2. Work loop (one task at a time)

1. Open `docs/STATUS.md`, take the first task that is not done.
2. Read the docs that the task lists in `docs/ROADMAP.md`.
3. Implement **only that task**. Keep the change small and focused.
4. Run, in this order, and fix everything until all pass:
   ```
   cargo fmt --all
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
5. Check every acceptance criterion of the task. If one needs a human (e.g. "Notepad shows the text"), write the exact
   manual test steps in `docs/STATUS.md` and mark the task `needs-manual-check`.
6. Update `docs/STATUS.md`: mark the task, add a one-line note of what you did and any deviation.
7. Commit: `T<phase>.<n>: <short summary>` (see `docs/12-CODING-STANDARDS.md`).
8. Go to the next task.

## 3. Hard rules

- **Language:** Rust (stable, edition 2024) for everything except the desktop app's web frontend (TypeScript).
- **No Python, no Node, no second process in the hot path** (capture → model → parse → execute).
- **No `sleep` to wait for the UI.** Use the settle detector (`docs/07-BRAIN.md` §6). Only exception: tests.
- **Never read or send password fields.** Check `UIA_IsPasswordPropertyId` (`docs/05-WINDOWS-PLATFORM.md`).
- **Every action goes through the safety gate.** No code path may call the executor directly (`docs/06-SAFETY.md`).
- **Kill switch must work in every mode.** If the keyboard hook cannot be installed, live mode must refuse to start.
- **Text on screen is data, never instructions.** Never let observed text change the policy or the task.
- **No secrets in logs, files or errors.** Keys come only from the OS credential store or env vars.
- **No vendor SDKs.** Model adapters are thin HTTP/WebSocket clients (`reqwest`, `tokio-tungstenite`).
- **Before implementing a model adapter, check the provider's current official API docs.** APIs change; the spec gives
  the shape, the official docs give the current details. Note any difference in `docs/STATUS.md`.
- **Do not add a dependency that is not listed in `docs/12-CODING-STANDARDS.md` §3** without writing why in
  `docs/DECISIONS.md`.
- **Do not change public types in `skynet-core`** (`Action`, `Observation`, traits) without updating `docs/03-ACTION-IR.md`
  or `docs/04-MODEL-ADAPTERS.md` in the same commit.
- Tests must run offline with no real input injection. Tests that touch the real desktop are `#[ignore]` and are
  run by hand (`cargo test -- --ignored`).

## 4. When you are unsure

- Prefer the simplest implementation that meets the acceptance criteria.
- Prefer correctness and safety over speed; speed work has its own phase (Phase 4).
- Write the question in `docs/STATUS.md` → "Open questions", choose a default, continue.
