//! One WebRTC room per match. The room's unordered input channel
//! drives GGRS. The ordered channel carries setup, menus, confirmed
//! hashes and the winner's movement after the score is locked.
//! A separate authenticated loopback stream serves the local Steam adapter.
use crate::rooms::{ConnectedRoom, Role};
use bincode::Options;
use prism_rollback::{Rollback, Seat, Tick, recommended_delay};
use prism_th19::bridge::{MOVEMENT, Selection, VICTORY_TICKS};
use prism_th19::{
    bridge::{Digest, LIMIT, Pick, ROUND_LIMIT, Request, Score, TEST_TICKS, VERSION, WorldCheck},
    simulation::{Timeline, from_native},
    versus::Rules,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const SETUP: Duration = Duration::from_secs(18);
const MAX_LEAD: usize = 180;

#[derive(Debug, Serialize, Deserialize)]
enum Note {
    Setup {
        revision: u32,
        strict: bool,
        match_id: Option<u64>,
        pick: Pick,
        auto: bool,
        ping_us: u64,
        adapter: Digest,
        delay: u8,
        seat: u8,
        ticks: usize,
        human: bool,
    },
    Select(usize, Selection, u8),
    Selected(usize, [Pick; 2]),
    Seed(Option<[u32; 4]>),
    Ready(WorldCheck),
    Hashes {
        first: usize,
        values: Vec<WorldCheck>,
    },
    End {
        count: usize,
        knockout: bool,
    },
    Ack(usize, Score),
    Victory(u8, u8),
    Finished(Score, Vec<u8>),
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub compared: usize,
    pub mismatches: usize,
}
impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.mismatches == 0 {
            write!(f, "{} verified updates.", self.compared)
        } else {
            write!(
                f,
                "DESYNC on {} of {} updates. Check the logs.",
                self.mismatches, self.compared
            )
        }
    }
}

pub struct Trial {
    strict: bool,
    pub host_ping_us: u64,
    pub auto: bool,
    pub picks: [Pick; 2],
    pub match_id: u64,
    pub delay: u8,
    pub listener: TcpListener,
    pub token: u128,
    role: Role,
    ticks: usize,
    human: bool,
}

impl Trial {
    pub async fn prepare(
        room: &mut ConnectedRoom,
        role: Role,
        adapter: Digest,
        requested: Option<u8>,
        ticks: usize,
        human: bool,
        pick: Pick,
    ) -> Result<Self> {
        room.compatibility.clone()?;
        if room.rules != Rules::default() || !matches!(ticks, TEST_TICKS | ROUND_LIMIT) {
            return Err("Unexpected private trial rules or duration".into());
        }
        let seat = u8::from(role == Role::Guest);
        // Public log identifier, independent of the invitation and loopback token.
        let match_id = (role == Role::Host).then(rand::random::<u64>);
        let ping_us = room.ping.as_micros().try_into()?;
        let proposal = requested.unwrap_or_else(|| recommended_delay(room.ping));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let strict = !human || ticks != ROUND_LIMIT || std::env::var_os("PRISM_STRICT").is_some();
        let remote = exchange(
            room,
            Note::Setup {
                revision: VERSION,
                strict,
                match_id,
                pick,
                auto: requested.is_none(),
                ping_us,
                adapter,
                delay: proposal,
                seat,
                ticks,
                human,
            },
        )
        .await?;
        let Note::Setup {
            revision,
            strict: peer_strict,
            match_id: peer_id,
            pick: other_pick,
            auto,
            ping_us: other_ping,
            adapter: peer,
            delay,
            seat: other,
            ticks: limit,
            human: live,
        } = remote
        else {
            return Err("Expected trial handshake".into());
        };
        if revision != VERSION
            || !pick.valid()
            || !other_pick.valid()
            || adapter != peer
            || other != 1 - seat
            || ticks != limit
            || live != human
            || delay > 9
            || proposal > 9
        {
            return Err("Different trial builds, modes or seats".into());
        }
        // Host owns the delay, both games verify it again in the initial digest.
        let delay = if role == Role::Host { proposal } else { delay };
        Ok(Self {
            strict: strict || peer_strict,
            auto: if role == Role::Host {
                requested.is_none()
            } else {
                auto
            },
            host_ping_us: if role == Role::Host {
                ping_us
            } else {
                other_ping
            },
            picks: if role == Role::Host {
                [pick, other_pick]
            } else {
                [other_pick, pick]
            },
            match_id: match_id.xor(peer_id).ok_or("Wrong match ID authority")?,
            listener,
            role,
            token: rand::random(),
            delay,
            ticks,
            human,
        })
    }
    pub fn marker(&self) -> Result<String> {
        let side = if self.role == Role::Host {
            "host"
        } else {
            "guest"
        };
        let human = if self.human { "human\n" } else { "" };
        Ok(format!(
            "offline-{side}-single-auto\nlive={}\n{human}delay={}\npicks={}\nbridge={},{:032x}\n",
            self.ticks,
            self.delay,
            serde_json::to_string(&self.picks)?,
            self.listener.local_addr()?.port(),
            self.token
        ))
    }

    pub async fn run(
        &self,
        room: &mut ConnectedRoom,
        mut status: impl FnMut(String),
    ) -> Result<Outcome> {
        let _timer = crate::link_test::FrameTimer::request();
        let (mut stream, addr) = timeout(Duration::from_secs(90), self.listener.accept())
            .await
            .map_err(|_| "Game did not reach character select in 90 seconds")??;
        if !addr.ip().is_loopback() {
            return Err("Non-local client".into());
        }
        stream.set_nodelay(true)?;
        let hello: (u32, u128) = read(&mut stream).await?;
        if hello != (3, self.token) {
            return Err("Wrong game token".into());
        }
        send(&mut stream, &hello).await?;
        status(
            "Choose in TH19. Arrows for character, focus + left/right for card, shot to confirm."
                .into(),
        );
        let picks = self.select(room, &mut stream).await?;
        let [a, b] = picks.map(|p| {
            format!(
                "{} card {}",
                Pick::CHARACTERS[p.character as usize],
                p.card + 1
            )
        });
        status(format!("{a} vs {b}"));
        let socket = Arc::new(Mutex::new(
            room.take_game_socket()
                .ok_or("Missing WebRTC input channel")?,
        ));
        let mut total = Outcome::default();
        let mut score = Score::default();
        loop {
            let n = score.round();
            let (matched, winner, mismatches) = self
                .run_round(room, &mut stream, socket.clone(), score, &mut status)
                .await?;
            total.compared += matched;
            total.mismatches += mismatches;
            let Some(winner) = winner else {
                return Ok(total);
            };
            score.award(winner)?;
            status(format!(
                "Round {n}   {mismatches} mismatches   P{} wins   Score {}-{}",
                winner + 1,
                score.0[0],
                score.0[1]
            ));
            self.victory(room, &mut stream, winner, score).await?;
            if score.complete() {
                return Ok(total);
            }
            status(format!("Waiting for round {}", score.round()));
        }
    }

    // Once a KO is confirmed the defeated side has no inputs to predict.
    // Forward the winner's movement immediately and drain it before reset.
    async fn victory(
        &self,
        room: &mut ConnectedRoom,
        stream: &mut TcpStream,
        winner: u8,
        score: Score,
    ) -> Result<()> {
        let local = winner == u8::from(self.role == Role::Guest);
        let mut inputs = Vec::new();
        for i in 0..VICTORY_TICKS {
            let Request::Victory(n, input) = read(stream).await? else {
                return Err("Missing victory input".into());
            };
            if n != i || input & !MOVEMENT != 0 {
                return Err("Invalid victory input".into());
            }
            let mask = if local {
                room.send_trial(&Note::Victory(i, input)).await?;
                input
            } else {
                let packet = timeout(SETUP, room.trial_messages().recv())
                    .await?
                    .ok_or("Peer left after KO")?;
                match serde_json::from_slice(&packet)? {
                    Note::Victory(index, mask) if index == i && mask & !MOVEMENT == 0 => mask,
                    _ => return Err("Incorrect victory movement".into()),
                }
            };
            inputs.push(mask);
            send(stream, &mask).await?;
        }
        if !matches!(exchange(room,Note::Finished(score,inputs.clone())).await?,Note::Finished(s,peer) if s==score && peer==inputs)
        {
            return Err("Post-KO movement mismatch".into());
        }
        Ok(())
    }

    // The two native menus run in lockstep. Buffer a little over one-way
    // travel so the game doesn't have to wait a round trip on each poll.
    // Ordered control messages are drained before the first seed exchange.
    async fn select(&self, room: &mut ConnectedRoom, stream: &mut TcpStream) -> Result<[Pick; 2]> {
        let lead = (self
            .host_ping_us
            .saturating_mul(60)
            .div_ceil(2_000_000)
            .min(15)
            + 3) as usize;
        let mut queue = std::collections::VecDeque::new();
        for tick in 0..10_800 {
            let request: Request = read(stream)
                .await
                .map_err(|e| format!("Character select tick {tick}, local game: {e}"))?;
            let done = match request {
                Request::Select(state, input) if state.picks.into_iter().all(Pick::valid) => {
                    room.send_trial(&Note::Select(tick, state, input)).await?;
                    queue.push_back((tick, state, input));
                    None
                }
                Request::Selected(picks) if picks.into_iter().all(Pick::valid) => Some(picks),
                _ => return Err("Invalid character select message".into()),
            };
            let mut pair = [0u8; 2];
            while queue.len() > lead || (done.is_some() && !queue.is_empty()) {
                let (index, state, local) = queue.pop_front().ok_or("Missing menu input")?;
                let packet = timeout(SETUP, room.trial_messages().recv())
                    .await
                    .map_err(|_| {
                        format!(
                            "Character select tick {tick} timed out waiting for peer input {index}"
                        )
                    })?
                    .ok_or("Peer left at character select")?;
                match serde_json::from_slice(&packet)? {
                    Note::Select(n, remote, other) if n == index && state == remote => {
                        pair = if self.role == Role::Host {
                            [local, other]
                        } else {
                            [other, local]
                        };
                    }
                    _ => return Err("Character select cursors disagree".into()),
                }
            }
            if let Some(picks) = done {
                if !matches!(exchange(room, Note::Selected(tick,picks)).await?, Note::Selected(n,peer) if n==tick && peer==picks)
                {
                    return Err("Different final character or card choices".into());
                }
                send(stream, &picks).await?;
                return Ok(picks);
            }
            send(stream, &pair).await?;
        }
        Err("Character select timed out".into())
    }

    async fn run_round(
        &self,
        room: &mut ConnectedRoom,
        stream: &mut TcpStream,
        socket: Arc<Mutex<crate::rooms::RoomSocket>>,
        score: Score,
        status: &mut impl FnMut(String),
    ) -> Result<(usize, Option<u8>, usize)> {
        let playback = !self.human
            && self.ticks == ROUND_LIMIT
            && self.delay == 0
            && std::env::var_os("PRISM_TRIAL_REPLAY").is_some();
        let Request::Seed(seed) = read(stream).await? else {
            return Err("Missing round seed".into());
        };
        let host = self.role == Role::Host;
        let local = host.then_some(seed);
        let Note::Seed(other) = exchange(room, Note::Seed(local)).await? else {
            return Err("Missing peer seed".into());
        };
        let seed = local.xor(other).ok_or("Wrong round authority")?;
        if ![seed[0], seed[2]]
            .iter()
            .all(|x| (1..0x7fff_ffff).contains(x))
        {
            return Err("Invalid round seed".into());
        }
        send(stream, &seed).await?;
        status("Seed agreed. Focus TH19. Held controls start on GO.".into());
        let seat = if host { Seat::Host } else { Seat::Guest };
        let mut session = Rollback::start(
            Timeline::default(),
            seat,
            usize::from(host),
            self.delay,
            InputSocket {
                socket,
                round: score.round(),
                simulate: !self.human || self.ticks == TEST_TICKS,
                pending: VecDeque::new(),
            },
        )?;
        // Synchronize during the neutral countdown. Keep polling through
        // loading and verification even when the other machine is slower.
        let ready = async {
            let Request::Ready(check) = read(stream).await? else {
                return Err("Missing initial state".into());
            };
            let Note::Ready(peer) = exchange(room, Note::Ready(check)).await? else {
                return Err("Missing peer initial state".into());
            };
            if peer != check {
                let reason = check.differences(&peer);
                let round = score.round();
                return Err(format!("Round {round} initial state differs ({reason})").into());
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(check.digest)
        };
        let digest = timeout(SETUP, async {
            tokio::pin!(ready);
            let mut state = None;
            loop {
                let synced = session.poll_synchronization()?;
                if let Some(hash) = state
                    && synced
                {
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(hash);
                }
                tokio::select! {
                    result=&mut ready, if state.is_none()=>state=Some(result?),
                    _=sleep(Duration::from_millis(if synced {8} else {1}))=>{}
                }
            }
        })
        .await
        .map_err(|_| "GGRS or game startup timed out")??;
        send(stream, &digest).await?;
        status(format!(
            "GO   {:?}   delay {}   use your P1 controls",
            self.role, self.delay
        ));
        let mut ledger = Ledger {
            warn: !self.strict,
            ..Default::default()
        };
        let mut frame = 0;
        let mut peak = 0;
        let mut stalls = 0;
        let mut deadline = Instant::now();
        let mut report_time = Instant::now();
        loop {
            let request: Request = read(stream).await?;
            let (hashes, end, input) = match request {
                Request::Frame {
                    frame: n,
                    input,
                    hashes,
                } if n == frame && n < self.ticks + 18 && (n < self.ticks || input == 0) => {
                    (hashes, None, input)
                }
                Request::End { winner, hashes }
                    if winner.is_some()
                        || (playback && frame >= 138)
                        || (self.ticks == TEST_TICKS && frame == self.ticks + 18) =>
                {
                    (hashes, Some(winner), 0)
                }
                _ => return Err("Wrong native frame sequence".into()),
            };
            if !hashes.is_empty() {
                let first = ledger.count[0];
                // Send our side even when the peer's matching batch arrived first.
                let comparison = ledger.append(0, first, &hashes, self.ticks + 18);
                timeout(
                    Duration::from_secs(3),
                    room.send_trial(&Note::Hashes {
                        first,
                        values: hashes,
                    }),
                )
                .await??;
                comparison?;
            }
            while let Ok(bytes) = room.trial_messages().try_recv() {
                ledger.receive(&bytes, self.ticks + 18)?;
            }
            for message in ledger.changes.drain(..) {
                status(message);
            }
            if ledger.end == Some(true) && ledger.count[0] > ledger.count[1] {
                return Err("Peer ended the round at a different update".into());
            }
            if let Some(winner) = end {
                let knockout = winner.is_some();
                let count = ledger.count[0];
                room.send_trial(&Note::End { count, knockout }).await?;
                // Keep servicing GGRS while the trailing seat confirms its last inputs.
                let until = Instant::now() + Duration::from_secs(6);
                while ledger.end.is_none() {
                    if Instant::now() > until {
                        return Err("Peer did not finish the round".into());
                    }
                    session.poll_synchronization()?;
                    if let Ok(bytes) = room.trial_messages().try_recv() {
                        ledger.receive(&bytes, self.ticks + 18)?;
                    } else {
                        sleep(Duration::from_millis(1)).await;
                    }
                }
                for message in ledger.changes.drain(..) {
                    status(message);
                }
                let through = if playback && !knockout {
                    frame - 18
                } else {
                    self.ticks + usize::from(self.delay)
                };
                let matched = ledger.finish(knockout, through)?;
                let mut result = score;
                if let Some(side) = winner {
                    result.award(side)?;
                }
                if !matches!(exchange(room,Note::Ack(matched,result)).await?,Note::Ack(n,peer) if n==matched && peer == result)
                {
                    return Err("Missing final acknowledgment".into());
                }
                send(stream, &matched).await?;
                return Ok((matched, winner, ledger.mismatches));
            }
            if !room.connected() {
                return Err("WebRTC disconnected".into());
            }
            // TH19 handles its own 60 Hz render clock. Only add pacing when
            // GGRS reports that this machine is leading the other player.
            let interval = session.tick_interval();
            if interval > Duration::from_secs_f64(1. / 60.) && deadline > Instant::now() {
                tokio::time::sleep_until(deadline.into()).await;
            }
            deadline = Instant::now() + interval;
            let start = Instant::now();
            let mut depth = 0;
            let mut wait_us = 0;
            loop {
                match session.tick(from_native(input.into()))? {
                    Tick::Advanced {
                        frame: next,
                        rewound,
                        ..
                    } if next as usize == frame + 1 => {
                        depth = depth.max(rewound);
                        break;
                    }
                    Tick::Waiting { rewound } => {
                        depth = depth.max(rewound);
                        if start.elapsed() > Duration::from_secs(6) {
                            return Err("Timed out waiting for remote inputs".into());
                        }
                        sleep(Duration::from_millis(1)).await;
                        wait_us = start.elapsed().as_micros() as u64;
                    }
                    _ => return Err("Unexpected GGRS frame".into()),
                }
            }
            let mut decision =
                session
                    .game()
                    .decision(frame, usize::from(depth), ledger.matched, wait_us)?;
            decision.warning = ledger.first.clone();
            send(stream, &decision).await?;
            peak = peak.max(depth);
            stalls += u32::from(wait_us != 0);
            frame += 1;
            if frame % 60 == 0 {
                status(format!(
                    "Frame {frame}   {:.1} Hz   RTT {} ms   delay {}   peak rollback {peak}   waits {stalls}   compared {}   mismatches {}",
                    60. / report_time.elapsed().as_secs_f64(),
                    session.ping_ms().unwrap_or(room.ping.as_millis()),
                    self.delay,
                    ledger.matched,
                    ledger.mismatches
                ));
                peak = 0;
                stalls = 0;
                report_time = Instant::now();
            }
        }
    }
}

// The two-game smoke test uses real WebRTC, with 75 ms of additional
// one-way latency on input packets only. Player sessions have no added delay.
struct InputSocket {
    socket: Arc<Mutex<crate::rooms::RoomSocket>>,
    round: u8,
    simulate: bool,
    pending: VecDeque<(Instant, (usize, ggrs::Message))>,
}
impl ggrs::NonBlockingSocket<usize> for InputSocket {
    fn send_to(&mut self, packet: &ggrs::Message, addr: &usize) {
        self.socket
            .lock()
            .unwrap()
            .send_tagged(packet, addr, Some(self.round));
    }
    fn receive_all_messages(&mut self) -> Vec<(usize, ggrs::Message)> {
        let messages = self.socket.lock().unwrap().receive_tagged(Some(self.round));
        if !self.simulate {
            return messages;
        }
        let now = Instant::now();
        let due = now + Duration::from_millis(75);
        self.pending.extend(messages.into_iter().map(|p| (due, p)));
        let mut ready = Vec::new();
        while self.pending.front().is_some_and(|(at, _)| *at <= now) {
            ready.push(self.pending.pop_front().unwrap().1);
        }
        ready
    }
}

#[derive(Default)]
struct Ledger {
    warn: bool,
    first: Option<(usize, String)>,
    mismatches: usize,
    changes: Vec<String>,
    active: Option<String>,
    pending: [VecDeque<WorldCheck>; 2],
    count: [usize; 2],
    matched: usize,
    end: Option<bool>,
}
impl Ledger {
    fn append(
        &mut self,
        side: usize,
        first: usize,
        values: &[WorldCheck],
        limit: usize,
    ) -> Result<()> {
        if first != self.count[side]
            || values.is_empty()
            || values.len() > 10
            || first + values.len() > limit
            || self.pending[side].len() + values.len() > MAX_LEAD
        {
            return Err("Missing, out-of-order or excessive world hashes".into());
        }
        self.count[side] += values.len();
        self.pending[side].extend(values);
        while !self.pending[0].is_empty() && !self.pending[1].is_empty() {
            let local = self.pending[0].pop_front().unwrap();
            let peer = self.pending[1].pop_front().unwrap();
            if local != peer && (!self.warn || local.inputs != peer.inputs) {
                return Err(format!(
                    "Native desync at update {} ({})",
                    self.matched + 1,
                    local.differences(&peer)
                )
                .into());
            }
            let difference = (local != peer).then(|| local.differences(&peer));
            if let Some(ref reason) = difference {
                self.mismatches += 1;
                self.first
                    .get_or_insert_with(|| (self.matched + 1, reason.clone()));
            }
            if self.active != difference {
                let message = match &difference {
                    Some(reason) => format!("DESYNC at update {} ({reason})", self.matched + 1),
                    None => format!("States agree again at update {}", self.matched + 1),
                };
                self.changes.push(message);
                self.active = difference;
            }
            self.matched += 1;
        }
        Ok(())
    }
    fn receive(&mut self, bytes: &[u8], limit: usize) -> Result<()> {
        if self.end.is_some() {
            return Err("Received data after round end".into());
        }
        match serde_json::from_slice(bytes)? {
            Note::Hashes { first, values } => self.append(1, first, &values, limit),
            Note::End { count, knockout } if count == self.count[1] => {
                self.end = Some(knockout);
                Ok(())
            }
            _ => Err("Wrong world confirmation sequence".into()),
        }
    }
    fn finish(&self, knockout: bool, through: usize) -> Result<usize> {
        if self.end != Some(knockout)
            || self.matched == 0
            || (knockout && self.count[0] != self.count[1])
            || (!knockout && self.matched < through)
        {
            return Err("Unconfirmed end of round".into());
        }
        Ok(self.matched)
    }
}

async fn exchange(room: &mut ConnectedRoom, note: Note) -> Result<Note> {
    timeout(SETUP, async {
        room.send_trial(&note).await?;
        let bytes = room
            .trial_messages()
            .recv()
            .await
            .ok_or("Peer left during agreement")?;
        Ok(serde_json::from_slice(&bytes)?)
    })
    .await
    .map_err(|_| "Peer agreement timed out")?
}

async fn read<T: DeserializeOwned>(stream: &mut TcpStream) -> Result<T> {
    timeout(SETUP, async {
        let len = stream.read_u16_le().await? as usize;
        if !(1..=LIMIT).contains(&len) {
            return Err("Invalid local packet length".into());
        }
        let mut data = vec![0; len];
        stream.read_exact(&mut data).await?;
        Ok(bincode::DefaultOptions::new()
            .with_limit(LIMIT as u64)
            .reject_trailing_bytes()
            .deserialize(&data)?)
    })
    .await
    .map_err(|_| "Local game stopped responding")?
}
async fn send(stream: &mut TcpStream, value: &impl Serialize) -> Result<()> {
    let data = bincode::DefaultOptions::new()
        .with_limit(LIMIT as u64)
        .serialize(value)?;
    let mut packet = Vec::with_capacity(2 + data.len());
    packet.extend((data.len() as u16).to_le_bytes());
    packet.extend(data);
    timeout(Duration::from_secs(3), stream.write_all(&packet)).await??;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: u8) -> WorldCheck {
        WorldCheck {
            digest: [n; 32],
            ..Default::default()
        }
    }

    #[test]
    fn mismatch_reports_local_and_remote_controls_rng_and_changed_groups() {
        let mut ledger = Ledger::default();
        let mut guest = sample(2);
        guest.inputs = [0, 9];
        guest.rng = [1, 1, 2, 2];
        guest.tags[2] = 1;
        ledger.append(1, 0, &[sample(0), guest], 10).unwrap();
        let err = ledger
            .append(0, 0, &[sample(0), sample(1)], 10)
            .unwrap_err()
            .to_string();
        assert_eq!(ledger.matched, 1);
        assert!(
            err.contains(
                "update 2 (inputs [0, 0] vs [0, 9], RNG [0, 0, 0, 0] vs [1, 1, 2, 2], P2)"
            )
        );
    }

    #[test]
    fn warning_tracks_recovery_and_still_rejects_input_disagreement() {
        let mut l = Ledger {
            warn: true,
            ..Default::default()
        };
        l.append(0, 0, &[sample(1); 4], 10).unwrap();
        l.append(1, 0, &[sample(2), sample(1), sample(3)], 10)
            .unwrap();
        assert_eq!((l.matched, l.mismatches, l.changes.len()), (3, 2, 3));
        assert_eq!(l.first.as_ref().unwrap().0, 1);
        let mut other = sample(1);
        other.inputs[0] = 1;
        assert!(l.append(1, 3, &[other], 10).is_err());
    }

    #[test]
    fn hashes_may_arrive_in_different_batches_but_must_cover_the_same_prefix() {
        let mut check = Ledger::default();
        check.append(1, 0, &[sample(1), sample(2)], 10).unwrap();
        assert!(check.append(1, 1, &[sample(2)], 10).is_err());
        check.append(0, 0, &[sample(1)], 10).unwrap();
        assert_eq!(check.matched, 1);
        assert!(check.finish(true, 1).is_err());
        assert!(
            check
                .append(0, 1, &[sample(3)], 10)
                .unwrap_err()
                .to_string()
                .contains("update 2")
        );
    }
    #[test]
    fn cannot_finish_early_or_skip_hashes_at_knockout() {
        let mut check = Ledger::default();
        check.append(1, 0, &[sample(1), sample(2)], 10).unwrap();
        check.append(0, 0, &[sample(1)], 10).unwrap();
        check.end = Some(true);
        assert!(check.finish(true, 1).is_err());
        check.append(0, 1, &[sample(2)], 10).unwrap();
        assert_eq!(check.finish(true, 100).unwrap(), 2);
        check.end = Some(false);
        assert!(check.finish(false, 3).is_err());
    }
}

/// Pass WebRTC descriptions directly between local peers without a service.
pub async fn local_rooms(
    manifest: &crate::compatibility::Manifest,
) -> Result<(ConnectedRoom, ConnectedRoom)> {
    use crate::{
        lobby::RoomPlan,
        rooms::{self, Invitation, Invite},
    };
    let (offer, read_offer) = tokio::sync::oneshot::channel();
    let (answer, read_answer) = tokio::sync::oneshot::channel();
    let invite = Invite::generate();
    let (a, b) = tokio::try_join!(
        rooms::direct(
            RoomPlan::private(Role::Host, invite.clone()),
            manifest,
            Invitation {
                outgoing: offer,
                incoming: read_answer
            },
            None
        ),
        rooms::direct(
            RoomPlan::private(Role::Guest, invite),
            manifest,
            Invitation {
                outgoing: answer,
                incoming: read_offer
            },
            None
        )
    )?;
    Ok((a, b))
}

#[cfg(test)]
mod integration {
    use super::*;
    use crate::compatibility::{Fingerprint, Manifest, PROTOCOL_REVISION, SIMULATION_REVISION};
    use prism_th19::bridge::Decision;
    async fn client(trial: &Trial, seat: usize) -> Result<()> {
        let mut stream = TcpStream::connect(trial.listener.local_addr()?).await?;
        stream.set_nodelay(true)?;
        let hello = (3u32, trial.token);
        send(&mut stream, &hello).await?;
        assert_eq!(read::<(u32, u128)>(&mut stream).await?, hello);
        let state = Selection {
            picks: trial.picks,
            ready: [false; 2],
        };
        let mut seen = false;
        for _ in 0..24 {
            send(&mut stream, &Request::Select(state, [128, 64][seat])).await?;
            let pair: [u8; 2] = read(&mut stream).await?;
            if pair != [0, 0] {
                assert_eq!(pair, [128, 64]);
                seen = true;
            }
        }
        assert!(seen);
        send(&mut stream, &Request::Selected(state.picks)).await?;
        assert_eq!(read::<[Pick; 2]>(&mut stream).await?, state.picks);
        if trial.ticks == TEST_TICKS {
            return simulate_round(&mut stream, trial, seat, 5, None).await;
        }
        for (seed, winner) in [(11, 0), (21, 1), (31, 1)] {
            simulate_round(&mut stream, trial, seat, seed, Some(winner)).await?;
        }
        Ok(())
    }

    async fn simulate_round(
        stream: &mut TcpStream,
        trial: &Trial,
        seat: usize,
        seed: u32,
        winner: Option<u8>,
    ) -> Result<()> {
        send(stream, &Request::Seed([seed + seat as u32; 4])).await?;
        assert_eq!(read::<[u32; 4]>(stream).await?, [seed; 4]);
        send(
            stream,
            &Request::Ready(WorldCheck {
                digest: [7; 32],
                ..Default::default()
            }),
        )
        .await?;
        assert_eq!(read::<Digest>(stream).await?, [7; 32]);
        let mut hashes = vec![];
        let mut inputs = vec![];
        let mut history = Vec::new();
        let mut checked = 0;
        let mut confirmed = 0;
        let mut matched = 0;
        let mut corrections = 0;
        let mut warned = false;
        let input = |i: usize, p: usize| {
            if i < TEST_TICKS {
                ((i * 37 + p * 17 + 1) % 256) as u32
            } else {
                0
            }
        };
        for frame in 0..TEST_TICKS + 18 {
            let word = input(frame, seat);
            inputs.push(word);
            send(
                stream,
                &Request::Frame {
                    frame,
                    input: word as u8,
                    hashes: std::mem::take(&mut hashes),
                },
            )
            .await?;
            let d: Decision = read(stream).await?;
            d.validate(&inputs, trial.delay.into(), seat, confirmed, matched)?;
            if let Some((index, _)) = d.warning {
                assert_eq!(index, 11);
                warned = true;
            }
            confirmed = d.confirmed;
            matched = d.matched;
            history.truncate(frame - d.redo.len());
            corrections += d.redo.len();
            history.extend(d.redo);
            history.push(d.next);
            let limit = if winner.is_some() { 60 } else { frame };
            while checked < confirmed.min(frame).min(limit) {
                let want = if checked == 0 {
                    [0, 0]
                } else {
                    [input(checked - 1, 0), input(checked - 1, 1)]
                };
                assert_eq!(history[checked], want);
                hashes.push(WorldCheck {
                    digest: [if !trial.strict && seat == 1 && checked == 10 {
                        255
                    } else {
                        checked as u8
                    }; 32],
                    inputs: want,
                    ..Default::default()
                });
                checked += 1;
            }
            if winner.is_some() && checked == 60 {
                break;
            }
            sleep(Duration::from_millis(13)).await;
        }
        send(stream, &Request::End { hashes, winner }).await?;
        let count = read::<usize>(stream).await?;
        if let Some(side) = winner {
            assert_eq!(count, 60);
            for i in 0..VICTORY_TICKS {
                let mask = if i < 30 { 64 } else { 128 };
                send(
                    stream,
                    &Request::Victory(i, if side as usize == seat { mask } else { 0 }),
                )
                .await?;
                assert_eq!(read::<u8>(stream).await?, mask);
            }
        } else {
            assert!(count >= 301);
        }
        assert_eq!(warned, !trial.strict);
        assert!(corrections > 0);
        Ok(())
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn two_webrtc_seats_exchange_game_inputs_and_confirmations() -> Result<()> {
        simulate_match(TEST_TICKS, false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn one_room_plays_three_independent_rounds() -> Result<()> {
        simulate_match(ROUND_LIMIT, false).await
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn temporary_desync_does_not_interrupt_rounds() -> Result<()> {
        simulate_match(ROUND_LIMIT, true).await
    }
    async fn simulate_match(ticks: usize, inject: bool) -> Result<()> {
        let manifest = Manifest {
            protocol: PROTOCOL_REVISION,
            simulation: SIMULATION_REVISION,
            executable: serde_json::from_str(
                "\"fe8b1584420d3c2cca08d66f3ab54d0b7a0b383f18a2eae5b3c9607f67405b72\"",
            )?,
            game_data: Fingerprint([1; 32]),
            patch_engine: None,
            patch_settings: Fingerprint([2; 32]),
            patches: vec![],
        };
        let (mut a, mut b) = local_rooms(&manifest).await?;
        let (mut host, mut guest) = tokio::try_join!(
            Trial::prepare(
                &mut a,
                Role::Host,
                [3; 32],
                Some(1),
                ticks,
                false,
                Pick::DEFAULTS[1]
            ),
            Trial::prepare(
                &mut b,
                Role::Guest,
                [3; 32],
                None,
                ticks,
                false,
                Pick::DEFAULTS[0]
            )
        )?;
        assert!(host.strict && guest.strict);
        if inject {
            host.strict = false;
            guest.strict = false;
        }
        assert_eq!(host.match_id, guest.match_id);
        assert_eq!(host.picks, [Pick::DEFAULTS[1], Pick::DEFAULTS[0]]);
        assert_eq!(host.picks, guest.picks);
        let (left, right, _, _) = tokio::try_join!(
            host.run(&mut a, |_| {}),
            guest.run(&mut b, |_| {}),
            client(&host, 0),
            client(&guest, 1)
        )?;
        assert_eq!(left, right);
        if ticks == ROUND_LIMIT {
            assert_eq!(left.compared, 180);
            assert_eq!(left.mismatches, if inject { 3 } else { 0 });
        }
        a.close().await;
        b.close().await;
        Ok(())
    }
}
