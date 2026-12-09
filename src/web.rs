use std::net::SocketAddr;

use axum::{
    Json, Router,
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;

use crate::{
    game::{Action, Game},
    store::Store,
};

const GAME: &str = include_str!("../web/index.html");
const REPLAY: &str = include_str!("../web/replay.html");
const CSS: &str = include_str!("../web/style.css");
const RENDERER: &str = include_str!("../web/slides.js");
const LIVE: &str = include_str!("../web/live.js");
const PLAYER: &str = include_str!("../web/replay.js");

#[derive(Clone)]
struct App {
    game: Game,
    store: Store,
}

pub async fn serve(game: Game, store: Store, address: SocketAddr) -> anyhow::Result<()> {
    let app = Router::new()
        .route("/", get(|| async { Html(GAME) }))
        .route("/replay", get(|| async { Html(REPLAY) }))
        .route("/replay/{id}", get(|| async { Html(REPLAY) }))
        .route("/replay/{id}/export", get(export))
        .route(
            "/style.css",
            get(|| async { ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], CSS) }),
        )
        .route("/slides.js", get(|| async { javascript(RENDERER) }))
        .route("/live.js", get(|| async { javascript(LIVE) }))
        .route("/replay.js", get(|| async { javascript(PLAYER) }))
        .route("/api/rounds", get(rounds))
        .route("/api/rounds/{id}", get(get_round))
        .route("/api/rounds/{id}/laugh", post(laugh))
        .route("/ws", get(upgrade))
        .with_state(App {
            game: game.clone(),
            store: store.clone(),
        });
    let listener = tokio::net::TcpListener::bind(address).await?;
    eprintln!("Heckledeck: http://{}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            let _ = tokio::signal::ctrl_c().await;
            let _ = game.action(Action::End).await;
            store.flush().await;
        })
        .await?;
    Ok(())
}

fn javascript(script: &'static str) -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        script,
    )
}

async fn upgrade(State(app): State<App>, headers: HeaderMap, ws: WebSocketUpgrade) -> Response {
    if let Some(origin) = headers.get(header::ORIGIN) {
        let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
        let source = origin.to_str().ok().and_then(|s| {
            s.strip_prefix("http://")
                .or_else(|| s.strip_prefix("https://"))
        });
        if host.is_none() || host != source {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    ws.max_message_size(8_192)
        .max_frame_size(8_192)
        .on_upgrade(move |socket| session(socket, app.game))
}

async fn session(mut socket: WebSocket, game: Game) {
    let mut view = game.view.clone();
    loop {
        let value = serde_json::json!({ "type": "state", "state": *view.borrow_and_update() });
        if socket
            .send(Message::Text(value.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
        loop {
            tokio::select! {
                changed = view.changed() => {
                    if changed.is_err() { return; }
                    break;
                }
                message = socket.recv() => {
                    match message {
                        Some(Ok(Message::Text(text))) => {
                            let result = match serde_json::from_str::<Action>(&text) {
                                Ok(action) => game.action(action).await,
                                Err(_) => Err("Unrecognized or invalid game action".into()),
                            };
                            if let Err(error) = result {
                                let value = serde_json::json!({ "type": "error", "message": error });
                                if socket.send(Message::Text(value.to_string().into())).await.is_err() {
                                    return;
                                }
                            }
                        }
                        None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                        _ => {}
                    }
                }
            }
        }
    }
}

async fn rounds(State(app): State<App>) -> impl IntoResponse {
    Json(
        tokio::task::spawn_blocking(move || app.store.list())
            .await
            .unwrap_or_default(),
    )
}

async fn get_round(State(app): State<App>, Path(id): Path<String>) -> Response {
    match tokio::task::spawn_blocking(move || app.store.get(&id)).await {
        Ok(Ok(deck)) => Json(deck).into_response(),
        _ => (StatusCode::NOT_FOUND, "Round not found").into_response(),
    }
}

#[derive(Deserialize)]
struct Laugh {
    index: usize,
    laughed: bool,
}

async fn laugh(
    State(app): State<App>,
    Path(id): Path<String>,
    Json(input): Json<Laugh>,
) -> Response {
    match app.store.laugh(id, input.index, input.laughed).await {
        Ok(laughs) => Json(laughs).into_response(),
        Err(_) => (StatusCode::NOT_FOUND, "Round or slide not found").into_response(),
    }
}

async fn export(State(app): State<App>, Path(id): Path<String>) -> Response {
    let Ok(Ok(deck)) = tokio::task::spawn_blocking(move || app.store.get(&id)).await else {
        return (StatusCode::NOT_FOUND, "Round not found").into_response();
    };
    let file = format!("attachment; filename=\"heckledeck-{}.html\"", deck.id);
    let json = serde_json::to_string(&deck)
        .expect("Deck is serializable")
        .replace('<', "\\u003c");
    let contents = format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Heckledeck · Round Replay</title><style>{CSS}</style></head>
<body class="replay"><header class="site-head"><b>HECKLEDECK</b><span>ROUND REPLAY</span></header>
<main id="replay-content" class="replay-content"></main>
<script id="round-data" type="application/json">{json}</script>
<script>{RENDERER}</script><script>{PLAYER}</script></body></html>"#
    );
    ([(header::CONTENT_DISPOSITION, file)], Html(contents)).into_response()
}
