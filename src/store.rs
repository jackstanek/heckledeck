use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result};
use serde::Serialize;
use tokio::sync::{mpsc, oneshot};

use crate::{
    generator::Attempt,
    model::{Deck, Topic},
};

#[derive(Clone)]
pub struct Store {
    pub root: PathBuf,
    tx: mpsc::UnboundedSender<WriteRequest>,
}

enum WriteRequest {
    Save(Box<Deck>),
    Attempts(String, Vec<Attempt>),
    Laugh(String, usize, bool, oneshot::Sender<Result<Vec<usize>>>),
    Flush(oneshot::Sender<()>),
}

#[derive(Serialize)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub presenter: String,
    pub slide_count: usize,
    pub completed: bool,
}

impl Store {
    pub fn new(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root).context("Creating rounds directory")?;
        let (tx, mut rx) = mpsc::unbounded_channel();
        let destination = root.clone();
        std::thread::Builder::new()
            .name("round-storage".into())
            .spawn(move || {
                while let Some(request) = rx.blocking_recv() {
                    let result = match request {
                        WriteRequest::Save(mut deck) => {
                            let path = destination.join(&deck.id).join("round.json");
                            if let Ok(existing) = read_round(&path) {
                                deck.laughs = existing.laughs;
                            }
                            write_round(&path, &deck)
                        }
                        WriteRequest::Attempts(id, attempts) => {
                            write_attempts(&destination.join(&id), &attempts)
                        }
                        WriteRequest::Laugh(id, index, laughed, reply) => {
                            let path = destination.join(id).join("round.json");
                            let result = read_round(&path).and_then(|mut deck| {
                                anyhow::ensure!(
                                    deck.slides.iter().any(|slide| slide.index == index),
                                    "Unknown slide"
                                );
                                deck.laughs.retain(|&i| i != index);
                                if laughed {
                                    deck.laughs.push(index);
                                    deck.laughs.sort_unstable();
                                }
                                write_round(&path, &deck)?;
                                Ok(deck.laughs)
                            });
                            let _ = reply.send(result);
                            continue;
                        }
                        WriteRequest::Flush(reply) => {
                            let _ = reply.send(());
                            continue;
                        }
                    };
                    if let Err(e) = result {
                        tracing::error!(error = %e, "Could not persist round");
                    }
                }
            })?;
        Ok(Self { root, tx })
    }

    pub fn save(&self, deck: &Deck) {
        let _ = self.tx.send(WriteRequest::Save(Box::new(deck.clone())));
    }

    pub fn attempts(&self, id: &str, attempts: Vec<Attempt>) {
        if !attempts.is_empty() {
            let _ = self
                .tx
                .send(WriteRequest::Attempts(id.to_owned(), attempts));
        }
    }

    pub async fn flush(&self) {
        let (tx, rx) = oneshot::channel();
        let _ = self.tx.send(WriteRequest::Flush(tx));
        let _ = rx.await;
    }

    pub async fn laugh(&self, id: String, index: usize, laughed: bool) -> Result<Vec<usize>> {
        anyhow::ensure!(valid_id(&id), "Unknown round");
        let (tx, rx) = oneshot::channel();
        self.tx.send(WriteRequest::Laugh(id, index, laughed, tx))?;
        rx.await?
    }

    pub fn get(&self, id: &str) -> Result<Deck> {
        anyhow::ensure!(valid_id(id), "Unknown round");
        read_round(&self.root.join(id).join("round.json"))
    }

    fn ids(&self) -> Vec<String> {
        let mut ids: Vec<_> = fs::read_dir(&self.root)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|id| valid_id(id))
            .collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        ids
    }

    pub fn recent_topics(&self) -> Vec<Topic> {
        self.ids()
            .iter()
            .filter_map(|id| self.get(id).ok().map(|d| d.topic))
            .take(12)
            .collect()
    }

    pub fn list(&self) -> Vec<Summary> {
        self.ids()
            .iter()
            .filter_map(|id| self.get(id).ok())
            .map(|d| Summary {
                id: d.id,
                title: d.topic.text.title,
                presenter: d.settings.presenter_name,
                slide_count: d.slides.len(),
                completed: d.ended_at_ms.is_some(),
            })
            .collect()
    }
}

pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub fn round_id(title: &str) -> String {
    let slug: String = title
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    format!(
        "{}-{}-{}",
        unix_ms(),
        if slug.is_empty() { "round" } else { &slug },
        uuid::Uuid::new_v4().simple()
    )
}

fn valid_id(id: &str) -> bool {
    id.len() <= 120
        && id.as_bytes().first().is_some_and(u8::is_ascii_digit)
        && id
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

pub fn read_round(path: &Path) -> Result<Deck> {
    let file = File::open(path).with_context(|| format!("Opening {}", path.display()))?;
    serde_json::from_reader(BufReader::new(file))
        .with_context(|| format!("Reading {}", path.display()))
}

fn write_round(path: &Path, deck: &Deck) -> Result<()> {
    fs::create_dir_all(path.parent().expect("round file has a directory"))?;
    let temporary = path.with_extension("json.tmp");
    let mut file = BufWriter::new(File::create(&temporary)?);
    serde_json::to_writer_pretty(&mut file, deck)?;
    file.flush()?;
    fs::rename(temporary, path)?;
    Ok(())
}

fn write_attempts(path: &Path, attempts: &[Attempt]) -> Result<()> {
    fs::create_dir_all(path)?;
    let mut file = BufWriter::new(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(path.join("generations.jsonl"))?,
    );
    for attempt in attempts {
        serde_json::to_writer(&mut file, attempt)?;
        writeln!(file)?;
    }
    file.flush()?;
    Ok(())
}
