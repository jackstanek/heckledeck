# Heckledeck

## Local checks

- `cargo run -- --offline --rounds-dir "$(mktemp -d)" synthetic --rounds 1 --length 5` exercises a full round through the real game actor without a mic, paid API calls, or writes to the local replay archive. Pass `--offline` explicitly: either `OPENAI_API_KEY` or `HECKLEDECK_API_BASE` enables API generation. The app reads exported variables; it does not load `.env`.
- For browser smoke tests, use the same `--offline` and scratch `--rounds-dir` options with `serve --no-mic --bind 127.0.0.1:0`; the address is printed to stderr. The server enforces an 8-second dwell during browser play, including on the title slide. The CLI harnesses have zero dwell.
- `cargo test` skips native audio. For audio changes, run `cargo test --features audio`; the ignored WAV-to-Whisper smoke test and its fixture variables are documented in [README.md](README.md#replay-and-testing). Cargo features `audio` and `metal` require CMake and native build tools.

## Boundaries to preserve

- `src/main.rs` wires browser play and the CLI harnesses to the same actor in `src/game.rs`. Keep advance independent of generation: the actor chooses one trap per slide slot, coalesces refreshes while a generation runs, and applies completions only if both round ID and slot index still match. See [the scheduler spec](docs/spec.md#8-hot-slide-scheduler).
- `src/model.rs` defines the generated slide schema and saved round format. `src/arc.rs` validates candidates; `web/slides.js` renders them for both play and replay. Update these together for layout changes, and keep saved rounds readable. Models supply constrained chart data; the browser builds the chart spec.
- Replay saves the original transcript. Only filtered copies from `src/safety.rs` should enter model prompts, including claim extraction and regeneration. `src/store.rs` queues writes; use `Store::flush()` before tests read files just saved by the actor.
- `src/web.rs` embeds `web/` with `include_str!`: rebuild/restart after frontend edits. There is no frontend build step. Keep the standalone replay functional from `file://`, including charts without Vega or network access.
