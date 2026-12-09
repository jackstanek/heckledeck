use std::{
    collections::VecDeque,
    path::PathBuf,
    time::{Duration, Instant},
};

use rand::Rng;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};

use crate::{
    arc,
    generator::{Attempt, Generator, Job, Prepared, SlotInput},
    model::*,
    safety::transcript_for_model,
    store::{self, Store},
};

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Action {
    Prepare {
        settings: Settings,
    },
    Reveal,
    Advance {
        click: Option<String>,
    },
    Blackout,
    Regenerate,
    End,
    Reset,
    Transcript {
        text: String,
    },
    Displayed {
        round_id: String,
        index: usize,
        click: String,
        ms: f64,
    },
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Screen {
    Setup,
    Preparing,
    Ready,
    Playing,
    Closed,
}

#[derive(Clone, Serialize)]
pub struct View {
    pub screen: Screen,
    pub round_id: Option<String>,
    pub settings: Option<Settings>,
    pub topic: Option<Topic>,
    pub current: Option<ShownSlide>,
    pub blackout: bool,
    pub click: Option<String>,
    pub min_dwell_ms: u64,
    pub elapsed_ms: u64,
    pub debug: Debug,
    pub offline: bool,
    pub microphone: String,
}

#[derive(Clone, Default, Serialize)]
pub struct Debug {
    transcript: Vec<TranscriptSegment>,
    next_trap: Option<Trap>,
    candidate_ready: bool,
    generating: bool,
    dirty: bool,
    pending_claims: usize,
    generation_ms: Option<u64>,
    extraction_ms: Option<u64>,
    speech_ms: Option<u64>,
    last_click_ms: Option<f64>,
    last_error: Option<String>,
}

impl Debug {
    pub fn has_pending_work(&self) -> bool {
        self.generating || self.dirty || self.pending_claims > 0
    }
}

#[derive(Clone)]
#[cfg_attr(not(feature = "audio"), allow(dead_code))]
pub struct AudioGuide {
    pub round_id: String,
    pub start: Instant,
    pub capture_since: Instant,
    pub active: bool,
    pub closed: bool,
    pub prompt: String,
    pub recording: Option<PathBuf>,
}

pub struct Speech {
    pub round_id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub slide_index: Option<usize>,
}

#[derive(Clone)]
pub struct Game {
    tx: mpsc::Sender<Event>,
    pub view: watch::Receiver<View>,
    #[cfg_attr(not(feature = "audio"), allow(dead_code))]
    pub audio: watch::Receiver<Option<AudioGuide>>,
}

enum Event {
    Action(Action, oneshot::Sender<Result<(), String>>),
    Prepared(Job<Prepared>),
    Replay(
        Topic,
        Settings,
        Option<Box<ShownSlide>>,
        bool,
        oneshot::Sender<Result<String, String>>,
    ),
    Claims(String, u64, Job<Vec<NewClaim>>),
    Candidate(String, usize, Option<u64>, Job<Slide>),
    Speech(Speech),
    #[cfg(feature = "audio")]
    Microphone(String),
    Synthetic(String, Vec<Attempt>),
}

pub struct Options {
    pub dwell: Duration,
    pub microphone: String,
}

struct Actor {
    tx: mpsc::Sender<Event>,
    view: watch::Sender<View>,
    audio: watch::Sender<Option<AudioGuide>>,
    generator: Generator,
    store: Store,
    recent: Vec<Topic>,
    options: Options,
    preparing: Option<Settings>,
    round: Option<Round>,
    closed_rounds: VecDeque<Round>,
    in_flight: Option<(String, usize)>,
}

struct Round {
    deck: Deck,
    agenda: Slide,
    gifts: VecDeque<Slide>,
    slot: Option<Slot>,
    clock: Option<Instant>,
    capture_since: Option<Instant>,
    shown_at: Option<Instant>,
    paused_at: Option<Instant>,
    click: Option<String>,
    last_asr_ms: Option<u64>,
    last_gen_ms: Option<u64>,
    last_claim_ms: Option<u64>,
    last_error: Option<String>,
    next_setup_id: u64,
    next_claim_id: u64,
    pending_claims: usize,
    replay_extra_question: Option<bool>,
}

struct Slot {
    index: usize,
    trap: Trap,
    hot: Option<(Slide, Option<u64>)>,
    dirty: bool,
    words: usize,
}

impl Round {
    fn now(&self) -> u64 {
        self.clock.map_or(0, |t| t.elapsed().as_millis() as u64)
    }

    fn show(
        &mut self,
        index: usize,
        stage: Stage,
        slide: Slide,
        newest: Option<u64>,
        fallback: bool,
    ) {
        let now = self.now();
        let staleness_ms = newest.map(|end| now.saturating_sub(end));
        if matches!(stage, Stage::Content | Stage::Audience) {
            for claim in &mut self.deck.claims {
                if slide.targets.contains(&claim.id) {
                    claim.used_by.push(index);
                }
            }
            self.deck
                .open_setups
                .retain(|setup| Some(setup.id) != slide.pays_off);
            for setup in &slide.plants {
                self.deck.open_setups.push(Setup {
                    id: self.next_setup_id,
                    description: setup.description.clone(),
                    planted_on: index,
                    pay_off_after: index + setup.slides_until_payoff,
                });
                self.next_setup_id += 1;
            }
            self.deck.trap_history.push(slide.trap);
        }
        self.deck.slides.push(ShownSlide {
            index,
            stage,
            shown_at_ms: now,
            staleness_ms,
            fallback,
            slide,
        });
        self.shown_at = Some(Instant::now());
    }

    fn close(&mut self, index: usize) {
        self.slot = None;
        self.paused_at = None;
        self.deck.ended_at_ms = Some(self.now());
        self.show(
            index,
            Stage::Closing,
            Slide::new(
                "Thank you / Questions?",
                SlideBody::BigStatement {
                    text: "The minutes will reflect our optimism.".into(),
                },
                Trap::Gift,
            ),
            None,
            false,
        );
    }

    fn advance(&mut self, min_dwell: Duration, click: Option<String>) {
        let Some(current) = self.deck.slides.last() else {
            return;
        };
        if self.paused_at.is_some()
            || current.stage == Stage::Closing
            || self.shown_at.is_some_and(|at| at.elapsed() < min_dwell)
        {
            return;
        }
        let index = current.index + 1;
        self.click = click;
        match current.stage {
            Stage::Title => self.show(1, Stage::Content, self.agenda.clone(), None, false),
            _ => {
                let Some(slot) = self.slot.take() else {
                    self.close(index);
                    return;
                };
                let (slide, newest, fallback) = match slot.hot {
                    Some((slide, newest)) => (slide, newest, false),
                    None => {
                        let slide = match slot.trap {
                            Trap::Conclusion => arc::conclusion(&arc::anchors(&self.deck)),
                            Trap::AudienceQ if index > self.deck.settings.length => {
                                arc::audience(&self.deck.topic)
                            }
                            _ => self
                                .gifts
                                .pop_front()
                                .unwrap_or_else(|| arc::gift(&self.deck.topic, index)),
                        };
                        let newest = if slot.trap == Trap::Conclusion {
                            self.deck
                                .transcript
                                .iter()
                                .rev()
                                .find(|s| {
                                    transcript_for_model(&s.text, self.deck.settings.spice)
                                        .is_some()
                                })
                                .map(|s| s.t_end_ms)
                        } else {
                            None
                        };
                        (slide, newest, true)
                    }
                };
                let stage = if index > self.deck.settings.length {
                    Stage::Audience
                } else {
                    Stage::Content
                };
                self.show(index, stage, slide, newest, fallback);
            }
        }
        let length = self.deck.settings.length;
        let extra_question = index == length
            && self.replay_extra_question.unwrap_or_else(|| {
                !self.deck.trap_history.contains(&Trap::AudienceQ)
                    && self
                        .deck
                        .trap_history
                        .iter()
                        .rev()
                        .take_while(|&&trap| trap != Trap::Gift)
                        .count()
                        < if self.deck.settings.difficulty == Difficulty::Easy {
                            2
                        } else {
                            3
                        }
                    && rand::rng().random_ratio(1, 3)
            });
        if index < length || extra_question {
            self.slot = Some(Slot {
                index: index + 1,
                trap: arc::choose_trap(
                    &self.deck,
                    index + 1,
                    self.replay_extra_question == Some(true),
                ),
                hot: None,
                dirty: true,
                words: 0,
            });
        }
    }
}

impl Game {
    pub fn start(generator: Generator, store: Store, options: Options) -> Self {
        let (tx, rx) = mpsc::channel(128);
        let (view_tx, view) = watch::channel(View {
            screen: Screen::Setup,
            round_id: None,
            settings: None,
            topic: None,
            current: None,
            blackout: false,
            click: None,
            min_dwell_ms: options.dwell.as_millis() as u64,
            elapsed_ms: 0,
            debug: Debug::default(),
            offline: generator.offline(),
            microphone: options.microphone.clone(),
        });
        let (audio_tx, audio) = watch::channel(None);
        let actor = Actor {
            tx: tx.clone(),
            view: view_tx,
            audio: audio_tx,
            generator,
            recent: store.recent_topics(),
            store,
            options,
            preparing: None,
            round: None,
            closed_rounds: VecDeque::new(),
            in_flight: None,
        };
        tokio::spawn(actor.run(rx));
        Self { tx, view, audio }
    }

    pub async fn action(&self, action: Action) -> Result<(), String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Event::Action(action, reply))
            .await
            .map_err(|_| "Game stopped".to_owned())?;
        rx.await.map_err(|_| "Game stopped".to_owned())?
    }

    pub async fn speech(&self, speech: Speech) {
        let _ = self.tx.send(Event::Speech(speech)).await;
    }

    pub async fn prepare_replay(
        &self,
        topic: Topic,
        settings: Settings,
        opening: Option<ShownSlide>,
        extra_question: bool,
    ) -> Result<String, String> {
        let (reply, rx) = oneshot::channel();
        self.tx
            .send(Event::Replay(
                topic,
                settings,
                opening.map(Box::new),
                extra_question,
                reply,
            ))
            .await
            .map_err(|_| "Game stopped".to_owned())?;
        rx.await.map_err(|_| "Game stopped".to_owned())?
    }

    #[cfg(feature = "audio")]
    pub fn speech_blocking(&self, speech: Speech) {
        let _ = self.tx.blocking_send(Event::Speech(speech));
    }

    #[cfg(feature = "audio")]
    pub fn microphone(&self, status: String) {
        let _ = self.tx.try_send(Event::Microphone(status));
    }

    pub async fn synthetic_attempts(&self, id: String, attempts: Vec<Attempt>) {
        let _ = self.tx.send(Event::Synthetic(id, attempts)).await;
    }
}

impl Actor {
    async fn run(mut self, mut rx: mpsc::Receiver<Event>) {
        while let Some(event) = rx.recv().await {
            let mut reply = None;
            match event {
                Event::Action(action, tx) => reply = Some((tx, self.action(action))),
                Event::Prepared(job) => self.prepared(job),
                Event::Replay(topic, settings, opening, extra_question, reply) => {
                    let result =
                        self.prepare_replay(topic, settings, opening.map(|s| *s), extra_question);
                    self.publish();
                    let _ = reply.send(result);
                }
                Event::Claims(id, segment, job) => self.claims(&id, segment, job),
                Event::Candidate(id, index, newest, job) => self.completed(id, index, newest, job),
                Event::Speech(speech) => self.speech(speech, false),
                #[cfg(feature = "audio")]
                Event::Microphone(status) => self.options.microphone = status,
                Event::Synthetic(id, mut attempts) => self.log(&id, &mut attempts, false),
            }
            self.maybe_generate();
            self.publish();
            if let Some((tx, result)) = reply {
                let _ = tx.send(result);
            }
        }
    }

    fn action(&mut self, action: Action) -> Result<(), String> {
        if let Action::Prepare { mut settings } = action {
            if self.preparing.is_some() || self.round.is_some() {
                return Err("Finish the current round before preparing another".into());
            }
            if !(5..=12).contains(&settings.length) {
                return Err("Choose 5–12 content slides".into());
            }
            settings.presenter_name = settings.presenter_name.trim().to_owned();
            if !settings.presenter_name.is_empty() {
                arc::check_text(&settings.presenter_name, 60, settings.spice)?;
            }
            let generator = self.generator.clone();
            let tx = self.tx.clone();
            let recent = self.recent.clone();
            self.preparing = Some(settings.clone());
            tokio::spawn(async move {
                let job = generator.prepare(&settings, recent).await;
                let _ = tx.send(Event::Prepared(job)).await;
            });
            return Ok(());
        }
        let Some(round) = &mut self.round else {
            return Ok(());
        };
        match action {
            Action::Reveal if round.clock.is_none() => {
                round.clock = Some(Instant::now());
                round.capture_since = round.clock;
                let topic = &round.deck.topic.text;
                let slide = Slide::new(
                    topic.title.clone(),
                    SlideBody::BigStatement {
                        text: topic.subtitle.clone(),
                    },
                    Trap::Gift,
                );
                round.show(0, Stage::Title, slide, None, false);
            }
            Action::Advance { click } => {
                let shown = round.deck.slides.len();
                round.advance(self.options.dwell, click.filter(|s| s.len() <= 80));
                if round.deck.slides.len() == shown {
                    return Ok(());
                }
            }
            Action::Blackout if round.clock.is_some() && round.deck.ended_at_ms.is_none() => {
                if let Some(at) = round.paused_at.take() {
                    round.shown_at = round.shown_at.map(|shown| shown + at.elapsed());
                    round.capture_since = Some(Instant::now());
                } else {
                    round.paused_at = Some(Instant::now());
                }
            }
            Action::Regenerate if round.deck.ended_at_ms.is_none() => {
                if let Some(slot) = &mut round.slot {
                    slot.dirty = true;
                }
            }
            Action::End if round.clock.is_some() && round.deck.ended_at_ms.is_none() => {
                round.click = None;
                round.close(round.deck.slides.last().map_or(0, |s| s.index + 1));
            }
            Action::Reset if round.deck.ended_at_ms.is_some() || round.clock.is_none() => {
                if let Some(round) = self.round.take().filter(|r| r.deck.ended_at_ms.is_some()) {
                    self.closed_rounds.push_front(round);
                    self.closed_rounds.truncate(2);
                }
            }
            Action::Transcript { text }
                if round.clock.is_some()
                    && round.paused_at.is_none()
                    && round.deck.ended_at_ms.is_none() =>
            {
                let now = round.now();
                let speech = Speech {
                    round_id: round.deck.id.clone(),
                    start_ms: now,
                    end_ms: now,
                    text,
                    slide_index: None,
                };
                self.speech(speech, true);
                return Ok(());
            }
            Action::Displayed {
                round_id,
                index,
                click,
                ms,
            } if round.deck.id == round_id
                && round.click.as_deref() == Some(&click)
                && round.deck.slides.last().is_some_and(|s| s.index == index)
                && (0.0..=30_000.0).contains(&ms) =>
            {
                if !round
                    .deck
                    .metrics
                    .click_to_display_ms
                    .iter()
                    .any(|entry| entry.slide_index == index)
                {
                    round.deck.metrics.click_to_display_ms.push(ClickLatency {
                        slide_index: index,
                        ms,
                    });
                }
            }
            _ => return Ok(()),
        }
        if let Some(round) = &self.round {
            self.store.save(&round.deck);
        }
        self.update_audio();
        Ok(())
    }

    fn prepared(&mut self, mut job: Job<Prepared>) {
        let Some(settings) = self.preparing.take() else {
            return;
        };
        let prepared = job.value.expect("preparation has a local fallback");
        self.install(settings, prepared, &mut job.attempts);
    }

    fn prepare_replay(
        &mut self,
        topic: Topic,
        mut settings: Settings,
        opening: Option<ShownSlide>,
        extra_question: bool,
    ) -> Result<String, String> {
        if self.round.is_some() || self.preparing.is_some() || !(5..=12).contains(&settings.length)
        {
            return Err("Cannot start a replay with these settings".into());
        }
        let spice = settings.spice;
        arc::check_text(&topic.text.title, 60, spice)?;
        arc::check_text(&topic.text.subtitle, 100, spice)?;
        arc::check_text(&topic.text.presenter_role, 100, spice)?;
        for value in [&topic.seed.noun, &topic.seed.domain, &topic.seed.framing] {
            arc::check_text(value, 28, spice)?;
        }
        if !settings.presenter_name.is_empty() {
            arc::check_text(&settings.presenter_name, 60, spice)?;
        }
        settings.record_audio = false;
        let agenda = opening
            .filter(|s| {
                s.index == 1
                    && s.stage == Stage::Content
                    && arc::validate_slide(&s.slide, Trap::Gift, spice, &[], &[], &[]).is_ok()
            })
            .map_or_else(|| arc::agenda(&topic), |s| s.slide);
        let gifts = (0..3).map(|i| arc::gift(&topic, i)).collect();
        let id = self.install(
            settings,
            Prepared {
                topic,
                agenda,
                gifts,
            },
            &mut Vec::new(),
        );
        if let Some(round) = &mut self.round {
            round.replay_extra_question = Some(extra_question);
        }
        Ok(id)
    }

    fn install(
        &mut self,
        settings: Settings,
        prepared: Prepared,
        attempts: &mut Vec<Attempt>,
    ) -> String {
        let id = store::round_id(&prepared.topic.text.title);
        self.recent.insert(0, prepared.topic.clone());
        self.recent.truncate(12);
        self.round = Some(Round {
            deck: Deck {
                id: id.clone(),
                topic: prepared.topic,
                settings,
                slides: Vec::new(),
                transcript: Vec::new(),
                claims: Vec::new(),
                open_setups: Vec::new(),
                trap_history: Vec::new(),
                ended_at_ms: None,
                metrics: Metrics::default(),
                laughs: Vec::new(),
            },
            agenda: prepared.agenda,
            gifts: prepared.gifts.into(),
            slot: None,
            clock: None,
            capture_since: None,
            shown_at: None,
            paused_at: None,
            click: None,
            last_asr_ms: None,
            last_gen_ms: None,
            last_claim_ms: None,
            last_error: None,
            next_setup_id: 1,
            next_claim_id: 1,
            pending_claims: 0,
            replay_extra_question: None,
        });
        self.log(&id, attempts, false);
        id
    }

    fn speech(&mut self, speech: Speech, typed: bool) {
        let Some(round) = self
            .round
            .as_mut()
            .filter(|r| r.deck.id == speech.round_id)
            .or_else(|| {
                self.closed_rounds
                    .iter_mut()
                    .find(|r| r.deck.id == speech.round_id)
            })
        else {
            return;
        };
        if round.clock.is_none()
            || speech.end_ms < speech.start_ms
            || speech.slide_index.is_none()
                && round
                    .deck
                    .ended_at_ms
                    .is_some_and(|end| speech.start_ms >= end)
        {
            return;
        }
        let text: String = speech
            .text
            .trim()
            .chars()
            .filter(|&c| c != '\0')
            .take(1_000)
            .collect();
        if text.is_empty() {
            return;
        }
        let slide_index = round
            .deck
            .slides
            .iter()
            .rev()
            .find(|s| {
                s.stage != Stage::Closing
                    && speech
                        .slide_index
                        .map_or(s.shown_at_ms <= speech.start_ms, |index| s.index == index)
            })
            .map_or(0, |s| s.index);
        let id = round.deck.transcript.len() as u64 + 1;
        let segment = TranscriptSegment {
            id,
            t_start_ms: speech.start_ms,
            t_end_ms: speech.end_ms,
            text,
            slide_index,
        };
        let spice = round.deck.settings.spice;
        let safe = transcript_for_model(&segment.text, spice);
        if let Some(text) = safe {
            round.pending_claims += 1;
            if let Some(slot) = &mut round.slot {
                let words = text.split_whitespace().count();
                slot.words += words;
                if slot.words >= 15 || words >= 6 {
                    slot.dirty = true;
                }
            }
            let recent = round
                .deck
                .transcript
                .iter()
                .rev()
                .take(3)
                .rev()
                .filter_map(|past| {
                    let mut s = past.clone();
                    s.text = transcript_for_model(&past.text, spice)?;
                    Some(s)
                })
                .collect();
            let safe_segment = TranscriptSegment {
                text,
                ..segment.clone()
            };
            let tx = self.tx.clone();
            let generator = self.generator.clone();
            let round_id = round.deck.id.clone();
            tokio::spawn(async move {
                let job = generator.extract(safe_segment, recent, spice).await;
                let _ = tx.send(Event::Claims(round_id, id, job)).await;
            });
        }
        if !typed {
            round.last_asr_ms = Some(round.now().saturating_sub(segment.t_end_ms));
        }
        let position = round
            .deck
            .transcript
            .partition_point(|s| s.t_end_ms <= segment.t_end_ms);
        round.deck.transcript.insert(position, segment);
        self.store.save(&round.deck);
    }

    fn claims(&mut self, id: &str, segment_id: u64, mut job: Job<Vec<NewClaim>>) {
        let applies = if let Some(round) = self
            .round
            .as_mut()
            .filter(|r| r.deck.id == id)
            .or_else(|| self.closed_rounds.iter_mut().find(|r| r.deck.id == id))
            && let Some(segment) = round.deck.transcript.iter().find(|s| s.id == segment_id)
        {
            round.pending_claims -= 1;
            round.last_claim_ms = Some(job.attempts.iter().map(|a| a.latency_ms).sum());
            for content in job.value.unwrap_or_default() {
                if !segment.text.contains(&content.quote)
                    || round.deck.claims.iter().any(|claim| {
                        claim.segment == segment_id
                            && claim.content.quote == content.quote
                            && claim.content.kind == content.kind
                    })
                {
                    continue;
                }
                if matches!(content.kind, ClaimKind::Promise | ClaimKind::Throwaway)
                    && let Some(slot) = &mut round.slot
                {
                    slot.dirty = true;
                }
                let position = round
                    .deck
                    .claims
                    .partition_point(|claim| claim.segment <= segment_id);
                round.deck.claims.insert(
                    position,
                    Claim {
                        id: round.next_claim_id,
                        content,
                        segment: segment_id,
                        used_by: Vec::new(),
                    },
                );
                round.next_claim_id += 1;
            }
            true
        } else {
            false
        };
        self.log(id, &mut job.attempts, !applies);
        if applies {
            self.update_audio();
        }
    }

    fn maybe_generate(&mut self) {
        if self.in_flight.is_some() {
            return;
        }
        let Some(round) = self.round.as_mut().filter(|r| r.paused_at.is_none()) else {
            return;
        };
        let now_ms = round.now();
        let Some(slot) = round.slot.as_mut().filter(|slot| slot.dirty) else {
            return;
        };
        slot.dirty = false;
        slot.words = 0;
        let input = SlotInput::from_deck(&round.deck, slot.index, slot.trap, now_ms);
        let newest = input.newest_input_ms(&round.deck);
        let id = round.deck.id.clone();
        let index = slot.index;
        self.in_flight = Some((id.clone(), index));
        let generator = self.generator.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let job = generator.slide(input).await;
            let _ = tx.send(Event::Candidate(id, index, newest, job)).await;
        });
    }

    fn completed(&mut self, id: String, index: usize, newest: Option<u64>, mut job: Job<Slide>) {
        if self
            .in_flight
            .as_ref()
            .is_some_and(|(round, slot)| *round == id && *slot == index)
        {
            self.in_flight = None;
        }
        let mut discarded = true;
        if let Some(round) = self.round.as_mut().filter(|r| r.deck.id == id)
            && let Some(slot) = round.slot.as_mut().filter(|s| s.index == index)
        {
            round.last_gen_ms = Some(job.attempts.iter().map(|a| a.latency_ms).sum());
            if let Some(slide) = job.value {
                slot.hot = Some((slide, newest));
            }
            discarded = false;
        }
        self.log(&id, &mut job.attempts, discarded);
    }

    fn log(&mut self, id: &str, attempts: &mut Vec<Attempt>, discarded: bool) {
        for attempt in attempts.iter_mut() {
            attempt.discarded = discarded;
        }
        if let Some(round) = self
            .round
            .as_mut()
            .filter(|r| r.deck.id == id)
            .or_else(|| self.closed_rounds.iter_mut().find(|r| r.deck.id == id))
        {
            let metrics = &mut round.deck.metrics;
            metrics.attempts += attempts.len();
            metrics.discarded_candidates += usize::from(
                discarded
                    && attempts
                        .iter()
                        .any(|a| a.job == "slide" && a.result == "ok"),
            );
            for attempt in attempts.iter() {
                metrics.invalid_attempts += usize::from(attempt.result == "invalid");
                metrics.failed_attempts += usize::from(attempt.result == "error");
                metrics.input_tokens += attempt.input_tokens;
                metrics.output_tokens += attempt.output_tokens;
                if let Some(cost) = attempt.estimated_cost_usd {
                    *metrics.estimated_api_cost_usd.get_or_insert(0.0) += cost;
                }
            }
            if let Some(last) = attempts.last()
                && !discarded
            {
                if let Some(detail) = last.detail.as_ref() {
                    round.last_error = Some(format!("{}: {detail}", last.job));
                } else if last.job == "slide" {
                    round.last_error = None;
                }
            }
            self.store.save(&round.deck);
        }
        self.store.attempts(id, std::mem::take(attempts));
    }

    fn update_audio(&self) {
        let guide = self.round.as_ref().and_then(|round| {
            let start = round.clock?;
            let deck = &round.deck;
            let closed = deck.ended_at_ms.is_some();
            let terms = deck
                .claims
                .iter()
                .rev()
                .filter(|claim| claim.content.kind == ClaimKind::Entity)
                .take(6)
                .map(|c| c.content.text.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let title = deck.slides.last().map_or("", |s| s.slide.title.as_str());
            Some(AudioGuide {
                round_id: deck.id.clone(),
                start,
                capture_since: round.capture_since.unwrap_or(start),
                active: !closed && round.paused_at.is_none(),
                closed,
                prompt: format!("{}; {}. {terms}", deck.topic.text.title, title),
                recording: deck
                    .settings
                    .record_audio
                    .then(|| self.store.root.join(&deck.id).join("audio.wav")),
            })
        });
        self.audio.send_replace(guide);
    }

    fn publish(&self) {
        let round = self.round.as_ref();
        let screen = match round {
            Some(r) if r.deck.ended_at_ms.is_some() => Screen::Closed,
            Some(r) if r.clock.is_some() => Screen::Playing,
            Some(_) => Screen::Ready,
            None if self.preparing.is_some() => Screen::Preparing,
            _ => Screen::Setup,
        };
        let mut debug = round.map_or_else(Debug::default, |round| {
            let slot = round.slot.as_ref();
            Debug {
                transcript: round
                    .deck
                    .transcript
                    .iter()
                    .rev()
                    .take(4)
                    .rev()
                    .cloned()
                    .collect(),
                next_trap: slot.map(|s| s.trap),
                candidate_ready: slot.is_some_and(|s| s.hot.is_some()),
                dirty: slot.is_some_and(|s| s.dirty),
                pending_claims: round.pending_claims,
                generation_ms: round.last_gen_ms,
                extraction_ms: round.last_claim_ms,
                speech_ms: round.last_asr_ms,
                last_click_ms: round.deck.metrics.click_to_display_ms.last().map(|c| c.ms),
                last_error: round.last_error.clone(),
                ..Debug::default()
            }
        });
        debug.generating = self.in_flight.is_some();
        debug.pending_claims += self
            .closed_rounds
            .iter()
            .map(|r| r.pending_claims)
            .sum::<usize>();
        self.view.send_replace(View {
            screen,
            round_id: round.map(|r| r.deck.id.clone()),
            settings: round.map(|r| r.deck.settings.clone()),
            topic: round
                .filter(|_| matches!(screen, Screen::Playing | Screen::Closed))
                .map(|r| r.deck.topic.clone()),
            current: round.and_then(|r| r.deck.slides.last().cloned()),
            click: round.and_then(|r| r.click.clone()),
            blackout: round.is_some_and(|r| r.paused_at.is_some()),
            min_dwell_ms: self.options.dwell.as_millis() as u64,
            elapsed_ms: round.map_or(0, |r| r.deck.ended_at_ms.unwrap_or_else(|| r.now())),
            offline: self.generator.offline(),
            microphone: self.options.microphone.clone(),
            debug,
        });
    }
}
