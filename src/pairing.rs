//! Short-lived private rooms. Use the Magic Wormhole mailbox protocol
//! (https://magic-wormhole.readthedocs.io/en/latest/server-protocol.html)
//! for encrypted WebRTC descriptions and retry coordination. No gameplay or manifests
//! go to the mailbox. This app uses a random 128-bit invitation, not a PIN.
use crate::{
    compatibility::Manifest,
    lobby::RoomPlan,
    rooms::{self, ConnectedRoom, Invitation, Invite, Role},
    trial::Result,
};
use aes_gcm::{
    Aes128Gcm, KeyInit,
    aead::{Aead, Payload},
};
use data_encoding::BASE32_NOPAD;
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::Duration;
use tokio::{sync::oneshot, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream,
    tungstenite::{Message, protocol::WebSocketConfig},
};

const SERVICE: &str = "wss://relay.magic-wormhole.io/v1";
const APP: &str = "github.com/terraprismatic/Prism/versus-v1";
const BAD_CODE: &str = "Paste the complete code from your friend.";
const OFFLINE: &str = "Could not reach the room service. Check your connection and retry.";
const ENDED: &str = "This room is unavailable. Ask the host for a new code.";

pub enum Progress {
    Code(String),
    Stage(&'static str),
}

struct Key([u8; 16]);
impl Key {
    fn encode(&self) -> String {
        let mut bytes = self.0.to_vec();
        bytes.extend_from_slice(&Sha256::digest(self.0)[..2]);
        BASE32_NOPAD.encode(&bytes)
    }
    fn parse(code: &str) -> Result<Self> {
        let code = code.trim().to_ascii_uppercase();
        if code.len() != 29 {
            return Err(BAD_CODE.into());
        }
        let bytes = BASE32_NOPAD.decode(code.as_bytes()).map_err(|_| BAD_CODE)?;
        let key = Self(bytes[..16].try_into()?);
        if key.encode() != code {
            return Err(BAD_CODE.into());
        }
        Ok(key)
    }
    fn nameplate(&self) -> String {
        let digest = Sha256::new()
            .chain_update(APP)
            .chain_update(self.0)
            .finalize();
        u64::from_be_bytes(digest[..8].try_into().unwrap()).to_string()
    }
    fn seal(&self, phase: &str, msg: &[u8]) -> Result<String> {
        if msg.len() > rooms::MAX_SIGNAL {
            return Err("Session description too large".into());
        }
        let nonce = rand::random::<[u8; 12]>();
        let mut data = nonce.to_vec();
        data.extend(
            Aes128Gcm::new(&self.0.into())
                .encrypt(
                    &nonce.into(),
                    Payload {
                        msg,
                        aad: phase.as_bytes(),
                    },
                )
                .map_err(|_| "Could not encrypt invitation")?,
        );
        Ok(hex::encode(data))
    }
    fn open(&self, phase: &str, body: &str) -> Result<Vec<u8>> {
        if !(56..=2 * (rooms::MAX_SIGNAL + 28)).contains(&body.len()) {
            return Err(ENDED.into());
        }
        let bytes = hex::decode(body).map_err(|_| ENDED)?;
        let (nonce, msg) = bytes.split_at(12);
        Aes128Gcm::new(&self.0.into())
            .decrypt(
                nonce.into(),
                Payload {
                    msg,
                    aad: phase.as_bytes(),
                },
            )
            .map_err(|_| ENDED.into())
    }
}

type Socket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;
struct Mailbox {
    socket: Socket,
    side: String,
    key: Key,
}
// Cancellation during the ready exchange must release the WebRTC tasks
// even if the local connection attempt has already succeeded.
struct PendingRoom(Option<ConnectedRoom>);

impl Drop for PendingRoom {
    fn drop(&mut self) {
        if let Some(room) = self.0.take()
            && let Ok(handle) = tokio::runtime::Handle::try_current()
        {
            handle.spawn(async move { room.close().await });
        }
    }
}

impl Mailbox {
    async fn connect(key: Key) -> Result<Self> {
        let config = WebSocketConfig::default()
            .max_message_size(Some(70000))
            .max_frame_size(Some(70000));
        let (socket, _) =
            tokio_tungstenite::connect_async_with_config(SERVICE, Some(config), true).await?;
        let mut m = Self {
            socket,
            side: hex::encode(rand::random::<[u8; 8]>()),
            key,
        };
        m.wait("welcome").await?;
        m.send(json!({"type":"bind","appid":APP,"side":m.side}))
            .await?;
        m.send(json!({"type":"claim","nameplate":m.key.nameplate()}))
            .await?;
        let claim = m.wait("claimed").await?;
        let id = claim["mailbox"].as_str().ok_or(ENDED)?;
        m.send(json!({"type":"open","mailbox":id})).await?;
        Ok(m)
    }
    async fn send(&mut self, value: Value) -> Result<()> {
        self.socket
            .send(Message::Binary(serde_json::to_vec(&value)?.into()))
            .await?;
        Ok(())
    }
    async fn wait(&mut self, kind: &str) -> Result<Value> {
        while let Some(packet) = self.socket.next().await {
            let msg = packet?;
            if msg.is_close() {
                break;
            }
            if !msg.is_text() && !msg.is_binary() {
                continue;
            }
            let v: Value = serde_json::from_slice(&msg.into_data())?;
            if v["type"] == "error" || v["welcome"]["error"].is_string() {
                return Err(ENDED.into());
            }
            if v["type"] == kind {
                return Ok(v);
            }
        }
        Err("The room service disconnected. Start a new room.".into())
    }
    async fn add(&mut self, phase: &str, msg: &[u8]) -> Result<()> {
        let body = self.key.seal(phase, msg)?;
        self.send(json!({"type":"add","phase":phase,"body":body}))
            .await
    }
    async fn receive(&mut self, phase: &str) -> Result<Vec<u8>> {
        loop {
            let v = self.wait("message").await?;
            if v["side"] == self.side {
                continue;
            }
            if v["phase"] != phase {
                return Err(ENDED.into());
            }
            return self.key.open(phase, v["body"].as_str().ok_or(ENDED)?);
        }
    }
    // Both peers must abandon the same attempt. One can reach the
    // manifest exchange while the other is still waiting for SCTP.
    async fn link(
        &mut self,
        role: Role,
        manifest: &Manifest,
        challenge: [u8; 16],
        progress: &impl Fn(Progress),
        deadlines: &[Duration],
    ) -> Result<ConnectedRoom> {
        let stun = std::env::var("PRISM_STUN_URL")
            .unwrap_or_else(|_| "stun:stun.l.google.com:19302".into());
        for (index, &deadline) in deadlines.iter().enumerate() {
            progress(Progress::Stage(match index {
                0 => "Connecting to the other player",
                1 => "Connection stalled. Retrying with the same code (2/3)",
                _ => "Connection stalled. Retrying with the same code (3/3)",
            }));
            let id = format!("{}-{index}", hex::encode(challenge));
            let offer = format!("offer-{id}");
            let answer = format!("answer-{id}");
            let (outgoing, receive) = oneshot::channel::<String>();
            let (reply, incoming) = oneshot::channel::<String>();
            let direct = rooms::direct(
                RoomPlan::private(role, Invite::generate()),
                manifest,
                Invitation { outgoing, incoming },
                (!stun.is_empty()).then(|| stun.clone()),
            );
            tokio::pin!(direct);
            // Do not retry a bad invitation or a failed mailbox exchange.
            let exchange = async {
                if role == Role::Host {
                    self.add(&offer, receive.await?.as_bytes()).await?;
                    reply
                        .send(String::from_utf8(self.receive(&answer).await?)?)
                        .map_err(|_| ENDED)?;
                } else {
                    reply
                        .send(String::from_utf8(self.receive(&offer).await?)?)
                        .map_err(|_| ENDED)?;
                    self.add(&answer, receive.await?.as_bytes()).await?;
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            };
            let outcome = tokio::select! {
                biased;
                result = timeout(Duration::from_secs(25), exchange) => {
                    result.map_err(|_| OFFLINE)??;
                    progress(Progress::Stage("Checking the connection and game versions"));
                    timeout(deadline, &mut direct).await
                },
                early = &mut direct => Ok(Ok(early?)),
            };
            let mut pending = PendingRoom(match outcome {
                Ok(Ok(room)) => Some(room),
                Err(_) | Ok(Err(rooms::RoomError::Timeout(_) | rooms::RoomError::WebRtc(_))) => {
                    None
                }
                Ok(Err(error)) => return Err(error.into()),
            });
            // Even on one-sided failure, never start TH19 on the old
            // connection. A new attempt always gathers fresh candidates.
            let phase = format!("ready-{id}");
            let ready = pending.0.is_some();
            let agreed = timeout(Duration::from_secs(22), async {
                self.add(&phase, &[u8::from(ready)]).await?;
                match self.receive(&phase).await?.as_slice() {
                    [0] => Ok(false),
                    [1] => Ok(true),
                    _ => Err::<_, Box<dyn std::error::Error + Send + Sync>>(ENDED.into()),
                }
            })
            .await
            .map_err(|_| OFFLINE)??;
            if agreed && let Some(room) = pending.0.take() {
                return Ok(room);
            }
        }
        Err("Could not establish a direct WebRTC connection after three attempts. Check both Prism build IDs and whether either network blocks UDP.".into())
    }

    async fn close(&mut self) -> Result<()> {
        self.send(json!({"type":"release"})).await?;
        self.send(json!({"type":"close"})).await?;
        self.wait("closed").await?;
        self.socket.close(None).await?;
        Ok(())
    }
}

/// Invite creation precedes ICE gathering so a host waiting for their
/// friend never hands out a stale NAT mapping.
pub async fn connect(
    manifest: &Manifest,
    guest_code: Option<&str>,
    progress: impl Fn(Progress),
    cancel: impl Future<Output = ()>,
) -> Result<ConnectedRoom> {
    let role = if guest_code.is_some() {
        Role::Guest
    } else {
        Role::Host
    };
    if let Ok(url) = std::env::var("PRISM_SIGNAL_URL") {
        let invite = if let Some(code) = guest_code {
            Invite::parse(code)?
        } else {
            let invite = Invite::generate();
            progress(Progress::Code(invite.as_str().to_owned()));
            invite
        };
        return Ok(rooms::connect_until(&url, invite, role, manifest, cancel).await?);
    }
    let key = match guest_code {
        Some(code) => Key::parse(code)?,
        None => Key(rand::random()),
    };
    tokio::pin!(cancel);
    let mut m = tokio::select! {
        _ = &mut cancel => return Err(rooms::RoomError::Cancelled.into()),
        result = timeout(Duration::from_secs(12), Mailbox::connect(key)) =>
            result.map_err(|_| OFFLINE)?.map_err(|e|format!("{OFFLINE} {e}"))?,
    };
    let pair = async {
        let challenge = if role == Role::Host {
            progress(Progress::Code(m.key.encode()));
            let bytes = timeout(rooms::ROOM_WAIT, m.receive("join"))
                .await
                .map_err(|_| ENDED)??;
            <[u8; 16]>::try_from(bytes).map_err(|_| ENDED)?
        } else {
            let challenge = rand::random::<[u8; 16]>();
            m.add("join", &challenge).await?;
            challenge
        };
        m.link(
            role,
            manifest,
            challenge,
            &progress,
            &[Duration::from_secs(14); 3],
        )
        .await
    };
    let result = tokio::select! {
        _ = &mut cancel => Err(rooms::RoomError::Cancelled.into()),
        result = pair => result,
    };
    let _ = timeout(Duration::from_secs(2), m.close()).await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "uses the public pairing service and STUN"]
    async fn same_code_recovers_after_one_sided_connection_timeout() -> Result<()> {
        use crate::compatibility::{Fingerprint, PROTOCOL_REVISION, SIMULATION_REVISION};
        let key = rand::random::<[u8; 16]>();
        let manifest = Manifest {
            protocol: PROTOCOL_REVISION,
            simulation: SIMULATION_REVISION,
            executable: Fingerprint([1; 32]),
            game_data: Fingerprint([2; 32]),
            patch_engine: None,
            patch_settings: Fingerprint([3; 32]),
            patches: vec![],
        };
        let (mut host, mut guest) =
            tokio::try_join!(Mailbox::connect(Key(key)), Mailbox::connect(Key(key)))?;
        let challenge = rand::random();
        let limit = Duration::from_secs(14);
        let retries = std::sync::atomic::AtomicUsize::new(0);
        let progress = |event| {
            if matches!(event, Progress::Stage(s) if s.contains("Retrying")) {
                retries.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        };
        let host_timeouts = [Duration::ZERO, limit];
        let guest_timeouts = [Duration::from_secs(2), limit];
        let (a, b) = tokio::try_join!(
            host.link(Role::Host, &manifest, challenge, &progress, &host_timeouts),
            guest.link(
                Role::Guest,
                &manifest,
                challenge,
                &progress,
                &guest_timeouts
            )
        )?;
        assert_eq!(retries.into_inner(), 2);
        assert_eq!(a.peer_manifest, manifest);
        assert_eq!(b.peer_manifest, manifest);
        tokio::join!(a.close(), b.close());
        tokio::try_join!(host.close(), guest.close())?;
        Ok(())
    }

    #[test]
    fn invitation_checks_typos_and_authenticates_sender_and_payload() {
        let key = Key([9; 16]);
        let guest = Key::parse(&key.encode().to_lowercase()).unwrap();
        assert_eq!(key.nameplate(), guest.nameplate());
        assert!(Key::parse("short").is_err());
        assert!(Key::parse(&format!("C{}", &key.encode()[1..])).is_err());
        let body = key.seal("offer", b"private").unwrap();
        assert_eq!(guest.open("offer", &body).unwrap(), b"private");
        assert!(guest.open("answer", &body).is_err());
        assert!(Key([7; 16]).open("offer", &body).is_err());
        assert!(guest.open("offer", &body[2..]).is_err());
    }
}
