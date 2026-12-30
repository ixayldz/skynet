# ROADMAP — Phases and Tasks

Work strictly in order unless a task says it can run in parallel. Each task: **Read** (docs to load), **Do**,
**Done when** (acceptance criteria). FR/NFR ids refer to `01-PRD.md`.
After every task: `cargo fmt`, `cargo clippy -D warnings`, `cargo test` pass, `STATUS.md` updated, one commit.

---

## Phase 0 — Foundation (platform works, no model yet)

### T0.0 Environment check (human)
- **Do:** Install Rust via rustup (MSVC toolchain), Visual Studio Build Tools "Desktop development with C++",
  Git. Verify `cargo --version`, `rustc --version`.
- **Done when:** both commands print versions. (The human does this; the agent verifies and records versions in STATUS.)

### T0.1 Workspace scaffold + CI
- **Read:** `02-ARCHITECTURE.md` §2, `12-CODING-STANDARDS.md`.
- **Do:** Root `Cargo.toml` workspace with all crates from §2 as empty libs (lib.rs with a doc comment) and
  `apps/skynet-cli` binary (`skynet --version`). `[workspace.dependencies]` with the dependency list from
  `12-CODING-STANDARDS.md` §3 (only those needed now). `rust-toolchain.toml` (stable), `rustfmt.toml`, `.gitignore`,
  `clippy.toml`. GitHub Actions `.github/workflows/ci.yml` on `windows-latest`: fmt check, clippy, test.
  `git init` and first commit.
- **Done when:** `cargo build` and `cargo test` succeed; `skynet --version` prints `skynet 0.1.0`.

### T0.2 Core types
- **Read:** `03-ACTION-IR.md` §1–2, `02-ARCHITECTURE.md` §3.
- **Do:** In `skynet-core`: `ir.rs` (Action, Target, MouseButton, WaitCond, Key, ElRef, ObsId, Point, Rect,
  ActionEnvelope, ActionSource), `obs.rs` (Observation, UiNode, UiTree, Frame), `error.rs` (`thiserror`),
  `redact.rs` (+ tests), `clock.rs` (session clock), `traits.rs` (Perceiver, Actuator, Overlay, ModelAdapter stub),
  `fakes` module behind feature `fakes`. All types `Debug, Clone, PartialEq, Serialize, Deserialize` where sensible.
- **Done when:** unit tests for redact (OpenAI/Anthropic/Google-like keys scrubbed) and serde round-trips pass.

### T0.3 Config + paths + logging
- **Read:** `10-CONFIG.md` §1–3.
- **Do:** `skynet-core::config` (struct with defaults, TOML + env loading, validation with all errors listed),
  `paths` (directories crate, `SKYNET_HOME` override), `tracing` setup with file + stderr layers.
- **Done when:** tests: defaults load with no file; env override works; invalid value gives a readable error.

### T0.4 UIA snapshot
- **Read:** `05-WINDOWS-PLATFORM.md` §0, §2 (Thread, Snapshot), `03-ACTION-IR.md` §5.
- **Do:** `skynet-uia`: UIA thread, cache request, snapshot of foreground window into `UiTree`, password rule,
  pruning rules. `skynet-core::obs::render_observation(tree, opts) -> String` (pure, tested with a hand-built tree).
  CLI `skynet uia dump` (3 s countdown, then prints).
- **Done when:** unit tests for rendering (indentation, truncation, password `<hidden>`, collapse of single-child
  panes) pass; manual: `skynet uia dump` over Notepad prints the edit control with `[set,focus]`; snapshot of
  Notepad < 30 ms (print timing).

### T0.5 Input injection
- **Read:** `05-WINDOWS-PLATFORM.md` §3 (Keyboard, Mouse).
- **Do:** `skynet-input`: Unicode typing, chords, mouse move/click/scroll/drag with coordinate mapping (pure mapping
  function unit-tested for multi-monitor and negative origins), held-key tracking, `release_all`, `SKYNET_SIGNATURE`.
  CLI `skynet input type|keys|click`.
- **Done when:** mapping tests pass; manual: `skynet input type "Merhaba ğüşiöç İ\nikinci satır"` writes exactly that
  into Notepad with a Turkish and an English keyboard layout.

### T0.6 Guard: hooks + kill switch
- **Read:** `05-WINDOWS-PLATFORM.md` §4.
- **Do:** `skynet-guard`: hook thread, injected-vs-user classification (pure function, unit-tested), Esc×2 detector
  (pure state machine with injected clock, unit-tested), user-input events with tolerance, PTT key events, watchdog,
  `GuardStatus`. CLI `skynet guard test`.
- **Done when:** unit tests pass; manual: `skynet guard test` shows user events, ignores events injected by
  `skynet input`, prints KILL on Esc×2 within 1 s and not on two presses 1.5 s apart.

### T0.7 UIA element actions
- **Read:** `05-WINDOWS-PLATFORM.md` §2 (Element actions).
- **Do:** invoke/set/focus/toggle/expand/collapse/select/scroll with fallbacks and re-resolve (stale check).
  CLI `skynet act "<line>"` — for now parse only element ops with a tiny temporary parser OR wait for T1.1
  (prefer: implement T1.1 first if convenient; note it in STATUS).
- **Done when:** manual: in Notepad `skynet act "set e4 \"deneme\""` replaces the text without moving the mouse;
  Calculator: `invoke` on the "Seven"/"Yedi" button works.

### T0.8 Screen capture
- **Read:** `05-WINDOWS-PLATFORM.md` §1.
- **Do:** `skynet-capture`: WGC monitor + window capture, CPU downscale, JPEG encode, change detection thumbnail,
  `watch` publication, `WDA_EXCLUDEFROMCAPTURE` helper. CLI `skynet capture`.
- **Done when:** `skynet capture --out shot.jpg` writes a correct image; printed timing < 25 ms at 1080p (Phase 4
  will bring it < 15 ms); change-detection unit test on synthetic images passes.

### T0.9 Doctor
- **Read:** `10-CONFIG.md` §4.
- **Do:** `skynet doctor`: OS build, DPI awareness, hooks installable, UIA available, capture works, config valid,
  keys present (names only). Plain-language fixes.
- **Done when:** on a healthy machine all checks are green; with a broken config it explains the problem.

### T0.10 Fixture app
- **Read:** `11-TESTING-EVAL.md` §2.
- **Do:** `apps/fixture-app` with `eframe/egui` (AccessKit enabled): search field, Search button, result label,
  checkbox, dropdown, list with 20 items, a "Delete" button, a "Send" button, a password field.
- **Done when:** `skynet uia dump` over the fixture app shows all controls with names; the password field shows
  `<hidden>`.

**Phase 0 exit:** text typed and buttons invoked in Notepad/Calculator/fixture app via CLI; Esc×2 works; doctor green.

---

## Phase 1 — Brain (text tasks with any model)

### T1.1 Line grammar parser + splitter
- **Read:** `03-ACTION-IR.md` §3.
- **Do:** `skynet-ir`: `LineSplitter`, noise stripping, parser, serializer, `ParseError`. Property test round-trip
  (`proptest`). Fuzz-ish test: random chunk boundaries over a sample stream produce identical lines.
- **Done when:** all grammar examples parse; round-trip property holds; UTF-8 split inside `ğ` handled.

### T1.2 Incremental JSON `act` tool extractor
- **Read:** `03-ACTION-IR.md` §4.
- **Do:** streaming extractor that emits each completed string in `lines` array from argument deltas.
- **Done when:** tests with deltas split at every byte position produce the same lines.

### T1.3 Safety gate
- **Read:** `06-SAFETY.md` (all).
- **Do:** `skynet-safety`: `GatedAction` seal, evaluation order, hard rules, TOML rules + matcher, verdicts, audit log
  writer, default `policy.toml` creation. Risk hook as an async trait (heuristic impl returns `None`).
- **Done when:** all tests listed in `06-SAFETY.md` §8 that do not need the brain pass.

### T1.4 Executor + modes
- **Read:** `02-ARCHITECTURE.md` §6, `05-WINDOWS-PLATFORM.md` §3 (Background-mode pixel input, Open, UIPI).
- **Do:** `skynet-runtime::executor`: takes `GatedAction`, checks kill flag before every OS event, dispatches by mode,
  returns `ActionOutcome { Ok | Stale | Refused(reason) | Error(msg) | Simulated }`, `open` support, integrity check.
- **Done when:** unit tests with fake Actuator for mode routing; manual: Background `set`/`invoke` on fixture app work
  while another window is in front.

### T1.5 Settle detector
- **Read:** `07-BRAIN.md` §6.
- **Do:** pure settle logic over a stream of change events with injected clock (tested), wired to UIA events + capture
  change flag in runtime.
- **Done when:** tests for quiet/min/max behaviour pass; manual: after `invoke` on fixture Search, settle reports
  < 200 ms.

### T1.6 ModelAdapter trait + FakeAdapter + registry
- **Read:** `04-MODEL-ADAPTERS.md` §1–3, §4.5, §5.
- **Do:** trait, canonical types, provider string parser, capability registry with globs and overrides, FakeAdapter,
  vendor catalog `vendors.toml` (`04-MODEL-ADAPTERS.md` §1a: all vendors of the §1 table incl. DeepSeek, Z.ai GLM,
  MiniMax, Qwen; verify each base URL and curated model id in the official docs) and `skynet models [<vendor>]`.
- **Done when:** tests: provider string parsing (all table rows), registry matching, fake streams in random chunks;
  catalog loads, every vendor has exactly one recommended model, user override file replaces/extends vendors.

### T1.7 OpenAI-compatible adapter
- **Read:** `04-MODEL-ADAPTERS.md` §4.1, §5, §6. **Check current official docs.**
- **Do:** SSE client, tool mode + grammar mode, images, usage, retries, cancellation, error mapping, key redaction.
- **Done when:** tests against a local mock server (recorded SSE fixtures in `tests/fixtures/`); manual: works with
  Ollama (if installed) and OpenRouter.

### T1.8 Anthropic adapter
- **Read:** `04-MODEL-ADAPTERS.md` §4.2, §5, §6. **Check current official docs.**
- **Done when:** fixture tests for text + `input_json_delta` streams; cache_control placed per §6; manual smoke test.

### T1.9 Gemini adapter
- **Read:** `04-MODEL-ADAPTERS.md` §4.4. **Check current official docs.**
- **Done when:** fixture tests; manual smoke test.

### T1.10 OpenAI Responses adapter
- **Read:** `04-MODEL-ADAPTERS.md` §4.3. **Check current official docs.**
- **Done when:** fixture tests; manual smoke test.

### T1.11 Task state machine + planner loop
- **Read:** `07-BRAIN.md` §3–5, §7, §10.
- **Do:** pure state machine with effects; prompt builder (static prefix + observation); turn loop in runtime;
  loop guard; `ask` handling; verification with HeuristicDecider; limits.
- **Done when:** brain tests with FakeAdapter + fake Perceiver/Actuator cover: happy path, parse errors, stale element
  → replan, confirm cancel → replan, loop guard, ask, max turns, kill mid-stream.

### T1.12 Decider (model-based)
- **Read:** `04-MODEL-ADAPTERS.md` §7.
- **Do:** `ModelDecider` with strict JSON answers; risk score hooked into the gate (parallel); `IsGoalMet`.
- **Done when:** tests with FakeAdapter JSON answers; malformed JSON → falls back to heuristic.

### T1.13 `skynet run` + keys + replay
- **Read:** `10-CONFIG.md` §3–4, `11-TESTING-EVAL.md` §4.
- **Do:** CLI run (dry-run default, live needs confirmation prompt), `keys set/list` via keyring, runs JSONL with six
  clocks, `replay` table. Terminal confirmations (y/N with timeout) until the overlay exists.
- **Done when:** manual: `skynet run "Not Defteri'ni aç ve 'merhaba' yaz" --mode background` works with two different
  vendors.

### T1.14 Minimal overlay (target highlight + toast)
- **Read:** `09-UI.md` §1.
- **Do:** overlay window(s), `Target`, `Toast`, `Clear` only. Excluded from capture.
- **Done when:** highlight appears on the element before each action; it is not visible in `skynet capture` output.

### T1.15 Mini eval suite
- **Read:** `11-TESTING-EVAL.md` §3.
- **Do:** `skynet-eval` runner + 10 tasks on fixture app/Notepad/Calculator with automatic checks.
- **Done when:** `skynet eval --suite basic --planner <p>` prints success rate and latency table.

**Phase 1 exit:** 8/10 basic eval tasks pass with at least two vendors.

---

## Phase 2 — Voice

### T2.1 Mic capture (cpal, 16 kHz mono, ring buffer) — **Read:** `08-AUDIO.md` §1.
### T2.2 Silero VAD via `ort` — **Read:** `08-AUDIO.md` §2. Done when: unit test on WAV fixtures (speech/silence).
### T2.3 STT trait + OpenAI-compatible STT — **Read:** `08-AUDIO.md` §3. Done when: fixture WAV (TR + EN) transcribed via mock server test + manual.
### T2.4 Push-to-talk wiring — **Read:** `08-AUDIO.md` §5, `05-WINDOWS-PLATFORM.md` §4. Done when: hold Ctrl+Space, speak, release → task runs; Space is not typed into the app.
### T2.5 Windows TTS + `say` — **Read:** `08-AUDIO.md` §4. Done when: `say` speaks Turkish and English; cancel < 50 ms.
### T2.6 Barge-in — Done when: PTT down during TTS stops speech < 150 ms (FR-4).
### T2.7 Speculative start + warm — **Read:** `07-BRAIN.md` §8. Done when: runs JSONL shows observation ready before final transcript; measured voice-end → first action reported by `replay`.
### T2.8 Local Whisper STT (P1) — `whisper-rs`; model download instructions in doctor.

**Phase 2 exit:** voice tasks work end to end; p50 voice-end → first action < 900 ms with a cloud planner.

---

## Phase 3 — Interface

### T3.1 Overlay complete — companion states, confirm pill (interactive window), ink, mic indicator. **Read:** `09-UI.md` §1.
### T3.2 Confirm flow via overlay + voice yes/no — **Read:** `06-SAFETY.md` §4.
### T3.3 Guide mode end to end — "how do I…" → `say` + `point`/`circle`; gate denies acting ops.
### T3.4 Tauri app scaffold — tray, panel, commands/events. **Read:** `09-UI.md` §2.
### T3.5 Settings + keys + model test — vendor dropdown → model list from the catalog (recommended pre-selected,
live `/models` below) → region (if any) → key field → "Test"; writes `skynet.toml`, keys via keyring.
### T3.6 Onboarding (6 steps) + privacy screen.
### T3.7 History view with six clocks.
### T3.8 i18n TR/EN.

**Phase 3 exit:** a new user installs the dev build, completes onboarding, runs 5 voice tasks without the terminal.

---

## Phase 4 — Speed

### T4.1 Reflex grammar (TR + EN) — **Read:** `07-BRAIN.md` §2. Done when: NFR-1 measured < 15 ms p50.
### T4.2 Stable element numbering + tree diffs in observations — **Read:** `03-ACTION-IR.md` §5.
### T4.3 Image policy + Set-of-Marks — **Read:** `03-ACTION-IR.md` §5, `05-WINDOWS-PLATFORM.md` §1.
### T4.4 GPU downscale path — NFR-5 < 15 ms.
### T4.5 Prompt-cache layout verification — usage shows cached input tokens on turn ≥ 2 (Anthropic/OpenAI).
### T4.6 Recipes record/replay — **Read:** `07-BRAIN.md` §9.
### T4.7 Local ONNX decider (DirectML) — `skynet-local`; IsRequestComplete + IsGoalMet + PickElement.
### T4.8 Native computer-use tool translation (Anthropic first) — FR-33.
### T4.9 Latency regression check in CI with FakeAdapter (fixed delays) — fail CI if overhead grows > 20%.

**Phase 4 exit:** NFR-1..6 met and documented in `docs/BENCHMARKS.md`.

---

## Phase 5 — Product

### T5.1 MCP server (stdio + HTTP with token) — tools: observe, run_task, task_status, act, stop, set_mode.
### T5.2 MSIX packaging + code signing pipeline.
### T5.3 `uiAccess=true` build for elevated windows (signed, installed in Program Files).
### T5.4 WindowsAgentArena integration + report for ≥ 3 models — **Read:** `11-TESTING-EVAL.md` §3.
### T5.5 Live mode (realtime voice+screen) with OpenAI Realtime / Gemini Live — P2.
### T5.6 Website + docs + demo video.
### T5.7 MCP client (use MCP tools instead of GUI when available) — P2.

## Phase 6 — Windows desktop product

| Task | Read | Acceptance |
|---|---|---|
| T6.1 Desktop and tray | 09-UI, 06-SAFETY | Launch, review, cancel, hide and restore with the shared guarded runner |
| T6.2 Installation | RELEASE | Signed MSIX launches the panel and exposes the CLI |
| T6.3 Real applications | 11-TESTING-EVAL, 05-WINDOWS-PLATFORM | Check owned Windows fixtures and application-specific results |
| T6.4 Duplex | 08-AUDIO | Filter playback echo while preserving near-end speech and interruption |
| T6.5 Economy routing | 04-MODEL-ADAPTERS, 07-BRAIN | Choose compatible alternatives and respect explicit planner selection |
| T6.6 App commands | 05-WINDOWS-PLATFORM, 06-SAFETY | Scope shortcuts by app and foreground window through the safety gate |
| T6.7 Updates | RELEASE | Verify trusted identity and publish an HTTPS App Installer feed |
| T6.8 Routine editor | 09-UI, 07-BRAIN | Save ordered steps and invalidate trust after edits |
| T6.9 Scheduling | 09-UI, 06-SAFETY | Persist one-off and repeating tasks and request review before execution |
| T6.10 Preferences | 09-UI, 10-CONFIG | Persist language and safe mode choices across restarts |
| T6.11 Security maintenance | 06-SAFETY §6, RELEASE | Resolve dependency alerts, prevent saved credentials, and verify package contents |

## Phase 7 — Verifiable Windows tasks

The [Turkish competition plan](REKABET-PLANI.md) defines the benchmark, release gates and evidence to publish.

| Task | Read | Acceptance |
|---|---|---|
| T7.1 Local execution and independent checks | 06-SAFETY, 07-BRAIN §§7–9, 09-UI, 10-CONFIG, 11-TESTING-EVAL §3, RELEASE | Refuse unsupported model-free requests, verify new files and supported focus changes, reject unverified recovery and validate and compare matched suites offline |
| T7.2 Cross-app workflow | 05-WINDOWS-PLATFORM, 06-SAFETY, 11-TESTING-EVAL | Verify browser, spreadsheet and document outputs on disposable profiles, including interruption |
| T7.4 Safety gaps | 06-SAFETY §§1–3c | Ask for longer and capitalized Turkish names, keyboard sends, terminals and launchers, judge keys by the live focus, and keep one gate per MCP or live session |
| T7.5 Panel voice, Drive setting and errors | 09-UI, 08-AUDIO | Speak tasks from the panel, turn Drive mode on with an explanation, and show the actual reason of a failure |
| T7.6 Real application suite | 11-TESTING-EVAL §3 | Run 20–30 TR/EN tasks in installed programs with independent checks and publish the results |
| T7.7 Evidence for "done" | 05-WINDOWS-PLATFORM §3a, 07-BRAIN §7 | Refuse `done` when the files on disk contradict it, tell the user where a file went, and re-measure the application suite |
| T7.8 Spoken task end to end | 07-BRAIN §7, 08-AUDIO §5, 09-UI §1 | Answer questions and confirmations of a running task by voice, show the confirmation in the user's language, and try it with a real microphone |
| T7.9 New look and speech with the DeepSeek key | 09-UI §2, 08-AUDIO §3 | The panel and overlay share one dark look, the core shows the real state, all functions stay reachable, and `deepseek:asr` transcribes Turkish |
| T7.10 Natural conversation | 07-BRAIN §10 | A request can refer to the one before, questions and small talk get a spoken answer, and nothing from an earlier task counts as approval |
| T7.11 Hands-free conversation | 08-AUDIO §5, 06-SAFETY §4 | Chosen per session, speak and get an answer without a key, Skynet never hears itself, speech not meant for it is dropped, and a stranger's yes approves nothing |
| T7.12 Faster hands-free answers | 08-AUDIO §5, 07-BRAIN §8 | The text is ready measurably sooner after the last word than before on the same recording, a thinking pause still does not cut a sentence, and a cancelled draft is never shown or acted on |
| T7.13 Voice task changes | 08-AUDIO §5, 07-BRAIN §§7–10, 06-SAFETY §4 | Replace or interrupt a model wait in TR/EN, cancel stale output, reobserve the same window on return and reject stale approvals |
| T7.14 Reliable cell edits | 05-WINDOWS-PLATFORM, 07-BRAIN §7 | Refuse lossy multi-cell text before clicking and never retry after streamed action content |
| T7.15 Local control explanations | 05-WINDOWS-PLATFORM, 06-SAFETY, 09-UI | Explain a supported control on explicit F8 without opening its value, taking a screenshot or contacting a service |
| T7.16 Long task context | 04-MODEL-ADAPTERS §6, 07-BRAIN §10, 06-SAFETY §5 | Rebase the latest UI without losing action history, keep short cache prefixes and retry a smaller prompt only before output |
| T7.17 Local transcription preset | 08-AUDIO §3, 10-CONFIG | A saved loopback preset uses no key, proxy, redirect or cloud fallback |
| T7.18 Shareable history | 09-UI, 06-SAFETY | Copy a selected run's step order as Markdown without raw user or screen data |
| T7.19 Windows setup | RELEASE | Install and remove a per-user offline bundle with a Start shortcut and collision checks |
| T7.20 Push-to-talk preview | 07-BRAIN §8, 08-AUDIO | Opt in to one early speech preview, reject changed tasks and permit no draft effects |
| T7.21 Run timeline | 09-UI, 06-SAFETY | Show step timings and final verdict, export only safe labels and numbers as Markdown, JSON or HTML |
| T7.22 App guidance | 07-BRAIN, 06-SAFETY | Select fixed verification reminders by process and user request without treating screen text as instructions |
| T7.23 Client connections | 10-CONFIG, 06-SAFETY | Preview and register six host formats and run MCP without nested models or live access by default |
| T7.25 Live drawing trial | 05-WINDOWS-PLATFORM, 07-BRAIN | Draw a house in Paint with the pencil from one spoken-style request and report repeat runs |
| T7.26 Everyday trials | 07-BRAIN, 03-ACTION-IR | Repeat folder, desktop file, web search and GitHub requests, fix what fails and publish alpha.9 |
| T7.27 Free steering | 08-AUDIO, 07-BRAIN | Anything said during a task changes it without a fixed phrase, gives it up or becomes the next task |
| T7.28 Open windows and curves | 03-ACTION-IR, 05-WINDOWS-PLATFORM, 06-SAFETY | Go on in an open window only after a yes that shows its title, draw curves and closed shapes in one stroke |
| T7.29 Early step | 07-BRAIN, 08-AUDIO | With the opt-in, a known app opens or a page scrolls while the user still speaks, nothing else does |
| T7.3 Matched Windows trials | 08-AUDIO, 11-TESTING-EVAL, RELEASE | Report voice interruption, safety, time and costs with comparable coverage and repeat trials on Windows 10 and 11 |
