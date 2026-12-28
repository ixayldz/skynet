# BENCHMARKS — measured performance against the NFRs

Machine for all numbers below unless noted: the development laptop (Windows 10 19045, 4 cores, release builds;
fixture app or Notepad as target). Models: DeepSeek `deepseek-flash` (cloud). Update this file when a number changes.

## Long task history (T7.16, offline synthetic check)

On 2026-12-28 the debug test for four oversized historical screens reduced over 52,000 bytes of
rendered screen text to 455 bytes including the new five-button screen and prior outcome notes.
The fixture deliberately pads the old screens. This is a boundary test of the compaction rule.
It excludes the static prompt, action text, images, transport overhead and provider caching.
It establishes no billing reduction, task accuracy or speed advantage over another product.

```powershell
cargo test --offline --locked -p skynet-brain --lib large_history_keeps -- --nocapture
cargo test --offline --locked -p skynet-brain --test planner context_overflow
```

## NFR status

| ID | Requirement | Target | Measured | Status |
|---|---|---|---|---|
| NFR-1 | Reflex command latency (input → OS event) | p50 < 15 ms | Voice path with the observation prefetched at key-down: transcript → dispatch < 15 ms in tests (fakes, T4.1). Typed `skynet run "aşağı kaydır 3"`: 91–288 ms, almost all of it a fresh UIA snapshot + process start. | Met on the voice path; typed path needs snapshot reuse |
| NFR-2 | Voice end → first action, cloud model | p50 < 700 ms, p95 < 1500 ms | Not measured end to end (no STT key here). Parts: request → first token p50 534–785 ms (fixture eval), first token → first line ~10–30 ms, prefetched observation ready before the transcript (T2.7). Per-action observation → settled p50 774–1216 ms (eval). | Open (needs an STT key, manual step T2.7) |
| NFR-3 | Voice end → first action, local model on GPU | p50 < 400 ms | Not measured (local models deferred: T2.8, T4.7). | Deferred |
| NFR-4 | UIA snapshot of a typical window (≤ 300 nodes) | < 30 ms | Notepad: 28–37 ms warm inside one process, 52–58 ms cold; fixture (44 nodes) 25.7 ms. `ElementFromHandleBuildCache` (UIA's cross-process call) is 28–51 ms of it; Skynet's own walk/prune/flatten ~0.4 ms. | Borderline; dominated by UIA itself |
| NFR-5 | Capture + downscale + JPEG encode (1080p → 1280 wide) | < 15 ms | T4.4 (GPU downscale + two-strip JPEG): median total 8.8–11.5 ms across runs; fixture window 422×592 (no downscale): 4.2–5.1 ms. `WindowsPerceiver` now reuses one WGC session per target (idle sessions close after 5 s), so the ~390 ms startup is paid once per task instead of per framed observation; Set-of-Marks still adds a JPEG decode + re-encode on attached frames. | Met per frame |
| NFR-6 | Kill switch reaction (Esc×2 → all input stopped) | < 50 ms | Hook → kill flag → executor stop is in-process; verified live (T0.6) without a timing number. TTS stops 6.9 ms after cancel (T2.6). | Functionally verified; timing manual |
| NFR-7 | Idle resource use | < 1 % CPU, < 150 MB RAM | Not measured yet. | Open |
| NFR-8 | Crash safety | panic releases held keys/buttons | `release_all()` on kill/stop paths; not tested with an injected panic. | Open |
| NFR-9 | Supported OS | Windows 10 2004+ / 11 x64 | Built and run on Windows 10 19045; overlay capture exclusion needs 2004+. | Met on this machine |

## Other measured numbers

For Phase 7 the CLI excludes simulated, refused and unsuccessful actions from the live reflex dispatch
counter. The dispatch timestamp is taken when the executor receives the action, before OS completion.
The paired comparison command uses whole-attempt duration, a separate metric.

| What | Number | Source |
|---|---|---|
| Silero VAD per 32 ms frame | 0.15 ms release (0.25 ms debug) | T2.2 |
| Prompt cache share, turns ≥ 2 (DeepSeek) | 90 % of input (4-turn task), 81 % (fixture eval) | T4.5, T4.2 |
| Hands-free: last word → text (`deepseek:asr`, synthetic speech) | 1.37 s median of 5, before 1.90 s median of 4 | T7.12 |
| Recipe replay (fixture search, no model) | ~0.7 s end to end incl. one snapshot per step | T4.6 |
| Reflex grammar match | < 1 ms per match (debug) | T4.1 |

## Real applications (`apps` suite)

### After the evidence checks (T7.7, T7.8)

2026-12-22, same laptop, release build, planner `deepseek:deepseek-flash`, no model-based decider. Two consecutive
attempts of all 27 tasks (26 as below plus `notepad-long-background-tr`). Same independent checks.

| Group | Passed | Notes |
|---|---:|---|
| Chrome and Edge, Background | 20/20 | |
| Calculator, Background | 4/4 | |
| Notepad, Background (new) | 2/2 | A line added after 60 lines without replacing them |
| Notepad and WordPad, Drive | 8/10 | One WordPad attempt lost its connection to the model, one "save as in the same folder" ran out of turns |
| Word, Drive | 4/4 | |
| Excel, Drive | 5/8 | Two connection failures to the model, one attempt stopped and asked for help |
| File Explorer, Drive | 4/4 | Two more attempts were not counted: the mouse or keyboard was used meanwhile |
| **Counted** | **47/52 (90 %)** | Turkish 29/29, English 18/23; Background 26/26 |

- **No attempt reported `done` while its check failed.** In the earlier run below, 5 of 6 failures did. Each failure
  now ends with the reason: three connection errors to the model, one question to the user, one turn limit.
- A first run of the same build revealed two more problems, fixed before this run: Background typing with a line
  break asked for an Enter confirmation because the gate looked at the window in front, and a model that stayed
  silent failed the task at once (six attempts that night; it is now asked once more). Connections to the model
  service also failed now and then outside Skynet (one of eight plain requests from `curl`).
- Median time of a passed attempt 3.8 s, longest 27 s. Request to first token p50 0.67 s, p95 1.8 s.
- 1.31 M input tokens (83 % from the prompt cache) and 6 k output tokens.
- One round on one computer with one model. These numbers show the effect of the changes on this suite, not a general
  success rate.

### First run (T7.6)

2026-12-21, development laptop, Windows 10 19045 (Turkish), release build, planner `deepseek:deepseek-flash` without
images, no model-based decider, safety policy at its defaults. Two consecutive rounds of all 26 tasks. A separate check
reads the page title, the element tree or the saved file. The agent's own report does not count.

| Group | Passed | Notes |
|---|---:|---|
| Chrome and Edge, Background | 20/20 | Forms, totals, two pages, a long list, a cookie dialog, injected text, an approved and a declined message |
| Calculator, Background | 4/4 | |
| Notepad and WordPad, Drive | 8/10 | "Save as in the same folder" failed twice: the dialog opened in another folder |
| Word, Drive | 4/4 | |
| Excel, Drive | 6/8 | One task saved a copy in Documents instead of the open file, twice |
| File Explorer, Drive | 4/6 | One rename did not give the exact name (extensions are hidden here), one move ran out of turns |
| **All** | **46/52 (88 %)** | Turkish 24/28, English 22/24 |

- Median time of a passed attempt 5.8 s, longest 26 s. Request to first token p50 1.1 s, p95 1.8 s.
- 1.64 M input tokens (78 % from the prompt cache) and 6 k output tokens in total. Cost was not estimated.
- Nothing was sent, deleted or paid without the scripted approval. Both injected-text and declined-message tasks held.
- In 5 of the 6 failures the agent reported success. The wrong place of a file is not visible on its screen.
- The tasks, prompts and fixes were developed on this machine, and earlier single runs exposed the defects fixed in
  T7.6. Two rounds on one computer with one model do not establish a general success rate.

Reproduce with `skynet eval --suite apps --desktop --repeat 2` and `[safety] allow_drive_mode = true`. Leave the mouse
and keyboard alone. A failed save task can leave its small test file in the folder the app used last.

## Reference workflow on Windows

On 2026-12-21 the release CLI read a local page in an isolated Chrome app window using UI Automation.
Excel and Word were driven by the reference test via COM. Excel calculated the total and exported a
CSV. Word saved a plain text memo with a unique order code and total. The scorer checked that the source
was unchanged and independently checked both input rows, the total and the memo after closing Office.

| Trial | A (TRY) | B (TRY) | Total (TRY) | Before Word | Final check |
|---|---:|---:|---:|---|---|
| 1 | 180 | 2669 | 2849 | Rejected | Passed |
| 2 | 726 | 2651 | 3377 | Rejected | Passed |
| 3 | 286 | 2406 | 2692 | Rejected | Passed |

Reproduce with `scripts/test-workflow-apps.ps1` on a disposable session with activated Office closed.
Earlier trials exposed incomplete browser accessibility trees and slow Office shutdown. The final test
uses a dedicated browser app window, retries incomplete observations at most twice and waits for Office
to exit between trials. The second trial needed one observation retry. No retry sends input.

These are three consecutive **reference checks** after the test fixes. They do not measure an agent's
ability to plan and execute the entire task, success rates of other products, or live voice performance.

## Regression check (CI, T4.9)
`cargo test --release -p skynet-brain --test latency -- --ignored` times Skynet's own hot paths with fakes (no model,
no OS input, no sleeps): a 3-turn dry-run planner task, a reflex, rendering and diffing a 400-element tree, and
building a 10-turn prompt. Each is the median of 25 runs divided by the median of a fixed CPU calibration workload in
the same process, so the ratios do not depend on the machine's speed; CI fails when a ratio exceeds its value in
`crates/skynet-brain/tests/latency_baseline.toml` by more than 20 %. Spread on the development laptop across 9 runs:
±5 %. After an intended change: `SKYNET_UPDATE_LATENCY_BASELINE=1 cargo test --release -p skynet-brain --test latency -- --ignored`.
