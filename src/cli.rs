use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow};
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::{
    game::{Action, Game, Screen, Speech, View},
    generator::Generator,
    model::{Settings, Stage},
    store::{Store, read_round},
};

async fn action(game: &Game, action: Action) -> Result<()> {
    game.action(action).await.map_err(|s| anyhow!(s))
}

async fn wait_for(game: &Game, condition: impl Fn(&View) -> bool) -> Result<()> {
    let mut view = game.view.clone();
    drop(tokio::time::timeout(Duration::from_secs(85), view.wait_for(condition)).await??);
    Ok(())
}

async fn prepare(game: &Game, length: usize) -> Result<()> {
    action(
        game,
        Action::Prepare {
            settings: Settings {
                length,
                ..Settings::default()
            },
        },
    )
    .await?;
    wait_for(game, |state| state.screen == Screen::Ready).await?;
    action(game, Action::Reveal).await
}

async fn settle(game: &Game) -> Result<()> {
    wait_for(game, |state| !state.debug.has_pending_work()).await
}

fn print_slide(game: &Game) -> Result<()> {
    let view = game.view.borrow();
    let Some(current) = &view.current else {
        return Ok(());
    };
    println!("{}", serde_json::to_string(current)?);
    if current.stage == Stage::Title
        && let Some(topic) = &view.topic
    {
        eprintln!("Presenter role: {}", topic.text.presenter_role);
    }
    Ok(())
}

async fn finish(game: &Game, store: &Store) -> Result<()> {
    if game.view.borrow().screen == Screen::Playing {
        action(game, Action::End).await?;
        print_slide(game)?;
    }
    settle(game).await?;
    store.flush().await;
    if let Some(id) = &game.view.borrow().round_id {
        eprintln!("Saved {}", store.root.join(id).join("round.json").display());
    }
    Ok(())
}

pub async fn text(game: Game, store: Store, length: usize) -> Result<()> {
    prepare(&game, length).await?;
    eprintln!("Type speech, or use /next, /pause, /regen, /status, /end. EOF saves the round.");
    print_slide(&game)?;
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Some(line) = lines.next_line().await? {
        match line.trim() {
            "" => {}
            "/next" => {
                action(&game, Action::Advance { click: None }).await?;
                print_slide(&game)?;
            }
            "/regen" => action(&game, Action::Regenerate).await?,
            "/pause" => action(&game, Action::Blackout).await?,
            "/status" => eprintln!(
                "{}",
                serde_json::to_string_pretty(&game.view.borrow().debug)?
            ),
            "/end" => break,
            speech => {
                action(
                    &game,
                    Action::Transcript {
                        text: speech.to_owned(),
                    },
                )
                .await?
            }
        }
        if game.view.borrow().screen == Screen::Closed {
            break;
        }
    }
    finish(&game, &store).await
}

pub async fn replay(game: Game, store: Store, path: PathBuf, speed: f64) -> Result<()> {
    anyhow::ensure!(
        speed.is_finite() && (0.01..=1000.0).contains(&speed),
        "Speed must be between 0.01 and 1000"
    );
    let original = read_round(&path)?;
    anyhow::ensure!(
        !original.slides.is_empty(),
        "Round has no recorded presentation"
    );
    let extra_question = original.slides.iter().any(|s| s.stage == Stage::Audience);
    let id = game
        .prepare_replay(
            original.topic.clone(),
            original.settings.clone(),
            original.slides.get(1).cloned(),
            extra_question,
        )
        .await
        .map_err(|s| anyhow!(s))?;
    action(&game, Action::Reveal).await?;
    let start = Instant::now();
    print_slide(&game)?;

    enum Cue {
        Slide(Stage),
        Line(Speech),
    }
    let mut cues: Vec<_> = original
        .slides
        .iter()
        .skip(1)
        .map(|slide| (slide.shown_at_ms, Cue::Slide(slide.stage)))
        .collect();
    for segment in original.transcript {
        cues.push((
            segment.t_end_ms,
            Cue::Line(Speech {
                round_id: id.clone(),
                start_ms: (segment.t_start_ms as f64 / speed).round() as u64,
                end_ms: (segment.t_end_ms as f64 / speed).round() as u64,
                text: segment.text,
                slide_index: Some(segment.slide_index),
            }),
        ));
    }
    cues.sort_by_key(|(at, _)| *at);
    for (at, cue) in cues {
        let delay = Duration::from_millis((at as f64 / speed).round() as u64);
        tokio::time::sleep(delay.saturating_sub(start.elapsed())).await;
        match cue {
            Cue::Slide(Stage::Closing) => {
                action(&game, Action::End).await?;
                print_slide(&game)?;
            }
            Cue::Slide(_) if game.view.borrow().screen == Screen::Playing => {
                action(&game, Action::Advance { click: None }).await?;
                print_slide(&game)?;
            }
            Cue::Slide(_) => {}
            Cue::Line(speech) => game.speech(speech).await,
        }
    }
    finish(&game, &store).await
}

pub async fn synthetic(
    game: Game,
    store: Store,
    generator: Generator,
    rounds: u16,
    length: usize,
) -> Result<()> {
    for _ in 0..rounds {
        prepare(&game, length).await?;
        print_slide(&game)?;
        loop {
            let snapshot = game.view.borrow().clone();
            if snapshot.screen == Screen::Closed {
                break;
            }
            let shown = snapshot.current.expect("round has started");
            let topic = snapshot.topic.expect("round has a topic");
            let id = snapshot.round_id.expect("round has an ID");
            let spice = snapshot.settings.expect("round has settings").spice;
            let result = generator.synthetic(&topic, &shown, spice).await;
            game.synthetic_attempts(id, result.attempts).await;
            if let Some(text) = result.value {
                action(&game, Action::Transcript { text }).await?;
            }
            settle(&game).await?;
            action(&game, Action::Advance { click: None }).await?;
            print_slide(&game)?;
        }
        finish(&game, &store).await?;
        action(&game, Action::Reset).await?;
    }
    Ok(())
}
