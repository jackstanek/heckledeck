# Heckledeck

PowerPoint karaoke for one presenter and a deck that listens. Run Heckledeck on the laptop connected to the projector, open `http://127.0.0.1:8080`, and put the browser in fullscreen.

## Try it

```sh
cargo run -- --offline serve --no-mic
```

Prepare a round, then click **Reveal title** when the presenter is ready. Press **D** to open the host panel and enter typed speech. The offline demo uses local templates and simple claim extraction; it makes no model API calls.

## Set up a live round

1. Install a current stable Rust toolchain, CMake, and a C/C++ toolchain with Clang. On Linux, install the ALSA development headers as well (e.g. `libasound2-dev`).
2. Download the English [whisper.cpp model](https://huggingface.co/ggerganov/whisper.cpp/tree/main) `ggml-small.en.bin` into `models/`. `ggml-base.en.bin` is a faster choice on weaker hardware. Use `--model /path/to/model.bin` for a different location.
3. Connect the mic, select it as the system's default input, and allow microphone access when prompted. A headset or handheld mic works better in a noisy room.
4. Export an API key and start the server:

   ```sh
   export OPENAI_API_KEY=…
   cargo run --release --features audio -- serve
   ```

   On Apple Silicon, use `--features metal` instead to enable Whisper's Metal backend. Use `--offline` with either audio build if you want live transcription and the local demo generator.

The default API is OpenAI Chat Completions. Configure `HECKLEDECK_FAST_MODEL` (default `gpt-4o-mini`) and `HECKLEDECK_STRONG_MODEL` (default `gpt-4.1-mini`) to change model tiers. `HECKLEDECK_API_BASE` accepts an OpenAI-compatible base URL including `/v1`; set `HECKLEDECK_JSON_OBJECT=1` for providers that implement JSON mode without JSON Schema. To show an estimated API cost, set the per-million-token rates `HECKLEDECK_FAST_INPUT_USD_PER_MTOK`, `HECKLEDECK_FAST_OUTPUT_USD_PER_MTOK`, `HECKLEDECK_STRONG_INPUT_USD_PER_MTOK`, and `HECKLEDECK_STRONG_OUTPUT_USD_PER_MTOK`.

Whisper runs locally. With API models, filtered transcript excerpts go to the configured provider. The full transcript is stored locally for replay; opt into `audio.wav` in round setup only after asking the room. Empty or late candidates use the prepared fallback buffer, so clicks don't wait for the API.

| Control | Action |
| --- | --- |
| **→**, **PageDown**, **Space** | Advance; the 8-second dwell applies to the title and each presentation slide |
| **B** | Blackout and pause microphone input |
| **R** | Regenerate the next slide during the talk |
| **D** | Toggle the host panel, including typed input and timing details |
| **Esc** | End the round on the closing slide |

## Replay and testing

Use **Past rounds** or the link on the closing slide to see each slide alongside its transcript, tag laughs, and download a standalone HTML replay. By default, round data and attempt logs are in `rounds/<timestamp>-<slug>-<id>/`. Use `--rounds-dir` or `HECKLEDECK_ROUNDS` to change the location.

```sh
# Type speech; /next advances, /pause pauses, /regen refreshes, /status shows
# pipeline details, and /end saves. Each displayed slide is printed as JSON.
cargo run -- --offline text --length 5

# Feed a saved transcript through generation at its original timing.
cargo run -- replay rounds/<round>/round.json

# Stress-test the loop with a synthetic presenter. Omit --offline for API calls.
cargo run -- --offline synthetic --rounds 10 --length 8

cargo test
cargo test --features audio
```

To run the optional speech smoke test, supply a Whisper model and a 16-bit, 16 kHz mono speech WAV (with a known phrase):

```sh
HECKLEDECK_WHISPER_MODEL=models/ggml-small.en.bin \
HECKLEDECK_TEST_WAV=/path/to/speech.wav \
HECKLEDECK_TEST_EXPECT='a phrase in the audio' \
cargo test --features audio transcribes_wav_through_vad_and_whisper -- --ignored
```
