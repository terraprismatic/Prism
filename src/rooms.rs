//! Room signaling and peer compatibility exchange over WebRTC.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use bincode::Options;
use futures_util::{SinkExt, StreamExt};
use ggrs::{Message, NonBlockingSocket};
use prism_rollback::{MAX_INPUT_PACKET, packet_codec};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::{
    Message as WsMessage, client::IntoClientRequest, protocol::WebSocketConfig,
};
use webrtc::api::APIBuilder;
use webrtc::data_channel::RTCDataChannel;
use webrtc::data_channel::data_channel_init::RTCDataChannelInit;
use webrtc::ice::candidate::CandidateType;
use webrtc::ice_transport::ice_server::RTCIceServer;
use webrtc::peer_connection::RTCPeerConnection;
use webrtc::peer_connection::configuration::RTCConfiguration;
use webrtc::peer_connection::policy::ice_transport_policy::RTCIceTransportPolicy;
use webrtc::peer_connection::sdp::session_description::RTCSessionDescription;
use webrtc::stats::StatsReportType;

use crate::compatibility::{Manifest, Mismatch};
use crate::lobby::{self, Entry, Listing, RoomPlan};
use prism_th19::versus::{FULL_ROSTER, Rules};
use std::time::Instant;

pub const DEFAULT_SIGNAL_URL: &str = "ws://127.0.0.1:7341/v1/signal";
pub const ROOM_WAIT: Duration = Duration::from_secs(15 * 60);
pub const MAX_SIGNAL: usize = 32 * 1024;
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
        if code.is_empty()
            || code.chars().count() > 48
            || !code
                .chars()
                .all(|c| c.is_alphanumeric() || " _.-".contains(c))
        {
            return Err(RoomError::Protocol(
                "Enter a room name or code (up to 48 letters, digits, spaces, dots, underscores or hyphens).".to_owned(),
            ));
        }
        Ok(Self(code.to_ascii_lowercase()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Join {
    Browse,
    Open {
        role: Role,
        code: String,
        public: Option<Listing>,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Hello {
    manifest: Manifest,
    name: String,
    proposed: Option<Rules>,
    roster: u32,
}

#[derive(Serialize, Deserialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
struct Agreement {
    rules: Rules,
    roster: u32,
    compatible: bool,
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
    Rooms { entries: Vec<Entry>, more: bool },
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

use prism_th19::versus::MatchCheck;
pub struct ConnectedRoom {
    control: Arc<webrtc::data_channel::RTCDataChannel>,
    messages: mpsc::Receiver<Vec<u8>>,
    connection: Arc<RTCPeerConnection>,
    pub peer_manifest: Manifest,
    pub peer_name: String,
    pub rules: Rules,
    pub ping: Duration,
    pub compatibility: Result<(), Mismatch>,
    pub route: Route,
    socket: Option<RoomSocket>,
}

impl ConnectedRoom {
    /// Only a status is shared. No process information or save contents.
    pub async fn share_check(&self, status: MatchCheck) -> Result<(), RoomError> {
        if self.compatibility.is_err() {
            return Err(RoomError::Protocol("Incompatible room.".into()));
        }
        self.control
            .send_text(serde_json::to_string(&status)?)
            .await?;
        Ok(())
    }

    pub async fn peer_check(&mut self) -> Result<MatchCheck, RoomError> {
        let bytes = self.messages.recv().await.ok_or(RoomError::Cancelled)?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub async fn close(&self) {
        // send_text queues the final victory agreement. A peer can finish
        // reading first and tear down SCTP while its own reply is in flight.
        let _ = tokio::time::timeout(Duration::from_secs(1), async {
            while self.control.buffered_amount().await != 0 && self.connected() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let _ = self.connection.close().await;
    }

    pub fn connected(&self) -> bool {
        use webrtc::peer_connection::peer_connection_state::RTCPeerConnectionState;
        matches!(
            self.connection.connection_state(),
            RTCPeerConnectionState::Connected | RTCPeerConnectionState::Connecting
        )
    }

    pub(crate) async fn send_trial(&self, packet: &impl Serialize) -> Result<(), RoomError> {
        let json = serde_json::to_string(packet)?;
        if json.len() > MAX_SIGNAL {
            return Err(RoomError::Protocol("Trial packet too large".into()));
        }
        self.control.send_text(json).await?;
        Ok(())
    }

    pub(crate) fn trial_messages(&mut self) -> &mut mpsc::Receiver<Vec<u8>> {
        &mut self.messages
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
    open(url, RoomPlan::private(role, invite), manifest, cancel).await
}

pub async fn open(
    url: &str,
    plan: RoomPlan,
    manifest: &Manifest,
    cancel: impl Future<Output = ()>,
) -> Result<ConnectedRoom, RoomError> {
    connect_with_policy(url, plan, manifest, cancel, RTCIceTransportPolicy::All).await
}

type Signaling =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn request_server(url: &str, request_body: Join) -> Result<Signaling, RoomError> {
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
    let (mut signal, _) = timed(
        CONNECT_WAIT,
        "Could not reach the room server.",
        tokio_tungstenite::connect_async_with_config(request, Some(socket_config), false),
    )
    .await??;
    signal
        .send(WsMessage::Text(
            serde_json::to_string(&request_body)?.into(),
        ))
        .await?;
    Ok(signal)
}

pub async fn browse(url: &str) -> Result<Vec<Entry>, RoomError> {
    timed(Duration::from_secs(8), "The room list timed out.", async {
        let mut signal = request_server(url, Join::Browse).await?;
        let mut rooms = Vec::new();
        loop {
            let Signal::Rooms { entries, more } = next_signal(&mut signal, CONNECT_WAIT).await?
            else {
                return Err(RoomError::Protocol("Expected the public room list.".into()));
            };
            if entries.len() + rooms.len() > lobby::LIMIT
                || (entries.is_empty() && more)
                || entries
                    .iter()
                    .any(|e| !e.listing.valid() || !public_code(&e.code))
            {
                return Err(RoomError::Protocol("Invalid public room list.".into()));
            }
            rooms.extend(entries);
            if !more {
                return Ok(rooms);
            }
        }
    })
    .await?
}

pub(crate) fn public_code(code: &str) -> bool {
    code.len() == 32 && code.bytes().all(|b| b.is_ascii_hexdigit())
}

async fn connect_with_policy(
    url: &str,
    plan: RoomPlan,
    manifest: &Manifest,
    cancel: impl Future<Output = ()>,
    ice_transport_policy: RTCIceTransportPolicy,
) -> Result<ConnectedRoom, RoomError> {
    plan.validate(manifest)?;
    tokio::pin!(cancel);
    let (mut signal, ice) = tokio::select! {
        _ = &mut cancel => return Err(RoomError::Cancelled),
        result = async {
            let mut signal = request_server(url,Join::Open{role:plan.role,code:plan.invite.0.clone(),public:plan.public.clone()}).await?;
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

    let mut signaling = Exchange::Server(&mut signal);
    let outcome = tokio::select! {
        _ = &mut cancel => Err(RoomError::Cancelled),
        result = connect_peer(&connection, &mut signaling, &plan, manifest) => result,
    };
    if outcome.is_err() {
        let _ = connection.close().await;
    }
    outcome
}

/// Exchange a private offer and answer through a caller-supplied channel.
pub struct Invitation {
    pub outgoing: oneshot::Sender<String>,
    pub incoming: oneshot::Receiver<String>,
}

enum Exchange<'a> {
    Server(&'a mut Signaling),
    Manual(Option<oneshot::Sender<String>>, oneshot::Receiver<String>),
}

pub async fn direct(
    plan: RoomPlan,
    manifest: &Manifest,
    invitation: Invitation,
    stun: Option<String>,
) -> Result<ConnectedRoom, RoomError> {
    plan.validate(manifest)?;
    let ice_servers = stun
        .into_iter()
        .map(|url| RTCIceServer {
            urls: vec![url],
            ..Default::default()
        })
        .collect();
    let connection = Arc::new(
        APIBuilder::new()
            .build()
            .new_peer_connection(RTCConfiguration {
                ice_servers,
                ..Default::default()
            })
            .await?,
    );
    // The launcher can cancel or time out while ICE gathering is still
    // in progress. Release the agent's background tasks on that path too.
    struct Pending(Option<Arc<RTCPeerConnection>>);
    impl Drop for Pending {
        fn drop(&mut self) {
            if let Some(peer) = self.0.take()
                && let Ok(handle) = tokio::runtime::Handle::try_current()
            {
                handle.spawn(async move {
                    let _ = peer.close().await;
                });
            }
        }
    }
    let mut pending = Pending(Some(connection.clone()));
    let mut signal = Exchange::Manual(Some(invitation.outgoing), invitation.incoming);
    let result = connect_peer(&connection, &mut signal, &plan, manifest).await;
    if result.is_err() {
        let _ = connection.close().await;
    }
    pending.0 = None;
    result
}

async fn connect_peer(
    connection: &Arc<RTCPeerConnection>,
    signal: &mut Exchange<'_>,
    plan: &RoomPlan,
    manifest: &Manifest,
) -> Result<ConnectedRoom, RoomError> {
    let role = plan.role;
    // A negotiated channel can report local open before the far end has
    // even bound the SCTP stream. Use WebRTC's in-band channel open so the
    // first packet on each stream is DCEP, never the peer's manifest.
    let (control_send, mut messages) = mpsc::channel(128);
    let (send_game, mut game_outgoing) = mpsc::channel::<Vec<u8>>(32);
    let (game_incoming, receive_game) = mpsc::channel(32);
    let active = Arc::new(AtomicBool::new(false));
    let input_active = Arc::clone(&active);
    let (opened, mut channels) = mpsc::channel(2);
    let attach = move |channel: Arc<RTCDataChannel>| {
        let opened = opened.clone();
        match channel.label() {
            "prism-control"
                if channel.ordered()
                    && channel.max_retransmits().is_none()
                    && channel.max_packet_lifetime().is_none() =>
            {
                let sender = control_send.clone();
                channel.on_message(Box::new(move |message| {
                    let queue = sender.clone();
                    Box::pin(async move {
                        if message.data.len() <= MAX_SIGNAL {
                            let _ = queue.try_send(message.data.to_vec());
                        }
                    })
                }));
            }
            "prism-input"
                if !channel.ordered()
                    && channel.max_retransmits() == Some(0)
                    && channel.max_packet_lifetime().is_none() =>
            {
                let sender = game_incoming.clone();
                let active = input_active.clone();
                channel.on_message(Box::new(move |message| {
                    let queue = sender.clone();
                    let accept_input = active.load(Ordering::Acquire);
                    Box::pin(async move {
                        if accept_input && message.data.len() <= MAX_INPUT_PACKET + 1 {
                            let _ = queue.try_send(message.data.to_vec());
                        }
                    })
                }));
            }
            _ => {
                let _ = opened.try_send(None);
                return;
            }
        }
        let weak = Arc::downgrade(&channel);
        channel.on_open(Box::new(move || {
            Box::pin(async move {
                let _ = opened.try_send(weak.upgrade());
            })
        }));
    };
    match role {
        Role::Host => {
            attach(
                connection
                    .create_data_channel("prism-control", None)
                    .await?,
            );
            attach(
                connection
                    .create_data_channel(
                        "prism-input",
                        Some(RTCDataChannelInit {
                            ordered: Some(false),
                            max_retransmits: Some(0),
                            ..Default::default()
                        }),
                    )
                    .await?,
            );
        }
        Role::Guest => connection.on_data_channel(Box::new(move |channel| {
            attach(channel);
            Box::pin(async {})
        })),
    }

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

    let (control, game) = timed(
        if matches!(signal, Exchange::Manual(..)) && role == Role::Guest {
            ROOM_WAIT
        } else {
            CONNECT_WAIT
        },
        "WebRTC channels did not open. Check both Prism build IDs and your connection.",
        async {
            let mut control = None;
            let mut game = None;
            for _ in 0..2 {
                let channel = channels
                    .recv()
                    .await
                    .flatten()
                    .ok_or_else(|| RoomError::Protocol("Invalid WebRTC channel.".into()))?;
                if channel.label() == "prism-control" {
                    control = Some(channel);
                } else {
                    game = Some(channel);
                }
            }
            control
                .zip(game)
                .ok_or_else(|| RoomError::Protocol("Duplicate WebRTC channel.".into()))
        },
    )
    .await??;
    tokio::spawn(async move {
        while let Some(packet) = game_outgoing.recv().await {
            if game.send(&packet.into()).await.is_err() {
                break;
            }
        }
    });

    let json = serde_json::to_string(&Hello {
        manifest: manifest.clone(),
        name: plan.name.clone(),
        roster: FULL_ROSTER,
        proposed: (role == Role::Host).then_some(plan.rules),
    })?;
    if json.len() > MAX_SIGNAL {
        return Err(RoomError::Protocol(
            "The local installation manifest is too large.".to_owned(),
        ));
    }
    // Only the receiver of both channel-open messages starts the exchange.
    // Its hello proves its handlers are installed before the host replies.
    if role == Role::Guest {
        control.send_text(json.clone()).await?;
    }
    let peer_manifest = timed(
        CONNECT_WAIT,
        "The peer did not send an installation manifest.",
        messages.recv(),
    )
    .await?
    .ok_or_else(|| RoomError::Protocol("The peer left before sharing its manifest.".to_owned()))?;
    let Hello {
        manifest: peer_manifest,
        name: peer_name,
        roster,
        proposed,
    } = serde_json::from_slice(&peer_manifest)?;
    if !lobby::valid_name(&peer_name)
        || roster != FULL_ROSTER
        || proposed.is_some() != (role == Role::Guest)
    {
        return Err(RoomError::Protocol(
            "Invalid player, roster or host proposal.".into(),
        ));
    }
    if role == Role::Host {
        control.send_text(json).await?;
    }
    let rules = proposed.unwrap_or(plan.rules);
    if rules.encode().is_none()
        || (role == Role::Guest
            && plan.public.as_ref().is_some_and(|selected| {
                *selected != Listing::new(peer_name.clone(), &peer_manifest, rules)
            }))
    {
        control.send_text("rejected").await?;
        return Err(RoomError::Protocol(
            "Host settings changed since the room was listed.".into(),
        ));
    }
    let compatibility = manifest.compare(&peer_manifest);
    let agreement = Agreement {
        rules,
        roster: FULL_ROSTER,
        compatible: compatibility.is_ok(),
    };
    control
        .send_text(serde_json::to_string(&agreement)?)
        .await?;
    let ack = timed(
        CONNECT_WAIT,
        "Peer did not confirm the rules.",
        messages.recv(),
    )
    .await?
    .ok_or_else(|| RoomError::Protocol("The peer left during setup.".into()))?;
    if serde_json::from_slice::<Agreement>(&ack)? != agreement {
        return Err(RoomError::Protocol(
            "The peers disagreed on rules or compatibility.".into(),
        ));
    }
    // Measure actual peer round trips over the selected route. Both peers
    // send probes and echo each other's sequence before starting GGRS.
    let ping = timed(CONNECT_WAIT, "Peer latency test timed out.", async {
        let mut samples = [Duration::ZERO; 5];
        for (index, sample) in samples.iter_mut().enumerate() {
            let start = Instant::now();
            for seq in [index, index + 10] {
                let token = seq.to_string();
                control.send_text(token.clone()).await?;
                if messages.recv().await.as_deref() != Some(token.as_bytes()) {
                    return Err(RoomError::Protocol("Invalid latency exchange.".into()));
                }
            }
            *sample = start.elapsed();
        }
        samples.sort_unstable();
        Ok(samples[3])
    })
    .await??;
    let route = selected_route(connection).await;
    let remote = match role {
        Role::Host => 1,
        Role::Guest => 0,
    };
    Ok(ConnectedRoom {
        control,
        messages,
        connection: Arc::clone(connection),
        compatibility,
        peer_name,
        rules,
        ping,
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

async fn receive_description(
    signal: &mut Exchange<'_>,
    timeout: Duration,
) -> Result<RTCSessionDescription, RoomError> {
    let packet = match signal {
        Exchange::Server(socket) => next_signal(*socket, timeout).await?,
        Exchange::Manual(_, rx) => {
            let text = timed(ROOM_WAIT, "Invitation expired", rx)
                .await?
                .map_err(|_| RoomError::Cancelled)?;
            if text.len() > MAX_SIGNAL {
                return Err(RoomError::Protocol("Invitation too large".into()));
            }
            serde_json::from_str(&text)?
        }
    };
    match packet {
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

async fn send_description(
    connection: &RTCPeerConnection,
    signal: &mut Exchange<'_>,
    description: RTCSessionDescription,
) -> Result<(), RoomError> {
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
    let text = serde_json::to_string(&Signal::Description { sdp: Box::new(sdp) })?;
    match signal {
        Exchange::Server(socket) => socket.send(WsMessage::Text(text.into())).await?,
        Exchange::Manual(tx, _) => tx
            .take()
            .ok_or(RoomError::Cancelled)?
            .send(text)
            .map_err(|_| RoomError::Cancelled)?,
    }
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

impl RoomSocket {
    // The gameplay channel is unordered. A delayed datagram from the
    // previous round must never reach the next GGRS synchronization.
    pub(crate) fn send_tagged(&mut self, message: &Message, address: &usize, round: Option<u8>) {
        if *address == self.remote
            && let Ok(mut packet) = packet_codec().serialize(message)
        {
            if let Some(id) = round {
                packet.insert(0, id);
            }
            let _ = self.send.try_send(packet);
        }
    }

    pub(crate) fn receive_tagged(&mut self, round: Option<u8>) -> Vec<(usize, Message)> {
        let mut messages = Vec::new();
        while let Ok(packet) = self.receive.try_recv() {
            let data = match round {
                Some(id) if packet.first() == Some(&id) => &packet[1..],
                Some(_) => continue,
                None => &packet[..],
            };
            if data.len() <= MAX_INPUT_PACKET
                && let Ok(message) = packet_codec().deserialize(data)
            {
                messages.push((self.remote, message));
            }
        }
        messages
    }
}

impl NonBlockingSocket<usize> for RoomSocket {
    fn send_to(&mut self, message: &Message, address: &usize) {
        self.send_tagged(message, address, None);
    }
    fn receive_all_messages(&mut self) -> Vec<(usize, Message)> {
        self.receive_tagged(None)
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
                RoomPlan::private(role, invite.clone()),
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
