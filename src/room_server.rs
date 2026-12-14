use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use tokio::sync::{Mutex, Semaphore, mpsc};
use webrtc::peer_connection::sdp::sdp_type::RTCSdpType;

use crate::rooms::{IceServer, Invite, Join, MAX_SIGNAL, ROOM_WAIT, Role, Signal};

const MAX_ROOMS: usize = 256;

#[derive(Default)]
pub struct ServerConfig {
    pub stun_url: Option<String>,
    pub turn: Option<TurnConfig>,
}

pub struct TurnConfig {
    pub urls: Vec<String>,
    pub secret: String,
}

struct Room {
    instance: u128,
    created: Instant,
    for_guest: Option<mpsc::Receiver<String>>,
    to_host: mpsc::Sender<String>,
}

struct Server {
    config: ServerConfig,
    rooms: Mutex<HashMap<String, Room>>,
    connections: Arc<Semaphore>,
}

pub fn router(config: ServerConfig) -> Router {
    Router::new()
        .route("/v1/signal", get(upgrade))
        .route("/healthz", get(|| async { StatusCode::NO_CONTENT }))
        .with_state(Arc::new(Server {
            config,
            rooms: Mutex::default(),
            connections: Arc::new(Semaphore::new(MAX_ROOMS * 2)),
        }))
}

async fn upgrade(State(server): State<Arc<Server>>, request: WebSocketUpgrade) -> Response {
    let Ok(slot) = Arc::clone(&server.connections).try_acquire_owned() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    request
        .max_frame_size(MAX_SIGNAL)
        .max_message_size(MAX_SIGNAL)
        .on_upgrade(move |socket| async move {
            let _slot = slot;
            serve_socket(server, socket).await;
        })
}

async fn serve_socket(server: Arc<Server>, mut socket: WebSocket) {
    let join = tokio::time::timeout(Duration::from_secs(5), socket.recv()).await;
    let Ok(Some(Ok(Message::Text(join)))) = join else {
        return;
    };
    let Ok(Join { role, code }) = serde_json::from_str(&join) else {
        reject(&mut socket, "Invalid room request.").await;
        return;
    };
    let Ok(code) = Invite::parse(&code) else {
        reject(&mut socket, "Invalid room code.").await;
        return;
    };
    let participant = join_room(&server, code.as_str(), role).await;
    let Participant {
        instance,
        send,
        receive,
    } = match participant {
        Ok(participant) => participant,
        Err(reason) => {
            reject(&mut socket, reason).await;
            return;
        }
    };
    let ice = ice_config(&server.config);
    let ready =
        serde_json::to_string(&Signal::Ready { ice }).expect("ICE configuration is serializable");
    if socket.send(Message::Text(ready.into())).await.is_ok() {
        let _ = tokio::time::timeout(ROOM_WAIT, forward(&mut socket, role, send, receive)).await;
    }
    let mut rooms = server.rooms.lock().await;
    if rooms
        .get(code.as_str())
        .is_some_and(|room| room.instance == instance)
    {
        rooms.remove(code.as_str());
    }
}

struct Participant {
    instance: u128,
    send: mpsc::Sender<String>,
    receive: mpsc::Receiver<String>,
}

async fn join_room(server: &Server, code: &str, role: Role) -> Result<Participant, &'static str> {
    let mut rooms = server.rooms.lock().await;
    rooms.retain(|_, room| room.created.elapsed() < ROOM_WAIT);
    match role {
        Role::Host => {
            if rooms.contains_key(code) {
                return Err("That room already has a host.");
            }
            if rooms.len() >= MAX_ROOMS {
                return Err("The room server is full.");
            }
            let (to_host, for_host) = mpsc::channel(1);
            let (to_guest, for_guest) = mpsc::channel(1);
            let instance = rand::random();
            rooms.insert(
                code.to_owned(),
                Room {
                    instance,
                    created: Instant::now(),
                    for_guest: Some(for_guest),
                    to_host,
                },
            );
            Ok(Participant {
                instance,
                send: to_guest,
                receive: for_host,
            })
        }
        Role::Guest => {
            let room = rooms.get_mut(code).ok_or(
                "The room is unavailable. Check the code or ask the host to create a new room.",
            )?;
            let for_guest = room
                .for_guest
                .take()
                .ok_or("This room already has two players.")?;
            Ok(Participant {
                instance: room.instance,
                send: room.to_host.clone(),
                receive: for_guest,
            })
        }
    }
}

async fn forward(
    socket: &mut WebSocket,
    role: Role,
    send: mpsc::Sender<String>,
    mut receive: mpsc::Receiver<String>,
) {
    let mut sent = false;
    let mut delivered = false;
    loop {
        tokio::select! {
            received = receive.recv(), if !delivered => {
                let Some(sdp) = received else { break };
                delivered = true;
                if socket.send(Message::Text(sdp.into())).await.is_err() { break }
            }
            received = socket.recv() => {
                match received {
                    Some(Ok(Message::Text(text))) if !sent => {
                        let expected = match role { Role::Host => RTCSdpType::Offer, Role::Guest => RTCSdpType::Answer };
                        let valid = matches!(serde_json::from_str::<Signal>(&text), Ok(Signal::Description { sdp }) if sdp.sdp_type == expected);
                        if !valid { reject(socket, "Invalid connection description.").await; break }
                        sent = true;
                        if send.try_send(text.to_string()).is_err() { break }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    _ => break,
                }
            }
        }
    }
}

async fn reject(socket: &mut WebSocket, reason: &str) {
    if let Ok(message) = serde_json::to_string(&Signal::Reject {
        reason: reason.to_owned(),
    }) {
        let _ = socket.send(Message::Text(message.into())).await;
    }
}

fn ice_config(config: &ServerConfig) -> Vec<IceServer> {
    let mut servers = Vec::new();
    if let Some(stun) = &config.stun_url {
        servers.push(IceServer {
            urls: vec![stun.clone()],
            username: String::new(),
            credential: String::new(),
        });
    }
    if let Some(turn) = &config.turn {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let expiration = now.as_secs() + 7200;
        let username = format!("{expiration}:{:032x}", rand::random::<u128>());
        let mut mac = Hmac::<Sha1>::new_from_slice(turn.secret.as_bytes())
            .expect("HMAC accepts any key size");
        mac.update(username.as_bytes());
        let credential = STANDARD.encode(mac.finalize().into_bytes());
        servers.push(IceServer {
            urls: turn.urls.clone(),
            username,
            credential,
        });
    }
    servers
}
