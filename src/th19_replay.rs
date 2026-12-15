//! Replay captured local Versus input through the production rollback driver.
//! Each peer starts at the first sampled frame and receives only button words.
//! Compare final confirmed results with the captured game after resimulation.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ggrs::{Frame, Message, NonBlockingSocket};
use prism_th19::movement::Sample;
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::rollback::{Buttons, MAX_PREDICTION, Rollback, Seat, Simulation, Tick};

const NATIVE_BUTTONS: [u16; 8] = [
    Buttons::SHOT,
    Buttons::CHARGE,
    Buttons::BOMB,
    Buttons::FOCUS,
    Buttons::UP,
    Buttons::DOWN,
    Buttons::LEFT,
    Buttons::RIGHT,
];

pub fn from_native(word: u32) -> Buttons {
    let mut value = 0;
    for (i, flag) in NATIVE_BUTTONS.iter().enumerate() {
        if word & (1 << i) != 0 {
            value |= flag;
        }
    }
    Buttons::new(value)
}

pub fn to_native(buttons: Buttons) -> u32 {
    let mut word = 0;
    for (i, flag) in NATIVE_BUTTONS.iter().enumerate() {
        if buttons.bits() & flag != 0 {
            word |= 1 << i;
        }
    }
    word
}

fn checksum(state: &Sample) -> u128 {
    let mut hash = Sha256::new();
    for block in state.poll.previous.iter().chain(&state.poll.current) {
        for word in block.words() {
            hash.update(word.to_le_bytes());
        }
    }
    if let Some(players) = &state.movement {
        for p in players {
            for word in p
                .position
                .into_iter()
                .chain(p.velocity)
                .chain([p.direction, p.focus])
                .chain(p.speeds)
                .chain(p.history.into_iter().flatten())
            {
                hash.update(word.to_le_bytes());
            }
        }
    }
    u128::from_le_bytes(hash.finalize()[..16].try_into().unwrap())
}

/// Input and ordinary movement only. This can be driven by the room socket
/// without requiring access to a reference recording.
impl Simulation for Sample {
    type Snapshot = Sample;

    fn capture(&mut self) -> Result<(Sample, u128), String> {
        Ok((self.clone(), checksum(self)))
    }

    fn restore(&mut self, snapshot: &Sample) -> Result<(), String> {
        self.clone_from(snapshot);
        Ok(())
    }

    fn step(&mut self, _frame: Frame, inputs: [Buttons; 2]) -> Result<(), String> {
        self.advance(inputs.map(to_native));
        Ok(())
    }

    fn confirm_through(&mut self, _frame: Frame) -> Result<(), String> {
        Ok(())
    }
}

struct Replay<'a> {
    state: Sample,
    expected: &'a [Sample],
    results: Vec<(bool, bool)>,
    confirmed: usize,
}

impl Simulation for Replay<'_> {
    type Snapshot = Sample;

    fn capture(&mut self) -> Result<(Sample, u128), String> {
        self.state.capture()
    }

    fn restore(&mut self, snapshot: &Sample) -> Result<(), String> {
        self.state.restore(snapshot)
    }

    fn step(&mut self, frame: Frame, inputs: [Buttons; 2]) -> Result<(), String> {
        self.state.step(frame, inputs)?;
        // A correction replaces the provisional result for this frame.
        if let Some(reference) = self.expected.get(frame as usize) {
            self.results[frame as usize] = (
                self.state.poll == reference.poll,
                self.state.movement == reference.movement,
            );
        }
        Ok(())
    }

    fn confirm_through(&mut self, frame: Frame) -> Result<(), String> {
        self.confirmed = (frame + 1) as usize;
        Ok(())
    }
}

#[derive(Default)]
struct Link {
    tick: usize,
    delay: usize,
    queue: [VecDeque<(usize, Message)>; 2],
}

struct Socket(usize, Rc<RefCell<Link>>);

impl NonBlockingSocket<usize> for Socket {
    fn send_to(&mut self, message: &Message, address: &usize) {
        let mut link = self.1.borrow_mut();
        let delivery = link.tick + link.delay;
        link.queue[*address].push_back((delivery, message.clone()));
    }

    fn receive_all_messages(&mut self) -> Vec<(usize, Message)> {
        let mut link = self.1.borrow_mut();
        let now = link.tick;
        let queue = &mut link.queue[self.0];
        let mut packets = Vec::new();
        while queue.front().is_some_and(|(at, _)| *at <= now) {
            packets.push((1 - self.0, queue.pop_front().unwrap().1));
        }
        packets
    }
}

#[derive(Default, Debug, Serialize)]
pub struct Report {
    pub packet_delay_ticks: usize,
    pub segments: usize,
    pub excluded_samples: usize,
    pub confirmed_frames: usize,
    pub input_mismatches: usize,
    pub movement_frames: usize,
    pub input_only_frames: usize,
    pub movement_mismatches: usize,
    pub peer_rewinds: usize,
    pub deepest_rewind: u8,
    pub timings: [Timing; 2],
    pub first_input_mismatch: Option<u32>,
    pub first_movement_mismatch: Option<u32>,
}

/// CPU-side elapsed time per correction, including GGRS and resimulation.
/// Excludes presentation and the native game update.
#[derive(Default, Debug, Serialize)]
pub struct Timing {
    pub corrections: usize,
    pub peak_rewind: u8,
    pub p99_us: u128,
    pub worst_us: u128,
    pub over_budget: usize,
    pub waits: usize,
    #[serde(skip)]
    samples: Vec<Duration>,
}

impl Timing {
    fn record(&mut self, duration: Duration, rewound: u8) {
        self.corrections += 1;
        self.peak_rewind = self.peak_rewind.max(rewound);
        self.samples.push(duration);
        self.worst_us = self.worst_us.max(duration.as_micros());
        self.over_budget +=
            usize::from(duration.as_nanos() * crate::rollback::FPS as u128 > 1_000_000_000);
    }
}

pub fn benchmark() -> Result<Vec<Report>, String> {
    let mut state = initial();
    let mut trace = Trace::default();
    for i in 0..=1200 {
        state.advance(if i % 2 == 0 {
            [0x91, 0x42]
        } else {
            [0x48, 0xa8]
        });
        trace.push(i, state.clone());
    }
    (4..=7)
        .map(|depth| {
            let result = trace.verify(depth)?;
            if result.input_mismatches + result.movement_mismatches != 0
                || result
                    .timings
                    .iter()
                    .any(|t| t.peak_rewind as usize != depth || t.corrections < 1000)
            {
                return Err(format!(
                    "Correction coverage or agreement failed at depth {depth}"
                ));
            }
            Ok(result)
        })
        .collect()
}

/// Store only the observed gameplay subsystems for the bounded observation
/// interval. Run GGRS after capture so its overhead can't drop live samples.
#[derive(Default)]
pub struct Trace {
    segments: Vec<(u32, Vec<Sample>)>,
    interrupted: bool,
    excluded: usize,
}

impl Trace {
    pub fn interrupt(&mut self) {
        self.interrupted = true;
    }

    pub fn push(&mut self, frame: u32, sample: Sample) {
        if sample
            .poll
            .current
            .iter()
            .any(|p| !p.enabled() || p.buttons() > 0xff)
        {
            self.excluded += 1;
            self.interrupt();
            return;
        }
        if !self.interrupted
            && let Some((start, frames)) = self.segments.last_mut()
            && start.checked_add(frames.len() as u32) == Some(frame)
            && frames
                .last()
                .is_some_and(|last| last.movement.is_some() == sample.movement.is_some())
        {
            frames.push(sample);
        } else {
            self.segments.push((frame, vec![sample]));
        }
        self.interrupted = false;
    }

    pub fn verify(&self, delay: usize) -> Result<Report, String> {
        if !(1..=MAX_PREDICTION).contains(&delay) {
            return Err(format!(
                "Packet delay must be 1 through {MAX_PREDICTION} ticks"
            ));
        }
        let mut report = Report {
            packet_delay_ticks: delay,
            excluded_samples: self.excluded,
            ..Report::default()
        };
        for (start, frames) in &self.segments {
            // The first sample is the initial checkpoint for both peers.
            report.excluded_samples += 1;
            if frames.len() > 1 {
                verify_segment(*start, frames, &mut report)?;
            }
        }
        for timing in &mut report.timings {
            let mut times = std::mem::take(&mut timing.samples);
            if !times.is_empty() {
                times.sort_unstable();
                timing.p99_us = times[(times.len() * 99).div_ceil(100) - 1].as_micros();
            }
        }
        Ok(report)
    }
}

fn verify_segment(start: u32, frames: &[Sample], report: &mut Report) -> Result<(), String> {
    let expected = &frames[1..];
    let link = Rc::new(RefCell::new(Link {
        delay: report.packet_delay_ticks,
        ..Link::default()
    }));
    let make_peer = |seat, id| {
        let game = Replay {
            state: frames[0].clone(),
            expected,
            confirmed: 0,
            results: vec![(false, false); expected.len()],
        };
        Rollback::start(game, seat, 1 - id, 0, Socket(id, link.clone())).map_err(|e| e.to_string())
    };
    let mut peers = [make_peer(Seat::Host, 0)?, make_peer(Seat::Guest, 1)?];
    let mut next = [0usize; 2];
    for tick in 0..(2 * expected.len() + 128) {
        link.borrow_mut().tick = tick;
        for (id, peer) in peers.iter_mut().enumerate() {
            // Release all keys after the trace to flush pending confirmations.
            let local = expected
                .get(next[id])
                .map(|s| from_native(s.poll.current[id].buttons()))
                .unwrap_or_default();
            let start = Instant::now();
            let result = peer.tick(local).map_err(|e| e.to_string())?;
            let elapsed = start.elapsed();
            let previous = next[id];
            let rewound = match result {
                Tick::Waiting { rewound } => {
                    report.timings[id].waits += 1;
                    rewound
                }
                Tick::Advanced { frame, rewound, .. } => {
                    next[id] = frame as usize;
                    rewound
                }
                Tick::Synchronizing => continue,
            };
            if rewound > 0 && previous.saturating_sub(rewound as usize) < expected.len() {
                report.timings[id].record(elapsed, rewound);
                report.peer_rewinds += 1;
                report.deepest_rewind = report.deepest_rewind.max(rewound);
            }
        }
        if peers.iter().all(|p| p.game().confirmed >= expected.len()) {
            report.segments += 1;
            report.confirmed_frames += expected.len();
            for (i, sample) in expected.iter().enumerate() {
                let frame = start + i as u32 + 1;
                if peers.iter().any(|p| !p.game().results[i].0) {
                    report.input_mismatches += 1;
                    report.first_input_mismatch.get_or_insert(frame);
                }
                if sample.movement.is_some() {
                    report.movement_frames += 1;
                    if peers.iter().any(|p| !p.game().results[i].1) {
                        report.movement_mismatches += 1;
                        report.first_movement_mismatch.get_or_insert(frame);
                    }
                } else {
                    report.input_only_frames += 1;
                }
            }
            return Ok(());
        }
    }
    Err(format!(
        "GGRS could not confirm trace starting at frame {start}"
    ))
}

use prism_th19::input::Poll;
use prism_th19::movement::Movement;

pub fn initial() -> Sample {
    let player = Movement {
        position: [0, 40000],
        velocity: [0, 0],
        direction: 0,
        focus: 0,
        speeds: [512, 256, 362, 181],
        history: [[0, 40000]; 33],
    };
    Sample {
        poll: Poll {
            previous: Default::default(),
            current: Default::default(),
        },
        movement: Some([player.clone(), player]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_all_actions_and_strip_non_gameplay_bits() {
        assert_eq!(to_native(Buttons::new(Buttons::BOMB | Buttons::UP)), 0x14);
        for bits in 0..=255 {
            assert_eq!(to_native(from_native(bits | 0xff00)), bits);
        }
    }

    #[test]
    fn both_peers_correct_late_movement_and_do_not_bridge_gaps() {
        let mut sample = initial();
        let mut trace = Trace::default();
        for frame in (1..=180).chain(250..=450) {
            sample.advance([if frame % 20 < 10 { 0x99 } else { 0x40 }, (frame / 5) % 256]);
            trace.push(frame, sample.clone());
        }
        for delay in [1, 3, MAX_PREDICTION] {
            let report = trace.verify(delay).unwrap();
            assert_eq!(report.segments, 2);
            assert_eq!(report.confirmed_frames, 379);
            assert_eq!(report.movement_frames, 379);
            assert_eq!(report.input_mismatches, 0);
            assert_eq!(report.movement_mismatches, 0);
            assert!(report.peer_rewinds > 20);
            assert_eq!(report.deepest_rewind as usize, delay);
        }
    }

    #[test]
    fn compares_each_confirmed_frame_against_independent_reference() {
        let mut sample = initial();
        let mut trace = Trace::default();
        for frame in 50..90 {
            sample.advance([0, 1]);
            let mut reference = sample.clone();
            if frame == 64 {
                reference.movement.as_mut().unwrap()[1].position[1] += 1;
            }
            if frame == 70 {
                reference.poll.previous[0].advance(0x10);
            }
            trace.push(frame, reference);
        }
        let report = trace.verify(3).unwrap();
        assert_eq!(report.first_input_mismatch, Some(70));
        assert_eq!(report.first_movement_mismatch, Some(64));
        assert_eq!(report.input_mismatches, 1);
        assert_eq!(report.movement_mismatches, 1);
    }
}
