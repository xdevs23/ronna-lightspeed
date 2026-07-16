//! The WebSocket transport: one socket per client, two logical channels on it
//! (docs/client-server.md §4) — RPC request/response correlated by id, and the
//! ordered push stream. The push side is just a [`PushSink`] over the
//! connection's outbound queue: the hub's lock gives one global order, and the
//! single writer task preserves it on the wire.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use ronna_contracts::{RpcError, RpcErrorCode, RpcMethod, RpcRequest, ServerMessage};
use tokio::sync::mpsc;

use super::auth::ConnectionOffer;
use super::{rpc, ServerState};
use crate::turns::{PushEnvelope, PushSink};

/// `GET /ws` — token-authenticated upgrade. The auth policy runs HERE, before
/// the upgrade completes: a bad or missing credential is rejected with 401 and
/// no socket ever exists (docs/client-server.md §5 — policy resolved
/// per-connection at the upgrade).
pub(super) async fn upgrade(
    State(state): State<Arc<ServerState>>,
    ws: WebSocketUpgrade,
    Query(query): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let offer = ConnectionOffer {
        token: query.get("token").cloned(),
        bearer: headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::to_owned),
    };

    if !state.policy.authorize(&offer) {
        tracing::warn!("ws upgrade rejected: unauthorized");
        return StatusCode::UNAUTHORIZED.into_response();
    }

    ws.on_upgrade(move |socket| connection(state, socket))
}

/// A connection's push subscriber: forwards each hub envelope into the
/// outbound queue as a typed `Push` frame. Delivery happens under the hub
/// lock into an unbounded channel, so hub order IS wire order. A closed
/// connection makes `send` fail, which returns `false` so the hub prunes the
/// sink.
struct WsSink(mpsc::UnboundedSender<ServerMessage>);

impl PushSink for WsSink {
    fn deliver(&self, envelope: &PushEnvelope) -> bool {
        self.0
            .send(ServerMessage::Push {
                seq: envelope.seq,
                ts: envelope.ts,
                event: envelope.event.clone(),
            })
            .is_ok()
    }
}

async fn connection(state: Arc<ServerState>, socket: WebSocket) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<ServerMessage>();

    // Single writer task — everything the client receives funnels through one
    // ordered queue: push frames (hub order), responses, progress.
    let writer = tokio::spawn(async move {
        while let Some(message) = out_rx.recv().await {
            let frame = match serde_json::to_string(&message) {
                Ok(f) => f,
                Err(e) => {
                    tracing::error!(error = %e, "ws: frame serialization failed");
                    continue;
                }
            };
            if ws_tx.send(Message::Text(frame.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(message)) = ws_rx.next().await {
        let Message::Text(text) = message else {
            continue;
        };

        let request: RpcRequest = match serde_json::from_str(&text) {
            Ok(r) => r,
            Err(e) => {
                // Unparseable frames carry no usable correlation id; answer on
                // id 0 so the client's protocol layer can still surface it.
                let _ = out_tx.send(response(
                    0,
                    state.ctx.bus.last_seq(),
                    Err(RpcError {
                        code: RpcErrorCode::BadRequest,
                        message: format!("malformed request: {e}"),
                    }),
                ));
                continue;
            }
        };

        match request.call {
            // Attach is a connection-layer concern: the sink IS this socket.
            // `attach` replays `seq > after` and registers under the hub lock,
            // so the raced window between a snapshot and this subscribe is
            // delivered exactly once (gap-free attach, docs §4).
            RpcMethod::SubscribeEventBus { after } => {
                let seq = state.ctx.bus.last_seq();
                state.ctx.bus.attach(Arc::new(WsSink(out_tx.clone())), after);
                tracing::info!(replay_after = ?after, "ws: push subscriber attached");
                let _ = out_tx.send(response(request.id, seq, Ok(serde_json::Value::Null)));
            }
            call => {
                // Concurrent dispatch: a slow method never blocks the socket.
                // Responses correlate by id; ordering is only promised for
                // pushes.
                let ctx = state.ctx.clone();
                let out = out_tx.clone();
                let id = request.id;
                tokio::spawn(async move {
                    // Captured BEFORE the method runs: for snapshot reads,
                    // every push ≤ this seq is reflected in the result, so
                    // subscribing from it continues gap-free.
                    let seq = ctx.bus.last_seq();
                    let progress_out = out.clone();
                    let progress: crate::api::Progress = Box::new(move |message| {
                        let _ = progress_out.send(ServerMessage::Progress { id, message });
                    });
                    let outcome = rpc::dispatch(&ctx, call, progress).await;
                    let _ = out.send(response(id, seq, outcome));
                });
            }
        }
    }

    writer.abort();
    tracing::info!("ws: connection closed");
}

fn response(id: u64, seq: u64, outcome: Result<serde_json::Value, RpcError>) -> ServerMessage {
    match outcome {
        Ok(result) => ServerMessage::Response {
            id,
            seq,
            result: Some(result),
            error: None,
        },
        Err(error) => ServerMessage::Response {
            id,
            seq,
            result: None,
            error: Some(error),
        },
    }
}
