# 00 — Vision

## One sentence
Skynet lets anyone use a Windows PC by talking or typing what they want, and does it faster than they could by hand,
with any AI model they choose, while they stay in full control.

## The problem
- Windows users can choose among [Skydive](https://help.openai.com/en/articles/20001745-using-skydive-on-mac-and-windows),
  [Freefall](https://github.com/walidboulanouar/freefall) and other computer-use agents.
  [NOCA](https://github.com/NVIDIA/NOCA) offers a research baseline for tool use and evaluation.
- Our focus is repeatable Windows work in Turkish and English, with user-controlled model access and
  independently checkable outcomes. See the [acceptance plan](REKABET-PLANI.md).

## The product
A tray app + overlay for Windows. Hold **Ctrl+Space** and say "rename all photos in Downloads from today with the date",
or "reply to Ayşe's last mail and say I'll be there at 5", or "how do I add a pivot table?" — Skynet either **does it**
(Background/Drive mode) or **shows you** (Guide mode).

## Who it is for
1. **Power users / developers** who want hands-free automation and pick their own models (including local, private).
2. **Accessibility users** (motor impairments, RSI, low vision) who need voice-first full PC control.
3. **Non-technical users** who need guidance ("where is this setting?") — Guide mode.
4. **Other agents** (Claude Code, Codex, Cursor) that need to operate Windows GUIs — via MCP.

## How Skynet wins (differentiators)

| # | Differentiator | Why it matters |
|---|---|---|
| 1 | **Windows-native, Rust, one process** | No IPC hop, no GC pauses, single signed installer, < 150 MB RAM |
| 2 | **UIA-first, pixels as fallback** | 10–50× fewer tokens per step, element references instead of guessed coordinates |
| 3 | **Three-tier brain** (reflex / local / planner) | Simple commands in < 15 ms; small questions on a local GPU model; big model only plans |
| 4 | **Recipes** | A task done once can be replayed without a model, verified step by step: repeat tasks in < 100 ms per step |
| 5 | **Any model** | Action IR + capability registry; adapters for OpenAI, Anthropic, Gemini, OpenAI-compatible, local ONNX |
| 6 | **Event-driven settling** | Waits on UIA events and frame changes, never fixed sleeps |
| 7 | **Prompt-injection aware safety** | Screen text is untrusted data; confirmations for irreversible actions; un-disableable deny rules and kill switch |
| 8 | **Published numbers** | WindowsAgentArena + own task set, success rate and latency per model, in CI |
| 9 | **Turkish and English first-class** | Voice, typing (Unicode injection independent of keyboard layout), prompts |

## Non-goals (v1)
- macOS / Linux.
- Mobile.
- Controlling games or apps with anti-cheat.
- Running tasks while the PC is locked or on another desktop.
- Being a general chatbot. Skynet understands everyday speech and answers a short question, but its job is the computer.

## Success at v1.0
- A user installs one signed installer, picks a model, and completes 20 everyday tasks by voice with no setup help.
- p50 voice-end → first action < 700 ms with a cloud model.
- Published WindowsAgentArena score for at least 3 models.
- Zero known ways for on-screen text to trigger an unconfirmed irreversible action.
