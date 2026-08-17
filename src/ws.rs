use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::IntoResponse;
use futures_util::{SinkExt, StreamExt};

use crate::api::AppState;

/// Client WebSocket: on connect, replay full snapshot (so the UI renders
/// instantly), then stream every live event.
pub async fn ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
) -> impl IntoResponse {
    ws.on_upgrade(move |socket| client_connection(socket, state))
}

async fn client_connection(socket: WebSocket, state: AppState) {
    let (mut tx, mut rx) = socket.split();

    for env in state.hub.snapshot() {
        if let Ok(json) = serde_json::to_string(&*env) {
            if tx.send(Message::Text(json.into())).await.is_err() {
                return;
            }
        }
    }

    let mut sub = state.hub.subscribe();
    loop {
        tokio::select! {
            recv = sub.recv() => {
                match recv {
                    Ok(env) => {
                        let Ok(json) = serde_json::to_string(&*env) else { continue };
                        if tx.send(Message::Text(json.into())).await.is_err() {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        tracing::debug!("client lagged, skipped {n} messages");
                        continue;
                    }
                    Err(_) => break,
                }
            }
            msg = rx.next() => {
                match msg {
                    Some(Ok(Message::Ping(p))) => { tx.send(Message::Pong(p)).await.ok(); }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}
