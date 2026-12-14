//! Private room signaling and peer compatibility exchange over WebRTC.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bincode::Options;
use futures_util::{SinkExt, StreamExt};
use ggrs::{Message, NonBlockingSocket};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{
    Message as WsMessage, client::IntoClientRequest, protocol::WebSocketConfig,
};
use webrtc::api::APIBuilder;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::ice::candidate::CandidateType;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::policy::ice_transport_policy::RTCIceTransportPolicy;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::stats::StatsReportType;

use crate::compatibility::{Manifest, Mismatch};

pub const DEFAULT_SIGNAL_URL: &str = "ws://127.0.0.1:7341/v1/signal";
pub const ROOM_WAIT: Duration = Duration::from_secs(15 * 60);
pub const MAX_SIGNAL: usize = 32 * 1024;
const MAX_INPUT_PACKET: usize = 4096;
const CONNECT_WAIT: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Host,
    Guest,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Invite(String);

impl Invite {
    pub fn generate() -> Self {
        Self(format!("{:032x}", rand::random::<u128>()))
    }

    pub fn parse(text: &str) -> Result<Self, RoomError> {
        let code = text.trim();
        if code.len() != 32 || !code.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(RoomError::Protocol(
                "Enter the 32-character room code.".to_owned(),
            ));
        }
        Ok(Self(code.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Join {
    pub role: Role,
    pub code: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: String,
    pub credential: String,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Signal {
    Ready { ice: Vec<IceServer> },
    Description { sdp: Box<RTCSessionDescription> },
    Reject { reason: String },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Direct,
    Relayed,
    Connecting,
}

impl Route {
    pub fn label(self) -> &'static str {
        match self {
            Self::Direct => "Direct",
            Self::Relayed => "Relayed",
            Self::Connecting => "Connecting",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RoomError {
    #[error("The room was closed.")]
    Cancelled,
    #[error("{0}")]
    Protocol(String),
    #[error("Session signaling failed: {0}")]
    Signal(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("Peer connection failed: {0}")]
    WebRtc(#[from] webrtc::Error),
    #[error("The peer sent invalid session data: {0}")]
    Encoding(#[from] serde_json::Error),
    #[error("{0}")]
    Timeout(&'static str),
}

pub struct ConnectedRoom {
    connection: Arc<RTCPeerConnection>,
    pub peer_manifest: Manifest,
    pub compatibility: Result<(), Mismatch>,
    pub route: Route,
    socket: Option<RoomSocket>,
}

impl ConnectedRoom {
    pub async fn close(&self) {
        let _ = self.connection.close().await;
    }

    pub fn connected(&self) -> bool {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
        matches!(
            self.connection.connection_state(),
            RTCPeerConnectionState::Connected | RTCPeerConnectionState::Connecting
        )
    }

    pub fn take_game_socket(&mut self) -> Option<RoomSocket> {
        self.compatibility.as_ref().ok()?;
        let socket = self.socket.take()?;
        socket.active.store(true, Ordering::Release);
        Some(socket)
    }
}

pub async fn connect(
    url: &str,
    invite: Invite,
    role: Role,
    manifest: &Manifest,
) -> Result<ConnectedRoom, RoomError> {
    connect_until(url, invite, role, manifest, std::future::pending()).await
}

pub async fn connect_until(
    url: &str,
    invite: Invite,
    role: Role,
    manifest: &Manifest,
    cancel: impl Future<Output = ()>,
) -> Result<ConnectedRoom, RoomError> {
    connect_with_policy(
        url,
        invite,
        role,
        manifest,
        cancel,
        RTCIceTransportPolicy::All,
    )
    .await
}

async fn connect_with_policy(
    url: &str,
    invite: Invite,
    role: Role,
    manifest: &Manifest,
    cancel: impl Future<Output = ()>,
    ice_transport_policy: RTCIceTransportPolicy,
) -> Result<ConnectedRoom, RoomError> {
    tokio::pin!(cancel);
    let request = url.into_client_request().map_err(RoomError::Signal)?;
    let uri = request.uri();
    if uri.scheme_str() != Some("wss")
        && !(uri.scheme_str() == Some("ws")
            && matches!(uri.host(), Some("localhost" | "127.0.0.1" | "[::1]")))
    {
        return Err(RoomError::Protocol(
            "Use a wss:// signaling address, or ws:// on loopback for local testing.".to_owned(),
        ));
    }
    let socket_config = WebSocketConfig::default()
        .max_frame_size(Some(MAX_SIGNAL))
        .max_message_size(Some(MAX_SIGNAL));
    let (mut signal, ice) = tokio::select! {
        _ = &mut cancel => return Err(RoomError::Cancelled),
        result = async {
            let (mut signal, _) = timed(CONNECT_WAIT, "Could not reach the room server.", tokio_tungstenite::connect_async_with_config(request, Some(socket_config), false)).await??;
            signal.send(WsMessage::Text(serde_json::to_string(&Join { role, code: invite.0 })?.into())).await?;
            match next_signal(&mut signal, CONNECT_WAIT).await? {
                Signal::Ready { ice } => Ok((signal, ice)),
                _ => Err(RoomError::Protocol("The room server did not return its connection settings.".to_owned())),
            }
        } => result?,
    };
    let api = APIBuilder::new().build();
    let connection = Arc::new(
        api.new_peer_connection(RTCConfiguration {
            ice_transport_policy,
            ice_servers: ice
                .into_iter()
                .map(|server| RTCIceServer {
                    urls: server.urls,
                    username: server.username,
                    credential: server.credential,
                })
                .collect(),
            ..Default::default()
        })
        .await?,
    );

    let outcome = tokio::select! {
        _ = &mut cancel => Err(RoomError::Cancelled),
        result = connect_peer(&connection, &mut signal, role, manifest) => result,
    };
    if outcome.is_err() {
        let _ = connection.close().await;
    }
    outcome
}

async fn connect_peer<S>(
    connection: &Arc<RTCPeerConnection>,
    signal: &mut S,
    role: Role,
    manifest: &Manifest,
) -> Result<ConnectedRoom, RoomError>
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>>
        + SinkExt<WsMessage, Error = tokio_tungstenite::tungstenite::Error>
        + Unpin,
{
    let control = connection
        .create_data_channel(
            "prism-control",
            Some(RTCDataChannelInit {
                ordered: Some(true),
                negotiated: Some(0),
                ..Default::default()
            }),
        )
        .await?;
    let game = connection
        .create_data_channel(
            "prism-input",
            Some(RTCDataChannelInit {
                ordered: Some(false),
                max_retransmits: Some(0),
                negotiated: Some(1),
                ..Default::default()
            }),
        )
        .await?;

    let (opened, open) = oneshot::channel();
    control.on_open(Box::new(move || {
        Box::pin(async move {
            let _ = opened.send(());
        })
    }));
    let (game_opened, game_open) = oneshot::channel();
    game.on_open(Box::new(move || {
        Box::pin(async move {
            let _ = game_opened.send(());
        })
    }));
    let (manifest_send, mut manifest_receive) = mpsc::channel(2);
    control.on_message(Box::new(move |message| {
        let queue = manifest_send.clone();
        Box::pin(async move {
            if message.data.len() <= MAX_SIGNAL {
                let _ = queue.try_send(message.data);
            }
        })
    }));

    let (send_game, mut game_outgoing) = mpsc::channel::<Vec<u8>>(32);
    let (game_incoming, receive_game) = mpsc::channel(32);
    let active = Arc::new(AtomicBool::new(false));
    let input_active = Arc::clone(&active);
    game.on_message(Box::new(move |message| {
        let queue = game_incoming.clone();
        let accept_input = input_active.load(Ordering::Acquire);
        Box::pin(async move {
            if accept_input && message.data.len() <= MAX_INPUT_PACKET {
                let _ = queue.try_send(message.data.to_vec());
            }
        })
    }));
    tokio::spawn(async move {
        while let Some(packet) = game_outgoing.recv().await {
            if game.send(&packet.into()).await.is_err() {
                break;
            }
        }
    });

    match role {
        Role::Host => {
            let offer = connection.create_offer(None).await?;
            send_description(connection, signal, offer).await?;
            let answer = receive_description(signal, ROOM_WAIT).await?;
            connection.set_remote_description(answer).await?;
        }
        Role::Guest => {
            let offer = receive_description(signal, CONNECT_WAIT).await?;
            connection.set_remote_description(offer).await?;
            let answer = connection.create_answer(None).await?;
            send_description(connection, signal, answer).await?;
        }
    }

    timed(
        CONNECT_WAIT,
        "Could not establish a direct or relayed peer connection.",
        open,
    )
    .await?
    .map_err(|_| RoomError::Protocol("The peer closed the control channel.".to_owned()))?;
    let json = serde_json::to_string(manifest)?;
    if json.len() > MAX_SIGNAL {
        return Err(RoomError::Protocol(
            "The local installation manifest is too large.".to_owned(),
        ));
    }
    control.send_text(json).await?;
    let peer_manifest = timed(
        CONNECT_WAIT,
        "The peer did not send an installation manifest.",
        manifest_receive.recv(),
    )
    .await?
    .ok_or_else(|| RoomError::Protocol("The peer left before sharing its manifest.".to_owned()))?;
    let peer_manifest = serde_json::from_slice(&peer_manifest)?;
    timed(
        CONNECT_WAIT,
        "The game input channel did not open.",
        game_open,
    )
    .await?
    .map_err(|_| RoomError::Protocol("The peer closed the input channel.".to_owned()))?;

    let route = selected_route(connection).await;
    let remote = match role {
        Role::Host => 1,
        Role::Guest => 0,
    };
    Ok(ConnectedRoom {
        connection: Arc::clone(connection),
        compatibility: manifest.compare(&peer_manifest),
        peer_manifest,
        route,
        socket: Some(RoomSocket {
            remote,
            send: send_game,
            receive: receive_game,
            active,
        }),
    })
}

async fn selected_route(connection: &RTCPeerConnection) -> Route {
    let report = connection.get_stats().await;
    let pair = report
        .reports
        .values()
        .filter_map(|stats| match stats {
            StatsReportType::CandidatePair(pair) if pair.nominated => Some(pair),
            _ => None,
        })
        .max_by_key(|pair| pair.bytes_sent + pair.bytes_received);
    let Some(pair) = pair else {
        return Route::Connecting;
    };
    let candidates = [&pair.local_candidate_id, &pair.remote_candidate_id].map(|id| {
        match report.reports.get(id) {
            Some(
                StatsReportType::LocalCandidate(stats) | StatsReportType::RemoteCandidate(stats),
            ) => Some(stats.candidate_type),
            _ => None,
        }
    });
    if candidates.contains(&Some(CandidateType::Relay)) {
        Route::Relayed
    } else if candidates.iter().all(Option::is_some) {
        Route::Direct
    } else {
        Route::Connecting
    }
}

async fn receive_description<S>(
    signal: &mut S,
    timeout: Duration,
) -> Result<RTCSessionDescription, RoomError>
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    match next_signal(signal, timeout).await? {
        Signal::Description { sdp } => Ok(*sdp),
        _ => Err(RoomError::Protocol(
            "Expected a connection offer or answer.".to_owned(),
        )),
    }
}

async fn next_signal<S>(signal: &mut S, timeout: Duration) -> Result<Signal, RoomError>
where
    S: StreamExt<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    timed(
        timeout,
        "Timed out waiting for the room or its other player.",
        async {
            while let Some(message) = signal.next().await {
                match message? {
                    WsMessage::Text(message) => {
                        return match serde_json::from_str(&message)? {
                            Signal::Reject { reason } => Err(RoomError::Protocol(reason)),
                            signal => Ok(signal),
                        };
                    }
                    WsMessage::Close(_) => break,
                    _ => {}
                }
            }
            Err(RoomError::Protocol(
                "The room server disconnected.".to_owned(),
            ))
        },
    )
    .await?
}

async fn send_description<S>(
    connection: &RTCPeerConnection,
    signal: &mut S,
    description: RTCSessionDescription,
) -> Result<(), RoomError>
where
    S: SinkExt<WsMessage, Error = tokio_tungstenite::tungstenite::Error> + Unpin,
{
    let mut gathering = connection.gathering_complete_promise().await;
    connection.set_local_description(description).await?;
    timed(
        CONNECT_WAIT,
        "Could not gather peer connection candidates.",
        gathering.recv(),
    )
    .await?;
    let sdp = connection
        .local_description()
        .await
        .ok_or_else(|| RoomError::Protocol("Missing local connection description.".to_owned()))?;
    signal
        .send(WsMessage::Text(
            serde_json::to_string(&Signal::Description { sdp: Box::new(sdp) })?.into(),
        ))
        .await?;
    Ok(())
}

async fn timed<F: Future>(
    duration: Duration,
    reason: &'static str,
    future: F,
) -> Result<F::Output, RoomError> {
    tokio::time::timeout(duration, future)
        .await
        .map_err(|_| RoomError::Timeout(reason))
}

pub struct RoomSocket {
    remote: usize,
    send: mpsc::Sender<Vec<u8>>,
    receive: mpsc::Receiver<Vec<u8>>,
    active: Arc<AtomicBool>,
}

impl Drop for RoomSocket {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
    }
}

fn packet_codec() -> impl Options {
    bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .with_limit(MAX_INPUT_PACKET as u64)
        .reject_trailing_bytes()
}

impl NonBlockingSocket<usize> for RoomSocket {
    fn send_to(&mut self, message: &Message, address: &usize) {
        if *address == self.remote
            && let Ok(packet) = packet_codec().serialize(message)
        {
            let _ = self.send.try_send(packet);
        }
    }

    fn receive_all_messages(&mut self) -> Vec<(usize, Message)> {
        let mut messages = Vec::new();
        while let Ok(packet) = self.receive.try_recv() {
            if let Ok(message) = packet_codec().deserialize(&packet) {
                messages.push((self.remote, message));
            }
        }
        messages
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr};
    use std::time::{SystemTime, UNIX_EPOCH};

    use base64::{Engine, engine::general_purpose::STANDARD};
    use hmac::{Hmac, Mac};
    use sha1::Sha1;
    use webrtc::turn::auth::{AuthHandler, generate_auth_key};
    use webrtc::turn::relay::relay_static::RelayAddressGeneratorStatic;
    use webrtc::turn::server::{
        Server, config::ConnConfig, config::ServerConfig as TurnServerConfig,
    };
    use webrtc::util::vnet::net::Net;

    use crate::compatibility::{Fingerprint, PROTOCOL_REVISION, SIMULATION_REVISION};
    use crate::room_server::{ServerConfig, TurnConfig, router};

    struct EphemeralAuth(String);

    impl AuthHandler for EphemeralAuth {
        fn auth_handle(
            &self,
            username: &str,
            realm: &str,
            _address: SocketAddr,
        ) -> Result<Vec<u8>, webrtc::turn::Error> {
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let expiry = username
                .split_once(':')
                .and_then(|(expiry, _)| expiry.parse::<u64>().ok());
            if expiry.is_none_or(|expiry| expiry < now) {
                return Err(webrtc::turn::Error::Other("expired TURN user".to_owned()));
            }
            let mut hmac = Hmac::<Sha1>::new_from_slice(self.0.as_bytes()).unwrap();
            hmac.update(username.as_bytes());
            Ok(generate_auth_key(
                username,
                realm,
                &STANDARD.encode(hmac.finalize().into_bytes()),
            ))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn checks_compatibility_over_turn_with_ephemeral_credentials() {
        let secret = Invite::generate().0;
        let socket = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let turn_url = format!("turn:{}?transport=udp", socket.local_addr().unwrap());
        let turn = Server::new(TurnServerConfig {
            conn_configs: vec![ConnConfig {
                conn: Arc::new(socket),
                relay_addr_generator: Box::new(RelayAddressGeneratorStatic {
                    relay_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
                    address: "127.0.0.1".to_owned(),
                    net: Arc::new(Net::new(None)),
                }),
            }],
            realm: "prism.test".to_owned(),
            auth_handler: Arc::new(EphemeralAuth(secret.clone())),
            channel_bind_timeout: Duration::from_secs(30),
            alloc_close_notify: None,
        })
        .await
        .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/v1/signal", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                router(ServerConfig {
                    stun_url: None,
                    turn: Some(TurnConfig {
                        urls: vec![turn_url],
                        secret,
                    }),
                }),
            )
            .await
            .unwrap();
        });
        let manifest = Manifest {
            protocol: PROTOCOL_REVISION,
            simulation: SIMULATION_REVISION,
            executable: serde_json::from_str(
                "\"8918fb39d511c9906ef769c6dd2761e7cb44ded5b7c4c1cd99c8992d12c078e9\"",
            )
            .unwrap(),
            game_data: Fingerprint([1; 32]),
            patch_engine: None,
            patch_settings: Fingerprint([2; 32]),
            patches: vec![],
        };
        let invite = Invite::generate();
        let use_relay = |role| {
            connect_with_policy(
                &url,
                invite.clone(),
                role,
                &manifest,
                std::future::pending(),
                RTCIceTransportPolicy::Relay,
            )
        };
        let join = async {
            loop {
                match use_relay(Role::Guest).await {
                    Err(RoomError::Protocol(reason))
                        if reason.starts_with("The room is unavailable") =>
                    {
                        tokio::time::sleep(Duration::from_millis(10)).await
                    }
                    result => break result,
                }
            }
        };
        let (host, guest) = tokio::time::timeout(Duration::from_secs(12), async {
            tokio::join!(use_relay(Role::Host), join)
        })
        .await
        .expect("relay handshake completed");
        let host = host.unwrap();
        let guest = guest.unwrap();
        assert_eq!(host.route, Route::Relayed);
        assert_eq!(guest.peer_manifest, manifest);
        assert!(guest.compatibility.is_ok());
        host.close().await;
        guest.close().await;
        server.abort();
        turn.close().await.unwrap();
    }
}
