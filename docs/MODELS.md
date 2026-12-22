# MODELS — which model for Skynet (checked 2026-12-22)

Prices, ids and settings come from the vendors' own pages on that date. Only DeepSeek was measured in Skynet, because no
other key was available. Everything else is a starting point for `skynet eval`, not a result.

## What the planner needs
Short answers (about 115 output tokens per task) from a long, mostly repeated prompt (about 25,000 input tokens per task,
83 % from the cache). So time to first token, the price of cached input and following the action language matter. Raw
output speed and long reasoning do not. Skynet reads the element tree, so image input is a fallback.

## Planners

Cost is for 1,000 tasks with the token counts of the `apps` suite, without reasoning tokens.

| Model | Input / cached / output, $ per 1M | 1,000 tasks | Images | Least reasoning | Evidence in Skynet |
|---|---|---:|---|---|---|
| `deepseek:deepseek-flash` | 0.15 / 0.003 / 0.60, double at peak | $0.77–1.55 | yes | off | 47 of 52 attempts, Turkish 29 of 29, first token p50 0.67 s |
| `openai:gpt-6-luna` | 0.10 / 0.01 / 0.50 | $0.69 | yes | none | not measured |
| `anthropic:claude-haiku-5-5` | 0.10 / 0.01 / 0.50 (cache write 0.125) | $0.80 | yes | off | not measured |
| `gemini:gemini-3.5-flash-lite` | 0.30 / 0.03 / 2.50 | $2.20 | yes | minimal | not measured |
| `gemini:gemini-3.8-flash` | 0.75 / 0.075 / 3.75, double from 2027-01-01 | $5.21, then $10.42 | yes | low | not measured |
| `openai:gpt-6.1-terra` | 1.00 / 0.05 / 5.00 | $5.90 | yes | none | not measured; the vendor names "precise computer use" |
| `openai:gpt-6.2-sol` | 2.00 / 0.10 / 10.00 | $11.80 | yes | low | not measured |
| `anthropic:claude-sonnet-5-6` | 2.00 / 0.10 / 10.00 (cache write 2.50) | $13.94 | yes | low | not measured |
| `anthropic:claude-opus-5-6` | 4.00 / 0.20 / 20.00 (cache write 5.00) | $27.88 | yes | low | not measured |

DeepSeek's peak hours are 01:00–04:00 and 06:00–10:00 UTC on weekdays (04:00–07:00 and 09:00–13:00 in Turkey).
Claude counts more tokens for the same text than the older tokenizers, so its real cost is somewhat higher.

## Recommendation
- **Every day:** `deepseek:deepseek-flash`. It is the only one with a measured result here and among the cheapest.
- **Fallback:** a different vendor, because `api.deepseek.com` cut 7 of 40 connections on the test network while four other
  providers cut none, and 3 of the 5 failed attempts were lost connections. Skynet now reopens them, which is not yet
  measured in the suite. `openai:gpt-6.1-terra` is the first to try. `fallback_planner` covers a rejected key, overload and rate limits.
- **Hard tasks:** `anthropic:claude-sonnet-5-6`, or `claude-opus-5-6` when it still fails.
- **To test against DeepSeek:** `gpt-6-luna` and `claude-haiku-5-5` cost about the same and take images.

Public desktop benchmarks (OSWorld-Verified) rank large models from screenshots with up to 100 steps. The current small
models are not listed, so they do not decide this choice.

Compare on your own computer: `skynet eval --suite apps --desktop --repeat 2 --planner <id>`.

## Speech recognition

| Service | $ per hour | Notes |
|---|---:|---|
| `deepseek:asr` | 0.058 (promotion), 0.116 | Works with the DeepSeek key. Tried with synthetic Turkish speech, 1.4–1.9 s per sentence |
| `whisper-large-v3-turbo` at Groq | 0.04 | Very fast on the vendor's servers; through `openai-compatible:` with a custom address |
| `openai:gpt-transcribe` | 0.27 | Partial text while it works |

The public error rates are for English only. None of the pages gave a Turkish figure.

## Sources
[OpenAI prices](https://developers.openai.com/api/docs/pricing) · [OpenAI models](https://developers.openai.com/api/docs/models) ·
[Gemini prices](https://ai.google.dev/gemini-api/docs/pricing) · [Claude models](https://platform.claude.com/docs/en/models/overview) ·
[DeepSeek prices](https://api-docs.deepseek.com/quick_start/pricing) · [DeepSeek speech](https://api-docs.deepseek.com/guides/asr/) ·
[Groq models](https://console.groq.com/docs/models) · [Speech benchmark](https://artificialanalysis.ai/speech-to-text) ·
[OSWorld-Verified results](https://benchmarkingagents.com/osworld/)
