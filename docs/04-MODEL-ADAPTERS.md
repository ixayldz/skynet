# 04 — Model Adapters (model-agnostic layer)

Crate: `skynet-models`. No vendor SDKs. HTTP via `reqwest` (rustls, http2, stream), WebSocket via `tokio-tungstenite`.

> **Before implementing each adapter, read the provider's current official API reference.** This document fixes the
> *shape* of our abstraction; endpoint details, event names and headers must be checked against current docs and any
> difference written to `STATUS.md`.

## 1. Provider string
`vendor:model[@base_url]` — split on the FIRST `:` only (model ids may contain `:`), and on the LAST `@` for the base URL. E.g. `anthropic:claude-sonnet-5-5`, `openai:<model>`, `gemini:<model>`,
`openrouter:anthropic/claude-haiku-5-5`, `ollama:qwen3-vl:8b`, `openai-compatible:my-model@http://127.0.0.1:8000/v1`,
`fake:script.txt`.

| vendor | adapter | default base URL | auth |
|---|---|---|---|
| `openai` | `OpenAiResponses` | `https://api.openai.com/v1` | `Authorization: Bearer $OPENAI_API_KEY` |
| `anthropic` | `AnthropicMessages` | `https://api.anthropic.com/v1` | `x-api-key`, `anthropic-version` header |
| `gemini` | `Gemini` | `https://generativelanguage.googleapis.com/v1beta` | `x-goog-api-key` |
| `openrouter` | `OpenAiCompatible` | `https://openrouter.ai/api/v1` | Bearer `$OPENROUTER_API_KEY` |
| `ollama` | `OpenAiCompatible` | `http://127.0.0.1:11434/v1` | none |
| `lmstudio` | `OpenAiCompatible` | `http://127.0.0.1:1234/v1` | none |
| `vllm` | `OpenAiCompatible` | `http://127.0.0.1:8000/v1` | optional |
| `llamacpp` | `OpenAiCompatible` | `http://127.0.0.1:8080/v1` | none |
| `openai-compatible` | `OpenAiCompatible` | from `@base_url` (required) | optional `$OPENAI_COMPATIBLE_API_KEY` |
| `deepseek` | `OpenAiCompatible` | `https://api.deepseek.com` | Bearer `$DEEPSEEK_API_KEY` |
| `zai` (GLM) | `OpenAiCompatible` | `https://api.z.ai/api/paas/v4` (China: `https://open.bigmodel.cn/api/paas/v4`) | Bearer `$ZAI_API_KEY` |
| `minimax` | `OpenAiCompatible` | `https://api.minimax.io/v1` (China: `https://api.minimaxi.com/v1`) | Bearer `$MINIMAX_API_KEY` |
| `qwen` | `OpenAiCompatible` | `https://dashscope-intl.aliyuncs.com/compatible-mode/v1` (Beijing: `dashscope.aliyuncs.com`, US: `dashscope-us.aliyuncs.com`) | Bearer `$DASHSCOPE_API_KEY` (keys are region-bound) |
| `fake` | `FakeAdapter` | — | — |

Base URLs and model ids of `deepseek`, `zai`, `minimax` and `qwen` come from web research on 2026-12-15 and several
sources disagreed; **verify each against the vendor's official API reference when implementing T1.6/T1.7** and
record the result in `STATUS.md`. A Z.ai *Coding Plan* key works only on `https://api.z.ai/api/coding/paas/v4`.

## 1a. Vendor catalog (what the user picks from)
Users choose **vendor → model → key**, never type provider strings by hand (the string stays available for power
users). The catalog is data, not code: `skynet-models/vendors.toml`, embedded with `include_str!`, overridable by the
user in `%APPDATA%\Skynet\vendors.toml` so new models need no new release.

```toml
[[vendor]]
id = "deepseek"                       # provider-string vendor and keyring username
name = "DeepSeek"
adapter = "openai_compatible"
key_env = "DEEPSEEK_API_KEY"
docs = "https://api-docs.deepseek.com/"
list_models = true                    # GET {base}/models fills the model list live (falls back to `models`)
[vendor.regions]
global = "https://api.deepseek.com"

[[vendor.models]]
id = "deepseek-flash"                 # exact API id (verify)
label = "DeepSeek V4.1 Flash"
tags = ["fast", "cheap"]
recommended = true                    # pre-selected when the user picks this vendor
vision = false
```
Rules:
- Every vendor lists 1–5 curated models with exactly one `recommended = true` (best speed/quality for Skynet:
  the fast tier is usually right because Skynet is UIA-first and sends few images). Exception: a vendor with
  `list_models = true` may list none (ids we could not verify, local servers); the live list is then the only source.
  Each curated model may carry `verified = "YYYY-MM-DD"` when its id was confirmed against the vendor.
- `list_models = true` vendors also show the live `GET /models` result (cached 24 h in `caps.json`); curated
  entries are shown first with their labels, unknown live ids below them.
- `vision = false` models still work: the planner gets the UI tree only (`ImagePolicy::Never`) and the router
  never sends screenshots to them. Pixel-only tasks are refused with a plain message suggesting a vision model.
- Region-bound vendors (`qwen`, `zai`, `minimax`) show a region picker; the chosen region selects the base URL.
- Initial curated ids to verify (2026-12-15 research, not yet confirmed from official docs): DeepSeek `deepseek-flash`
  (served by DeepSeek-V4.1-Flash-1214; legacy `deepseek-v4-flash` still accepted), `deepseek-v4-pro`; Z.ai
  `glm-5.4` (standard API availability was disputed); MiniMax `MiniMax-M4`, `MiniMax-M3.1-Flash`; Qwen
  `qwen3.8-max`, `qwen3.7-plus`.

## 2. Canonical request / response types (`skynet-core::model`)

```rust
pub struct ChatRequest {
    pub system: Vec<Block>,          // STATIC prefix first (cacheable), see §6
    pub messages: Vec<Message>,
    pub tools: ToolMode,             // ActTool (JSON tool "act") | LineGrammar | NativeComputerUse
    pub max_output_tokens: u32,
    pub temperature: Option<f32>,
    pub stop: Vec<String>,
    pub cache_hints: Vec<CacheBreakpoint>,  // indexes after which the prefix is stable
}
pub struct Message { pub role: Role, pub content: Vec<Block> }     // Role: User | Assistant | Tool
pub enum Block {
    Text(String),
    Image { mime: &'static str, data: Bytes, width: u32, height: u32 },   // JPEG/PNG
    ToolCall { id: String, name: String, args_json: String },
    ToolResult { id: String, content: String, is_error: bool },
}

pub enum StreamEvent {
    TextDelta(String),               // free text (line grammar mode or speech)
    ActLine(String),                 // one complete action line (from either mode) — what the brain consumes
    ToolCallDone { id: String, name: String, args_json: String },
    Usage { input: u32, output: u32, cached_input: u32 },
    Done { stop_reason: StopReason },
    Error(ModelError),
}

#[async_trait::async_trait]
// ModelId(pub String) = the provider string; EventStream = BoxStream<'static, StreamEvent>.
pub trait ModelAdapter: Send + Sync {
    fn id(&self) -> &ModelId;
    fn caps(&self) -> &Capabilities;
    async fn stream(&self, req: ChatRequest, cancel: CancellationToken)
        -> Result<BoxStream<'static, StreamEvent>, ModelError>;
    async fn warm(&self) -> Result<(), ModelError> { Ok(()) }   // open connection / prime cache (optional)
}

pub enum ModelError {
    Auth, RateLimited { retry_after: Option<Duration> }, Overloaded, BadRequest(String),
    ContextTooLong, Network(String), Timeout, Cancelled, Other(String),
}
```
**Every adapter must emit `ActLine` events** — in grammar mode via `LineSplitter` on text deltas, in tool mode via
the incremental JSON extractor on tool-argument deltas (`03-ACTION-IR.md` §4). The brain only consumes `ActLine`,
`TextDelta` (for `say`-like free text, ignored by default), `Usage`, `Done`, `Error`.

`ModelError` messages must be scrubbed of anything that looks like a key (`sk-…`, `AIza…`, long base64) before
logging or display (`skynet-core::redact`).

## 3. Capability registry

`skynet-models/registry.toml` (embedded with `include_str!`, user overrides in config). Glob match on provider string,
first match wins, unknown models use `[defaults]`.

```toml
[defaults]
vision = true
tool_mode = "line_grammar"     # act_tool | line_grammar | native_computer_use
prompt_cache = "none"          # none | auto | explicit
image_max_edge = 1280
max_output_tokens = 1024
streaming = true

[[model]]
match = "anthropic:*"
tool_mode = "act_tool"
prompt_cache = "explicit"      # cache_control on blocks
image_max_edge = 1568

[[model]]
match = "openai:*"
tool_mode = "act_tool"
prompt_cache = "auto"

[[model]]
match = "gemini:*"
tool_mode = "act_tool"
prompt_cache = "auto"

[[model]]
match = "ollama:*"
vision = "probe"               # first use: send a 1-image probe, cache the result in %LOCALAPPDATA%\Skynet\caps.json
tool_mode = "line_grammar"
```
`skynet doctor --model <provider>` runs the probe: text answer, image answer, tool call, streaming, and prints the
detected capabilities.

## 4. Adapter mapping notes

### 4.1 `OpenAiCompatible` (Chat Completions) — implement FIRST (covers most vendors and local servers)
- `POST {base}/chat/completions`, `stream: true`, `stream_options: {include_usage: true}` if supported.
- Images: `{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,..."}}`.
- Tool mode: `tools: [{type:"function", function:{name:"act", parameters:<schema>}}]`; stream deltas in
  `choices[0].delta.tool_calls[].function.arguments`.
- Grammar mode: plain text deltas `choices[0].delta.content` → `LineSplitter`.
- SSE parsing: lines `data: {...}`; `data: [DONE]` ends the stream.
- Constrained decoding for local servers (optional, P1): `response_format` JSON schema or llama.cpp `grammar`
  (GBNF generated from the EBNF in `03-ACTION-IR.md`).

### 4.2 `AnthropicMessages`
- `POST {base}/messages`, `stream: true`. SSE events: `message_start`, `content_block_start`,
  `content_block_delta` (`text_delta` / `input_json_delta`), `content_block_stop`, `message_delta` (usage, stop_reason),
  `message_stop`, `error`, `ping`.
- Images: `{"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"..."}}`.
- Prompt caching: `cache_control: {"type":"ephemeral"}` on the last static system block and on the last stable
  message (see §6).
- Native computer use (Phase 4, FR-33, T4.8): with `tool_mode = "native_computer_use"` the request declares
  `{"type": "computer_toolset_20260801"}` (GA, no beta header; the older `computer_20251124` is rejected by current
  models on the Claude API). Each member call (`tool_use` with `toolset_name: "computer"`) is translated to IR lines
  (`skynet-models::computer_use`) and goes through the normal parser, gate and executor; coordinates are in the
  screenshot (= frame) pixels we sent. Earlier turns are kept as text IR lines, so no `tool_result` pairs are sent.
  OpenAI (Responses, checked 2026-12): `tools: [{"type": "computer"}]` (GA; the old `computer_use_preview` is not
  used); each `computer_call` item carries a batched `actions[]` (click/double_click/drag/move/scroll/keypress/type/
  wait/screenshot, held `keys`), translated on `response.output_item.done`; pixel `scroll_x/scroll_y` become wheel
  notches (~100 px each, `scroll_y` > 0 = down). Gemini (checked 2026-12): `tools: [{"computerUse": {"environment":
  "ENVIRONMENT_DESKTOP"}}]`; function calls (click, double/triple/middle/right_click, move, mouse_down/up,
  drag_and_drop, type with `press_enter`, press_key, hotkey, key_down/up, scroll with direction + pixels, wait,
  take_screenshot) use coordinates normalized to 0–999, scaled to the size of the newest image in the request; a
  `safety_decision` of `require_confirmation` becomes an `ask` line for the person.

### 4.3 `OpenAiResponses`
- `reasoning: {"effort": "low"}` for `gpt-5*` and `gpt-6*` (all accept it, checked 2026-12-22). The default `medium` is
  slow and its tokens count toward `max_output_tokens`.
- `POST {base}/responses`, `stream: true`. Events include `response.output_text.delta`,
  `response.function_call_arguments.delta`, `response.completed`, `error`.
- Images: input item `{"type":"input_image","image_url":"data:image/jpeg;base64,..."}`.

### 4.4 `Gemini`
- `generationConfig.thinkingConfig.thinkingLevel: "low"` for Gemini 3 and 4 except the Lite models, which default to
  `minimal` already (3.8 Flash rejects `minimal`, checked 2026-12-22).
- `POST {base}/models/{model}:streamGenerateContent?alt=sse`.
- `contents[].parts[]` with `text` or `inline_data {mime_type, data}`; tools via `function_declarations`.
- System prompt via `system_instruction`.

### 4.5 `FakeAdapter` (tests and demo)
- Reads a script: sections separated by `---`, one section per turn. Each section's text is streamed in small random
  chunks (seeded RNG) to exercise the `LineSplitter`. Supports `!delay 200` and `!error rate_limited` directives.

## 5. Retries, timeouts, cancellation
- Connect timeout 5 s; first-token timeout 20 s (configurable); total per turn 120 s.
- A connection that is cut within a second while it is being opened (TLS reset) is opened again at once, up to three
  times. The service has not seen the request then. Measured 2026-12-22 on one home network: `api.deepseek.com` cut 7 of
  40 handshakes, four other providers none.
- Retry **once** on `Network`, `Overloaded`, `RateLimited` (wait `retry_after` or 1 s, max 10 s) **only if no action of
  this turn has been dispatched**.
- The planner asks **once more** when the model stays silent (`Timeout` before any text of the turn arrived): nothing of
  that turn was parsed or run. A second silence fails the task.
- `CancellationToken` cancels the HTTP stream immediately (kill switch, user barge-in, new task).
- One shared `reqwest::Client` per base URL (connection pooling, HTTP/2). `warm()` sends a cheap request
  (e.g. `HEAD` or models list) to open TLS early when the user starts speaking.

## 6. Prompt layout for caching (all adapters)
Order is fixed and must not change between turns of a session:
1. System: role + rules + grammar reference + safety rules (static, ~1.5k tokens) ← **cache breakpoint 1**
2. System: model-specific notes (static per model)
3. Session messages, append-only between compactions (T4.2, T7.16): `Task + screen₀`, assistant `lines₀`, `screen₁`, `lines₁`, … Each turn keeps
   the exact screen text it was sent with (full first, `+/~/-` diffs after; outcome notes in each screen's `notes:`
   footer), so every request is a byte-identical prefix of the next ← **cache breakpoint 2** on the last assistant
   message before the newest screen.
4. Newest user message: screen text (+ image) — always last.

T7.16. After at least four historical screens and 48 KiB of UI text, the planner may rebuild the prefix
if that saves at least 24 KiB. A small initial screen (up to 8 KiB) stays. Intermediate screen trees are
replaced with markers and action outcomes, preserving the task, previous-task boundary, action lines,
answers and declines. The current observation is sent in full so no diff loses its base. Later turns
append again. A context rejection before model content allows one smaller request within the existing
retry budget, even below the threshold. This emergency pass can omit the initial screen too. No helper
model is used. Bytes measure rendered screen text only. They do not predict token billing.

Images are only attached to the newest message; earlier turns carry text only. Verification (T4.5): the run log
records each turn's `input`/`cached_input` tokens and `skynet replay` prints the share of input served from the cache
on turns ≥ 2; `skynet eval` reports cached input per task. Measured with DeepSeek on the fixture suite: 81 % of input
from the cache (Anthropic/OpenAI/Gemini parse `cache_read_input_tokens` / `cached_tokens` / `cachedContentTokenCount`).

## 7. Decider (tier 1) interface
```rust
#[async_trait::async_trait]
pub trait Decider: Send + Sync {
    async fn decide(&self, q: DecisionQuestion, ctx: DecisionContext) -> Result<Decision, ModelError>;
}
pub enum DecisionQuestion {
    IsRequestComplete { partial_transcript: String },   // has the user finished saying what they want?
    IsForMe { transcript: String },                      // talking to Skynet or to someone else?
    IsGoalMet { task: String },                          // verify after done
    RiskScore { action_line: String, task: String },     // 0.0..1.0
    PickElement { description: String },                 // returns ElRef
}
```
Implementations: `HeuristicDecider` (offline rules, always available), `ModelDecider` (any `ModelAdapter` with a
strict JSON answer schema), `LocalOnnxDecider` (Phase 4).

## 8. Realtime sessions (Phase 5, FR-37, T5.5)
`skynet-models::realtime` speaks two WebSocket APIs (checked against the official docs, 2026-12):
- **OpenAI Realtime** — `wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1`, `Authorization: Bearer`.
  Setup: `session.update` with `type: "realtime"`, PCM16 24 kHz in/out, `server_vad`, input transcription
  (`gpt-transcribe`, language hint), voice (default `marin`), function tools. Client: `input_audio_buffer.append`,
  `conversation.item.create` (screen text/image as a user message without `response.create`; tool results as
  `function_call_output`, then `response.create`). Server: `response.output_audio.delta`,
  `response.output_audio_transcript.delta`, `conversation.item.input_audio_transcription.completed`,
  `response.function_call_arguments.done`, `input_audio_buffer.speech_started` (barge-in), `response.done`, `error`.
  (OpenAI also offers the newer "GPT-Live" event set — `session.input_audio.append`, … — not used yet.)
- **Gemini Live** — `…GenerativeService.BidiGenerateContent?key=…` (the key is a query parameter per the docs;
  error texts scrub it), model `gemini-3.8-live`. Setup: `setup` with `models/<id>`,
  `generationConfig.responseModalities: ["AUDIO"]`, optional `speechConfig`, `systemInstruction`,
  `tools[].functionDeclarations`, `inputAudioTranscription`, `outputAudioTranscription`,
  `sessionResumption: {}` (reconnect support, checked against the 2026-12 session management docs). Client:
  `realtimeInput.audio` (PCM16 16 kHz), `realtimeInput.video` (JPEG frames), `clientContent` with
  `turnComplete: false` for screen text, `toolResponse.functionResponses`. Server: `setupComplete`, `serverContent`
  (`modelTurn` audio 24 kHz, transcriptions, `interrupted`, `turnComplete`), `toolCall.functionCalls`,
  `sessionResumptionUpdate` (`resumable`, `newHandle`), `goAway` (`timeLeft`). `goAway` becomes
  `RealtimeEvent::Reconnecting { time_left }`; the transport reconnects with the latest handle as
  `sessionResumption.handle`, holds inputs until the new `Ready`, and re-emits `Ready`. The docs place
  `responseModalities` both at the setup level and in `generationConfig` in different pages; Skynet uses
  `generationConfig`.
Wire formats are pure functions (`setup` / `encode` / `decode`) with unit tests; the socket uses rustls with the
Windows root store. The model never gets an action channel of its own: its `act` tool takes IR lines, which go through
the gate one by one (`skynet live`, `docs/08-AUDIO.md` §6).
