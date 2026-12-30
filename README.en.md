# Skynet

[Türkçe](README.md) · [Website (Turkish)](https://ixayldz.github.io/skynet/) · [Windows x64 portable alpha](https://github.com/ixayldz/skynet/releases/tag/v0.1.0-alpha.9)

**Talk to your PC. It does the work.**
A fast, open, model-agnostic voice + screen agent for Windows, written in Rust.

- **Any model:** DeepSeek, Anthropic, OpenAI, Google Gemini, OpenRouter, Z.ai (GLM), MiniMax, Qwen, any
  OpenAI-compatible server, or a model on your own machine (Ollama, LM Studio).
- **Semantic first:** acts on UI elements through Windows UI Automation (`invoke e12`, `set e11 "kedi"`) and uses
  pixels only when it has to. Far fewer tokens per step than screenshot-only agents.
- **Fast by design:** one Rust process, actions streamed and run line by line, event-driven settling instead of
  sleeps, instant reflex commands, and recipes that replay a finished task without calling a model.
- **You stay in control:** dry-run by default, Background mode keeps your mouse free, a confirmation pill before
  anything irreversible, screen text is treated as data (never as instructions), and **Esc twice stops everything**.
- **Turkish and English** for voice, typing and replies.

### New in alpha.9

Fixes from live trials with DeepSeek in real programs ([results and limits](docs/STATUS.md)):

- Still, maximized windows can be captured, and DeepSeek V4.1 Flash now receives screenshots.
- Ribbon buttons without a system id, as in Paint, can be pressed by name.
- Plain Windows paths open on the first try, and Skynet can keep working in a file it opened from File Explorer.
- Simple straight-line pencil drawings in Paint. Quality varies between runs and curves are not supported.
- When stuck, Skynet asks in the selected language.

### New in alpha.8

The [offline Windows setup](docs/RELEASE.md) adds a Start menu shortcut for the current user.
In Settings, **Connect your AI client** registers Skynet tools with an external MCP host.
Your host controls account and model access, and can see screen data even in dry run.
[Connection guide](docs/10-CONFIG.md#client-connections). In push-to-talk, **Start while I speak**
can send up to three extra audio clips and model requests. Opening a known app and scrolling can start
before you finish. Every other action waits for the final transcript.
Select a run in History to inspect its timeline or copy Markdown, HTML or JSON without task text or arguments.

While a task runs, just say what should change: “no, make it blue”, “also add the date”, “never mind”.
In a hands-free session add the name. To go on in a window that is already open, name it. Skynet shows its
title and asks before reading it. In Drive mode it draws circles and curves in one stroke.

For a separate request while waiting for a planner reply, say “Skynet, instead, open Word” to replace the task or “Skynet,
meanwhile, summarize this window” to pause and return after success. Give a complete request. Earlier
actions stay in effect. Up to three tasks can wait. Esc twice stops the session. See [voice limits](docs/08-AUDIO.md).
Choose **What is this?** on the Task page, keep the panel focused, point at a control and press F8
for a local explanation. Password and edit fields, unsupported controls and private mode are excluded.

**Whisper · Local only** uses an existing trusted transcription server at `http://127.0.0.1:8000/v1`
without cloud fallback. Planner and speech output settings are independent. No server is bundled.
**History → Copy report (Markdown)** copies step numbers, modes, known commands, step results and elapsed
times. Review task completion separately. Long tasks can now compact old screens locally while retaining
the action trail and a complete current screen.

<img src="docs/images/panel-tr.png" width="820" alt="The Skynet panel while it listens (Turkish)">

> **Status: alpha.** The CLI works end to end (text and push-to-talk tasks, overlay, guide mode, reflexes, recipes,
> MCP server, live voice sessions, MSIX packaging). The alpha.9 ZIP includes the native Windows panel and CLI.
> Local Whisper and the ONNX decision model are pending.

Launch `skynet-desktop.exe` or `skynet.exe desktop`. Choose a planner and language in Settings, review a task in
Dry run, then switch to its window within three seconds. Even simulations can send screen data to a cloud provider.
The panel can also take spoken tasks: press **Speak**, choose a way, then click the target window and talk.
**With the key**, hold Ctrl+Space to talk, answer questions and confirm. **Without a key**, the microphone stays on for the
session: start with "Skynet, …"; for 30 seconds after an answer the name is not needed, and only "Skynet yes" approves a
risky step by voice. All speech in the room then goes to the recognition service. Recognition works with a DeepSeek or
an OpenAI key (Settings, Speech recognition). Skynet remembers your last request, so "the same for Mehmet" works. It lists
the files it wrote and does not count a task as done while the file is missing or in another place. Drive mode explains itself and can be turned on when first chosen.
Closing the window keeps the tray icon active. Right-click it to stop a task or quit. Routines supports editing
UI Automation steps. Scheduled tasks queue for review, including missed occurrences at startup.

Optional economy routing stays with the same provider and uses catalog hints or a chosen model, without live prices.
See `skynet office --help` for app shortcuts and `skynet live --barge-in` for duplex audio with echo reduction.

In a current build, enable **No model** or try `skynet run "scroll down" --no-model`. Only quick commands and
enabled routine templates are eligible. There is no provider, TTS, MCP or planner fallback. Apps retain their
own network access. Live tasks can require a new nonempty output file via `--expect-file` or the panel.
This disables recipes and checks file creation and size only. Unverified completion returns a nonzero CLI exit.
Validate the 14 bilingual task definitions offline with `skynet eval --suite bilingual --validate`.
Compare complete runs with `skynet compare before.json after.json`.
Only the [App Installer distribution](docs/RELEASE.md) supports automatic updates.
> See [implementation status](docs/STATUS.md) and [performance measurements](docs/BENCHMARKS.md).

## Upgrading from Jarvis

Use `skynet.exe` for commands and update the executable path in any MCP clients or shortcuts.
Existing unpackaged profiles can continue using their settings and Windows credentials.
See [profile compatibility](docs/10-CONFIG.md#profile-compatibility) for precedence and package isolation.

## Preview the desktop panel

With Node 24 already installed, run `node apps/skynet-desktop/build.mjs` and open
`apps/skynet-desktop/dist/index.html` in a browser. No package installation or internet connection
is needed. Explore setup, settings and the Turkish or English panel. This local preview cannot
operate Windows, record audio, store keys or write settings. The release executable runs the CLI.

## Install

- **Portable ZIP** — Extract the Windows x64 archive from [Releases](https://github.com/ixayldz/skynet/releases/tag/v0.1.0-alpha.9). Launch `skynet-desktop.exe` for the desktop panel. For the CLI, open PowerShell in the extracted folder and run `.\skynet.exe --help`. Use `.\skynet.exe` in place of `skynet` in the examples below unless the folder is on PATH. This alpha is unsigned. Check the published SHA-256 digest before running it. Microsoft Visual C++ Redistributable x64 may be required.
- **From source:** Windows 10 2004+ or Windows 11, Rust stable (MSVC), Visual Studio Build Tools with
  "Desktop development with C++":
  ```
  cargo build --release
  target\release\skynet.exe doctor
  ```

## Quick start

Even dry-run may send the task, UI text and screenshots to the selected provider. Start with a test window. Select a planner matching your stored key before running the examples below.

```
skynet doctor                         # checks hooks, UI Automation, capture, config, keys
skynet models                         # vendors and recommended models
skynet keys set deepseek              # key goes to Windows Credential Manager (never to files or logs)
skynet run "Notepad'ı aç ve merhaba yaz"                       # dry-run: shows what it would do
skynet run "Notepad'ı aç ve merhaba yaz" --mode background     # does it (asks first)
skynet run "how do I turn on dark mode?" --mode guide          # shows you on screen, does not act
skynet listen --run --mode background                          # hold Ctrl+Space and speak (needs an STT key)
skynet listen --run --hands-free --stt deepseek:asr            # no key to hold: "Skynet, ..." (dry-run)
```

The planner model comes from `skynet.toml` (`[models] planner`, default `anthropic:claude-sonnet-5-5`); set it to the
vendor whose key you stored, e.g. `planner = "deepseek:deepseek-flash"`, or pass `--planner vendor:model` to a task. [`docs/MODELS.md`](docs/MODELS.md) compares the current models. Configuration reference: [`docs/10-CONFIG.md`](docs/10-CONFIG.md).

## Modes

| Mode | What happens |
|---|---|
| `dry-run` (default) | Every action is planned, checked by the safety policy and shown; nothing is done. |
| `guide` | Skynet explains and points at controls on your screen; it does not act. |
| `background` | Acts through UI Automation without moving your mouse or keyboard focus. |
| `drive` | May also move the pointer and type (off until `[safety] allow_drive_mode = true`). |

Live modes refuse to start unless the Esc×2 kill switch hook is installed.

## Use Skynet from other agents (MCP)

`skynet mcp` is an MCP server (stdio; `--http` for a token-protected localhost endpoint) with the tools `observe`,
`act`, `run_task`, `task_status`, `stop` and `set_mode`. With Claude Code:

```
claude mcp add skynet -- skynet mcp
```

or in an MCP client's JSON config: `{"mcpServers": {"skynet": {"command": "skynet", "args": ["mcp"]}}}`. Clients start
in dry-run; live modes need `skynet mcp --allow-live`, and confirmations are always answered by you, never by the
client.

## Live voice

`skynet live` (OpenAI Realtime or `--provider gemini` for Gemini Live) keeps a voice conversation open: talk, it
answers aloud, looks at the window you choose and acts through the same safety gate. Esc twice ends it.

## Documentation

- Users: this README, [`docs/10-CONFIG.md`](docs/10-CONFIG.md), [`docs/06-SAFETY.md`](docs/06-SAFETY.md),
  [`docs/RELEASE.md`](docs/RELEASE.md). [Website](https://ixayldz.github.io/skynet/), source in [`site/`](site/).
- Contributors and coding agents: start with [`AGENTS.md`](AGENTS.md), then [`docs/00-VISION.md`](docs/00-VISION.md).

## License

[MIT](LICENSE). The embedded Silero VAD model retains its [own notice](crates/skynet-audio/models/LICENSE-silero-vad).
