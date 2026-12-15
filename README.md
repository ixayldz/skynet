# Jarvis

**Talk to your PC. It does the work.**
A fast, open, model-agnostic voice + screen agent for Windows.

- Works with **any model**: OpenAI, Anthropic, Google Gemini, OpenRouter, any OpenAI-compatible server, or a model on your own machine (Ollama, LM Studio, vLLM, llama.cpp).
- **Semantic first:** acts on UI elements through Windows UI Automation, uses pixels only when it has to.
- **Fast by design:** one Rust process, streaming actions, event-driven settling, local reflexes and replayable recipes.
- **You stay in control:** background mode keeps your mouse free, confirmations before anything irreversible, Esc twice stops everything.

> Status: design complete, implementation starting. See `docs/STATUS.md`.

## Documentation

Start with [`AGENTS.md`](AGENTS.md) (for contributors and coding agents), then [`docs/00-VISION.md`](docs/00-VISION.md).

## Build (once Phase 0 exists)

Requirements: Windows 10 2004+ or Windows 11, Rust stable (MSVC toolchain), Visual Studio Build Tools with
"Desktop development with C++".

```
cargo build --release
target\release\jarvis.exe doctor
```

## License

TBD (MIT or Apache-2.0, see `docs/DECISIONS.md`).
