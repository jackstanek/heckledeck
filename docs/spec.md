# Heckledeck — Design Spec (v1)

*Working title. An adversarial, live-listening PowerPoint karaoke game for game nights.*

**Status:** Draft · **Scope:** v1 (single presenter, local ASR, API LLM, text + charts)

---

## 1. Overview

A presenter steps up to a projector and sees a title slide and a first slide they have never seen before. As they talk, the system transcribes their speech live and keeps generating the *next* slide in the background. Each slide uses what they just said against them: it holds them to their claims, promotes throwaway remarks, contradicts them with fake data, and pays off earlier setups. The aim is laughter, not cruelty. The deck plays a mischievous improv partner that says "yes, and…", always choosing the most inconvenient "and."

### 1.1 Goals

- **Snappy.** Advancing a slide is instant (< 100 ms to display). There should never be dead air caused by generation.
- **Responsive.** Each slide visibly reacts to something the presenter said in roughly the last 5–20 seconds.
- **Funny and playable.** Difficulty rises over a round, but the presenter always has a way to keep going.
- **Low setup.** One laptop, one mic, one projector or TV. Runs at a party with minimal fuss.
- **Replayable.** Each round produces a saved deck and transcript that people can look back at afterwards.

### 1.2 Non-goals (v1)

- Image generation (revisit in v2; see §13)
- Multiplayer or audience participation via phones (v2)
- Scoring or competitive play
- Fully local LLM inference
- Polished cross-platform packaging

---

## 2. Game flow

A **round** is one presenter giving one talk.

1. **Setup.** The host chooses settings: round length, difficulty, spice level, and theme. Optionally they enter a presenter name.
2. **Topic generation.** The system generates a topic, a title, a presenter "role" (e.g. *Chief Soup Officer, Department of Broth Futures*), slide 1, and a small buffer of fallback slides (§6.5). This all happens before the presenter looks at the screen.
3. **Reveal.** The title slide appears and the presenter starts talking.
4. **Main loop.** The presenter talks and clicks to advance. Each click shows the current "hot" slide, and generation for the following slide starts right away.
5. **Finale.** The last slide is always a *Conclusion* slide that asks the presenter to tie together specific threads from the talk (§7.3). It's optionally followed by one fake audience question.
6. **Wrap.** The round ends on a "Thank you / Questions?" slide. The deck and transcript are saved for replay (§10).

**Defaults:** 8 content slides (configurable 5–12), a soft time target of ~4–5 minutes, and a minimum dwell of 8 s per slide so nobody can mash through the deck.

---

## 3. System architecture

```
 ┌──────────┐   PCM    ┌──────────┐ utterances ┌─────────────┐
 │   Mic    ├─────────►│   VAD    ├───────────►│ Whisper ASR │
 └──────────┘          └──────────┘            └──────┬──────┘
                                                      │ transcript segments
                                                      ▼
                                              ┌───────────────┐
                                              │ Claim         │  (fast LLM)
                                              │ extractor     │
                                              └──────┬────────┘
                                                     │ claims / entities / promises
                                                     ▼
 ┌──────────────┐  chosen trap   ┌──────────────────────────────┐
 │ Trap / arc   ├───────────────►│         Deck state           │
 │ scheduler    │◄───────────────┤ topic · slides · claims ·    │
 └──────────────┘   history      │ open setups · transcript     │
                                 └──────────────┬───────────────┘
                                                │
                                                ▼
                                       ┌─────────────────┐
                                       │ Slide generator │  (strong LLM,
                                       │ + hot-slide     │   structured output)
                                       │ scheduler       │
                                       └────────┬────────┘
                                                │ Slide JSON
                                                ▼
                                       ┌─────────────────┐   WebSocket   ┌───────────┐
                                       │  Game server    ├──────────────►│ Renderer  │
                                       └────────▲────────┘               │ (browser) │
                                                │ key events             └───────────┘
                                         clicker / keyboard
```

All of this runs in one process on the host laptop. The renderer is a browser tab, full-screened on the projector.

---

## 4. Tech stack

**Recommendation:** a Rust core with a browser front end.

| Concern | Choice | Notes |
|---|---|---|
| Async runtime / server | `tokio` + `axum` | WebSocket to the renderer; serves static assets |
| Audio capture | `cpal` | 16 kHz mono f32 |
| VAD | Silero VAD via `ort`, or `webrtc-vad` | Silero handles party noise noticeably better |
| ASR | `whisper-rs` (whisper.cpp bindings) | `small.en` default; `base.en` on weak hardware; Metal/CUDA where available |
| LLM | HTTP API via `reqwest` | Two tiers: fast (claims) and strong (slides); structured JSON output |
| Serialization | `serde` / `serde_json` / `schemars` | Generate JSON Schemas for structured output from Rust types |
| Renderer | Plain HTML/CSS/TS + Vega-Lite (`vega-embed`) | No framework needed; a few layout templates |
| Persistence | JSON files per round | No database in v1 |

**Alternative:** Python (faster-whisper + asyncio + FastAPI) would be quicker to prototype ASR in. But nothing in v1 really needs Python-only ML libraries, and whisper.cpp is fast. Rust keeps the concurrency story clean and shares patterns with the trivia app's backend.

---

## 5. Audio and speech recognition

### 5.1 Segmentation strategy

Use **VAD-segmented utterances** rather than sliding-window streaming:

- Accumulate audio while VAD reports speech.
- On end-of-speech (≥ 500–700 ms of silence), transcribe the utterance and emit a **final segment**.
- If an utterance passes ~8 s without a pause, force a cut and transcribe it, so long rants don't stall the pipeline.
- Optional, later: emit partial transcripts for display or debugging. The game logic only uses final segments.

This is simpler than reconciling overlapping windows, and a 1–2 s lag is fine for this use case. The system only needs the gist of what was said a few seconds ago.

### 5.2 Party-environment concerns

- **Mic.** Strongly prefer a headset, lapel, or handheld mic over the laptop's built-in one. Laughter and crosstalk will otherwise get transcribed as the presenter.
- **Hallucinations.** Whisper tends to invent text on silence or noise (e.g. "Thank you for watching."). Mitigations: VAD gating, dropping segments with low average log-probability or a high no-speech probability, and a blocklist of known hallucination strings.
- **Laughter.** Not transcribed (VAD and the confidence filter should drop most of it). Logging audio energy is still worth doing as a possible signal later (§13).
- **Prompting.** Pass the current topic and recent terms as Whisper's initial prompt, which improves recognition of the made-up proper nouns the deck introduces.

### 5.3 Output

```rust
struct TranscriptSegment {
    id: SegmentId,
    t_start: Duration,     // relative to round start
    t_end: Duration,
    text: String,
    slide_index: usize,    // which slide was showing when it was said
}
```

---

## 6. Generation pipeline

### 6.1 Topic generation

LLMs mode-collapse badly on "generate a silly presentation topic" (expect endless *Secret Life of Socks*). To counter this:

1. **Sample seeds in code** from curated word lists: a mundane noun, a serious domain (geopolitics, venture capital, thermodynamics, medieval law…), and a framing (quarterly report, TED talk, thesis defense, safety briefing, product launch).
2. Have the LLM **compose** these into a topic, title, subtitle, and presenter role.
3. Keep a history of recent topics and pass it as "do not repeat."

Example seed: `{noun: "escalator", domain: "maritime law", framing: "emergency briefing"}` → *"Escalator Piracy on the High Seas: An Emergency Briefing."*

### 6.2 Claim extraction (fast model)

The extractor runs on each final transcript segment, given the segment plus the last ~3 segments for context. It outputs incremental updates to deck state:

```rust
enum ClaimKind {
    Assertion,   // "soup is a currency"
    Promise,     // "I'll cover three pillars", "later I'll show…"
    Entity,      // a person, place, or org named: "my cousin Gary", "the Belgians"
    Number,      // any figure stated
    Throwaway,   // asides, hedges, filler worth promoting ("I guess, like, vibes?")
    Definition,  // presenter defines a term
}

struct Claim {
    id: ClaimId,
    kind: ClaimKind,
    text: String,          // normalized short paraphrase
    quote: String,         // verbatim span from the transcript
    segment: SegmentId,
    used_by: Vec<usize>,   // slide indices that referenced it
}
```

Why split this out from slide generation:

- It keeps the slide prompt compact: structured claims plus a recent transcript tail, rather than the full transcript.
- It gives the trap scheduler concrete targets.
- It makes callbacks tractable, since the generator can cite a `ClaimId`.

### 6.3 Deck state

```rust
struct DeckState {
    topic: Topic,                 // title, subtitle, presenter role, seed
    settings: RoundSettings,      // length, difficulty, spice, theme
    slides: Vec<ShownSlide>,      // slides actually displayed, with timestamps
    transcript: Vec<TranscriptSegment>,
    claims: Vec<Claim>,
    open_setups: Vec<Setup>,      // things planted to pay off later
    trap_history: Vec<TrapKind>,
}

struct Setup {
    id: SetupId,
    description: String,          // e.g. "introduced 'The Broth Council' as a villain"
    planted_on: usize,            // slide index
    pay_off_after: usize,         // earliest slide index to pay off
}
```

### 6.4 Slide schema

The generator emits structured JSON matching this type. **The LLM never writes raw Vega-Lite.** It fills a constrained chart schema, and the renderer compiles that into Vega-Lite. This removes a whole class of malformed-spec failures.

```rust
#[derive(Serialize, Deserialize, JsonSchema)]
struct Slide {
    title: String,
    body: SlideBody,
    trap: TrapKind,                    // echoed back for logging
    targets: Vec<ClaimId>,             // claims this slide is aimed at
    pays_off: Option<SetupId>,
    plants: Vec<NewSetup>,             // setups for later slides
    footnote: Option<String>,          // fake citation, e.g. "Source: Gary (2019)"
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(tag = "layout", rename_all = "snake_case")]
enum SlideBody {
    Bullets      { bullets: Vec<String> },                       // 2–5 items
    Chart        { chart: ChartSpec, caption: Option<String> },
    PullQuote    { quote: String, attribution: String },
    BigStatement { text: String },
    TwoColumn    { left_heading: String, left: Vec<String>,
                   right_heading: String, right: Vec<String> },
    AudienceQ    { question: String, asker: String },            // "— Brenda, Row 3"
    Agenda       { items: Vec<String> },                         // typically slide 1
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct ChartSpec {
    kind: ChartKind,                   // Bar | Line | Scatter | Pie
    x_label: String,
    y_label: String,
    points: Vec<DataPoint>,            // 2–12 points
    annotation: Option<String>,        // e.g. "r = 0.97", "← we are here"
}

#[derive(Serialize, Deserialize, JsonSchema)]
struct DataPoint { label: String, value: f64 }
```

Validation runs after generation: length limits (title ≤ 60 chars, bullets ≤ 80 chars each), chart point counts, and that every referenced ID exists. If validation fails, retry once with the validation error appended. If it fails again, keep the previous hot slide.

### 6.5 Fallback buffer

At round start, also generate 2–3 **gift slides**: topic-aware but transcript-agnostic (*"Key Stakeholders," "Lessons Learned," "Risks"*). These get used if a click arrives before the first hot slide exists, or if generation has failed. They should be needed rarely, but they guarantee there's never a blank screen.

### 6.6 Generator prompt sketch

The system prompt sets out:

- **Role.** "You are the slide deck in a comedic game of PowerPoint karaoke. You are a mischievous improv partner: you say 'yes, and…' but always choose the most inconvenient 'and.'"
- **Target.** The presenter's *task*, never the presenter as a person: no jokes about appearance, voice, accent, identity, or competence.
- **Comedy principles.** Specificity beats randomness. Commit to the bit with corporate earnestness. Escalate rather than reset. Callbacks are worth more than new material. Keep text short enough to read at a glance.
- **Spice level** (§9).

The per-generation user message contains:

- the topic and presenter role
- the round phase and slide index (e.g. "slide 5 of 8, phase: chaos")
- **the trap to use this slide** (chosen in code; §7.2)
- the claims, marked by kind, with the target claims highlighted
- the open setups that are eligible to pay off
- the last ~60 s of verbatim transcript
- the titles of the last 3 slides (to avoid repetition)

---

## 7. Comedy design

### 7.1 Trap catalogue

| Trap | What it does | Example |
|---|---|---|
| `Gift` | Vague and easy to riff on; a breather | *"Synergies"* with three abstract bullets |
| `HoldToWord` | Delivers on a promise, slightly wrong | "As promised, the three pillars" — one is something they never mentioned |
| `PromoteThrowaway` | Turns an aside into a whole slide | *"Case Study: The Cousin"* |
| `DataBetrayal` | A chart that contradicts a claim | *"Soup Adoption vs. Number of Wars (r = 0.97)"* |
| `OutOfContext` | Presenter's verbatim words as a pull quote, attributed to an "expert" | *"'I guess, like, vibes?' — Dr. H. Lindqvist, MIT"* |
| `Escalate` | Raises the stakes of a current thread | soup → national soup policy → the soup-based world order |
| `Callback` | Pays off a planted setup | The Broth Council returns |
| `AudienceQ` | A pointed fake question | *"Q: But what about bread? — Brenda, Row 3"* |
| `Reversal` | Undercuts the whole talk | *"Why Everything I Just Said Is Wrong"* |
| `Define` | Demands a definition of a term the deck coined | *"Recap: What Is a Broth Future?"* |

### 7.2 Trap scheduler (in code, not in the LLM)

Left to choose for themselves, LLMs pick the same two or three moves forever. The scheduler picks the trap and the LLM executes it.

- **Phase-weighted random choice.** Each phase has a weight table over traps (below).
- **Constraints.** No trap type twice in a row. At most one `AudienceQ` per round. `Callback` only if an eligible setup exists. `Reversal` only in the finale phase and at most once. `HoldToWord` and `PromoteThrowaway` only if a matching claim exists; otherwise fall back.
- **Gift rhythm.** Never more than two hard traps in a row on low difficulty, or three on high.
- **Difficulty** scales the weights away from `Gift` and toward `Escalate`, `Define`, and `HoldToWord`.

Illustrative weights (difficulty = medium):

| Phase (slides) | Gift | HoldToWord | Throwaway | DataBetrayal | OutOfContext | Escalate | Callback | AudienceQ | Define |
|---|---|---|---|---|---|---|---|---|---|
| Opening (1–2) | 5 | 1 | 2 | 1 | 0 | 0 | 0 | 0 | 0 |
| Rising (3–4) | 2 | 3 | 3 | 2 | 1 | 2 | 1 | 0 | 1 |
| Chaos (5–N−1) | 1 | 3 | 2 | 3 | 2 | 3 | 3 | 1 | 2 |
| Finale (N) | — | — | — | — | — | — | — | — | — |

The finale is fixed (§7.3). Treat these weights as a starting point to tune from playtests, not as gospel.

### 7.3 Finale

The final content slide is always **"Conclusion"**: 3 bullets, each naming a specific earlier claim, entity, or setup, asking the presenter to reconcile them (e.g. *"Gary," "the 0.97 correlation," "Brenda's bread question"*). An optional `Reversal` slide can come before it. Then a closing "Thank you / Questions?" slide.

### 7.4 Visual tone

Deliberately earnest corporate templates are part of the joke. Planned themes: **Consulting Deck** (navy, thin rules, footnotes), **Startup Pitch** (gradients, giant numbers), **Academic Talk** (dense, Times, a university logo placeholder), **Government Briefing** (seals, "UNCLASSIFIED" banners). The fake citations in footers do a lot of comedic work cheaply.

---

## 8. Hot-slide scheduler

This is the core latency mechanism.

### 8.1 Behaviour

- Exactly one **hot slide** exists at a time: the candidate for the next slide.
- **Regeneration triggers** (any of):
  - ≥ 15 new words of final transcript since the last generation began
  - an end-of-utterance with ≥ 6 new words
  - a new `Promise` or `Throwaway` claim (high-value targets)
  - a slide advance (immediately start generating for the new next slide)
- **Single-flight.** At most one generation is in flight. If a trigger fires mid-flight, set `dirty = true` and start another generation when the current one finishes. Never queue more than one.
- **Trap stability.** The trap for slide *k+1* is chosen once, when slide *k* is displayed. Regenerations update the *content* but keep the trap, so the arc doesn't drift.
- **On click:**
  1. If dwell < minimum, ignore it (optionally flash a subtle indicator).
  2. If a hot slide exists, display it, append it to `slides`, and record its staleness (time since its newest input segment).
  3. If not, display a fallback gift slide.
  4. Choose the trap for the next slide and trigger generation.
- **Late completion.** If a generation for slide *k+1* finishes after the presenter has already advanced past *k*, discard it.

### 8.2 Latency budget (targets)

| Stage | Target |
|---|---|
| End of speech → final transcript | 0.5–1.5 s |
| Claim extraction | ≤ 1.5 s |
| Slide generation | 2–5 s |
| Render on click | < 100 ms |
| **Typical staleness of displayed slide** | **4–10 s** |

The slides reflect what the presenter said seconds ago, which is the right timescale for comedy anyway.

### 8.3 State machine

```
            ┌───────────── trigger ─────────────┐
            ▼                                   │
 ┌──────┐ trigger ┌────────────┐  done   ┌──────┴─────┐
 │ Idle ├────────►│ Generating ├────────►│ Hot ready  │
 └──────┘         └─────┬──────┘         └────────────┘
                        │ trigger
                        ▼
                 (mark dirty; on done → Generating again)
```

---

## 9. Controls, settings, and safety

### 9.1 Controls

| Key | Action |
|---|---|
| → / PageDown / Space | Advance (presentation clickers send PageDown) |
| ← | Disabled. No going back; that's the game. |
| B | Blackout / pause (also pauses ASR) |
| R | Host: force-regenerate the hot slide |
| Esc | Host: end round, skip to closing slide |
| D | Toggle debug overlay (transcript tail, trap, staleness, latencies) |

### 9.2 Round settings

- `length`: 5–12 content slides (default 8)
- `difficulty`: easy / medium / hard (shifts trap weights and gift rhythm)
- `spice`: **mild** (family-friendly), **medium** (default; mild innuendo is fine, no profanity on slides), **spicy** (profanity allowed, still no punching down)
- `theme`: see §7.4
- `presenter_name`: optional, used on the title slide

### 9.3 Content safety

- Mock the *talk*, never the *person*: no jokes about appearance, voice, accent, identity, or ability.
- No real public figures as targets of mockery.
- Named people from the transcript (friends in the room) may appear as fake experts or audience askers only in affectionate, absurd roles. Never attach demeaning claims to them.
- Sanitize the transcript before it reaches the generator: strip slurs and drop flagged segments. Partygoers will absolutely try to get the deck to say things.
- Every slide passes a final lightweight output check. On failure, regenerate once, then fall back.

---

## 10. Persistence and replay

Each round writes `rounds/<timestamp>-<slug>/`:

- `round.json`: settings, topic, full `DeckState`, every shown slide with timestamps and staleness
- `generations.jsonl`: every generation attempt, including discarded ones, with prompt hash, latency, and validation result
- `audio.wav` (optional, off by default): useful for debugging ASR, but ask the room first

A **replay page** shows each slide next to the transcript spoken while it was up. This is likely to be one of the most popular features at a party ("go back to the Gary slide"). Export to a single static HTML file for sharing.

---

## 11. Testing and evaluation

- **Text-only harness (build first).** Type or paste lines into a terminal and watch slides generate. This validates the comedy before any audio work.
- **Transcript replay.** Feed recorded `round.json` transcripts back through the pipeline with their original timing. Use it for regression testing and for comparing prompts or models.
- **Synthetic presenter.** An LLM that "presents" in response to slides, for stress-testing the scheduler and catching schema or validation failures at volume. (It is not a judge of funniness.)
- **Metrics:** click-to-display latency, staleness distribution, fallback rate, schema-failure rate, callback rate (share of slides that reference a claim or setup), and per-round API cost.
- **Funniness eval.** Humans at an actual game night. Tag slides that got a laugh in the replay UI and use those tags to tune the trap weights.

---

## 12. Milestones

| # | Milestone | Done when |
|---|---|---|
| M0 | Text-loop prototype | Typed transcript → claims → trapped slides as JSON in a terminal; slides are funny-ish |
| M1 | Renderer + game server | Browser shows themed slides over WebSocket; clicker works; fallback buffer works |
| M2 | Live ASR | Mic → VAD → whisper.cpp → segments flowing into the M0 pipeline |
| M3 | Hot-slide scheduler + arc | Single-flight regeneration, trap scheduler, setups/callbacks, finale |
| M4 | Party hardening | Debug overlay, safety filters, persistence, replay page |
| M5 | Playtest | One real game night; tune weights and prompts from the replay tags |

M0 is the most important milestone: if typed-in transcripts don't produce funny slides, no amount of audio plumbing will rescue it.

---

## 13. Open questions and v2 ideas

**Open questions (v1):**

- Should the presenter get one "lifeline," e.g. a single skip per round?
- Should the minimum dwell grow as the round goes on, to slow down speed-runners?
- Is one strong-model call per slide affordable at a regeneration rate of every ~5 s? Or should regenerations go to the fast model, with only the final pre-click candidate upgraded?
- Should the title slide be shown alone for a few seconds before slide 1 appears, for dramatic effect?

**v2 candidates:**

- **Multiplayer.** Audience phones join via a game code. They vote on the next trap, submit a word the deck must work in, or rate slides (reusing the trivia app's game-code and team infrastructure).
- **Laughter feedback.** Use audio energy spikes after a slide is displayed as a reward signal for adaptive trap weights.
- **Image generation.** Async images that may show up late, maybe as an optional "chaos mode."
- **Scoring.** Audience votes or laughter meter; a tournament bracket.
- **Two-presenter mode.** A tag-team handoff mid-deck.
- **Larger scale.** Departmental events, conference socials, "The Next 700 Soups."