//! GGRS sessions with a virtual 60 Hz clock. Local tests use an in-memory
//! link. The paired lab moves the same packets between two processes.
use crate::simulation::{from_native, to_native};
use bincode::Options;
use ggrs::{Frame, Message, NonBlockingSocket};
use prism_rollback::{Buttons, Rollback, Seat, Simulation, Tick, packet_codec, recommended_delay};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

type Result<T> = std::result::Result<T, &'static str>;
pub(crate) mod pair;
pub(crate) const TAIL: usize = 18;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Script {
    Short,
    Long,
    Duel(usize),
    Live(usize),
}
impl Script {
    pub fn is_duel(self) -> bool {
        matches!(self, Self::Duel(_) | Self::Live(_))
    }
    pub fn ticks(self) -> usize {
        match self {
            Self::Short => 300,
            Self::Long => 1200,
            Self::Duel(n) | Self::Live(n) => n,
        }
    }
}
pub(crate) const BASE_RTT_MS: u64 = 166;

#[derive(serde::Serialize, serde::Deserialize)]
struct Packet {
    sent: usize,
    due: usize,
    data: Vec<u8>,
}

#[derive(Clone, Copy, Default, Serialize, Debug)]
pub(crate) struct Stats {
    pub dropped: usize,
    pub reordered: usize,
    pub received: usize,
}

#[derive(Default)]
struct Link {
    clock: usize,
    latency: usize,
    inbox: [Vec<Packet>; 2],
    latest: [usize; 2],
    stats: Stats,
    failed: bool,
}

struct Socket(usize, Rc<RefCell<Link>>);
impl NonBlockingSocket<usize> for Socket {
    fn send_to(&mut self, message: &Message, address: &usize) {
        let mut link = self.1.borrow_mut();
        let Ok(data) = packet_codec().serialize(message) else {
            link.failed = true;
            return;
        };
        if *address != 1 - self.0 {
            link.failed = true;
            return;
        }
        let sent = link.clock;
        // Keep the handshake local. Once playing, drop a whole tick of
        // traffic in one direction and let GGRS recover redundant inputs.
        let Some(due) = delivery(self.0, sent, link.latency) else {
            link.stats.dropped += 1;
            return;
        };
        link.inbox[*address].push(Packet { sent, due, data });
    }

    fn receive_all_messages(&mut self) -> Vec<(usize, Message)> {
        let mut link = self.1.borrow_mut();
        let now = link.clock;
        let packets: Vec<_> = link.inbox[self.0]
            .extract_if(.., |p| p.due <= now)
            .collect();
        let mut messages = Vec::new();
        for p in packets {
            if p.sent < link.latest[self.0] {
                link.stats.reordered += 1;
            }
            link.latest[self.0] = link.latest[self.0].max(p.sent);
            if let Ok(message) = packet_codec().deserialize(&p.data) {
                messages.push((1 - self.0, message));
                link.stats.received += 1;
            } else {
                link.failed = true;
            }
        }
        messages
    }
}

fn delivery(sender: usize, sent: usize, latency: usize) -> Option<usize> {
    if latency == 0 {
        return Some(sent);
    }
    let phase = (sent + 13 * sender) % 40;
    let jitter = match phase {
        0..=9 => 0,
        10 => return None,
        11..=18 => 1,
        19..=27 => 2,
        28..=35 | 38 => 3,
        _ => 0,
    };
    Some(sent + latency + jitter)
}

// A GGRS save identifies the prefix of the input stream. The native
// dispatcher owns a separate, strictly local ring of corresponding stages.
#[derive(Default)]
struct Timeline {
    words: Vec<[u32; 2]>,
    hash: u128,
    confirmed: usize,
}

impl Simulation for Timeline {
    type Snapshot = (usize, u128);
    fn capture(&mut self) -> std::result::Result<(Self::Snapshot, u128), String> {
        Ok(((self.words.len(), self.hash), self.hash))
    }
    fn restore(&mut self, &(len, hash): &Self::Snapshot) -> std::result::Result<(), String> {
        if len < self.confirmed || len > self.words.len() {
            return Err("invalid input rewind".into());
        }
        self.words.truncate(len);
        self.hash = hash;
        Ok(())
    }
    fn step(&mut self, frame: Frame, inputs: [Buttons; 2]) -> std::result::Result<(), String> {
        if self.words.len() != frame as usize {
            return Err("nonconsecutive input stream".into());
        }
        let words = inputs.map(to_native);
        let mut digest = Sha256::new();
        digest.update(self.hash.to_le_bytes());
        for word in words {
            digest.update(word.to_le_bytes());
        }
        self.hash = u128::from_le_bytes(digest.finalize()[..16].try_into().unwrap());
        self.words.push(words);
        Ok(())
    }
    fn confirm_through(&mut self, frame: Frame) -> std::result::Result<(), String> {
        self.confirmed = frame as usize + 1;
        Ok(())
    }
}

// Different changing directions, fire, focus and release on both sides.
// The final neutral tail drains all meaningful inputs through both peers.
pub(crate) static TAPE: std::sync::OnceLock<Vec<[u32; 2]>> = std::sync::OnceLock::new();
impl Script {
    fn controls(self, t: usize) -> [u32; 2] {
        if t >= self.ticks() {
            return [0; 2];
        }
        assert!(!matches!(self, Self::Live(_)), "no live input schedule");
        if matches!(self, Self::Duel(_)) {
            return TAPE.get().expect("validated local recording")[t];
        }
        let p1 = [0x41, 1, 0x81, 9][(t / 14) % 4];
        let p2 = [0x41, 0x81, 9, 0x89, 0x49, 1, 0x41, 0x81, 0, 1][(t / 5) % 10];
        [p1, p2]
    }
    fn expected(self, frame: usize, delay: usize) -> [u32; 2] {
        frame
            .checked_sub(delay)
            .map(|t| self.controls(t))
            .unwrap_or_default()
    }
}

pub(crate) struct Match {
    script: Script,
    peers: [Rollback<Timeline, usize>; 2],
    link: Rc<RefCell<Link>>,
    pub delay: usize,
    pub verified: usize,
}

pub(crate) struct Plan {
    pub frame: usize,
    pub redo: Vec<[u32; 2]>,
    pub next: [u32; 2],
    pub confirmed: [usize; 2],
    pub depths: [usize; 2],
}

// Separate control run. The game receives the original scheduled words
// after input delay, with neither predictions nor any native rewind.
pub(crate) fn on_time(frame: usize, delay: usize, script: Script) -> Plan {
    reference_plan(frame, script.expected(frame, delay))
}

pub(crate) fn reference_plan(frame: usize, next: [u32; 2]) -> Plan {
    Plan {
        frame,
        redo: Vec::new(),
        next,
        confirmed: [frame + 1; 2],
        depths: [0; 2],
    }
}

impl Match {
    pub fn new(rtt_ms: u64, script: Script) -> Result<Self> {
        if matches!(script, Script::Live(_)) {
            return Err("live inputs require separate seats");
        }
        let delay = recommended_delay(Duration::from_millis(rtt_ms));
        let link = Rc::new(RefCell::new(Link::default()));
        let peer = |id, seat| {
            Rollback::start(
                Timeline::default(),
                seat,
                1 - id,
                delay,
                Socket(id, link.clone()),
            )
            .map_err(|_| "failed to start local rollback")
        };
        let mut peers = [peer(0, Seat::Host)?, peer(1, Seat::Guest)?];
        for _ in 0..32 {
            let synced = peers.each_mut().map(|p| p.poll_synchronization());
            if synced.into_iter().all(|s| matches!(s, Ok(true))) {
                // Quantize one way to whole 60 Hz simulation ticks.
                link.borrow_mut().latency = (rtt_ms * 60).div_ceil(2000) as usize;
                link.borrow_mut().stats = Stats::default();
                return Ok(Self {
                    script,
                    peers,
                    link,
                    delay: delay.into(),
                    verified: 0,
                });
            }
        }
        Err("local handshake failed")
    }

    pub fn stats(&self) -> Stats {
        self.link.borrow().stats
    }

    pub fn advance(&mut self, seat: usize) -> Result<Plan> {
        let frame = self.link.borrow().clock;
        let mut depths = [0; 2];
        for (id, peer) in self.peers.iter_mut().enumerate() {
            let tick = peer
                .tick(from_native(self.script.controls(frame)[id]))
                .map_err(|_| "local session error")?;
            let Tick::Advanced {
                frame: next,
                rewound,
                ..
            } = tick
            else {
                return Err("virtual link exceeded prediction window");
            };
            if next as usize != frame + 1 {
                return Err("local clocks diverged");
            }
            depths[id] = rewound.into();
        }
        if self.link.borrow().failed {
            return Err("invalid simulated packet");
        }
        self.link.borrow_mut().clock += 1;
        let confirmed = self.peers.each_ref().map(|p| p.game().confirmed);
        // Compare each confirmation against an independent, on-time stream.
        // Never feed reference inputs back into prediction or resimulation.
        for (peer, count) in self.peers.iter().zip(confirmed) {
            for i in self.verified..count {
                let expected = self.script.expected(i, self.delay);
                if peer.game().words[i] != expected {
                    return Err("confirmed inputs differ from on-time reference");
                }
            }
        }
        self.verified = confirmed[0].min(confirmed[1]);
        let words = &self.peers[seat].game().words;
        Ok(Plan {
            frame,
            redo: words[frame - depths[seat]..frame].to_vec(),
            next: words[frame],
            confirmed,
            depths,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recorded_duel_drains_after_delayed_last_input() {
        let script = Script::Duel(300);
        let tape: Vec<_> = (0..300).map(|i| [i % 128, 255 - i % 128]).collect();
        TAPE.set(tape.clone()).unwrap();
        let mut pair = Match::new(BASE_RTT_MS, script).unwrap();
        for t in 0..300 + TAIL {
            let plan = pair.advance(t % 2).unwrap();
            assert_eq!(
                plan.next[t % 2],
                if (1..=300).contains(&t) {
                    tape[t - 1][t % 2]
                } else {
                    0
                }
            );
        }
        assert!(pair.verified > 300);
    }

    #[test]
    fn both_seats_converge_under_jitter_loss_and_reordering() {
        for ms in [66, 133, BASE_RTT_MS, 200, 233, 266, 333, 433] {
            let mut pair = Match::new(ms, Script::Short).unwrap();
            let mut history = [Vec::new(), Vec::new()];
            let mut histogram = [[0; 9]; 2];
            for i in 0..Script::Short.ticks() + TAIL {
                let seat = i % 2;
                let plan = pair
                    .advance(seat)
                    .unwrap_or_else(|e| panic!("{ms}ms tick {i}: {e}"));
                assert_eq!(plan.frame, i);
                assert_eq!(plan.redo.len(), plan.depths[seat]);
                assert!(plan.confirmed.iter().all(|&n| n <= i + 1));
                assert_eq!(plan.next, pair.peers[seat].game().words[i]);
                for id in 0..2 {
                    let source = &pair.peers[id].game().words;
                    histogram[id][plan.depths[id]] += 1;
                    history[id].truncate(i - plan.depths[id]);
                    history[id].extend_from_slice(&source[i - plan.depths[id]..]);
                    assert_eq!(&history[id], source);
                }
            }
            let stats = pair.stats();
            println!(
                "base {ms} ms, delay {}, verified {}, {stats:?}, depths {histogram:?}",
                pair.delay, pair.verified
            );
            assert!(
                stats.dropped > 0 && stats.reordered > 0 && stats.received > Script::Short.ticks()
            );
            assert!(pair.verified >= Script::Short.ticks() + pair.delay);
            assert_eq!(history[0], history[1]);
            if ms == BASE_RTT_MS {
                assert!(histogram.iter().all(|h| h[4..=7].iter().all(|&n| n > 0)));
            }
        }
    }
}
