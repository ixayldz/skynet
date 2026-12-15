# 04 — Model Adapters (model-agnostic layer)

Crate: `jarvis-models`. No vendor SDKs. HTTP via `reqwest` (rustls, http2, stream), WebSocket via `tokio-tungstenite`.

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
| `fake` | `FakeAdapter` | — | — |

## 2. Canonical request / response types (`jarvis-core::model`)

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
logging or display (`jarvis-core::redact`).

## 3. Capability registry

`jarvis-models/registry.toml` (embedded with `include_str!`, user overrides in config). Glob match on provider string,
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
vision = "probe"               # first use: send a 1-image probe, cache the result in %LOCALAPPDATA%\Jarvis\caps.json
tool_mode = "line_grammar"
```
`jarvis doctor --model <provider>` runs the probe: text answer, image answer, tool call, streaming, and prints the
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
- Native computer use (Phase 4, FR-33): translate its actions (click/type/key/scroll/screenshot) to IR; coordinates are
  in the screenshot size we sent.

### 4.3 `OpenAiResponses`
- `POST {base}/responses`, `stream: true`. Events include `response.output_text.delta`,
  `response.function_call_arguments.delta`, `response.completed`, `error`.
- Images: input item `{"type":"input_image","image_url":"data:image/jpeg;base64,..."}`.

### 4.4 `Gemini`
- `POST {base}/models/{model}:streamGenerateContent?alt=sse`.
- `contents[].parts[]` with `text` or `inline_data {mime_type, data}`; tools via `function_declarations`.
- System prompt via `system_instruction`.

### 4.5 `FakeAdapter` (tests and demo)
- Reads a script: sections separated by `---`, one section per turn. Each section's text is streamed in small random
  chunks (seeded RNG) to exercise the `LineSplitter`. Supports `!delay 200` and `!error rate_limited` directives.

## 5. Retries, timeouts, cancellation
- Connect timeout 5 s; first-token timeout 20 s (configurable); total per turn 120 s.
- Retry **once** on `Network`, `Overloaded`, `RateLimited` (wait `retry_after` or 1 s, max 10 s) **only if no action of
  this turn has been dispatched**.
- `CancellationToken` cancels the HTTP stream immediately (kill switch, user barge-in, new task).
- One shared `reqwest::Client` per base URL (connection pooling, HTTP/2). `warm()` sends a cheap request
  (e.g. `HEAD` or models list) to open TLS early when the user starts speaking.

## 6. Prompt layout for caching (all adapters)
Order is fixed and must not change between turns of a session:
1. System: role + rules + grammar reference + safety rules (static, ~1.5k tokens) ← **cache breakpoint 1**
2. System: model-specific notes (static per model)
3. Session messages: task, previous turns (assistant action lines + compact outcome notes) ← **cache breakpoint 2**
   placed on the last turn
4. Newest user message: observation text (+ image) — always last.

Old images are replaced with the text `[image from obs N omitted]` after 1 turn to keep context small.

## 7. Decider (tier 1) interface
```rust
#[async_trait::async_trait]
pub trait Decider: Send + Sync {
    async fn decide(&self, q: DecisionQuestion, ctx: DecisionContext) -> Result<Decision, ModelError>;
}
pub enum DecisionQuestion {
    IsRequestComplete { partial_transcript: String },   // has the user finished saying what they want?
    IsForMe { transcript: String },                      // talking to Jarvis or to someone else?
    IsGoalMet { task: String },                          // verify after done
    RiskScore { action_line: String, task: String },     // 0.0..1.0
    PickElement { description: String },                 // returns ElRef
}
```
Implementations: `HeuristicDecider` (offline rules, always available), `ModelDecider` (any `ModelAdapter` with a
strict JSON answer schema), `LocalOnnxDecider` (Phase 4).
