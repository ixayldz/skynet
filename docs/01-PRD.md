# 01 — Product Requirements (PRD)

Requirement IDs are referenced by tasks in `ROADMAP.md`. Priority: **P0** = v1 blocker, **P1** = v1 should,
**P2** = later.

## 1. User stories

| ID | As a… | I want to… | So that… | Pri |
|---|---|---|---|---|
| US-1 | user | hold Ctrl+Space, speak a task, release | Skynet does it without me touching the mouse | P0 |
| US-2 | user | type a task into the panel | I can use it in a quiet office | P0 |
| US-3 | user | keep working in another app while Skynet acts (Background mode) | it does not steal my mouse | P0 |
| US-4 | user | press Esc twice to stop everything instantly | I am always in control | P0 |
| US-5 | user | be asked before Skynet sends, deletes, pays or types a password | nothing irreversible happens by surprise | P0 |
| US-6 | user | choose any model (cloud or local) and paste a key once | I am not locked to one vendor | P0 |
| US-7 | user | ask "how do I…?" and see Skynet point at the right button (Guide mode) | I learn without it acting | P1 |
| US-8 | user | see exactly what is sent to which provider | I can trust it with my screen | P0 |
| US-9 | user | limit Skynet to one app (Private mode) | other windows never leave my PC | P1 |
| US-10 | user | repeat a task I did before instantly ("do it again for Mehmet") | repeated work is fast and cheap | P1 |
| US-11 | user | interrupt Skynet while it is speaking or acting and correct it | it feels like a conversation | P1 |
| US-12 | developer | let Claude Code / Codex drive Windows through MCP | my agents can use GUIs | P1 |
| US-13 | user | review history of what Skynet did and why | I can audit it | P1 |
| US-14 | accessibility user | use Skynet fully by voice, with assistive pointer tolerance | I can use my PC without hands | P1 |
| US-15 | user | run fully offline with a local model | nothing leaves my PC | P1 |

## 2. Functional requirements

### Input & conversation
- **FR-1 (P0)** Text input via CLI (`skynet run "<task>"`) and the desktop panel.
- **FR-2 (P0)** Push-to-talk voice input: hold hotkey (default Ctrl+Space) → record → release → transcript.
- **FR-3 (P1)** Partial transcripts are processed while speaking; planning may start before release (`07-BRAIN.md` §8).
- **FR-4 (P1)** Barge-in: user speech stops Skynet's TTS within 150 ms.
- **FR-5 (P2)** Optional local wake word "Skynet".
- **FR-6 (P0)** Spoken and/or shown replies (`say` action). TTS can be turned off.
- **FR-7 (P0)** Turkish and English for STT, TTS, prompts, UI strings.

### Perception
- **FR-10 (P0)** Read the foreground window's UI Automation tree with caching and produce an `Observation` (`03-ACTION-IR.md` §4).
- **FR-11 (P0)** Capture screen frames (monitor or single window) via Windows.Graphics.Capture, downscale, encode JPEG.
- **FR-12 (P0)** Never read values of password fields.
- **FR-13 (P1)** Private mode: only the chosen app's windows are captured and read; everything else is masked.
- **FR-14 (P1)** Set-of-Marks images: element boxes with their `eN` ids drawn on the frame.
- **FR-15 (P1)** Tree diffs between turns instead of full trees.
- **FR-16 (P0)** Skynet's own overlay windows are excluded from capture.

### Action
- **FR-20 (P0)** Execute every `Action` in `03-ACTION-IR.md` §2.
- **FR-21 (P0)** Modes: Dry-run, Background (default in app), Drive, Guide (`02-ARCHITECTURE.md` §6).
- **FR-22 (P0)** Unicode text injection independent of keyboard layout.
- **FR-23 (P0)** Re-validate an element right before acting; refuse if it changed or disappeared.
- **FR-24 (P0)** Settle detection after each action, event driven, with timeout.
- **FR-25 (P1)** `open` an app, file, folder or URL without stealing focus in Background mode.

### Models
- **FR-30 (P0)** Provider string `vendor:model` selects a model. Vendors: `openai`, `anthropic`, `gemini`,
  `openrouter`, `ollama`, `lmstudio`, `vllm`, `llamacpp`, `openai-compatible`, `fake`.
- **FR-31 (P0)** Streaming; actions are parsed and dispatched line by line as they arrive.
- **FR-32 (P0)** Capability registry decides tool-call vs line-grammar, image support, max image size, caching.
- **FR-33 (P1)** Native computer-use tools (Anthropic, OpenAI, Gemini) translated to the Action IR.
- **FR-34 (P1)** Separate fast "decider" model for bounded questions (done? risky? for me?).
- **FR-35 (P1)** Local ONNX tier-1 models via DirectML.
- **FR-36 (P0)** Keys stored in Windows Credential Manager; never in files or logs.
- **FR-37 (P1)** Realtime/Live mode providers (OpenAI Realtime, Gemini Live) — P2 for v1.

### Brain
- **FR-40 (P0)** Planner loop with state machine (`07-BRAIN.md` §3), max turns, max actions, timeouts.
- **FR-41 (P0)** Verification: after `done`, the decider (or planner) confirms the goal is met.
- **FR-42 (P1)** Reflex tier: instant commands without a model (`07-BRAIN.md` §2).
- **FR-43 (P1)** Recipes: record successful runs, parameterize, replay with verification.
- **FR-44 (P0)** Loop guard: same action on same target 3× with no screen change → stop and ask the user.
- **FR-45 (P0)** `ask` action pauses and waits for the user's answer instead of looping.

### Safety
- **FR-50 (P0)** Policy engine: allow / confirm / deny per action, rules in TOML (`06-SAFETY.md`).
- **FR-51 (P0)** Esc×2 within 1 s stops everything and releases held keys/buttons, in every mode.
- **FR-52 (P0)** User input (not injected) pauses Drive mode immediately.
- **FR-53 (P0)** Confirmation UI with countdown, Cancel, Now. Default 10 s, default answer = cancel.
- **FR-54 (P0)** Deny rules and the kill switch cannot be disabled from the UI.
- **FR-55 (P0)** Local audit log of every action with verdict and reason.

### Interfaces
- **FR-60 (P0)** CLI `skynet` with subcommands (`10-CONFIG.md` §4).
- **FR-61 (P0)** Overlay: companion cursor, target highlight, confirmation pill, Guide-mode ink.
- **FR-62 (P1)** Desktop app (Tauri): tray, panel, settings, onboarding, privacy panel, history.
- **FR-63 (P1)** MCP server (stdio + localhost HTTP with token).
- **FR-64 (P2)** MCP client: use MCP tools instead of GUI when available.

## 3. Non-functional requirements

| ID | Requirement | Target |
|---|---|---|
| NFR-1 | Reflex command latency (input → OS event) | p50 < 15 ms |
| NFR-2 | Voice end → first action, cloud model | p50 < 700 ms, p95 < 1500 ms |
| NFR-3 | Voice end → first action, local model on GPU | p50 < 400 ms |
| NFR-4 | UIA snapshot of a typical window (≤ 300 nodes) | < 30 ms |
| NFR-5 | Capture + downscale + JPEG encode (1080p → 1280 wide) | < 15 ms |
| NFR-6 | Kill switch reaction (Esc×2 → all input stopped) | < 50 ms |
| NFR-7 | Idle resource use | < 1% CPU, < 150 MB RAM |
| NFR-8 | Crash safety | A panic in any worker releases all held keys/buttons |
| NFR-9 | Supported OS | Windows 10 2004 (build 19041)+ and Windows 11, x64 (ARM64 P2) |
| NFR-10 | Install | Single signed MSIX/EXE, no Python/Node runtime |
| NFR-11 | Privacy | No telemetry. Only the user-selected providers receive data |
| NFR-12 | Tests | All unit tests offline; CI on `windows-latest` |

## 4. Out of scope for v1
macOS/Linux, mobile, locked-screen operation, games, CAPTCHAs, automatic purchases without confirmation,
cloud sync of settings, multi-user accounts.
