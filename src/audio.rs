use std::{
    collections::VecDeque,
    fs::{self, File},
    io::BufWriter,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use tokio::sync::watch;
use webrtc_vad::{SampleRate, Vad, VadMode};
use whisper_rs::{
    FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters, WhisperState,
};

use crate::game::{AudioGuide, Game, Speech};

const RATE: u32 = 16_000;
const FRAME_MS: u64 = 20;
const FRAME: usize = (RATE as usize * FRAME_MS as usize) / 1000;
const SILENCE_MS: u64 = 600;
const MAX_UTTERANCE_MS: u64 = 8_000;

pub struct Audio {
    stop: Arc<AtomicBool>,
    thread: thread::JoinHandle<()>,
}

impl Audio {
    pub async fn shutdown(self) -> Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        tokio::task::spawn_blocking(move || self.thread.join())
            .await?
            .map_err(|_| anyhow!("Audio thread panicked"))
    }
}

pub fn start(game: Game, model: PathBuf) -> Result<Audio> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let thread = thread::Builder::new()
        .name("microphone".into())
        .spawn(move || {
            if let Err(error) = capture(&game, &model, stop_flag) {
                tracing::warn!(%error, "Microphone pipeline stopped");
                game.microphone(format!("Mic unavailable: {error} · typed input available"));
            }
        })?;
    Ok(Audio { stop, thread })
}

struct Chunk {
    capture_since: Instant,
    start_us: u64,
    samples: Vec<f32>,
}

struct Utterance {
    id: String,
    prompt: String,
    start_ms: u64,
    end_ms: u64,
    samples: Vec<f32>,
}

fn stream<S: SizedSample>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    guide: watch::Receiver<Option<AudioGuide>>,
    sender: mpsc::SyncSender<Chunk>,
    error: mpsc::Sender<String>,
) -> Result<cpal::Stream>
where
    f32: FromSample<S>,
{
    let channels = usize::from(config.channels);
    Ok(device.build_input_stream(
        config,
        move |data: &[S], info| {
            let (capture_since, start) = {
                let guide = guide.borrow();
                let Some(guide) = guide.as_ref().filter(|g| g.active) else {
                    return;
                };
                (guide.capture_since, guide.start)
            };
            let timestamp = info.timestamp();
            let now = Instant::now();
            let capture = timestamp
                .callback
                .duration_since(&timestamp.capture)
                .and_then(|age| now.checked_sub(age))
                .unwrap_or(now);
            if capture < capture_since {
                return;
            }
            let samples = data
                .chunks_exact(channels)
                .map(|frame| {
                    frame
                        .iter()
                        .map(|&sample| f32::from_sample_(sample))
                        .sum::<f32>()
                        / channels as f32
                })
                .collect();
            let _ = sender.try_send(Chunk {
                capture_since,
                start_us: capture.duration_since(start).as_micros() as u64,
                samples,
            });
        },
        move |failure| {
            let _ = error.send(failure.to_string());
        },
        None,
    )?)
}

fn capture(game: &Game, model: &Path, stop: Arc<AtomicBool>) -> Result<()> {
    let device = cpal::default_host()
        .default_input_device()
        .context("No default input device")?;
    let supported = device
        .default_input_config()
        .context("Reading default input format")?;
    let config = supported.config();
    let (input, incoming) = mpsc::sync_channel(24);
    let (error, errors) = mpsc::channel();
    let guide = game.audio.clone();
    let stream = match supported.sample_format() {
        SampleFormat::F32 => stream::<f32>(&device, &config, guide, input, error),
        SampleFormat::F64 => stream::<f64>(&device, &config, guide, input, error),
        SampleFormat::I8 => stream::<i8>(&device, &config, guide, input, error),
        SampleFormat::I16 => stream::<i16>(&device, &config, guide, input, error),
        SampleFormat::I32 => stream::<i32>(&device, &config, guide, input, error),
        SampleFormat::I64 => stream::<i64>(&device, &config, guide, input, error),
        SampleFormat::U8 => stream::<u8>(&device, &config, guide, input, error),
        SampleFormat::U16 => stream::<u16>(&device, &config, guide, input, error),
        SampleFormat::U32 => stream::<u32>(&device, &config, guide, input, error),
        SampleFormat::U64 => stream::<u64>(&device, &config, guide, input, error),
        format => anyhow::bail!("Unsupported microphone format: {format}"),
    }
    .context("Opening microphone (check system microphone permissions)")?;
    let mut decoder = Decoder::load(model)?;
    if stop.load(Ordering::Relaxed) {
        return Ok(());
    }
    stream.play().context("Starting microphone")?;
    let (utterances, jobs) = mpsc::sync_channel::<Utterance>(3);
    let decoder_game = game.clone();
    let worker = thread::Builder::new()
        .name("whisper".into())
        .spawn(move || {
            while let Ok(utterance) = jobs.recv() {
                match decoder.transcribe(&utterance.samples, &utterance.prompt) {
                    Ok(Some((text, _))) => decoder_game.speech_blocking(Speech {
                        round_id: utterance.id,
                        start_ms: utterance.start_ms,
                        end_ms: utterance.end_ms,
                        text,
                        slide_index: None,
                    }),
                    Ok(None) => {}
                    Err(error) => tracing::warn!(%error, "Whisper transcription failed"),
                }
            }
        })?;
    game.microphone(format!(
        "Mic ready · {}",
        device.name().unwrap_or_else(|_| "default device".into())
    ));
    let result = pump(
        game.audio.clone(),
        config.sample_rate.0,
        incoming,
        &utterances,
        errors,
        stop,
    );
    drop(stream);
    drop(utterances);
    worker
        .join()
        .map_err(|_| anyhow!("Whisper worker panicked"))?;
    result
}

fn pump(
    mut guides: watch::Receiver<Option<AudioGuide>>,
    source_rate: u32,
    incoming: mpsc::Receiver<Chunk>,
    utterances: &mpsc::SyncSender<Utterance>,
    errors: mpsc::Receiver<String>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    let mut guide = None::<AudioGuide>;
    let mut pipeline = Pipeline::new(source_rate);
    let mut recording = None;
    let mut record_failed = false;
    let result = loop {
        let update = guides.borrow_and_update().clone();
        let active = update.as_ref().filter(|g| g.active);
        if let Some(before) = guide.as_ref().filter(|g| g.active)
            && active.is_none_or(|current| current.capture_since != before.capture_since)
        {
            pipeline.flush(before, utterances);
            pipeline = Pipeline::new(source_rate);
        }
        let round_changed =
            guide.as_ref().map(|g| &g.round_id) != update.as_ref().map(|g| &g.round_id);
        if round_changed || update.as_ref().is_none_or(|g| g.closed) {
            finish_wav(&mut recording);
            record_failed = false;
        }
        guide = update;
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        if let Ok(error) = errors.try_recv() {
            break Err(anyhow!(error));
        }
        let Ok(chunk) = incoming.recv_timeout(Duration::from_millis(40)) else {
            continue;
        };
        let Some(current) = guide
            .as_ref()
            .filter(|g| g.active && chunk.capture_since == g.capture_since)
        else {
            continue;
        };
        // A pause or close may have arrived while the thread was waiting for input.
        if guides.has_changed().unwrap_or(false)
            && guides
                .borrow()
                .as_ref()
                .is_none_or(|new| !new.active || new.capture_since != current.capture_since)
        {
            continue;
        }
        if let Some(path) = &current.recording
            && recording.is_none()
            && !record_failed
        {
            match create_wav(path) {
                Ok(file) => recording = Some(file),
                Err(error) => {
                    tracing::warn!(%error, "Could not start audio recording");
                    record_failed = true;
                }
            }
        }
        pipeline.push(
            chunk,
            current,
            utterances,
            &mut recording,
            &mut record_failed,
        );
    };
    if let Some(guide) = &guide {
        pipeline.flush(guide, utterances);
    }
    finish_wav(&mut recording);
    result
}

type Recording = hound::WavWriter<BufWriter<File>>;

fn create_wav(path: &Path) -> Result<Recording> {
    fs::create_dir_all(path.parent().context("Invalid audio recording path")?)?;
    Ok(hound::WavWriter::create(
        path,
        hound::WavSpec {
            channels: 1,
            sample_rate: RATE,
            bits_per_sample: 16,
            sample_format: hound::SampleFormat::Int,
        },
    )?)
}

fn finish_wav(recording: &mut Option<Recording>) {
    if let Some(file) = recording.take()
        && let Err(error) = file.finalize()
    {
        tracing::warn!(%error, "Could not finalize audio recording");
    }
}

fn pcm16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
}

/// Box-filter resampling, carrying fractional source samples across callback boundaries.
struct Resampler {
    source_rate: u32,
    weight: u32,
    sum: f32,
}

impl Resampler {
    fn push(&mut self, sample: f32, output: &mut Vec<f32>) {
        let mut remaining = RATE;
        while remaining > 0 {
            let weight = remaining.min(self.source_rate - self.weight);
            self.sum += sample * weight as f32;
            self.weight += weight;
            remaining -= weight;
            if self.weight == self.source_rate {
                output.push(self.sum / self.source_rate as f32);
                self.weight = 0;
                self.sum = 0.0;
            }
        }
    }
}

struct Pipeline {
    vad: Vad,
    resample: Resampler,
    pcm: Vec<f32>,
    preroll: VecDeque<[f32; FRAME]>,
    speech: Vec<f32>,
    next_frame_ms: Option<u64>,
    expected_chunk_us: Option<u64>,
    start_ms: u64,
    end_ms: u64,
    voiced_frames: usize,
}

impl Pipeline {
    fn new(source_rate: u32) -> Self {
        Self {
            vad: Vad::new_with_rate_and_mode(SampleRate::Rate16kHz, VadMode::Aggressive),
            resample: Resampler {
                source_rate,
                weight: 0,
                sum: 0.0,
            },
            pcm: Vec::new(),
            preroll: VecDeque::with_capacity(6),
            speech: Vec::new(),
            next_frame_ms: None,
            expected_chunk_us: None,
            start_ms: 0,
            end_ms: 0,
            voiced_frames: 0,
        }
    }

    fn push(
        &mut self,
        chunk: Chunk,
        guide: &AudioGuide,
        output: &mpsc::SyncSender<Utterance>,
        recording: &mut Option<Recording>,
        record_failed: &mut bool,
    ) {
        if self
            .expected_chunk_us
            .is_some_and(|expected| expected.abs_diff(chunk.start_us) > 100_000)
        {
            self.flush(guide, output);
            *self = Self::new(self.resample.source_rate);
        }
        self.expected_chunk_us = Some(
            chunk.start_us
                + chunk.samples.len() as u64 * 1_000_000 / u64::from(self.resample.source_rate),
        );
        self.next_frame_ms.get_or_insert(chunk.start_us / 1_000);
        for sample in chunk.samples {
            self.resample
                .push(if sample.is_finite() { sample } else { 0.0 }, &mut self.pcm);
        }
        let mut consumed = 0;
        while let Some(frame) = self.pcm.get(consumed..consumed + FRAME) {
            let frame: [f32; FRAME] = frame.try_into().expect("frame length checked");
            let pcm = frame.map(pcm16);
            if let Some(file) = recording
                && let Err(error) = pcm.iter().try_for_each(|&sample| file.write_sample(sample))
            {
                tracing::warn!(%error, "Could not write audio recording");
                finish_wav(recording);
                *record_failed = true;
            }
            let time = self.next_frame_ms.expect("PCM has a clock");
            self.next_frame_ms = Some(time + FRAME_MS);
            let voice = self.vad.is_voice_segment(&pcm).unwrap_or(false);
            self.frame(frame, time, voice, guide, output);
            consumed += FRAME;
        }
        self.pcm.drain(..consumed);
    }

    fn frame(
        &mut self,
        frame: [f32; FRAME],
        time: u64,
        voice: bool,
        guide: &AudioGuide,
        output: &mpsc::SyncSender<Utterance>,
    ) {
        if self.speech.is_empty() {
            if !voice {
                if self.preroll.len() == 6 {
                    self.preroll.pop_front();
                }
                self.preroll.push_back(frame);
                return;
            }
            self.start_ms = time.saturating_sub(self.preroll.len() as u64 * FRAME_MS);
            self.speech.extend(self.preroll.drain(..).flatten());
        }
        self.speech.extend_from_slice(&frame);
        let end = time + FRAME_MS;
        if voice {
            self.end_ms = end;
            self.voiced_frames += 1;
        }
        if end.saturating_sub(self.end_ms) >= SILENCE_MS
            || end.saturating_sub(self.start_ms) >= MAX_UTTERANCE_MS
        {
            self.flush(guide, output);
        }
    }

    fn flush(&mut self, guide: &AudioGuide, output: &mpsc::SyncSender<Utterance>) {
        let mut samples = std::mem::take(&mut self.speech);
        if self.voiced_frames >= 7 {
            let length_ms = self.end_ms.saturating_sub(self.start_ms) + 160;
            samples.truncate((length_ms * u64::from(RATE) / 1_000) as usize);
            let energy = samples.iter().map(|n| n * n).sum::<f32>() / samples.len().max(1) as f32;
            tracing::debug!(round = %guide.round_id, duration_ms = length_ms, rms = energy.sqrt(), "Utterance");
            let job = Utterance {
                id: guide.round_id.clone(),
                prompt: guide.prompt.clone(),
                start_ms: self.start_ms,
                end_ms: self.end_ms,
                samples,
            };
            if output.try_send(job).is_err() {
                tracing::warn!("Whisper could not keep up; consider a smaller model");
            }
        }
        self.voiced_frames = 0;
        self.preroll.clear();
    }
}

struct Decoder {
    context: WhisperContext,
    state: WhisperState,
    threads: i32,
}

impl Decoder {
    fn load(model: &Path) -> Result<Self> {
        whisper_rs::install_logging_hooks();
        let mut options = WhisperContextParameters::default();
        options.use_gpu(cfg!(feature = "metal"));
        let context = WhisperContext::new_with_params(model, options)
            .with_context(|| format!("Loading Whisper model {}", model.display()))?;
        let state = context.create_state()?;
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(6) as i32);
        Ok(Self {
            context,
            state,
            threads,
        })
    }

    fn transcribe(&mut self, audio: &[f32], prompt: &str) -> Result<Option<(String, f32)>> {
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some("en"));
        params.set_n_threads(self.threads);
        params.set_no_context(true);
        params.set_no_timestamps(true);
        params.set_print_special(false);
        params.set_print_progress(false);
        params.set_print_realtime(false);
        params.set_print_timestamps(false);
        params.set_suppress_nst(true);
        params.set_audio_ctx(512);
        let tokens = self.context.tokenize(prompt, 256).unwrap_or_default();
        if !tokens.is_empty() {
            params.set_tokens(&tokens);
        }
        self.state.full(params, audio)?;
        let eot = self.context.token_eot();
        let mut text = Vec::new();
        let mut score = 0.0;
        let mut count = 0;
        for segment in self.state.as_iter() {
            if segment.no_speech_probability() >= 0.6 {
                continue;
            }
            let (sum, tokens) = (0..segment.n_tokens())
                .filter_map(|i| segment.get_token(i))
                .filter(|token| token.token_id() < eot)
                .fold((0.0, 0), |(sum, count), token| {
                    (sum + token.token_probability().max(1e-8).ln(), count + 1)
                });
            if tokens == 0 || sum / (tokens as f32) < -1.0 {
                continue;
            }
            let line = segment.to_str_lossy()?.trim().to_owned();
            if !line.is_empty() && !hallucination(&line) {
                text.push(line);
                score += sum;
                count += tokens;
            }
        }
        Ok((count > 0).then(|| (text.join(" "), score / count as f32)))
    }
}

fn hallucination(text: &str) -> bool {
    let normalized = text
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    matches!(
        normalized.as_str(),
        "thank you for watching"
            | "thanks for watching"
            | "subtitles by the amara.org community"
            | "subscribe"
            | "music"
            | "laughter"
            | "applause"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guide() -> AudioGuide {
        let now = Instant::now();
        AudioGuide {
            round_id: "test".into(),
            start: now,
            capture_since: now,
            active: true,
            closed: false,
            prompt: "An emergency briefing on soup.".into(),
            recording: None,
        }
    }

    #[test]
    fn utterances_end_at_last_voice_and_force_cut_at_eight_seconds() {
        let guide = guide();
        let (tx, rx) = mpsc::sync_channel(3);
        let mut pipeline = Pipeline::new(RATE);
        let frame = [0.1; FRAME];
        for i in 0..10 {
            pipeline.frame(frame, i * FRAME_MS, true, &guide, &tx);
        }
        for i in 10..39 {
            pipeline.frame([0.0; FRAME], i * FRAME_MS, false, &guide, &tx);
        }
        assert!(rx.try_recv().is_err());
        pipeline.frame([0.0; FRAME], 39 * FRAME_MS, false, &guide, &tx);
        let utterance = rx.try_recv().unwrap();
        assert_eq!((utterance.start_ms, utterance.end_ms), (0, 200));
        for i in 50..450 {
            pipeline.frame(frame, i * FRAME_MS, true, &guide, &tx);
        }
        let utterance = rx.try_recv().unwrap();
        assert_eq!((utterance.start_ms, utterance.end_ms), (1_000, 9_000));
        assert_eq!(utterance.samples.len(), 128_000);
    }

    #[test]
    #[ignore = "requires a local Whisper model and a 16-bit 16 kHz mono speech WAV"]
    fn transcribes_wav_through_vad_and_whisper() -> Result<()> {
        let model = PathBuf::from(std::env::var("HECKLEDECK_WHISPER_MODEL")?);
        let path = std::env::var("HECKLEDECK_TEST_WAV")?;
        let expected = std::env::var("HECKLEDECK_TEST_EXPECT")?.to_lowercase();
        let mut reader = hound::WavReader::open(path)?;
        assert_eq!(reader.spec().sample_rate, RATE);
        assert_eq!(reader.spec().channels, 1);
        let pcm = reader
            .samples::<i16>()
            .map(|s| s.map(|n| f32::from(n) / f32::from(i16::MAX)))
            .collect::<Result<Vec<_>, _>>()?;
        let (tx, rx) = mpsc::sync_channel(8);
        let guide = guide();
        let mut pipeline = Pipeline::new(RATE);
        for (i, samples) in pcm.chunks(FRAME).enumerate() {
            pipeline.push(
                Chunk {
                    capture_since: guide.capture_since,
                    start_us: i as u64 * FRAME_MS * 1_000,
                    samples: samples.to_vec(),
                },
                &guide,
                &tx,
                &mut None,
                &mut false,
            );
        }
        pipeline.flush(&guide, &tx);
        drop(tx);
        let mut decoder = Decoder::load(&model)?;
        let mut transcript = Vec::new();
        for utterance in rx {
            if let Some((text, confidence)) =
                decoder.transcribe(&utterance.samples, &utterance.prompt)?
            {
                eprintln!("{text} (mean log probability {confidence:.2})");
                transcript.push(text);
            }
        }
        assert!(
            transcript.join(" ").to_lowercase().contains(&expected),
            "{transcript:?}"
        );
        Ok(())
    }
}
