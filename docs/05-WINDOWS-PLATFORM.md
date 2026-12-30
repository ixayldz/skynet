# 05 — Windows Platform Layer

Crates: `skynet-capture`, `skynet-uia`, `skynet-input`, `skynet-guard`. All use the `windows` crate (microsoft/windows-rs).
Enable only the features you need in each crate's `Cargo.toml`. Typical features:

| Crate | `windows` features |
|---|---|
| capture | `Graphics_Capture`, `Graphics_DirectX`, `Graphics_DirectX_Direct3D11`, `Win32_Graphics_Direct3D`, `Win32_Graphics_Direct3D_Fxc`, `Win32_Graphics_Direct3D11`, `Win32_Graphics_Dxgi`, `Win32_Graphics_Dxgi_Common`, `Win32_System_WinRT_Direct3D11`, `Win32_System_WinRT_Graphics_Capture`, `Win32_UI_WindowsAndMessaging`, `Win32_Graphics_Gdi`, `Foundation` |
| uia | `Win32_UI_Accessibility`, `Win32_System_Com`, `Win32_System_Ole`, `Win32_System_Variant`, `Win32_UI_WindowsAndMessaging`, `Win32_Foundation` |
| input | `Win32_UI_Input_KeyboardAndMouse`, `Win32_UI_WindowsAndMessaging`, `Win32_UI_HiDpi`, `Win32_UI_Shell`, `Win32_Foundation` |
| guard | `Win32_UI_WindowsAndMessaging`, `Win32_UI_Input_KeyboardAndMouse`, `Win32_System_Threading`, `Win32_Foundation` |

> Feature names change between `windows` crate versions. If a build fails on a missing type, search the crate docs
> (microsoft.github.io/windows-docs-rs) for the type and enable the feature it lists.

## 0. Process setup (in `skynet-runtime` at startup)
- DPI: call `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)` before creating any window
  (also declare it in the app manifest). All coordinates internally are **physical pixels**.
- Single instance: named mutex `Global\Skynet-<user-sid>`; second launch signals the first and exits.
- Check OS build ≥ 19041 (`RtlGetVersion`); otherwise exit with a clear message.

## 1. Screen capture (`skynet-capture`)

### API
- Windows.Graphics.Capture (WGC):
  - Create a `GraphicsCaptureItem` for a monitor (`IGraphicsCaptureItemInterop::CreateForMonitor(HMONITOR)`) or a
    window (`CreateForWindow(HWND)`).
  - D3D11 device: `D3D11CreateDevice(..., D3D11_CREATE_DEVICE_BGRA_SUPPORT, ...)`, wrap as `IDirect3DDevice` via
    `CreateDirect3D11DeviceFromDXGIDevice`.
  - `Direct3D11CaptureFramePool::CreateFreeThreaded(device, B8G8R8A8UIntNormalized, 2, size)`.
  - `session = pool.CreateCaptureSession(item)`; `session.SetIsCursorCaptureEnabled(false)`;
    `session.SetIsBorderRequired(false)` when available (Win11; ignore failure on Win10).
  - `pool.FrameArrived` handler → `TryGetNextFrame()` → texture.
- Fallback (P2): DXGI Desktop Duplication (`IDXGIOutputDuplication`) which also gives dirty rects.

### Pipeline per frame (target < 15 ms at 1080p)
1. Copy the frame texture to a staging texture **at reduced size** (T4.4, ADR-11): when the frame exceeds
   `max_edge`, a fullscreen-triangle HLSL vertex shader and four-tap bilinear pixel shader (compiled once per process
   with `D3DCompile`) render the BGRA8 frame texture into a cached render target of the target size, which is copied
   to a staging texture and read back. The scaler is built at session start; any setup/draw failure or non-BGRA
   format falls back to copying the full-size texture to staging and downscaling with `fast_image_resize` on the CPU.
2. Map staging texture, copy BGRA rows (respect `RowPitch`).
3. Masking (Private mode): fill everything outside the allowed window rects with black.
4. Encode JPEG quality 70–80 with `jpeg-encoder` (`simd`; ADR-10). Frames with at least two MCU rows are split at
   an MCU-row boundary, encoded on two threads and joined with DRI + RST0 into one baseline JPEG (T4.4, ADR-12);
   single-core machines and tiny frames use one encode call.
5. Publish `Frame { id, captured_at, width, height, scale_x, scale_y, origin_x, origin_y, jpeg: Bytes, dirty: bool }`
   on a `watch` channel.
6. Set-of-Marks (T4.3, only for frames attached to an observation): `draw_marks` decodes the JPEG, draws a box and
   an `eN` label for every rendered element in frame pixels (`skynet-core::obs::frame_marks`), and re-encodes at
   `jpeg_quality`; the frame geometry is unchanged.

### Change detection
- Keep a 64×36 grayscale thumbnail of each frame; `changed = mean_abs_diff > threshold` (default 2.0/255).
  This feeds the settle detector. Skip encoding when unchanged and nobody requested a new frame.
- Frame rate: capture on change only; cap at 30 fps while acting, 2 fps idle, 0 when no session. The cap does not apply while a caller waits for a frame.
  `WindowsPerceiver` keeps one live capture session per target window across the observations of a task
  and closes it after 5 s without a frame request; a request within the last second counts as acting.
  Requests bypass the cap and grab the newest frame from the frame pool (so a skipped change is never lost
  for an observation).

### Exclusion
- Every Skynet window (overlay, panel) calls `SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE)` (Win10 2004+).

## 2. UI Automation client (`skynet-uia`)

### Thread
- Dedicated thread: `CoInitializeEx(None, COINIT_MULTITHREADED)`; create
  `IUIAutomation` via `CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)` (fallback `CUIAutomation`).
  Before obtaining any elements, require `IUIAutomation2::SetAutoSetFocus(false)` on the client.
  Otherwise a control pattern such as `SetValue` can bring a background window to the front.
  An explicit `focus` action still goes through the gate.
- The thread processes `UiaRequest` messages from an `mpsc` channel and answers on `oneshot` channels.
  Requests: `Snapshot { hwnd | foreground, opts }`, `Act { key, action }`, `Resolve { key }`, `FindByName {...}`.

### Snapshot with caching (NFR-4: < 30 ms for 300 nodes)
- Build one `IUIAutomationCacheRequest` at startup:
  - `TreeScope_Subtree`, `AutomationElementMode_None` is **not** used (we need live elements for actions) — use
    `AutomationElementMode_Full`.
  - Properties: `UIA_RuntimeIdPropertyId, UIA_NamePropertyId, UIA_ControlTypePropertyId,
    UIA_LocalizedControlTypePropertyId, UIA_BoundingRectanglePropertyId, UIA_IsOffscreenPropertyId,
    UIA_IsEnabledPropertyId, UIA_HasKeyboardFocusPropertyId, UIA_IsKeyboardFocusablePropertyId,
    UIA_IsPasswordPropertyId, UIA_AutomationIdPropertyId, UIA_ClassNamePropertyId,
    UIA_IsInvokePatternAvailablePropertyId, UIA_IsValuePatternAvailablePropertyId,
    UIA_IsTogglePatternAvailablePropertyId, UIA_IsExpandCollapsePatternAvailablePropertyId,
    UIA_IsSelectionItemPatternAvailablePropertyId, UIA_IsScrollPatternAvailablePropertyId,
    UIA_ToggleToggleStatePropertyId, UIA_ExpandCollapseExpandCollapseStatePropertyId`.
  - Tree filter: `ControlViewCondition`.
- Root: `ElementFromHandleBuildCache(hwnd, cacheRequest)` for the foreground window (`GetForegroundWindow`).
- Walk cached children with `GetCachedChildren()` — **no live calls during the walk**.
- Stop at max depth/max nodes (`03-ACTION-IR.md` §5). Skip offscreen subtrees.
- **Password rule:** Omit `ValueValue` from the bulk cache. After pruning, read a value only for a retained value-pattern node with explicit cached and current `IsPassword=false`. Treat missing or failed metadata on input fields as protected, except a classic `Edit`/`RichEdit` window whose style lacks `ES_PASSWORD` (File Explorer's rename box reports nothing). Recheck before an element action. In private mode, pin the allowed window before requesting its tree and check the returned process again.
- Output: `UiTree { nodes: Vec<UiNode>, focus: Option<usize>, window_title, process_name, pid, hwnd }`.
  Keep the `IUIAutomationElement` pointers in a thread-local map keyed by `ElementKey` for later actions
  (cleared on next snapshot except elements still referenced).

### Element actions (Background mode)
| IR | UIA call | Fallback |
|---|---|---|
| `invoke` | `IUIAutomationInvokePattern::Invoke` | `LegacyIAccessible.DoDefaultAction`; then (Drive only) click bbox center |
| `set` | `IUIAutomationValuePattern::SetValue` | focus + select all (`ctrl+a`) + Unicode type (Drive only) |
| `focus` | `SetFocus()` | — |
| `toggle` | `TogglePattern::Toggle` | invoke |
| `expand`/`collapse` | `ExpandCollapsePattern` | invoke |
| `select` | `SelectionItemPattern::Select` | invoke |
| `scroll eN` | `ScrollPattern::Scroll(horizontal, vertical)` with `ScrollAmount_SmallIncrement` repeated | wheel at bbox center (Drive) |

Before each action: **re-resolve** the element (`Resolve`) — check it still exists (`CurrentRuntimeId` equal), is
enabled, and its bbox moved less than 30 px; else return `ActionOutcome::Stale` (FR-23).
Ribbon buttons (Paint) report no runtime id. When it is empty both times, the name, control type and place must match.

### Events (for settle detection and diffs)
- Register on the UIA thread: `AddFocusChangedEventHandler`, `AddStructureChangedEventHandler` (subtree of target
  window), `AddPropertyChangedEventHandler` for `Name`, `ValueValue`, `ToggleState`, `ExpandCollapseState`,
  `AddAutomationEventHandler(UIA_Window_WindowOpenedEventId, root)`.
- Handlers only push a small `UiChange { kind, at: Instant }` to a `broadcast` channel. **Never** call UIA inside a
  handler.
- Unregister all handlers on shutdown (`RemoveAllEventHandlers`).

### Browsers / Electron
- Chromium exposes UIA when it detects an accessibility client; the first snapshot may be thin. If a Chromium window
  (`Chrome_WidgetWin_1` class) returns < 10 nodes, re-snapshot after 300 ms once.

## 3. Input (`skynet-input`)

### Keyboard
- Text: `SendInput` with `KEYEVENTF_UNICODE` per UTF-16 code unit (key down + key up), surrogate pairs sent as two
  units. Newline `\n` → `VK_RETURN`, `\t` → `VK_TAB`. Batch up to 64 INPUTs per `SendInput` call.
- Chords: virtual-key codes, modifiers down in order, key down/up, modifiers up in reverse order.
  Use `KEYEVENTF_EXTENDEDKEY` for arrows, Insert/Delete/Home/End/PageUp/PageDown, right Ctrl/Alt.
- Every injected INPUT sets `dwExtraInfo = SKYNET_SIGNATURE` (a constant, e.g. `0x534B_594E`) so the hook can tell
  ours from the user's (§4).
- Track held keys/buttons in a set; `release_all()` sends key-up/button-up for every held item.

### Mouse
- Map frame pixel → physical screen pixel: `sx = origin_x + x * scale_x`, `sy = origin_y + y * scale_y`
  (values from the `Frame`).
- Absolute move: `MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK`, normalized to
  `0..=65535` across the virtual screen (`SM_XVIRTUALSCREEN`, `SM_CXVIRTUALSCREEN`, …).
  `nx = ((sx - vx) * 65535) / (vw - 1)`.
- Click: move, down, up (count times, with 30 ms between for double-click). Wheel: `MOUSEEVENTF_WHEEL`, `mouseData`
  = notches × `WHEEL_DELTA` (120); horizontal `MOUSEEVENTF_HWHEEL`.
- Drag: down at `from`, move in 8 steps to `to` over 120 ms, up.
- Draw (`stroke.rs`): one press, then a position about every 6 px (3 ms apart, 2000 at most) along a Catmull-Rom curve
  through the points, or along straight lines. Every position is checked to still be on the target window; the stroke
  stops and the button is released when it is not, or when the kill switch fires.
- Switch (`windows_list.rs`): lists the windows Alt+Tab offers, front-most first, without Skynet's own. The titles are
  compared on this computer. The model learns only whether one fits and how many others do.

### Background-mode pixel input
- Pixel actions in Background mode use `PostMessageW` to the window under the point (`WindowFromPoint` →
  child via `ChildWindowFromPointEx`): `WM_LBUTTONDOWN/UP` with client coords. Works for classic Win32 apps; many
  modern apps ignore it. If the target is not a classic Win32 control, return `Refused("needs Drive mode")` and let the
  planner use an element action instead.
- `type` posts `WM_CHAR` to the focused classic control. `keys ctrl+end`, `ctrl+home` and `ctrl+a` become `EM_SETSEL` in a
  focused `Edit`/`RichEdit` control, so text can be added to a document without replacing it. Other shortcuts are refused.

### Open
- `ShellExecuteExW` with `SEE_MASK_NOASYNC`; for apps by name use the Start menu index: resolve via
  `shell:AppsFolder` AUMIDs (P1) or fall back to `ShellExecute("<name>")`. In Background mode pass `SW_SHOWNOACTIVATE`.

### UIPI limitation
- A normal-integrity process cannot inject into elevated windows. Detect target integrity
  (`OpenProcessToken` + `GetTokenInformation(TokenIntegrityLevel)`); if higher, return
  `Refused("target runs as administrator")`. `uiAccess=true` signing is Phase 5 (T5.3).

## 3a. File journal (`skynet-runtime/src/files.rs`)
- One thread per local drive with overlapped `ReadDirectoryChangesW` on the root and everything below it. It starts with
  the task (about 13 ms) and ends with it (`CancelIoEx`). Changes made after the start are not missed.
- Records file names only. Skips Windows and installer folders, the recycle bin, AppData except Temp, lock and temporary
  files. A rename from a temporary file counts as "saved", which is how Office writes.
- A full buffer, an unreadable drive or a mapped network drive marks the journal incomplete, so nobody concludes
  "nothing was saved". Empty card readers are ignored without a Windows message box.
- `documents(pid)`: existing files on the command line of the target process (`NtQueryInformationProcess`,
  `CommandLineToArgvW`), so the folder of the open document is known although the title only shows its name.

## 4. Guard: hooks, kill switch, user input (`skynet-guard`)

- Dedicated thread with `SetWindowsHookExW(WH_KEYBOARD_LL, …)` and `WH_MOUSE_LL`, then a `GetMessageW` loop.
  Raise thread priority (`SetThreadPriority(THREAD_PRIORITY_TIME_CRITICAL)`).
- Callbacks must return fast (< 1 ms; Windows removes slow hooks after `LowLevelHooksTimeout`). Only: read the struct,
  update atomics, `try_send` to a channel, `CallNextHookEx`.
- **Injected vs user:** an event is *ours* if `flags & LLKHF_INJECTED` (keyboard) / `LLMHF_INJECTED` (mouse) **and**
  `dwExtraInfo == SKYNET_SIGNATURE`. Injected events from other tools (e.g. assistive software) count as user input.
- **Kill switch:** two user `VK_ESCAPE` key-downs within 1000 ms → set `KILL` atomic + `watch` → executor stops before
  its next OS event, `release_all()`, model streams cancelled, overlay shows "Stopped". Swallow the second Esc
  (return 1) so the app under it does not get it. NFR-6: < 50 ms.
- **User input detection (Drive/Dry-run):** any user key-down, button-down, or mouse move > tolerance (default 8 px,
  "assistive" profile 40 px) → `UserInput` event → current command stops.
- **Push-to-talk:** hotkey hold detection (default Ctrl+Space): on down → `PttDown`, on release → `PttUp`. Swallow the
  Space while Ctrl is held so apps do not see it.
  The hotkey also works from a software keyboard or remote desktop while UI Automation acts for Skynet, when other
  unsigned injected keys are attributed to that call.
- If either hook fails to install: `GuardStatus::Degraded`; live modes (Background/Drive) must refuse to start.
- Watchdog: a timer checks the hook thread heartbeat every 2 s; if stale, re-install hooks; if that fails → kill.
- Hook liveness: Windows silently unhooks a slow low-level hook while the thread keeps running, so the heartbeat
  alone cannot see it. On every heartbeat tick compare `GetLastInputInfo().dwTime` with the newest hook event time
  (`KBDLLHOOKSTRUCT::time` / `MSLLHOOKSTRUCT::time`); input the hooks did not see for ≥ 1 s → re-install hooks.
- Esc auto-repeat (Esc held down) does not count as a second press for the kill switch.
