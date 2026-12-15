# GLOSSARY

| Term | Meaning |
|---|---|
| **Action IR** | The internal action language (`Action` enum + line grammar). `03-ACTION-IR.md` |
| **ElRef / eN** | Element reference like `e12`, valid for one observation |
| **Observation** | Text (and optional image) describing the current UI, sent to the planner |
| **UIA** | Windows UI Automation, the accessibility API used to read and act on UI elements |
| **WGC** | Windows.Graphics.Capture, the screen capture API |
| **Planner (Tier 2)** | The main model that writes actions |
| **Decider (Tier 1)** | Fast model or heuristic answering bounded questions (done? risky? complete request?) |
| **Reflex (Tier 0)** | Deterministic commands with no model |
| **Recipe** | Recorded, parameterized successful task replayed without a model |
| **Safety gate** | The single checkpoint giving allow/confirm/deny for every action |
| **GatedAction** | Sealed type the executor requires; proves the gate ran |
| **Settle** | The moment the UI stops changing after an action |
| **Kill switch** | Esc pressed twice within 1 s; stops everything in every mode |
| **Modes** | Guide (show only), Dry-run (simulate), Background (act without moving pointer), Drive (real input) |
| **Private mode** | Only one chosen app is captured and read |
| **Set-of-Marks** | Image with numbered element boxes drawn on it |
| **PTT** | Push-to-talk (hold Ctrl+Space) |
| **Six clocks** | Per-action timestamps: observed, sent, first token, parsed, dispatched, settled |
| **Fixture app** | Our egui test app with known controls |
| **Capability registry** | Table of what each model supports (vision, tools, caching, image size) |
| **Provider string** | `vendor:model[@base_url]` selecting a model |
