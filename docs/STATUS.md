# STATUS — Progress tracker

The coding agent updates this file after **every** task. Legend: `[ ]` todo · `[~]` in progress ·
`[x]` done · `[m]` needs manual check (steps written below) · `[!]` blocked (reason below).

**Current phase:** 0 · **Next task:** T0.9

## Environment
- Rust: rustc 1.100.1, cargo 1.100.1, rustup 1.29.3, toolchain stable-x86_64-pc-windows-msvc
- Windows build: Windows 10 Home 22H2, build 19045 (meets NFR-9 minimum 19041)
- Build tools: VS 2022 Build Tools (VC tools x64), Windows SDK 10.0.26100.0
- `windows` crate at time of check: 0.101.0
- GPU: NVIDIA GeForce GTX 1060 (DirectML capable)

## Phase 0 — Foundation
- [x] T0.0 Environment check (human)
- [x] T0.1 Workspace scaffold + CI
- [x] T0.2 Core types
- [x] T0.3 Config + paths + logging
- [m] T0.4 UIA snapshot
- [m] T0.5 Input injection
- [m] T0.6 Guard: hooks + kill switch
- [m] T0.7 UIA element actions
- [x] T0.8 Screen capture
- [ ] T0.9 Doctor
- [ ] T0.10 Fixture app

## Phase 1 — Brain
- [x] T1.1 Line grammar parser + splitter (done ahead of T0.7 to parse `jarvis act` lines)
- [ ] T1.2 Incremental JSON act extractor
- [ ] T1.3 Safety gate
- [ ] T1.4 Executor + modes
- [ ] T1.5 Settle detector
- [ ] T1.6 ModelAdapter trait + FakeAdapter + registry
- [ ] T1.7 OpenAI-compatible adapter
- [ ] T1.8 Anthropic adapter
- [ ] T1.9 Gemini adapter
- [ ] T1.10 OpenAI Responses adapter
- [ ] T1.11 Task state machine + planner loop
- [ ] T1.12 Decider (model-based)
- [ ] T1.13 jarvis run + keys + replay
- [ ] T1.14 Minimal overlay
- [ ] T1.15 Mini eval suite

## Phase 2 — Voice
- [ ] T2.1 Mic capture
- [ ] T2.2 Silero VAD
- [ ] T2.3 STT trait + OpenAI-compatible STT
- [ ] T2.4 Push-to-talk wiring
- [ ] T2.5 Windows TTS + say
- [ ] T2.6 Barge-in
- [ ] T2.7 Speculative start + warm
- [ ] T2.8 Local Whisper STT

## Phase 3 — Interface
- [ ] T3.1 Overlay complete
- [ ] T3.2 Confirm flow via overlay + voice
- [ ] T3.3 Guide mode end to end
- [ ] T3.4 Tauri app scaffold
- [ ] T3.5 Settings + keys + model test
- [ ] T3.6 Onboarding + privacy screen
- [ ] T3.7 History view
- [ ] T3.8 i18n TR/EN

## Phase 4 — Speed
- [ ] T4.1 Reflex grammar
- [ ] T4.2 Stable numbering + tree diffs
- [ ] T4.3 Image policy + Set-of-Marks
- [ ] T4.4 GPU downscale
- [ ] T4.5 Prompt-cache verification
- [ ] T4.6 Recipes
- [ ] T4.7 Local ONNX decider
- [ ] T4.8 Native computer-use translation
- [ ] T4.9 Latency regression in CI

## Phase 5 — Product
- [ ] T5.1 MCP server
- [ ] T5.2 MSIX + signing
- [ ] T5.3 uiAccess build
- [ ] T5.4 WindowsAgentArena report
- [ ] T5.5 Live mode
- [ ] T5.6 Website + docs + demo
- [ ] T5.7 MCP client

## Task notes
<!-- One line per finished task: T0.1 — what was done, deviations, follow-ups. -->
- T0.0 — Toolchain verified 2026-12-15: a test binary using `windows` 0.101 (GetForegroundWindow, COM init, CUIAutomation8 → ElementFromHandle → CurrentName) built and ran correctly.
- T0.1 — 15 empty crates under `crates/` + `apps/jarvis-cli` (`jarvis --version` → `jarvis 0.1.0`); `rust-toolchain.toml`, `rustfmt.toml`, `clippy.toml`, `.gitignore`, CI workflow on `windows-latest`; `git init -b main`.
- T0.2 — `jarvis-core`: `ir` (all 31 `Action` ops, `ElRef`, `Key`, `Target`, `WaitCond`, `ActionEnvelope`, `ActionSource`, `ActionOutcome`), `obs` (`UiTree`, `UiNode`, `Pattern`, `Frame`, `FrameGeometry`, `Observation`), `mode`, `error` (`CoreError`), `redact`, `clock` (`Clock`, `SystemClock`, `ManualClock`, `SessionClock`), `traits` (`Perceiver`, `Actuator`, `Overlay`, `ModelAdapter` stub + `ObserveRequest`/`ExecContext`/`OverlayCmd`/`UiChange`), `fakes` behind feature `fakes`. Timestamps (`received_at`, `captured_at`, `created_at`, `at`) are skipped by serde and ignored in `PartialEq`. `serde_json` is not a regular dep of `jarvis-core` (only dev).

- T0.3 — `jarvis-core`: `config` (typed `Config` with every `jarvis.toml` key and defaults, TOML loading via `figment::providers::Toml`, `JARVIS_<SECTION>_<KEY>` env overrides, validation collecting all errors as `ConfigError::Invalid`), `paths` (`Paths`, `JARVIS_HOME` override, `directories` crate), `logging` (`init_logging` with stderr + daily-rotated file layer keeping 7 files, `parse_level`, `LoggingGuard`). Env overrides are applied with an explicit key→env-name map instead of figment's `Env` provider because keys contain underscores (`JARVIS_PERCEPTION_PRIVATE_MODE`) and single-underscore splitting cannot tell section from key. `directories` 6 `ProjectDirs::config_dir()/data_local_dir()` append `config`/`data` on Windows, so `Paths` combines `BaseDirs` with `ProjectDirs::from("", "", "Jarvis").project_path()` to match the `%APPDATA%\Jarvis` / `%LOCALAPPDATA%\Jarvis` table.

- T0.4 — `jarvis-core::obs::render` (`render_observation`/`RenderOptions`: header, `screen`/`no frame`, 1-space indentation from tree depth, `value` capped at 200 chars with escapes, password always `value=<hidden>`, canonical `[patterns]`, `@ x,y,w,h` mapped through `FrameGeometry`, max depth/max elements with `… N more under eX`, notes/errors/user footer; pruning mirrored from snapshot) with 11 inline-snapshot integration tests in `tests/observation_render.rs`; `jarvis-uia` (dedicated COM MTA thread `jarvis-uia`, `Uia` handle with blocking `snapshot` + `snapshot_async`, one `IUIAutomationCacheRequest` with `TreeScope_Subtree` + `AutomationElementMode_Full` + `ControlViewCondition` + all 21 properties, `ElementFromHandleBuildCache`, cached-only walk with offscreen-subtree skipping, password rule never reads `ValueValue`, 21→canonical control-type names, pruning/collapsing/flatten in pure `tree.rs` with unit tests, live elements retained for T0.7, Chromium `Chrome_WidgetWin_1` <10 nodes re-snapshots once after 300 ms); CLI `jarvis uia dump [--hwnd H] [--json]` with 3 s countdown on stderr, timing `snapshot: X ms (N nodes)` on stderr, observation text (or JSON) on stdout, exit code 3 on `UiaError`. Deviations: `jarvis-uia` enables `Win32_System_Threading` (not in the spec table) to read `process_name` via `QueryFullProcessImageNameW`; the `focus` pattern is `IsKeyboardFocusable` (only focus-related cached property available), so buttons report `[invoke,focus]`; spec's "tree filter" is `IUIAutomationCacheRequest::SetTreeFilter`; `ValueValue` and `RuntimeId` are read with `GetCachedPropertyValue` + `windows` variant helpers because the typed `Cached*` wrappers do not exist for arrays/value.

- T0.5 — `jarvis-input`: `Injector` (sync `SendInput` wrapper with `type_text` via `KEYEVENTF_UNICODE` per UTF-16 code unit, 64-`INPUT` batching, `\n` → `VK_RETURN`, `\t` → `VK_TAB`; `keys` chords with modifiers down/up in order and extended flags for arrows/Insert/Delete/Home/End/PageUp/PageDown/Win; `hold_key`/`release_key`/`hold_mouse`/`release_mouse` with held tracking; `release_all` + `Drop`; `move_to`/`click`/`scroll`/`drag`; `JARVIS_SIGNATURE = 0x4A41_5256` on every `INPUT.dwExtraInfo`), pure `mapping` (`VirtualScreen::to_absolute` with the `0..=65535` virtual-desktop formula + clamping, `frame_to_screen` with scale/rounding) with 7 unit tests including negative-origin multi-monitor setups, pure keymap/text-event tests (17 tests total); CLI `jarvis input type "<text>" | keys <chord> | click X Y` with 3 s countdown, `\n`/`\t`/`\\` unescaping in `type`, chord parsing (`ctrl+shift+t`), exit code 3 on `InputError`. Mouse coordinates are physical screen pixels; frame-pixel conversion is `frame_to_screen`. `click` count is limited to `1..=3` per Action IR. No `Actuator` impl yet (glued in T1.4/T0.7).

- T0.6 — `jarvis-guard`: `Guard::start(PointerTolerance)` spawns a dedicated `jarvis-guard` thread (`THREAD_PRIORITY_TIME_CRITICAL`, `SetWindowsHookExW` for `WH_KEYBOARD_LL` + `WH_MOUSE_LL`, `GetMessageW` loop) and exposes `status() -> &GuardStatus` (`Healthy` / `Degraded(reason)`), `subscribe() -> broadcast::Receiver<GuardEvent>`, `kill_switch() -> Arc<KillSwitch>`, `stop()` + `Drop`; only one guard per process. Pure `classify_keyboard`/`classify_mouse` (`InputSource::Ours` only when the injected flag AND `dwExtraInfo == JARVIS_SIGNATURE`, 4 tests); `KillDetector` (injected clock, Esc key-downs ≤ 1000 ms, 6 tests) + public `KillSwitch` (`AtomicBool` + `watch`, public `trigger` for panic paths); `PttState` (default Ctrl+Space, `PttDown`/`PttUp`, swallows Space down/up while Ctrl held, 8 tests); `MoveTolerance` (normal 8 px / assistive 40 px, accumulates until the displacement exceeds tolerance and then resets, 7 tests). Events: `Kill`, `KeyDown/KeyUp { vk }`, `MouseMove { dx, dy }`, `MouseButtonDown/Up { button }`, `PttDown`, `PttUp` with `Display` for the CLI. Second Esc of a killing pair is swallowed (`LRESULT(1)`), both hooks are RAII-unhooked, and a heartbeat timer (500 ms) + watchdog thread (every 2 s) re-installs hooks via `PostThreadMessageW` when stale and triggers kill if reinstall fails or is not acknowledged. `JARVIS_SIGNATURE` moved to `jarvis-core` (re-exported by `jarvis-input`) so both platform crates share it without depending on each other. CLI `jarvis guard test` prints the status, live events (`KILL` on trigger) via `blocking_recv`, exit 3 when degraded. Mouse-move accumulation resets on Jarvis-injected input and on button events. No kill-switch wakeup of an in-flight command beyond the shared `KillSwitch` yet (executor wires it in T1.4); `[hotkeys] push_to_talk` config is not read yet (default Ctrl+Space used, wired in T2.4).

- T1.1 — `jarvis-ir`: `LineSplitter` (byte buffer, `\r\n` across chunks, multibyte UTF-8 safe via byte-level newline scan, `finish()` flushes unterminated final line, 1-based line numbers counting blank lines, 9 unit tests incl. a deterministic random-chunk-boundary test over a Turkish/CRLF/fence/comment stream); `strip_noise` (leading `-`/`*` bullets incl. tab, `1. ` numbering, surrounding backticks, `#` comments outside strings, `` ``` `` fences; case-sensitive keywords); `parse_line(line_no, line) -> Result<Option<Action>, ParseError>` covering all 31 `Action` variants with `wait` defaults (`settle` 3000 ms, `ms` = duration, others 3000 ms, trailing timeout max 30000 ms), `click` forms (`left|right|middle`, `x1..x3`, `x 2`), `drag` optional button, `scroll` element vs wheel, `point/circle/highlight` targets (`eN`, `x y`, `rect x y w h`), chord parsing with `+` key handling (`ctrl++`), string escapes `\" \\ \n \t`; `serialize_line` canonical output; `ParseError { line_no, line, reason }` with `line N "…": reason` display; tests: 9 splitter unit tests + 15 integration tests + proptest round-trip property (all 31 variants, random strings/chars/chords/coords). `proptest = "1.12.0"` added to workspace dev-deps (approved list). Deviation: a bare `-`/`*` bullet line (after trimming) is ignored as noise; the serialized chord key `#` is not representable because `#` starts a trailing comment (grammar gap, see Open questions).

- T0.7 — `jarvis-uia`: `ElementAction` (`Invoke`, `Set { text }`, `Focus`, `Toggle`, `Expand`, `Collapse`, `Select`, `Scroll { dx, dy }`, plus `from_ir(&Action) -> Option<(ElRef, ElementAction)>` and `name()`), `ActOutcome { Ok, Stale(StaleReason), Unsupported }`, `StaleReason { Gone, Disabled, IdentityChanged, Moved { dx, dy }, BoundsUnavailable }` with `Display`; `Uia::act` / `act_async` send a `Request::Act` to the worker, which retains live `IUIAutomationElement`s + nodes from the latest snapshot keyed by `ElRef` (replaced on each snapshot); `UiaError::{UnknownElement, PasswordField}`. Before every action the element is re-validated: enabled, live runtime id (`GetCurrentPropertyValue(UIA_RuntimeIdPropertyId)` copied with the shared `VariantToInt32ArrayAlloc` helper) equals the snapshot's, bounding-box origin moved less than 30 px on each axis, unreadable live properties → `Stale(Gone)` (FR-23); pure `freshness` tested at 29/30 px boundaries, disabled, identity and missing bounds. Pattern dispatch with fallbacks: invoke → `InvokePattern::Invoke` then `LegacyIAccessible::DoDefaultAction`; set → `ValuePattern::SetValue` (refuses password elements with `PasswordField`); focus → `SetFocus`; toggle → `TogglePattern::Toggle` then invoke; expand/collapse → `ExpandCollapsePattern::Expand/Collapse` then invoke; select → `SelectionItemPattern::Select` then invoke; scroll → `ScrollPattern::Scroll` repeated `SmallIncrement`/`SmallDecrement` with `NoAmount` on the other axis, horizontal then vertical, capped at 100 steps per axis (pure `scroll_plan`). `UIA_E_ELEMENTNOTAVAILABLE` mid-call → `Stale(Gone)`; other pattern failures fall back or return `Unsupported` (logged at debug). Drive-only fallbacks (click bbox centre, focus + select all + type, wheel at bbox centre) are left to the T1.4 executor; §2 events and `FindByName` are not implemented yet (T1.5). Shared `com.rs` helpers `variant_to_i32_array` and `rect_to_rect`; 7 new unit tests in `action.rs` (13 `jarvis-uia` lib tests total). CLI `jarvis act "<line>" [--hwnd H] [--no-wait]`: parses with `jarvis-ir` (T1.1 implemented first so `jarvis act` uses the real grammar), snapshots the target window itself so `eN` always refers to a fresh observation, prints `ok: <action> eN` on stdout (values are not echoed) and `snapshot: X ms (N nodes)` on stderr; `UsageError` → exit 2 (parse error, blank/comment line, non-element action such as `click 1 2`), missing element / stale / unsupported / password → exit 1, `UiaError` → exit 3. Verified live in this machine's tabbed Turkish Notepad (document is `e2`, not `e4`): `set e2 "deneme"` → `ok: set e2`, cursor unchanged (618,400 before/after), dump shows `value="deneme"`; with 200 lines `scroll e2 0 2` and `scroll e2 0 -2` → `ok: scroll e2` (non-scrollable content returns UIA `0x80131509` → `unsupported`); `focus e999` → exit 1 with the missing-element message; `click 1 2` and `clik e1` → exit 2. Calculator (UWP, Turkish UI, freshly launched to foreground so its XAML tree loaded): `invoke e45` on `e45 button "Yedi"` → `ok: invoke e45`, label changed `Ekran değeri 0` → `Ekran değeri 7`; its populated top-level window is the `ApplicationFrameHost.exe` frame (the `CalculatorApp.exe` core window alone snapshots as an empty root). `focus`, `toggle`, `expand`, `collapse`, `select` and the legacy fallback were not exercised live (no suitable test control yet).

- T0.8 — `jarvis-capture`: WGC monitor/window capture on a dedicated `jarvis-capture` thread (RoInitialize MTA, D3D11 hardware→WARP fallback, free-threaded frame pool with 2 buffers, cursor off, Win11 border off when supported, pool `Recreate` on resize), CPU staging copy respecting `RowPitch`, `fast_image_resize` box downscale to `max_edge` 1280, Private-mode mask (`FrameMask`, pixel-centre test in physical coordinates), 64×36 luma thumbnail change detection (`ChangeTracker`, threshold 2.0), `jpeg-encoder` (ADR-10), `watch` publication of `Frame`, `capture_next[_async]`, `capture_once`, `exclude_from_capture` (`WDA_EXCLUDEFROMCAPTURE`) and `enable_per_monitor_dpi_awareness`; CLI `jarvis capture [--out f.jpg] [--window | --hwnd H] [--no-wait]` (the CLI now enables per-monitor DPI v2 at startup). Review fixes before commit: `capture_next` returns the *current* frame at once (the newest encoded frame, or the newest unchanged raw frame encoded on demand) instead of waiting for the next screen change, because WGC sends no frames for a still screen; each `FrameArrived` copies only the newest ready frame, so a constantly changing screen can no longer starve queued requests (found by the new ignored `tests/live_capture.rs`). Measured here (release, 1920×1080 → 1280×720): grab 5.4 ms, prepare 6.7 ms, encode 10.9 ms, total 23.0 ms (< 25 ms target); repeated `capture_next` 30–50 ms. Frame-rate caps (30 fps acting / 2 fps idle) are not implemented yet (WGC is change-driven; revisit in Phase 4).

## Manual checks pending
<!-- For [m] tasks: exact steps a human should perform and the expected result. -->
- **T0.7 UIA element actions**
  1. Build the CLI: `cargo build --release -p jarvis-cli`. Open Notepad and leave some text in it. This machine's Notepad is the newer tabbed one where the edit control is `e2`; classic Notepad may number it differently.
  2. Run `.\target\release\jarvis.exe uia dump` and click into Notepad during the 3 s countdown; note the `document` element number (`e2` here). Alternatively get the handle from `(Get-Process notepad).MainWindowHandle` and pass `--hwnd <handle>` to skip clicking.
  3. Run `.\target\release\jarvis.exe act --hwnd <handle> --no-wait "set e2 \"deneme\""` (or `.\target\release\jarvis.exe act "set e2 \"deneme\""` from a terminal and click Notepad during the countdown). Expected: stdout `ok: set e2`, exit code 0, Notepad contains exactly `deneme`, the pointer did not move, and `jarvis uia dump --hwnd <handle>` shows `value="deneme"` on the document.
  4. Calculator (UWP, Turkish UI here): launch Calculator from Start so it is loaded in the foreground, find the frame handle via `Get-Process ApplicationFrameHost,CalculatorApp | Where-Object MainWindowTitle` (the `ApplicationFrameHost` window is the frame with the populated tree). `jarvis.exe uia dump --hwnd <frame handle>` lists `e45 button "Yedi"` (Seven). Run `jarvis.exe act --hwnd <frame handle> --no-wait "invoke e45"`. Expected: `ok: invoke e45` and the display label changes from `Ekran değeri 0` to `Ekran değeri 7`.
  5. Negative checks: `jarvis.exe act --hwnd <notepad> --no-wait "focus e999"` → `error: element e999 is not in the current observation ...` exit 1; `jarvis.exe act "click 1 2"` → usage error exit 2 (pixel/keyboard actions are wired in the T1.4 executor); `jarvis.exe act "clik e1"` → parse error exit 2.
  - Verified live on this machine (debug build, Windows 10 19045, Turkish UI): steps 3–5 with Notepad (cursor at 618,400 before and after; `value="deneme"`); Calculator freshly foregrounded, `invoke e45` (`Yedi`) changed `Ekran değeri 0` → `Ekran değeri 7`; `scroll e2 0 2` / `scroll e2 0 -2` on a 200-line Notepad document → `ok` (non-scrollable content reports `unsupported`). `focus`, `toggle`, `expand`, `collapse`, `select` and the `LegacyIAccessible` fallback are covered only by the pure planning/freshness unit tests, not live yet. Stale detection is unit-tested only; the live working actions confirm the freshness check passes for fresh elements.
- **T0.6 Guard: hooks + kill switch**
  1. Build the CLI (`cargo build --release -p jarvis-cli`) and open a terminal (or Notepad, so there is a harmless foreground app).
  2. Run `.\target\release\jarvis.exe guard test`. Expected: `guard healthy; Esc twice within 1 s triggers KILL (Ctrl+C to stop)`.
  3. Type a few keys and move the mouse more than 8 px; click a mouse button. Expected: `key down ...` / `key up ...`, `mouse move dx=... dy=...`, `mouse button down left`, `mouse button up left` lines. Tiny mouse movements (≤ 8 px in total) produce no `mouse move` line; once the accumulated displacement passes 8 px one line is printed. Hold Ctrl and tap Space: `ptt down`, `key down Space (0x20)`, `ptt up`, `key up Space (0x20)`; the foreground app must not receive the Space. Releasing Ctrl before Space also emits `ptt up`.
  4. Press Esc twice ~1.5 s apart. Expected: `key down Esc (0x1B)` lines but no `KILL`. Wait > 1 s, then press Esc twice within 1 s. Expected: `KILL` printed after the second `key down Esc (0x1B)` (the second Esc is swallowed; the first Esc is still delivered to the foreground app).
  5. In another terminal run `.\target\release\jarvis.exe input keys f24` and `.\target\release\jarvis.exe input click <x> <y>` while `guard test` runs. Expected: no `key down 0x87` and no extra mouse-button lines from Jarvis's own injected events (only real/simulated user input is shown).
  6. Optional: run two `guard test` processes at once; the second must print `error: guard hooks failed to install: degraded: a guard is already running in this process` (exit 3).
  - Verified live on this machine with `keybd_event`/`mouse_event`-simulated input (injected without `JARVIS_SIGNATURE`, so per §4 they count as user input): user key A, Esc 1.5 s apart (no KILL), Esc 260 ms apart (KILL on the 4th press only), Ctrl+Space PTT (Space swallowed — Notepad contained only `a`), mouse move > tolerance, accumulated small moves, left click, and `jarvis input keys f24` + `input click` ignored. Watchdog reinstall/kill paths were not fault-injected live.
- **T0.5 Input injection**
  1. Build the CLI: `cargo build --release -p jarvis-cli`. Open Notepad and click inside its text area.
  2. Run `.\target\release\jarvis.exe input type "Merhaba ğüşiöç İ\nikinci satır"` from Windows Terminal, cmd.exe or PowerShell 7 (the CLI interprets `\n`, `\t`, `\\`; PowerShell 5.1 can mangle non-ASCII arguments when invoking native programs from a variable). During the 3 s countdown click back into Notepad.
  3. Expected: Notepad contains exactly two lines, `Merhaba ğüşiöç İ` and `ikinci satır` (Windows Notepad stores the line break as CRLF); stderr shows `starting in 3s...` / `2s...` / `1s...` then `typed 29 characters`.
  4. Switch the keyboard layout to Turkish Q and then to English (Win+Space or the taskbar indicator) and repeat step 2; the result must be identical because typing uses `KEYEVENTF_UNICODE` (`docs/05-WINDOWS-PLATFORM.md` §3). Note: automated verification here ran only with the machine's current Turkish layout; see the note below for what was verified.
  5. Optional chords/click: focus the target window, run `.\target\release\jarvis.exe input keys ctrl+shift+t` or `input keys enter`, and `.\target\release\jarvis.exe input click <x> <y>` (physical screen pixels); click back into the target during the countdown.
  - Verified automatically on this machine: Notepad received `Merhaba ğüşiöç İ` + newline + `ikinci satır 😀` with every UTF-16 unit intact (only `\n` stored as `\r\n`, as Notepad always does), the literal `\n` escape became a line break, and `input keys enter` appended a line break. Mouse click/scroll/drag were not exercised live (only their pure coordinate mapping is unit-tested); keep the desktop clear if testing `input click`.
- **T0.4 UIA snapshot**
  1. Build the CLI in release mode: `cargo build --release -p jarvis-cli`. Open Notepad and click inside its text area.
  2. Run `.\target\release\jarvis.exe uia dump`. During the 3 s countdown click back into Notepad.
  3. Expected: stderr shows `starting in 3s...` / `2s...` / `1s...` then `snapshot: <N> ms (<M> nodes)`; stdout shows `[obs 1 ...] mode=background target="notepad.exe" window="..." focus=...`, `no frame`, then a `window` line and an indented `document "..." [set,scroll,focus]` line (the edit control reports `set` and `focus`, plus `scroll` because it is a multiline edit; wording/localization of names comes from Windows). Close Notepad.
  4. Optional: `.\target\release\jarvis.exe uia dump --hwnd 0x<handle>` (handle from `(Get-Process notepad).MainWindowHandle`) targets that window directly; `--json` prints the raw `UiTree` JSON instead of the text.
  5. Check the printed snapshot time on the target machine against the < 30 ms target (see Open questions for timings measured here).
  6. Platform test (ignored): with a normal window in the foreground run `cargo test -p jarvis-uia -- --ignored --nocapture`; it prints the node count and window/process of the foreground snapshot.

## Open questions
<!-- Problems found in the specs, with the default you chose. -->
- `windows` 0.101: `BSTR` does not implement `Display`/`ToString`. Convert with `String::from_utf16_lossy(&bstr)` (BSTR derefs to `[u16]`).
- T0.1: `[workspace.dependencies]` starts with only `anyhow` and `clap` (needed now) because Cargo warns on unused workspace dependencies; more approved deps are added to the table by the tasks that use them. `apps/jarvis-desktop` and `apps/fixture-app` are added as workspace members by T3.4 and T0.10.
- T0.3: `figment` 0.10.19 needs its implicit `toml` feature enabled (`features = ["toml"]`) for the `Toml` provider; `logging.level` accepts `warning` as an alias but normalises it to `warn`. Config validation rejects unknown keys and invalid cross-field ordering (`settle` min ≤ quiet ≤ max, `task_timeout_s` ≥ `turn_timeout_s`). `models.overrides` values are parsed into `OverrideValue` (bool/int/float/string) because the capability registry lands in T1.6.
- T0.4: `05-WINDOWS-PLATFORM.md` §2 lists `LocalizedControlTypePropertyId`, `ToggleToggleStatePropertyId` and `ExpandCollapseExpandCollapseStatePropertyId` in the cache request; they are cached but not yet mapped to `UiNode` fields (the canonical control type id already gives the type name). `IUIAutomationCacheRequest` has `SetTreeFilter` (not `SetFilteredTreeCondition`).
- T0.5: the CLI `input type` argument interprets `\n`, `\t`, `\r` and `\\` escapes so the documented manual command (where `\n` is two literal characters) starts a new line; real newlines in the argument also work. `JARVIS_SIGNATURE` is `0x4A41_5256` (`usize`). Windows Notepad stores typed `\n` as CRLF in its edit control (normal Windows behaviour). `jarvis-input` enables the `Win32_Foundation`, `Win32_UI_Input_KeyboardAndMouse` and `Win32_UI_WindowsAndMessaging` features from the §0 table; `Win32_UI_HiDpi`/`Win32_UI_Shell` wait for DPI setup and `open`/ShellExecute. Held keys are released in LIFO order on drop. Live typing was verified by launching the CLI with .NET `ProcessStartInfo` (Unicode argv) and forcing Notepad to the foreground with the `AttachThreadInput` + `SetForegroundWindow` trick (plain `AppActivate`/`SetForegroundWindow` fail on this desktop because another app holds the foreground lock).
- T0.4 timing: NFR-4/task target is a Notepad snapshot < 30 ms. Measured here (release, Windows 10 19045): a fresh CLI process prints 52–75 ms; inside one process, runs are 52–58 ms cold, then 28–37 ms warm. Profiling shows `ElementFromHandleBuildCache` is 28–51 ms of that while the cached walk + extraction + pruning + flatten is ~0.4 ms for 26 nodes. `FindAllBuildCache` is slower (~80 ms), `CUIAutomation` (v2) is the same as `CUIAutomation8`, and fewer cached properties only save ~7 ms, so the cost appears to be UIA's cross-process call to Notepad on this machine. Kept the spec'd single-cache-request design; revisit in Phase 4 (speed) if the target machine also misses 30 ms.
- T0.7: `jarvis act "<line>"` takes its own snapshot per invocation, so `eN` refers to the observation taken inside that process (separate processes share no observation state). Element actions are Background-mode only; `ActOutcome::Unsupported` tells the T1.4 executor to try a Drive-mode fallback (click bbox centre, focus + select all + type, wheel at bbox centre) or refuse. `scroll eN dx dy` counts UIA small increments/decrements, clamped to 100 steps per axis; non-scrollable content returns `COR_E_INVALIDOPERATION` (`0x80131509`), mapped to `Unsupported`. The spec's `ElementKey` map is implemented as the latest snapshot's `ElRef → (IUIAutomationElement, UiNode)` map on the worker thread; elements are not kept across snapshots because `ElRef` is only valid for the observation it came from. This machine uses the newer tabbed Notepad where the edit control is `e2` (the ROADMAP example says `e4`) and Turkish UI names (`Yedi` = Seven); Calculator's populated top-level window is the `ApplicationFrameHost.exe` frame and only has its XAML children after the app has been foregrounded once (a background launch showed a blank core window with an empty tree).
- T1.1: the line grammar says `key` includes "single printable char" but `#` starts a comment in `tokenize` and a token starting with `"` is read as a quoted string, so `hold #`, `hold "`, `keys #` and `keys "` cannot be expressed (everything after `#` is dropped; `"` gives `unterminated string`). The round-trip property test excludes `#` and `"` from generated `Key::Char`s. `+` is fine (`keys +`, `keys ctrl++`), as are other punctuation characters such as `\`. If a model ever needs the `#` or `"` key, the grammar would need quoting (`keys "#"`), which is a spec change — default: leave as is for now. Chords with >2 keys or modifiers not at the start are accepted by the parser and left to the executor to validate.
- T0.6: PTT hotkey is hard-coded to the default `Ctrl+Space` for now; `[hotkeys] push_to_talk` from the config should be parsed when the audio pipeline consumes `PttDown`/`PttUp` (T2.4). Kill switch and user-input events are exposed through `Guard::kill_switch()` and `Guard::subscribe()`; wiring them into the executor/overlay happens in T1.4. `SetCursorPos`-style cursor teleports do not invoke `WH_MOUSE_LL` callbacks, so that jump shows up in the next hooked mouse event; Jarvis's own `SendInput` moves do trigger the hook with `JARVIS_SIGNATURE` and reset the user-move accumulator.
