# DECISIONS — Architecture Decision Records

Format: `ADR-N — Title` · Status · Context · Decision · Consequences. Add new ADRs at the end; never rewrite old ones
(supersede them instead).

## ADR-1 — Rust for core and hot path
Accepted. Need lowest latency, no GC pauses, single binary, full Win32/WinRT access. Rust + `windows` crate gives all.
C# was close (great UIA) but adds runtime + GC + COM interop cost; C++ lacks memory safety; Python adds a second
process and IPC (Freefall's design). Consequence: steeper learning curve; all platform code isolated in a few crates.

## ADR-2 — UI Automation first, pixels second
Accepted. UIA gives names, roles, states and actions for most Windows apps; acting by element is more reliable and
needs far fewer tokens than screenshots. Images only when needed (image policy). Consequence: apps with poor UIA
(canvas, games) need pixel fallback and vision models.

## ADR-3 — One action language (line grammar) for all models
Accepted. A single grammar parsed by one parser; tool-calling models get one tool `act { lines: [string] }` that wraps
the same grammar. Keeps prompts short and cacheable, makes recipes/logs human-readable, works with weak local models
(constrained decoding). Consequence: native computer-use tools need a translation layer (T4.8).

## ADR-4 — No vendor SDKs
Accepted. Thin HTTP clients keep the binary small, give full control over streaming and timeouts, avoid SDK churn.
Consequence: we must track API changes ourselves (adapter fixture tests + "check official docs" rule).

## ADR-5 — Safety gate as a sealed type
Accepted. The executor accepts only `GatedAction`, which only `jarvis-safety` can build. Makes bypass impossible at
compile time.

## ADR-6 — Background mode is the app default; CLI defaults to dry-run
Accepted. Users keep their mouse; CLI misuse cannot inject input by accident.

## ADR-7 — Tauri 2 for the desktop app, custom layered window for the overlay
Accepted. Tauri embeds the Rust core in-process with a small WebView2 UI. The overlay needs click-through,
no-activate, capture exclusion and high frame rate, so it is a native window, not a webview.

## ADR-8 — License
Open. MIT (simplest, same as Freefall) vs Apache-2.0 (patent grant). Decide before first public release.

## ADR-9 — Product name
Open. "Jarvis" is the working name. It is a well-known fictional character name owned by a large media company and
used by other products; check trademarks before a public launch.

## ADR-10 — `jpeg-encoder` as the JPEG encoder (T0.8)
Accepted. `docs/12-CODING-STANDARDS.md` lists `image` (jpeg/png) and optional `turbojpeg`. Measured at 1280×720 on
this machine (release): `image` 0.25.10 encoder ≈40 ms on a real 1080p desktop frame and ≈100 ms on synthetic noise;
`jpeg-encoder` 0.7.1 with the `simd` feature ≈10 ms and ≈20 ms respectively. `turbojpeg` 1.6.0 builds libjpeg-turbo
through CMake/NASM, neither of which is available in this toolchain, so it was not chosen. Decision: add
`jpeg-encoder = { version = "0.7.1", features = ["simd"] }` to `jarvis-capture` (and the workspace dependency list).
T4.3 made `image` 0.25.10 (jpeg feature only, already a dev-dependency for capture tests) a regular dependency of
`jarvis-capture` too, because `draw_marks` decodes the captured JPEG before drawing Set-of-Marks boxes and labels;
`jpeg-encoder` still does every encode. Consequences: one extra pure-Rust dependency at runtime (already in the tree);
each attached frame pays one JPEG decode + re-encode for the marks; quality <90 defaults to 4:2:0; revisit turbojpeg
or a GPU path in the Phase 4 latency pass if that cost shows up.
