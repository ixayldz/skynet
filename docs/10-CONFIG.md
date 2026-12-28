# 10 — Configuration, Paths, CLI

## 1. Paths
| What | Path |
|---|---|
| Config | `%APPDATA%\Skynet\skynet.toml` |
| Policy | `%APPDATA%\Skynet\policy.toml` |
| Logs (tracing) | `%LOCALAPPDATA%\Skynet\logs\skynet.log` (daily rotation, 7 days) |
| Runs (JSONL timings) | `%LOCALAPPDATA%\Skynet\runs\<session>.jsonl` |
| Audit | `%LOCALAPPDATA%\Skynet\audit\YYYY-MM-DD.jsonl` |
| Recipes | `%LOCALAPPDATA%\Skynet\recipes\*.toml` |
| Model caps cache | `%LOCALAPPDATA%\Skynet\caps.json` |
| Planner model notes (optional) | `%APPDATA%\Skynet\prompts\models\<vendor>.md` |
| Local models | `%LOCALAPPDATA%\Skynet\models\` |
Use the `directories` crate (`ProjectDirs::from("", "", "Skynet")`) — do not hardcode. `SKYNET_HOME` env var overrides
all paths (used by tests).

### Profile compatibility

- New installations use Skynet. `SKYNET_HOME` takes precedence over `JARVIS_HOME`. An explicit home
  confines all reads to that location and looks for `skynet.toml` before `jarvis.toml`.
- Without an override, a missing Skynet roaming or local directory falls back to the corresponding
  Jarvis directory. The old config and policy files can also be used when those files are missing in
  the new roaming folder. Edits update the resolved file in place. No files are moved automatically.
- Configuration overrides prefer `SKYNET_*` over the old `JARVIS_*` names. The MCP token also accepts
  `JARVIS_MCP_TOKEN` as a fallback. Use the new names for build options, diagnostics and experimental flags.
- New keys use the Skynet credential service. A key found only under Jarvis remains there when updated.
  Explicitly deleting a provider key removes both records, so an older value cannot reappear.
- The Skynet MSIX has its own Windows application identity. Package-private files from an old
  installation may be isolated by Windows. Keep backups of your settings and policy.

## 2. `skynet.toml` (all keys optional; defaults shown)
```toml
language = "auto"                 # auto | tr | en (UI + STT hint + reply language)
mode = "background"               # app default; CLI default is always dry-run

[models]
planner = "anthropic:claude-sonnet-5-5"
decider = "heuristic"             # heuristic | <provider string> | local:<onnx model>
# For a trusted local transcription server the panel also offers this exact value.
# stt = "openai-compatible:whisper-1@http://127.0.0.1:8000/v1"
stt = "openai-compatible:whisper-1@https://api.openai.com/v1"   # or "deepseek:asr" (DeepSeek key, Turkish works), "openai:gpt-transcribe"
tts = "windows"                   # windows | openai:gpt-4o-mini-tts | openai-compatible:model@https://host/v1
fallback_planner = ""             # used on Auth/Overloaded errors of the planner

[models.overrides."ollama:*"]     # merge into capability registry
tool_mode = "line_grammar"

[perception]
private_mode = false
private_app = ""                  # process name, e.g. "OUTLOOK.EXE"
max_elements = 400
max_depth = 12
image_policy = "auto"             # auto | always | never
image_max_edge = 1280
jpeg_quality = 75

[brain]
max_turns = 15
max_actions = 120
turn_timeout_s = 120
task_timeout_s = 600
speculative_start = true
# For partial transcript planning, also set SKYNET_SPECULATIVE_START=1 and configure a model decider.
# A partial may cause additional billed requests. Final text and planner context must match before reuse.

[settle]
min_ms = 30
quiet_ms = 120
max_ms = 3000

[safety]
confirmations = true
confirm_timeout_s = 10
risk_threshold = 0.7
pointer_tolerance = "normal"      # normal (8 px) | assistive (40 px)
allow_drive_mode = false

[hotkeys]
push_to_talk = "ctrl+space"       # [ctrl|alt|shift|win+]key; key = a-z, 0-9, space, f1-f24 (a bare key only for f1-f24)
kill = "esc esc"                  # fixed, shown for documentation; not changeable

[audio]
input_device = "default"
tts_enabled = true

[mcp]
http_enabled = false
http_addr = "127.0.0.1:8766"      # token comes from Credential Manager entry "Skynet/mcp"

# MCP servers whose tools the planner and `mcp` lines may use instead of the GUI (T5.7). Started by
# `skynet run`, `skynet listen --run`, `skynet live` and `skynet mcp` as child processes (stdio).
# `command` must be an .exe; for npx/.cmd scripts use
# command = "cmd" with args = ["/c", "npx", ...]. Tools in `allow` run without a confirmation ("*" = all);
# every other tool asks first.
[mcp.servers.files]
command = "cmd"
args = ["/c", "npx", "-y", "@modelcontextprotocol/server-filesystem", "C:\\Users\\me\\Documents"]
allow = ["read_file", "list_directory"]

[logging]
level = "info"
```
Every key can be overridden by env var `SKYNET_<SECTION>_<KEY>` (e.g. `SKYNET_MODELS_PLANNER`).
Use `figment` (TOML + env) or `config` crate; validate on load and print **all** errors in plain language.

### Panel files

In the configuration directory, `panel.toml` stores `tr`, `remember_mode`, `guide`, `economy` and
`economy_model`. Only Guide and Dry run can be remembered. The optional economy model is a bare catalog
ID. When enabled for desktop tasks and `skynet run`, short single-step commands can use that compatible
model or a catalog model tagged `cheap`. Explicit planner selection, reflexes, local servers, model
overrides and custom deployments bypass selection. The provider and endpoint stay fixed. Catalog
tags are hints and do not guarantee a particular bill.

`schedule.json` stores task text in plain text, Unix time, repetition interval and enabled state.
Never put passwords, personal data or API keys in a schedule. Missed tasks wait for review.

## 3. Secrets
Windows speech stays local by default. Choosing a cloud TTS provider sends spoken text from
`say`, `run` and `listen` to that provider and may incur charges. Speech is AI-generated.
The adapter requests the `alloy` voice and raw 24 kHz mono PCM. Only the exact base
`https://api.openai.com/v1` uses the OpenAI key. Other compatible bases use the separate
`openai-compatible` key if set. HTTP is allowed only on loopback. `say --voices` lists Windows voices.
Transcription uses the same endpoint and credential rules. Other named STT vendors use their
catalog base. For custom transcription URLs use `openai-compatible:model@https://host/v1`.
Neither speech adapter follows redirects.

`keyring` entries: service `Skynet`, usernames = vendor ids: `openai`, `anthropic`, `gemini`, `openrouter`,
`openai-compatible`, `deepseek`, `zai`, `minimax`, `qwen`, `mcp`. Env vars win: `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`,
`GEMINI_API_KEY`, `OPENROUTER_API_KEY`, `OPENAI_COMPATIBLE_API_KEY`, `DEEPSEEK_API_KEY`, `ZAI_API_KEY`,
`MINIMAX_API_KEY`, `DASHSCOPE_API_KEY` (qwen). The list of vendors and key names comes from the vendor catalog
(`04-MODEL-ADAPTERS.md` §1a), so a vendor added there needs no code change here.

Private mode pins reads to `private_app` before collecting UI Automation data. Monitor capture and live
desktop evaluations are disabled. The doctor skips desktop probes. Only UI Automation actions within
the approved window are available for desktop control. Drive also requires that window to have focus.
Raw input, launching apps, and pixel fallbacks are unavailable while private mode is active.

## 4. CLI (`apps/skynet-cli`, binary `skynet`, `clap` derive)

- `skynet desktop` opens the same native panel as `skynet-desktop.exe`.
- `skynet office <operation> [--drive]` gives three seconds to focus a supported window. Choose
  `excel-goto`, `excel-next-sheet`, `word-find`, `word-select-all`, `browser-find`, `browser-address`
  or `browser-next-tab`. Browser commands support Chrome, Edge and Firefox. The default is a dry run.
  Live shortcuts require Drive permission and the standard guard and policy checks. A changed foreground
  window or process cancels the command.
| Command | Purpose | Phase |
|---|---|---|
| `skynet doctor [--model <p>]` | OS build, DPI, hooks, UIA, capture, mic, keys present (names only), optional model probe (one fixed text request, no screen data, 15 s limit, may incur provider charges) | 0/1 |
| `skynet uia dump [--hwnd H] [--json]` | print the observation text of the foreground window (after 3 s countdown) | 0 |
| `skynet capture [--out f.jpg] [--window]` | capture one frame, print timings | 0 |
| `skynet input type "<text>"` / `skynet input keys <chord>` / `skynet input click X Y` | Drive input test via the safety gate (opt-in `allow_drive_mode`, Esc twice to stop, 3 s countdown) | 0 |
| `skynet act "<line>" [--mode m]` | snapshot foreground window, run one IR line through gate + executor | 0/1 |
| `skynet guard test` | shows hook events live; Esc×2 prints KILL | 0 |
| `skynet run "<task>" [--mode dry-run\|background\|drive\|guide] [--planner p] [--decider d] [--hwnd H] [--no-overlay] [--no-reflex]` | run a task; short commands ("aşağı kaydır", "yeni sekme", "dur") run as reflexes without a model (`--no-reflex` sends everything to the planner) | 1/4 |
| `skynet listen [--run [--hands-free]] [--mode m] [--planner p] [--stt s] [--lang auto\|tr\|en] [--hwnd H]` | push-to-talk: hold `[hotkeys] push_to_talk`, speak, release → transcript (and a task with `--run`); `--hands-free` keeps the microphone open instead (`08-AUDIO.md` §5); replaces the planned `run --voice` | 2 |
| `skynet stt <file.wav> [--stt s] [--lang l] [--no-trim]` | transcribe a recording (VAD-trimmed) | 2 |
| `skynet say "<text>" [--lang tr\|en\|auto] [--stop-after ms]` / `skynet say --voices` | speak with a Windows voice / list voices; `--stop-after` prints how fast playback stops | 2 |
| `skynet mic list` / `skynet mic record [--seconds n] [--out f.wav] [--device d]` | list microphones / record a 16 kHz WAV | 2 |
| `skynet keys set <provider>` / `skynet keys list` | store key in Credential Manager (hidden prompt) / list names | 1 |
| `skynet models [<vendor>]` | list catalog vendors, or a vendor's curated + live models with the recommended one marked | 1 |
| `skynet replay <runs.jsonl>` | latency table | 1 |
| `skynet run "<task>" --no-model` | Use only local reflexes and enabled routine templates. No provider, credential lookup, MCP client, synthesized speech or planner fallback. Target apps retain their own connectivity. | 7 |
| `skynet run "<task>" --mode background --expect-file "C:\Reports\new.csv"` | Check a user-supplied path before live execution and require a new nonempty regular file at completion. No recipe replay or recording. The field is separate from the task text. Does not prove contents or authorship. | 7 |
| `skynet eval [--suite s] [--planner p] [--decider d] [--repeat n] [--only id] [--desktop] [--yes] [--dir path]` | Run eval tasks, write a report under the data directory. Use `--validate` alone with suite selection for a local definition check. | 1/5/7 |
| `skynet compare first.json second.json [more.json ...]` | Compare complete, matching Skynet eval reports locally. The first report is the baseline. | 7 |
| `skynet mcp [--http] [--allow-live] [--mode M] [--planner P] [--decider D] [--no-overlay]` | MCP server: stdio, or `POST /mcp` on `[mcp] http_addr` (loopback only; needs `http_enabled = true` and a token from `skynet keys set mcp` or `SKYNET_MCP_TOKEN`, ≥ 16 characters). Tools: `observe`, `run_task`, `task_status`, `act`, `stop`, `set_mode`; live modes only with `--allow-live` (kill switch required) | 5 |
| `skynet live [--provider openai[:model]\|gemini[:model]] [--mode m] [--hwnd H] [--voice v] [--barge-in] [--images] [--yes] [--no-overlay]` | realtime voice session (OpenAI Realtime / Gemini Live); key from `skynet keys set openai\|gemini` | 5 |
| `skynet recipes list\|show <id>\|rm <id>` | manage saved routines (recorded after verified background/drive tasks, replayed without a model; `skynet run --no-recipe` skips them) | 4 |

All live commands that inject input show a 3 s countdown and print "Esc twice to stop".
Exit codes: 0 ok, 1 task failed, 2 usage/config error, 3 environment problem (doctor would fail), 130 stopped by user.

## Client connections

Run `skynet connect` to preview all six user-level connections, or use **Settings → Connect your AI client**.
Keep the extracted files together at their permanent location before registering. Select a host and review
the executable path. Registration allows that host to start Skynet and request screen data. Even dry run
can expose the current window to the host and its provider. Approve only a trusted host on a private PC.

```powershell
.\skynet.exe connect codex
.\skynet.exe connect codex --apply
.\skynet.exe connect claude --apply
```

The first command is read-only. The next two are independent examples. Run only the registration you want.
Skynet calls the installed official [Codex](https://developers.openai.com/codex/mcp) or
[Claude Code](https://code.claude.com/docs/en/mcp) executable on PATH during setup.
An existing entry can prevent registration. Review it in the host before removing it.
To disconnect, run `codex mcp remove skynet` or `claude mcp remove --scope user skynet`.

The other hosts use their default JSON location. Previewing shows the JSON and the destination.
Use `--apply` only for a new file. For an existing file, merge the single skynet entry in the host editor.
To disconnect, remove only that entry. Check the location manually if you use a custom profile.

| Client argument | User file | Entry |
| --- | --- | --- |
| [cursor](https://cursor.com/docs/context/mcp) | `~/.cursor/mcp.json` | `mcpServers.skynet` |
| [antigravity](https://antigravity.google/docs/mcp/) | `~/.gemini/config/mcp_config.json` | `mcpServers.skynet` |
| [opencode](https://opencode.ai/docs/mcp-servers/) | `~/.config/opencode/opencode.json` | `mcp.skynet` |
| [kiro](https://kiro.dev/docs/mcp/configuration/) | `~/.kiro/settings/mcp.json` | `mcpServers.skynet` |

Restart the host. Check that it lists `observe`, `act`, `run_task`, `task_status`, `stop` and `set_mode`.
The client manages sign-in, account, plan, usage and billing. It chooses steps with `observe` and `act`.
This registration launches `skynet mcp --no-model`, disabling Skynet's own provider fallback, speech output
and nested tool servers. Only local reflexes are available through `run_task` in this configuration.
Regular panel tasks retain their own planner settings.

The initial mode is dry run. To permit the client to **switch to live input**, explicitly select that option
before registering or include `--allow-live` with the chosen client. Live access requires the keyboard hook,
and risky actions still require local confirmation. Press Esc twice to stop. Quit existing host sessions
after removing or downgrading access. Registration changes only affect new sessions.

After an offline release build, `scripts/test-connections.ps1` checks initialization, tool discovery and live
refusal without reading the screen. `-Clients` also exercises the two installed CLIs in separate test profiles.
