//! Short-lived private rooms. Use the Magic Wormhole mailbox protocol
//! (https://magic-wormhole.readthedocs.io/en/latest/server-protocol.html)
//! for the two encrypted WebRTC descriptions only. No gameplay or manifests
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
        progress(Progress::Stage("Connecting to the other player"));
        let (outgoing, receive) = oneshot::channel::<String>();
        let (reply, incoming) = oneshot::channel::<String>();
        let exchange = async {
            let offer = format!("offer-{}", hex::encode(challenge));
            if role == Role::Host {
                m.add(&offer, receive.await?.as_bytes()).await?;
                reply
                    .send(String::from_utf8(m.receive("answer").await?)?)
                    .map_err(|_| ENDED)?;
            } else {
                let msg = timeout(Duration::from_secs(18), m.receive(&offer))
                    .await
                    .map_err(|_| ENDED)??;
                reply.send(String::from_utf8(msg)?).map_err(|_| ENDED)?;
                m.add("answer", receive.await?.as_bytes()).await?;
            }
            progress(Progress::Stage("Checking the connection and game versions"));
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        };
        let stun = std::env::var("PRISM_STUN_URL")
            .unwrap_or_else(|_| "stun:stun.l.google.com:19302".into());
        let direct = async {
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(
                rooms::direct(
                    RoomPlan::private(role, Invite::generate()),
                    manifest,
                    Invitation { outgoing, incoming },
                    (!stun.is_empty()).then_some(stun),
                )
                .await?,
            )
        };
        let (room, ()) = timeout(Duration::from_secs(50), async {
            tokio::try_join!(direct, exchange)
        })
        .await
        .map_err(
            |_| "The direct connection timed out. A router or firewall may be blocking WebRTC.",
        )??;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(room)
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
