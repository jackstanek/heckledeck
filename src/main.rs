mod arc;
#[cfg(feature = "audio")]
mod audio;
mod cli;
mod game;
mod generator;
mod model;
mod safety;
mod store;
mod web;

use std::{net::SocketAddr, path::PathBuf, time::Duration};

use clap::{Parser, Subcommand};
use tracing_subscriber::EnvFilter;

use crate::{
    game::{Game, Options},
    generator::Generator,
    store::Store,
};

#[derive(Parser)]
#[command(
    version,
    about = "An adversarial, live-listening PowerPoint karaoke game"
)]
struct Arguments {
    /// Directory for saved rounds.
    #[arg(
        long,
        global = true,
        env = "HECKLEDECK_ROUNDS",
        default_value = "rounds"
    )]
    rounds_dir: PathBuf,
    /// Use the local demo generator even if API settings are present.
    #[arg(long, global = true)]
    offline: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the local browser game (default).
    Serve {
        #[arg(long, default_value = "127.0.0.1:8080")]
        bind: SocketAddr,
        /// Path to a whisper.cpp model (requires the audio feature).
        #[arg(long, env = "HECKLEDECK_WHISPER_MODEL")]
        model: Option<PathBuf>,
        /// Use typed speech only, even if a Whisper model is installed.
        #[arg(long)]
        no_mic: bool,
    },
    /// Play in the terminal with typed speech and JSON slide output.
    Text {
        #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(5..=12))]
        length: u8,
    },
    /// Regenerate a round from a saved transcript at its recorded timing.
    Replay {
        round_json: PathBuf,
        /// Playback speed multiplier (1 = original timing).
        #[arg(long, default_value_t = 1.0)]
        speed: f64,
    },
    /// Stress the game loop with an automatically generated presenter.
    Synthetic {
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u16).range(1..=100))]
        rounds: u16,
        #[arg(long, default_value_t = 8, value_parser = clap::value_parser!(u8).range(5..=12))]
        length: u8,
    },
}

fn default_model() -> Option<PathBuf> {
    ["models/ggml-small.en.bin", "models/ggml-base.en.bin"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let args = Arguments::parse();
    let store = Store::new(args.rounds_dir)?;
    let generator = Generator::new(args.offline)?;
    let command = args.command.unwrap_or_else(|| Command::Serve {
        bind: SocketAddr::from(([127, 0, 0, 1], 8080)),
        model: std::env::var_os("HECKLEDECK_WHISPER_MODEL").map(PathBuf::from),
        no_mic: false,
    });
    if let Command::Serve {
        bind,
        model,
        no_mic,
    } = command
    {
        let model = model.or_else(default_model);
        let status = if no_mic {
            "Mic disabled · type in the host panel"
        } else if !cfg!(feature = "audio") {
            "Typed input · build with --features audio for a mic"
        } else if model.is_none() {
            "No Whisper model found · type in the host panel"
        } else {
            "Loading local Whisper…"
        };
        let game = Game::start(
            generator,
            store.clone(),
            Options {
                dwell: Duration::from_secs(8),
                microphone: status.to_owned(),
            },
        );
        #[cfg(feature = "audio")]
        let audio = if !no_mic && let Some(model) = model {
            Some(audio::start(game.clone(), model)?)
        } else {
            None
        };
        let result = web::serve(game.clone(), store.clone(), bind).await;
        #[cfg(feature = "audio")]
        if let Some(audio) = audio {
            audio.shutdown().await?;
        }
        // Process any final speech sent by the microphone before flushing the files.
        let _ = game.action(game::Action::End).await;
        let mut view = game.view;
        drop(
            tokio::time::timeout(
                Duration::from_secs(40),
                view.wait_for(|v| !v.debug.has_pending_work()),
            )
            .await,
        );
        store.flush().await;
        return result;
    }
    let game = Game::start(
        generator.clone(),
        store.clone(),
        Options {
            dwell: Duration::ZERO,
            microphone: "Typed input".into(),
        },
    );
    match command {
        Command::Text { length } => cli::text(game, store, length.into()).await,
        Command::Replay { round_json, speed } => cli::replay(game, store, round_json, speed).await,
        Command::Synthetic { rounds, length } => {
            cli::synthetic(game, store, generator, rounds, length.into()).await
        }
        Command::Serve { .. } => unreachable!(),
    }
}
