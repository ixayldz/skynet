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
Accepted. The executor accepts only `GatedAction`, which only `skynet-safety` can build. Makes bypass impossible at
compile time.

## ADR-6 — Background mode is the app default; CLI defaults to dry-run
Accepted. Users keep their mouse; CLI misuse cannot inject input by accident.

## ADR-7 — Tauri 2 for the desktop app, custom layered window for the overlay
Accepted. Tauri embeds the Rust core in-process with a small WebView2 UI. The overlay needs click-through,
no-activate, capture exclusion and high frame rate, so it is a native window, not a webview.

## ADR-8 — License
Accepted. Skynet is distributed under the [MIT License](../LICENSE). Bundled third-party components retain their own notices.

## ADR-9 — Product name
Accepted. The product name is Skynet. CLI commands use `skynet` and configuration overrides use `SKYNET_`.

## ADR-10 — `jpeg-encoder` as the JPEG encoder (T0.8)
Accepted. `docs/12-CODING-STANDARDS.md` lists `image` (jpeg/png) and optional `turbojpeg`. Measured at 1280×720 on
this machine (release): `image` 0.25.10 encoder ≈40 ms on a real 1080p desktop frame and ≈100 ms on synthetic noise;
`jpeg-encoder` 0.7.1 with the `simd` feature ≈10 ms and ≈20 ms respectively. `turbojpeg` 1.6.0 builds libjpeg-turbo
through CMake/NASM, neither of which is available in this toolchain, so it was not chosen. Decision: add
`jpeg-encoder = { version = "0.7.1", features = ["simd"] }` to `skynet-capture` (and the workspace dependency list).
T4.3 made `image` 0.25.10 (jpeg feature only, already a dev-dependency for capture tests) a regular dependency of
`skynet-capture` too, because `draw_marks` decodes the captured JPEG before drawing Set-of-Marks boxes and labels;
`jpeg-encoder` still does every encode. Consequences: one extra pure-Rust dependency at runtime (already in the tree);
each attached frame pays one JPEG decode + re-encode for the marks; quality <90 defaults to 4:2:0; revisit turbojpeg
or a GPU path in the Phase 4 latency pass if that cost shows up.

## ADR-11 — GPU downscale with a D3D11 pixel-shader render target (T4.4)
Accepted. `docs/05-WINDOWS-PLATFORM.md` §1 step 1 allows a pixel-shader render target or `GenerateMips`. `GenerateMips`
only produces halving mip levels (960×540, 480×270) and not arbitrary sizes such as 1280×720; `ID3D11VideoProcessor`
brings color-range and chroma-upsampling quirks. Decision: a fullscreen triangle + four-tap bilinear pixel shader
(HLSL source compiled once per process with `D3DCompile` through the `Win32_Graphics_Direct3D_Fxc` feature, which
links `d3dcompiler_47.dll`; no new crate), rendering the captured `B8G8R8A8_UNORM` texture into a cached render
target of the requested size, copying to a staging texture and mapping that reduced texture. The scaler is created
up front in `PlatformCapture::new` so shader compilation stays out of the first frame; only BGRA8 is accepted and any
failure disables the GPU path for that session and falls back to the full-size staging copy + CPU `fast_image_resize`
downscale. Consequences: one full-size GPU copy and one reduced readback per frame (~1.7 ms standalone here); the CPU
path stays supported and tested because the GPU path is best-effort.

## ADR-12 — Two-strip parallel JPEG encode (T4.4)
Accepted. On the 4-core test laptop a single `jpeg-encoder` encode of 1280×720 took ~11.5–13 ms, leaving no room for
NFR-5's 15 ms once capture and prepare were added. Decision: for frames with at least two MCU rows, split at an
MCU-row boundary into two strips, encode both on two threads with identical `jpeg-encoder` settings, and splice the
entropy streams into one baseline scan: a DRI segment with the top strip's MCU count goes before SOS and RST0 between
the strips resets DC prediction exactly as the fresh bottom strip encoder assumed. The MCU size follows
`jpeg-encoder`'s default (16×16 at quality <90, 8×8 at 90+). Single-core machines, one-MCU-row frames, restart
interval > u16 or stitch failure fall back to one encode call. Consequences: encode drops from ~13 ms to ~5–15 ms
at 720p here depending on frame content and load (median well under budget); the output is standard baseline JPEG with
restart markers and decodes pixel-identical to the single-threaded encode in tests; a worker thread is spawned per
frame (measured overhead negligible); no new dependency.

## ADR-13 — Hand-written MCP protocol layer instead of `rmcp` (T5.1)
Accepted. `docs/12-CODING-STANDARDS.md` §3 lists `rmcp` for MCP. At T5.1, `rmcp` 3.15 needs Rust 1.88 (workspace MSRV
1.85), pulls `schemars`, proc-macros and (for HTTP) `axum`/`hyper`, and the current MCP revision (2026-07-28) made the
protocol stateless (`server/discover`, version and client info in each request's `_meta`) while clients in the field
still use the 2025-xx `initialize` handshake. Skynet serves exactly six tools and no resources, prompts, sampling or
server-to-client requests, so the needed surface is small: JSON-RPC dispatch for `initialize` / `server/discover` /
`ping` / `tools/list` / `tools/call`, version checks (`-32022`), newline-delimited stdio, and a loopback-only
`POST /mcp` endpoint (JSON responses, `Content-Length` bodies, bearer token compared in constant time, `Host` and
`Origin` checks against DNS rebinding, `MCP-Protocol-Version` header checks). Decision: implement that in
`skynet-mcp` with `serde_json` + `tokio` only (~600 lines with tests), serving both protocol eras. Consequences: no new
dependency and no MSRV bump; new protocol features (tasks, elicitation, SSE streams) need our own code — revisit
`rmcp` if the server grows beyond tools or when T5.7 (MCP client) needs the wider surface.

## ADR-14 — `rustls` and `rustls-native-certs` as direct dependencies (T5.5)
Accepted. `tokio-tungstenite` (approved, rustls) is used for the realtime WebSocket. Its default rustls connector
relies on a process-wide crypto provider, and both `aws-lc-rs` (via `reqwest`) and `ring` are in the build, which makes
the implicit choice ambiguous at runtime. Decision: build the `rustls::ClientConfig` ourselves with
`rustls::crypto::aws_lc_rs::default_provider()` (already compiled for `reqwest`) and the Windows root store from
`rustls-native-certs` (already a transitive dependency), and pass it as `Connector::Rustls`. Consequences: two direct
dependencies that were already in `Cargo.lock`; no new code is compiled.

## ADR-15 — Native Rust desktop host for offline builds (T6.1)

Accepted. The Tauri host still requires downloads. Reuse the fixture's locked `eframe` version and the
`skynet-desktop` settings, history and recipe library. The two Windows entry points share one Rust library,
planner, kill switch and safety gate. No webview, external runner or subprocess sits on the task path.
The CLI package now needs Rust 1.95, like the fixture. The TypeScript preview remains a separate design reference.
Use Windows App Installer for update checks so the application needs no independent updater or signing keys.
