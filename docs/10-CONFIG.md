# 10 — Configuration, Paths, CLI

## 1. Paths
| What | Path |
|---|---|
| Config | `%APPDATA%\Jarvis\jarvis.toml` |
| Policy | `%APPDATA%\Jarvis\policy.toml` |
| Logs (tracing) | `%LOCALAPPDATA%\Jarvis\logs\jarvis.log` (daily rotation, 7 days) |
| Runs (JSONL timings) | `%LOCALAPPDATA%\Jarvis\runs\<session>.jsonl` |
| Audit | `%LOCALAPPDATA%\Jarvis\audit\YYYY-MM-DD.jsonl` |
| Recipes | `%LOCALAPPDATA%\Jarvis\recipes\*.toml` |
| Model caps cache | `%LOCALAPPDATA%\Jarvis\caps.json` |
| Planner model notes (optional) | `%APPDATA%\Jarvis\prompts\models\<vendor>.md` |
| Local models | `%LOCALAPPDATA%\Jarvis\models\` |
Use the `directories` crate (`ProjectDirs::from("", "", "Jarvis")`) — do not hardcode. `JARVIS_HOME` env var overrides
all paths (used by tests).

## 2. `jarvis.toml` (all keys optional; defaults shown)
```toml
language = "auto"                 # auto | tr | en (UI + STT hint + reply language)
mode = "background"               # app default; CLI default is always dry-run

[models]
planner = "anthropic:claude-sonnet-5-5"
decider = "heuristic"             # heuristic | <provider string> | local:<onnx model>
stt = "openai-compatible:whisper-1@https://api.openai.com/v1"
tts = "windows"                   # windows | <provider string>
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
# For partial transcript planning, also set JARVIS_SPECULATIVE_START=1 and configure a model decider.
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
http_addr = "127.0.0.1:8766"      # token comes from Credential Manager entry "Jarvis/mcp"

# MCP servers whose tools the planner and `mcp` lines may use instead of the GUI (T5.7). Started by
# `jarvis run`, `jarvis listen --run`, `jarvis live` and `jarvis mcp` as child processes (stdio).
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
Every key can be overridden by env var `JARVIS_<SECTION>_<KEY>` (e.g. `JARVIS_MODELS_PLANNER`).
Use `figment` (TOML + env) or `config` crate; validate on load and print **all** errors in plain language.

## 3. Secrets
`keyring` entries: service `Jarvis`, usernames = vendor ids: `openai`, `anthropic`, `gemini`, `openrouter`,
`openai-compatible`, `deepseek`, `zai`, `minimax`, `qwen`, `mcp`. Env vars win: `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`,
`GEMINI_API_KEY`, `OPENROUTER_API_KEY`, `OPENAI_COMPATIBLE_API_KEY`, `DEEPSEEK_API_KEY`, `ZAI_API_KEY`,
`MINIMAX_API_KEY`, `DASHSCOPE_API_KEY` (qwen). The list of vendors and key names comes from the vendor catalog
(`04-MODEL-ADAPTERS.md` §1a), so a vendor added there needs no code change here.

Private mode pins reads to `private_app` before collecting UI Automation data. Monitor capture and live
desktop evaluations are disabled. The doctor skips desktop probes. Only UI Automation actions within
the approved window are available for desktop control. Drive also requires that window to have focus.
Raw input, launching apps, and pixel fallbacks are unavailable while private mode is active.

## 4. CLI (`apps/jarvis-cli`, binary `jarvis`, `clap` derive)
| Command | Purpose | Phase |
|---|---|---|
| `jarvis doctor [--model <p>]` | OS build, DPI, hooks, UIA, capture, mic, keys present (names only), optional model probe (one fixed text request, no screen data, 15 s limit, may incur provider charges) | 0/1 |
| `jarvis uia dump [--hwnd H] [--json]` | print the observation text of the foreground window (after 3 s countdown) | 0 |
| `jarvis capture [--out f.jpg] [--window]` | capture one frame, print timings | 0 |
| `jarvis input type "<text>"` / `jarvis input keys <chord>` / `jarvis input click X Y` | Drive input test via the safety gate (opt-in `allow_drive_mode`, Esc twice to stop, 3 s countdown) | 0 |
| `jarvis act "<line>" [--mode m]` | snapshot foreground window, run one IR line through gate + executor | 0/1 |
| `jarvis guard test` | shows hook events live; Esc×2 prints KILL | 0 |
| `jarvis run "<task>" [--mode dry-run\|background\|drive\|guide] [--planner p] [--decider d] [--hwnd H] [--no-overlay] [--no-reflex]` | run a task; short commands ("aşağı kaydır", "yeni sekme", "dur") run as reflexes without a model (`--no-reflex` sends everything to the planner) | 1/4 |
| `jarvis listen [--run] [--mode m] [--planner p] [--stt s] [--lang auto\|tr\|en] [--hwnd H]` | push-to-talk: hold `[hotkeys] push_to_talk`, speak, release → transcript (and a task with `--run`); replaces the planned `run --voice` | 2 |
| `jarvis stt <file.wav> [--stt s] [--lang l] [--no-trim]` | transcribe a recording (VAD-trimmed) | 2 |
| `jarvis say "<text>" [--lang tr\|en\|auto] [--stop-after ms]` / `jarvis say --voices` | speak with a Windows voice / list voices; `--stop-after` prints how fast playback stops | 2 |
| `jarvis mic list` / `jarvis mic record [--seconds n] [--out f.wav] [--device d]` | list microphones / record a 16 kHz WAV | 2 |
| `jarvis keys set <provider>` / `jarvis keys list` | store key in Credential Manager (hidden prompt) / list names | 1 |
| `jarvis models [<vendor>]` | list catalog vendors, or a vendor's curated + live models with the recommended one marked | 1 |
| `jarvis replay <runs.jsonl>` | latency table | 1 |
| `jarvis eval [--suite s] [--planner p] [--decider d] [--repeat n] [--only id] [--desktop] [--yes] [--dir path]` | run eval tasks, write report (`<data>/eval/eval-report-<date>.md` + `.json`); `--desktop` also runs tasks that use your own Notepad/Calculator/Explorer | 1/5 |
| `jarvis mcp [--http] [--allow-live] [--mode M] [--planner P] [--decider D] [--no-overlay]` | MCP server: stdio, or `POST /mcp` on `[mcp] http_addr` (loopback only; needs `http_enabled = true` and a token from `jarvis keys set mcp` or `JARVIS_MCP_TOKEN`, ≥ 16 characters). Tools: `observe`, `run_task`, `task_status`, `act`, `stop`, `set_mode`; live modes only with `--allow-live` (kill switch required) | 5 |
| `jarvis live [--provider openai[:model]\|gemini[:model]] [--mode m] [--hwnd H] [--voice v] [--barge-in] [--images] [--yes] [--no-overlay]` | realtime voice session (OpenAI Realtime / Gemini Live); key from `jarvis keys set openai\|gemini` | 5 |
| `jarvis recipes list\|show <id>\|rm <id>` | manage saved routines (recorded after verified background/drive tasks, replayed without a model; `jarvis run --no-recipe` skips them) | 4 |

All live commands that inject input show a 3 s countdown and print "Esc twice to stop".
Exit codes: 0 ok, 1 task failed, 2 usage/config error, 3 environment problem (doctor would fail), 130 stopped by user.
