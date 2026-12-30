# 02 — Architecture

## 1. Principles
1. **One process, zero IPC in the hot path.** Capture → observation → model → parse → gate → execute all run inside
   `skynet.exe`. The desktop UI and CLI embed the same core library.
2. **Semantic first.** UI Automation elements (`eN` refs) before pixels. Images only when needed.
3. **Stream everything.** Model output is parsed line by line; each action runs as soon as its line is complete.
4. **Event driven.** No polling loops, no fixed sleeps. UIA events, capture frames and channels drive progress.
5. **Model agnostic.** Every model speaks to the core through the Action IR and the `ModelAdapter` trait.
6. **Safety is a gate, not a feature.** One gate, every action, every mode, every entry point (CLI, app, MCP, recipes).
7. **Platform code is isolated.** All `unsafe` Win32/COM code lives in `skynet-capture`, `skynet-uia`, `skynet-input`,
   `skynet-guard`, `skynet-overlay`, `skynet-audio`. Everything else is safe, testable Rust.

## 2. Workspace layout

```
skynet/
├─ Cargo.toml                 # [workspace], shared deps in [workspace.dependencies]
├─ crates/
│  ├─ skynet-core/            # types, Action IR, Observation, traits, config, errors, clock, event bus. NO Win32.
│  ├─ skynet-ir/              # line-grammar parser/serializer, JSON tool schema, streaming line splitter. NO Win32.
│  ├─ skynet-safety/          # policy engine, rules, verdicts, audit log. NO Win32.
│  ├─ skynet-models/          # ModelAdapter trait impls: openai, anthropic, gemini, openai-compatible, fake; registry
│  ├─ skynet-brain/           # router, reflex grammar, planner loop, state machine, recipes, prompts, verification
│  ├─ skynet-capture/         # Windows.Graphics.Capture, downscale, JPEG, masking, Set-of-Marks drawing
│  ├─ skynet-uia/             # UIA client thread, cache, snapshot, events, element actions, tree diff
│  ├─ skynet-input/           # SendInput, Unicode typing, coordinate mapping, open (ShellExecute)
│  ├─ skynet-guard/           # low-level hooks thread, kill switch, user-input detection, push-to-talk key
│  ├─ skynet-audio/           # mic capture, VAD, STT adapters, TTS adapters
│  ├─ skynet-local/           # ONNX Runtime (DirectML) tier-1 models   [Phase 4]
│  ├─ skynet-overlay/         # transparent click-through overlay window and renderer
│  ├─ skynet-mcp/             # MCP server (and later client)            [Phase 5]
│  ├─ skynet-runtime/         # wires everything: Session, Executor, worker threads, startup/shutdown
│  └─ skynet-eval/            # eval harness, task definitions, latency reports
├─ apps/
│  ├─ skynet-cli/             # binary `skynet` (clap)
│  ├─ skynet-desktop/         # Tauri 2 app (Rust backend + TS frontend)  [Phase 3]
│  └─ fixture-app/            # egui test app with known UI, exposes UIA via AccessKit
├─ eval/tasks/                # eval task files (TOML)
└─ docs/
```

### Dependency rules (enforced in review)
```
skynet-core  ←  everything
skynet-ir    ←  skynet-models, skynet-brain, skynet-runtime, skynet-mcp
skynet-safety←  skynet-brain, skynet-runtime
platform crates (capture, uia, input, guard, audio, overlay) depend ONLY on skynet-core
skynet-brain depends on core, ir, safety, models — NOT on platform crates (it uses traits from core)
skynet-runtime is the only crate that depends on both brain and platform crates
apps depend on skynet-runtime
```
This keeps the brain fully testable with fakes on any OS (`cargo test` works without a desktop).

## 3. Core traits (defined in `skynet-core`, implemented elsewhere)

```rust
// All traits used as `dyn` are declared with #[async_trait::async_trait] (see 12-CODING-STANDARDS.md).
pub trait Perceiver: Send + Sync {            // impl: skynet-uia + skynet-capture (runtime glues them)
    async fn observe(&self, req: ObserveRequest) -> Result<Observation>;
    fn subscribe_changes(&self) -> broadcast::Receiver<UiChange>;     // for settle detection
    async fn find_window(&self, name: &str) -> Result<(LiveFocus, usize), String>; // for `switch`; reads no content
    async fn live_focus(&self) -> Option<LiveFocus>;                  // foreground window + focused element, now
}
pub trait Actuator: Send + Sync {             // impl: skynet-input + skynet-uia element actions
    async fn execute(&self, action: &Action, ctx: &ExecContext) -> Result<ActionOutcome>;
    async fn release_all(&self);              // release held keys/buttons (kill switch, panic)
}
pub trait FileJournal: Send + Sync {          // impl: skynet-runtime; evidence for "saved" (07-BRAIN.md §7)
    fn reset(&self);
    fn changes(&self) -> Vec<FileChange>;     // names only, never contents
    fn complete(&self) -> bool;               // false: changes may be missing
    fn subscribe(&self) -> watch::Receiver<u64>;
    fn documents(&self, pid: u32) -> Vec<String>;                     // files the program was opened with
}
pub trait ModelAdapter: Send + Sync { /* see 04-MODEL-ADAPTERS.md */ }
pub trait Speech: Send + Sync { /* STT/TTS, see 08-AUDIO.md */ }
pub trait Overlay: Send + Sync {              // impl: skynet-overlay; fake for tests
    fn show(&self, cmd: OverlayCmd);
}
```
Fakes for every trait live in `skynet-core::fakes` (behind feature `fakes`) so brain tests run on CI without a desktop.

## 4. Threads and concurrency

| Thread | Owner crate | Why separate | Talks via |
|---|---|---|---|
| Tokio runtime (multi-thread) | runtime | async model I/O, brain, orchestration | — |
| **UIA thread** (COM MTA) | skynet-uia | UIA must run on its own COM apartment; event handlers call back on it | `mpsc` request/response + `broadcast` events |
| **Hook thread** (message loop, high priority) | skynet-guard | `WH_KEYBOARD_LL`/`WH_MOUSE_LL` need a message loop; callbacks must return in < 1 ms | `watch` kill flag + `broadcast` user-input events |
| **Capture thread** | skynet-capture | WGC frame-arrived callbacks + D3D11 device | `watch` latest frame (always newest, drops old) |
| **Overlay thread** (message loop) | skynet-overlay | window + rendering | `mpsc` OverlayCmd |
| **File threads** (one per local drive, only during a task) | skynet-runtime | waiting for change records blocks | shared list + `watch` counter |
| **Audio thread** | skynet-audio | real-time mic callback | ring buffer → `mpsc` chunks |

Rules:
- Never block the Tokio runtime with COM/Win32 calls; send a request to the owning thread.
- The kill flag is a `tokio::sync::watch<bool>` + an `AtomicBool` checked by the executor before **every** OS event.
- Latest frame uses `watch` (newest wins), never an unbounded queue.

## 5. Data flow (one task)

```
 user speech ──► audio thread ──► VAD/STT ──► transcript (partial/final)
                                                   │
                                                   ▼
                                          ┌──── ROUTER ────┐
                         reflex match? ◄──┤                ├──► planner needed
                              │           └────────────────┘          │
                              ▼                                       ▼
                       Action(s) from grammar           Observation (UIA snapshot [+ frame])
                              │                                       │
                              │                                ModelAdapter.stream()
                              │                                       │ tokens
                              │                              LineSplitter → IR parser
                              ▼                                       ▼
                         ┌──────────────── SAFETY GATE (allow/confirm/deny) ────────────────┐
                         └──────────────────────────────┬──────────────────────────────────┘
                                                        ▼
                                          Executor (mode: dry-run/background/drive/guide)
                                                        │
                                               OS / UIA / overlay
                                                        │
                                       settle detector (UIA events + frame diff)
                                                        │
                                          next turn / verify / done
```

## 6. Modes

| Mode | Element actions | Pixel actions | Pointer | On user input |
|---|---|---|---|---|
| **Dry-run** | shown on overlay only | shown on overlay only | untouched | current command stops |
| **Background** (app default) | UIA patterns on target element | `PostMessage` to target window if possible, else refused with reason | never moves | nothing (keep working elsewhere); Esc×2 still stops |
| **Drive** (opt-in) | UIA patterns, else real input | `SendInput` | moves | stop current command, release keys, pause |
| **Guide** | refused | refused | untouched | — ; only `point`, `say`, ink actions allowed |

CLI default is **Dry-run**; live modes need `--mode background|drive` and an interactive confirmation.

## 7. Three-tier brain (details in `07-BRAIN.md`)
- **Tier 0 Reflex** — deterministic grammar + recipes. No model. < 15 ms.
- **Tier 1 Decider** — bounded questions (done? risky? for me? which element?). Local ONNX model or a fast cloud model.
- **Tier 2 Planner** — any model; writes actions line by line.

## 8. Latency budget (target p50, cloud planner)

| Stage | Budget | Technique |
|---|---|---|
| End-of-speech detection | 150 ms | VAD + semantic endpoint |
| Observation ready | ~0 ms | built speculatively while user speaks |
| Network + first token | 300–450 ms | warm connection, prompt cache (static prefix first) |
| Parse first line | < 1 ms | streaming line splitter |
| Gate (rules) | < 1 ms | risk check runs in parallel |
| Execute (UIA invoke / SendInput) | 5–30 ms | element actions |
| **Total** | **~500–650 ms** | |

## 9. Observability
- `tracing` spans for every stage; each action records six timestamps: `observed`, `sent`, `first_token`,
  `parsed`, `dispatched`, `settled` (`11-TESTING-EVAL.md` §4).
- Per-session JSONL under `%LOCALAPPDATA%\Skynet\runs\` (owner-only ACL). Typed text is logged; frames are not.
- `skynet replay <file>` prints a latency table.

## 10. Failure handling
- Every worker thread is wrapped: on panic → set kill flag → `Actuator::release_all()` → report error to UI.
- Model errors: retry once on network error/5xx/429 with backoff (respect `retry-after`); then fail the task with a
  user-readable message. Never retry after an action was executed in the same turn without a new observation.
- UIA errors (`UIA_E_ELEMENTNOTAVAILABLE`, timeouts): re-snapshot once, then report to planner as an observation note.
